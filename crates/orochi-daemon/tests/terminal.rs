//! The task terminal (`GET /api/tasks/:id/terminal`, a WebSocket): real HTTP server, a real
//! pty and `/bin/sh`, FakeHarness, tempdir git repos.

use futures::{SinkExt, StreamExt};
use orochi_core::Config;
use orochi_daemon::{AppState, DaemonInfo};
use orochi_harness::fake::FakeHarness;
use orochi_store::Store;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message;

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
}

async fn setup(f: impl FnOnce(&mut Config)) -> Env {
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
    let state = AppState::with_session(
        config,
        store,
        Arc::new(FakeHarness::new()),
        TOKEN.to_string(),
        info,
    );
    // A login shell reads ~/.profile: give it an empty home, so the user's prompt (which may
    // run commands of its own after every command) cannot make an idle terminal look busy.
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut vars: Vec<(String, String)> = ["PATH", "USER", "LOGNAME", "TMPDIR", "LANG"]
        .iter()
        .filter_map(|k| Some((k.to_string(), std::env::var(k).ok()?)))
        .collect();
    vars.push(("HOME".into(), home.display().to_string()));
    vars.push(("ZDOTDIR".into(), home.display().to_string()));
    vars.push(("SHELL".into(), "/bin/sh".into()));
    state.user_env.set_shell("/bin/sh");
    state.user_env.set_env_for_test(vars);
    tokio::spawn(orochi_daemon::serve_tcp(state.clone(), listener));
    Env {
        _tmp: tmp,
        state,
        base,
        http: reqwest::Client::new(),
        remote,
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

    fn ws_url(&self, task: &str, query: &str) -> String {
        format!(
            "{}/api/tasks/{task}/terminal{query}",
            self.base.replace("http://", "ws://")
        )
    }

    async fn ws(&self, task: &str) -> Ws {
        let url = self.ws_url(task, &format!("?token={TOKEN}&cols=80&rows=24"));
        let (sock, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        let mut ws = Ws {
            sock,
            out: Vec::new(),
            ready: Value::Null,
        };
        ws.ready = ws.next_text().await;
        assert_eq!(ws.ready["type"], "ready", "{}", ws.ready);
        ws
    }

    /// The error status a refused connection gets.
    async fn ws_refused(&self, task: &str, query: &str) -> String {
        tokio_tungstenite::connect_async(self.ws_url(task, query))
            .await
            .map(|_| ())
            .unwrap_err()
            .to_string()
    }

    async fn archive(&self, task: &str, body: Value) -> (u16, Value) {
        self.post(&format!("/api/tasks/{task}/archive"), body).await
    }
}

type Sock =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct Ws {
    sock: Sock,
    out: Vec<u8>,
    ready: Value,
}

impl Ws {
    async fn next_text(&mut self) -> Value {
        loop {
            match tokio::time::timeout(Duration::from_secs(10), self.sock.next()).await {
                Ok(Some(Ok(Message::Text(t)))) => return serde_json::from_str(&t).unwrap(),
                Ok(Some(Ok(Message::Binary(b)))) => self.out.extend_from_slice(&b),
                Ok(Some(Ok(_))) => {}
                other => panic!("no text message: {other:?}"),
            }
        }
    }

    async fn send(&mut self, s: &str) {
        self.sock
            .send(Message::Binary(s.as_bytes().to_vec().into()))
            .await
            .unwrap();
    }

    fn output(&self) -> String {
        String::from_utf8_lossy(&self.out).into_owned()
    }

    /// Read until the output contains `needle`.
    async fn wait_for(&mut self, needle: &str) {
        let start = Instant::now();
        while !self.output().contains(needle) {
            let left = Duration::from_secs(10).saturating_sub(start.elapsed());
            assert!(
                !left.is_zero(),
                "never saw {needle:?} in {:?}",
                self.output()
            );
            match tokio::time::timeout(left, self.sock.next()).await {
                Ok(Some(Ok(Message::Binary(b)))) => self.out.extend_from_slice(&b),
                Ok(Some(Ok(Message::Text(t)))) => {
                    let v: Value = serde_json::from_str(&t).unwrap();
                    assert_ne!(v["type"], "exit", "shell exited: {:?}", self.output());
                }
                Ok(Some(Ok(_))) => {}
                other => panic!("connection ended: {other:?}"),
            }
        }
    }

    /// Read until the server says the shell exited.
    async fn wait_exit(&mut self) -> Value {
        loop {
            let v = self.next_text().await;
            if v["type"] == "exit" {
                return v;
            }
        }
    }
}

async fn env() -> (Env, String, PathBuf) {
    let e = setup(|_| {}).await;
    e.state.user_env.set_shell("/bin/sh");
    let repo = e.repo().await;
    let (task, slot) = e.task(&repo).await;
    (e, task, slot)
}

fn same_dir(a: &str, b: &Path) -> bool {
    std::fs::canonicalize(a).unwrap() == std::fs::canonicalize(b).unwrap()
}

#[tokio::test]
async fn terminal_runs_in_the_worktree_and_survives_reconnects() {
    let (e, task, slot) = env().await;
    let mut ws = e.ws(&task).await;
    assert_eq!(ws.ready["new"], true);
    assert!(same_dir(ws.ready["cwd"].as_str().unwrap(), &slot));
    ws.send("echo marker-$((40+2))\n").await;
    ws.wait_for("marker-42").await;

    // Closing the connection leaves the shell running; the next one replays its output.
    drop(ws);
    let mut ws = e.ws(&task).await;
    assert_eq!(ws.ready["new"], false);
    ws.wait_for("marker-42").await;

    // `exit` ends it, and the next open starts a new shell.
    ws.send("exit 3\n").await;
    let ex = ws.wait_exit().await;
    assert_eq!(ex["code"], 3, "{ex}");
    let ws = e.ws(&task).await;
    assert_eq!(ws.ready["new"], true);
}

#[tokio::test]
async fn terminal_gets_the_task_env_but_no_session_id() {
    let (e, task, _) = env().await;
    let mut ws = e.ws(&task).await;
    // The tty echoes the typed line with the `$` names; only the output has the values.
    ws.send("echo env-task=$OROCHI_TASK_ID env-session=${OROCHI_SESSION_ID:-unset}\n")
        .await;
    ws.wait_for(&format!("env-task={task} env-session=unset"))
        .await;
}

#[tokio::test]
async fn terminal_needs_a_client_token() {
    let (e, task, _) = env().await;
    let err = e.ws_refused(&task, "").await;
    assert!(err.contains("401"), "{err}");
    // The agent token only opens /internal/*.
    let agent = e
        .state
        .mint_agent_token_for_test(&"S-test".to_string().into());
    let err = e.ws_refused(&task, &format!("?token={agent}")).await;
    assert!(err.contains("401"), "{err}");
    assert_eq!(e.state.open_terminal_count(), 0);
}

#[tokio::test]
async fn archive_asks_before_killing_what_runs_in_the_terminal() {
    let (e, task, slot) = env().await;
    let mut ws = e.ws(&task).await;
    // Wait for the output, not the tty echoing the typed line back (which says `$((1+1))`). The
    // subshell forks before it prints, so by then something besides the shell is on the terminal.
    ws.send("(echo started-$((1+1)); exec sleep 300)\n").await;
    ws.wait_for("started-2").await;
    // `ps` names it `sleep 300` once the subshell execs.
    let start = Instant::now();
    let v = loop {
        let (st, v) = e.archive(&task, json!({"branch": "keep"})).await;
        if st == 409 && v["error"]["code"] == "terminal_busy" {
            let msg = v["error"]["message"].as_str().unwrap_or_default();
            if msg.contains("sleep 300") {
                break v;
            }
        }
        assert_ne!(st, 200, "archived while `sleep 300` ran: {v}");
        assert!(start.elapsed() < Duration::from_secs(10), "{st} {v}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(v["error"]["code"], "terminal_busy");
    let (_, t) = e.get(&format!("/api/tasks/{task}")).await;
    assert!(t["archived_at"].is_null(), "nothing changed: {t}");
    assert!(slot.is_dir());

    let (st, v) = e
        .archive(&task, json!({"branch": "keep", "kill_terminal": true}))
        .await;
    assert_eq!(st, 200, "{v}");
    assert!(!v["archived_at"].is_null());
    ws.wait_exit().await;
    assert_eq!(e.state.open_terminal_count(), 0);
}

#[tokio::test]
async fn archive_closes_an_idle_terminal_without_asking() {
    let (e, task, _) = env().await;
    let mut ws = e.ws(&task).await;
    ws.send("echo idle-$((1+1))\n").await;
    ws.wait_for("idle-2").await;
    let (st, v) = e.archive(&task, json!({"branch": "keep"})).await;
    assert_eq!(st, 200, "{v}");
    ws.wait_exit().await;
    assert_eq!(e.state.open_terminal_count(), 0);
}

#[tokio::test]
async fn a_done_task_gets_no_terminal() {
    let (e, task, _) = env().await;
    let (st, v) = e.archive(&task, json!({"branch": "keep"})).await;
    assert_eq!(st, 200, "{v}");
    let err = e.ws_refused(&task, &format!("?token={TOKEN}")).await;
    assert!(err.contains("409"), "{err}");
    assert_eq!(e.state.open_terminal_count(), 0);
}

#[tokio::test]
async fn a_mobile_client_gets_no_terminal() {
    let (e, task, _) = env().await;
    // Sessions are minted over the Unix socket only; mint in-process.
    let mint = |scope| {
        let token = orochi_daemon::auth::random_token();
        e.state.client_sessions.mint(&token, "ios", scope);
        token
    };
    let mobile = mint(orochi_daemon::client_sessions::Scope::Mobile);

    // The WebSocket upgrade is refused before any shell starts.
    let err = e.ws_refused(&task, &format!("?token={mobile}")).await;
    assert!(err.contains("403"), "{err}");
    assert_eq!(e.state.open_terminal_count(), 0);

    // The same route as a plain request says why.
    let r = e
        .http
        .get(format!("{}/api/tasks/{task}/terminal", e.base))
        .bearer_auth(&mobile)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 403);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["error"]["code"], "forbidden");
    assert_eq!(
        v["error"]["message"],
        "not allowed for a mobile client (terminal)"
    );
    assert_eq!(e.state.open_terminal_count(), 0);

    // A full-scope session token for the same client name opens it.
    let full = mint(orochi_daemon::client_sessions::Scope::Full);
    let url = e.ws_url(&task, &format!("?token={full}"));
    let (_sock, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    assert_eq!(e.state.open_terminal_count(), 1);
}

#[tokio::test]
async fn open_terminals_are_limited() {
    let e = setup(|_| {}).await;
    e.state
        .terminal_limit
        .store(1, std::sync::atomic::Ordering::Relaxed);
    let repo = e.repo().await;
    let (first, _) = e.task(&repo).await;
    let (second, _) = e.task(&repo).await;
    drop(e.ws(&first).await);
    // Disconnecting closes nothing, so the place is still taken.
    let refused = e.ws_refused(&second, &format!("?token={TOKEN}")).await;
    assert!(refused.contains("409"), "{refused}");
    assert_eq!(e.state.open_terminal_count(), 1);
    // The terminal that is open can still be reached.
    drop(e.ws(&first).await);
    // The login shell may still be running its startup files, which counts as busy.
    let (st, v) = e.archive(&first, json!({"kill_terminal": true})).await;
    assert_eq!(st, 200, "{v}");
    let _ws = e.ws(&second).await;
    assert_eq!(e.state.open_terminal_count(), 1);
}
