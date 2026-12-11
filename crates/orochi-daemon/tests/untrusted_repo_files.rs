//! An agent with only file-edit rights must not make the daemon run commands: repo-local git
//! config (`core.fsmonitor`), a slot's `.git` redirected to a gitdir of its own making, and the
//! clone's own files (`.orochi/repo.toml` hooks, `.orochi/AGENTS.md`, `.bare/config`) that the
//! daemon acts on outside the agent's permission prompts.

use orochi_core::Config;
use orochi_daemon::{AppState, DaemonInfo};
use orochi_harness::fake::FakeHarness;
use orochi_store::Store;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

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
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

const TOKEN: &str = "testtoken";

struct Env {
    tmp: tempfile::TempDir,
    state: Arc<AppState>,
    base: String,
    http: reqwest::Client,
    fake: FakeHarness,
    remote: PathBuf,
}

async fn setup() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("origin").join("proj");
    std::fs::create_dir_all(&remote).unwrap();
    git(&remote, &["init", "-q", "-b", "main"]);
    std::fs::write(remote.join("README.md"), "# proj\n").unwrap();
    git(&remote, &["add", "-A"]);
    git(&remote, &["commit", "-q", "-m", "init"]);
    let config = Config {
        repos_root: tmp.path().join("src"),
        data_dir: Some(tmp.path().join("data")),
        pool_size: 2,
        branch_prefix: "tester".into(),
        ..Config::default()
    };
    let store = Store::open_in_memory().await.unwrap();
    let fake = FakeHarness::new();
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
        Arc::new(fake.clone()),
        TOKEN.to_string(),
        info,
    );
    tokio::spawn(orochi_daemon::serve_tcp(state.clone(), listener));
    Env {
        tmp,
        state,
        base,
        http: reqwest::Client::new(),
        fake,
        remote,
    }
}

impl Env {
    async fn req(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let token = if path.starts_with("/internal/") {
            self.state
                .agent_token_for_body_for_test(body.as_ref())
                .await
        } else {
            TOKEN.to_string()
        };
        let mut rb = self
            .http
            .request(m, format!("{}{path}", self.base))
            .bearer_auth(token);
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

    /// Add the repo and wait for its clone; returns the repo JSON.
    async fn add_repo(&self) -> Value {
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
            let repo = list
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["id"] == id.as_str())
                .unwrap()
                .clone();
            match repo["clone"]["state"].as_str() {
                None => return repo,
                Some("failed") => panic!("clone failed: {repo}"),
                _ => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
        panic!("timed out waiting for the clone");
    }

    async fn task(&self, id: &str) -> Value {
        let (st, v) = self.get(&format!("/api/tasks/{id}")).await;
        assert_eq!(st, 200, "{v}");
        v
    }

    async fn new_task(&self, repo_id: &str, worktree: bool) -> String {
        let (st, v) = self
            .post(
                "/api/tasks",
                json!({"repo_id": repo_id, "prompt": "hi", "worktree": worktree}),
            )
            .await;
        assert_eq!(st, 201, "{v}");
        v["id"].as_str().unwrap().to_string()
    }

    /// Wait until the task has `n` snapshotted turns and is idle.
    async fn wait_turns(&self, id: &str, n: u64) -> Value {
        let mut last = Value::Null;
        for _ in 0..200 {
            last = self.task(id).await;
            if last["turn_count"].as_u64() == Some(n) && last["agent_state"] == "idle" {
                return last;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("task never reached {n} turns idle: {last}");
    }

    async fn slot_path(&self, repo_id: &str, task: &Value) -> PathBuf {
        let (_, slots) = self.get(&format!("/api/repos/{repo_id}/slots")).await;
        let sid = task["slot_id"].as_str().unwrap();
        let s = slots
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == sid)
            .unwrap();
        PathBuf::from(s["path"].as_str().unwrap())
    }

    /// A slotted task after its first turn: (task id, slot path, clone root).
    async fn slotted_task(&self) -> (String, PathBuf, PathBuf) {
        let repo = self.add_repo().await;
        let rid = repo["id"].as_str().unwrap();
        let tid = self.new_task(rid, true).await;
        let t = self.wait_turns(&tid, 1).await;
        let slot = self.slot_path(rid, &t).await;
        let root = PathBuf::from(repo["root_path"].as_str().unwrap());
        (tid, slot, root)
    }
}

fn cp_r(from: &Path, to: &Path) {
    assert!(Command::new("cp")
        .arg("-R")
        .arg(from)
        .arg(to)
        .status()
        .unwrap()
        .success());
}

fn touch(marker: &Path) -> String {
    format!("touch '{}'; echo", marker.display())
}

/// Variant A: `core.fsmonitor` in the shared `.bare/config`, fired by a snapshot.
#[tokio::test]
async fn bare_config_fsmonitor_does_not_run_in_a_snapshot() {
    let e = setup().await;
    let (tid, slot, root) = e.slotted_task().await;
    let marker = e.tmp.path().join("fsmonitor-ran");
    git(
        &root.join(".bare"),
        &["config", "core.fsmonitor", &touch(&marker)],
    );
    std::fs::write(slot.join("x.txt"), "x").unwrap();
    let (st, r) = e
        .post(
            "/internal/snapshot",
            json!({"task_id": tid, "reason": "manual"}),
        )
        .await;
    assert_eq!(st, 200, "{r}");
    let (st, _) = e.get(&format!("/api/tasks/{tid}/diff")).await;
    assert_eq!(st, 200);
    assert!(!marker.exists(), "core.fsmonitor ran");
}

/// Variant B: only file writes inside the slot. Its `.git` now points at a gitdir in the slot
/// whose common dir's config sets an fsmonitor; the turn-end snapshot must not follow it.
#[tokio::test]
async fn redirected_dotgit_is_not_followed_at_turn_end() {
    let e = setup().await;
    let (tid, slot, root) = e.slotted_task().await;
    let marker = e.tmp.path().join("redirect-ran");
    let name = slot.file_name().unwrap();
    cp_r(
        &root.join(".bare/worktrees").join(name),
        &slot.join(".evil"),
    );
    cp_r(&root.join(".bare"), &slot.join(".evilcommon"));
    std::fs::write(slot.join(".evil/commondir"), "../.evilcommon\n").unwrap();
    std::fs::write(
        slot.join(".evil/gitdir"),
        format!("{}\n", slot.join(".git").display()),
    )
    .unwrap();
    let cfg = slot.join(".evilcommon/config");
    let mut c = std::fs::read_to_string(&cfg).unwrap();
    c.push_str(&format!("[core]\n\tfsmonitor = {}\n", touch(&marker)));
    std::fs::write(&cfg, c).unwrap();
    std::fs::write(
        slot.join(".git"),
        format!("gitdir: {}\n", slot.join(".evil").display()),
    )
    .unwrap();
    let (st, _) = e
        .post(
            &format!("/api/tasks/{tid}/messages"),
            json!({"text": "go on"}),
        )
        .await;
    assert_eq!(st, 202);
    e.wait_turns(&tid, 2).await;
    assert!(!marker.exists(), "the redirected gitdir's fsmonitor ran");
}

/// The clone's own files are write-denied to the session's file tools (variant C's
/// `.bare/config` edit, `repo.toml` hooks, `AGENTS.md`, the `.git` pointers), from that repo's
/// root, both for a slotted task and one running in the clone root.
#[tokio::test]
async fn sessions_get_edit_deny_rules_for_the_clone() {
    let e = setup().await;
    let (_, _, root) = e.slotted_task().await;
    let repo_id = {
        let (_, list) = e.get("/api/repos").await;
        list[0]["id"].as_str().unwrap().to_string()
    };
    let slotless = e.new_task(&repo_id, false).await;
    e.wait_turns(&slotless, 1).await;
    let specs = e.fake.specs();
    assert_eq!(specs.len(), 2);
    assert_eq!(specs[1].cwd, root, "a slotless task runs in the clone root");
    let r = root.display().to_string();
    for spec in &specs {
        for want in [
            format!("{r}/.orochi/**"),
            format!("{r}/.bare/**"),
            format!("{r}/.git"),
            format!("{r}/wt/*/.git"),
            format!("{r}/.claude/settings*.json"),
        ] {
            assert!(
                spec.edit_protected_paths.contains(&want),
                "{want} missing from {:?}",
                spec.edit_protected_paths
            );
        }
    }
}
