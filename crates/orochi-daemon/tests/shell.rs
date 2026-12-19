//! `!` shell commands (`POST /api/tasks/:id/shell`): real HTTP server, FakeHarness, tempdir
//! git repos.

use orochi_core::{Config, Event};
use orochi_daemon::{AppState, DaemonInfo};
use orochi_harness::fake::FakeHarness;
use orochi_store::Store;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

const TOKEN: &str = "testtoken";

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
}

struct Env {
    _tmp: tempfile::TempDir,
    state: Arc<AppState>,
    base: String,
    http: reqwest::Client,
    remote: PathBuf,
    fake: FakeHarness,
}

async fn setup(f: impl FnOnce(&mut Config)) -> Env {
    // Hermetic: a test run from inside an orochi session (or a make/cargo build) inherits its
    // jobserver and Bazel wiring, which commands here would pick up. Cleared once, before
    // any command is spawned (std serialises this against spawning).
    static CLEAN_ENV: std::sync::Once = std::sync::Once::new();
    CLEAN_ENV.call_once(|| {
        for k in ["OROCHI_BAZELRC", "MAKEFLAGS", "MFLAGS", "CARGO_MAKEFLAGS"] {
            std::env::remove_var(k);
        }
    });
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("origin").join("proj");
    std::fs::create_dir_all(&remote).unwrap();
    git(&remote, &["init", "-q", "-b", "main"]);
    std::fs::write(remote.join("README.md"), "# proj\n").unwrap();
    git(&remote, &["add", "-A"]);
    git(&remote, &["commit", "-q", "-m", "init"]);
    let mut config = Config {
        repos_root: tmp.path().join("src"),
        data_dir: Some(tmp.path().join("data")),
        pool_size: 1,
        branch_prefix: "tester".into(),
        ..Config::default()
    };
    f(&mut config);
    let store = Store::open_in_memory().await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let info = DaemonInfo {
        data_dir: tmp.path().join("data"),
        socket_path: tmp.path().join("data/orochi.sock"),
        url: base.clone(),
        web_dir: None,
    };
    let fake = FakeHarness::new();
    let state = AppState::with_session(
        config,
        store,
        Arc::new(fake.clone()),
        TOKEN.to_string(),
        info,
    );
    tokio::spawn(orochi_daemon::serve_tcp(state.clone(), listener));
    Env {
        _tmp: tmp,
        state,
        base,
        http: reqwest::Client::new(),
        remote,
        fake,
    }
}

impl Env {
    async fn req(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let mut rb = self
            .http
            .request(m, format!("{}{path}", self.base))
            .bearer_auth(TOKEN);
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        let r = rb.send().await.unwrap();
        let status = r.status().as_u16();
        let bytes = r.bytes().await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        self.req("GET", path, None).await
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.req("POST", path, Some(body)).await
    }

    async fn repo(&self) -> String {
        let (st, v) = self
            .post(
                "/api/repos",
                json!({"remote_url": self.remote.display().to_string()}),
            )
            .await;
        assert_eq!(st, 202, "{v}");
        let id = v["repo"]["id"].as_str().unwrap().to_string();
        for _ in 0..400 {
            let (_, list) = self.get("/api/repos").await;
            let r = list
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["id"] == id.as_str())
                .unwrap()
                .clone();
            if r["clone"].is_null() {
                return id;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("clone never finished");
    }

    /// A task with a leased worktree, and that worktree's path.
    async fn task(&self, repo: &str) -> (String, PathBuf) {
        let (st, v) = self
            .post(
                "/api/tasks",
                json!({"repo_id": repo, "prompt": "hi", "worktree": true}),
            )
            .await;
        assert_eq!(st, 201, "{v}");
        let id = v["id"].as_str().unwrap().to_string();
        for _ in 0..200 {
            let (_, t) = self.get(&format!("/api/tasks/{id}")).await;
            if let Some(sid) = t["slot_id"].as_str() {
                let (_, slots) = self.get(&format!("/api/repos/{repo}/slots")).await;
                let s = slots
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|s| s["id"] == sid)
                    .unwrap()
                    .clone();
                return (id, PathBuf::from(s["path"].as_str().unwrap()));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("task never got a slot");
    }

    async fn run(&self, task: &str, command: &str) -> Value {
        let (st, v) = self
            .post(
                &format!("/api/tasks/{task}/shell"),
                json!({"command": command}),
            )
            .await;
        assert_eq!(st, 202, "{v}");
        assert_eq!(v["entry"]["type"], "shell_run");
        assert_eq!(v["entry"]["status"], "running");
        v["entry"].clone()
    }

    /// The run's entry from `GET /transcript`.
    async fn entry(&self, task: &str, run_id: &str) -> Value {
        let (_, t) = self.get(&format!("/api/tasks/{task}/transcript")).await;
        t["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["run_id"] == run_id)
            .cloned()
            .unwrap_or(Value::Null)
    }

    async fn finished(&self, task: &str, run_id: &str, within: Duration) -> Value {
        let start = Instant::now();
        loop {
            let e = self.entry(task, run_id).await;
            if e["status"] != "running" && !e.is_null() {
                return e;
            }
            assert!(
                start.elapsed() < within,
                "run {run_id} still running after {within:?}: {e}"
            );
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }
}

#[tokio::test]
async fn runs_in_the_worktree_with_merged_output_and_exit_code() {
    let e = setup(|_| {}).await;
    let repo = e.repo().await;
    let (tid, wt) = e.task(&repo).await;
    // Let the fake agent finish its first turn.
    let mut before = Value::Null;
    for _ in 0..200 {
        before = e.get(&format!("/api/tasks/{tid}")).await.1;
        if before["turn_count"] == 1 && before["agent_state"] == "idle" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(before["turn"], "me", "{before}");
    let mut events = e.state.bus.subscribe();
    let r = e
        .run(
            &tid,
            "echo hi; sleep 0.3; echo err >&2; ls README.md; exit 3",
        )
        .await;
    let run_id = r["run_id"].as_str().unwrap().to_string();
    assert_eq!(
        r["command"],
        "echo hi; sleep 0.3; echo err >&2; ls README.md; exit 3"
    );
    assert_eq!(PathBuf::from(r["cwd"].as_str().unwrap()), wt);
    assert!(r["session_id"].is_null());
    let done = e.finished(&tid, &run_id, Duration::from_secs(10)).await;
    assert_eq!(done["status"], "exited", "{done}");
    assert_eq!(done["exit_code"], 3);
    assert!(done["signal"].is_null());
    assert_eq!(done["output"], "hi\nerr\nREADME.md\n");
    assert_eq!(done["output_bytes"], 17);
    assert_eq!(done["omitted_bytes"], 0);
    assert!(done["finished_at"].is_string());
    assert_eq!(done["seq"], r["seq"]);
    // Output was streamed live (at least the part before the sleep), then the final entry.
    let mut chunks = String::new();
    let mut last_offset = 0;
    let mut final_seen = false;
    while let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(200), events.recv()).await {
        match ev {
            Event::ShellOutput {
                run_id: rid,
                offset,
                data,
                output_bytes,
                ..
            } if rid.as_str() == run_id => {
                assert_eq!(offset, last_offset);
                assert_eq!(output_bytes, offset + data.len() as u64);
                last_offset = output_bytes;
                chunks.push_str(&data);
            }
            Event::TranscriptAppended { entry } if entry.seq == r["seq"].as_u64().unwrap() => {
                let v = serde_json::to_value(&entry).unwrap();
                if v["status"] == "exited" {
                    final_seen = true;
                }
            }
            Event::SessionStateChanged { task_id, .. } if task_id.as_str() == tid => {
                // the fake agent's own first turn may still be finishing; that is fine
            }
            _ => {}
        }
    }
    assert!(chunks.starts_with("hi\n"), "{chunks:?}");
    assert!(final_seen);
    // The agent's state and turn are untouched.
    let after = e.get(&format!("/api/tasks/{tid}")).await.1;
    for k in ["turn_count", "turn", "agent_state", "waiting_since"] {
        assert_eq!(after[k], before[k], "{k}");
    }
}

#[tokio::test]
async fn stdin_is_closed() {
    let e = setup(|_| {}).await;
    let repo = e.repo().await;
    let (tid, _) = e.task(&repo).await;
    let r = e.run(&tid, "cat; echo cat=$?; read x; echo read=$?").await;
    let done = e
        .finished(&tid, r["run_id"].as_str().unwrap(), Duration::from_secs(5))
        .await;
    assert_eq!(done["output"], "cat=0\nread=1\n", "{done}");
    assert_eq!(done["exit_code"], 0);
}

#[tokio::test]
async fn kill_stops_the_process_group_and_runs_are_concurrent() {
    let e = setup(|_| {}).await;
    let repo = e.repo().await;
    let (tid, _) = e.task(&repo).await;
    let a = e.run(&tid, "sleep 30; echo never").await;
    let b = e.run(&tid, "echo started; sleep 30 & wait").await;
    let quick = e.run(&tid, "echo quick").await;
    // A third command finishes while the others run.
    let q = e
        .finished(
            &tid,
            quick["run_id"].as_str().unwrap(),
            Duration::from_secs(5),
        )
        .await;
    assert_eq!(q["output"], "quick\n");
    tokio::time::sleep(Duration::from_millis(200)).await;
    let t0 = Instant::now();
    for r in [&a, &b] {
        let id = r["run_id"].as_str().unwrap();
        let (st, v) = e
            .post(&format!("/api/tasks/{tid}/shell/{id}/kill"), json!({}))
            .await;
        assert_eq!(st, 200, "{v}");
        assert_eq!(v["entry"]["status"], "killed", "{v}");
        assert!(v["entry"]["finished_at"].is_string());
    }
    assert!(t0.elapsed() < Duration::from_secs(8));
    let b = e.entry(&tid, b["run_id"].as_str().unwrap()).await;
    assert_eq!(b["output"], "started\n");
    // Killing a finished run returns it unchanged; unknown runs are 404.
    let (st, v) = e
        .post(
            &format!(
                "/api/tasks/{tid}/shell/{}/kill",
                q["run_id"].as_str().unwrap()
            ),
            json!({}),
        )
        .await;
    assert_eq!((st, &v["entry"]["status"]), (200, &json!("exited")));
    let (st, _) = e
        .post(&format!("/api/tasks/{tid}/shell/01NOPE/kill"), json!({}))
        .await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn can_be_turned_off() {
    let e = setup(|c| c.shell.enabled = false).await;
    let repo = e.repo().await;
    let (tid, _) = e.task(&repo).await;
    let (st, v) = e
        .post(
            &format!("/api/tasks/{tid}/shell"),
            json!({"command": "echo hi"}),
        )
        .await;
    assert_eq!(st, 409, "{v}");
    assert!(
        v["error"]["message"].as_str().unwrap().contains("disabled"),
        "{v}"
    );
}

#[tokio::test]
async fn timeout_kills_it() {
    let e = setup(|c| c.shell.timeout_secs = 1).await;
    let repo = e.repo().await;
    let (tid, _) = e.task(&repo).await;
    let r = e.run(&tid, "echo before; sleep 30").await;
    let done = e
        .finished(&tid, r["run_id"].as_str().unwrap(), Duration::from_secs(6))
        .await;
    assert_eq!(done["status"], "timed_out", "{done}");
    assert_eq!(done["output"], "before\n");
}

#[tokio::test]
async fn output_is_capped_keeping_head_and_tail() {
    let e = setup(|c| c.shell.max_output_bytes = 4096).await;
    let repo = e.repo().await;
    let (tid, _) = e.task(&repo).await;
    let r = e
        .run(
            &tid,
            "i=0; while [ $i -lt 2000 ]; do echo line$i; i=$((i+1)); done",
        )
        .await;
    let done = e
        .finished(&tid, r["run_id"].as_str().unwrap(), Duration::from_secs(20))
        .await;
    let out = done["output"].as_str().unwrap();
    // "lineN\n" for N < 10, < 100, < 1000, < 2000
    let total = 10 * 6 + 90 * 7 + 900 * 8 + 1000 * 9;
    assert_eq!(done["output_bytes"], total);
    let omitted = done["omitted_bytes"].as_u64().unwrap();
    assert_eq!(omitted, total - 4096);
    assert!(out.starts_with("line0\nline1\n"), "{out}");
    assert!(out.ends_with("line1998\nline1999\n"), "{out}");
    assert!(out.contains(&format!("\n… {omitted} bytes omitted …\n")));
}

#[tokio::test]
async fn needs_a_worktree_and_a_command() {
    let e = setup(|_| {}).await;
    let repo = e.repo().await;
    // Hold the task's start: it has no worktree yet.
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *e.state.start_gate.lock().unwrap() = Some(gate.clone());
    let (st, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": repo, "prompt": "hi", "worktree": true}),
        )
        .await;
    assert_eq!(st, 201, "{t}");
    let tid = t["id"].as_str().unwrap();
    let (st, v) = e
        .post(&format!("/api/tasks/{tid}/shell"), json!({"command": "ls"}))
        .await;
    assert_eq!(st, 409, "{v}");
    assert_eq!(v["error"]["code"], "conflict");
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("not ready"));
    gate.add_permits(10);
    let (st, _) = e
        .post(&format!("/api/tasks/{tid}/shell"), json!({"command": "  "}))
        .await;
    assert_eq!(st, 400);
    let (st, _) = e
        .post("/api/tasks/01NOPE/shell", json!({"command": "ls"}))
        .await;
    assert_eq!(st, 404);
}

/// A `$SHELL` stand-in: as a login shell (`-l -i -c SCRIPT`) it prints rc noise and exports
/// FAKE_LOGIN_VAR before running the script; otherwise (`-c CMD`) it is plain `/bin/sh`.
fn fake_shell(dir: &Path, name: &str, body: &str) -> String {
    let sh = dir.join(name);
    std::fs::write(&sh, body).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).unwrap();
    sh.display().to_string()
}

#[tokio::test]
async fn commands_get_the_login_shell_environment() {
    let e = setup(|_| {}).await;
    let sh = fake_shell(
        e._tmp.path(),
        "fake-login-sh",
        "#!/bin/sh\n\
         if [ \"$1\" = \"-l\" ]; then\n\
           echo 'welcome from .zshrc'\n\
           export FAKE_LOGIN_VAR=hello\n\
           export TERM_SESSION_ID=w0t0p0\n\
           exec /bin/sh -c \"$4\"\n\
         fi\n\
         exec /bin/sh \"$@\"\n",
    );
    e.state.user_env.set_shell(sh);
    e.state.user_env.activate(true);
    let repo = e.repo().await;
    let (tid, _) = e.task(&repo).await;
    let r = e
        .run(
            &tid,
            "echo login=$FAKE_LOGIN_VAR term=${TERM_SESSION_ID:-unset} prompt=$GIT_TERMINAL_PROMPT",
        )
        .await;
    let done = e
        .finished(&tid, r["run_id"].as_str().unwrap(), Duration::from_secs(15))
        .await;
    assert_eq!(
        done["output"], "login=hello term=unset prompt=0\n",
        "{done}"
    );

    // Turned off by a config reload: the daemon's own environment again.
    e.state.user_env.set_enabled(false);
    let r = e.run(&tid, "echo login=${FAKE_LOGIN_VAR:-unset}").await;
    let done = e
        .finished(&tid, r["run_id"].as_str().unwrap(), Duration::from_secs(10))
        .await;
    assert_eq!(done["output"], "login=unset\n", "{done}");
}

#[tokio::test]
async fn a_failing_login_shell_falls_back_to_the_daemon_environment() {
    let e = setup(|_| {}).await;
    // Never prints its environment as a login shell; runs commands fine otherwise.
    let sh = fake_shell(
        e._tmp.path(),
        "broken-sh",
        "#!/bin/sh\nif [ \"$1\" = \"-l\" ]; then echo oops; exit 1; fi\nexec /bin/sh \"$@\"\n",
    );
    e.state.user_env.set_shell(sh);
    e.state.user_env.activate(true);
    let repo = e.repo().await;
    let (tid, _) = e.task(&repo).await;
    let r = e.run(&tid, "echo home=${HOME:+set}").await;
    let done = e
        .finished(&tid, r["run_id"].as_str().unwrap(), Duration::from_secs(15))
        .await;
    assert_eq!(done["output"], "home=set\n", "{done}");
}

#[tokio::test]
async fn commands_get_the_artifact_tools_unless_the_login_shell_opts_out() {
    let e = setup(|_| {}).await;
    let script = |login: &str| {
        format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"-l\" ]; then\n\
               {login}\n\
               exec /bin/sh -c \"$4\"\n\
             fi\n\
             exec /bin/sh \"$@\"\n"
        )
    };
    let repo = e.repo().await;
    let (tid, _) = e.task(&repo).await;
    for (name, login, want) in [
        ("plain-sh", ":", "artifact=1\n"),
        ("optout-sh", "export CLAUDE_CODE_ARTIFACT=0", "artifact=0\n"),
    ] {
        let sh = fake_shell(e._tmp.path(), name, &script(login));
        e.state.user_env.set_shell(sh);
        e.state.user_env.activate(true);
        let r = e
            .run(&tid, "echo artifact=${CLAUDE_CODE_ARTIFACT:-unset}")
            .await;
        let done = e
            .finished(&tid, r["run_id"].as_str().unwrap(), Duration::from_secs(15))
            .await;
        assert_eq!(done["output"], want, "{name}: {done}");
    }
}

/// A stand-in for NativeLink: listens on the public port named in the config it is given.
const FAKE_EXECUTOR: &str = r#"#!/usr/bin/env python3
import json, socket, sys
cfg = json.load(open(sys.argv[1]))
host, port = cfg["servers"][0]["listener"]["http"]["socket_address"].rsplit(":", 1)
s = socket.socket()
s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind((host, int(port)))
s.listen(16)
print("fake executor listening", flush=True)
while True:
    c, _ = s.accept()
    c.close()
"#;

/// Turn the shared Bazel pool on for `repo` in its `.orochi/repo.toml`.
async fn enable_pool(e: &Env, repo: &str) {
    set_repo_toml_pool(e, repo, true).await;
}

/// Set `[bazel] pool` in `repo`'s `.orochi/repo.toml`, replacing an earlier value.
async fn set_repo_toml_pool(e: &Env, repo: &str, on: bool) {
    let (_, list) = e.get("/api/repos").await;
    let root = list
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == repo)
        .unwrap()["root_path"]
        .as_str()
        .unwrap()
        .to_string();
    let path = Path::new(&root).join(".orochi/repo.toml");
    let toml = std::fs::read_to_string(&path).unwrap();
    let toml = if toml.contains("[bazel]") {
        toml.replace(&format!("pool = {}", !on), &format!("pool = {on}"))
    } else {
        format!("{toml}\n[bazel]\npool = {on}\n")
    };
    std::fs::write(&path, toml).unwrap();
}

async fn append_repo_toml(e: &Env, repo: &str, extra: &str) {
    let (_, list) = e.get("/api/repos").await;
    let root = list
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == repo)
        .unwrap()["root_path"]
        .as_str()
        .unwrap()
        .to_string();
    let path = Path::new(&root).join(".orochi/repo.toml");
    let mut toml = std::fs::read_to_string(&path).unwrap();
    toml.push_str(extra);
    std::fs::write(&path, toml).unwrap();
}

async fn pool_state(e: &Env, want: &str, within: Duration) -> Value {
    let start = Instant::now();
    loop {
        let (st, s) = e.get("/api/bazel-pool").await;
        assert_eq!(st, 200, "{s}");
        if s["state"] == want {
            return s;
        }
        assert!(start.elapsed() < within, "pool never reached {want}: {s}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn bazel_pool_wires_tasks_of_repos_that_use_it() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = fake_shell(tmp.path(), "fake-nativelink", FAKE_EXECUTOR);
    let e = setup(|c| c.bazel.executor = exe.clone()).await;
    e.state.enable_bazel_pool();
    let repo = e.repo().await;
    // On by default; this repo opts out first.
    set_repo_toml_pool(&e, &repo, false).await;
    let (tid, _) = e.task(&repo).await;

    // Opted out: Bazel runs as without orochi.
    let s = pool_state(&e, "idle", Duration::from_secs(5)).await;
    assert_eq!(s["mode"], "local");
    assert_eq!(s["executor"], exe.as_str());
    assert_eq!(s["repos"], json!([]));
    let r = e.run(&tid, "echo rc=${OROCHI_BAZELRC:-unset}").await;
    let done = e
        .finished(&tid, r["run_id"].as_str().unwrap(), Duration::from_secs(10))
        .await;
    assert_eq!(done["output"], "rc=unset\n", "{done}");

    enable_pool(&e, &repo).await;
    let r = e
        .run(
            &tid,
            "echo \"$PATH\" | cut -d: -f1; echo \"$OROCHI_BAZELRC\"; grep remote_executor \"$OROCHI_BAZELRC\"; command -v bazel",
        )
        .await;
    let done = e
        .finished(&tid, r["run_id"].as_str().unwrap(), Duration::from_secs(10))
        .await;
    let out = done["output"].as_str().unwrap().to_string();
    let lines: Vec<&str> = out.lines().collect();
    let data = e._tmp.path().join("data/bazel-pool");
    assert_eq!(lines[0], data.join("bin").display().to_string(), "{out}");
    assert_eq!(
        lines[1],
        data.join("orochi.bazelrc").display().to_string(),
        "{out}"
    );
    assert!(
        lines[2].starts_with("build --remote_executor=grpc://127.0.0.1:"),
        "{out}"
    );
    assert_eq!(
        lines[3],
        data.join("bin/bazel").display().to_string(),
        "{out}"
    );

    // The first such task started the executor; it listens where the rc points.
    let s = pool_state(&e, "running", Duration::from_secs(20)).await;
    assert_eq!(s["repos"], json!([repo]));
    let endpoint = s["endpoint"].as_str().unwrap().to_string();
    assert_eq!(lines[2], format!("build --remote_executor={endpoint}"));
    let port: u16 = endpoint.rsplit(':').next().unwrap().parse().unwrap();
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .is_ok());

    // Daemon shutdown stops it.
    e.state.shutdown_all().await;
    let start = Instant::now();
    while tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .is_ok()
    {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "executor still listening"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn bazel_pool_reports_a_missing_or_crashing_executor() {
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("no-such-nativelink").display().to_string();
    let e = setup(|c| c.bazel.executor = missing.clone()).await;
    e.state.enable_bazel_pool();
    let repo = e.repo().await;
    enable_pool(&e, &repo).await;
    let (tid, _) = e.task(&repo).await;

    // Not installed: the status says so and tasks build without the pool, though still through
    // the shim, which sizes each build to its share of the host.
    let s = pool_state(&e, "not_installed", Duration::from_secs(5)).await;
    assert_eq!(s["install_version"], "1.10.0");
    let r = e
        .run(
            &tid,
            "grep -c remote_executor \"$OROCHI_BAZELRC\"; grep max_idle \"$OROCHI_BAZELRC\"",
        )
        .await;
    let done = e
        .finished(&tid, r["run_id"].as_str().unwrap(), Duration::from_secs(10))
        .await;
    assert_eq!(done["output"], "0\nstartup --max_idle_secs=300\n", "{done}");

    // An executor that dies at once: failed, with the end of its log, and retried.
    std::fs::write(&missing, "#!/bin/sh\necho 'boom: bad config' >&2\nexit 3\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&missing, std::fs::Permissions::from_mode(0o755)).unwrap();
    let r = e.run(&tid, "true").await;
    e.finished(&tid, r["run_id"].as_str().unwrap(), Duration::from_secs(10))
        .await;
    let s = pool_state(&e, "failed", Duration::from_secs(20)).await;
    let msg = s["message"].as_str().unwrap();
    assert!(
        msg.contains("exited") && msg.contains("boom: bad config"),
        "{msg}"
    );
    e.state.shutdown_all().await;
}

/// The generated config works with the real executor. Opt in with
/// `NATIVELINK_BIN=/path/to/nativelink cargo test -p orochi-daemon --test shell -- --ignored real_nativelink`.
#[tokio::test]
#[ignore = "needs a NativeLink binary in NATIVELINK_BIN"]
async fn bazel_pool_starts_the_real_nativelink() {
    let Ok(exe) = std::env::var("NATIVELINK_BIN") else {
        return;
    };
    let e = setup(|c| c.bazel.executor = exe.clone()).await;
    e.state.enable_bazel_pool();
    let repo = e.repo().await;
    enable_pool(&e, &repo).await;
    let (tid, _) = e.task(&repo).await;
    let r = e.run(&tid, "true").await;
    e.finished(&tid, r["run_id"].as_str().unwrap(), Duration::from_secs(10))
        .await;
    let s = pool_state(&e, "running", Duration::from_secs(30)).await;
    assert!(s["endpoint"]
        .as_str()
        .unwrap()
        .starts_with("grpc://127.0.0.1:"));
    // With `BAZEL_SAMPLE` naming a Bazel workspace (and `bazel` on PATH), build it through the
    // shim: every action runs in the pool.
    if let Ok(ws) = std::env::var("BAZEL_SAMPLE") {
        let r = e
            .run(
                &tid,
                &format!(
                    "cd '{ws}' && bazel clean && bazel build //... 2>&1 | tail -4; bazel shutdown"
                ),
            )
            .await;
        let done = e
            .finished(
                &tid,
                r["run_id"].as_str().unwrap(),
                Duration::from_secs(600),
            )
            .await;
        let out = done["output"].as_str().unwrap();
        assert!(
            out.contains("remote") && out.contains("Build completed successfully"),
            "{out}"
        );

        // Build in the task's own worktree and leave its server running: finishing the task
        // stops that server and removes the output base.
        let r = e
            .run(
                &tid,
                &format!(
                    "tar -C '{ws}' --exclude './bazel-*' -cf - . | tar -xf - && bazel build //... >/dev/null 2>&1; bazel info output_base 2>/dev/null"
                ),
            )
            .await;
        let done = e
            .finished(
                &tid,
                r["run_id"].as_str().unwrap(),
                Duration::from_secs(600),
            )
            .await;
        let ob = PathBuf::from(done["output"].as_str().unwrap().trim());
        assert!(ob.join("lock").exists(), "{done}");
        let (st, v) = e
            .post(
                &format!("/api/tasks/{tid}/done"),
                json!({"force": true, "branch": "delete"}),
            )
            .await;
        assert_eq!(st, 200, "{v}");
        assert!(!ob.exists(), "{} still there", ob.display());
    }
    e.state.shutdown_all().await;
}

/// Takes every jobserver token it can get, prints how many, and exits without giving them
/// back (a killed build). It waits for the first token, then stops once none has come for
/// half a second: no fixed window for a slow start or a late grant to miss.
const TAKE_TOKENS: &str = r#"python3 -I -c '
import os, re, time
flags = os.environ["MAKEFLAGS"]
assert os.environ["CARGO_MAKEFLAGS"] == flags and " -j" not in " " + flags, flags
fd = os.open(re.search(r"fifo:(\S+)", flags).group(1), os.O_RDONLY | os.O_NONBLOCK)
got, start = 0, time.time()
last = start
while time.time() - start < 20 and not (got and time.time() - last > 0.5):
    try:
        n = len(os.read(fd, 64))
        got += n
        last = time.time()
    except BlockingIOError:
        time.sleep(0.01)
print("tokens", got)
'"#;

/// Tokens in the pipe now, counted without opening it as a client would (this process is the
/// daemon, which the broker's check for other holders skips).
fn pipe_free(fifo: &Path) -> i32 {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(fifo)
        .unwrap();
    let mut n: libc::c_int = 0;
    // SAFETY: FIONREAD writes one c_int through the pointer.
    assert_eq!(
        unsafe { libc::ioctl(f.as_raw_fd(), libc::FIONREAD, &mut n) },
        0
    );
    n
}

#[tokio::test]
async fn jobserver_shares_tokens_and_writes_off_those_of_dead_builds() {
    let e = setup(|c| c.jobserver.tokens = 4).await;
    let repo = e.repo().await;
    let (tid, _) = e.task(&repo).await;
    let fifo = e._tmp.path().join(format!("data/jobserver/{tid}.fifo"));
    let take = || async {
        let r = e.run(&tid, TAKE_TOKENS).await;
        let done = e
            .finished(&tid, r["run_id"].as_str().unwrap(), Duration::from_secs(40))
            .await;
        done["output"].as_str().unwrap().to_string()
    };
    // 4 jobs: the build's own job, the pipe's reserve and a budget of 2.
    assert_eq!(take().await, "tokens 3\n");
    // That build exited holding all 3. Once nobody has the pipe open they are written off
    // and the pipe fills again. Watch the pipe rather than take from it, which would keep
    // it open and put off the broker's check for a dead holder.
    let start = Instant::now();
    while pipe_free(&fifo) == 0 {
        assert!(
            start.elapsed() < Duration::from_secs(40),
            "never written off"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(take().await, "tokens 3\n");

    assert!(fifo.exists());
    // A repo can opt out.
    append_repo_toml(&e, &repo, "\n[jobserver]\nenabled = false\n").await;
    let r = e.run(&tid, "echo flags=${MAKEFLAGS:-unset}").await;
    let done = e
        .finished(&tid, r["run_id"].as_str().unwrap(), Duration::from_secs(10))
        .await;
    assert_eq!(done["output"], "flags=unset\n", "{done}");
}

#[tokio::test]
async fn sessions_and_commands_run_in_their_own_scopes() {
    let tmp = tempfile::tempdir().unwrap();
    let log = tmp.path().join("systemd-run.log");
    // Logs its arguments and runs the command after `--`, as `systemd-run --scope` does.
    let fake_run = fake_shell(
        tmp.path(),
        "systemd-run",
        &format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\nwhile [ \"$1\" != -- ]; do shift; done\nshift\nexec \"$@\"\n",
            log.display()
        ),
    );
    let e = setup(|c| c.limits.session_memory_high = "2G".into()).await;
    e.state
        .use_session_scopes(Some(orochi_daemon::cgroups::ScopeSupport {
            systemd_run: fake_run.clone(),
            bus_env: Vec::new(),
            no_expand_flag: true,
        }));
    let repo = e.repo().await;
    let (tid, _) = e.task(&repo).await;

    // The agent session is launched under its scope.
    let start = Instant::now();
    while e.fake.specs().is_empty() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "no session started"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let spec = e.fake.specs().last().cloned().unwrap();
    let p = &spec.launch_prefix;
    assert_eq!(p.first(), Some(&fake_run), "{p:?}");
    assert_eq!(p.last().map(String::as_str), Some("--"), "{p:?}");
    let unit = format!("--unit=orochi-session-{}-", spec.session_id.as_str());
    assert!(p.iter().any(|a| a.starts_with(&unit)), "{p:?}");
    for want in [
        "--expand-environment=no",
        "--slice=orochi-sessions.slice",
        "MemoryHigh=2G",
        "CPUWeight=100",
    ] {
        assert!(p.iter().any(|a| a == want), "{want} missing: {p:?}");
    }

    // So is a `!` command, which runs as before.
    let r = e.run(&tid, "echo ran").await;
    let run_id = r["run_id"].as_str().unwrap().to_string();
    let done = e.finished(&tid, &run_id, Duration::from_secs(10)).await;
    assert_eq!(done["output"], "ran\n", "{done}");
    let logged = std::fs::read_to_string(&log).unwrap();
    assert!(
        logged.contains(&format!("--unit=orochi-shell-{run_id}-"))
            && logged.contains("--slice=orochi-sessions.slice"),
        "{logged}"
    );

    // Without scope support nothing changes.
    e.state.use_session_scopes(None);
    let r = e.run(&tid, "echo again").await;
    e.finished(&tid, r["run_id"].as_str().unwrap(), Duration::from_secs(10))
        .await;
    assert_eq!(std::fs::read_to_string(&log).unwrap(), logged);
}

async fn builds(e: &Env) -> Value {
    let (st, v) = e.get("/api/builds").await;
    assert_eq!(st, 200, "{v}");
    v
}

async fn wait_builds(e: &Env, what: &str, f: impl Fn(&Value) -> bool) -> Value {
    let start = Instant::now();
    loop {
        let v = builds(e).await;
        if f(&v) {
            return v;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "never {what}: {v}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn memory_gate_queues_builds_until_memory_allows() {
    use orochi_daemon::build_gate::run_client;
    use orochi_daemon::memory::MemSnapshot;
    const GB: u64 = 1 << 30;
    let e = setup(|c| c.limits.gate_free_memory = "1G".into()).await;
    e.state
        .start_build_gate(PathBuf::from("/usr/bin/false"))
        .await
        .unwrap();
    // 1.5 GB free: one build of unknown size (1 GB assumed) plus the 1 GB margin does not fit
    // next to another.
    e.state.set_gate_memory(Some(MemSnapshot {
        total: 16 * GB,
        available: 3 * GB / 2,
        pressure: orochi_core::MemoryPressure::Normal,
    }));
    assert_eq!(builds(&e).await["enabled"], true);
    let sock = Some(e._tmp.path().join("data/gate.sock"));
    let marker = e._tmp.path().join("second-ran");
    // A lone build starts at once whatever the memory.
    let first = tokio::spawn(run_client(
        sock.clone(),
        "cargo".into(),
        vec!["sh".into(), "-c".into(), "sleep 1; exit 3".into()],
    ));
    wait_builds(&e, "running", |v| v["builds"][0]["state"] == "running").await;
    let second = tokio::spawn(run_client(
        sock.clone(),
        "make".into(),
        vec![
            "sh".into(),
            "-c".into(),
            format!("touch '{}'", marker.display()).into(),
        ],
    ));
    let v = wait_builds(&e, "queued", |v| {
        v["builds"].as_array().is_some_and(|b| b.len() == 2)
    })
    .await;
    assert_eq!(v["builds"][1]["state"], "queued", "{v}");
    assert_eq!(v["builds"][1]["tool"], "make");
    assert!(!marker.exists());
    // The first ends with its own status; the second then starts.
    assert_eq!(first.await.unwrap(), 3);
    assert_eq!(second.await.unwrap(), 0);
    assert!(marker.exists());
    wait_builds(&e, "empty", |v| v["builds"] == json!([])).await;

    // Task processes get the shims and the socket.
    let repo = e.repo().await;
    let (tid, _) = e.task(&repo).await;
    let r = e
        .run(&tid, "echo \"$OROCHI_GATE_SOCKET\"; command -v cargo")
        .await;
    let done = e
        .finished(&tid, r["run_id"].as_str().unwrap(), Duration::from_secs(10))
        .await;
    let out = done["output"].as_str().unwrap().to_string();
    let data = e._tmp.path().join("data");
    assert_eq!(
        out,
        format!(
            "{}\n{}\n",
            data.join("gate.sock").display(),
            data.join("build-gate/bin/cargo").display()
        )
    );
}
