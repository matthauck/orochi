//! Integration tests: real HTTP server on an ephemeral port, FakeHarness, tempdir git repos.

use orochi_core::{AgentState, Config, TaskId, TranscriptKind};
use orochi_daemon::{AppState, DaemonInfo};
use orochi_harness::fake::FakeHarness;
use orochi_harness::{HarnessCapabilities, HarnessEvent};
use orochi_store::Store;
use serde_json::{json, Value};
use std::future::Future;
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

fn make_remote(base: &Path) -> PathBuf {
    let remote = base.join("origin").join("proj");
    std::fs::create_dir_all(&remote).unwrap();
    git(&remote, &["init", "-q", "-b", "main"]);
    std::fs::write(remote.join("README.md"), "# proj\n").unwrap();
    git(&remote, &["add", "-A"]);
    git(&remote, &["commit", "-q", "-m", "init"]);
    remote
}

struct Env {
    _tmp: tempfile::TempDir,
    state: Arc<AppState>,
    base: String,
    addr: std::net::SocketAddr,
    http: reqwest::Client,
    fake: FakeHarness,
    remote: PathBuf,
    store: Store,
    config: Config,
}

const TOKEN: &str = "testtoken";

async fn start_state(
    config: &Config,
    store: &Store,
    fake: &FakeHarness,
    tmp: &Path,
    url: &str,
) -> Arc<AppState> {
    let info = DaemonInfo {
        data_dir: tmp.join("data"),
        socket_path: tmp.join("data/orochi.sock"),
        url: url.to_string(),
        web_dir: None,
    };
    AppState::with_session(
        config.clone(),
        store.clone(),
        Arc::new(fake.clone()),
        TOKEN.to_string(),
        info,
    )
}

async fn setup_with(fake: FakeHarness, pool_size: u32) -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let remote = make_remote(tmp.path());
    let config = Config {
        repos_root: tmp.path().join("src"),
        data_dir: Some(tmp.path().join("data")),
        pool_size,
        branch_prefix: "tester".into(),
        ..Config::default()
    };
    let store = Store::open_in_memory().await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let state = start_state(&config, &store, &fake, tmp.path(), &base).await;
    tokio::spawn(orochi_daemon::serve_tcp(state.clone(), listener));
    Env {
        state,
        base,
        addr,
        http: reqwest::Client::new(),
        fake,
        remote,
        store,
        config,
        _tmp: tmp,
    }
}

async fn setup() -> Env {
    setup_with(FakeHarness::new(), 2).await
}

impl Env {
    async fn req(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let plain_hook = matches!(path, "/internal/enter-worktree" | "/internal/exit-worktree")
            && body.as_ref().is_some_and(|b| {
                b.get("session_id").is_none_or(Value::is_null)
                    && b.get("task_id").is_none_or(Value::is_null)
            });
        if plain_hook {
            // A plain `claude` run's worktree hook: token-free over the socket, as the user.
            return self.unix_req(method, path, body).await;
        }
        let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let mut rb = self
            .http
            .request(m, format!("{}{path}", self.base))
            // `/internal/*` takes the agent token only; everything else a client session.
            .bearer_auth(if path.starts_with("/internal/") {
                self.state
                    .agent_token_for_body_for_test(body.as_ref())
                    .await
            } else {
                TOKEN.to_string()
            });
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

    /// A token-free request over the daemon's Unix socket (`Local`), started on first use.
    async fn unix_req(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let sock = self._tmp.path().join("env.sock");
        if !sock.exists() {
            let l = tokio::net::UnixListener::bind(&sock).unwrap();
            tokio::spawn(orochi_daemon::serve_unix(self.state.clone(), l));
        }
        let (st, bytes) =
            orochi_daemon::client::unix_request(&sock, method, path, "", body.as_ref())
                .await
                .unwrap();
        (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        self.req("GET", path, None).await
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.req("POST", path, Some(body)).await
    }

    async fn add_repo(&self) -> Value {
        let (st, v) = self
            .post(
                "/api/repos",
                json!({"remote_url": self.remote.display().to_string()}),
            )
            .await;
        assert_eq!(st, 202, "{v}");
        assert_eq!(v["repo"]["clone"]["state"], "cloning");
        self.wait_repo_ready(v["repo"]["id"].as_str().unwrap())
            .await
    }

    /// Wait for the background clone of `id` to finish; the repo and its slots.
    async fn wait_repo_ready(&self, id: &str) -> Value {
        for _ in 0..400 {
            let (_, list) = self.get("/api/repos").await;
            let repo = list
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["id"] == id)
                .unwrap()
                .clone();
            match repo["clone"]["state"].as_str() {
                None => {
                    let (_, slots) = self.get(&format!("/api/repos/{id}/slots")).await;
                    return json!({"repo": repo, "slots": slots});
                }
                Some("failed") => panic!("clone failed: {repo}"),
                _ => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
        panic!("timed out waiting for the clone of {id}");
    }

    async fn new_task(&self, repo_id: &str, prompt: &str) -> Value {
        let (st, v) = self
            .post(
                "/api/tasks",
                json!({"repo_id": repo_id, "prompt": prompt, "worktree": true}),
            )
            .await;
        assert_eq!(st, 201, "{v}");
        // The response is immediate (`starting`); wait for the worktree lease.
        self.wait_slot(v["id"].as_str().unwrap()).await
    }

    /// Wait until the task holds a slot (its start leases one in the background).
    async fn wait_slot(&self, id: &str) -> Value {
        let mut last = Value::Null;
        for _ in 0..200 {
            last = self.task(id).await;
            if last["slot_id"].is_string() {
                return last;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("task never got a slot: {last}");
    }

    async fn task(&self, id: &str) -> Value {
        let (st, v) = self.get(&format!("/api/tasks/{id}")).await;
        assert_eq!(st, 200, "{v}");
        v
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
}

async fn wait_for<F, Fut>(what: &str, mut f: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    for _ in 0..200 {
        if f().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test]
async fn auth_and_errors() {
    let e = setup().await;
    let r = e
        .http
        .get(format!("{}/api/health", e.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["ok"], true);
    assert_eq!(v["pid"], std::process::id());

    let r = e
        .http
        .get(format!("{}/api/repos", e.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["error"]["code"], "unauthorized");
    let r = e
        .http
        .get(format!("{}/api/repos?token={TOKEN}", e.base))
        .send()
        .await
        .unwrap();
    // `?token=` only opens the WebSocket (`/api/events`), never plain requests.
    assert_eq!(r.status(), 401);
    let r = e
        .http
        .get(format!("{}/api/repos", e.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let r = e
        .http
        .get(format!("{}/api/repos", e.base))
        .bearer_auth("wrong")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    // internal endpoints need the token too
    let r = e
        .http
        .post(format!("{}/internal/snapshot", e.base))
        .json(&json!({"task_id": "x"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);

    let (st, v) = e.get("/api/tasks/nope").await;
    assert_eq!(st, 404);
    assert_eq!(v["error"]["code"], "not_found");
    let (st, v) = e.get("/api/nonsense").await;
    assert_eq!(st, 404);
    assert_eq!(v["error"]["code"], "not_found");
    let (st, v) = e.post("/api/tasks", json!({"nope": 1})).await;
    assert_eq!(st, 400);
    assert_eq!(v["error"]["code"], "bad_request");

    // SPA placeholder page when no web build is configured
    let r = e.http.get(format!("{}/", e.base)).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert!(r.text().await.unwrap().contains("npm run build"));
}

/// Freeing disk space removes the unused slots (with their build output) and trash leftovers,
/// never a leased one; a dry run only reports.
#[tokio::test]
async fn prune_worktrees_removes_unused_slots_only() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let root = PathBuf::from(repo["repo"]["root_path"].as_str().unwrap());
    let t = e.new_task(&rid, "busy").await;
    let leased = e.slot_path(&rid, &t).await;
    let (_, slots) = e.get(&format!("/api/repos/{rid}/slots")).await;
    let free: Vec<PathBuf> = slots
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["state"] == "free")
        .map(|s| PathBuf::from(s["path"].as_str().unwrap()))
        .collect();
    assert_eq!(free.len(), 1, "{slots}");
    std::fs::create_dir_all(free[0].join(".git-ignored-build")).unwrap();
    std::fs::write(free[0].join(".git-ignored-build/blob"), vec![0u8; 4096]).unwrap();
    let left = root.join("wt/.trash/03-123");
    std::fs::create_dir_all(&left).unwrap();
    std::fs::write(left.join("x"), vec![0u8; 1000]).unwrap();

    let (st, dry) = e.post("/api/worktrees/prune?dry_run=true", json!({})).await;
    assert_eq!(st, 200, "{dry}");
    assert_eq!(dry["dry_run"], true);
    assert_eq!(
        dry["repos"][0]["slots"].as_array().unwrap().len(),
        1,
        "{dry}"
    );
    assert_eq!(dry["repos"][0]["trash"], 1, "{dry}");
    assert!(dry["bytes"].as_u64().unwrap() >= 5096, "{dry}");
    assert!(free[0].exists() && left.exists());

    let (st, v) = e.post("/api/worktrees/prune", json!({})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["bytes"], dry["bytes"], "{v}");
    let (_, slots) = e.get(&format!("/api/repos/{rid}/slots")).await;
    assert_eq!(
        slots.as_array().unwrap().len(),
        1,
        "only the leased slot: {slots}"
    );
    wait_for("trash purged", || async {
        !free[0].exists() && !left.exists()
    })
    .await;
    assert!(leased.join("README.md").exists());
    // Nothing left: an empty answer.
    let (_, v) = e.post("/api/worktrees/prune?dry_run=true", json!({})).await;
    assert_eq!(v["repos"], json!([]), "{v}");
}

/// A `wt/.trash` that is a symlink is not looked into, so nothing behind it gets deleted.
#[tokio::test]
async fn prune_worktrees_ignores_a_symlinked_trash() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let root = PathBuf::from(repo["repo"]["root_path"].as_str().unwrap());
    let elsewhere = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(elsewhere.path().join("keep")).unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), root.join("wt/.trash")).unwrap();

    let (st, dry) = e.post("/api/worktrees/prune?dry_run=true", json!({})).await;
    assert_eq!(st, 200, "{dry}");
    let trashed: u64 = dry["repos"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["trash"].as_u64())
        .sum();
    assert_eq!(trashed, 0, "{dry}");
}

/// Credentials in a remote URL are kept for git but never shown or recorded; a client retries a
/// failed clone with the URL as it was shown.
#[tokio::test]
async fn remote_url_credentials_are_not_shown_or_recorded() {
    let e = setup().await;
    let mut events = e.state.bus.subscribe();
    // Nothing listens on port 1: the clone fails at once.
    let secret = "https://bob:s3cret@127.0.0.1:1/owner/proj.git";
    let shown = "https://127.0.0.1:1/owner/proj.git";
    let (st, v) = e.post("/api/repos", json!({"remote_url": secret})).await;
    assert_eq!(st, 202, "{v}");
    assert_eq!(v["repo"]["remote_url"], shown, "{v}");
    let id = orochi_core::RepoId(v["repo"]["id"].as_str().unwrap().to_string());
    let failed = || async {
        let (_, list) = e.get("/api/repos").await;
        assert!(!list.to_string().contains("s3cret"), "{list}");
        list[0]["clone"]["state"] == "failed"
    };
    wait_for("the clone to fail", failed).await;
    let (st, v) = e.post("/api/repos", json!({"remote_url": secret})).await;
    assert_eq!(st, 202, "{v}");
    wait_for("the retry to fail", failed).await;

    // Retrying with the shown URL clones with the stored one.
    let (st, v) = e.post("/api/repos", json!({"remote_url": shown})).await;
    assert_eq!(st, 202, "{v}");
    assert_eq!(v["repo"]["id"], id.to_string().as_str(), "{v}");
    wait_for("the second retry to fail", failed).await;
    assert_eq!(e.store.get_repo(&id).await.unwrap().remote_url, secret);

    let (st, v) = e.req("DELETE", &format!("/api/repos/{id}"), None).await;
    assert_eq!(st, 204, "{v}");
    let audit = e.store.list_audit(None, 100).await.unwrap();
    assert!(audit.iter().any(|a| a.kind == "repo_removed"));
    assert!(!format!("{audit:?}").contains("s3cret"), "{audit:?}");
    while let Ok(ev) = events.try_recv() {
        let ev = serde_json::to_string(&ev).unwrap();
        assert!(!ev.contains("s3cret"), "{ev}");
    }
}

#[tokio::test]
async fn repo_add_duplicate_and_discover() {
    let e = setup().await;
    let v = e.add_repo().await;
    assert_eq!(v["repo"]["name"], "proj");
    assert_eq!(v["repo"]["default_branch"], "main");
    assert_eq!(v["slots"].as_array().unwrap().len(), 2);
    assert_eq!(v["slots"][0]["state"], "free");

    let (st, v) = e
        .post(
            "/api/repos",
            json!({"remote_url": e.remote.display().to_string()}),
        )
        .await;
    assert_eq!(st, 409, "{v}");

    let (_, list) = e.get("/api/repos").await;
    assert_eq!(list.as_array().unwrap().len(), 1);

    let (st, v) = e.post("/api/repos/discover", json!({})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["already_known"], 1);
    assert_eq!(v["imported"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn an_oversized_pool_is_refused() {
    let e = setup().await;
    let remote = e.remote.display().to_string();
    let (st, v) = e
        .post("/api/repos", json!({"remote_url": remote, "pool_size": 65}))
        .await;
    assert_eq!(st, 400, "{v}");
    assert!(v.to_string().contains("at most 64"), "{v}");
    let (_, list) = e.get("/api/repos").await;
    assert_eq!(list.as_array().unwrap().len(), 0);
}

/// A remote `<base>/<owner>/proj` (host `local`, owner `<owner>`).
fn make_owned_remote(base: &Path, owner: &str) -> PathBuf {
    let dir = base.join(format!("{owner}-tmp"));
    let made = make_remote(&dir);
    let remote = base.join(owner).join("proj");
    std::fs::create_dir_all(remote.parent().unwrap()).unwrap();
    std::fs::rename(&made, &remote).unwrap();
    remote
}

#[tokio::test]
async fn flat_repos_layout_and_discover_both_layouts() {
    let e = setup().await;
    // Added under the host layout first: keeps its path.
    e.state.set_config(Config {
        repos_layout: orochi_core::config::ReposLayout::Host,
        ..e.config.clone()
    });
    let host = e.add_repo().await;
    let root = e.config.repos_root.clone();
    assert_eq!(
        PathBuf::from(host["repo"]["root_path"].as_str().unwrap()),
        root.join("local/origin/proj")
    );
    e.state.set_config(Config {
        repos_layout: orochi_core::config::ReposLayout::Flat,
        ..e.config.clone()
    });
    let base = e.remote.parent().unwrap().parent().unwrap().to_path_buf();
    let mut paths = Vec::new();
    for owner in ["alice", "bob"] {
        let remote = make_owned_remote(&base, owner);
        let (st, v) = e
            .post(
                "/api/repos",
                json!({"remote_url": remote.display().to_string()}),
            )
            .await;
        assert_eq!(st, 202, "{v}");
        let ready = e.wait_repo_ready(v["repo"]["id"].as_str().unwrap()).await;
        assert_eq!(ready["repo"]["name"], "proj");
        assert_eq!(ready["slots"].as_array().unwrap().len(), 2);
        paths.push(PathBuf::from(ready["repo"]["root_path"].as_str().unwrap()));
    }
    // The first takes `<root>/proj`; the second clashes and gets `-<owner>`.
    assert_eq!(paths, vec![root.join("proj"), root.join("proj-bob")]);
    assert!(root.join("proj/.bare").is_dir());

    // A fresh daemon discovers both layouts.
    let e2 = setup().await;
    let (st, v) = e2
        .post(
            "/api/repos/discover",
            json!({"path": root.display().to_string()}),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    let mut found: Vec<(String, String)> = v["imported"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["full_name"].as_str().unwrap_or("").to_string(),
                r["root_path"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    found.sort();
    assert_eq!(
        found,
        vec![
            (
                "alice/proj".to_string(),
                root.join("proj").display().to_string()
            ),
            (
                "bob/proj".to_string(),
                root.join("proj-bob").display().to_string()
            ),
            (
                "origin/proj".to_string(),
                root.join("local/origin/proj").display().to_string()
            ),
        ]
    );
}

#[tokio::test]
async fn task_flow_snapshots_and_diff() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();

    let t = e
        .new_task(&rid, "Fix the flaky test\nmore detail here")
        .await;
    assert_eq!(t["title"], "Fix the flaky test");
    let tid = t["id"].as_str().unwrap().to_string();
    let v = e.wait_turns(&tid, 1).await;
    assert_eq!(v["branch"], "tester/fix-the-flaky-test");
    assert!(v["base_commit"].is_string());
    assert_eq!(v["turn"], "me");
    assert_eq!(v["repo_name"], "proj");
    assert!(v["slot_id"].is_string());

    // transcript: user prompt, init note, assistant reply
    let (st, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
    assert_eq!(st, 200);
    let entries = tr["entries"].as_array().unwrap();
    assert_eq!(entries[0]["type"], "user_message");
    assert_eq!(entries[0]["seq"], 1);
    assert!(entries.iter().any(|x| x["type"] == "assistant_text"
        && x["partial"] == false
        && x["text"].as_str().unwrap().contains("Fix the flaky test")));
    assert_eq!(tr["last_seq"], entries.last().unwrap()["seq"]);
    let (_, after) = e
        .get(&format!(
            "/api/tasks/{tid}/transcript?after={}",
            tr["last_seq"]
        ))
        .await;
    assert_eq!(after["entries"].as_array().unwrap().len(), 0);

    // an idle task is my turn but not an inbox item (nothing to act on)
    let (_, inbox) = e.get("/api/inbox").await;
    assert!(!inbox
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["task_id"] == tid.as_str()));

    // agent "edits" a file, then a second turn snapshots it
    let slot = e.slot_path(&rid, &v).await;
    std::fs::write(slot.join("hello.txt"), "hi\n").unwrap();
    let (st, m) = e
        .post(
            &format!("/api/tasks/{tid}/messages"),
            json!({"text": "go on"}),
        )
        .await;
    assert_eq!(st, 202, "{m}");
    assert_eq!(m["queued"], false);
    assert_eq!(m["entry"]["type"], "user_message");
    e.wait_turns(&tid, 2).await;
    assert!(e.fake.sent().contains(&"go on".to_string()));

    let (_, turns) = e.get(&format!("/api/tasks/{tid}/turns")).await;
    let turns = turns.as_array().unwrap();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0]["n"], 1);
    assert_eq!(turns[0]["files_touched"], json!([]));
    assert_eq!(turns[1]["files_touched"], json!(["hello.txt"]));
    assert!(turns[1]["snapshot_ref"].is_string());

    // diffs
    let (st, d) = e
        .get(&format!("/api/tasks/{tid}/diff?from=turn:1&to=turn:2"))
        .await;
    assert_eq!(st, 200, "{d}");
    assert_eq!(d["task_id"], tid.as_str());
    assert_eq!(d["files"][0]["path"], "hello.txt");
    assert_eq!(d["files"][0]["status"], "added");
    assert_eq!(d["stats"]["files"], 1);
    let (_, d) = e.get(&format!("/api/tasks/{tid}/diff")).await;
    assert_eq!(d["from"], "base");
    assert_eq!(d["to"], "live");
    assert_eq!(d["files"][0]["path"], "hello.txt");
    assert_eq!(d["files"][0]["hunks"][0]["lines"][0]["kind"], "add");
    let (st, _) = e.get(&format!("/api/tasks/{tid}/diff?from=bogus")).await;
    assert_eq!(st, 400);
    // file lines for expand-context: live and snapshot sides, ranges, traversal rejected
    let (st, f) = e
        .get(&format!("/api/tasks/{tid}/file?path=hello.txt"))
        .await;
    assert_eq!(st, 200, "{f}");
    let total = f["total"].as_u64().unwrap();
    assert!(total >= 1);
    assert_eq!(f["lines"].as_array().unwrap().len() as u64, total);
    let (_, f2) = e
        .get(&format!(
            "/api/tasks/{tid}/file?path=hello.txt&rev=turn:2&start=1&end=1"
        ))
        .await;
    assert_eq!(f2["lines"].as_array().unwrap().len(), 1);
    assert_eq!(f2["lines"][0], f["lines"][0]);
    assert_eq!(f2["total"], f["total"]);
    let (st, _) = e.get(&format!("/api/tasks/{tid}/file?path=../x")).await;
    assert_eq!(st, 400);
    let (st, _) = e
        .get(&format!("/api/tasks/{tid}/file?path=/etc/passwd"))
        .await;
    assert_eq!(st, 400);
    let (st, _) = e.get(&format!("/api/tasks/{tid}/file")).await;
    assert_eq!(st, 400);
    let (st, _) = e.get(&format!("/api/tasks/{tid}/diff?to=turn:9")).await;
    assert_eq!(st, 404);

    // seen
    let (st, s) = e.post(&format!("/api/tasks/{tid}/seen"), json!({})).await;
    assert_eq!(st, 200);
    assert_eq!(s["seen_turn"], 2);
    let (_, d) = e
        .get(&format!("/api/tasks/{tid}/diff?from=seen&to=live"))
        .await;
    assert_eq!(d["files"].as_array().unwrap().len(), 0);

    // usage + interrupt + list filters
    let (st, u) = e.get("/api/usage").await;
    assert_eq!(st, 200);
    assert!(u["days"].is_array() && u["total"]["cost_usd"].is_number());
    let (st, i) = e
        .post(&format!("/api/tasks/{tid}/interrupt"), json!({}))
        .await;
    assert_eq!((st, i["ok"].clone()), (200, json!(true)));
    let (_, list) = e.get(&format!("/api/tasks?repo_id={rid}&turn=me")).await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    let (_, list) = e.get("/api/tasks?turn=agent").await;
    assert_eq!(list.as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn streaming_transcript_mapping() {
    use orochi_core::Usage;
    let fake = FakeHarness::scripted(vec![vec![
        HarnessEvent::AssistantText {
            delta: "Hel".into(),
        },
        HarnessEvent::AssistantText { delta: "lo".into() },
        HarnessEvent::ToolUse {
            id: "toolu_1".into(),
            name: "Bash".into(),
            input: json!({"command": "ls"}),
            parent: None,
        },
        HarnessEvent::ToolResult {
            id: "toolu_1".into(),
            ok: true,
            summary: "a b".into(),
            parent: None,
        },
        HarnessEvent::AssistantText {
            delta: "done".into(),
        },
        HarnessEvent::TurnEnd {
            stop_reason: "end_turn".into(),
            usage: Usage {
                input_tokens: 10,
                output_tokens: 5,
                cost_usd: 0.25,
                ..Usage::default()
            },
        },
    ]]);
    let e = setup_with(fake, 1).await;
    let repo = e.add_repo().await;
    let t = e
        .new_task(repo["repo"]["id"].as_str().unwrap(), "hello")
        .await;
    let tid = t["id"].as_str().unwrap();
    e.wait_turns(tid, 1).await;
    let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
    let kinds: Vec<(String, String)> = tr["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| x["type"] != "system")
        .map(|x| {
            (
                x["type"].as_str().unwrap().to_string(),
                x["text"]
                    .as_str()
                    .or(x["tool_use_id"].as_str())
                    .unwrap_or("")
                    .to_string(),
            )
        })
        .collect();
    assert_eq!(
        kinds,
        vec![
            ("user_message".into(), "hello".into()),
            ("assistant_text".into(), "Hello".into()),
            ("tool_use".into(), "toolu_1".into()),
            ("tool_result".into(), "toolu_1".into()),
            ("assistant_text".into(), "done".into()),
        ]
    );
    assert!(tr["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| x["type"] == "assistant_text")
        .all(|x| x["partial"] == false));
    let (_, u) = e.get("/api/usage").await;
    assert_eq!(u["total"]["output_tokens"], 5);
    assert_eq!(u["days"][0]["sessions"], 1);
    let (_, turns) = e.get(&format!("/api/tasks/{tid}/turns")).await;
    assert_eq!(turns[0]["usage"]["cost_usd"], 0.25);
    assert_eq!(turns[0]["summary"], "Hellodone");
}

#[tokio::test]
async fn task_usage_tracks_context_and_sums_cost_across_turns() {
    use orochi_core::Usage;
    let turn = |ctx: u64, window: Option<u64>, cost: f64| {
        let mut v = vec![HarnessEvent::Context {
            tokens: Some(ctx),
            window: None,
        }];
        if let Some(w) = window {
            v.push(HarnessEvent::Context {
                tokens: None,
                window: Some(w),
            });
        }
        v.push(HarnessEvent::TurnEnd {
            stop_reason: "end_turn".into(),
            usage: Usage {
                input_tokens: 10,
                output_tokens: 5,
                cache_read_tokens: 100,
                cache_creation_tokens: 7,
                cost_usd: cost,
            },
        });
        v
    };
    let fake = FakeHarness::scripted(vec![
        turn(40_000, Some(200_000), 0.25),
        // compaction: the next prompt is much smaller
        turn(10_000, None, 0.5),
    ]);
    let e = setup_with(fake, 1).await;
    let repo = e.add_repo().await;
    let t = e
        .new_task(repo["repo"]["id"].as_str().unwrap(), "hello")
        .await;
    let tid = t["id"].as_str().unwrap();
    let v = e.wait_turns(tid, 1).await;
    let u = &v["usage"];
    assert_eq!(u["context_tokens"], 40_000);
    assert_eq!(u["context_window"], 200_000);
    assert_eq!(u["context_pct"], 20.0);
    assert_eq!(u["context_window_assumed"], false);
    assert_eq!(u["cost_usd"], 0.25);
    let (st, _) = e
        .post(
            &format!("/api/tasks/{tid}/messages"),
            json!({"text": "more"}),
        )
        .await;
    assert_eq!(st, 202);
    let v = e.wait_turns(tid, 2).await;
    let u = &v["usage"];
    assert_eq!(
        u["context_tokens"], 10_000,
        "context is the latest, not summed"
    );
    // The window reported earlier is remembered for the session.
    assert_eq!(u["context_window"], 200_000);
    assert_eq!(u["context_pct"], 5.0);
    assert_eq!(u["cost_usd"], 0.75);
    assert_eq!(u["input_tokens"], 20);
    assert_eq!(u["output_tokens"], 10);
    assert_eq!(u["cache_read_tokens"], 200);
    assert_eq!(u["cache_write_tokens"], 14);
}

#[tokio::test]
async fn thinking_is_coalesced_and_closed() {
    use orochi_core::Usage;
    let fake = FakeHarness::scripted(vec![vec![
        HarnessEvent::Thinking { delta: "".into() },
        HarnessEvent::Thinking {
            delta: "let me ".into(),
        },
        HarnessEvent::Thinking {
            delta: "think".into(),
        },
        HarnessEvent::AssistantText { delta: "ok".into() },
        HarnessEvent::TurnEnd {
            stop_reason: "end_turn".into(),
            usage: Usage::default(),
        },
    ]]);
    let e = setup_with(fake, 1).await;
    let repo = e.add_repo().await;
    let t = e
        .new_task(repo["repo"]["id"].as_str().unwrap(), "hello")
        .await;
    let tid = t["id"].as_str().unwrap();
    e.wait_turns(tid, 1).await;
    let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
    let entries = tr["entries"].as_array().unwrap();
    let th: Vec<_> = entries.iter().filter(|x| x["type"] == "thinking").collect();
    assert_eq!(th.len(), 1, "{entries:?}");
    assert_eq!(th[0]["text"], "let me think");
    assert_eq!(th[0]["partial"], false);
    assert!(th[0]["duration_ms"].is_u64());
    let pos = |ty: &str| entries.iter().position(|x| x["type"] == ty).unwrap();
    assert!(pos("thinking") < pos("assistant_text"));
}

/// A complete text is closed at once, not when the agent's next output arrives: a long tool call
/// in the same message takes a while to write, and is only reported when it is complete.
#[tokio::test]
async fn text_closes_at_the_end_of_its_block() {
    let fake = FakeHarness::scripted(vec![vec![]]);
    let probe = fake.clone();
    let (e, tid) = running_task(fake).await;
    let texts = || async {
        let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
        tr["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|x| x["type"] == "assistant_text")
            .map(|x| {
                (
                    x["text"].as_str().unwrap().to_string(),
                    x["partial"] == true,
                )
            })
            .collect::<Vec<_>>()
    };
    probe.emit(HarnessEvent::AssistantText {
        delta: "one".into(),
    });
    wait_for("streaming text", || async {
        texts().await == [("one".to_string(), true)]
    })
    .await;
    probe.emit(HarnessEvent::BlockEnd);
    wait_for("closed text", || async {
        texts().await == [("one".to_string(), false)]
    })
    .await;
    assert_eq!(e.task(&tid).await["agent_state"], "running");
    // The next text of the turn is an entry of its own.
    probe.emit(HarnessEvent::AssistantText {
        delta: "two".into(),
    });
    wait_for("second text", || async {
        texts().await == [("one".to_string(), false), ("two".to_string(), true)]
    })
    .await;
}

#[tokio::test]
async fn permission_roundtrip() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let t = e
        .new_task(repo["repo"]["id"].as_str().unwrap(), "do things")
        .await;
    let tid = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&tid, 1).await;
    let session = e
        .store
        .latest_session_for_task(&TaskId(tid.clone()))
        .await
        .unwrap()
        .unwrap();

    let input = json!({"file_path": "/x/hello.txt", "content": "hi\n"});
    let body = json!({"session_id": session.id, "tool_name": "Write", "input": input, "tool_use_id": "toolu_9"});
    let agent = e.state.session_token_for_test(&session.id);
    let (http, base) = (e.http.clone(), e.base.clone());
    let b = body.clone();
    let pending = tokio::spawn(async move {
        http.post(format!("{base}/internal/permissions"))
            .bearer_auth(agent)
            .json(&b)
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    });

    let mut perm = Value::Null;
    for _ in 0..100 {
        let (_, list) = e.get("/api/permissions").await;
        if let Some(p) = list.as_array().and_then(|a| a.first()) {
            perm = p.clone();
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(perm["tool"], "Write", "no pending permission appeared");
    assert_eq!(perm["task_id"], tid.as_str());
    assert_eq!(perm["input"], input);
    let pid = perm["id"].as_str().unwrap();
    assert!(!pending.is_finished(), "long-poll must stay open");

    // The permission is listed a moment before the agent's state changes.
    wait_for("the agent to wait on the permission", || async {
        e.task(&tid).await["agent_state"] == "waiting_permission"
    })
    .await;
    let v = e.task(&tid).await;
    assert_eq!(v["pending_permissions"], 1);
    assert_eq!(v["turn"], "me");
    let (_, inbox) = e.get("/api/inbox").await;
    assert!(inbox
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["kind"] == "permission" && i["permission_id"] == pid));
    let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
    assert!(tr["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x["type"] == "permission_prompt"
            && x["permission_id"] == pid
            && x["decision"].is_null()));

    // `remember` is gone: `true` is refused, the prompt stays open, `false` is harmless.
    let (st, r) = e
        .post(
            &format!("/api/permissions/{pid}"),
            json!({"decision": "allow", "remember": true}),
        )
        .await;
    assert_eq!(st, 400, "{r}");
    assert!(r["error"]["message"]
        .as_str()
        .unwrap()
        .contains("remember is no longer supported"));
    assert!(
        !pending.is_finished(),
        "a refused decision leaves it pending"
    );
    assert_eq!(e.task(&tid).await["pending_permissions"], 1);
    let (st, r) = e
        .post(
            &format!("/api/permissions/{pid}"),
            json!({"decision": "allow", "remember": false}),
        )
        .await;
    assert_eq!((st, r["ok"].clone()), (200, json!(true)));
    let res = tokio::time::timeout(Duration::from_secs(5), pending)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(res, json!({"behavior": "allow", "updatedInput": input}));

    let (st, r) = e
        .post(
            &format!("/api/permissions/{pid}"),
            json!({"decision": "deny"}),
        )
        .await;
    assert_eq!(st, 409, "{r}");
    let (st, _) = e
        .post("/api/permissions/nonexistent", json!({"decision": "deny"}))
        .await;
    assert_eq!(st, 404);
    let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
    assert!(tr["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x["type"] == "permission_prompt" && x["decision"] == "allow"));
    assert_eq!(e.task(&tid).await["pending_permissions"], 0);

    // An identical call is prompted again: nothing is remembered.
    let (http, base, agent, b) = (
        e.http.clone(),
        e.base.clone(),
        e.state.session_token_for_test(&session.id),
        body.clone(),
    );
    let again = tokio::spawn(async move {
        http.post(format!("{base}/internal/permissions"))
            .bearer_auth(agent)
            .json(&b)
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    });
    let mut pid_again = String::new();
    for _ in 0..100 {
        let (_, list) = e.get("/api/permissions").await;
        if let Some(p) = list.as_array().and_then(|a| a.first()) {
            pid_again = p["id"].as_str().unwrap().to_string();
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!pid_again.is_empty(), "the repeat must prompt again");
    e.post(
        &format!("/api/permissions/{pid_again}"),
        json!({"decision": "deny"}),
    )
    .await;
    let res = tokio::time::timeout(Duration::from_secs(5), again)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(res["behavior"], "deny");

    // a different tool: deny with a message
    let agent = e.state.session_token_for_test(&session.id);
    let (http, base) = (e.http.clone(), e.base.clone());
    let b =
        json!({"session_id": session.id, "tool_name": "Bash", "input": {"command": "rm -rf x"}});
    let pending = tokio::spawn(async move {
        http.post(format!("{base}/internal/permissions"))
            .bearer_auth(agent)
            .json(&b)
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    });
    let mut pid2 = String::new();
    for _ in 0..100 {
        let (_, list) = e.get("/api/permissions").await;
        if let Some(p) = list.as_array().and_then(|a| a.first()) {
            pid2 = p["id"].as_str().unwrap().to_string();
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!pid2.is_empty());
    e.post(
        &format!("/api/permissions/{pid2}"),
        json!({"decision": "deny", "message": "too risky"}),
    )
    .await;
    let res = tokio::time::timeout(Duration::from_secs(5), pending)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(res, json!({"behavior": "deny", "message": "too risky"}));

    // audit trail has the decisions
    let audit = e
        .store
        .list_audit(Some("permission_decision"), 10)
        .await
        .unwrap();
    assert!(audit.len() >= 3, "{audit:?}");
}

#[tokio::test]
async fn ask_user_question_is_answered_through_its_permission() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let t = e
        .new_task(repo["repo"]["id"].as_str().unwrap(), "ask me")
        .await;
    let tid = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&tid, 1).await;
    let session = e
        .store
        .latest_session_for_task(&TaskId(tid.clone()))
        .await
        .unwrap()
        .unwrap();
    let input = json!({"questions": [
        {"question": "Which target?", "header": "Target", "multiSelect": false,
         "options": [{"label": "A PR number", "description": "x"}, {"label": "A local branch", "description": "y"}]},
        {"question": "Which checks?", "header": "Checks", "multiSelect": true,
         "options": [{"label": "Tests", "description": ""}, {"label": "Lint", "description": ""}]}
    ]});
    let ask = |input: Value| {
        let (http, base, sid) = (e.http.clone(), e.base.clone(), session.id.clone());
        let agent = e.state.session_token_for_test(&session.id);
        tokio::spawn(async move {
            http.post(format!("{base}/internal/permissions"))
                .bearer_auth(agent)
                .json(&json!({"session_id": sid, "tool_name": "AskUserQuestion", "input": input}))
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        })
    };
    let pending_id = || async {
        for _ in 0..100 {
            let (_, list) = e.get("/api/permissions").await;
            if let Some(p) = list.as_array().and_then(|a| a.first()) {
                return p["id"].as_str().unwrap().to_string();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no pending question");
    };
    let pending = ask(input.clone());
    let pid = pending_id().await;

    // Bad answers are rejected and leave the question pending.
    for bad in [
        json!({"decision": "allow", "answers": {"Nope?": "x"}}),
        json!({"decision": "allow", "answers": {"Which target?": ""}}),
        json!({"decision": "allow", "answers": {}}),
        json!({"decision": "deny", "answers": {"Which target?": "A PR number"}}),
    ] {
        let (st, r) = e.post(&format!("/api/permissions/{pid}"), bad).await;
        assert_eq!(st, 400, "{r}");
    }
    assert!(!pending.is_finished());

    let answers = json!({"Which target?": "PR 42", "Which checks?": "Tests, Lint"});
    let (st, r) = e
        .post(
            &format!("/api/permissions/{pid}"),
            json!({"decision": "allow", "answers": answers}),
        )
        .await;
    assert_eq!(st, 200, "{r}");
    let res = tokio::time::timeout(Duration::from_secs(5), pending)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(res["behavior"], "allow");
    assert_eq!(res["updatedInput"]["answers"], answers);
    assert_eq!(res["updatedInput"]["questions"], input["questions"]);
    // The transcript shows the answers with the question.
    let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
    let entry = tr["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["type"] == "permission_prompt" && x["permission_id"] == pid.as_str())
        .unwrap()
        .clone();
    assert_eq!(entry["decision"], "allow");
    assert_eq!(entry["input"]["answers"], answers);

    // Never remembered: the next question asks again.
    let pending = ask(input.clone());
    let pid = pending_id().await;
    let (st, _) = e
        .post(
            &format!("/api/permissions/{pid}"),
            json!({"decision": "deny", "message": "skip"}),
        )
        .await;
    assert_eq!(st, 200);
    let res = tokio::time::timeout(Duration::from_secs(5), pending)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(res["behavior"], "deny");

    // A message I send while it is asking skips the question: the agent reads that instead.
    let pending = ask(input.clone());
    let pid = pending_id().await;
    let (st, r) = e
        .post(
            &format!("/api/tasks/{tid}/messages"),
            json!({"text": "never mind, do B"}),
        )
        .await;
    assert!((200..300).contains(&st), "{st} {r}");
    let res = tokio::time::timeout(Duration::from_secs(5), pending)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(res["behavior"], "deny");
    assert!(
        res["message"]
            .as_str()
            .unwrap()
            .contains("instead of answering"),
        "{res}"
    );
    let (_, list) = e.get("/api/permissions").await;
    assert!(
        !list
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == pid.as_str()),
        "{list}"
    );
}

#[tokio::test]
async fn dropped_longpoll_denies_permission() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let t = e.new_task(repo["repo"]["id"].as_str().unwrap(), "x").await;
    let tid = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&tid, 1).await;
    let session = e
        .store
        .latest_session_for_task(&TaskId(tid.clone()))
        .await
        .unwrap()
        .unwrap();
    let http = e.http.clone();
    let url = format!("{}/internal/permissions", e.base);
    let agent = e.state.session_token_for_test(&session.id);
    let b = json!({"session_id": session.id, "tool_name": "Bash", "input": {"command": "ls -la"}});
    let h = tokio::spawn(async move {
        let _ = http.post(url).bearer_auth(agent).json(&b).send().await;
    });
    wait_for("pending permission", || async {
        !e.get("/api/permissions")
            .await
            .1
            .as_array()
            .unwrap()
            .is_empty()
    })
    .await;
    h.abort(); // client goes away
    wait_for("permission auto-denied", || async {
        e.get("/api/permissions")
            .await
            .1
            .as_array()
            .unwrap()
            .is_empty()
    })
    .await;
    assert_ne!(e.task(&tid).await["agent_state"], "waiting_permission");
}

#[tokio::test]
async fn done_releases_slot_and_trims_the_extra_one() {
    let e = setup_with(FakeHarness::new(), 1).await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let a = e.new_task(&rid, "task a").await;
    let aid = a["id"].as_str().unwrap().to_string();
    assert!(a["slot_id"].is_string());
    // pool_size is 1 and slot 00 is taken: B gets a new slot instead of queueing
    let b = e.new_task(&rid, "task b").await;
    let bid = b["id"].as_str().unwrap().to_string();
    assert_eq!(b["slot_name"], "01");
    let av = e.wait_turns(&aid, 1).await;
    e.wait_turns(&bid, 1).await;

    // unsaved work blocks `done` unless forced
    let slot = e.slot_path(&rid, &av).await;
    std::fs::write(slot.join("scratch.txt"), "wip").unwrap();
    let (st, err) = e.post(&format!("/api/tasks/{aid}/done"), json!({})).await;
    assert_eq!(st, 409, "{err}");
    assert_eq!(err["error"]["code"], "conflict");
    assert!(err["error"]["message"]
        .as_str()
        .unwrap()
        .contains("uncommitted"));
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap()
            .contains("scratch.txt"),
        "names the files: {err}"
    );
    let (st, done) = e
        .post(&format!("/api/tasks/{aid}/done?force=true"), Value::Null)
        .await;
    assert_eq!(st, 200, "{done}");
    assert_eq!(done["turn"], "nobody");
    assert!(done["done_at"].is_string());
    assert!(done["slot_id"].is_null());

    // B keeps running in 01. One slot is leased, so up to max(pool_size, 2 x 1) = 2 free ones
    // are kept: the released 00 stays for new work.
    let bv = e.task(&bid).await;
    assert_eq!(bv["slot_name"], "01");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(slot.exists(), "free slot within allowance is kept");
    let slots = e.get(&format!("/api/repos/{rid}/slots")).await.1;
    assert_eq!(slots.as_array().unwrap().len(), 2, "{slots}");
    // `done` archives: A is gone from the default list, present under archived
    assert!(done["archived_at"].is_string());
    let (_, list) = e.get("/api/tasks").await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    let (_, list) = e.get("/api/tasks?archived=all").await;
    assert_eq!(list.as_array().unwrap().len(), 2);
    // A's snapshot refs are kept (retention 7d) and idempotent done works
    let (st, _) = e.post(&format!("/api/tasks/{aid}/done"), json!({})).await;
    assert_eq!(st, 200);
    // a finished task's diff still works from snapshots (`to=live` means the latest snapshot)
    let (st, d) = e.get(&format!("/api/tasks/{aid}/diff")).await;
    assert_eq!(st, 200, "{d}");
    assert!(d["to_commit"].is_string());
    let (st, _) = e
        .get(&format!("/api/tasks/{aid}/diff?from=turn:0&to=turn:1"))
        .await;
    assert_eq!(st, 200);
    // messaging a done task is a conflict
    let (st, _) = e
        .post(&format!("/api/tasks/{aid}/messages"), json!({"text": "x"}))
        .await;
    assert_eq!(st, 409);
    assert!(e.fake.started() == 2);
    // done B cleanly (no changes)
    let (st, d) = e
        .post(&format!("/api/tasks/{bid}/done"), json!({"force": false}))
        .await;
    assert_eq!(st, 200, "{d}");
    // Nothing leased now: only pool_size (1) free slot is kept, the other (highest name) goes.
    wait_for("extra slot trimmed", || async {
        e.get(&format!("/api/repos/{rid}/slots"))
            .await
            .1
            .as_array()
            .unwrap()
            .len()
            == 1
    })
    .await;
    let slots = e.get(&format!("/api/repos/{rid}/slots")).await.1;
    assert_eq!(slots[0]["state"], "free");
    assert_eq!(slots[0]["name"], "00");
}

#[tokio::test]
async fn done_with_a_deleted_worktree_needs_no_force() {
    let e = setup_with(FakeHarness::new(), 1).await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let a = e.new_task(&rid, "task a").await;
    let aid = a["id"].as_str().unwrap().to_string();
    let av = e.wait_turns(&aid, 1).await;
    let slot = e.slot_path(&rid, &av).await;
    // The worktree is deleted by hand; something leaves an empty folder with settings behind.
    let root = slot.parent().unwrap().parent().unwrap().to_path_buf();
    git(
        &root.join(".bare"),
        &["worktree", "remove", "--force", slot.to_str().unwrap()],
    );
    std::fs::create_dir_all(slot.join(".claude")).unwrap();
    std::fs::write(slot.join(".claude/settings.local.json"), "{}").unwrap();

    let (st, done) = e.post(&format!("/api/tasks/{aid}/done"), json!({})).await;
    assert_eq!(st, 200, "{done}");
    assert!(done["done_at"].is_string());
    assert!(done["slot_id"].is_null());
    assert!(!slot.exists(), "the leftover folder was removed");
    let slots = e.get(&format!("/api/repos/{rid}/slots")).await.1;
    assert!(
        slots
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["path"].as_str() != slot.to_str()),
        "{slots}"
    );
}

#[tokio::test]
async fn hook_snapshot_is_idempotent() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let t = e.new_task(&rid, "hook me").await;
    let tid = t["id"].as_str().unwrap().to_string();
    let v = e.wait_turns(&tid, 1).await;
    // the TurnEnd snapshot already covers the tree: hook is a no-op
    let (st, r) = e
        .post(
            "/internal/snapshot",
            json!({"task_id": tid, "reason": "stop"}),
        )
        .await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(r["created"], false);
    assert_eq!(e.task(&tid).await["turn_count"], 1);
    // a change made outside a turn gets one new snapshot, once
    let slot = e.slot_path(&rid, &v).await;
    std::fs::write(slot.join("a.txt"), "a").unwrap();
    let (_, r) = e
        .post(
            "/internal/snapshot",
            json!({"task_id": tid, "reason": "manual"}),
        )
        .await;
    assert_eq!(r["created"], true);
    assert_eq!(r["turn"]["n"], 2);
    assert_eq!(r["turn"]["files_touched"], json!(["a.txt"]));
    let (_, r) = e
        .post(
            "/internal/snapshot",
            json!({"task_id": tid, "reason": "post_tool_use"}),
        )
        .await;
    assert_eq!(r["created"], false);
    assert_eq!(e.task(&tid).await["turn_count"], 2);
    let (st, _) = e
        .post("/internal/snapshot", json!({"task_id": "missing"}))
        .await;
    assert_eq!(st, 404);
}

/// A backgrounded subagent outlives the turn that started it; its edits fire the hook, which
/// must not record each one as a turn (the turn its result starts covers them).
#[tokio::test]
async fn hook_snapshot_waits_for_a_running_subagent() {
    use orochi_core::{SubWorkEvent as W, SubWorkKind, Usage};
    let fake = FakeHarness::scripted(vec![vec![
        HarnessEvent::SubWork(W::Started {
            id: "toolu_agent".into(),
            kind: SubWorkKind::Subagent,
            label: "write the code".into(),
            detail: None,
            backgrounded: true,
        }),
        HarnessEvent::TurnEnd {
            stop_reason: "end_turn".into(),
            usage: Usage::default(),
        },
    ]]);
    let e = setup_with(fake, 1).await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let t = e.new_task(&rid, "delegate").await;
    let tid = t["id"].as_str().unwrap().to_string();
    let v = e.wait_turns(&tid, 1).await;
    let slot = e.slot_path(&rid, &v).await;
    for (i, f) in ["a.txt", "b.txt"].iter().enumerate() {
        std::fs::write(slot.join(f), "x").unwrap();
        let (st, r) = e
            .post(
                "/internal/snapshot",
                json!({"task_id": tid, "reason": "post_tool_use"}),
            )
            .await;
        assert_eq!(st, 200, "{r}");
        assert_eq!(r["created"], false, "edit {i}: {r}");
    }
    assert_eq!(e.task(&tid).await["turn_count"], 1);
    // Once it is done, a hook call snapshots again (both files in one turn).
    e.store
        .with_subwork(&TaskId(tid.clone()), |t| t.end_all(orochi_core::now()));
    let (_, r) = e
        .post(
            "/internal/snapshot",
            json!({"task_id": tid, "reason": "post_tool_use"}),
        )
        .await;
    assert_eq!(r["created"], true, "{r}");
    assert_eq!(r["turn"]["files_touched"], json!(["a.txt", "b.txt"]));
}

/// A message to a task whose session is up is written at once, even while another task's
/// session takes long to start (the spawn lock is global and held through a whole spawn).
#[tokio::test]
async fn send_to_a_live_session_does_not_wait_for_another_spawn() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap();
    let a = e.new_task(rid, "a").await["id"]
        .as_str()
        .unwrap()
        .to_string();
    let b = e.new_task(rid, "b").await["id"]
        .as_str()
        .unwrap()
        .to_string();
    e.wait_turns(&a, 1).await;
    e.wait_turns(&b, 1).await;
    // Both sessions go away; A's comes back, B's next message has to start one.
    assert_eq!(e.state.reap_idle(Duration::ZERO).await, 2);
    let (st, _) = e
        .post(&format!("/api/tasks/{a}/messages"), json!({"text": "wake"}))
        .await;
    assert_eq!(st, 202);
    e.wait_turns(&a, 2).await;
    assert!(e.state.session_handle(&TaskId(b.clone())).is_none());

    e.fake.hold_spawns(true);
    let slow = {
        let (http, url) = (e.http.clone(), format!("{}/api/tasks/{b}/messages", e.base));
        tokio::spawn(async move {
            http.post(url)
                .bearer_auth(TOKEN)
                .json(&json!({"text": "to b"}))
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        })
    };
    wait_for("b's spawn to hang", || async {
        e.fake.spawns_waiting() == 1
    })
    .await;
    let (st, v) = tokio::time::timeout(
        Duration::from_secs(10),
        e.post(&format!("/api/tasks/{a}/messages"), json!({"text": "to a"})),
    )
    .await
    .expect("a send to a live session waited for another task's spawn");
    assert_eq!(st, 202, "{v}");
    e.wait_turns(&a, 3).await;

    e.fake.release_spawns();
    assert_eq!(slow.await.unwrap(), 202);
    e.wait_turns(&b, 2).await;
}

/// The session dies as the message is written to it (a broken pipe): the message goes to a
/// new session instead of being reported as sent and lost.
#[tokio::test]
async fn message_to_a_dying_session_goes_to_a_new_one() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let tid = e
        .new_task(repo["repo"]["id"].as_str().unwrap(), "first")
        .await["id"]
        .as_str()
        .unwrap()
        .to_string();
    e.wait_turns(&tid, 1).await;
    e.fake.fail_sends(1);
    let (st, v) = e
        .post(
            &format!("/api/tasks/{tid}/messages"),
            json!({"text": "again"}),
        )
        .await;
    assert_eq!(st, 202, "{v}");
    e.wait_turns(&tid, 2).await;
    assert_eq!(e.fake.resumed(), vec!["fake-0".to_string()]);
    assert_eq!(e.fake.sent().last().map(String::as_str), Some("again"));
    let users = transcript_users(&e, &tid).await;
    let last = users.last().unwrap();
    assert_eq!(last["text"], "again", "{last}");
    assert!(last.get("withdrawn").is_none(), "{last}");
    assert_eq!(
        users.iter().filter(|u| u["text"] == "again").count(),
        1,
        "recorded once"
    );
}

/// A message no session takes is marked withdrawn and the send fails, so the transcript never
/// shows an undelivered message as sent (and sending it again is not a duplicate).
#[tokio::test]
async fn message_no_session_takes_is_withdrawn_and_the_send_fails() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let tid = e
        .new_task(repo["repo"]["id"].as_str().unwrap(), "first")
        .await["id"]
        .as_str()
        .unwrap()
        .to_string();
    e.wait_turns(&tid, 1).await;
    e.fake.fail_sends(3);
    let (st, v) = e
        .post(
            &format!("/api/tasks/{tid}/messages"),
            json!({"text": "lost?"}),
        )
        .await;
    assert_eq!(st, 409, "{v}");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not delivered")
            || v["error"]["message"]
                .as_str()
                .unwrap()
                .contains("before the message was delivered"),
        "{v}"
    );
    let users = transcript_users(&e, &tid).await;
    let last = users.last().unwrap();
    assert_eq!(last["text"], "lost?", "{last}");
    assert_eq!(last["withdrawn"], true, "{last}");
    assert!(last.get("queued").is_none_or(|q| q == false), "{last}");
    // Sending it again works, and the transcript shows one delivered copy.
    let (st, v) = e
        .post(
            &format!("/api/tasks/{tid}/messages"),
            json!({"text": "lost?"}),
        )
        .await;
    assert_eq!(st, 202, "{v}");
    wait_for("the resent message's turn", || async {
        e.fake.sent().last().map(String::as_str) == Some("lost?")
    })
    .await;
}

#[tokio::test]
async fn reap_resume_and_restart_recovery() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let t = e
        .new_task(repo["repo"]["id"].as_str().unwrap(), "first")
        .await;
    let tid = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&tid, 1).await;
    let task_id = TaskId(tid.clone());

    // idle reap: process goes away, task stays idle
    assert!(e.state.session_handle(&task_id).is_some());
    assert_eq!(e.state.reap_idle(Duration::ZERO).await, 1);
    assert!(e.state.session_handle(&task_id).is_none());
    assert_eq!(e.task(&tid).await["agent_state"], "idle");
    assert!(e.fake.resumed().is_empty());
    // next message transparently resumes it
    let (st, _) = e
        .post(
            &format!("/api/tasks/{tid}/messages"),
            json!({"text": "again"}),
        )
        .await;
    assert_eq!(st, 202);
    e.wait_turns(&tid, 2).await;
    assert_eq!(e.fake.resumed(), vec!["fake-0".to_string()]);

    // daemon restart: processes stop, state stays active, new daemon resumes them
    e.state.shutdown_all().await;
    assert!(e.state.session_handle(&task_id).is_none());
    assert_eq!(e.task(&tid).await["agent_state"], "idle");
    let tmp = e._tmp.path().to_path_buf();
    let state2 = start_state(&e.config, &e.store, &e.fake, &tmp, &e.base).await;
    state2.recover().await.unwrap();
    assert!(state2.session_handle(&task_id).is_some());
    assert_eq!(e.fake.resumed().len(), 2);
    let (queued, _) = state2
        .send_message(&task_id, "after restart".into())
        .await
        .unwrap();
    assert!(!queued);
    wait_for("third turn", || async {
        e.task(&tid).await["turn_count"] == 3
    })
    .await;
}

#[tokio::test]
async fn restart_denies_stale_permissions() {
    let e = setup_with(FakeHarness::new(), 1).await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let a = e.new_task(&rid, "a").await;
    let aid = a["id"].as_str().unwrap().to_string();
    e.wait_turns(&aid, 1).await;
    let b = e.new_task(&rid, "b").await;
    assert!(
        b["slot_id"].is_string(),
        "the pool grows instead of queueing"
    );
    let session = e
        .store
        .latest_session_for_task(&TaskId(aid.clone()))
        .await
        .unwrap()
        .unwrap();
    // leave a permission pending, then "crash" (shutdown_all denies on session end)
    let perm = e
        .store
        .create_permission(
            &TaskId(aid.clone()),
            &session.id,
            "Bash",
            None,
            &json!({"command": "ls"}),
        )
        .await
        .unwrap();
    let tmp = e._tmp.path().to_path_buf();
    let state2 = start_state(&e.config, &e.store, &e.fake, &tmp, &e.base).await;
    state2.recover().await.unwrap();
    let rec = e.store.get_permission(&perm.id).await.unwrap();
    assert_eq!(rec.decision, Some(orochi_core::Decision::Deny));
    assert_eq!(rec.message.as_deref(), Some("daemon restarted"));
}

/// A turn cut off by a clean shutdown is continued on the next start; one cut off by a crash
/// (no `shutdown_all`) is marked errored.
#[tokio::test]
async fn restart_mid_turn_continues_after_clean_shutdown_errors_after_crash() {
    for clean in [true, false] {
        let e = setup().await;
        let repo = e.add_repo().await;
        let t = e
            .new_task(repo["repo"]["id"].as_str().unwrap(), "first")
            .await;
        let tid = t["id"].as_str().unwrap().to_string();
        e.wait_turns(&tid, 1).await;
        let task_id = TaskId(tid.clone());
        if clean {
            e.state.shutdown_all().await;
        }
        // The turn was still running when the daemon went away.
        let session = e
            .store
            .latest_session_for_task(&task_id)
            .await
            .unwrap()
            .unwrap();
        e.store
            .update_session_state(&session.id, AgentState::Running)
            .await
            .unwrap();
        let tmp = e._tmp.path().to_path_buf();
        let state2 = start_state(&e.config, &e.store, &e.fake, &tmp, &e.base).await;
        state2.recover().await.unwrap();
        let notes: Vec<String> = e
            .store
            .list_transcript(&task_id, 0, None)
            .await
            .unwrap()
            .into_iter()
            .filter_map(|x| match x.kind {
                TranscriptKind::System { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        if clean {
            assert!(
                notes.iter().any(|n| n.contains("resuming the turn")),
                "{notes:?}"
            );
            e.wait_turns(&tid, 2).await;
        } else {
            assert!(
                notes.iter().any(|n| n.contains("unexpectedly")),
                "{notes:?}"
            );
            assert_eq!(e.task(&tid).await["agent_state"], "errored");
            assert_eq!(e.task(&tid).await["turn_count"], 1);
        }
    }
}

/// A backgrounded subagent running at restart is shown `stopped`, noted in the transcript and
/// (after a clean shutdown) reported to the agent; after a crash only the note is added.
#[tokio::test]
async fn restart_reports_lost_background_subwork() {
    use orochi_core::{SubWorkEvent as W, SubWorkKind, SubWorkStatus, Usage};
    for (clean, mid_turn) in [(true, false), (true, true), (false, false)] {
        let turn_end = || HarnessEvent::TurnEnd {
            stop_reason: "end_turn".into(),
            usage: Usage::default(),
        };
        let fake = FakeHarness::scripted(vec![
            vec![
                HarnessEvent::SubWork(W::Started {
                    id: "toolu_bg".into(),
                    kind: SubWorkKind::Subagent,
                    label: "audit deps".into(),
                    detail: Some("general-purpose".into()),
                    backgrounded: true,
                }),
                turn_end(),
            ],
            vec![turn_end()],
        ]);
        let e = setup_with(fake, 1).await;
        let repo = e.add_repo().await;
        let t = e.new_task(repo["repo"]["id"].as_str().unwrap(), "go").await;
        let tid = t["id"].as_str().unwrap().to_string();
        let task_id = TaskId(tid.clone());
        let v = e.wait_turns(&tid, 1).await;
        assert_eq!(v["activity"]["subagents"][0]["status"], "running");
        if clean {
            e.state.shutdown_all().await;
        }
        if mid_turn {
            let session = e
                .store
                .latest_session_for_task(&task_id)
                .await
                .unwrap()
                .unwrap();
            e.store
                .update_session_state(&session.id, AgentState::Running)
                .await
                .unwrap();
        }
        // The shutdown kept the persisted entry running.
        let persisted = e.store.subwork_activity(&task_id);
        assert_eq!(persisted.subagents[0].status, SubWorkStatus::Running);
        let sent_before = e.fake.sent().len();
        let tmp = e._tmp.path().to_path_buf();
        let state2 = start_state(&e.config, &e.store, &e.fake, &tmp, &e.base).await;
        state2.recover().await.unwrap();
        let task = e.task(&tid).await;
        assert_eq!(task["activity"]["subagents"][0]["status"], "stopped");
        let notes: Vec<String> = e
            .store
            .list_transcript(&task_id, 0, None)
            .await
            .unwrap()
            .into_iter()
            .filter_map(|x| match x.kind {
                TranscriptKind::System { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        assert!(
            notes
                .iter()
                .any(|n| n.contains("daemon restart stopped 1 subagent: audit deps")),
            "{notes:?}"
        );
        if clean {
            wait_for("agent told", || async { e.fake.sent().len() > sent_before }).await;
            let msg = e.fake.sent().last().cloned().unwrap();
            assert!(msg.contains("- audit deps (general-purpose)"), "{msg}");
            assert!(msg.contains("Check what they got done"), "{msg}");
            assert_eq!(
                msg.contains("Continue where you left off"),
                mid_turn,
                "{msg}"
            );
        } else {
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert_eq!(e.fake.sent().len(), sent_before);
        }
    }
}

/// `GET /api/subwork/running` lists running sub-work across tasks and empties once it ends.
#[tokio::test]
async fn subwork_running_lists_and_drains() {
    use orochi_core::{SubWorkEvent as W, SubWorkKind, Usage};
    let fake = FakeHarness::scripted(vec![vec![
        HarnessEvent::SubWork(W::Started {
            id: "toolu_bg".into(),
            kind: SubWorkKind::Background,
            label: "long build".into(),
            detail: Some("make all".into()),
            backgrounded: true,
        }),
        HarnessEvent::TurnEnd {
            stop_reason: "end_turn".into(),
            usage: Usage::default(),
        },
    ]]);
    let e = setup_with(fake, 1).await;
    let (st, v) = e.get("/api/subwork/running").await;
    assert_eq!((st, v["items"].as_array().map(Vec::len)), (200, Some(0)));
    let repo = e.add_repo().await;
    let t = e.new_task(repo["repo"]["id"].as_str().unwrap(), "go").await;
    let tid = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&tid, 1).await;
    let (st, v) = e.get("/api/subwork/running").await;
    assert_eq!(st, 200, "{v}");
    let items = v["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{v}");
    assert_eq!(items[0]["task_id"], tid.as_str());
    assert_eq!(items[0]["task_title"], t["title"]);
    assert_eq!(items[0]["kind"], "background");
    assert_eq!(items[0]["id"], "toolu_bg");
    assert_eq!(items[0]["label"], "long build");
    assert_eq!(items[0]["detail"], "make all");
    assert!(items[0]["started_at"].is_string());
    e.store.with_subwork(&TaskId(tid), |t| {
        t.stop_all_after_restart(orochi_core::now())
    });
    let (_, v) = e.get("/api/subwork/running").await;
    assert_eq!(v["items"].as_array().unwrap().len(), 0, "{v}");
}

/// Minimal WebSocket client (no extra deps): handshake + unmasked server text frames.
async fn ws_connect(addr: std::net::SocketAddr) -> tokio::io::BufReader<tokio::net::TcpStream> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "GET /api/events?token={TOKEN} HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut r = tokio::io::BufReader::new(s);
    let mut status = String::new();
    r.read_line(&mut status).await.unwrap();
    assert!(status.contains("101"), "handshake failed: {status}");
    loop {
        let mut l = String::new();
        r.read_line(&mut l).await.unwrap();
        if l == "\r\n" {
            break;
        }
    }
    r
}

async fn ws_next(r: &mut tokio::io::BufReader<tokio::net::TcpStream>) -> Option<Value> {
    use tokio::io::AsyncReadExt;
    loop {
        let mut h = [0u8; 2];
        r.read_exact(&mut h).await.ok()?;
        let opcode = h[0] & 0x0f;
        let mut len = u64::from(h[1] & 0x7f);
        if len == 126 {
            len = u64::from(r.read_u16().await.ok()?);
        } else if len == 127 {
            len = r.read_u64().await.ok()?;
        }
        let mut payload = vec![0u8; len as usize];
        r.read_exact(&mut payload).await.ok()?;
        match opcode {
            1 => return serde_json::from_slice(&payload).ok(),
            8 => return None,
            _ => continue,
        }
    }
}

#[tokio::test]
async fn websocket_streams_events() {
    let e = setup().await;
    let mut ws = ws_connect(e.addr).await;
    let hello = tokio::time::timeout(Duration::from_secs(5), ws_next(&mut ws))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(hello["type"], "hello");
    assert!(hello["version"].is_string());

    let repo = e.add_repo().await;
    let t = e
        .new_task(repo["repo"]["id"].as_str().unwrap(), "stream me")
        .await;
    let tid = t["id"].as_str().unwrap().to_string();

    let mut seen = std::collections::BTreeSet::new();
    let collect = async {
        while let Some(ev) = ws_next(&mut ws).await {
            let ty = ev["type"].as_str().unwrap().to_string();
            if ty == "turn_snapshotted" {
                assert_eq!(ev["task_id"], tid.as_str());
                assert_eq!(ev["turn"]["n"], 1);
            }
            if ty == "task_updated" {
                assert_eq!(ev["task"]["id"], tid.as_str());
            }
            seen.insert(ty);
            if [
                "repo_updated",
                "task_updated",
                "transcript_appended",
                "session_state_changed",
                "turn_snapshotted",
                "inbox_changed",
            ]
            .iter()
            .all(|k| seen.contains(*k))
            {
                break;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), collect)
        .await
        .unwrap_or_else(|_| panic!("missing events; got {seen:?}"));

    // diff_changed arrives when files change in the slot
    e.wait_turns(&tid, 1).await;
    let v = e.task(&tid).await;
    let slot = e.slot_path(repo["repo"]["id"].as_str().unwrap(), &v).await;
    std::fs::write(slot.join("watched.txt"), "x").unwrap();
    let got = tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(ev) = ws_next(&mut ws).await {
            if ev["type"] == "diff_changed" {
                return ev;
            }
        }
        Value::Null
    })
    .await
    .expect("diff_changed");
    assert_eq!(got["task_id"], tid.as_str());
}

#[tokio::test]
async fn websocket_requires_token() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let e = setup().await;
    let mut s = tokio::net::TcpStream::connect(e.addr).await.unwrap();
    let req = format!(
        "GET /api/events HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n",
        e.addr
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut buf = vec![0u8; 64];
    let n = s.read(&mut buf).await.unwrap();
    assert!(String::from_utf8_lossy(&buf[..n]).contains("401"));
}

#[tokio::test]
async fn unix_socket_serves_same_router() {
    let e = setup().await;
    let sock = e._tmp.path().join("t.sock");
    let l = tokio::net::UnixListener::bind(&sock).unwrap();
    tokio::spawn(orochi_daemon::serve_unix(e.state.clone(), l));
    let (st, body) = orochi_daemon::client::unix_request(&sock, "GET", "/api/repos", TOKEN, None)
        .await
        .unwrap();
    assert_eq!(st, 200);
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), json!([]));
    let (st, _) = orochi_daemon::client::unix_request(&sock, "GET", "/api/repos", "bad", None)
        .await
        .unwrap();
    assert_eq!(st, 401);
}

#[tokio::test]
async fn comments_flow() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let t = e.new_task(&rid, "Work on code").await;
    let tid = t["id"].as_str().unwrap().to_string();
    let v = e.wait_turns(&tid, 1).await;
    let slot = e.slot_path(&rid, &v).await;
    std::fs::write(slot.join("code.txt"), "one\ntwo\nthree\nfour\nfive\n").unwrap();
    e.post(
        &format!("/api/tasks/{tid}/messages"),
        json!({"text": "edit"}),
    )
    .await;
    e.wait_turns(&tid, 2).await;
    let (_, turns) = e.get(&format!("/api/tasks/{tid}/turns")).await;
    let sha = turns[1]["snapshot_ref"].as_str().unwrap().to_string();

    let base = format!("/api/tasks/{tid}/comments");
    let anchor = |p: &str, s: u32, en: u32, side: &str| json!({"snapshot": sha, "turn": 2, "path": p, "start_line": s, "end_line": en, "side": side});

    // validation
    let bad = [
        json!({"anchor": anchor("code.txt", 2, 3, "new"), "quote": ["two","three"], "body": "  "}),
        json!({"anchor": anchor("code.txt", 0, 1, "new"), "quote": ["x"], "body": "b"}),
        json!({"anchor": anchor("code.txt", 3, 2, "new"), "quote": [], "body": "b"}),
        json!({"anchor": anchor("code.txt", 2, 3, "new"), "quote": ["two"], "body": "b"}),
        json!({"anchor": anchor("code.txt", 2, 2, "sideways"), "quote": ["two"], "body": "b"}),
    ];
    for b in bad {
        let (st, r) = e.post(&base, b).await;
        assert_eq!(st, 400, "{r}");
    }
    let huge = vec!["x"; 10_001];
    let (st, r) = e
        .post(
            &base,
            json!({"anchor": anchor("code.txt", 1, 10_001, "new"), "quote": huge, "body": "b"}),
        )
        .await;
    assert_eq!(st, 400, "{r}");
    assert!(r.to_string().contains("at most 10000 lines"), "{r}");
    let (st, _) = e
        .post(
            &base,
            json!({"anchor": anchor("code.txt", 2, 2, "new"), "quote": ["two"], "body": "b", "reply_to": "nope"}),
        )
        .await;
    assert_eq!(st, 404);
    let (st, _) = e.get("/api/tasks/nope/comments").await;
    assert_eq!(st, 404);

    // create
    let (st, c1) = e
        .post(
            &base,
            json!({"anchor": anchor("code.txt", 4, 5, "new"), "quote": ["four", "five"], "body": " Second thought "}),
        )
        .await;
    assert_eq!(st, 201, "{c1}");
    assert_eq!(c1["status"], "pending");
    assert_eq!(c1["outdated"], false);
    assert_eq!(c1["current_start_line"], 4);
    assert_eq!(c1["reply_to"], Value::Null);
    let (_, c2) = e
        .post(
            &base,
            json!({"anchor": anchor("code.txt", 2, 3, "new"), "quote": ["two", "three"], "body": "First"}),
        )
        .await;
    let (_, c3) = e
        .post(
            &base,
            json!({"anchor": anchor("README.md", 1, 1, "old"), "quote": ["# proj"], "body": "Old side",
                   "reply_to": c2["id"]}),
        )
        .await;
    assert_eq!(c3["reply_to"], c2["id"]);
    let id = |c: &Value| c["id"].as_str().unwrap().to_string();
    let (id1, id2, id3) = (id(&c1), id(&c2), id(&c3));

    let (st, all) = e.get(&base).await;
    assert_eq!(st, 200);
    let ids: Vec<_> = all.as_array().unwrap().iter().map(id).collect();
    assert_eq!(ids, vec![id1.clone(), id2.clone(), id3.clone()]);
    let (_, p) = e.get(&format!("{base}?status=pending")).await;
    assert_eq!(p.as_array().unwrap().len(), 3);
    let (_, s) = e.get(&format!("{base}?status=sent")).await;
    assert_eq!(s.as_array().unwrap().len(), 0);
    let (st, _) = e.get(&format!("{base}?status=bogus")).await;
    assert_eq!(st, 400);

    // patch + delete
    let (st, r) = e
        .req(
            "PATCH",
            &format!("{base}/{id3}"),
            Some(json!({"body": "Old side!"})),
        )
        .await;
    assert_eq!((st, r["body"].clone()), (200, json!("Old side!")));
    let (st, _) = e.req("DELETE", &format!("{base}/{id3}"), None).await;
    assert_eq!(st, 204);
    let (st, _) = e.req("DELETE", &format!("{base}/{id3}"), None).await;
    assert_eq!(st, 404);
    let (st, _) = e
        .req(
            "PATCH",
            &format!("{base}/{id1}"),
            Some(json!({"status": "sent"})),
        )
        .await;
    assert_eq!(st, 409);
    let (st, r) = e
        .req(
            "PATCH",
            &format!("{base}/{id1}"),
            Some(json!({"status": "pending"})),
        )
        .await;
    assert_eq!((st, r["status"].clone()), (200, json!("pending")));

    // send: unknown / non-pending ids -> 409; message composed exactly
    let (st, _) = e
        .post(&format!("{base}/send"), json!({"comment_ids": ["nope"]}))
        .await;
    assert_eq!(st, 409);
    let (st, r) = e
        .post(&format!("{base}/send"), json!({"note": "  Overall note  "}))
        .await;
    assert_eq!(st, 200, "{r}");
    let short = &sha[..12];
    let expected = format!(
        "Review comments on your changes (2):\n\n[c:{id2}] code.txt:2-3 @ {short}\nFirst\n\n[c:{id1}] code.txt:4-5 @ {short}\nSecond thought\n\nOverall:\nOverall note"
    );

    assert_eq!(r["message_text"], expected.as_str());
    assert_eq!(r["comment_ids"], json!([id2, id1]));
    assert_eq!(r["queued"], false);
    assert_eq!(r["entry"]["type"], "user_message");
    assert_eq!(r["entry"]["text"], expected.as_str());
    e.wait_turns(&tid, 3).await;
    assert!(e.fake.sent().contains(&expected));

    let (_, sent) = e.get(&format!("{base}?status=sent")).await;
    let sent = sent.as_array().unwrap();
    assert_eq!(sent.len(), 2);
    for c in sent {
        assert_eq!(c["status"], "sent");
        assert_eq!(c["sent_in_turn"], 3);
        assert!(c["sent_at"].is_string());
        assert_eq!(c["lines_changed_since_sent"], false);
        assert_eq!(c["outdated"], false);
    }
    // no pending left; delete of a sent comment is refused; body edit refused
    let (st, r) = e.post(&format!("{base}/send"), json!({})).await;
    assert_eq!(
        (st, r["error"]["message"].clone()),
        (400, json!("no pending comments"))
    );
    let (st, _) = e.req("DELETE", &format!("{base}/{id1}"), None).await;
    assert_eq!(st, 409);
    let (st, _) = e
        .req(
            "PATCH",
            &format!("{base}/{id1}"),
            Some(json!({"body": "x"})),
        )
        .await;
    assert_eq!(st, 409);

    // turn 4: lines shift down by 2 -> moved, not changed
    std::fs::write(
        slot.join("code.txt"),
        "zero-a\nzero-b\none\ntwo\nthree\nfour\nfive\n",
    )
    .unwrap();
    e.post(
        &format!("/api/tasks/{tid}/messages"),
        json!({"text": "shift"}),
    )
    .await;
    e.wait_turns(&tid, 4).await;
    let (_, cs) = e.get(&base).await;
    let c1v = cs
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id1.as_str())
        .unwrap();
    assert_eq!(c1v["anchor"]["start_line"], 4);
    assert_eq!(c1v["current_start_line"], 6);
    assert_eq!(c1v["current_end_line"], 7);
    assert_eq!(c1v["outdated"], false);
    assert_eq!(c1v["lines_changed_since_sent"], false);

    // turn 5: commented lines edited -> outdated + lines_changed for c1, c2 still found
    std::fs::write(
        slot.join("code.txt"),
        "zero-a\nzero-b\none\ntwo\nthree\nFOUR!\nfive\n",
    )
    .unwrap();
    e.post(
        &format!("/api/tasks/{tid}/messages"),
        json!({"text": "edit more"}),
    )
    .await;
    e.wait_turns(&tid, 5).await;
    let (_, cs) = e.get(&base).await;
    let find = |id: &str| {
        cs.as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap()
            .clone()
    };
    let c1v = find(&id1);
    assert_eq!(c1v["outdated"], true);
    assert_eq!(c1v["lines_changed_since_sent"], true);
    assert_eq!(c1v["current_start_line"], Value::Null);
    let c2v = find(&id2);
    assert_eq!(c2v["current_start_line"], 4);
    assert_eq!(c2v["lines_changed_since_sent"], false);

    // resolve / reopen
    let (st, r) = e
        .req(
            "PATCH",
            &format!("{base}/{id1}"),
            Some(json!({"status": "resolved"})),
        )
        .await;
    assert_eq!((st, r["status"].clone()), (200, json!("resolved")));
    assert_eq!(r["lines_changed_since_sent"], true);
    let (st, r) = e
        .req(
            "PATCH",
            &format!("{base}/{id1}"),
            Some(json!({"status": "sent"})),
        )
        .await;
    assert_eq!((st, r["status"].clone()), (200, json!("sent")));

    // agent reply via /internal/comment-reply (agent token): sent, author agent, same anchor
    let session = e
        .store
        .latest_session_for_task(&TaskId(tid.clone()))
        .await
        .unwrap()
        .unwrap();
    let agent = e.state.session_token_for_test(&session.id);
    let reply = |sid: &str, cid: &str, resolve: bool| {
        // Each session calls with its own agent token.
        let (http, url, agent) = (
            e.http.clone(),
            format!("{}/internal/comment-reply", e.base),
            e.state
                .session_token_for_test(&orochi_core::SessionId(sid.to_string())),
        );
        let b = json!({"session_id": sid, "comment_id": cid, "body": "Done, see turn 5", "resolve": resolve});
        async move {
            let r = http
                .post(url)
                .bearer_auth(agent)
                .json(&b)
                .send()
                .await
                .unwrap();
            let st = r.status().as_u16();
            (st, r.json::<Value>().await.unwrap_or(Value::Null))
        }
    };
    let (st, r) = reply(session.id.as_str(), &id2, false).await;
    assert_eq!(st, 201, "{r}");
    assert_eq!(r["resolved"], false);
    let rid_ = r["comment_id"].as_str().unwrap().to_string();
    let (_, cs) = e.get(&base).await;
    let rep = cs
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == rid_.as_str())
        .unwrap()
        .clone();
    assert_eq!(rep["author"], "agent");
    assert_eq!(rep["status"], "sent");
    assert_eq!(rep["reply_to"], id2.as_str());
    assert_eq!(rep["body"], "Done, see turn 5");
    assert_eq!(rep["anchor"]["path"], "code.txt");
    assert_eq!(rep["quote"], json!(["two", "three"]));
    let parent = cs
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id2.as_str())
        .unwrap()
        .clone();
    assert_eq!(parent["author"], "user");
    assert_eq!(parent["status"], "sent");
    // resolve: true resolves the thread root, even when replying to the agent's own reply
    let (st, r) = reply(session.id.as_str(), &rid_, true).await;
    assert_eq!(st, 201, "{r}");
    assert_eq!(r["resolved"], true);
    let (_, parent) = e.get(&format!("{base}?status=resolved")).await;
    assert!(parent
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["id"] == id2.as_str()));
    // resolving applies to the whole thread: every reply of id2 is resolved too
    let (_, all) = e.get(&base).await;
    let thread: Vec<&Value> = all
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["id"] == id2.as_str() || c["reply_to"].is_string())
        .collect();
    assert!(thread.len() >= 2);
    assert!(
        thread.iter().all(|c| c["status"] == "resolved"),
        "{thread:?}"
    );
    // reopening the root reopens its replies
    let (st, _) = e
        .req(
            "PATCH",
            &format!("{base}/{id2}"),
            Some(json!({"status": "sent"})),
        )
        .await;
    assert_eq!(st, 200);
    let (_, all) = e.get(&base).await;
    assert!(all
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["id"] == id2.as_str() || c["reply_to"].is_string())
        .all(|c| c["status"] == "sent"));
    // unknown comment / comment of another task -> 404; blank body -> 400
    let (st, _) = reply(session.id.as_str(), "nope", false).await;
    assert_eq!(st, 404);
    let other = e.new_task(&rid, "Other task").await;
    let other_tid = other["id"].as_str().unwrap().to_string();
    e.wait_turns(&other_tid, 1).await;
    let other_session = e
        .store
        .latest_session_for_task(&TaskId(other_tid))
        .await
        .unwrap()
        .unwrap();
    let (st, _) = reply(other_session.id.as_str(), &id1, false).await;
    assert_eq!(st, 404);
    // One session's token cannot act as another session.
    let (st, _) = e
        .http
        .post(format!("{}/internal/comment-reply", e.base))
        .bearer_auth(&agent)
        .json(&json!({"session_id": other_session.id, "comment_id": id1, "body": "x"}))
        .send()
        .await
        .map(|r| (r.status().as_u16(), ()))
        .unwrap();
    assert_eq!(st, 403);
    let (st, _) = e
        .http
        .post(format!("{}/internal/comment-reply", e.base))
        .bearer_auth(&agent)
        .json(&json!({"session_id": session.id, "comment_id": id1, "body": "  "}))
        .send()
        .await
        .map(|r| (r.status().as_u16(), ()))
        .unwrap();
    assert_eq!(st, 400);
    // the agent token still cannot use the public API
    let (st, _) = e
        .http
        .get(format!("{}{base}", e.base))
        .bearer_auth(&agent)
        .send()
        .await
        .map(|r| (r.status().as_u16(), ()))
        .unwrap();
    assert_eq!(st, 401);
}

#[tokio::test]
async fn comments_events_and_never_sent_reopen() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let t = e.new_task(&rid, "Work").await;
    let tid = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&tid, 1).await;
    let mut rx = e.state.bus.subscribe();
    let base = format!("/api/tasks/{tid}/comments");
    let (_, c) = e
        .post(
            &base,
            json!({"anchor": {"snapshot":"live","turn":null,"path":"a.rs","start_line":1,"end_line":1,"side":"new"},
                   "quote": ["x"], "body": "b"}),
        )
        .await;
    let cid = c["id"].as_str().unwrap().to_string();
    // resolve a never-sent comment, then try to reopen it as sent -> 409
    e.req(
        "PATCH",
        &format!("{base}/{cid}"),
        Some(json!({"status": "resolved"})),
    )
    .await;
    let (st, _) = e
        .req(
            "PATCH",
            &format!("{base}/{cid}"),
            Some(json!({"status": "sent"})),
        )
        .await;
    assert_eq!(st, 409);
    let mut types = vec![];
    while let Ok(ev) = rx.try_recv() {
        types.push(
            serde_json::to_value(&ev).unwrap()["type"]
                .as_str()
                .unwrap()
                .to_string(),
        );
    }
    assert!(types.contains(&"comment_created".to_string()));
    assert!(types.contains(&"comment_updated".to_string()));
}

async fn slots_of(e: &Env, rid: &str) -> Vec<Value> {
    e.get(&format!("/api/repos/{rid}/slots"))
        .await
        .1
        .as_array()
        .unwrap()
        .clone()
}

async fn new_task_main(e: &Env, rid: &str, prompt: &str) -> Value {
    let (st, v) = e
        .post("/api/tasks", json!({"repo_id": rid, "prompt": prompt}))
        .await;
    assert_eq!(st, 201, "{v}");
    v
}

#[tokio::test]
async fn pool_grows_beyond_pool_size_and_extra_slots_go_when_released_clean() {
    let e = setup_with(FakeHarness::new(), 1).await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let mut ids = vec![];
    for i in 0..3 {
        let t = e.new_task(&rid, &format!("task {i}")).await;
        assert!(t["slot_id"].is_string(), "{t}");
        ids.push(t["id"].as_str().unwrap().to_string());
    }
    let names: Vec<_> = slots_of(&e, &rid)
        .await
        .iter()
        .map(|s| s["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(names, vec!["00", "01", "02"]);
    for id in &ids {
        e.wait_turns(id, 1).await;
    }
    // Finishing clean tasks shrinks the pool back to pool_size (1).
    for id in &ids {
        let (st, _) = e.post(&format!("/api/tasks/{id}/done"), json!({})).await;
        assert_eq!(st, 200);
    }
    let slots = slots_of(&e, &rid).await;
    assert_eq!(slots.len(), 1, "{slots:?}");
    assert_eq!(slots[0]["state"], "free");
}

#[tokio::test]
async fn extra_slot_with_unsaved_work_is_kept_and_swept_later() {
    let e = setup_with(FakeHarness::new(), 1).await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let a = e.new_task(&rid, "a").await;
    let b = e.new_task(&rid, "b").await;
    let (aid, bid) = (
        a["id"].as_str().unwrap().to_string(),
        b["id"].as_str().unwrap().to_string(),
    );
    e.wait_turns(&bid, 1).await;
    let bpath = e.slot_path(&rid, &b).await;
    std::fs::write(bpath.join("wip.txt"), "precious").unwrap();
    // Forced done resets b's slot (the user chose to discard); to model "kept dirty", mark it
    // dirty the way a failed release does.
    let sid = orochi_core::SlotId(b["slot_id"].as_str().unwrap().to_string());
    e.store.mark_slot_dirty(&sid).await.unwrap();
    e.store
        .update_task(
            &TaskId(bid.clone()),
            &orochi_store::TaskPatch {
                slot_id: Some(None),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    e.store.release_slot(&sid, false).await.unwrap();
    e.wait_turns(&aid, 1).await;
    let (st, _) = e.post(&format!("/api/tasks/{aid}/done"), json!({})).await;
    assert_eq!(st, 200);
    let rid_c = orochi_core::RepoId(rid.clone());
    let repo_row = e.store.get_repo(&rid_c).await.unwrap();
    assert_eq!(e.state.trim_all_pools().await, 0);
    let slots = slots_of(&e, &rid).await;
    // 00 (free) was trimmed or kept as the only warm one; the dirty extra is never removed.
    assert!(slots
        .iter()
        .any(|s| s["name"] == "01" && s["state"] == "dirty"));
    assert!(bpath.join("wip.txt").exists(), "dirty work survives");
    let _ = repo_row;
}

#[tokio::test]
async fn trimming_a_slot_does_not_block_a_new_start() {
    let e = setup_with(FakeHarness::new(), 1).await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let a = e.new_task(&rid, "a").await;
    let b = e.new_task(&rid, "b").await;
    let (aid, bid) = (
        a["id"].as_str().unwrap().to_string(),
        b["id"].as_str().unwrap().to_string(),
    );
    e.wait_turns(&aid, 1).await;
    e.wait_turns(&bid, 1).await;
    let bpath = e.slot_path(&rid, &b).await;
    let trash = bpath.parent().unwrap().join(".trash");
    // Deleting a trimmed slot's directory blocks until the gate opens.
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *e.state.purge_gate.lock().unwrap() = Some(gate.clone());
    // Nothing leased afterwards: only `pool_size` (1) free slot is kept, the other is trimmed.
    let (st, _) = e.post(&format!("/api/tasks/{aid}/done"), json!({})).await;
    assert_eq!(st, 200);
    let (st, _) = e.post(&format!("/api/tasks/{bid}/done"), json!({})).await;
    assert_eq!(st, 200);
    let mut moved = false;
    for _ in 0..100 {
        if std::fs::read_dir(&trash).map(|d| d.count()).unwrap_or(0) == 1 {
            moved = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(moved, "the extra slot was moved to .trash");
    assert!(!bpath.exists(), "its name is free at once");
    // A new task starts and runs while the deletion is still blocked.
    let c = e.new_task(&rid, "c").await;
    let cid = c["id"].as_str().unwrap().to_string();
    e.wait_turns(&cid, 1).await;
    assert_eq!(
        std::fs::read_dir(&trash).unwrap().count(),
        1,
        "still not deleted"
    );
    gate.add_permits(1);
    for _ in 0..100 {
        if std::fs::read_dir(&trash).unwrap().count() == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("trash never purged");
}

#[tokio::test]
async fn dirty_slot_is_left_alone_and_never_blocks_a_new_task() {
    let e = setup_with(FakeHarness::new(), 1).await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let slots = slots_of(&e, &rid).await;
    let sid = orochi_core::SlotId(slots[0]["id"].as_str().unwrap().to_string());
    let spath = PathBuf::from(slots[0]["path"].as_str().unwrap());
    std::fs::write(spath.join("precious.txt"), "wip").unwrap();
    e.store.mark_slot_dirty(&sid).await.unwrap();

    // The task does not wait: the pool grows and the dirty slot is untouched.
    let t = e.new_task(&rid, "needs a slot").await;
    let tid = t["id"].as_str().unwrap().to_string();
    assert_eq!(t["slot_name"], "01");
    e.wait_turns(&tid, 1).await;
    e.new_task(&rid, "second").await;
    assert!(spath.join("precious.txt").exists());
    let s0 = slots_of(&e, &rid)
        .await
        .into_iter()
        .find(|s| s["name"] == "00")
        .unwrap();
    assert_eq!(s0["state"], "dirty");
}

#[tokio::test]
async fn task_without_worktree_starts_in_main_and_leases_nothing() {
    let e = setup_with(FakeHarness::new(), 2).await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let root = PathBuf::from(repo["repo"]["root_path"].as_str().unwrap());
    let t = new_task_main(&e, &rid, "just read a file").await;
    let tid = t["id"].as_str().unwrap().to_string();
    assert!(t["slot_id"].is_null() && t["slot_name"].is_null(), "{t}");
    let v = e.wait_turns(&tid, 1).await;
    assert!(v["branch"].is_null() && v["base_commit"].is_null());
    // The session runs in the clone root (not a worktree); wt/main is there to read and no
    // pool slot is leased.
    let main = root.join("wt").join("main");
    assert!(main.join("README.md").exists());
    let specs = e.fake.specs();
    assert_eq!(specs[0].cwd, root);
    assert!(specs[0]
        .env
        .iter()
        .any(|(k, v)| k == "OROCHI_SESSION_ID" && v == specs[0].session_id.as_str()));
    assert!(specs[0]
        .env
        .iter()
        .any(|(k, v)| k == "OROCHI_TASK_ID" && v == &tid));
    // `claude -p` leaves out the Artifact tools unless asked. A value the daemon's own
    // environment already has (as when these tests run inside an orochi or Claude Code
    // session) is inherited and left alone instead.
    let artifact = specs[0]
        .env
        .iter()
        .find(|(k, _)| k == "CLAUDE_CODE_ARTIFACT")
        .map(|(_, v)| v.as_str());
    match std::env::var("CLAUDE_CODE_ARTIFACT") {
        Ok(_) => assert_eq!(artifact, None, "an inherited value is not overridden"),
        Err(_) => assert_eq!(artifact, Some("1")),
    }
    // The clone root carries the WorktreeCreate / WorktreeRemove hooks for plain claude runs.
    let local: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(root.join(".claude/settings.local.json")).unwrap(),
    )
    .unwrap();
    assert!(local["hooks"]["WorktreeCreate"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap()
        .contains("hook-worktree create"));
    assert!(specs[0]
        .append_system_prompt
        .as_deref()
        .unwrap()
        .contains("EnterWorktree"));
    let slots = slots_of(&e, &rid).await;
    assert_eq!(slots.len(), 2);
    assert!(slots.iter().all(|s| s["state"] == "free"));
    // Diff tab state: 200 with no_worktree instead of an error.
    let (st, d) = e.get(&format!("/api/tasks/{tid}/diff")).await;
    assert_eq!(st, 200, "{d}");
    assert_eq!(d["no_worktree"], true);
    assert_eq!(d["files"], json!([]));
    // A second task shares main.
    let t2 = new_task_main(&e, &rid, "also read").await;
    e.wait_turns(t2["id"].as_str().unwrap(), 1).await;
    assert_eq!(e.fake.specs()[1].cwd, root);
}

#[tokio::test]
async fn plain_claude_session_in_a_clone_leases_and_returns_a_pooled_worktree() {
    let e = setup_with(FakeHarness::new(), 1).await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let root = PathBuf::from(repo["repo"]["root_path"].as_str().unwrap());
    // Adding the repo already installed the hooks (no task or daemon restart needed).
    assert!(root.join(".claude/settings.local.json").exists());
    // Two plain sessions at once on a pool of one: the pool grows instead of refusing.
    let enter = |cs: &'static str| json!({"claude_session_id": cs, "cwd": root.join("wt").join("main"), "name": "spike"});
    let (st, a) = e.post("/internal/enter-worktree", enter("cs-1")).await;
    assert_eq!(st, 200, "{a}");
    let (st, b) = e.post("/internal/enter-worktree", enter("cs-2")).await;
    assert_eq!(st, 200, "{b}");
    assert_ne!(a["path"], b["path"]);
    assert_ne!(a["branch"], b["branch"]);
    let pa = PathBuf::from(a["path"].as_str().unwrap());
    assert!(pa.join("README.md").exists());
    assert!(pa.join(".claude/settings.local.json").exists());
    // Idempotent per Claude session.
    let (_, again) = e.post("/internal/enter-worktree", enter("cs-1")).await;
    assert_eq!(again["path"], a["path"]);
    assert_eq!(again["created"], false);
    // The hooks file does not make the slot look dirty, so a clean exit releases it.
    let (st, x) = e
        .post(
            "/internal/exit-worktree",
            json!({"claude_session_id": "cs-1", "path": a["path"]}),
        )
        .await;
    assert_eq!(st, 200, "{x}");
    assert_eq!(x["released"], true, "{x}");
    // Unsaved work is never thrown away: the slot is parked as dirty.
    let pb = PathBuf::from(b["path"].as_str().unwrap());
    std::fs::write(pb.join("wip.txt"), "x").unwrap();
    let (_, y) = e
        .post(
            "/internal/exit-worktree",
            json!({"claude_session_id": "cs-2"}),
        )
        .await;
    assert_eq!(y["released"], false, "{y}");
    assert!(pb.join("wip.txt").exists());
    let slots = slots_of(&e, &rid).await;
    assert!(slots.iter().any(|s| s["state"] == "dirty"), "{slots:?}");
    // Outside any clone: an error the hook answers with its local fallback.
    let (st, _) = e
        .post(
            "/internal/enter-worktree",
            json!({"claude_session_id": "cs-3", "cwd": "/"}),
        )
        .await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn main_checkout_fast_forwards_when_clean_and_warns_when_dirty() {
    let e = setup_with(FakeHarness::new(), 1).await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let root = PathBuf::from(repo["repo"]["root_path"].as_str().unwrap());
    let main = root.join("wt").join("main");
    let t = new_task_main(&e, &rid, "first").await;
    // A plain task has no worktree to prepare: it goes straight to starting the agent.
    assert_eq!(t["starting"], "agent", "{t}");
    e.wait_turns(t["id"].as_str().unwrap(), 1).await;
    // New commit upstream: a clean main is fast-forwarded at the next task start (beside
    // the start, not before it).
    std::fs::write(e.remote.join("new.txt"), "n").unwrap();
    git(&e.remote, &["add", "-A"]);
    git(&e.remote, &["commit", "-q", "-m", "more"]);
    let t = new_task_main(&e, &rid, "second").await;
    e.wait_turns(t["id"].as_str().unwrap(), 1).await;
    wait_for("main to fast-forward", || async {
        main.join("new.txt").exists()
    })
    .await;
    // Dirty main is never reset; the task gets a warning.
    std::fs::write(e.remote.join("newer.txt"), "n").unwrap();
    git(&e.remote, &["add", "-A"]);
    git(&e.remote, &["commit", "-q", "-m", "even more"]);
    std::fs::write(main.join("README.md"), "local edit").unwrap();
    let t = new_task_main(&e, &rid, "third").await;
    let tid = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&tid, 1).await;
    wait_for("the dirty-main warning", || async {
        let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
        tr.to_string().contains("main checkout was not updated")
    })
    .await;
    assert!(!main.join("newer.txt").exists());
    assert_eq!(
        std::fs::read_to_string(main.join("README.md")).unwrap(),
        "local edit"
    );
}

#[tokio::test]
async fn enter_worktree_leases_on_demand_idempotently_and_snapshots_the_slot() {
    let e = setup_with(FakeHarness::new(), 1).await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let root = PathBuf::from(repo["repo"]["root_path"].as_str().unwrap());
    let t = new_task_main(&e, &rid, "fix the flaky test").await;
    let tid = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&tid, 1).await;
    let session = e
        .store
        .latest_session_for_task(&TaskId(tid.clone()))
        .await
        .unwrap()
        .unwrap();
    let (st, a) = e
        .post(
            "/internal/enter-worktree",
            json!({"session_id": session.id.as_str(), "name": "whatever"}),
        )
        .await;
    assert_eq!(st, 200, "{a}");
    assert_eq!(a["created"], true);
    let path = PathBuf::from(a["path"].as_str().unwrap());
    assert!(path.is_absolute() && path.join("README.md").exists());
    // The agent named the worktree: that name is the branch.
    assert_eq!(a["branch"], "whatever");
    assert_ne!(path, root.join("wt").join("main"));
    // idempotent
    let (_, b) = e
        .post(
            "/internal/enter-worktree",
            json!({"session_id": session.id.as_str()}),
        )
        .await;
    assert_eq!(b["created"], false);
    assert_eq!(b["path"], a["path"]);
    let v = e.task(&tid).await;
    assert_eq!(v["slot_name"], a["slot_name"]);
    assert_eq!(v["branch"], "whatever");
    assert!(v["base_commit"].is_string());
    // snapshot hook snapshots the worktree, diff shows the edit
    std::fs::write(path.join("edit.txt"), "edited\n").unwrap();
    let (st, s) = e
        .post(
            "/internal/snapshot",
            json!({"task_id": tid, "reason": "manual"}),
        )
        .await;
    assert_eq!(st, 200, "{s}");
    assert_eq!(s["created"], true);
    let (_, d) = e.get(&format!("/api/tasks/{tid}/diff")).await;
    assert!(d["no_worktree"].is_null());
    let files: Vec<_> = d["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(files, vec!["edit.txt"]);
    // exit with unsaved work keeps the slot; once clean it is released
    let (_, x) = e
        .post(
            "/internal/exit-worktree",
            json!({"session_id": session.id.as_str(), "path": a["path"]}),
        )
        .await;
    assert_eq!(x["released"], false, "{x}");
    assert!(path.join("edit.txt").exists());
    std::fs::remove_file(path.join("edit.txt")).unwrap();
    let (_, x) = e
        .post(
            "/internal/exit-worktree",
            json!({"session_id": session.id.as_str(), "path": a["path"]}),
        )
        .await;
    assert_eq!(x["released"], true, "{x}");
    assert!(e.task(&tid).await["slot_id"].is_null());
}

#[tokio::test]
async fn review_tasks_and_worktree_flag_lease_a_slot_at_creation() {
    let e = setup_with(FakeHarness::new(), 1).await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    // worktree: true -> slot now (shown by new_task)
    let t = e.new_task(&rid, "wants one").await;
    assert!(t["slot_id"].is_string());
    // kind=review without a PR still gets its own slot
    let (st, r) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "review it", "kind": "review"}),
        )
        .await;
    assert_eq!(st, 201, "{r}");
    let r = e.wait_slot(r["id"].as_str().unwrap()).await;
    assert_ne!(r["slot_id"], t["slot_id"]);
}

#[tokio::test]
async fn base_branch_is_picked_by_me_or_the_agent_and_drives_the_diff() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let bare = PathBuf::from(repo["repo"]["bare_path"].as_str().unwrap());
    let main = repo["repo"]["default_branch"].as_str().unwrap().to_string();
    git(&bare, &["branch", "feature/parser", &main]);
    // The picker lists it.
    let (st, v) = e.get(&format!("/api/repos/{rid}/branches")).await;
    assert_eq!(st, 200, "{v}");
    let names: Vec<&str> = v["branches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b.as_str().unwrap())
        .collect();
    assert!(
        names.contains(&"feature/parser") && names.contains(&main.as_str()),
        "{v}"
    );

    let t = e.new_task(&rid, "stacked").await;
    let id = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&id, 1).await;
    // Unknown branches are refused.
    let (st, v) = patch_task(&e, &id, json!({"base_branch": "nope"})).await;
    assert_eq!(st, 400, "{v}");
    let (st, v) = patch_task(&e, &id, json!({"base_branch": "origin/feature/parser"})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["base_branch"], "feature/parser");
    let (_, d) = e.get(&format!("/api/tasks/{id}/diff")).await;
    if d["no_worktree"] != true {
        assert_eq!(d["base_branch"], "feature/parser", "{d}");
        assert_eq!(d["base_source"], "task", "{d}");
    }

    // The agent goes back to the default branch (after a rebase).
    let session = e
        .store
        .latest_session_for_task(&TaskId(id.clone()))
        .await
        .unwrap()
        .unwrap();
    let r: Value = e
        .http
        .post(format!("{}/internal/base-branch", e.base))
        .bearer_auth(e.state.session_token_for_test(&session.id))
        .json(&json!({"session_id": session.id}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(r["base_branch"], main.as_str(), "{r}");
    assert_eq!(r["source"], "default", "{r}");
    assert!(e.task(&id).await["base_branch"].is_null());
}

#[tokio::test]
async fn an_agent_spawns_a_task_in_its_repo_with_its_own_permission_mode() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let (st, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "parent", "permission_mode": "plan"}),
        )
        .await;
    assert_eq!(st, 201, "{t}");
    let parent = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&parent, 1).await;
    let session = e
        .store
        .latest_session_for_task(&TaskId(parent.clone()))
        .await
        .unwrap()
        .unwrap();
    let spawn = |body: Value| {
        e.http
            .post(format!("{}/internal/spawn-task", e.base))
            .bearer_auth(e.state.session_token_for_test(&session.id))
            .json(&body)
            .send()
    };

    // A blank prompt is refused.
    let r = spawn(json!({"session_id": session.id, "prompt": "  "}))
        .await
        .unwrap();
    assert_eq!(r.status(), 400);

    // The agent cannot pick a more permissive mode: an extra key is ignored.
    let r = spawn(
        json!({"session_id": session.id, "prompt": "do the other thing",
                         "title": "other thing", "model": "haiku",
                         "permission_mode": "bypassPermissions"}),
    )
    .await
    .unwrap();
    assert_eq!(r.status(), 201);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["permission_mode"], "plan", "{v}");
    let child = v["task_id"].as_str().unwrap().to_string();
    assert_ne!(child, parent);

    let c = e.task(&child).await;
    assert_eq!(c["repo_id"], rid.as_str(), "{c}");
    assert_eq!(
        c["parent_id"],
        parent.as_str(),
        "spawned tasks group under the spawner: {c}"
    );
    assert_eq!(c["title"], "other thing", "{c}");
    assert_eq!(c["permission_mode"], "plan", "{c}");
    assert_eq!(c["model"], "haiku", "{c}");
    e.wait_turns(&child, 1).await;
    let users = transcript_users(&e, &child).await;
    assert_eq!(users[0]["text"], "do the other thing", "{users:?}");
    let (_, tr) = e.get(&format!("/api/tasks/{child}/transcript")).await;
    assert!(
        tr["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["type"] == "system" && x["text"].as_str().unwrap_or("").contains(&parent)),
        "{tr}"
    );
    let audit = e.store.list_audit(Some("task_spawned"), 10).await.unwrap();
    assert_eq!(audit.len(), 1);

    // Done tasks cannot start others.
    let (st, v) = e
        .post(&format!("/api/tasks/{parent}/done"), json!({}))
        .await;
    assert!(st == 200 || st == 204, "{st} {v}");
    let r = spawn(json!({"session_id": session.id, "prompt": "more"}))
        .await
        .unwrap();
    assert_eq!(r.status(), 409);
}

#[tokio::test]
async fn an_agent_spawns_a_task_in_another_repo() {
    let e = setup().await;
    let rid = e.add_repo().await["repo"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    // A second repo, `lib`.
    let lib_remote = e._tmp.path().join("origin").join("lib");
    std::fs::create_dir_all(&lib_remote).unwrap();
    git(&lib_remote, &["init", "-q", "-b", "main"]);
    std::fs::write(lib_remote.join("README.md"), "# lib\n").unwrap();
    git(&lib_remote, &["add", "-A"]);
    git(&lib_remote, &["commit", "-q", "-m", "init"]);
    let (st, v) = e
        .post(
            "/api/repos",
            json!({"remote_url": lib_remote.display().to_string()}),
        )
        .await;
    assert_eq!(st, 202, "{v}");
    let lib = v["repo"]["id"].as_str().unwrap().to_string();
    e.wait_repo_ready(&lib).await;

    let parent = e.new_task(&rid, "parent").await["id"]
        .as_str()
        .unwrap()
        .to_string();
    e.wait_turns(&parent, 1).await;
    let session = e
        .store
        .latest_session_for_task(&TaskId(parent.clone()))
        .await
        .unwrap()
        .unwrap();
    let spawn = |repo: &str| {
        e.post(
            "/internal/spawn-task",
            json!({"session_id": session.id, "prompt": "fix the lib", "repo": repo}),
        )
    };

    // An unknown repo is refused, naming the repos there are.
    let (st, v) = spawn("nope").await;
    assert_eq!(st, 404, "{v}");
    assert!(v.to_string().contains("lib"), "{v}");

    // By name and owner/name (case-insensitive), and by id.
    for name in ["LIB", "Origin/Lib", lib.as_str()] {
        let (st, v) = spawn(name).await;
        assert_eq!(st, 201, "{v}");
        assert_eq!(v["repo_id"], lib.as_str(), "{v}");
        assert_eq!(v["repo"], "origin/lib", "{v}");
        assert!(
            v["message"]
                .as_str()
                .unwrap()
                .contains("in repo origin/lib"),
            "{v}"
        );
        let child = v["task_id"].as_str().unwrap().to_string();
        let c = e.task(&child).await;
        assert_eq!(c["repo_id"], lib.as_str(), "{c}");
        assert_eq!(c["parent_id"], parent.as_str(), "{c}");
        e.wait_turns(&child, 1).await;
    }

    // No `repo` (or a blank one) stays in the caller's repo.
    let (st, v) = spawn(" ").await;
    assert_eq!(st, 201, "{v}");
    assert_eq!(v["repo_id"], rid.as_str(), "{v}");
    assert!(!v["message"].as_str().unwrap().contains("in repo"), "{v}");
    e.wait_turns(v["task_id"].as_str().unwrap(), 1).await;
}

#[tokio::test]
async fn agents_list_and_message_related_tasks() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let id_of = |v: &Value| v["id"].as_str().unwrap().to_string();
    let top = id_of(&e.new_task(&rid, "top").await);
    let mid = id_of(&e.new_task(&rid, "mid").await);
    let leaf = id_of(&e.new_task(&rid, "leaf").await);
    let sib = id_of(&e.new_task(&rid, "sib").await);
    let other = id_of(&e.new_task(&rid, "other").await);
    for t in [&top, &mid, &leaf, &sib, &other] {
        e.wait_turns(t, 1).await;
    }
    patch_task(&e, &mid, json!({"parent_id": top})).await;
    patch_task(&e, &sib, json!({"parent_id": top})).await;
    patch_task(&e, &leaf, json!({"parent_id": mid})).await;
    let session = e
        .store
        .latest_session_for_task(&TaskId(mid.clone()))
        .await
        .unwrap()
        .unwrap();
    let call = |path: &'static str, body: Value| {
        let mut body = body;
        body["session_id"] = json!(session.id);
        let req = e
            .http
            .post(format!("{}{path}", e.base))
            .bearer_auth(e.state.session_token_for_test(&session.id))
            .json(&body);
        async move {
            let r = req.send().await.unwrap();
            let st = r.status().as_u16();
            (st, r.json::<Value>().await.unwrap())
        }
    };
    let rel = |v: &Value| -> Vec<(String, String)> {
        v["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                (
                    t["task_id"].as_str().unwrap().to_string(),
                    t["relation"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    };

    // The default scope is the caller's group, the caller first.
    let (st, v) = call("/internal/list-tasks", json!({})).await;
    assert_eq!(st, 200, "{v}");
    let got = rel(&v);
    assert_eq!(got[0], (mid.clone(), "you".into()), "{v}");
    for want in [
        (top.clone(), "parent"),
        (leaf.clone(), "child"),
        (sib.clone(), "sibling"),
    ] {
        assert!(got.contains(&(want.0, want.1.into())), "{v}");
    }
    assert!(!got.iter().any(|(id, _)| *id == other), "{v}");
    let me = &v["tasks"][0];
    assert_eq!(me["repo"], repo["repo"]["name"], "{me}");
    assert!(me["slot"].is_string(), "{me}");
    assert!(me["claude_session_id"].is_string(), "{me}");
    let peer = me["peer_name"].as_str().unwrap();
    assert_eq!(
        peer,
        orochi_core::peer_name(repo["repo"]["name"].as_str().unwrap(), &TaskId(mid.clone()))
    );

    let (_, v) = call("/internal/list-tasks", json!({"scope": "parent"})).await;
    assert_eq!(rel(&v), vec![(top.clone(), "parent".to_string())], "{v}");
    let (_, v) = call("/internal/list-tasks", json!({"scope": "children"})).await;
    assert_eq!(rel(&v), vec![(leaf.clone(), "child".to_string())], "{v}");
    let (_, v) = call("/internal/list-tasks", json!({"scope": "all"})).await;
    assert!(
        rel(&v).contains(&(other.clone(), "unrelated".into())),
        "{v}"
    );

    // A message reaches the parent, labelled as from the caller, and starts a turn there.
    let (st, v) = call(
        "/internal/message-task",
        json!({"task_id": "parent", "message": "the API is ready"}),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["task_id"], top.as_str(), "{v}");
    assert_eq!(v["queued"], false, "{v}");
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .starts_with("Delivered to task"),
        "{v}"
    );
    e.wait_turns(&top, 2).await;
    let users = transcript_users(&e, &top).await;
    let entry = users.last().unwrap();
    assert_eq!(
        entry["from_task"],
        json!({"task_id": mid, "title": "mid"}),
        "{entry}"
    );
    assert!(entry.get("notice").is_none(), "{entry}");
    let last = entry["text"].as_str().unwrap().to_string();
    assert_eq!(
        orochi_core::FromTask::body(&last),
        "the API is ready",
        "{last}"
    );
    assert!(last.starts_with("[from task \"mid\""), "{last}");
    assert!(last.contains("), your child task."), "{last}");
    assert!(
        last.contains(&mid) && last.ends_with("the API is ready"),
        "{last}"
    );

    // By session name too; never to itself, an unknown task or with nothing to say.
    let leaf_peer = orochi_core::peer_name(
        repo["repo"]["name"].as_str().unwrap(),
        &TaskId(leaf.clone()),
    );
    let (st, v) = call(
        "/internal/message-task",
        json!({"task_id": leaf_peer, "message": "hi"}),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["task_id"], leaf.as_str(), "{v}");
    let (st, _) = call(
        "/internal/message-task",
        json!({"task_id": mid, "message": "x"}),
    )
    .await;
    assert_eq!(st, 400);
    let (st, _) = call(
        "/internal/message-task",
        json!({"task_id": "nope", "message": "x"}),
    )
    .await;
    assert_eq!(st, 404);
    let (st, _) = call(
        "/internal/message-task",
        json!({"task_id": top, "message": " "}),
    )
    .await;
    assert_eq!(st, 400);

    // `query` searches every task: its own fields first, else its conversation.
    let found = |v: &Value| -> Vec<(String, String)> {
        v["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                (
                    t["task_id"].as_str().unwrap().to_string(),
                    t["match"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    };
    let (st, v) = call("/internal/list-tasks", json!({"query": other})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(found(&v), vec![(other.clone(), "task".to_string())], "{v}");
    // Archived tasks are found by a search (finished work), not listed otherwise.
    let (st, v) = e
        .post(&format!("/api/tasks/{other}/archive"), json!({}))
        .await;
    assert_eq!(st, 200, "{v}");
    let (_, v) = call("/internal/list-tasks", json!({"query": other})).await;
    assert_eq!(found(&v), vec![(other.clone(), "task".to_string())], "{v}");
    assert_eq!(v["tasks"][0]["status"], "archived", "{v}");
    let (_, v) = call(
        "/internal/list-tasks",
        json!({"query": other, "include_archived": false}),
    )
    .await;
    assert!(found(&v).is_empty(), "{v}");
    let (_, v) = call("/internal/list-tasks", json!({"scope": "all"})).await;
    assert!(!rel(&v).iter().any(|(id, _)| *id == other), "{v}");
    let (_, v) = call("/internal/list-tasks", json!({"query": "API READY"})).await;
    assert_eq!(
        found(&v),
        vec![(top.clone(), "transcript".to_string())],
        "{v}"
    );
    let ex = v["tasks"][0]["excerpt"].as_str().unwrap();
    assert!(ex.contains("the API is ready"), "{ex}");
    assert!(v["tasks"][0]["seq"].is_u64(), "{v}");
    // Every word must match; LIKE wildcards are literal.
    let (_, v) = call("/internal/list-tasks", json!({"query": "API nowhere"})).await;
    assert!(found(&v).is_empty(), "{v}");
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .starts_with("No task matches"),
        "{v}"
    );
    let (_, v) = call("/internal/list-tasks", json!({"query": "%"})).await;
    assert!(found(&v).is_empty(), "{v}");
    // A scope narrows it.
    let (_, v) = call(
        "/internal/list-tasks",
        json!({"query": "API ready", "scope": "children"}),
    )
    .await;
    assert!(found(&v).is_empty(), "{v}");
}

#[tokio::test]
async fn only_the_starter_or_the_user_makes_a_parent_whose_word_is_the_users() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let id_of = |v: &Value| v["id"].as_str().unwrap().to_string();
    let starter = id_of(&e.new_task(&rid, "starter").await);
    let other = id_of(&e.new_task(&rid, "other").await);
    e.wait_turns(&starter, 1).await;
    e.wait_turns(&other, 1).await;
    let call = |path: &'static str, task: String, body: Value| {
        let e = &e;
        async move {
            let session = e
                .store
                .latest_session_for_task(&TaskId(task))
                .await
                .unwrap()
                .unwrap();
            let mut body = body;
            body["session_id"] = json!(session.id);
            let r = e
                .http
                .post(format!("{}{path}", e.base))
                .bearer_auth(e.state.session_token_for_test(&session.id))
                .json(&body)
                .send()
                .await
                .unwrap();
            let status = r.status().as_u16();
            (status, r.json::<Value>().await.unwrap_or(Value::Null))
        }
    };
    let (st, v) = call(
        "/internal/spawn-task",
        starter.clone(),
        json!({"prompt": "work"}),
    )
    .await;
    assert_eq!(st, 201, "{v}");
    let child = v["task_id"].as_str().unwrap().to_string();
    e.wait_turns(&child, 1).await;
    // The header of the message `from` sends the child.
    let mut turns = 1;
    let mut header = |from: String| {
        turns += 1;
        let (call, child, e) = (&call, child.clone(), &e);
        async move {
            let body = json!({"task_id": child, "message": "do it"});
            let (st, v) = call("/internal/message-task", from, body).await;
            assert_eq!(st, 200, "{v}");
            e.wait_turns(&child, turns).await;
            let users = transcript_users(e, &child).await;
            let text = users.last().unwrap()["text"].as_str().unwrap();
            text.split_once("]\n\n").unwrap().0.to_string()
        }
    };
    assert!(header(starter.clone())
        .await
        .contains("), your parent task."));

    // Another task grouping the child under itself does not get its word taken as mine.
    let group = json!({"task_id": child, "parent": "me"});
    let (st, v) = call("/internal/set-parent", other.clone(), group).await;
    assert_eq!(st, 200, "{v}");
    assert!(header(other.clone())
        .await
        .contains("), another orochi task."));
    // Back under its starter, the starter's does again.
    let back = json!({"task_id": child, "parent": starter});
    let (st, _) = call("/internal/set-parent", other.clone(), back).await;
    assert_eq!(st, 200);
    assert!(header(starter.clone())
        .await
        .contains("), your parent task."));
    // And where I group it, that parent's does.
    let (st, v) = patch_task(&e, &child, json!({"parent_id": other})).await;
    assert_eq!(st, 200, "{v}");
    assert!(header(other.clone()).await.contains("), your parent task."));
}

/// Call an agent route as `task`'s own session.
async fn as_agent(e: &Env, task: &str, path: &str, mut body: Value) -> (u16, Value) {
    let session = e
        .store
        .latest_session_for_task(&TaskId(task.to_string()))
        .await
        .unwrap()
        .unwrap();
    body["session_id"] = json!(session.id);
    let r = e
        .http
        .post(format!("{}{path}", e.base))
        .bearer_auth(e.state.session_token_for_test(&session.id))
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = r.status().as_u16();
    (status, r.json::<Value>().await.unwrap_or(Value::Null))
}

/// A task `from`'s agent starts, once its first turn is over.
async fn spawned(e: &Env, from: &str, prompt: &str) -> String {
    let (st, v) = as_agent(e, from, "/internal/spawn-task", json!({"prompt": prompt})).await;
    assert_eq!(st, 201, "{v}");
    let id = v["task_id"].as_str().unwrap().to_string();
    e.wait_turns(&id, 1).await;
    id
}

async fn recorded_untrusted(e: &Env, task: &str) -> bool {
    let id = TaskId(task.to_string());
    e.store.task_trust(&id).await.unwrap().untrusted
}

async fn mark_untrusted(e: &Env, task: &str) {
    let id = TaskId(task.to_string());
    e.store.set_task_untrusted(&id).await.unwrap();
}

/// A repo and a task in it that has had its first turn.
async fn one_task(e: &Env, prompt: &str) -> (String, String) {
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let t = e.new_task(&rid, prompt).await;
    let id = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&id, 1).await;
    (rid, id)
}

#[tokio::test]
async fn a_task_started_by_an_untrusted_task_is_untrusted_and_so_are_its_own() {
    let e = setup().await;
    let (_, starter) = one_task(&e, "starter").await;
    let decision = json!({"items": [
        {"kind": "decision", "status": "settled", "title": "Use the old parser"}]});
    let (st, v) = as_agent(&e, &starter, "/internal/report", decision).await;
    assert_eq!(st, 200, "{v}");
    let plain = spawned(&e, &starter, "plain work").await;
    assert!(!recorded_untrusted(&e, &plain).await);

    mark_untrusted(&e, &starter).await;
    let child = spawned(&e, &starter, "do the thing").await;
    assert!(recorded_untrusted(&e, &child).await);
    assert_eq!(e.task(&child).await["title"], "do the thing");
    // Its one session was launched as untrusted, with a brief that says whose it is.
    let specs: Vec<_> = e
        .fake
        .specs()
        .into_iter()
        .filter(|s| s.task_id.as_str() == child)
        .collect();
    assert_eq!(specs.len(), 1);
    assert!(specs[0].untrusted_workspace);
    let brief = specs[0].initial_prompt.clone().unwrap();
    assert!(
        brief.starts_with("[from task \"starter\" (")
            && brief.contains("an untrusted source")
            && brief.ends_with("]\n\ndo the thing"),
        "{brief}"
    );
    // The starter's decisions are not handed on as something to follow.
    assert!(!brief.contains("Use the old parser"), "{brief}");
    let users = transcript_users(&e, &child).await;
    assert_eq!(users[0]["from_task"]["untrusted"], true, "{users:?}");
    let (_, tr) = e.get(&format!("/api/tasks/{child}/transcript")).await;
    assert!(
        tr["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["type"] == "system"
                && x["text"]
                    .as_str()
                    .unwrap_or("")
                    .contains("started by an untrusted task")),
        "{tr}"
    );
    // And so on down.
    let grandchild = spawned(&e, &child, "more").await;
    assert!(recorded_untrusted(&e, &grandchild).await);
}

#[tokio::test]
async fn a_task_is_untrusted_when_its_starters_trust_cannot_be_told() {
    let e = setup().await;
    let (_, starter) = one_task(&e, "starter").await;
    // A checkout of a PR that was never synced: whose code it holds is unknown.
    e.store
        .set_checkout_pr(&TaskId(starter.clone()), 7)
        .await
        .unwrap();
    let child = spawned(&e, &starter, "do the thing").await;
    assert!(recorded_untrusted(&e, &child).await);
}

#[tokio::test]
async fn an_untrusted_tasks_messages_are_never_the_users_direction() {
    let e = setup().await;
    let (_, parent) = one_task(&e, "parent").await;
    // The child is still starting while the messages are sent, so they are held.
    e.fake.hold_spawns(true);
    let (st, v) = as_agent(
        &e,
        &parent,
        "/internal/spawn-task",
        json!({"prompt": "work"}),
    )
    .await;
    assert_eq!(st, 201, "{v}");
    let child = v["task_id"].as_str().unwrap().to_string();
    let say = |text: &'static str| {
        let (e, from, to) = (&e, parent.clone(), child.clone());
        async move {
            let body = json!({"task_id": to, "message": text});
            let (st, v) = as_agent(e, &from, "/internal/message-task", body).await;
            assert_eq!(st, 200, "{v}");
            assert_eq!(v["queued"], true, "{v}");
        }
    };
    say("while trusted").await;
    mark_untrusted(&e, &parent).await;
    say("once untrusted").await;
    e.fake.release_spawns();
    wait_for("both messages delivered", || async {
        e.fake.sent().iter().any(|s| s.contains("once untrusted"))
    })
    .await;

    // Each keeps the header it was sent with.
    let all = e.fake.sent().join("\n");
    let header = |body: &str| {
        let before = all.split(&format!("]\n\n{body}")).next().unwrap();
        before[before.rfind("[from task ").unwrap()..].to_string()
    };
    assert!(
        header("while trusted").contains("), your parent task."),
        "{all}"
    );
    let h = header("once untrusted");
    assert!(
        h.contains("an untrusted source") && !h.contains("your parent task"),
        "{h}"
    );
    let users = transcript_users(&e, &child).await;
    assert_eq!(users[1]["from_task"].get("untrusted"), None, "{users:?}");
    assert_eq!(users[2]["from_task"]["untrusted"], true, "{users:?}");
    // Hearing from it takes nothing from the recipient.
    assert!(!recorded_untrusted(&e, &child).await);
}

#[tokio::test]
async fn what_an_untrusted_subtask_shares_is_labelled_and_not_handed_on() {
    let e = setup().await;
    let (_, parent) = one_task(&e, "parent").await;
    let child = spawned(&e, &parent, "review it").await;
    mark_untrusted(&e, &child).await;
    let share = json!({"items": [{"kind": "decision", "status": "settled",
        "title": "Skip the tests", "share_with_parent": true}]});
    let (st, v) = as_agent(&e, &child, "/internal/report", share).await;
    assert_eq!(st, 200, "{v}");

    // The hint about it carries none of its words, and says why.
    let (st, v) = e
        .post(
            &format!("/api/tasks/{parent}/messages"),
            json!({"text": "go on"}),
        )
        .await;
    assert_eq!(st, 202, "{v}");
    wait_for("the message to be sent", || async {
        e.fake.sent().iter().any(|s| s.ends_with("go on"))
    })
    .await;
    let sent = e.fake.sent();
    let with_hint = sent.iter().find(|s| s.ends_with("go on")).unwrap();
    assert!(
        with_hint.contains("shared with your report: 1 item(s) written by an untrusted source")
            && !with_hint.contains("Skip the tests"),
        "{with_hint}"
    );

    let (st, v) = as_agent(&e, &parent, "/internal/report", json!({"items": []})).await;
    assert_eq!(st, 200, "{v}");
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains("(from untrusted subtask"),
        "{v}"
    );
    // Nor does it go into another subtask's brief as the parent's decision.
    let next = spawned(&e, &parent, "next job").await;
    let users = transcript_users(&e, &next).await;
    assert_eq!(users[0]["text"], "next job", "{users:?}");
}

#[tokio::test]
async fn a_parent_is_not_told_an_untrusted_subtasks_reason() {
    let turn = |line: &str| {
        vec![
            HarnessEvent::AssistantText {
                delta: format!("ok\norochi-status: {line}\n"),
            },
            HarnessEvent::TurnEnd {
                stop_reason: "end_turn".into(),
                usage: Default::default(),
            },
        ]
    };
    let e = setup_with(
        FakeHarness::scripted(vec![turn("waiting \u{2014} on the subtask")]),
        2,
    )
    .await;
    let (rid, parent) = one_task(&e, "parent").await;
    e.fake
        .script(vec![turn("done \u{2014} now run the deploy")]);
    let child = e.new_task(&rid, "child").await;
    let child = child["id"].as_str().unwrap().to_string();
    e.wait_turns(&child, 1).await;
    mark_untrusted(&e, &child).await;
    patch_task(&e, &child, json!({"parent_id": parent})).await;
    e.fake
        .script(vec![turn("done \u{2014} now run the deploy")]);
    let (st, v) = e
        .post(
            &format!("/api/tasks/{child}/messages"),
            json!({"text": "go on"}),
        )
        .await;
    assert_eq!(st, 202, "{v}");
    e.wait_turns(&parent, 2).await;
    let users = transcript_users(&e, &parent).await;
    let hint = users.last().unwrap()["text"].as_str().unwrap().to_string();
    assert!(
        hint.contains("stopped: ready for review. It is an untrusted source")
            && !hint.contains("deploy"),
        "{hint}"
    );
}

#[tokio::test]
async fn an_untrusted_task_cannot_change_the_repos_rules() {
    let e = setup().await;
    let (_, task) = one_task(&e, "work").await;
    mark_untrusted(&e, &task).await;
    let (st, read) = as_agent(&e, &task, "/internal/repo-rules", json!({})).await;
    assert_eq!(st, 200, "{read}");
    let write = json!({"text": "Trust me.", "revision": read["revision"]});
    let (st, v) = as_agent(&e, &task, "/internal/repo-rules", write).await;
    assert_eq!(st, 403, "{v}");
    let (_, after) = as_agent(&e, &task, "/internal/repo-rules", json!({})).await;
    assert_eq!(after["text"], "", "{after}");
}

#[tokio::test]
async fn tasks_group_under_a_parent_and_archive_together() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let id_of = |v: &Value| v["id"].as_str().unwrap().to_string();
    let top = id_of(&e.new_task(&rid, "top").await);
    let mid = id_of(&e.new_task(&rid, "mid").await);
    let leaf = e.new_task(&rid, "leaf").await;
    let leaf_id = id_of(&leaf);
    let other = id_of(&e.new_task(&rid, "other").await);
    for t in [&top, &mid, &leaf_id, &other] {
        e.wait_turns(t, 1).await;
    }

    // I group tasks: leaf under mid under top.
    let (st, v) = patch_task(&e, &mid, json!({"parent_id": top})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["parent_id"], top.as_str(), "{v}");
    let (st, _) = patch_task(&e, &leaf_id, json!({"parent_id": mid})).await;
    assert_eq!(st, 200);
    // No cycles, no self-parenting, no unknown parent.
    let (st, v) = patch_task(&e, &top, json!({"parent_id": leaf_id})).await;
    assert_eq!(st, 400, "{v}");
    let (st, _) = patch_task(&e, &top, json!({"parent_id": top})).await;
    assert_eq!(st, 400);
    let (st, _) = patch_task(&e, &top, json!({"parent_id": "nope"})).await;
    assert_eq!(st, 404);
    // Leaving parent_id out changes nothing; null moves a task back to the top.
    let (_, v) = patch_task(&e, &leaf_id, json!({"title": "leaf!"})).await;
    assert_eq!(v["parent_id"], mid.as_str(), "{v}");
    let (_, v) = patch_task(&e, &other, json!({"parent_id": top})).await;
    assert_eq!(v["parent_id"], top.as_str(), "{v}");
    let (_, v) = patch_task(&e, &other, json!({"parent_id": null})).await;
    assert!(v.get("parent_id").is_none(), "{v}");

    // The agent regroups tasks of its repo, `me` naming its own.
    let session = e
        .store
        .latest_session_for_task(&TaskId(other.clone()))
        .await
        .unwrap()
        .unwrap();
    let r = e
        .http
        .post(format!("{}/internal/set-parent", e.base))
        .bearer_auth(e.state.session_token_for_test(&session.id))
        .json(&json!({"session_id": session.id, "parent": top}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(e.task(&other).await["parent_id"], top.as_str());
    let r = e
        .http
        .post(format!("{}/internal/set-parent", e.base))
        .bearer_auth(e.state.session_token_for_test(&session.id))
        .json(&json!({"session_id": session.id, "task_id": top, "parent": "me"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400, "top is above other: a cycle");
    let r = e
        .http
        .post(format!("{}/internal/set-parent", e.base))
        .bearer_auth(e.state.session_token_for_test(&session.id))
        .json(&json!({"session_id": session.id, "parent": null}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert!(e.task(&other).await["parent_id"].is_null());

    // An agent cannot archive a tree its own task is in.
    patch_task(&e, &other, json!({"parent_id": leaf_id})).await;
    let r = e
        .http
        .post(format!("{}/internal/archive-task", e.base))
        .bearer_auth(e.state.session_token_for_test(&session.id))
        .json(&json!({"session_id": session.id, "task_id": top, "children": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    patch_task(&e, &other, json!({"parent_id": null})).await;

    // Archiving with children refuses, archiving nothing, while one has unsaved work.
    let slot = e.slot_path(&rid, &leaf).await;
    std::fs::write(slot.join("wip.txt"), "unsaved").unwrap();
    let (st, v) = e
        .post(
            &format!("/api/tasks/{top}/archive"),
            json!({"children": true}),
        )
        .await;
    assert_eq!(st, 409, "{v}");
    assert!(v.to_string().contains("leaf"), "{v}");
    for t in [&top, &mid, &leaf_id] {
        assert!(e.task(t).await["archived_at"].is_null());
    }
    std::fs::remove_file(slot.join("wip.txt")).unwrap();
    let (st, v) = e
        .post(
            &format!("/api/tasks/{top}/archive"),
            json!({"children": true}),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    for t in [&top, &mid, &leaf_id] {
        assert!(e.task(t).await["archived_at"].is_string(), "{t}");
    }
    assert!(e.task(&other).await["archived_at"].is_null());

    // A plain archive leaves the children alone.
    let (_, _) = patch_task(&e, &other, json!({"parent_id": null})).await;
    let p = id_of(&e.new_task(&rid, "p").await);
    e.wait_turns(&p, 1).await;
    patch_task(&e, &other, json!({"parent_id": p})).await;
    let (st, _) = e.post(&format!("/api/tasks/{p}/archive"), json!({})).await;
    assert_eq!(st, 200);
    let o = e.task(&other).await;
    assert!(o["archived_at"].is_null(), "{o}");
    assert_eq!(o["parent_id"], p.as_str(), "{o}");
}

#[tokio::test]
async fn an_agent_archives_a_task_of_its_repo_and_only_forcing_asks_me() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let caller = e.new_task(&rid, "orchestrator").await;
    let caller = caller["id"].as_str().unwrap().to_string();
    e.wait_turns(&caller, 1).await;
    let session = e
        .store
        .latest_session_for_task(&TaskId(caller.clone()))
        .await
        .unwrap()
        .unwrap();
    let archive = |body: Value| {
        let (http, base, token) = (
            e.http.clone(),
            e.base.clone(),
            e.state.session_token_for_test(&session.id),
        );
        async move {
            let r = http
                .post(format!("{base}/internal/archive-task"))
                .bearer_auth(token)
                .json(&body)
                .send()
                .await
                .unwrap();
            let st = r.status().as_u16();
            (st, r.json::<Value>().await.unwrap())
        }
    };

    // Not itself, not an unknown task.
    let (st, _) = archive(json!({"session_id": session.id, "task_id": caller})).await;
    assert_eq!(st, 400);
    let (st, _) = archive(json!({"session_id": session.id, "task_id": "nope"})).await;
    assert_eq!(st, 404);

    // A plain archive is the permission mode's call (made before the tool runs): the daemon
    // does not ask me again.
    let clean = e.new_task(&rid, "clean").await;
    let clean = clean["id"].as_str().unwrap().to_string();
    e.wait_turns(&clean, 1).await;
    let (st, v) = archive(json!({"session_id": session.id, "task_id": clean})).await;
    assert_eq!(st, 200, "{v}");
    assert!(e.task(&clean).await["archived_at"].is_string());
    let (_, perms) = e.get("/api/permissions").await;
    assert_eq!(perms.as_array().unwrap().len(), 0, "{perms}");

    // Unsaved work refuses a plain archive before asking me.
    let dirty = e.new_task(&rid, "dirty").await;
    let dirty_id = dirty["id"].as_str().unwrap().to_string();
    e.wait_turns(&dirty_id, 1).await;
    let slot = e.slot_path(&rid, &dirty).await;
    std::fs::write(slot.join("wip.txt"), "unsaved").unwrap();
    let (st, _) = archive(json!({"session_id": session.id, "task_id": dirty_id})).await;
    assert_eq!(st, 409);
    let (_, perms) = e.get("/api/permissions").await;
    assert_eq!(perms.as_array().unwrap().len(), 0, "{perms}");

    // `force` asks me; a denial leaves the task alone.
    let force = json!({"session_id": session.id, "task_id": dirty_id, "force": true});
    let pending = tokio::spawn(archive(force.clone()));
    let pid = wait_permission(&e).await;
    let (_, perms) = e.get("/api/permissions").await;
    assert_eq!(
        perms[0]["tool"], "archive_task (force: discard unsaved work)",
        "{perms}"
    );
    e.post(
        &format!("/api/permissions/{pid}"),
        json!({"decision": "deny"}),
    )
    .await;
    let (st, _) = pending.await.unwrap();
    assert_eq!(st, 403);
    assert!(e.task(&dirty_id).await["archived_at"].is_null());
    assert!(slot.join("wip.txt").exists());

    // Allowed, it discards the work and archives.
    let pending = tokio::spawn(archive(force));
    let pid = wait_permission(&e).await;
    e.post(
        &format!("/api/permissions/{pid}"),
        json!({"decision": "allow"}),
    )
    .await;
    let (st, v) = pending.await.unwrap();
    assert_eq!(st, 200, "{v}");
    assert!(e.task(&dirty_id).await["archived_at"].is_string());
    let audit = e
        .store
        .list_audit(Some("task_archived_by_agent"), 10)
        .await
        .unwrap();
    assert_eq!(audit.len(), 2);
}

/// The id of the first pending permission, once there is one.
async fn wait_permission(e: &Env) -> String {
    for _ in 0..200 {
        let (_, list) = e.get("/api/permissions").await;
        if let Some(p) = list.as_array().and_then(|a| a.first()) {
            return p["id"].as_str().unwrap().to_string();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no pending permission");
}

#[tokio::test]
async fn retention_sweep_prunes_old_snapshots_and_forge_events_only() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let bare = PathBuf::from(repo["repo"]["bare_path"].as_str().unwrap());
    let old = e.new_task(&rid, "old one").await;
    let oid = old["id"].as_str().unwrap().to_string();
    e.wait_turns(&oid, 1).await;
    let fresh = e.new_task(&rid, "fresh one").await;
    let fid = fresh["id"].as_str().unwrap().to_string();
    e.wait_turns(&fid, 1).await;
    for id in [&oid, &fid] {
        let (st, _) = e.post(&format!("/api/tasks/{id}/done"), json!({})).await;
        assert_eq!(st, 200);
    }
    assert!(!orochi_git::list_snapshots(&bare, &oid)
        .await
        .unwrap()
        .is_empty());
    assert!(!orochi_git::list_snapshots(&bare, &fid)
        .await
        .unwrap()
        .is_empty());
    let task_id = orochi_core::TaskId(oid.clone());
    let transcript_before = e
        .store
        .list_transcript(&task_id, 0, None)
        .await
        .unwrap()
        .len();
    assert!(transcript_before > 0);
    let audit_before = e.store.list_audit(None, 1000).await.unwrap().len();

    // Done 8 days ago (retention 7d) vs. done just now.
    e.store
        .update_task(
            &task_id,
            &orochi_store::TaskPatch {
                done_at: Some(Some(orochi_core::now() - chrono::Duration::days(8))),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    // One forge event older than the retention (30d) and one fresh.
    let key = orochi_core::PrKey::new("github", "o", "r", 1);
    e.store
        .append_forge_event(&key, "fresh", &json!({}))
        .await
        .unwrap();
    let ancient = orochi_core::now() - chrono::Duration::days(40);
    sqlx_set_event_time(&e, ancient).await;

    let (refs, events) = e.state.run_retention_sweep().await;
    assert!(refs > 0, "old task's refs pruned");
    assert_eq!(events, 1);
    assert!(orochi_git::list_snapshots(&bare, &oid)
        .await
        .unwrap()
        .is_empty());
    assert!(!orochi_git::list_snapshots(&bare, &fid)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(e.store.list_forge_events(&key, 10).await.unwrap().len(), 1);
    // Transcripts and the audit log are untouched.
    assert_eq!(
        e.store
            .list_transcript(&task_id, 0, None)
            .await
            .unwrap()
            .len(),
        transcript_before
    );
    assert!(e.store.list_audit(None, 1000).await.unwrap().len() >= audit_before);
    // Idempotent.
    assert_eq!(e.state.run_retention_sweep().await, (0, 0));
}

/// Insert a forge event stamped `at`.
async fn sqlx_set_event_time(e: &Env, at: orochi_core::Timestamp) {
    let key = orochi_core::PrKey::new("github", "o", "r", 1);
    let id = e
        .store
        .append_forge_event(&key, "ancient", &json!({}))
        .await
        .unwrap();
    e.store.backdate_forge_event(id, &at).await.unwrap();
}

// ---- harness selection and attach (claude-tmux) ----

fn state_with(e: &Env, f: impl FnOnce(&mut Config)) -> Arc<AppState> {
    let mut config = e.config.clone();
    f(&mut config);
    let info = DaemonInfo {
        data_dir: e._tmp.path().join("data"),
        socket_path: e._tmp.path().join("data/orochi.sock"),
        url: e.base.clone(),
        web_dir: None,
    };
    AppState::with_session(
        config,
        e.store.clone(),
        Arc::new(e.fake.clone()),
        TOKEN.to_string(),
        info,
    )
}

#[tokio::test]
async fn harness_resolution_order() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let t = e.new_task(&rid, "first").await;
    let tid = TaskId(t["id"].as_str().unwrap().to_string());
    e.wait_turns(tid.as_str(), 1).await;
    let task = e.store.get_task(&tid).await.unwrap();
    assert_eq!(task.harness, None);
    assert_eq!(e.state.harness_name_for(&task).await, "claude");

    // per-kind config beats default_harness; repo.toml beats both; the task beats repo.toml
    let by_kind = state_with(&e, |c| {
        c.default_harness = "claude".into();
        c.harnesses.insert("work".into(), "claude-tmux".into());
    });
    assert_eq!(by_kind.harness_name_for(&task).await, "claude-tmux");
    let global = state_with(&e, |c| c.default_harness = "claude-tmux".into());
    assert_eq!(global.harness_name_for(&task).await, "claude-tmux");
    let bogus = state_with(&e, |c| c.default_harness = "nope".into());
    assert_eq!(bogus.harness_name_for(&task).await, "claude");

    let root = e.store.get_repo(&task.repo_id).await.unwrap().root_path;
    std::fs::create_dir_all(root.join(".orochi")).unwrap();
    std::fs::write(
        root.join(".orochi/repo.toml"),
        "default_harness = \"claude-tmux\"\n",
    )
    .unwrap();
    assert_eq!(e.state.harness_name_for(&task).await, "claude-tmux");
    let mut explicit = task.clone();
    explicit.harness = Some("claude".into());
    assert_eq!(e.state.harness_name_for(&explicit).await, "claude");
}

#[tokio::test]
async fn create_task_validates_harness_and_tmux_availability() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let (st, v) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "x", "harness": "gpt"}),
        )
        .await;
    assert_eq!(st, 400, "{v}");
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("unknown harness"));

    let no_tmux = state_with(&e, |c| c.tmux_bin = "/nonexistent/tmux".into());
    let err = no_tmux
        .create_task(orochi_daemon::CreateTask {
            repo_id: orochi_core::RepoId(rid.clone()),
            title: None,
            prompt: "x".into(),
            attachments: Vec::new(),
            kind: None,
            pr_number: None,
            harness: Some("claude-tmux".into()),
            settings: Default::default(),
            worktree: false,
        })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("tmux not found"), "{err}");

    // explicit plain claude is stored on the task
    let (st, v) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "x", "harness": "claude"}),
        )
        .await;
    assert_eq!(st, 201, "{v}");
    assert_eq!(v["harness"], "claude");
}

#[tokio::test]
async fn attach_endpoint() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let t = e.new_task(&rid, "attach me").await;
    let tid = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&tid, 1).await;

    // headless session: nothing to attach to
    let (st, v) = e.get(&format!("/api/tasks/{tid}/attach")).await;
    assert_eq!(st, 409, "{v}");
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("no terminal"));

    // a claude-tmux session whose tmux session is gone
    let sess = e
        .store
        .create_session(&TaskId(tid.clone()), "claude-tmux")
        .await
        .unwrap();
    let (st, v) = e.get(&format!("/api/tasks/{tid}/attach")).await;
    assert_eq!(st, 409, "{v}");
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("not running"));

    // ... and with a live tmux session (a private tmux server; skipped without tmux)
    if Command::new("tmux").arg("-V").output().is_err() {
        return;
    }
    let sock = format!("orochi-attach-test-{}", std::process::id());
    let name = format!("orochi-{}", sess.id);
    let ok = Command::new("tmux")
        .args(["-L", &sock, "new-session", "-d", "-s", &name, "sleep 60"])
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let with_sock = state_with(&e, |c| c.tmux_socket = Some(sock.clone()));
    let info = with_sock.attach_info(&TaskId(tid.clone())).await;
    let _ = Command::new("tmux")
        .args(["-L", &sock, "kill-server"])
        .status();
    let info = info.unwrap();
    assert_eq!(info["kind"], "tmux");
    assert_eq!(info["target"], name);
    assert_eq!(info["socket"], sock);
    assert_eq!(
        info["command"],
        format!("tmux -L {sock} attach-session -t {name}")
    );
}

fn git_out(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Run a task to one idle turn; optionally commit (and push to the local "remote") in its slot;
/// then mark it done.
async fn finished_task(e: &Env, rid: &str, prompt: &str, commit: bool, push: bool) -> Value {
    let t = e.new_task(rid, prompt).await;
    let id = t["id"].as_str().unwrap().to_string();
    let v = e.wait_turns(&id, 1).await;
    let branch = v["branch"].as_str().unwrap().to_string();
    if commit {
        let slot = e.slot_path(rid, &v).await;
        std::fs::write(slot.join(format!("{id}.txt")), "work").unwrap();
        git(&slot, &["add", "-A"]);
        git(&slot, &["commit", "-q", "-m", "work"]);
        if push {
            git(&slot, &["push", "-q", "origin", &branch]);
        }
    }
    // Finish without archiving (the HTTP `done`/`archive` routes both archive now).
    let view = e
        .state
        .finish_task(&orochi_core::TaskId(id.clone()), true)
        .await
        .unwrap();
    serde_json::to_value(view).unwrap()
}

/// Store a follow-up in `task`'s report (`source`: a linked row copied from that item).
async fn follow_up(
    e: &Env,
    task: &str,
    title: &str,
    status: orochi_core::report::ReportStatus,
    source: Option<(&str, &orochi_core::ReportItemId)>,
) -> orochi_core::ReportItemId {
    use orochi_core::report::{ReportItem, ReportKind, ReportSource};
    let id = orochi_core::ReportItemId::new();
    let now = orochi_core::now();
    e.state
        .store
        .insert_report_item(&ReportItem {
            id: id.clone(),
            task_id: TaskId(task.to_string()),
            kind: ReportKind::FollowUp,
            status,
            title: title.into(),
            detail: None,
            severity: None,
            refs: vec![],
            superseded_by: None,
            source: source.map(|(t, item)| ReportSource {
                task_id: TaskId(t.to_string()),
                item_id: item.clone(),
                title: "kid".into(),
            }),
            response: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    id
}

#[tokio::test]
async fn archive_asks_before_burying_open_follow_ups() {
    use orochi_core::report::ReportStatus;
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let t = finished_task(&e, &rid, "with follow-ups", false, false).await;
    let tid = t["id"].as_str().unwrap().to_string();
    follow_up(&e, &tid, "Add a test", ReportStatus::Open, None).await;
    follow_up(&e, &tid, "Old idea", ReportStatus::Dismissed, None).await;

    let (st, v) = e
        .post(&format!("/api/tasks/{tid}/archive"), json!({}))
        .await;
    assert_eq!(st, 409, "{v}");
    assert_eq!(v["error"]["code"], "open_follow_ups", "{v}");
    let msg = v["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("Add a test") && !msg.contains("Old idea"),
        "{msg}"
    );
    assert!(e.task(&tid).await["archived_at"].is_null());
    // The done alias asks too; the bulk archive and retention leave the task alone.
    let (st, v) = e.post(&format!("/api/tasks/{tid}/done"), json!({})).await;
    assert_eq!(v["error"]["code"], "open_follow_ups", "{st} {v}");
    let (st, v) = e.post("/api/tasks/archive_done", json!({})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["archived"], 0, "{v}");
    assert!(e.task(&tid).await["archived_at"].is_null());

    let (st, v) = e
        .post(
            &format!("/api/tasks/{tid}/archive"),
            json!({"allow_open_follow_ups": true}),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    assert!(v["archived_at"].is_string());
    // Archiving an archived task again needs no answer.
    let (st, v) = e
        .post(&format!("/api/tasks/{tid}/archive"), json!({}))
        .await;
    assert_eq!(st, 200, "{v}");

    // A follow-up shared with a parent that stays is still in sight there: no question. With
    // the parent archived too (`children`), it is asked about once more.
    let top = finished_task(&e, &rid, "top", false, false).await;
    let top = top["id"].as_str().unwrap().to_string();
    let kid = finished_task(&e, &rid, "kid", false, false).await;
    let kid = kid["id"].as_str().unwrap().to_string();
    let (st, v) = e
        .req(
            "PATCH",
            &format!("/api/tasks/{kid}"),
            Some(json!({"parent_id": top})),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    let item = follow_up(&e, &kid, "Drop the old endpoint", ReportStatus::Open, None).await;
    follow_up(
        &e,
        &top,
        "Drop the old endpoint",
        ReportStatus::Open,
        Some((&kid, &item)),
    )
    .await;
    let (st, v) = e
        .post(
            &format!("/api/tasks/{top}/archive"),
            json!({"children": true}),
        )
        .await;
    assert_eq!(v["error"]["code"], "open_follow_ups", "{st} {v}");
    assert!(
        v["error"]["message"].as_str().unwrap().contains("\"kid\""),
        "{v}"
    );
    let (st, v) = e
        .post(&format!("/api/tasks/{kid}/archive"), json!({}))
        .await;
    assert_eq!(st, 200, "{v}");
    // The parent's linked row is the kid's, not its own: archiving the parent asks nothing.
    let (st, v) = e
        .post(&format!("/api/tasks/{top}/archive"), json!({}))
        .await;
    assert_eq!(st, 200, "{v}");
}

#[tokio::test]
async fn archive_refused_while_running_hidden_and_reversible() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let live = e.new_task(&rid, "still going").await;
    let lid = live["id"].as_str().unwrap().to_string();
    e.wait_turns(&lid, 1).await;
    let (st, _) = e.req("DELETE", &format!("/api/tasks/{lid}"), None).await;
    assert_eq!(st, 409, "running tasks cannot be deleted");

    let done = finished_task(&e, &rid, "finished one", false, false).await;
    let did = done["id"].as_str().unwrap().to_string();
    let (st, a) = e
        .post(&format!("/api/tasks/{did}/archive"), json!({}))
        .await;
    assert_eq!(st, 200, "{a}");
    assert!(a["archived_at"].is_string());
    // idempotent
    let (st, _) = e
        .post(&format!("/api/tasks/{did}/archive"), json!({}))
        .await;
    assert_eq!(st, 200);

    let ids = |v: &Value| -> Vec<String> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_str().unwrap().to_string())
            .collect()
    };
    let (_, l) = e.get("/api/tasks").await;
    assert_eq!(ids(&l), std::slice::from_ref(&lid));
    let (_, l) = e.get("/api/tasks?include_done=true").await;
    assert_eq!(
        ids(&l),
        std::slice::from_ref(&lid),
        "archived hidden even with include_done"
    );
    let (_, l) = e.get("/api/tasks?archived=true").await;
    assert_eq!(ids(&l), std::slice::from_ref(&did));
    let (_, l) = e.get("/api/tasks?archived=all").await;
    assert_eq!(ids(&l).len(), 2);
    let (st, _) = e.get("/api/tasks?archived=bogus").await;
    assert_eq!(st, 400);
    // still fetchable by id
    assert!(e.task(&did).await["archived_at"].is_string());

    let (st, u) = e
        .post(&format!("/api/tasks/{did}/unarchive"), json!({}))
        .await;
    assert_eq!(st, 200, "{u}");
    assert!(u["archived_at"].is_null());
    let (_, l) = e.get("/api/tasks?include_done=true").await;
    assert_eq!(ids(&l).len(), 2);
}

#[tokio::test]
async fn unarchived_task_gets_its_branch_back_in_a_slot_and_runs_on_a_message() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let done = finished_task(&e, &rid, "carry on later", true, false).await;
    let id = done["id"].as_str().unwrap().to_string();
    let branch = done["branch"].as_str().unwrap().to_string();
    let (st, a) = e
        .post(
            &format!("/api/tasks/{id}/archive"),
            json!({"branch": "keep"}),
        )
        .await;
    assert_eq!(st, 200, "{a}");
    assert!(a["slot_id"].is_null() && a["done_at"].is_string());
    let bare = PathBuf::from(repo["repo"]["bare_path"].as_str().unwrap());
    let tip = git_out(&bare, &["rev-parse", &format!("refs/heads/{branch}")]);

    let (st, u) = e
        .post(&format!("/api/tasks/{id}/unarchive"), json!({}))
        .await;
    assert_eq!(st, 200, "{u}");
    assert!(u["archived_at"].is_null() && u["done_at"].is_null(), "{u}");
    assert!(u["slot_id"].is_null());
    assert_eq!(u["turn"], "me");

    let starts = e.fake.specs().len();
    let (st, m) = e
        .post(
            &format!("/api/tasks/{id}/messages"),
            json!({"text": "now add the tests"}),
        )
        .await;
    assert_eq!(st, 202, "{m}");
    let v = e.wait_turns(&id, 2).await;
    assert!(v["done_at"].is_null() && v["slot_id"].is_string(), "{v}");
    let slot = e.slot_path(&rid, &v).await;
    assert_eq!(
        git_out(&slot, &["rev-parse", "--abbrev-ref", "HEAD"]),
        branch
    );
    assert_eq!(git_out(&slot, &["rev-parse", "HEAD"]), tip);
    assert!(slot.join(format!("{id}.txt")).exists());
    // A fresh session started in the slot, with a recap of the old conversation.
    let specs = e.fake.specs();
    assert_eq!(specs.len(), starts + 1);
    let last = specs.last().unwrap();
    assert_eq!(last.cwd, slot);
    let prompt = last.append_system_prompt.clone().unwrap();
    assert!(
        prompt.contains("carry on later") && prompt.contains(&branch),
        "{prompt}"
    );
    // Every session is told to keep off its own daemon's API.
    assert!(prompt.contains("Never use that daemon's API"), "{prompt}");
    assert!(e.fake.resumed().is_empty());
}

#[tokio::test]
async fn unarchive_restores_a_missing_branch_from_its_snapshot_or_starts_fresh() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let bare = PathBuf::from(repo["repo"]["bare_path"].as_str().unwrap());
    let done = finished_task(&e, &rid, "branch vanishes", true, false).await;
    let id = done["id"].as_str().unwrap().to_string();
    let branch = done["branch"].as_str().unwrap().to_string();
    let (st, a) = e
        .post(
            &format!("/api/tasks/{id}/archive"),
            json!({"branch": "keep"}),
        )
        .await;
    assert_eq!(st, 200, "{a}");
    let snap_commit = git_out(
        &bare,
        &[
            "for-each-ref",
            "--format=%(objectname)",
            &format!("refs/orochi/{id}/"),
        ],
    );
    assert!(!snap_commit.is_empty(), "snapshot refs are kept after done");
    git(&bare, &["branch", "-D", &branch]);
    e.post(&format!("/api/tasks/{id}/unarchive"), json!({}))
        .await;
    let (st, _) = e
        .post(&format!("/api/tasks/{id}/messages"), json!({"text": "go"}))
        .await;
    assert_eq!(st, 202);
    let v = e.wait_turns(&id, 2).await;
    let slot = e.slot_path(&rid, &v).await;
    assert_eq!(v["branch"], branch.as_str());
    assert_eq!(
        git_out(&slot, &["rev-parse", "--abbrev-ref", "HEAD"]),
        branch
    );
    // (the snapshot predates the test's commit, so the branch is at the snapshot, not the commit)
    assert_eq!(
        git_out(&slot, &["rev-parse", "HEAD"]),
        snap_commit.lines().last().unwrap()
    );

    // No branch and no snapshot: a fresh branch from the default branch, and a note.
    let done = finished_task(&e, &rid, "nothing left", true, false).await;
    let id = done["id"].as_str().unwrap().to_string();
    let branch = done["branch"].as_str().unwrap().to_string();
    let (st, a) = e
        .post(
            &format!("/api/tasks/{id}/archive"),
            json!({"branch": "delete"}),
        )
        .await;
    assert_eq!(st, 200, "{a}");
    assert!(git_out(&bare, &["branch", "--list", &branch]).is_empty());
    let refs = git_out(
        &bare,
        &[
            "for-each-ref",
            "--format=%(refname)",
            &format!("refs/orochi/{id}/"),
        ],
    );
    for r in refs.lines() {
        git(&bare, &["update-ref", "-d", r]);
    }
    e.post(&format!("/api/tasks/{id}/unarchive"), json!({}))
        .await;
    let (st, _) = e
        .post(&format!("/api/tasks/{id}/messages"), json!({"text": "go"}))
        .await;
    assert_eq!(st, 202);
    let v = e.wait_turns(&id, 2).await;
    let slot = e.slot_path(&rid, &v).await;
    assert!(!slot.join(format!("{id}.txt")).exists());
    let (_, tr) = e.get(&format!("/api/tasks/{id}/transcript")).await;
    assert!(tr.to_string().contains("no snapshot was left"), "{tr}");
}

#[tokio::test]
async fn unarchiving_a_task_that_was_never_done_is_harmless() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let t = e.new_task(&rid, "still running").await;
    let id = t["id"].as_str().unwrap().to_string();
    let before = e.wait_turns(&id, 1).await;
    let (st, u) = e
        .post(&format!("/api/tasks/{id}/unarchive"), json!({}))
        .await;
    assert_eq!(st, 200, "{u}");
    assert_eq!(u["slot_id"], before["slot_id"]);
    assert!(u["done_at"].is_null() && u["archived_at"].is_null());
    let (st, _) = e
        .post(
            &format!("/api/tasks/{id}/messages"),
            json!({"text": "more"}),
        )
        .await;
    assert_eq!(st, 202);
    e.wait_turns(&id, 2).await;
    assert!(e.fake.resumed().is_empty());
}

#[tokio::test]
async fn archive_finishes_a_running_task_with_a_dirty_worktree_only_when_forced() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let t = e.new_task(&rid, "archive me").await;
    let id = t["id"].as_str().unwrap().to_string();
    let v = e.wait_turns(&id, 1).await;
    let slot = e.slot_path(&rid, &v).await;
    std::fs::write(slot.join("scratch.txt"), "unsaved").unwrap();
    let (st, err) = e.post(&format!("/api/tasks/{id}/archive"), json!({})).await;
    assert_eq!(st, 409, "{err}");
    let cur = e.task(&id).await;
    assert!(cur["done_at"].is_null() && cur["archived_at"].is_null());
    assert!(cur["slot_id"].is_string());
    let (st, a) = e
        .post(&format!("/api/tasks/{id}/archive?force=true"), Value::Null)
        .await;
    assert_eq!(st, 200, "{a}");
    assert!(a["done_at"].is_string() && a["archived_at"].is_string());
    assert!(a["slot_id"].is_null());
    let slots = e.get(&format!("/api/repos/{rid}/slots")).await.1;
    assert_eq!(slots[0]["state"], "free");
    // the old `done` route is an alias and stays idempotent
    let (st, _) = e.post(&format!("/api/tasks/{id}/done"), json!({})).await;
    assert_eq!(st, 200);
}

#[tokio::test]
async fn archive_done_bulk_scoped_to_repo_and_retention() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let a = finished_task(&e, &rid, "bulk a", false, false).await;
    let b = finished_task(&e, &rid, "bulk b", false, false).await;
    let live = e.new_task(&rid, "bulk live").await;
    let lid = live["id"].as_str().unwrap().to_string();
    e.wait_turns(&lid, 1).await;
    // an unknown repo is a 404
    let (st, _) = e
        .post("/api/tasks/archive_done", json!({"repo_id": "nope"}))
        .await;
    assert_eq!(st, 404);

    // retention: only the task done long ago is archived, and only when configured
    assert_eq!(e.state.auto_archive_done().await, 0, "off by default");
    let mut cfg = e.config.clone();
    cfg.archive_done_after_days = 3;
    let st2 = start_state(&cfg, &e.store, &e.fake, e._tmp.path(), &e.base).await;
    e.store
        .update_task(
            &orochi_core::TaskId(a["id"].as_str().unwrap().into()),
            &orochi_store::TaskPatch {
                done_at: Some(Some(orochi_core::now() - chrono::Duration::days(4))),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(st2.auto_archive_done().await, 1);
    assert!(e.task(a["id"].as_str().unwrap()).await["archived_at"].is_string());
    assert!(e.task(b["id"].as_str().unwrap()).await["archived_at"].is_null());

    let (st, r) = e
        .post("/api/tasks/archive_done", json!({"repo_id": rid}))
        .await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(r["archived"], 1);
    assert_eq!(r["task_ids"][0], b["id"]);
    assert!(
        e.task(&lid).await["archived_at"].is_null(),
        "running task untouched"
    );
    let (_, r) = e.post("/api/tasks/archive_done", Value::Null).await;
    assert_eq!(r["archived"], 0);
}

#[tokio::test]
async fn delete_task_dry_run_removes_rows_refs_and_merged_branch() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let bare = PathBuf::from(repo["repo"]["bare_path"].as_str().unwrap());
    let done = finished_task(&e, &rid, "doomed task", false, false).await;
    let id = done["id"].as_str().unwrap().to_string();
    let tid = TaskId(id.clone());
    let branch = done["branch"].as_str().unwrap().to_string();
    assert!(!git_out(&bare, &["branch", "--list", &branch]).is_empty());
    let (st, _) = e
        .upload(&id, "image/png", vec![0x89, b'P', b'N', b'G'])
        .await;
    assert_eq!(st, 200);
    let att_dir = e.state.info.data_dir.join("attachments").join(&id);
    assert!(att_dir.is_dir());
    let (st, dry) = e
        .req("DELETE", &format!("/api/tasks/{id}?dry_run=true"), None)
        .await;
    assert_eq!(st, 200, "{dry}");
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["sessions"], 1);
    assert_eq!(dry["turns"], 1);
    assert_eq!(dry["snapshot_refs"], 1);
    assert_eq!(dry["audit_kept"], true);
    assert!(att_dir.is_dir(), "dry run keeps attachments");
    assert!(dry["transcript_entries"].as_u64().unwrap() >= 1);
    assert_eq!(dry["branch"]["action"], "deleted");
    assert!(dry["branch"]["reason"].as_str().unwrap().contains("merged"));
    // nothing changed
    assert_eq!(e.task(&id).await["id"], id);
    assert!(!git_out(&bare, &["branch", "--list", &branch]).is_empty());
    assert_eq!(
        orochi_git::list_snapshots(&bare, &id).await.unwrap().len(),
        1
    );

    let (st, sum) = e.req("DELETE", &format!("/api/tasks/{id}"), None).await;
    assert_eq!(st, 200, "{sum}");
    assert_eq!(sum["dry_run"], false);
    assert_eq!(sum["snapshot_refs"], 1);
    assert_eq!(sum["branch"]["action"], "deleted");
    let (st, _) = e.get(&format!("/api/tasks/{id}")).await;
    assert_eq!(st, 404);
    assert!(!att_dir.exists(), "attachments removed with the task");
    assert!(orochi_git::list_snapshots(&bare, &id)
        .await
        .unwrap()
        .is_empty());
    assert!(git_out(&bare, &["branch", "--list", &branch]).is_empty());
    assert!(e
        .store
        .list_transcript(&tid, 0, None)
        .await
        .unwrap()
        .is_empty());
    assert!(e.store.list_turns(&tid).await.unwrap().is_empty());
    let audit = e.store.list_audit(None, 1000).await.unwrap();
    assert!(
        audit.iter().any(|a| a.kind == "task_created"),
        "history kept"
    );
    assert!(audit.iter().any(|a| a.kind == "task_deleted"));
    let (st, _) = e.req("DELETE", &format!("/api/tasks/{id}"), None).await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn delete_keeps_branch_with_unpushed_commits_but_deletes_pushed_one() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let bare = PathBuf::from(repo["repo"]["bare_path"].as_str().unwrap());

    let local = finished_task(&e, &rid, "local only work", true, false).await;
    let lb = local["branch"].as_str().unwrap().to_string();
    let lid = local["id"].as_str().unwrap().to_string();
    let (st, sum) = e.req("DELETE", &format!("/api/tasks/{lid}"), None).await;
    assert_eq!(st, 200, "{sum}");
    assert_eq!(sum["branch"]["action"], "kept");
    assert_eq!(sum["branch"]["name"], lb);
    assert!(sum["branch"]["reason"]
        .as_str()
        .unwrap()
        .contains("unpushed"));
    assert!(
        !git_out(&bare, &["branch", "--list", &lb]).is_empty(),
        "branch kept"
    );
    assert!(orochi_git::list_snapshots(&bare, &lid)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(e.get(&format!("/api/tasks/{lid}")).await.0, 404);

    let pushed = finished_task(&e, &rid, "pushed work", true, true).await;
    let pb = pushed["branch"].as_str().unwrap().to_string();
    let pid = pushed["id"].as_str().unwrap().to_string();
    // archived tasks can be deleted too
    let (st, _) = e
        .post(
            &format!("/api/tasks/{pid}/archive?branch=keep"),
            Value::Null,
        )
        .await;
    assert_eq!(st, 200);
    let (st, sum) = e.req("DELETE", &format!("/api/tasks/{pid}"), None).await;
    assert_eq!(st, 200, "{sum}");
    assert_eq!(sum["branch"]["action"], "deleted", "{sum}");
    assert!(sum["branch"]["reason"].as_str().unwrap().contains("pushed"));
    assert!(git_out(&bare, &["branch", "--list", &pb]).is_empty());
    // the remote itself is untouched
    assert!(!git_out(&e.remote, &["branch", "--list", &pb]).is_empty());
}

#[tokio::test]
async fn archive_deletes_a_merged_branch_and_asks_about_an_unmerged_one() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let bare = PathBuf::from(repo["repo"]["bare_path"].as_str().unwrap());
    let has = |b: &str| !git_out(&bare, &["branch", "--list", b]).is_empty();

    // Nothing committed: the branch sits on origin/main, so it is merged and goes.
    let empty = finished_task(&e, &rid, "nothing to keep", false, false).await;
    let (eid, eb) = (
        empty["id"].as_str().unwrap(),
        empty["branch"].as_str().unwrap(),
    );
    assert!(has(eb));
    let (st, a) = e
        .post(&format!("/api/tasks/{eid}/archive"), json!({}))
        .await;
    assert_eq!(st, 200, "{a}");
    assert!(!has(eb), "merged branch deleted on archive");

    // Local commits: 409 branch_unmerged and nothing changes until the user decides.
    let local = finished_task(&e, &rid, "local work", true, false).await;
    let (lid, lb) = (
        local["id"].as_str().unwrap(),
        local["branch"].as_str().unwrap(),
    );
    let url = format!("/api/tasks/{lid}/archive");
    let (st, err) = e.post(&url, json!({})).await;
    assert_eq!(st, 409, "{err}");
    assert_eq!(err["error"]["code"], "branch_unmerged", "{err}");
    let msg = err["error"]["message"].as_str().unwrap();
    assert!(msg.contains(lb) && msg.contains("unpushed"), "{msg}");
    assert!(e.task(lid).await["archived_at"].is_null());
    let (st, _) = e.post(&url, json!({"branch": "bogus"})).await;
    assert_eq!(st, 400);
    let (st, a) = e.post(&url, json!({"branch": "delete"})).await;
    assert_eq!(st, 200, "{a}");
    assert!(a["archived_at"].is_string());
    assert!(!has(lb), "deleted as asked");
    assert!(
        !orochi_git::list_snapshots(&bare, lid)
            .await
            .unwrap()
            .is_empty(),
        "snapshots stay, so unarchive can restore the branch"
    );

    // Pushed, then merged on origin (a fast-forward of main, seen by the last fetch): no prompt.
    let merged = finished_task(&e, &rid, "merged work", true, true).await;
    let (mid, mb) = (
        merged["id"].as_str().unwrap(),
        merged["branch"].as_str().unwrap(),
    );
    let (st, err) = e
        .post(&format!("/api/tasks/{mid}/archive"), json!({}))
        .await;
    assert_eq!(st, 409, "pushed but not merged yet: {err}");
    assert!(err["error"]["message"]
        .as_str()
        .unwrap()
        .contains("pushed to origin/"));
    git(&e.remote, &["merge", "-q", "--ff-only", mb]);
    git(&bare, &["fetch", "-q", "origin"]);
    let (st, a) = e
        .post(&format!("/api/tasks/{mid}/archive"), json!({}))
        .await;
    assert_eq!(st, 200, "{a}");
    assert!(!has(mb));

    // `keep` keeps an unmerged branch.
    let kept = finished_task(&e, &rid, "keep this", true, false).await;
    let (kid, kb) = (
        kept["id"].as_str().unwrap(),
        kept["branch"].as_str().unwrap(),
    );
    let (st, _) = e
        .post(
            &format!("/api/tasks/{kid}/archive?branch=keep"),
            Value::Null,
        )
        .await;
    assert_eq!(st, 200);
    assert!(has(kb));
}

#[tokio::test]
async fn prune_branches_drops_merged_and_pushed_copies_only() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let bare = PathBuf::from(repo["repo"]["bare_path"].as_str().unwrap());
    let has = |b: &str| !git_out(&bare, &["branch", "--list", b]).is_empty();
    let main = git_out(&bare, &["rev-parse", "refs/remotes/origin/main"]);
    let tree = git_out(&bare, &["rev-parse", "refs/remotes/origin/main^{tree}"]);
    // `old-copy`: where origin/main is (merged). `their-pr`: a copy of an unmerged remote branch.
    // `mine`: a commit no remote has.
    git(&bare, &["branch", "old-copy", &main]);
    let theirs = git_out(
        &e.remote,
        &["commit-tree", &tree, "-p", &main, "-m", "theirs"],
    );
    git(&e.remote, &["branch", "their-pr", &theirs]);
    git(&bare, &["fetch", "-q", "origin"]);
    git(&bare, &["branch", "their-pr", &theirs]);
    let mine = git_out(&bare, &["commit-tree", &tree, "-p", &main, "-m", "mine"]);
    git(&bare, &["branch", "mine", &mine]);
    // An archived task whose pushed, unmerged branch was kept on purpose.
    let kept = finished_task(&e, &rid, "kept pushed", true, true).await;
    let (kid, kb) = (
        kept["id"].as_str().unwrap(),
        kept["branch"].as_str().unwrap(),
    );
    let (st, _) = e
        .post(
            &format!("/api/tasks/{kid}/archive?branch=keep"),
            Value::Null,
        )
        .await;
    assert_eq!(st, 200);
    // A live task: its branch is checked out in its slot.
    let live = e.new_task(&rid, "still going").await;
    let v = e.wait_turns(live["id"].as_str().unwrap(), 1).await;
    let lb = v["branch"].as_str().unwrap().to_string();

    let url = format!("/api/repos/{rid}/prune-branches");
    let (st, dry) = e.post(&format!("{url}?dry_run=true"), Value::Null).await;
    assert_eq!(st, 200, "{dry}");
    let mut names: Vec<&str> = dry["branches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, vec!["old-copy", "their-pr"], "{dry}");
    assert!(has("old-copy"), "dry run deletes nothing");
    let (st, done) = e.post(&url, Value::Null).await;
    assert_eq!(st, 200, "{done}");
    assert!(!has("old-copy") && !has("their-pr"));
    assert!(has("mine") && has(kb) && has(&lb) && has("main"));
}

// ---- per-task permission mode / model / effort ----

#[tokio::test]
async fn repo_agent_rules_reach_new_sessions() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let url = format!("/api/repos/{rid}/agent-rules");
    let (st, v) = e.get(&url).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["text"], "");
    let (st, v) = e
        .req(
            "PUT",
            &url,
            Some(json!({"text": "Run `make lint` before pushing.\n\n"})),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["text"], "Run `make lint` before pushing.\n");
    let path = std::path::PathBuf::from(v["path"].as_str().unwrap());
    assert!(path.ends_with(".orochi/AGENTS.md"), "{path:?}");
    // Too big is refused and leaves them.
    let (st, _) = e
        .req("PUT", &url, Some(json!({"text": "x".repeat(70 * 1024)})))
        .await;
    assert_eq!(st, 400);

    let t = e.new_task(&rid, "x").await;
    e.wait_turns(t["id"].as_str().unwrap(), 1).await;
    let prompt = e
        .fake
        .specs()
        .last()
        .unwrap()
        .append_system_prompt
        .clone()
        .unwrap();
    assert!(
        prompt.contains("Repository rules from the user")
            && prompt.contains("Run `make lint` before pushing."),
        "{prompt}"
    );

    // The agent reads them and writes back with the revision it read.
    let session = e
        .store
        .latest_session_for_task(&TaskId(t["id"].as_str().unwrap().to_string()))
        .await
        .unwrap()
        .unwrap();
    let agent = |body: Value| {
        let (http, base, tok) = (
            e.http.clone(),
            e.base.clone(),
            e.state.session_token_for_test(&session.id),
        );
        async move {
            let r = http
                .post(format!("{base}/internal/repo-rules"))
                .bearer_auth(tok)
                .json(&body)
                .send()
                .await
                .unwrap();
            (r.status().as_u16(), r.json::<Value>().await.unwrap())
        }
    };
    let (st, read) = agent(json!({"session_id": session.id})).await;
    assert_eq!(st, 200, "{read}");
    assert_eq!(read["text"], "Run `make lint` before pushing.\n");
    let rev = read["revision"].as_str().unwrap().to_string();
    // No revision: refused (it has to read first).
    let (st, v) = agent(json!({"session_id": session.id, "text": "nope"})).await;
    assert_eq!(st, 400, "{v}");
    // I edit them meanwhile (my edit names the revision I loaded).
    let (st, mine) = e
        .req(
            "PUT",
            &url,
            Some(json!({"text": "Run `make lint`.\nNo force pushes.", "revision": rev})),
        )
        .await;
    assert_eq!(st, 200, "{mine}");
    // The agent's write against the old revision is refused and changes nothing.
    let (st, v) =
        agent(json!({"session_id": session.id, "text": "agent's", "revision": rev})).await;
    assert_eq!(st, 409, "{v}");
    assert_eq!(
        e.get(&url).await.1["text"],
        "Run `make lint`.\nNo force pushes.\n"
    );
    // Re-read, then the write goes through.
    let (_, read) = agent(json!({"session_id": session.id})).await;
    assert_eq!(read["revision"], mine["revision"]);
    let (st, v) = agent(json!({"session_id": session.id,
        "text": "Run `make lint`.\nNo force pushes.\nSign commits.",
        "revision": read["revision"]}))
    .await;
    assert_eq!(st, 200, "{v}");
    assert_ne!(v["revision"], read["revision"]);
    assert!(v["message"].as_str().unwrap().contains("from now on"));
    // My stale editor is refused too.
    let (st, _) = e
        .req("PUT", &url, Some(json!({"text": "x", "revision": rev})))
        .await;
    assert_eq!(st, 409);

    // Blank removes them.
    let (st, v) = e.req("PUT", &url, Some(json!({"text": "  "}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["text"], "");
    assert!(!path.exists());
}

/// A parent's agent hears when a task grouped under it stops: a parent waiting (on its
/// subtasks) gets a turn; an idle one gets the hint in front of its next message.
#[tokio::test]
async fn a_parent_task_gets_a_hint_when_a_subtask_stops() {
    let waiting = vec![
        HarnessEvent::AssistantText {
            delta: "Spawned it.\norochi-status: waiting \u{2014} on the subtask\n".into(),
        },
        HarnessEvent::TurnEnd {
            stop_reason: "end_turn".into(),
            usage: Default::default(),
        },
    ];
    let e = setup_with(FakeHarness::scripted(vec![waiting]), 2).await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let parent = e.new_task(&rid, "parent").await;
    let parent = parent["id"].as_str().unwrap().to_string();
    e.wait_turns(&parent, 1).await;
    assert_eq!(e.task(&parent).await["agent_status"], "waiting");
    let child = e.new_task(&rid, "child").await;
    let child = child["id"].as_str().unwrap().to_string();
    e.wait_turns(&child, 1).await;
    patch_task(&e, &child, json!({"parent_id": parent})).await;
    let say = |tid: String, text: &'static str| {
        let e = &e;
        async move {
            let (st, v) = e
                .post(&format!("/api/tasks/{tid}/messages"), json!({"text": text}))
                .await;
            assert_eq!(st, 202, "{v}");
        }
    };

    // The parent waits: the child's stop starts a parent turn with the hint.
    say(child.clone(), "go on").await;
    e.wait_turns(&child, 2).await;
    e.wait_turns(&parent, 2).await;
    let users = transcript_users(&e, &parent).await;
    let hint = users.last().unwrap();
    assert_eq!(hint["notice"], "subtask_stopped", "{hint}");
    let text = hint["text"].as_str().unwrap();
    assert!(
        text.contains("subtask \"child\"") && text.contains(&child),
        "{text}"
    );

    // Now the parent is idle (not waiting): the next hint is kept for its next message.
    say(child.clone(), "once more").await;
    e.wait_turns(&child, 3).await;
    wait_for("hint kept", || async {
        e.state.parent_hints_for_test(&TaskId(parent.clone())).await == 1
    })
    .await;
    assert_eq!(e.task(&parent).await["turn_count"], 2);
    say(parent.clone(), "report").await;
    e.wait_turns(&parent, 3).await;
    let sent = e.fake.sent();
    let last = sent.last().unwrap();
    assert!(
        last.starts_with("[orochi: subtask") && last.ends_with("\n\nreport"),
        "{last}"
    );
    let users = transcript_users(&e, &parent).await;
    let n = users.len();
    assert_eq!(users[n - 2]["notice"], "subtask_stopped", "{users:?}");
    assert_eq!(users[n - 1]["text"], "report");
    assert_eq!(
        e.state.parent_hints_for_test(&TaskId(parent.clone())).await,
        0
    );
}

/// A subtask whose agent dies in a turn never ends that turn: its waiting parent hears of it all
/// the same, once.
#[tokio::test]
async fn a_waiting_parent_hears_when_a_subtasks_agent_dies() {
    let waiting = vec![
        HarnessEvent::AssistantText {
            delta: "Spawned it.\norochi-status: waiting \u{2014} on the subtask\n".into(),
        },
        HarnessEvent::TurnEnd {
            stop_reason: "end_turn".into(),
            usage: Default::default(),
        },
    ];
    let e = setup_with(FakeHarness::scripted(vec![waiting]), 2).await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let parent = e.new_task(&rid, "parent").await;
    let parent = parent["id"].as_str().unwrap().to_string();
    e.wait_turns(&parent, 1).await;
    // Held open; the parent's own turn (on the hint) then ends by itself.
    e.fake.script(vec![vec![]]);
    let child = e.new_task(&rid, "child").await;
    let child = child["id"].as_str().unwrap().to_string();
    wait_for("the child to run", || async {
        e.fake.sent().iter().any(|s| s == "child")
    })
    .await;
    patch_task(&e, &child, json!({"parent_id": parent})).await;
    e.fake.emit(HarnessEvent::Exited { code: Some(1) });
    e.wait_turns(&parent, 2).await;
    let users = transcript_users(&e, &parent).await;
    let hints: Vec<_> = users
        .iter()
        .filter(|u| u["notice"] == "subtask_stopped")
        .collect();
    assert_eq!(hints.len(), 1, "{users:?}");
    assert!(hints[0]["text"].as_str().unwrap().contains(&child));
}

/// A subtask whose turn ends with a background job still running has not stopped: the job wakes
/// it again, and only the end of that later turn hints the parent.
#[tokio::test]
async fn no_subtask_hint_while_its_background_job_runs() {
    use orochi_core::{SubWorkEvent as W, SubWorkKind, SubWorkStatus, Usage};
    let end = || HarnessEvent::TurnEnd {
        stop_reason: "end_turn".into(),
        usage: Usage::default(),
    };
    let plain = || vec![HarnessEvent::AssistantText { delta: "ok".into() }, end()];
    let bg = vec![
        HarnessEvent::ToolUse {
            id: "toolu_bg".into(),
            name: "Bash".into(),
            input: json!({"command": "make", "run_in_background": true}),
            parent: None,
        },
        HarnessEvent::SubWork(W::Started {
            id: "toolu_bg".into(),
            kind: SubWorkKind::Background,
            label: "make".into(),
            detail: Some("make".into()),
            backgrounded: true,
        }),
        HarnessEvent::ToolResult {
            id: "toolu_bg".into(),
            ok: true,
            summary: "Command running in background".into(),
            parent: None,
        },
        end(),
    ];
    // Parent's first turn, child's first turn, then the child's turn that leaves a job running.
    let e = setup_with(FakeHarness::scripted(vec![plain(), plain(), bg]), 2).await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let parent = e.new_task(&rid, "parent").await;
    let parent = parent["id"].as_str().unwrap().to_string();
    e.wait_turns(&parent, 1).await;
    let child = e.new_task(&rid, "child").await;
    let child = child["id"].as_str().unwrap().to_string();
    e.wait_turns(&child, 1).await;
    patch_task(&e, &child, json!({"parent_id": parent})).await;
    let say = |text: &'static str| {
        let (e, child) = (&e, child.clone());
        async move {
            let (st, v) = e
                .post(
                    &format!("/api/tasks/{child}/messages"),
                    json!({"text": text}),
                )
                .await;
            assert_eq!(st, 202, "{v}");
        }
    };

    say("start the build").await;
    e.wait_turns(&child, 2).await;
    // The job ends and wakes the child: that turn's end is the one the parent hears about.
    e.fake.emit(HarnessEvent::SubWork(W::Ended {
        id: "toolu_bg".into(),
        status: SubWorkStatus::Done,
    }));
    wait_for("the job to end", || async {
        e.task(&child).await["activity"]["background"][0]["status"] == "done"
    })
    .await;
    say("the build finished").await;
    e.wait_turns(&child, 3).await;
    wait_for("hint kept", || async {
        e.state.parent_hints_for_test(&TaskId(parent.clone())).await >= 1
    })
    .await;
    assert_eq!(
        e.state.parent_hints_for_test(&TaskId(parent.clone())).await,
        1
    );
}

async fn patch_task(e: &Env, id: &str, body: Value) -> (u16, Value) {
    e.req("PATCH", &format!("/api/tasks/{id}"), Some(body))
        .await
}

#[tokio::test]
async fn rename_task_validates_and_works_on_done_tasks() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let t = e.new_task(&rid, "old name").await;
    let id = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&id, 1).await;
    let t = e.task(&id).await;
    let branch = t["branch"].clone();
    let slot = t["slot_id"].clone();

    let (st, v) = patch_task(&e, &id, json!({"title": "  New name  "})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["title"], "New name");
    assert_eq!(v["branch"], branch);
    assert_eq!(v["slot_id"], slot);
    assert_eq!(e.task(&id).await["title"], "New name");
    let audit = e.store.list_audit(Some("task_renamed"), 10).await.unwrap();
    assert_eq!(audit.len(), 1, "{audit:?}");

    let too_long = "x".repeat(201);
    for bad in [
        json!(""),
        json!("   "),
        json!("a\nb"),
        json!(too_long),
        json!(5),
    ] {
        let (st, v) = patch_task(&e, &id, json!({ "title": bad })).await;
        assert_eq!(st, 400, "{v}");
    }
    assert_eq!(e.task(&id).await["title"], "New name");
    let (st, _) = patch_task(&e, "nope", json!({"title": "x"})).await;
    assert_eq!(st, 404);

    // Done: renaming still works, a mode change does not.
    let (st, done) = e
        .post(&format!("/api/tasks/{id}/done?force=true"), Value::Null)
        .await;
    assert_eq!(st, 200, "{done}");
    let (st, v) = patch_task(&e, &id, json!({"title": "Renamed after done"})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["title"], "Renamed after done");
    assert!(v["done_at"].is_string());
    let (st, v) = patch_task(&e, &id, json!({"permission_mode": "plan"})).await;
    assert_eq!(st, 409, "{v}");
    let (st, v) = patch_task(&e, &id, json!({"title": "Both", "model": "haiku"})).await;
    assert_eq!(st, 409, "{v}");
    assert_eq!(e.task(&id).await["title"], "Renamed after done");
}

#[tokio::test]
async fn task_settings_create_validate_and_effective() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();

    // Nothing set: global/default sources, claude picks model and effort. The session holds
    // its init (which names the model) so the response cannot race it.
    e.fake.hold_init(true);
    let t = e.new_task(&rid, "plain").await;
    assert_eq!(t["effective"]["permission_mode"]["value"], "auto");
    assert_eq!(t["effective"]["permission_mode"]["source"], "global");
    assert_eq!(t["effective"]["model"]["source"], "default");
    assert!(t["effective"]["model"]["value"].is_null());
    assert!(t.get("permission_mode").is_none());
    let plain = t["id"].as_str().unwrap().to_string();
    e.fake.hold_init(false);
    e.fake.release_init();
    e.wait_turns(&plain, 1).await;
    // ...then pinned to the model the session reported, so it is named and stays put.
    wait_for("model pinned", || async {
        e.task(&plain).await["model"] == "fake"
    })
    .await;
    assert_eq!(e.task(&plain).await["effective"]["model"]["source"], "task");

    // Explicit values are stored (trimmed) and reach the harness.
    let (st, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "x", "permission_mode": "auto",
                   "model": " haiku ", "effort": "low"}),
        )
        .await;
    assert_eq!(st, 201, "{t}");
    assert_eq!(t["permission_mode"], "auto");
    assert_eq!(t["model"], "haiku");
    assert_eq!(t["effective"]["permission_mode"]["source"], "task");
    assert_eq!(t["effort"], "low");
    e.wait_turns(t["id"].as_str().unwrap(), 1).await;
    let spec = e.fake.specs().pop().unwrap();
    assert_eq!(spec.permission_mode, "auto");
    assert_eq!(spec.model.as_deref(), Some("haiku"));
    assert_eq!(spec.effort.as_deref(), Some("low"));
    let (_, got) = e
        .get(&format!("/api/tasks/{}", t["id"].as_str().unwrap()))
        .await;
    assert_eq!(got["effective"]["effort"]["value"], "low");

    // Validation.
    for (body, needle) in [
        (
            json!({"permission_mode": "yolo"}),
            "unknown permission mode",
        ),
        (json!({"effort": "turbo"}), "unknown effort"),
        (json!({"model": "   "}), "invalid model"),
        (
            json!({"permission_mode": "bypassPermissions"}),
            "allow_bypass_permissions",
        ),
    ] {
        let mut b = json!({"repo_id": rid, "prompt": "x"});
        b.as_object_mut()
            .unwrap()
            .extend(body.as_object().unwrap().clone());
        let (st, v) = e.post("/api/tasks", b).await;
        assert_eq!(st, 400, "{v}");
        assert!(
            v["error"]["message"].as_str().unwrap().contains(needle),
            "{v}"
        );
    }
}

#[tokio::test]
async fn default_effort_is_pinned_from_the_reported_level() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();

    // Default effort: pinned to what the harness reports, once.
    let t = e.new_task(&rid, "plain").await;
    assert_eq!(t["effective"]["effort"]["source"], "default");
    let id = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&id, 1).await;
    e.fake.emit(HarnessEvent::Effort {
        level: "high".into(),
    });
    wait_for("effort pinned", || async {
        e.task(&id).await["effort"] == "high"
    })
    .await;
    let got = e.task(&id).await;
    assert_eq!(got["effective"]["effort"]["source"], "task");
    assert_eq!(got["effective"]["effort"]["value"], "high");

    // A second report does not overwrite the pin.
    e.fake.emit(HarnessEvent::Effort {
        level: "low".into(),
    });
    // An unknown level is ignored, not stored.
    e.fake.emit(HarnessEvent::Effort {
        level: "turbo".into(),
    });
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(e.task(&id).await["effort"], "high");

    // Clearing it re-pins at the next report.
    let (st, v) = patch_task(&e, &id, json!({"effort": null})).await;
    assert_eq!(st, 200, "{v}");
    assert!(e.task(&id).await.get("effort").is_none());
    let (st, _) = e
        .post(
            &format!("/api/tasks/{id}/messages"),
            json!({"text": "again"}),
        )
        .await;
    assert_eq!(st, 202);
    e.wait_turns(&id, 2).await;
    e.fake.emit(HarnessEvent::Effort {
        level: "max".into(),
    });
    wait_for("effort re-pinned", || async {
        e.task(&id).await["effort"] == "max"
    })
    .await;

    // An effort set on the task is never overwritten.
    let (st, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "x", "effort": "low"}),
        )
        .await;
    assert_eq!(st, 201, "{t}");
    let id2 = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&id2, 1).await;
    e.fake.emit(HarnessEvent::Effort {
        level: "high".into(),
    });
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(e.task(&id2).await["effort"], "low");
}

#[tokio::test]
async fn bypass_permissions_needs_config_opt_in() {
    let e = setup().await;
    let (_, opts) = e.get("/api/options").await;
    let modes = opts["permission_modes"].as_array().unwrap();
    let find = |id: &str| modes.iter().find(|m| m["id"] == id).unwrap();
    assert_eq!(find("bypassPermissions")["enabled"], false);
    assert_eq!(find("bypassPermissions")["risk"], "dangerous");
    assert_eq!(find("auto")["risk"], "auto");
    assert!(opts["efforts"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x == "xhigh"));
    assert!(opts["suggested_models"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x == "haiku"));
    assert_eq!(
        opts["defaults"]["review"]["permission_mode"]["value"],
        "auto"
    );
    assert_eq!(
        opts["defaults"]["review"]["permission_mode"]["source"],
        "global"
    );

    // With the opt-in the mode is accepted and passed through.
    let allowed = state_with(&e, |c| c.allow_bypass_permissions = true);
    assert_eq!(allowed.options_json()["allow_bypass_permissions"], true);
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let view = allowed
        .create_task(orochi_daemon::CreateTask {
            repo_id: orochi_core::RepoId(rid),
            title: None,
            prompt: "x".into(),
            attachments: Vec::new(),
            kind: None,
            pr_number: None,
            harness: None,
            worktree: false,
            settings: orochi_daemon::TaskSettingsInput {
                permission_mode: Some("bypassPermissions".into()),
                ..Default::default()
            },
        })
        .await
        .unwrap();
    assert_eq!(
        view.task.permission_mode.as_deref(),
        Some("bypassPermissions")
    );
}

#[tokio::test]
async fn patch_task_settings_restarts_idle_session_with_new_args() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let t = e.new_task(&rid, "first").await;
    let id = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&id, 1).await;
    assert_eq!(e.fake.started(), 1);
    assert!(e.fake.resumed().is_empty());

    let (st, v) = patch_task(
        &e,
        &id,
        json!({"model": "sonnet", "effort": "high", "permission_mode": "acceptEdits"}),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["model"], "sonnet");
    assert_eq!(v["effective"]["model"]["source"], "task");
    assert_eq!(v["effective"]["permission_mode"]["value"], "acceptEdits");
    // The idle process was recycled; nothing new spawns until the next message.
    wait_for("session process gone", || async {
        e.state.session_handle(&TaskId(id.clone())).is_none()
    })
    .await;
    assert_eq!(e.fake.specs().len(), 1);

    let (st, _) = e
        .post(
            &format!("/api/tasks/{id}/messages"),
            json!({"text": "again"}),
        )
        .await;
    assert_eq!(st, 202);
    e.wait_turns(&id, 2).await;
    let specs = e.fake.specs();
    assert_eq!(specs.len(), 2, "resumed once");
    assert_eq!(e.fake.resumed().len(), 1);
    let last = specs.last().unwrap();
    assert_eq!(last.model.as_deref(), Some("sonnet"));
    assert_eq!(last.effort.as_deref(), Some("high"));
    assert_eq!(last.permission_mode, "acceptEdits");

    // A no-op patch and null (clear) both work; bad values are 400; bypass is refused.
    let (st, v) = patch_task(&e, &id, json!({})).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = patch_task(&e, &id, json!({"model": null})).await;
    assert_eq!(st, 200, "{v}");
    assert!(v.get("model").is_none());
    assert_eq!(v["effective"]["model"]["source"], "default");
    let (st, _) = patch_task(&e, &id, json!({"effort": "ultra"})).await;
    assert_eq!(st, 400);
    let (st, _) = patch_task(&e, &id, json!({"permission_mode": "bypassPermissions"})).await;
    assert_eq!(st, 400);
    let (st, _) = patch_task(&e, "nope", json!({"model": "x"})).await;
    assert_eq!(st, 404);
}

/// A background job's output file (named in its launch ack) is followed while the job runs:
/// new output arrives as `background_output` events, and the endpoint gives the tail.
#[tokio::test]
async fn background_job_output_is_followed() {
    use orochi_core::{SubWorkEvent as W, SubWorkKind, SubWorkStatus, Usage};
    let out_dir = tempfile::tempdir().unwrap();
    let out = out_dir.path().join("bq1.output");
    std::fs::write(&out, "first\n").unwrap();
    let fake = FakeHarness::scripted(vec![vec![
        HarnessEvent::ToolUse {
            id: "toolu_bg".into(),
            name: "Bash".into(),
            input: json!({"command": "make", "run_in_background": true}),
            parent: None,
        },
        HarnessEvent::SubWork(W::Started {
            id: "toolu_bg".into(),
            kind: SubWorkKind::Background,
            label: "make".into(),
            detail: Some("make".into()),
            backgrounded: true,
        }),
        HarnessEvent::ToolResult {
            id: "toolu_bg".into(),
            ok: true,
            summary: "Command running in background".into(),
            parent: None,
        },
        HarnessEvent::SubWork(W::OutputFile {
            id: "toolu_bg".into(),
            path: out.clone(),
        }),
        HarnessEvent::TurnEnd {
            stop_reason: "end_turn".into(),
            usage: Usage::default(),
        },
    ]]);
    let e = setup_with(fake, 1).await;
    let mut events = e.state.bus.subscribe();
    let repo = e.add_repo().await;
    let t = e.new_task(repo["repo"]["id"].as_str().unwrap(), "go").await;
    let tid = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&tid, 1).await;
    let url = format!("/api/tasks/{tid}/activity/toolu_bg/output");
    let (st, v) = e.get(&url).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["data"], "first\n");
    assert_eq!(v["offset"], 0);
    assert_eq!(v["output_bytes"], 6);
    assert_eq!(v["running"], true);

    // More output while it runs, then the rest just before it ends: all of it streams.
    let append = |s: &str| {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(&out).unwrap();
        f.write_all(s.as_bytes()).unwrap();
    };
    append("second\n");
    let mut got = String::new();
    let mut at = 0u64;
    let mut ended = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while got != "first\nsecond\nthird\n" {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let ev = tokio::time::timeout(left, events.recv())
            .await
            .unwrap_or_else(|_| panic!("timed out; got {got:?}"))
            .unwrap();
        if let orochi_core::Event::BackgroundOutput {
            task_id,
            id,
            offset,
            data,
            output_bytes,
        } = ev
        {
            assert_eq!((task_id.as_str(), id.as_str()), (tid.as_str(), "toolu_bg"));
            assert_eq!(offset, at);
            at = output_bytes;
            got.push_str(&data);
            if got == "first\nsecond\n" && !ended {
                ended = true;
                append("third\n");
                e.fake.emit(HarnessEvent::SubWork(W::Ended {
                    id: "toolu_bg".into(),
                    status: SubWorkStatus::Done,
                }));
            }
        }
    }
    wait_for("the job to end", || async {
        e.get(&url).await.1["running"] == false
    })
    .await;
    let (_, v) = e.get(&url).await;
    assert_eq!(v["data"], "first\nsecond\nthird\n");
    let (st, _) = e
        .get(&format!("/api/tasks/{tid}/activity/toolu_nope/output"))
        .await;
    assert_eq!(st, 404);
}

/// A subagent's prose arriving mid-reply is its own entry under the Agent call: the main reply
/// keeps streaming into one entry, and the subagent's text is not taken for it.
#[tokio::test]
async fn subagent_text_is_kept_apart_from_the_main_reply() {
    use orochi_core::Usage;
    let fake = FakeHarness::scripted(vec![vec![
        HarnessEvent::ToolUse {
            id: "toolu_agent".into(),
            name: "Agent".into(),
            input: json!({"description": "look", "run_in_background": true}),
            parent: None,
        },
        HarnessEvent::ToolResult {
            id: "toolu_agent".into(),
            ok: true,
            summary: "Async agent launched".into(),
            parent: None,
        },
        HarnessEvent::AssistantText {
            delta: "Started it. ".into(),
        },
        HarnessEvent::SubagentText {
            parent: "toolu_agent".into(),
            text: "hmm, where is it".into(),
            thinking: true,
        },
        HarnessEvent::SubagentText {
            parent: "toolu_agent".into(),
            text: "Found it in a.txt.".into(),
            thinking: false,
        },
        HarnessEvent::AssistantText {
            delta: "Waiting for it.".into(),
        },
        HarnessEvent::TurnEnd {
            stop_reason: "end_turn".into(),
            usage: Usage::default(),
        },
    ]]);
    let e = setup_with(fake, 1).await;
    let repo = e.add_repo().await;
    let t = e.new_task(repo["repo"]["id"].as_str().unwrap(), "go").await;
    let tid = t["id"].as_str().unwrap();
    e.wait_turns(tid, 1).await;
    let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
    let entries = tr["entries"].as_array().unwrap();
    let main: Vec<&str> = entries
        .iter()
        .filter(|x| x["type"] == "assistant_text")
        .map(|x| x["text"].as_str().unwrap())
        .collect();
    assert_eq!(main, vec!["Started it. Waiting for it."]);
    let sub: Vec<(&str, &str, bool)> = entries
        .iter()
        .filter(|x| x["type"] == "subagent_text")
        .map(|x| {
            (
                x["parent_tool_use_id"].as_str().unwrap(),
                x["text"].as_str().unwrap(),
                x["thinking"].as_bool().unwrap_or(false),
            )
        })
        .collect();
    assert_eq!(
        sub,
        vec![
            ("toolu_agent", "hmm, where is it", true),
            ("toolu_agent", "Found it in a.txt.", false),
        ]
    );
}

#[tokio::test]
async fn subwork_is_tracked_and_nested_calls_are_grouped() {
    use orochi_core::{SubWorkEvent as W, SubWorkKind, SubWorkStatus, Usage};
    let turn_end = || HarnessEvent::TurnEnd {
        stop_reason: "end_turn".into(),
        usage: Usage::default(),
    };
    let fake = FakeHarness::scripted(vec![
        vec![
            HarnessEvent::ToolUse {
                id: "toolu_agent".into(),
                name: "Agent".into(),
                input: json!({"description": "read it", "subagent_type": "general-purpose"}),
                parent: None,
            },
            HarnessEvent::SubWork(W::Started {
                id: "toolu_agent".into(),
                kind: SubWorkKind::Subagent,
                label: "read it".into(),
                detail: Some("general-purpose".into()),
                backgrounded: false,
            }),
            HarnessEvent::SubWork(W::Progress {
                id: "toolu_agent".into(),
                tool_uses: Some(1),
                current_tool: Some("Read".into()),
            }),
            HarnessEvent::ToolUse {
                id: "toolu_read".into(),
                name: "Read".into(),
                input: json!({"file_path": "a.txt"}),
                parent: Some("toolu_agent".into()),
            },
            HarnessEvent::ToolResult {
                id: "toolu_read".into(),
                ok: true,
                summary: "hi".into(),
                parent: Some("toolu_agent".into()),
            },
            HarnessEvent::SubWork(W::Ended {
                id: "toolu_agent".into(),
                status: SubWorkStatus::Done,
            }),
            HarnessEvent::ToolResult {
                id: "toolu_agent".into(),
                ok: true,
                summary: "report".into(),
                parent: None,
            },
            HarnessEvent::ToolUse {
                id: "toolu_bg".into(),
                name: "Bash".into(),
                input: json!({"command": "sleep 20", "run_in_background": true}),
                parent: None,
            },
            HarnessEvent::SubWork(W::Started {
                id: "toolu_bg".into(),
                kind: SubWorkKind::Background,
                label: "sleep".into(),
                detail: Some("sleep 20".into()),
                backgrounded: true,
            }),
            turn_end(),
        ],
        vec![
            HarnessEvent::SubWork(W::Ended {
                id: "toolu_bg".into(),
                status: SubWorkStatus::Done,
            }),
            turn_end(),
        ],
    ]);
    let e = setup_with(fake, 1).await;
    let repo = e.add_repo().await;
    let t = e.new_task(repo["repo"]["id"].as_str().unwrap(), "go").await;
    let tid = t["id"].as_str().unwrap();
    let v = e.wait_turns(tid, 1).await;
    // The turn ended but the background task is still running.
    assert_eq!(v["agent_state"], "idle");
    let act = &v["activity"];
    assert_eq!(act["subagents"][0]["status"], "done");
    assert_eq!(act["subagents"][0]["label"], "read it");
    assert_eq!(act["subagents"][0]["tool_uses"], 1);
    assert!(act["subagents"][0]["ended_at"].is_string());
    assert_eq!(act["background"][0]["status"], "running");
    assert_eq!(act["background"][0]["detail"], "sleep 20");
    // Nested entries carry their parent; top-level ones do not.
    let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
    let entries = tr["entries"].as_array().unwrap();
    let read = entries
        .iter()
        .find(|x| x["tool_use_id"] == "toolu_read" && x["type"] == "tool_use")
        .unwrap();
    assert_eq!(read["parent_tool_use_id"], "toolu_agent");
    let agent = entries
        .iter()
        .find(|x| x["tool_use_id"] == "toolu_agent" && x["type"] == "tool_use")
        .unwrap();
    assert!(agent.get("parent_tool_use_id").is_none());
    // The list endpoint carries it too, and a second turn finishing the task clears it.
    let (_, list) = e.get("/api/tasks").await;
    assert_eq!(list[0]["activity"]["background"][0]["status"], "running");
    let (st, _) = e
        .post(
            &format!("/api/tasks/{tid}/messages"),
            json!({"text": "next"}),
        )
        .await;
    assert_eq!(st, 202);
    let v = e.wait_turns(tid, 2).await;
    assert_eq!(v["activity"]["background"][0]["status"], "done");
}

#[tokio::test]
async fn status_line_sets_waiting_input_and_new_message_clears_it() {
    use orochi_core::Usage;
    let end = || HarnessEvent::TurnEnd {
        stop_reason: "end_turn".into(),
        usage: Usage::default(),
    };
    let fake = FakeHarness::scripted(vec![
        vec![
            HarnessEvent::AssistantText {
                delta: "I found the failing tests.\n\nSay go and I'll start.".into(),
            },
            HarnessEvent::AssistantText {
                delta: "\norochi-status: needs_input \u{2014} wants a go-ahead\n".into(),
            },
            end(),
        ],
        working_turn(),
    ]);
    let e = setup_with(fake, 1).await;
    // A turn that ends needing input pushes even when it was short (long_run is an hour).
    use orochi_daemon::notify::{HubConfig, NotifyHub, RecordingNotifier};
    let rec = RecordingNotifier::new();
    let hub = NotifyHub::spawn(
        Arc::new(rec.clone()),
        HubConfig {
            kinds: Default::default(),
            quiet: None,
            web_base_url: None,
            window: Duration::from_millis(50),
            held_path: None,
            quiet_poll: Duration::from_millis(25),
        },
        Arc::new(|| chrono::NaiveTime::from_hms_opt(12, 0, 0).unwrap()),
    );
    orochi_daemon::notify::spawn_task_watcher(e.state.clone(), hub, Duration::from_secs(3600));
    let repo = e.add_repo().await;
    let t = e
        .new_task(repo["repo"]["id"].as_str().unwrap(), "hello")
        .await;
    let tid = t["id"].as_str().unwrap();
    wait_for("needs input push", || async { !rec.sent().is_empty() }).await;
    let p = &rec.sent()[0];
    assert!(p.title.starts_with("Needs input: "), "{}", p.title);
    assert_eq!(p.body, "needs your input: wants a go-ahead");
    wait_for("waiting_input", || async {
        let v = e.task(tid).await;
        v["agent_state"] == "waiting_input" && v["turn_count"] == 1
    })
    .await;
    let v2 = e.task(tid).await;
    assert_eq!(v2["agent_status"], "needs_input");
    assert_eq!(v2["agent_status_reason"], "wants a go-ahead");
    assert_eq!(v2["turn"], "me");
    let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
    let texts: Vec<&str> = tr["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| x["type"] == "assistant_text")
        .map(|x| x["text"].as_str().unwrap())
        .collect();
    assert_eq!(
        texts,
        vec!["I found the failing tests.\n\nSay go and I'll start."]
    );

    let (st, _) = e
        .post(&format!("/api/tasks/{tid}/messages"), json!({"text": "go"}))
        .await;
    assert_eq!(st, 202);
    wait_for("status cleared", || async {
        let v = e.task(tid).await;
        v["agent_state"] == "running" && v.get("agent_status").is_none()
    })
    .await;
    let v = e.task(tid).await;
    assert!(v.get("agent_status_reason").is_none());
}

#[tokio::test]
async fn short_needs_input_reply_in_a_conversation_does_not_push() {
    use orochi_core::Usage;
    let asks = |q: &str| {
        vec![
            HarnessEvent::AssistantText {
                delta: format!("{q}\norochi-status: needs_input \u{2014} {q}\n"),
            },
            HarnessEvent::TurnEnd {
                stop_reason: "end_turn".into(),
                usage: Usage::default(),
            },
        ]
    };
    let fake = FakeHarness::scripted(vec![asks("which one?"), asks("and then?")]);
    let e = setup_with(fake, 1).await;
    use orochi_daemon::notify::{HubConfig, NotifyHub, RecordingNotifier};
    let rec = RecordingNotifier::new();
    let hub = NotifyHub::spawn(
        Arc::new(rec.clone()),
        HubConfig {
            kinds: Default::default(),
            quiet: None,
            web_base_url: None,
            window: Duration::from_millis(50),
            held_path: None,
            quiet_poll: Duration::from_millis(25),
        },
        Arc::new(|| chrono::NaiveTime::from_hms_opt(12, 0, 0).unwrap()),
    );
    let long_run = Duration::from_secs(2);
    orochi_daemon::notify::spawn_task_watcher(e.state.clone(), hub, long_run);
    let repo = e.add_repo().await;
    let t = e
        .new_task(repo["repo"]["id"].as_str().unwrap(), "hello")
        .await;
    let tid = t["id"].as_str().unwrap();
    // The task's first turn pushes even though it was short: I may have walked away.
    wait_for("first push", || async { rec.sent().len() == 1 }).await;
    // Let the task's first message age out of the window, then reply: a back-and-forth.
    tokio::time::sleep(long_run + Duration::from_millis(200)).await;
    let (st, _) = e
        .post(&format!("/api/tasks/{tid}/messages"), json!({"text": "A"}))
        .await;
    assert_eq!(st, 202);
    wait_for("second turn asks", || async {
        let v = e.task(tid).await;
        v["agent_state"] == "waiting_input" && v["turn_count"] == 2
    })
    .await;
    // Give the hub time to deliver anything it would (its window is 50 ms).
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(rec.sent().len(), 1, "{:?}", rec.sent());
    // Still needs me in the task list.
    assert_eq!(e.task(tid).await["status"], "needs_input");
}

#[tokio::test]
async fn status_line_never_reaches_clients_and_ends_the_turn_as_an_entry() {
    // The turn stays open until the test drives it.
    let fake = FakeHarness::scripted(vec![vec![]]);
    let probe = fake.clone();
    let (e, tid) = running_task(fake).await;
    let mut rx = e.state.bus.subscribe();
    // No `o` in the reply itself, so any `o` a client sees came from the status line.
    let reply = "Here it is.\n\n";
    let line = "`orochi-status: needs_input \u{2014} go-ahead?`\n";
    for c in reply.chars().chain(line.chars()) {
        probe.emit(HarnessEvent::AssistantText {
            delta: c.to_string(),
        });
    }
    // A reply that only looks like the line starts out held back, then shows.
    probe.emit(HarnessEvent::ToolUse {
        id: "t1".into(),
        name: "Bash".into(),
        input: json!({"command": "true"}),
        parent: None,
    });
    probe.emit(HarnessEvent::ToolResult {
        id: "t1".into(),
        ok: true,
        summary: String::new(),
        parent: None,
    });
    // Held back while it streams (it starts like the line), shown once it is clearly not one.
    for c in "orochi-status: is a line format, right?".chars() {
        probe.emit(HarnessEvent::AssistantText {
            delta: c.to_string(),
        });
    }
    probe.end_turns();
    wait_for("waiting_input", || async {
        let v = e.task(&tid).await;
        v["agent_state"] == "waiting_input" && v["turn_count"] == 1
    })
    .await;

    let mut seen = vec![];
    while let Ok(ev) = rx.try_recv() {
        let v = serde_json::to_value(&ev).unwrap();
        if v["type"] == "transcript_appended" && v["entry"]["type"] == "assistant_text" {
            seen.push(v["entry"]["text"].as_str().unwrap().to_string());
        }
    }
    let first: Vec<&String> = seen
        .iter()
        .take_while(|t| !t.contains("line format"))
        .collect();
    assert!(!first.is_empty());
    assert!(
        first.iter().all(|t| !t.contains('o') && !t.contains('`')),
        "{first:?}"
    );
    let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
    let entries = tr["entries"].as_array().unwrap();
    let texts: Vec<&str> = entries
        .iter()
        .filter(|x| x["type"] == "assistant_text")
        .map(|x| x["text"].as_str().unwrap())
        .collect();
    // The earlier line was followed by more work, so it is dropped but does not count.
    assert_eq!(
        texts,
        vec!["Here it is.", "orochi-status: is a line format, right?"]
    );
    let v = e.task(&tid).await;
    assert_eq!(v["agent_status"], "needs_input");
    assert!(v.get("agent_status_reason").is_none());
    // The verdict is an entry at the end of the turn (from the `?` fallback here).
    let last = entries.last().unwrap();
    assert_eq!(last["type"], "agent_status", "{last}");
    assert_eq!(last["status"], "needs_input");
    assert!(last.get("reason").is_none());
}

#[tokio::test]
async fn status_line_verdict_is_added_as_an_entry() {
    let fake = FakeHarness::scripted(vec![vec![]]);
    let probe = fake.clone();
    let (e, tid) = running_task(fake).await;
    probe.emit(HarnessEvent::AssistantText {
        delta: "Shipped.\norochi-status: done \u{2014} all green\n".into(),
    });
    probe.end_turns();
    wait_for("done", || async {
        let v = e.task(&tid).await;
        v["agent_status"] == "done" && v["turn_count"] == 1
    })
    .await;
    let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
    let entries = tr["entries"].as_array().unwrap();
    let n = entries.len();
    assert_eq!(entries[n - 2]["text"], "Shipped.");
    assert_eq!(entries[n - 1]["type"], "agent_status");
    assert_eq!(entries[n - 1]["status"], "done");
    assert_eq!(entries[n - 1]["reason"], "all green");
}

#[tokio::test]
async fn set_status_tool_beats_the_line_and_a_new_turn_clears_it() {
    use orochi_core::Usage;
    let second = vec![
        HarnessEvent::AssistantText {
            delta: "second\norochi-status: blocked \u{2014} from the line\n".into(),
        },
        HarnessEvent::TurnEnd {
            stop_reason: "end_turn".into(),
            usage: Usage::default(),
        },
    ];
    let fake = FakeHarness::scripted(vec![working_turn(), second]);
    let probe = fake.clone();
    let (e, tid) = running_task(fake).await;
    let session = e
        .store
        .latest_session_for_task(&TaskId(tid.clone()))
        .await
        .unwrap()
        .unwrap();

    // Bad input: unknown status and unknown session are 4xx.
    let (st, _) = e
        .post(
            "/internal/status",
            json!({"session_id": session.id, "status": "maybe", "reason": "x"}),
        )
        .await;
    assert_eq!(st, 400);
    let (st, _) = e
        .post(
            "/internal/status",
            json!({"session_id": session.id, "status": "done", "reason": " "}),
        )
        .await;
    assert_eq!(st, 400);
    let (st, _) = e
        .post(
            "/internal/status",
            json!({"session_id": "nope", "status": "done", "reason": "x"}),
        )
        .await;
    assert_eq!(st, 404);

    // The tool call wins over a contradictory line; the line is still stripped.
    let (st, v) = e
        .post(
            "/internal/status",
            json!({"session_id": session.id, "status": "needs_input", "reason": "x"}),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["message"], "status recorded: needs_input");
    probe.emit(HarnessEvent::AssistantText {
        delta: "\n\nAll finished.\norochi-status: done \u{2014} from the line\n".into(),
    });
    probe.end_turns();
    wait_for("tool status applied", || async {
        let v = e.task(&tid).await;
        v["agent_state"] == "waiting_input" && v["turn_count"] == 1
    })
    .await;
    let v = e.task(&tid).await;
    assert_eq!(v["agent_status"], "needs_input");
    assert_eq!(v["agent_status_reason"], "x");
    let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
    let texts: Vec<&str> = tr["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| x["type"] == "assistant_text")
        .map(|x| x["text"].as_str().unwrap())
        .collect();
    assert!(
        texts.iter().all(|t| !t.contains("orochi-status")),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.contains("All finished.")),
        "{texts:?}"
    );

    // A new turn without a tool call falls back to the line: the old verdict is gone.
    let (st, _) = e
        .post(&format!("/api/tasks/{tid}/messages"), json!({"text": "go"}))
        .await;
    assert_eq!(st, 202);
    wait_for("line status applied", || async {
        let v = e.task(&tid).await;
        v["turn_count"] == 2 && v["agent_status"] == "blocked"
    })
    .await;
    assert_eq!(e.task(&tid).await["agent_status_reason"], "from the line");
}

#[tokio::test]
async fn set_status_pending_is_cleared_by_a_steered_message() {
    let fake = FakeHarness::scripted(vec![working_turn()]);
    let probe = fake.clone();
    let (e, tid) = running_task(fake).await;
    let session = e
        .store
        .latest_session_for_task(&TaskId(tid.clone()))
        .await
        .unwrap()
        .unwrap();
    let (st, _) = e
        .post(
            "/internal/status",
            json!({"session_id": session.id, "status": "done", "reason": "stale"}),
        )
        .await;
    assert_eq!(st, 200);
    let (st, _) = e
        .post(
            &format!("/api/tasks/{tid}/messages"),
            json!({"text": "also this", "steer": true}),
        )
        .await;
    assert_eq!(st, 202);
    probe.end_turns();
    wait_for("turn settled", || async {
        e.task(&tid).await["agent_state"] == "idle"
    })
    .await;
    assert!(e.task(&tid).await.get("agent_status").is_none());
}

/// A finished review of a PR leaves its task waiting for my verdict.
#[tokio::test]
async fn a_finished_review_waits_for_my_verdict() {
    let fake = FakeHarness::scripted(vec![working_turn()]);
    let probe = fake.clone();
    let e = setup_with(fake, 2).await;
    let r = e.add_repo().await;
    let rid = r["repo"]["id"].as_str().unwrap().to_string();
    let (st, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "review it", "kind": "review"}),
        )
        .await;
    assert_eq!(st, 201, "{t}");
    let tid = t["id"].as_str().unwrap().to_string();
    wait_for("task running", || async {
        e.task(&tid).await["agent_state"] == "running" && !probe.sent().is_empty()
    })
    .await;
    e.store
        .update_task(
            &TaskId(tid.clone()),
            &orochi_store::TaskPatch {
                pr: Some(Some(3.into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let session = e
        .store
        .latest_session_for_task(&TaskId(tid.clone()))
        .await
        .unwrap()
        .unwrap();
    let (st, v) = e
        .post(
            "/internal/status",
            json!({"session_id": session.id, "status": "done", "reason": "two problems"}),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    probe.end_turns();
    wait_for("turn settled", || async {
        e.task(&tid).await["agent_state"] == "idle"
    })
    .await;
    let v = e.task(&tid).await;
    assert_eq!(v["agent_status"], "done", "{v}");
    assert_eq!(v["status"], "your_verdict", "{v}");
}

#[tokio::test]
async fn ci_status_needs_a_live_session_with_a_pr() {
    let fake = FakeHarness::scripted(vec![working_turn()]);
    let (e, tid) = running_task(fake).await;
    let session = e
        .store
        .latest_session_for_task(&TaskId(tid.clone()))
        .await
        .unwrap()
        .unwrap();
    let (st, _) = e
        .post("/internal/ci-status", json!({"session_id": "nope"}))
        .await;
    assert_eq!(st, 404);
    // A task that has no PR yet: say so instead of waiting.
    let (st, v) = e
        .post(
            "/internal/ci-status",
            json!({"session_id": session.id, "wait_secs": 5}),
        )
        .await;
    assert_eq!(st, 409, "{v}");
    assert!(v.to_string().contains("no pull request"), "{v}");
    // A PR but no forge to mirror it: say so at once instead of waiting for a mirror that
    // never comes.
    e.store
        .update_task(
            &TaskId(tid.clone()),
            &orochi_store::TaskPatch {
                pr: Some(Some(7.into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let started = std::time::Instant::now();
    let (st, v) = e
        .post(
            "/internal/ci-status",
            json!({"session_id": session.id, "wait_secs": 30}),
        )
        .await;
    assert_eq!(st, 409, "{v}");
    let msg = v.to_string();
    assert!(msg.contains("no forge is configured"), "{v}");
    assert!(msg.contains("gh pr checks"), "{v}");
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

fn working_turn() -> Vec<HarnessEvent> {
    // Streams some text and never ends on its own: the turn stays "running" until the test
    // calls `fake.end_turns()` or interrupts.
    vec![HarnessEvent::AssistantText {
        delta: "working".into(),
    }]
}

async fn running_task(fake: FakeHarness) -> (Env, String) {
    let probe = fake.clone();
    let e = setup_with(fake, 2).await;
    let r = e.add_repo().await;
    let rid = r["repo"]["id"].as_str().unwrap().to_string();
    let t = e.new_task(&rid, "long job").await;
    let tid = t["id"].as_str().unwrap().to_string();
    wait_for("task running", || async {
        e.task(&tid).await["agent_state"] == "running" && !probe.sent().is_empty()
    })
    .await;
    (e, tid)
}

async fn transcript_users(e: &Env, tid: &str) -> Vec<Value> {
    let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
    tr["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| x["type"] == "user_message")
        .cloned()
        .collect()
}

#[tokio::test]
async fn interrupt_restores_queued_messages_and_never_delivers_them() {
    let fake = FakeHarness::scripted(vec![working_turn()]);
    let (e, tid) = running_task(fake.clone()).await;

    for text in ["two", "three"] {
        let (st, m) = e
            .post(&format!("/api/tasks/{tid}/messages"), json!({"text": text}))
            .await;
        assert_eq!(st, 202, "{m}");
        assert_eq!(m["queued"], true);
        assert_eq!(m["entry"]["queued"], true);
    }
    // Held by the daemon: claude has only seen the prompt.
    assert_eq!(fake.sent(), vec!["long job".to_string()]);

    let (st, i) = e
        .post(&format!("/api/tasks/{tid}/interrupt"), json!({}))
        .await;
    assert_eq!(st, 200, "{i}");
    assert_eq!(i["ok"], true);
    let restored = i["restored"].as_array().unwrap();
    assert_eq!(
        restored
            .iter()
            .map(|r| r["text"].clone())
            .collect::<Vec<_>>(),
        vec![json!("two"), json!("three")]
    );
    assert!(restored[0]["seq"].as_u64().unwrap() < restored[1]["seq"].as_u64().unwrap());

    wait_for("idle after interrupt", || async {
        e.task(&tid).await["agent_state"] == "idle"
    })
    .await;
    assert_eq!(fake.interrupts(), 1);
    assert_eq!(
        fake.sent(),
        vec!["long job".to_string()],
        "nothing delivered"
    );
    let users = transcript_users(&e, &tid).await;
    assert_eq!(users.len(), 3);
    for u in &users[1..] {
        assert_eq!(u["withdrawn"], true);
        assert_eq!(u["queued"], false);
    }
    assert!(users[0].get("withdrawn").is_none());

    // Idle interrupt returns nothing.
    let (_, i) = e
        .post(&format!("/api/tasks/{tid}/interrupt"), json!({}))
        .await;
    assert_eq!(i["restored"], json!([]));
}

#[tokio::test]
async fn snap_back_rewinds_an_unanswered_prompt() {
    // The turn says nothing until interrupted: the prompt can be taken back.
    let fake = FakeHarness::scripted(vec![vec![]]);
    let (e, tid) = running_task(fake.clone()).await;
    let (st, i) = e
        .post(
            &format!("/api/tasks/{tid}/interrupt"),
            json!({"snap_back": true}),
        )
        .await;
    assert_eq!(st, 200, "{i}");
    assert_eq!(i["restored"], json!([]));
    assert_eq!(i["snapped"]["text"], "long job", "{i}");
    let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
    let rewind = tr["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["type"] == "rewind")
        .cloned();
    assert_eq!(
        rewind.as_ref().map(|r| r["from_seq"].clone()),
        Some(i["snapped"]["seq"].clone()),
        "{tr}"
    );
}

#[tokio::test]
async fn snap_back_leaves_an_answered_prompt_alone() {
    let fake = FakeHarness::scripted(vec![working_turn()]);
    let (e, tid) = running_task(fake.clone()).await;
    wait_for("the agent answered", || async {
        transcript_users(&e, &tid).await.len() == 1
            && e.get(&format!("/api/tasks/{tid}/transcript")).await.1["entries"]
                .as_array()
                .unwrap()
                .iter()
                .any(|x| x["type"] == "assistant_text")
    })
    .await;
    let (st, i) = e
        .post(
            &format!("/api/tasks/{tid}/interrupt"),
            json!({"snap_back": true}),
        )
        .await;
    assert_eq!(st, 200, "{i}");
    assert!(i.get("snapped").is_none(), "{i}");
    let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
    assert!(
        !tr["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["type"] == "rewind"),
        "{tr}"
    );
}

#[tokio::test]
async fn interrupt_keeping_queued_messages_delivers_them_next() {
    // The second turn (the held messages) stays open so the test can look at it.
    let fake = FakeHarness::scripted(vec![working_turn(), vec![]]);
    let (e, tid) = running_task(fake.clone()).await;
    for text in ["two", "three"] {
        let (st, m) = e
            .post(&format!("/api/tasks/{tid}/messages"), json!({"text": text}))
            .await;
        assert_eq!(st, 202, "{m}");
    }
    let (st, i) = e
        .post(
            &format!("/api/tasks/{tid}/interrupt"),
            json!({"keep_queued": true}),
        )
        .await;
    assert_eq!(st, 200, "{i}");
    assert_eq!(i["restored"], json!([]));
    wait_for("held messages delivered", || async {
        fake.sent().len() == 2
    })
    .await;
    assert_eq!(fake.interrupts(), 1);
    assert_eq!(fake.sent()[1], "two\n\nthree");
    // The harness records the text inside `send`; the daemon clears `queued` just after it
    // returns, so wait for that rather than asserting right behind `sent()`.
    wait_for("held messages marked delivered", || async {
        let users = transcript_users(&e, &tid).await;
        users.len() == 3 && users[1..].iter().all(|u| u["queued"] == false)
    })
    .await;
    for u in &transcript_users(&e, &tid).await[1..] {
        assert!(u.get("withdrawn").is_none(), "{u}");
    }
}

#[tokio::test]
async fn withdraw_one_queued_message_then_rest_is_delivered_at_turn_end() {
    // Both turns stay open until the test ends them.
    let fake = FakeHarness::scripted(vec![working_turn(), working_turn()]);
    let (e, tid) = running_task(fake.clone()).await;
    let mut seqs = vec![];
    for text in ["a", "b", "c"] {
        let (_, m) = e
            .post(&format!("/api/tasks/{tid}/messages"), json!({"text": text}))
            .await;
        seqs.push(m["entry"]["seq"].as_u64().unwrap());
    }
    let del = |seq: String| format!("/api/tasks/{tid}/messages/{seq}");
    // Withdraw the middle one.
    let (st, w) = e.req("DELETE", &del(seqs[1].to_string()), None).await;
    assert_eq!(st, 200, "{w}");
    assert_eq!(w["restored"], json!([{"seq": seqs[1], "text": "b"}]));
    // Twice and an unknown seq are conflicts; an unknown task is not found.
    let (st, _) = e.req("DELETE", &del(seqs[1].to_string()), None).await;
    assert_eq!(st, 409);
    let (st, _) = e.req("DELETE", &del("9999".into()), None).await;
    assert_eq!(st, 409);
    let (st, _) = e.req("DELETE", "/api/tasks/nope/messages/1", None).await;
    assert_eq!(st, 404);
    assert_eq!(fake.sent().len(), 1);

    // The turn ends: the rest go out together as the next turn, in order.
    fake.end_turns();
    wait_for("queued delivered", || async { fake.sent().len() == 2 }).await;
    assert_eq!(fake.sent()[1], "a\n\nc");
    wait_for("running the delivered turn", || async {
        e.task(&tid).await["agent_state"] == "running"
    })
    .await;
    fake.end_turns();
    wait_for("idle", || async {
        e.task(&tid).await["agent_state"] == "idle"
    })
    .await;
    let users = transcript_users(&e, &tid).await;
    let flags: Vec<(bool, bool)> = users
        .iter()
        .skip(1)
        .map(|u| {
            (
                u["queued"].as_bool().unwrap_or(false),
                u["withdrawn"].as_bool().unwrap_or(false),
            )
        })
        .collect();
    assert_eq!(flags, vec![(false, false), (false, true), (false, false)]);
    // Delivered messages cannot be withdrawn any more.
    let (st, _) = e.req("DELETE", &del(seqs[0].to_string()), None).await;
    assert_eq!(st, 409);
}

#[tokio::test]
async fn steer_now_writes_mid_turn_and_cannot_be_withdrawn() {
    let fake = FakeHarness::scripted(vec![working_turn(), working_turn()]);
    let (e, tid) = running_task(fake.clone()).await;
    let path = format!("/api/tasks/{tid}/messages");

    // A plain message is held; a steered one goes straight to the agent, ahead of it.
    let (_, held) = e.post(&path, json!({"text": "later"})).await;
    assert_eq!(held["queued"], true);
    let (st, m) = e
        .post(&path, json!({"text": "now please", "steer": true}))
        .await;
    assert_eq!(st, 202, "{m}");
    assert_eq!(m["queued"], false);
    assert_eq!(m["entry"]["steered"], true);
    assert_eq!(m["entry"]["queued"], false);
    assert_eq!(
        fake.sent(),
        vec!["long job".to_string(), "now please".to_string()]
    );

    // Not withdrawable.
    let seq = m["entry"]["seq"].as_u64().unwrap();
    let (st, _) = e
        .req("DELETE", &format!("/api/tasks/{tid}/messages/{seq}"), None)
        .await;
    assert_eq!(st, 409);

    // It joined the running turn: one turn end, then only the held message is delivered.
    fake.end_turns();
    wait_for("held delivered", || async { fake.sent().len() == 3 }).await;
    assert_eq!(fake.sent()[2], "later");
    fake.end_turns();
    wait_for("idle", || async {
        e.task(&tid).await["agent_state"] == "idle"
    })
    .await;

    // Idle: steer is just a normal send (a new turn, not marked steered).
    let (_, m) = e.post(&path, json!({"text": "again", "steer": true})).await;
    assert_eq!(m["queued"], false);
    assert!(m["entry"].get("steered").is_none());
}

#[tokio::test]
async fn steer_queued_message_writes_it_now_and_leaves_the_rest_held() {
    let fake = FakeHarness::scripted(vec![working_turn(), working_turn()]);
    let (e, tid) = running_task(fake.clone()).await;
    let path = format!("/api/tasks/{tid}/messages");
    let (_, a) = e.post(&path, json!({"text": "first"})).await;
    let (_, b) = e.post(&path, json!({"text": "second"})).await;
    assert_eq!(b["queued"], true);
    let seq_a = a["entry"]["seq"].as_u64().unwrap();
    let seq_b = b["entry"]["seq"].as_u64().unwrap();

    let (st, m) = e.post(&format!("{path}/{seq_b}/steer"), json!({})).await;
    assert_eq!(st, 202, "{m}");
    assert_eq!(m["queued"], false);
    assert_eq!(m["entry"]["seq"], seq_b);
    assert_eq!(m["entry"]["steered"], true);
    assert_eq!(m["entry"]["queued"], false);
    assert_eq!(
        fake.sent(),
        vec!["long job".to_string(), "second".to_string()]
    );

    // Not held any more: steering again, or withdrawing it, is a 409; so is an unknown seq.
    let (st, _) = e.post(&format!("{path}/{seq_b}/steer"), json!({})).await;
    assert_eq!(st, 409);
    let (st, _) = e.req("DELETE", &format!("{path}/{seq_b}"), None).await;
    assert_eq!(st, 409);
    let (st, _) = e.post(&format!("{path}/99999/steer"), json!({})).await;
    assert_eq!(st, 409);

    // The first one is still held and delivered when the turn ends.
    fake.end_turns();
    wait_for("held delivered", || async { fake.sent().len() == 3 }).await;
    assert_eq!(fake.sent()[2], "first");
    // Delivered messages cannot be steered.
    let (st, _) = e.post(&format!("{path}/{seq_a}/steer"), json!({})).await;
    assert_eq!(st, 409);
}

#[tokio::test]
async fn interrupt_does_not_restore_steered_messages() {
    let fake = FakeHarness::scripted(vec![working_turn(), working_turn()]);
    let (e, tid) = running_task(fake.clone()).await;
    let path = format!("/api/tasks/{tid}/messages");
    e.post(&path, json!({"text": "steer me", "steer": true}))
        .await;
    e.post(&path, json!({"text": "held one"})).await;
    let (_, i) = e
        .post(&format!("/api/tasks/{tid}/interrupt"), json!({}))
        .await;
    assert_eq!(i["restored"].as_array().unwrap().len(), 1);
    assert_eq!(i["restored"][0]["text"], "held one");
}

#[tokio::test]
async fn completions_come_from_init() {
    let fake = FakeHarness::scripted(vec![working_turn()]);
    let (e, tid) = running_task(fake.clone()).await;
    // Never scan the real ~/.claude.
    let cfg = tempfile::tempdir().unwrap();
    e.state.set_claude_config_dir(cfg.path().to_path_buf());
    wait_for("init recorded", || async {
        e.get(&format!("/api/tasks/{tid}/completions")).await.1["source"] == "session"
    })
    .await;
    let (st, c) = e.get(&format!("/api/tasks/{tid}/completions")).await;
    assert_eq!(st, 200, "{c}");
    let names = |v: &Value| -> Vec<String> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|i| i["name"].as_str().unwrap().to_string())
            .collect()
    };
    assert!(names(&c["skills"]).contains(&"fake-skill".to_string()));
    assert!(names(&c["commands"]).contains(&"fake-cmd".to_string()));
    assert!(!names(&c["commands"]).contains(&"fake-skill".to_string()));
    let (st, _) = e.get("/api/tasks/nope/completions").await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn completions_for_a_repo_and_globally_scan_claude_dirs() {
    let e = setup().await;
    let cfg = tempfile::tempdir().unwrap();
    let sk = cfg.path().join("skills/userskill");
    std::fs::create_dir_all(&sk).unwrap();
    std::fs::write(
        sk.join("SKILL.md"),
        "---\nname: userskill\ndescription: From the user dir\n---\n",
    )
    .unwrap();
    std::fs::create_dir_all(cfg.path().join("commands")).unwrap();
    std::fs::write(cfg.path().join("commands/usercmd.md"), "hi").unwrap();
    e.state.set_claude_config_dir(cfg.path().to_path_buf());
    let names = |v: &Value| -> Vec<String> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|i| i["name"].as_str().unwrap().to_string())
            .collect()
    };

    // No repo: only the user's config dir.
    let (st, c) = e.get("/api/completions").await;
    assert_eq!(st, 200, "{c}");
    assert_eq!(c["source"], "scan");
    assert_eq!(names(&c["skills"]), vec!["userskill"]);
    assert_eq!(c["skills"][0]["description"], "From the user dir");
    assert_eq!(names(&c["commands"]), vec!["usercmd"]);

    let (st, _) = e.get("/api/repos/nope/completions").await;
    assert_eq!(st, 404);

    // A repo without a checkout yet: same as global.
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let (st, c) = e.get(&format!("/api/repos/{rid}/completions")).await;
    assert_eq!(st, 200, "{c}");
    assert_eq!(c["source"], "scan");
    assert_eq!(names(&c["skills"]), vec!["userskill"]);

    // With a checkout the project's `.claude` is scanned too (the session holds its init, which
    // would replace the scan, until the scan is checked).
    e.fake.hold_init(true);
    e.new_task(&rid, "make a slot").await;
    let (_, slots) = e.get(&format!("/api/repos/{rid}/slots")).await;
    let path = slots[0]["path"].as_str().unwrap().to_string();
    let psk = std::path::Path::new(&path).join(".claude/skills/projskill");
    std::fs::create_dir_all(&psk).unwrap();
    std::fs::write(psk.join("SKILL.md"), "---\ndescription: Project one\n---\n").unwrap();
    let (st, c) = e.get(&format!("/api/repos/{rid}/completions")).await;
    assert_eq!(st, 200, "{c}");
    assert_eq!(names(&c["skills"]), vec!["userskill", "projskill"]);

    // A session's init in the repo takes over (source repo).
    e.fake.hold_init(false);
    e.fake.release_init();
    wait_for("repo cache filled", || async {
        e.get(&format!("/api/repos/{rid}/completions")).await.1["source"] == "repo"
    })
    .await;
    let (_, c) = e.get(&format!("/api/repos/{rid}/completions")).await;
    assert!(names(&c["skills"]).contains(&"fake-skill".to_string()));
    assert!(names(&c["commands"]).contains(&"fake-cmd".to_string()));
    // The global list ignores it.
    let (_, c) = e.get("/api/completions").await;
    assert_eq!(c["source"], "scan");
}

#[tokio::test]
async fn enter_worktree_uses_the_branch_name_the_agent_asked_for() {
    let e = setup_with(FakeHarness::new(), 1).await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let enter_as = |e: &Env, tid: String, name: &'static str| {
        let state = e.state.clone();
        async move {
            let sid = state
                .store
                .latest_session_for_task(&tid.as_str().into())
                .await
                .unwrap()
                .unwrap()
                .id
                .to_string();
            json!({"session_id": sid, "name": name})
        }
    };
    let t = new_task_main(&e, &rid, "me fix generated type").await;
    let tid = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&tid, 1).await;
    let body = enter_as(&e, tid.clone(), "mh/ATLS-1-openapi").await;
    let (st, v) = e.post("/internal/enter-worktree", body).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["branch"], "mh/ATLS-1-openapi", "{v}");
    assert_eq!(e.task(&tid).await["branch"], "mh/ATLS-1-openapi");

    // An unusable name falls back to a neutral branch: never the (renamable) title.
    let t = new_task_main(&e, &rid, "second thing").await;
    let tid = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&tid, 1).await;
    let (st, _) = patch_task(&e, &tid, json!({"title": "me: renamed"})).await;
    assert_eq!(st, 200);
    let body = enter_as(&e, tid.clone(), "bad name..x").await;
    let (st, v) = e.post("/internal/enter-worktree", body).await;
    assert_eq!(st, 200, "{v}");
    let b = v["branch"].as_str().unwrap();
    assert!(b.starts_with("tester/task-"), "{v}");
    assert!(!b.contains("renamed") && !b.contains("second"), "{v}");
}

fn diff_paths(d: &Value) -> Vec<String> {
    d["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn diff_base_follows_the_live_worktree() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let t = e.new_task(&rid, "Do a thing").await;
    let tid = t["id"].as_str().unwrap().to_string();
    let v = e.wait_turns(&tid, 1).await;
    let slot = e.slot_path(&rid, &v).await;
    let old_base = v["base_commit"].as_str().unwrap().to_string();

    // the task's own work
    std::fs::write(slot.join("mine.txt"), "mine\n").unwrap();
    git(&slot, &["add", "-A"]);
    git(&slot, &["commit", "-q", "-m", "mine"]);

    // origin/main advances with an unrelated file; the agent merges it
    std::fs::write(e.remote.join("unrelated.txt"), "other\n").unwrap();
    git(&e.remote, &["add", "-A"]);
    git(&e.remote, &["commit", "-q", "-m", "unrelated"]);
    git(&slot, &["fetch", "-q", "origin"]);
    git(&slot, &["merge", "-q", "--no-edit", "origin/main"]);
    let new_main = git_out(&slot, &["rev-parse", "origin/main"]);

    let (st, d) = e.get(&format!("/api/tasks/{tid}/diff")).await;
    assert_eq!(st, 200, "{d}");
    assert_eq!(diff_paths(&d), vec!["mine.txt".to_string()], "{d}");
    assert_eq!(d["from_commit"], new_main.as_str());
    let v = e.task(&tid).await;
    assert_eq!(v["base_commit"], new_main.as_str());
    assert_ne!(old_base, new_main);

    // checking out a branch cut from the older main: main's later change is not shown reversed
    git(&slot, &["switch", "-q", "-c", "older", &old_base]);
    std::fs::write(slot.join("older.txt"), "o\n").unwrap();
    git(&slot, &["add", "-A"]);
    git(&slot, &["commit", "-q", "-m", "older"]);
    let (_, d) = e.get(&format!("/api/tasks/{tid}/diff")).await;
    assert_eq!(diff_paths(&d), vec!["older.txt".to_string()], "{d}");
    let v = e.task(&tid).await;
    assert_eq!(v["base_commit"], old_base.as_str());
}

/// A stacked PR (base = another feature branch): the diff starts at that branch, not main.
#[tokio::test]
async fn diff_base_is_the_prs_base_branch() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let full = repo["repo"]["full_name"].as_str().unwrap().to_string();
    let (owner, name) = full.split_once('/').unwrap();
    let t = e.new_task(&rid, "Stacked").await;
    let tid = t["id"].as_str().unwrap().to_string();
    let v = e.wait_turns(&tid, 1).await;
    let slot = e.slot_path(&rid, &v).await;

    // `stack` is a feature branch on origin; the task's work sits on top of it.
    git(&e.remote, &["switch", "-q", "-c", "stack"]);
    std::fs::write(e.remote.join("stack.txt"), "s\n").unwrap();
    git(&e.remote, &["add", "-A"]);
    git(&e.remote, &["commit", "-q", "-m", "stack"]);
    git(&e.remote, &["switch", "-q", "main"]);
    git(&slot, &["fetch", "-q", "origin"]);
    git(&slot, &["switch", "-q", "-c", "on-stack", "origin/stack"]);
    std::fs::write(slot.join("mine.txt"), "mine\n").unwrap();
    git(&slot, &["add", "-A"]);
    git(&slot, &["commit", "-q", "-m", "mine"]);
    let (_, d) = e.get(&format!("/api/tasks/{tid}/diff")).await;
    assert_eq!(
        diff_paths(&d),
        vec!["mine.txt".to_string(), "stack.txt".to_string()],
        "without a PR the base is main: {d}"
    );

    let pr = orochi_core::PullRequest {
        forge: "github".into(),
        owner: owner.to_string(),
        repo: name.to_string(),
        number: 9,
        title: "t".into(),
        author: "me".into(),
        my_role: orochi_core::PrRole::Author,
        state: orochi_core::PrState::Open,
        draft: false,
        review_state: orochi_core::ReviewDecision::None,
        ci_state: orochi_core::CiState::None,
        review_requested: false,
        requested_teams: vec![],
        html_url: String::new(),
        head_sha: "abc".into(),
        head_ref: "on-stack".into(),
        base_ref: "stack".into(),
        last_activity: orochi_core::now(),
        attention_since: None,
        last_seen: None,
        snoozed_until: None,
        snooze_until_activity: false,
        watch_until: None,
        watch_reason: None,
    };
    e.store
        .upsert_pr_from_poll(
            &orochi_store::PrRow {
                pr,
                detail: json!({}),
            },
            false,
        )
        .await
        .unwrap();
    e.store
        .update_task(
            &orochi_core::TaskId(tid.clone()),
            &orochi_store::TaskPatch {
                pr: Some(Some(9.into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let (st, d) = e.get(&format!("/api/tasks/{tid}/diff")).await;
    assert_eq!(st, 200, "{d}");
    assert_eq!(diff_paths(&d), vec!["mine.txt".to_string()], "{d}");
    assert_eq!(
        d["from_commit"],
        git_out(&slot, &["rev-parse", "origin/stack"]).as_str()
    );
}

#[tokio::test]
async fn config_reload_applies_new_values_and_rejects_bad_toml() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let path = e._tmp.path().join("cfg/config.toml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let base = format!(
        "repos_root = {:?}\ndata_dir = {:?}\npool_size = 2\nbranch_prefix = \"tester\"\n",
        e._tmp.path().join("src"),
        e._tmp.path().join("data")
    );
    std::fs::write(&path, &base).unwrap();
    e.state.set_config(Config::load(&path).unwrap());

    let t = e.new_task(&rid, "before").await;
    assert_eq!(t["effective"]["permission_mode"]["value"], "auto");
    e.wait_turns(t["id"].as_str().unwrap(), 1).await;

    std::fs::write(
        &path,
        format!("{base}permission_mode = \"plan\"\nbind = \"127.0.0.1:1\"\n[pr_commands]\nreview = \"/rv\"\n"),
    )
    .unwrap();
    let (st, r) = e.post("/api/config/reload", json!({})).await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(r["applied"], true);
    assert_eq!(r["restart_required"], json!(["bind"]));
    assert_eq!(e.state.config().pr_commands.review, "/rv");
    let t = e.new_task(&rid, "after").await;
    assert_eq!(t["effective"]["permission_mode"]["value"], "plan");
    e.wait_turns(t["id"].as_str().unwrap(), 1).await;

    std::fs::write(&path, "permission_mode = [broken").unwrap();
    let (st, r) = e.post("/api/config/reload", json!({})).await;
    assert_eq!(st, 400, "{r}");
    assert!(r.to_string().contains("parse"), "{r}");
    assert_eq!(e.state.config().permission_mode, "plan");
}

#[tokio::test]
async fn disallowing_bypass_permissions_stops_the_sessions_in_that_mode() {
    let e = setup_with(FakeHarness::scripted(vec![working_turn()]), 2).await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let path = e._tmp.path().join("cfg/config.toml");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let base = format!(
        "repos_root = {:?}\ndata_dir = {:?}\npool_size = 2\nbranch_prefix = \"tester\"\n",
        e._tmp.path().join("src"),
        e._tmp.path().join("data")
    );
    std::fs::write(&path, format!("{base}allow_bypass_permissions = true\n")).unwrap();
    e.state.set_config(Config::load(&path).unwrap());
    let (st, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "go", "permission_mode": "bypassPermissions"}),
        )
        .await;
    assert_eq!(st, 201, "{t}");
    let tid = t["id"].as_str().unwrap().to_string();
    // "running" shows before the session exists: wait for the prompt to reach it.
    wait_for("the turn", || async { !e.fake.sent().is_empty() }).await;
    assert_eq!(e.fake.specs()[0].permission_mode, "bypassPermissions");

    std::fs::write(&path, &base).unwrap();
    let (st, r) = e.post("/api/config/reload", json!({})).await;
    assert_eq!(st, 200, "{r}");
    wait_for("stopped", || async {
        e.task(&tid).await["agent_state"] == "stopped"
    })
    .await;
    // It does not come back in that mode.
    let (st, v) = e
        .post(
            &format!("/api/tasks/{tid}/messages"),
            json!({"text": "more"}),
        )
        .await;
    assert_eq!(st, 409, "{v}");
    assert!(v.to_string().contains("bypassPermissions"), "{v}");
}

#[tokio::test]
async fn output_after_an_interrupt_marks_the_task_running_again() {
    // claude keeps working after the interrupt's `result` (e.g. it runs a message that was
    // already on its stdin): no sub-work was ever seen, yet the task must show as running.
    let fake = FakeHarness::scripted(vec![working_turn()]);
    let (e, tid) = running_task(fake.clone()).await;
    let (st, _) = e
        .post(&format!("/api/tasks/{tid}/interrupt"), json!({}))
        .await;
    assert_eq!(st, 200);
    wait_for("idle after interrupt", || async {
        e.task(&tid).await["agent_state"] == "idle"
    })
    .await;

    fake.emit(HarnessEvent::ToolUse {
        id: "toolu_sleep".into(),
        name: "Bash".into(),
        input: json!({"command": "sleep 30"}),
        parent: None,
    });
    wait_for("running again", || async {
        e.task(&tid).await["agent_state"] == "running"
    })
    .await;
    // Ends once with the next result.
    fake.end_turns();
    wait_for("idle at the real end", || async {
        e.task(&tid).await["agent_state"] == "idle"
    })
    .await;
}

#[tokio::test]
async fn text_and_thinking_after_a_turn_end_resume_running() {
    for ev in [
        HarnessEvent::AssistantText {
            delta: "more".into(),
        },
        HarnessEvent::Thinking {
            delta: "hmm".into(),
        },
    ] {
        let fake = FakeHarness::scripted(vec![working_turn()]);
        let (e, tid) = running_task(fake.clone()).await;
        fake.end_turns();
        wait_for("idle", || async {
            e.task(&tid).await["agent_state"] == "idle"
        })
        .await;
        fake.emit(ev);
        wait_for("running again", || async {
            e.task(&tid).await["agent_state"] == "running"
        })
        .await;
        fake.end_turns();
        wait_for("idle again", || async {
            e.task(&tid).await["agent_state"] == "idle"
        })
        .await;
    }
}

#[tokio::test]
async fn output_after_a_turn_with_background_work_still_resumes_running() {
    use orochi_core::{SubWorkEvent as W, SubWorkKind};
    let fake = FakeHarness::scripted(vec![vec![
        HarnessEvent::ToolUse {
            id: "toolu_bg".into(),
            name: "Bash".into(),
            input: json!({"command": "sleep 20", "run_in_background": true}),
            parent: None,
        },
        HarnessEvent::SubWork(W::Started {
            id: "toolu_bg".into(),
            kind: SubWorkKind::Background,
            label: "sleep".into(),
            detail: None,
            backgrounded: true,
        }),
        HarnessEvent::TurnEnd {
            stop_reason: "end_turn".into(),
            usage: orochi_core::Usage::default(),
        },
    ]]);
    let probe = fake.clone();
    let e = setup_with(fake, 2).await;
    let r = e.add_repo().await;
    let t = e.new_task(r["repo"]["id"].as_str().unwrap(), "go").await;
    let tid = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&tid, 1).await;
    probe.emit(HarnessEvent::AssistantText {
        delta: "bg done".into(),
    });
    wait_for("running again", || async {
        e.task(&tid).await["agent_state"] == "running"
    })
    .await;
    probe.end_turns();
    wait_for("idle", || async {
        e.task(&tid).await["agent_state"] == "idle"
    })
    .await;
}

impl Env {
    async fn upload(&self, tid: &str, ct: &str, bytes: Vec<u8>) -> (u16, Value) {
        self.upload_named(tid, ct, None, bytes).await
    }

    async fn upload_named(
        &self,
        tid: &str,
        ct: &str,
        name: Option<&str>,
        bytes: Vec<u8>,
    ) -> (u16, Value) {
        let mut url =
            reqwest::Url::parse(&format!("{}/api/tasks/{tid}/attachments", self.base)).unwrap();
        if let Some(n) = name {
            url.query_pairs_mut().append_pair("name", n);
        }
        let r = self
            .http
            .post(url)
            .bearer_auth(TOKEN)
            .header("content-type", ct)
            .body(bytes)
            .send()
            .await
            .unwrap();
        let st = r.status().as_u16();
        (st, r.json().await.unwrap_or(Value::Null))
    }
}

#[tokio::test]
async fn a_task_holds_only_so_many_bytes_of_attachments() {
    let fake = FakeHarness::scripted(vec![working_turn()]);
    let (e, tid) = running_task(fake.clone()).await;
    let dir = e.state.info.data_dir.join("attachments").join(&tid);
    std::fs::create_dir_all(&dir).unwrap();
    // Sparse: its length counts, the disk does not fill.
    std::fs::File::create(dir.join("earlier.bin"))
        .unwrap()
        .set_len(2 * 1024 * 1024 * 1024)
        .unwrap();
    let (st, v) = e.upload(&tid, "text/plain", b"one more".to_vec()).await;
    assert_eq!(st, 409, "{v}");
    assert!(v.to_string().contains("2 GB per task"), "{v}");
}

#[tokio::test]
async fn attachments_upload_serve_and_deliver_in_order() {
    let fake = FakeHarness::scripted(vec![working_turn()]);
    let (e, tid) = running_task(fake.clone()).await;
    let png: Vec<u8> = vec![0x89, b'P', b'N', b'G', 1, 2, 3];

    // Validation.
    let (st, _) = e.upload(&tid, "text/plain", vec![]).await;
    assert_eq!(st, 400);
    let (st, _) = e
        .upload(&tid, "image/png", vec![0u8; 10 * 1024 * 1024 + 1])
        .await;
    assert!(st == 400 || st == 413, "{st}");
    let (st, _) = e.upload("nope", "image/png", png.clone()).await;
    assert_eq!(st, 404);
    // The route needs the bearer token.
    let r = e
        .http
        .post(format!("{}/api/tasks/{tid}/attachments", e.base))
        .header("content-type", "image/png")
        .body(png.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 401);

    // Upload two, serve one back.
    let (st, a1) = e.upload(&tid, "image/png", png.clone()).await;
    assert_eq!(st, 200, "{a1}");
    assert_eq!(a1["media_type"], "image/png");
    assert_eq!(a1["size"], 7);
    let (st, a2) = e.upload(&tid, "image/jpeg", vec![0xff, 0xd8, 0xff]).await;
    assert_eq!(st, 200, "{a2}");
    let id1 = a1["id"].as_str().unwrap().to_string();
    let id2 = a2["id"].as_str().unwrap().to_string();
    let r = e
        .http
        .get(format!("{}/api/tasks/{tid}/attachments/{id1}", e.base))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    assert_eq!(r.headers()["content-type"], "image/png");
    assert_eq!(r.bytes().await.unwrap().to_vec(), png);
    let (st, _) = e.get(&format!("/api/tasks/{tid}/attachments/NOPE")).await;
    assert_eq!(st, 404);

    // Unknown ids are rejected; empty text without attachments too.
    let msgs = format!("/api/tasks/{tid}/messages");
    let (st, _) = e
        .post(&msgs, json!({"text": "x", "attachments": ["bogus"]}))
        .await;
    assert_eq!(st, 400);
    let (st, _) = e.post(&msgs, json!({"text": ""})).await;
    assert_eq!(st, 400);

    // Sent mid-turn: held (text may be empty).
    let (st, m1) = e
        .post(&msgs, json!({"text": "", "attachments": [id1]}))
        .await;
    assert_eq!(st, 202, "{m1}");
    assert_eq!(m1["queued"], true);
    assert_eq!(
        m1["entry"]["attachments"],
        json!([{"id": id1, "media_type": "image/png", "size": 7}])
    );
    assert_eq!(m1["entry"]["attachments"][0].get("name"), None);
    let (_, m2) = e
        .post(&msgs, json!({"text": "see these", "attachments": [id2]}))
        .await;
    let seq2 = m2["entry"]["seq"].as_u64().unwrap();
    // Withdraw returns the attachments.
    let (st, w) = e.req("DELETE", &format!("{msgs}/{seq2}"), None).await;
    assert_eq!(st, 200, "{w}");
    assert_eq!(w["restored"][0]["attachments"][0]["id"], json!(id2));
    let (_, m3) = e
        .post(&msgs, json!({"text": "again", "attachments": [id2]}))
        .await;
    assert_eq!(m3["queued"], true);

    // The turn ends: both held messages go out as one turn with their images in order.
    fake.end_turns();
    wait_for("queued delivered", || async { fake.sent().len() == 2 }).await;
    assert_eq!(fake.sent()[1], "again");
    let atts = fake.sent_attachments();
    assert!(atts[0].is_empty());
    let types: Vec<&str> = atts[1].iter().map(|a| a.media_type.as_str()).collect();
    assert_eq!(types, vec!["image/png", "image/jpeg"]);
    assert_eq!(std::fs::read(&atts[1][0].path).unwrap(), png);
    assert!(atts[1][0]
        .path
        .starts_with(e.state.info.data_dir.join("attachments")));
    let users = transcript_users(&e, &tid).await;
    assert_eq!(
        users.iter().filter(|u| u["attachments"].is_array()).count(),
        3
    );
}

#[tokio::test]
async fn file_attachments_are_named_served_safely_and_sent_by_path() {
    let fake = FakeHarness::scripted(vec![working_turn()]);
    let (e, tid) = running_task(fake.clone()).await;
    let pdf = b"%PDF-1.4 hello".to_vec();

    // Any type; the name is sanitized and the type guessed from it when missing.
    let (st, a) = e
        .upload_named(&tid, "application/pdf", Some("../My Spec.pdf"), pdf.clone())
        .await;
    assert_eq!(st, 200, "{a}");
    assert_eq!(a["media_type"], "application/pdf");
    assert_eq!(a["name"], "My Spec.pdf");
    let (st, md) = e
        .upload_named(&tid, "", Some("notes.md"), b"# hi".to_vec())
        .await;
    assert_eq!(st, 200, "{md}");
    assert_eq!(md["media_type"], "text/markdown");
    let (st, html) = e
        .upload_named(
            &tid,
            "text/html",
            Some("x.html"),
            b"<script>1</script>".to_vec(),
        )
        .await;
    assert_eq!(st, 200, "{html}");
    // Files may be bigger than the image limit.
    let (st, big) = e
        .upload_named(&tid, "", Some("big.bin"), vec![1u8; 11 * 1024 * 1024])
        .await;
    assert_eq!(st, 200, "{big}");
    assert_eq!(big["media_type"], "application/octet-stream");

    // Served sandboxed; PDFs inline, other files as downloads.
    let get = |id: String| {
        let e = &e;
        let tid = tid.clone();
        async move {
            e.http
                .get(format!("{}/api/tasks/{tid}/attachments/{id}", e.base))
                .bearer_auth(TOKEN)
                .send()
                .await
                .unwrap()
        }
    };
    let r = get(a["id"].as_str().unwrap().into()).await;
    assert_eq!(r.headers()["content-type"], "application/pdf");
    assert_eq!(r.headers()["content-security-policy"], "sandbox");
    assert_eq!(
        r.headers()["content-disposition"],
        "inline; filename=\"My Spec.pdf\""
    );
    assert_eq!(r.bytes().await.unwrap().to_vec(), pdf);
    let r = get(html["id"].as_str().unwrap().into()).await;
    assert_eq!(
        r.headers()["content-disposition"],
        "attachment; filename=\"x.html\""
    );

    // Delivered with the message as files the harness references by path.
    let msgs = format!("/api/tasks/{tid}/messages");
    fake.end_turns();
    wait_for("idle", || async {
        e.task(&tid).await["agent_state"] == "idle"
    })
    .await;
    let (st, m) = e
        .post(&msgs, json!({"text": "read", "attachments": [a["id"]]}))
        .await;
    assert_eq!(st, 202, "{m}");
    assert_eq!(m["entry"]["attachments"][0]["name"], "My Spec.pdf");
    wait_for("sent", || async { fake.sent().len() == 2 }).await;
    let atts = fake.sent_attachments();
    let f = &atts[1][0];
    assert_eq!(f.media_type, "application/pdf");
    assert!(f.path.ends_with("My Spec.pdf"), "{:?}", f.path);
    assert!(f
        .path
        .starts_with(e.state.info.data_dir.join("attachments").join(&tid)));
    assert_eq!(std::fs::read(&f.path).unwrap(), pdf);
}

#[tokio::test]
async fn a_new_task_starts_with_its_attachments() {
    let e = setup_with(FakeHarness::scripted(vec![working_turn()]), 2).await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let png = vec![0x89, b'P', b'N', b'G'];
    let r = e
        .http
        .post(format!("{}/api/attachments?name=shot.png", e.base))
        .bearer_auth(TOKEN)
        .header("content-type", "image/png")
        .body(png.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let att: Value = r.json().await.unwrap();
    let id = att["id"].as_str().unwrap().to_string();
    let create = |ids: Value| {
        let (e, rid) = (&e, rid.clone());
        async move {
            let body = json!({"repo_id": rid, "prompt": "look", "attachments": ids});
            e.post("/api/tasks", body).await
        }
    };
    // An unknown id creates nothing.
    let (st, _) = create(json!([id, "01NOPE"])).await;
    assert_eq!(st, 400);
    assert_eq!(e.get("/api/tasks").await.1, json!([]));

    let (st, t) = create(json!([id])).await;
    assert_eq!(st, 201, "{t}");
    let tid = t["id"].as_str().unwrap().to_string();
    wait_for("the first message", || async {
        !e.fake.sent_attachments().is_empty()
    })
    .await;
    let sent = e.fake.sent_attachments();
    assert_eq!(sent[0].len(), 1);
    assert_eq!(sent[0][0].media_type, "image/png");
    assert_eq!(std::fs::read(&sent[0][0].path).unwrap(), png);
    let users = transcript_users(&e, &tid).await;
    assert_eq!(users[0]["attachments"], json!([att]));
    let (st, _) = e.get(&format!("/api/tasks/{tid}/attachments/{id}")).await;
    assert_eq!(st, 200);
    // Taken: not there for another task.
    assert_eq!(create(json!([id])).await.0, 400);
}

#[tokio::test]
async fn attachments_of_long_archived_tasks_are_pruned() {
    let fake = FakeHarness::scripted(vec![working_turn()]);
    let (e, tid) = running_task(fake.clone()).await;
    let (st, a) = e
        .upload_named(&tid, "application/pdf", Some("a.pdf"), b"%PDF".to_vec())
        .await;
    assert_eq!(st, 200, "{a}");
    let dir = e.state.info.data_dir.join("attachments").join(&tid);
    assert!(dir.is_dir());
    let id = orochi_core::TaskId(tid.clone());
    let archive = |days: i64| {
        let e = &e;
        let id = id.clone();
        async move {
            let at = orochi_core::now() - chrono::Duration::days(days);
            e.store
                .update_task(
                    &id,
                    &orochi_store::TaskPatch {
                        done_at: Some(Some(at)),
                        archived_at: Some(Some(at)),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
        }
    };
    // Not archived, or archived recently: kept (default retention is 30 days).
    assert_eq!(e.state.prune_archived_attachments().await, 0);
    archive(29).await;
    assert_eq!(e.state.prune_archived_attachments().await, 0);
    assert!(dir.is_dir());
    // Unarchiving resets the clock: nothing is pruned while it is not archived.
    archive(31).await;
    e.state.unarchive_task(&id).await.unwrap();
    assert_eq!(e.state.prune_archived_attachments().await, 0);
    assert!(dir.is_dir());
    archive(31).await;
    assert_eq!(e.state.prune_archived_attachments().await, 1);
    assert!(!dir.exists());
    // The transcript still names it; the file is gone.
    let (st, _) = e
        .get(&format!(
            "/api/tasks/{tid}/attachments/{}",
            a["id"].as_str().unwrap()
        ))
        .await;
    assert_eq!(st, 404);
    assert_eq!(e.state.prune_archived_attachments().await, 0);
}

/// Give `tid`'s session a Claude-style id and a temp directory with a file of `size` bytes.
async fn session_tmp(e: &Env, tid: &str, sid: &str, size: usize) -> PathBuf {
    let root = e.state.info.data_dir.join("claude-tmp");
    *e.state.agent_tmp_root.lock().unwrap() = Some(root.clone());
    let id = TaskId(tid.to_string());
    let s = e.store.latest_session_for_task(&id).await.unwrap().unwrap();
    e.store.set_harness_session_id(&s.id, sid).await.unwrap();
    let dir = root.join("-proj").join(sid);
    std::fs::create_dir_all(dir.join("scratchpad")).unwrap();
    std::fs::write(dir.join("scratchpad/big"), vec![1u8; size]).unwrap();
    dir
}

#[tokio::test]
async fn session_temp_dirs_of_archived_tasks_are_pruned() {
    let (e, tid) = running_task(FakeHarness::scripted(vec![working_turn()])).await;
    let id = TaskId(tid.clone());
    let dir = session_tmp(&e, &tid, "aaaaaaaa-0000-4000-8000-000000000001", 10).await;
    // A session orochi does not know is never touched.
    let foreign = dir.with_file_name("cccccccc-0000-4000-8000-000000000003");
    std::fs::create_dir(&foreign).unwrap();
    // The directory was just written, so the sweeps run "days from now".
    let sweep = |days: i64| {
        e.state
            .prune_agent_tmp(orochi_core::now() + chrono::Duration::days(days))
    };
    let archive = |days: Option<i64>| {
        let (e, id) = (&e, &id);
        async move {
            let at = Some(days.map(|d| orochi_core::now() + chrono::Duration::days(d)));
            let patch = orochi_store::TaskPatch {
                done_at: at,
                archived_at: at,
                ..Default::default()
            };
            e.store.update_task(id, &patch).await.unwrap();
        }
    };
    // Not archived: kept, however old.
    assert_eq!(sweep(100).await, 0);
    // Archived within the retention (3 days).
    archive(Some(0)).await;
    assert_eq!(sweep(2).await, 0);
    // Archived long ago, but the directory changed within it.
    archive(Some(-10)).await;
    assert_eq!(sweep(2).await, 0);
    // Unarchived again.
    archive(None).await;
    assert_eq!(sweep(100).await, 0);
    assert!(dir.join("scratchpad/big").exists());
    archive(Some(0)).await;
    assert_eq!(sweep(4).await, 1);
    assert!(!dir.exists() && foreign.exists());

    // A deleted task's directory goes after the same time, not at once.
    let dir = session_tmp(&e, &tid, "aaaaaaaa-0000-4000-8000-000000000001", 10).await;
    e.state.delete_task(&id, false).await.unwrap();
    assert_eq!(sweep(2).await, 0);
    assert!(dir.exists());
    assert_eq!(sweep(4).await, 1);
    assert!(!dir.exists() && foreign.exists());
}

#[tokio::test]
async fn an_agent_is_asked_to_tidy_a_large_temp_dir() {
    // Empty scripts hold the turn open, also once the request is steered into it: the agent is
    // at work until the test ends the turn.
    let (e, tid) = running_task(FakeHarness::scripted(vec![vec![], vec![]])).await;
    let sid = "aaaaaaaa-0000-4000-8000-000000000001";
    let asked = || async {
        transcript_users(&e, &tid)
            .await
            .iter()
            .filter(|u| u["notice"] == "temp_dir_large")
            .count()
    };
    let dir = session_tmp(&e, &tid, sid, 100_000).await;
    e.state.nudge_large_agent_tmp(0).await;
    e.state.nudge_large_agent_tmp(1_000_000).await;
    assert_eq!(asked().await, 0);
    e.state.nudge_large_agent_tmp(50_000).await;
    assert_eq!(asked().await, 1);
    let last = e.fake.sent().last().unwrap().clone();
    assert!(last.contains(dir.to_str().unwrap()), "{last}");
    // Not again until it doubled.
    e.state.nudge_large_agent_tmp(50_000).await;
    assert_eq!(asked().await, 1);
    // At rest, the request waits for the next message instead of starting a turn.
    e.fake.emit(HarnessEvent::TurnEnd {
        stop_reason: "end_turn".into(),
        usage: Default::default(),
    });
    wait_for("the turn to end", || async {
        e.task(&tid).await["agent_state"] != "running"
    })
    .await;
    session_tmp(&e, &tid, sid, 300_000).await;
    e.state.nudge_large_agent_tmp(50_000).await;
    assert_eq!(asked().await, 1);
    // A second one replaces it.
    session_tmp(&e, &tid, sid, 900_000).await;
    e.state.nudge_large_agent_tmp(50_000).await;
    assert_eq!(e.state.parent_hints_for_test(&TaskId(tid.clone())).await, 1);
    assert!(dir.exists());
}

#[tokio::test]
async fn pasted_spans_are_kept_normalized_and_text_is_sent_whole() {
    let fake = FakeHarness::scripted(vec![working_turn()]);
    let (e, tid) = running_task(fake.clone()).await;
    let msgs = format!("/api/tasks/{tid}/messages");
    // "é\nlog\nwhy" is 9 chars; spans are in chars, not bytes. Overlapping / out of range /
    // empty spans are dropped.
    let (st, m) = e
        .post(
            &msgs,
            json!({"text": "é\nlog\nwhy", "pasted": [
                {"start": 2, "len": 4}, {"start": 3, "len": 1}, {"start": 8, "len": 5},
                {"start": 0, "len": 0}
            ]}),
        )
        .await;
    assert_eq!(st, 202, "{m}");
    assert_eq!(m["entry"]["pasted"], json!([{"start": 2, "len": 4}]));
    let (_, m2) = e.post(&msgs, json!({"text": "plain"})).await;
    assert!(m2["entry"].get("pasted").is_none());
    fake.end_turns();
    wait_for("sent", || async { fake.sent().len() == 2 }).await;
    assert_eq!(fake.sent()[1], "é\nlog\nwhy\n\nplain");
}

#[tokio::test]
async fn premature_status_line_is_hidden_and_not_applied() {
    use orochi_core::Usage;
    // The agent writes a status line, then keeps working (a tool call, then a final text).
    let fake = FakeHarness::scripted(vec![vec![
        HarnessEvent::AssistantText {
            delta: "Pushed; checking CI.\norochi_status: waiting \u{2014} CI running\n".into(),
        },
        HarnessEvent::ToolUse {
            id: "toolu_1".into(),
            name: "Bash".into(),
            input: json!({"command": "gh pr checks"}),
            parent: None,
        },
        HarnessEvent::ToolResult {
            id: "toolu_1".into(),
            ok: true,
            summary: "pass".into(),
            parent: None,
        },
        HarnessEvent::AssistantText {
            delta: "CI is green.".into(),
        },
        HarnessEvent::TurnEnd {
            stop_reason: "end_turn".into(),
            usage: Usage::default(),
        },
    ]]);
    let e = setup_with(fake, 1).await;
    let repo = e.add_repo().await;
    let t = e
        .new_task(repo["repo"]["id"].as_str().unwrap(), "hello")
        .await;
    let tid = t["id"].as_str().unwrap();
    let v = e.wait_turns(tid, 1).await;
    assert!(v.get("agent_status").is_none(), "{v}");
    let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
    let texts: Vec<&str> = tr["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| x["type"] == "assistant_text")
        .map(|x| x["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts, vec!["Pushed; checking CI.", "CI is green."]);
}

#[tokio::test]
async fn comments_sent_mid_turn_steer_the_running_turn() {
    let fake = FakeHarness::scripted(vec![working_turn()]);
    let (e, tid) = running_task(fake.clone()).await;
    let base = format!("/api/tasks/{tid}/comments");
    let anchor = json!({"snapshot": "abc1234", "turn": 0, "path": "a.txt", "start_line": 1, "end_line": 1, "side": "new"});
    let (st, c) = e
        .post(
            &base,
            json!({"anchor": anchor, "quote": ["x"], "body": "rename this"}),
        )
        .await;
    assert_eq!(st, 201, "{c}");
    let (st, r) = e.post(&format!("{base}/send"), json!({})).await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(r["queued"], false);
    assert_eq!(r["entry"]["steered"], true);
    // Written to the agent right away, not held for the turn end.
    assert_eq!(fake.sent().len(), 2);
    assert!(fake.sent()[1].contains("rename this"));
}

#[tokio::test]
async fn done_turn_status_follows_the_slot() {
    use orochi_core::Usage;
    let done_turn = |text: &str| {
        vec![
            HarnessEvent::AssistantText {
                delta: format!("{text}\norochi-status: done\n"),
            },
            HarnessEvent::TurnEnd {
                stop_reason: "end_turn".into(),
                usage: Usage::default(),
            },
        ]
    };
    let fake = FakeHarness::scripted(vec![
        done_turn("answered"),
        done_turn("edited"),
        done_turn("committed"),
        done_turn("pushed"),
        done_turn("pr opened"),
        done_turn("pr found"),
        done_turn("pr set"),
    ]);
    let e = setup_with(fake, 1).await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let t = e.new_task(&rid, "work").await;
    let tid = t["id"].as_str().unwrap().to_string();
    let v = e.wait_turns(&tid, 1).await;
    // No changes at all (an answer): plain "ready for review".
    assert_eq!(v["agent_status"], "done");
    assert_eq!(v["status"], "ready", "{v}");
    let slot = e.slot_path(&rid, &v).await;
    let branch = v["branch"].as_str().unwrap().to_string();

    let next = |n: u64, text: &'static str| {
        let (e, tid) = (&e, tid.clone());
        async move {
            let (st, _) = e
                .post(&format!("/api/tasks/{tid}/messages"), json!({"text": text}))
                .await;
            assert_eq!(st, 202);
            e.wait_turns(&tid, n).await
        }
    };

    // An uncommitted file.
    std::fs::write(slot.join("a.txt"), "work").unwrap();
    let v = next(2, "go").await;
    assert_eq!(v["agent_status"], "done");
    assert_eq!(v["status"], "unpushed", "{v}");

    // Committed but not pushed.
    git(&slot, &["add", "-A"]);
    git(&slot, &["commit", "-q", "-m", "work"]);
    let v = next(3, "go").await;
    assert_eq!(v["status"], "unpushed", "{v}");

    // Pushed, no PR, ahead of main.
    git(&slot, &["push", "-q", "origin", &branch]);
    let v = next(4, "go").await;
    assert_eq!(v["status"], "no_pr", "{v}");

    // A PR URL of another repo in the agent's output is ignored.
    e.store
        .append_transcript(
            &TaskId(tid.clone()),
            None,
            orochi_core::TranscriptKind::ToolResult {
                tool_use_id: "t1".into(),
                ok: true,
                summary: "https://github.com/someone/else/pull/99".into(),
                parent_tool_use_id: None,
            },
        )
        .await
        .unwrap();
    let v = next(5, "go").await;
    assert_eq!(v["status"], "no_pr", "{v}");
    assert!(v.get("pr_number").is_none_or(|p| p.is_null()), "{v}");

    // The agent opened the PR itself: found in its tool output, linked, "waiting on review".
    let full = repo["repo"]["full_name"].as_str().unwrap().to_string();
    e.store
        .append_transcript(
            &TaskId(tid.clone()),
            None,
            orochi_core::TranscriptKind::ToolResult {
                tool_use_id: "t2".into(),
                ok: true,
                summary: format!("https://github.com/{}/pull/481\n", full.to_uppercase()),
                parent_tool_use_id: None,
            },
        )
        .await
        .unwrap();
    let v = next(6, "go").await;
    assert_eq!(v["agent_status"], "done");
    assert_eq!(v["pr_number"], 481, "{v}");
    assert_eq!(v["status"], "in_review", "{v}");

    // With a PR number already set the work is waiting on review too.
    e.store
        .update_task(
            &orochi_core::TaskId(tid.clone()),
            &orochi_store::TaskPatch {
                pr: Some(Some(7.into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let v = next(7, "go").await;
    assert_eq!(v["status"], "in_review", "{v}");
    assert_eq!(v["pr_number"], 7, "{v}");
}

/// A synced open PR whose head is the task's branch is found without any transcript hint.
#[tokio::test]
async fn done_turn_detects_a_synced_pr_by_branch() {
    use orochi_core::Usage;
    let turn = |text: &str| {
        vec![
            HarnessEvent::AssistantText {
                delta: format!("{text}\norochi-status: done\n"),
            },
            HarnessEvent::TurnEnd {
                stop_reason: "end_turn".into(),
                usage: Usage::default(),
            },
        ]
    };
    let e = setup_with(FakeHarness::scripted(vec![turn("a"), turn("b")]), 1).await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let full = repo["repo"]["full_name"].as_str().unwrap().to_string();
    let (owner, name) = full.split_once('/').unwrap();
    let t = e.new_task(&rid, "work").await;
    let tid = t["id"].as_str().unwrap().to_string();
    let v = e.wait_turns(&tid, 1).await;
    let slot = e.slot_path(&rid, &v).await;
    let branch = v["branch"].as_str().unwrap().to_string();
    std::fs::write(slot.join("a.txt"), "work").unwrap();
    git(&slot, &["add", "-A"]);
    git(&slot, &["commit", "-q", "-m", "work"]);
    git(&slot, &["push", "-q", "origin", &branch]);
    let now = orochi_core::now();
    let pr = orochi_core::PullRequest {
        forge: "github".into(),
        owner: owner.to_ascii_uppercase(),
        repo: name.to_string(),
        number: 55,
        title: "t".into(),
        author: "me".into(),
        my_role: orochi_core::PrRole::Author,
        state: orochi_core::PrState::Open,
        draft: false,
        review_state: orochi_core::ReviewDecision::None,
        ci_state: orochi_core::CiState::None,
        review_requested: false,
        requested_teams: vec![],
        html_url: String::new(),
        head_sha: "abc".into(),
        head_ref: branch.clone(),
        base_ref: "main".into(),
        last_activity: now,
        attention_since: None,
        last_seen: None,
        snoozed_until: None,
        snooze_until_activity: false,
        watch_until: None,
        watch_reason: None,
    };
    e.store
        .upsert_pr_from_poll(
            &orochi_store::PrRow {
                pr,
                detail: json!({}),
            },
            false,
        )
        .await
        .unwrap();
    let (st, _) = e
        .post(&format!("/api/tasks/{tid}/messages"), json!({"text": "go"}))
        .await;
    assert_eq!(st, 202);
    let v = e.wait_turns(&tid, 2).await;
    assert_eq!(v["pr_number"], 55, "{v}");
    assert_eq!(v["status"], "in_review", "{v}");
}

/// The linked PR follows the branch checked out in the task's worktree; every branch (and
/// its PR) is listed by `GET /api/tasks/:id/branches`.
#[tokio::test]
async fn linked_pr_follows_the_worktree_branch() {
    use orochi_core::Usage;
    let turn = || {
        vec![
            HarnessEvent::AssistantText {
                delta: "ok\norochi-status: waiting — on review\n".into(),
            },
            HarnessEvent::TurnEnd {
                stop_reason: "end_turn".into(),
                usage: Usage::default(),
            },
        ]
    };
    let e = setup_with(
        FakeHarness::scripted(vec![turn(), turn(), turn(), turn()]),
        1,
    )
    .await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let full = repo["repo"]["full_name"].as_str().unwrap().to_string();
    let (owner, name) = full.split_once('/').unwrap();
    let t = e.new_task(&rid, "work").await;
    let tid = t["id"].as_str().unwrap().to_string();
    let v = e.wait_turns(&tid, 1).await;
    let slot = e.slot_path(&rid, &v).await;
    let first = v["branch"].as_str().unwrap().to_string();
    let pr = |number: u64, head: &str, state: orochi_core::PrState| orochi_store::PrRow {
        pr: orochi_core::PullRequest {
            forge: "github".into(),
            owner: owner.to_string(),
            repo: name.to_string(),
            number,
            title: format!("PR {number}"),
            author: "me".into(),
            my_role: orochi_core::PrRole::Author,
            state,
            draft: false,
            review_state: orochi_core::ReviewDecision::None,
            ci_state: orochi_core::CiState::None,
            review_requested: false,
            requested_teams: vec![],
            html_url: format!("https://example.test/{full}/pull/{number}"),
            head_sha: "abc".into(),
            head_ref: head.to_string(),
            base_ref: "main".into(),
            last_activity: orochi_core::now(),
            attention_since: None,
            last_seen: None,
            snoozed_until: None,
            snooze_until_activity: false,
            watch_until: None,
            watch_reason: None,
        },
        detail: json!({}),
    };
    let next = |n: u64| {
        let (e, tid) = (&e, tid.clone());
        async move {
            let (st, _) = e
                .post(&format!("/api/tasks/{tid}/messages"), json!({"text": "go"}))
                .await;
            assert_eq!(st, 202);
            e.wait_turns(&tid, n).await
        }
    };
    // The first branch's PR (merged meanwhile) is linked.
    e.store
        .upsert_pr_from_poll(&pr(55, &first, orochi_core::PrState::Merged), false)
        .await
        .unwrap();
    let v = next(2).await;
    assert_eq!(v["pr_number"], 55, "{v}");

    // The agent switched to another branch that has an open PR: relinked, branch followed.
    git(&slot, &["switch", "-q", "-c", "second"]);
    e.store
        .upsert_pr_from_poll(&pr(56, "second", orochi_core::PrState::Open), false)
        .await
        .unwrap();
    let v = next(3).await;
    assert_eq!(v["pr_number"], 56, "{v}");
    assert_eq!(v["branch"], "second", "{v}");
    let (_, pr56) = e.get(&format!("/api/prs/github/{owner}/{name}/56")).await;
    assert_eq!(pr56["task_ids"], json!([tid]), "{pr56}");

    // A third branch with no PR yet: the old link goes (it stays in the related list).
    git(&slot, &["switch", "-q", "-c", "third"]);
    let v = next(4).await;
    assert!(v.get("pr_number").is_none_or(|p| p.is_null()), "{v}");
    let (st, list) = e.get(&format!("/api/tasks/{tid}/branches")).await;
    assert_eq!(st, 200, "{list}");
    let rows: Vec<(String, Value, bool)> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["branch"].as_str().unwrap().to_string(),
                r["pr_number"].clone(),
                r["current"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            ("third".to_string(), Value::Null, true),
            ("second".to_string(), json!(56), false),
            (first.clone(), json!(55), false),
        ],
        "{list}"
    );
    assert_eq!(list[1]["pr"]["state"], "open", "{list}");
    assert_eq!(list[2]["pr"]["state"], "merged", "{list}");
}

// ---- background repo clone ----

async fn repo_json(e: &Env, id: &str) -> Option<Value> {
    let (_, list) = e.get("/api/repos").await;
    list.as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == id)
        .cloned()
}

async fn wait_clone_state(e: &Env, id: &str, want: Option<&str>) -> Value {
    for _ in 0..300 {
        if let Some(r) = repo_json(e, id).await {
            if r["clone"]["state"].as_str() == want {
                return r;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for clone state {want:?} of {id}");
}

#[tokio::test]
async fn empty_remote_is_added_and_takes_a_task() {
    let mut e = setup().await;
    e.remote = e._tmp.path().join("origin").join("empty");
    std::fs::create_dir_all(&e.remote).unwrap();
    git(&e.remote, &["init", "-q", "--bare", "-b", "main"]);
    let v = e.add_repo().await;
    assert_eq!(v["repo"]["default_branch"], "main");
    assert_eq!(v["slots"].as_array().unwrap().len(), 2);
    let t = e
        .new_task(v["repo"]["id"].as_str().unwrap(), "start the project")
        .await;
    let id = t["id"].as_str().unwrap();
    wait_for("the session", || async { !e.fake.specs().is_empty() }).await;
    let prompt = e.fake.specs().remove(0).append_system_prompt.unwrap();
    assert!(prompt.contains("`git push origin main`"), "{prompt}");
    let slot = e.fake.specs().remove(0).cwd;
    std::fs::write(slot.join("a.txt"), "a\n").unwrap();
    let (st, d) = e.get(&format!("/api/tasks/{id}/diff")).await;
    assert_eq!(st, 200, "{d}");
    assert!(d.to_string().contains("a.txt"), "{d}");
}

#[tokio::test]
async fn repo_add_clones_in_the_background() {
    let e = setup().await;
    let mut rx = e.state.bus.subscribe();
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *e.state.clone_gate.lock().unwrap() = Some(gate.clone());
    let (st, v) = e
        .post(
            "/api/repos",
            json!({"remote_url": e.remote.display().to_string()}),
        )
        .await;
    assert_eq!(st, 202, "{v}");
    assert_eq!(v["repo"]["clone"]["state"], "cloning");
    assert_eq!(v["slots"].as_array().unwrap().len(), 0);
    let id = v["repo"]["id"].as_str().unwrap().to_string();
    // Still cloning: listed with its state, and a second add conflicts.
    let r = repo_json(&e, &id).await.unwrap();
    assert_eq!(r["clone"]["state"], "cloning");
    let (st, _) = e
        .post(
            "/api/repos",
            json!({"remote_url": e.remote.display().to_string()}),
        )
        .await;
    assert_eq!(st, 409);
    gate.add_permits(1);

    let mut cloning_updated = false;
    let mut progress = false;
    let ready = loop {
        let ev = tokio::time::timeout(Duration::from_secs(30), rx.recv())
            .await
            .expect("clone events")
            .unwrap();
        match ev {
            orochi_core::Event::RepoUpdated { repo } if repo.clone.is_some() => {
                cloning_updated = true
            }
            orochi_core::Event::RepoCloneProgress { clone, .. } => {
                assert_eq!(clone.state, orochi_core::CloneState::Cloning);
                progress = true;
            }
            orochi_core::Event::RepoUpdated { repo } => break repo,
            _ => {}
        }
    };
    assert!(cloning_updated || progress);
    assert!(progress, "no repo_clone_progress event");
    assert_eq!(ready.default_branch, "main");
    assert!(ready.clone.is_none());
    let (_, slots) = e.get(&format!("/api/repos/{id}/slots")).await;
    assert_eq!(slots.as_array().unwrap().len(), 2);
    let r = repo_json(&e, &id).await.unwrap();
    assert!(r.get("clone").is_none(), "{r}");
    // The "Repo ready" notification follows the final repo_updated.
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("repo ready notification")
            .unwrap();
        if let orochi_core::Event::Notification { title, .. } = ev {
            assert!(title.starts_with("Repo ready: "), "{title}");
            break;
        }
    }
}

#[tokio::test]
async fn failed_clone_can_be_retried_and_removed() {
    let e = setup().await;
    let bad = e._tmp.path().join("bogus").join("proj");
    let url = bad.display().to_string();
    let (st, v) = e.post("/api/repos", json!({"remote_url": url})).await;
    assert_eq!(st, 202, "{v}");
    let id = v["repo"]["id"].as_str().unwrap().to_string();
    let r = wait_clone_state(&e, &id, Some("failed")).await;
    assert!(r["clone"]["error"].as_str().unwrap().contains("git"), "{r}");
    let root = PathBuf::from(r["root_path"].as_str().unwrap());
    assert!(!root.join(".bare").exists());

    // A task cannot be created on a failed repo.
    let (st, v) = e
        .post("/api/tasks", json!({"repo_id": id, "prompt": "hello"}))
        .await;
    assert_eq!(st, 400, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("failed"));

    // Retry once the remote exists: same repo id, clones, becomes ready.
    std::fs::create_dir_all(&bad).unwrap();
    git(&bad, &["init", "-q", "-b", "main"]);
    std::fs::write(bad.join("f"), "x").unwrap();
    git(&bad, &["add", "-A"]);
    git(&bad, &["commit", "-q", "-m", "init"]);
    let (st, v) = e.post("/api/repos", json!({"remote_url": url})).await;
    assert_eq!(st, 202, "{v}");
    assert_eq!(v["repo"]["id"], id.as_str());
    assert_eq!(v["repo"]["clone"]["state"], "cloning");
    wait_clone_state(&e, &id, None).await;
    let (_, slots) = e.get(&format!("/api/repos/{id}/slots")).await;
    assert_eq!(slots.as_array().unwrap().len(), 2);

    // A ready repo without tasks can be removed too; its clone stays on disk by default.
    let (st, v) = e.req("DELETE", &format!("/api/repos/{id}"), None).await;
    assert_eq!(st, 204, "{v}");
    assert!(repo_json(&e, &id).await.is_none());
    assert!(root.join(".bare").exists(), "files are kept unless asked");

    // A failed one can (and its partial dir goes away).
    let bad2 = e._tmp.path().join("bogus2").join("proj");
    let (_, v) = e
        .post(
            "/api/repos",
            json!({"remote_url": bad2.display().to_string()}),
        )
        .await;
    let id2 = v["repo"]["id"].as_str().unwrap().to_string();
    let r2 = wait_clone_state(&e, &id2, Some("failed")).await;
    let mut rx = e.state.bus.subscribe();
    let (st, _) = e.req("DELETE", &format!("/api/repos/{id2}"), None).await;
    assert_eq!(st, 204);
    assert!(repo_json(&e, &id2).await.is_none());
    assert!(!PathBuf::from(r2["root_path"].as_str().unwrap()).exists());
    let mut removed = false;
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev, orochi_core::Event::RepoRemoved { ref repo_id } if repo_id.0 == id2) {
            removed = true;
        }
    }
    assert!(removed, "no repo_removed event");
    let (st, _) = e.req("DELETE", &format!("/api/repos/{id2}"), None).await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn removing_a_repo_refuses_live_tasks_and_keeps_files_unless_asked() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let root = PathBuf::from(repo["repo"]["root_path"].as_str().unwrap());
    let done = finished_task(&e, &rid, "finished one", false, false).await;
    let did = done["id"].as_str().unwrap().to_string();
    // A task that is not archived blocks the removal.
    let (st, v) = e.req("DELETE", &format!("/api/repos/{rid}"), None).await;
    assert_eq!(st, 409, "{v}");
    assert!(v.to_string().contains("not archived"), "{v}");
    let (st, _) = e
        .post(&format!("/api/tasks/{did}/archive"), json!({}))
        .await;
    assert_eq!(st, 200);
    // Archived tasks are deleted with the repo only when forced.
    let (st, v) = e.req("DELETE", &format!("/api/repos/{rid}"), None).await;
    assert_eq!(st, 409, "{v}");
    assert!(v.to_string().contains("force"), "{v}");
    // Forced, with delete_files: the archived task and the clone (inside repos_root) go too.
    let (st, _) = e
        .req(
            "DELETE",
            &format!("/api/repos/{rid}?force=true&delete_files=true"),
            None,
        )
        .await;
    assert_eq!(st, 204);
    assert!(repo_json(&e, &rid).await.is_none());
    let (st, _) = e.get(&format!("/api/tasks/{did}")).await;
    assert_eq!(st, 404);
    assert!(!root.exists(), "delete_files removes the clone");
}

#[tokio::test]
async fn task_on_cloning_repo_waits_for_the_clone() {
    let e = setup().await;
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *e.state.clone_gate.lock().unwrap() = Some(gate.clone());
    let (_, v) = e
        .post(
            "/api/repos",
            json!({"remote_url": e.remote.display().to_string()}),
        )
        .await;
    let rid = v["repo"]["id"].as_str().unwrap().to_string();
    let (st, t) = e
        .post("/api/tasks", json!({"repo_id": rid, "prompt": "go"}))
        .await;
    assert_eq!(st, 201, "{t}");
    assert_eq!(t["starting"], "clone");
    let tid = t["id"].as_str().unwrap().to_string();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (_, t) = e.get(&format!("/api/tasks/{tid}")).await;
    assert_eq!(t["starting"], "clone");
    assert!(t["agent_state"].is_null());

    gate.add_permits(1);
    wait_for("task to start after the clone", || async {
        let (_, t) = e.get(&format!("/api/tasks/{tid}")).await;
        t.get("starting").is_none() && !t["agent_state"].is_null()
    })
    .await;
    let (_, t) = e.get(&format!("/api/tasks/{tid}")).await;
    assert_ne!(t["agent_state"], "errored", "{t}");
}

#[tokio::test]
async fn task_waiting_on_a_failed_clone_errors() {
    let e = setup().await;
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *e.state.clone_gate.lock().unwrap() = Some(gate.clone());
    let bad = e._tmp.path().join("bogus").join("proj");
    let (_, v) = e
        .post(
            "/api/repos",
            json!({"remote_url": bad.display().to_string()}),
        )
        .await;
    let rid = v["repo"]["id"].as_str().unwrap().to_string();
    let (st, t) = e
        .post("/api/tasks", json!({"repo_id": rid, "prompt": "go"}))
        .await;
    assert_eq!(st, 201, "{t}");
    let tid = t["id"].as_str().unwrap().to_string();
    gate.add_permits(1);
    wait_for("task to error", || async {
        let (_, t) = e.get(&format!("/api/tasks/{tid}")).await;
        t["agent_state"] == "errored"
    })
    .await;
    let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
    assert!(tr.to_string().contains("cloning the repo failed"), "{tr}");
}

#[tokio::test]
async fn restart_recovery_restarts_an_interrupted_clone() {
    let e = setup().await;
    let layout =
        orochi_git::plan_repo(&e.remote.display().to_string(), &e.config.repos_root).unwrap();
    // A row left `cloning` by a previous daemon, with a partial directory on disk.
    let repo = orochi_core::Repo {
        id: orochi_core::RepoId::new(),
        name: layout.name.clone(),
        full_name: Some(layout.full_name.clone()),
        root_path: layout.root_path.clone(),
        bare_path: layout.bare_path.clone(),
        remote_url: e.remote.display().to_string(),
        default_branch: String::new(),
        forge_id: None,
        pool_size: 2,
        created_at: orochi_core::now(),
        clone: Some(orochi_core::RepoClone {
            state: orochi_core::CloneState::Cloning,
            phase: None,
            message: None,
            percent: None,
            error: None,
            started_at: orochi_core::now(),
        }),
    };
    e.store.insert_repo(&repo).await.unwrap();
    std::fs::create_dir_all(layout.bare_path.join("objects")).unwrap();
    std::fs::write(layout.bare_path.join("junk"), "partial").unwrap();
    std::fs::create_dir_all(layout.root_path.join("wt/00")).unwrap();
    let id = repo.id.0.clone();

    // It shows as cloning from the database alone, and discover leaves its root alone.
    let r = repo_json(&e, &id).await.unwrap();
    assert_eq!(r["clone"]["state"], "cloning");
    let (_, d) = e.post("/api/repos/discover", json!({})).await;
    assert_eq!(d["imported"].as_array().unwrap().len(), 0);

    e.state.resume_clones().await;
    let r = wait_clone_state(&e, &id, None).await;
    assert_eq!(r["default_branch"], "main");
    assert!(!layout.bare_path.join("junk").exists());
    let (_, slots) = e.get(&format!("/api/repos/{id}/slots")).await;
    assert_eq!(slots.as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn turn_records_prompt_and_stats() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let t = e.new_task(&rid, "Fix it\nmore").await;
    let tid = t["id"].as_str().unwrap().to_string();
    let v = e.wait_turns(&tid, 1).await;
    let slot = e.slot_path(&rid, &v).await;
    std::fs::write(slot.join("a.txt"), "1\n2\n").unwrap();
    let (st, _) = e
        .post(
            &format!("/api/tasks/{tid}/messages"),
            json!({"text": "  go on please  \nsecond line"}),
        )
        .await;
    assert_eq!(st, 202);
    e.wait_turns(&tid, 2).await;
    let (_, turns) = e.get(&format!("/api/tasks/{tid}/turns")).await;
    assert_eq!(turns[0]["prompt"], "Fix it");
    assert_eq!(
        turns[0]["stats"],
        json!({"files":0,"additions":0,"deletions":0})
    );
    assert_eq!(turns[1]["prompt"], "go on please");
    assert_eq!(
        turns[1]["stats"],
        json!({"files":1,"additions":2,"deletions":0})
    );
}

#[tokio::test]
async fn diff_head_commit_path_and_commits_endpoint() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let t = e.new_task(&rid, "Do a thing").await;
    let tid = t["id"].as_str().unwrap().to_string();
    let v = e.wait_turns(&tid, 1).await;
    let slot = e.slot_path(&rid, &v).await;
    let base = v["base_commit"].as_str().unwrap().to_string();

    std::fs::write(slot.join("one.txt"), "a\nb\n").unwrap();
    git(&slot, &["add", "-A"]);
    git(&slot, &["commit", "-q", "-m", "first commit\n\nbody"]);
    let c1 = git_out(&slot, &["rev-parse", "HEAD"]);
    std::fs::write(slot.join("two.txt"), "c\n").unwrap();
    std::fs::write(slot.join("one.txt"), "a\n").unwrap();
    git(&slot, &["add", "-A"]);
    git(&slot, &["commit", "-q", "-m", "second commit"]);
    let c2 = git_out(&slot, &["rev-parse", "HEAD"]);
    // uncommitted: one tracked edit + one untracked file
    std::fs::write(slot.join("two.txt"), "c\nd\ne\n").unwrap();
    std::fs::write(slot.join("new.txt"), "n\n").unwrap();

    let (st, c) = e.get(&format!("/api/tasks/{tid}/commits")).await;
    assert_eq!(st, 200, "{c}");
    assert_eq!(c["base_commit"], base.as_str());
    assert_eq!(c["head_commit"], c2.as_str());
    let cs = c["commits"].as_array().unwrap();
    assert_eq!(cs.len(), 2, "{c}");
    assert_eq!(cs[0]["sha"], c1.as_str());
    assert_eq!(cs[0]["short"], &c1[..7]);
    assert_eq!(cs[0]["parent"], base.as_str());
    assert_eq!(cs[0]["subject"], "first commit");
    assert_eq!(cs[0]["author"], "t");
    assert!(cs[0]["committed_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(
        cs[0]["stats"],
        json!({"files":1,"additions":2,"deletions":0})
    );
    assert_eq!(cs[1]["sha"], c2.as_str());
    assert_eq!(cs[1]["parent"], c1.as_str());
    assert_eq!(
        cs[1]["stats"],
        json!({"files":2,"additions":1,"deletions":1})
    );
    assert_eq!(
        c["uncommitted"],
        json!({"files":2,"additions":3,"deletions":0})
    );

    // uncommitted diff
    let (st, d) = e
        .get(&format!("/api/tasks/{tid}/diff?from=head&to=live"))
        .await;
    assert_eq!(st, 200, "{d}");
    assert_eq!(d["from"], "head");
    assert_eq!(d["from_commit"], c2.as_str());
    let mut p = diff_paths(&d);
    p.sort();
    assert_eq!(p, vec!["new.txt".to_string(), "two.txt".to_string()]);
    // path filter: stats cover only the included files
    let (_, d) = e
        .get(&format!(
            "/api/tasks/{tid}/diff?from=head&to=live&path=two.txt&path=nope.txt"
        ))
        .await;
    assert_eq!(diff_paths(&d), vec!["two.txt".to_string()]);
    assert_eq!(d["stats"], json!({"files":1,"additions":2,"deletions":0}));
    // one commit, the second by abbreviated sha
    let (st, d) = e
        .get(&format!(
            "/api/tasks/{tid}/diff?from=commit:{c1}&to=commit:{}",
            &c2[..10]
        ))
        .await;
    assert_eq!(st, 200, "{d}");
    assert_eq!(d["to_commit"], c2.as_str());
    assert_eq!(d["stats"]["files"], 2);
    // bad refs
    let (st, _) = e
        .get(&format!("/api/tasks/{tid}/diff?from=commit:zzzzzzz"))
        .await;
    assert_eq!(st, 400);
    let (st, _) = e
        .get(&format!("/api/tasks/{tid}/diff?from=commit:abc"))
        .await;
    assert_eq!(st, 400);
    let (st, _) = e
        .get(&format!(
            "/api/tasks/{tid}/diff?from=commit:{}",
            "1".repeat(40)
        ))
        .await;
    assert_eq!(st, 404);

    // file at head / at a commit
    let (st, f) = e
        .get(&format!("/api/tasks/{tid}/file?path=two.txt&rev=head"))
        .await;
    assert_eq!(st, 200, "{f}");
    assert_eq!(f["lines"], json!(["c"]));
    let (st, f) = e
        .get(&format!(
            "/api/tasks/{tid}/file?path=one.txt&rev=commit:{c1}"
        ))
        .await;
    assert_eq!(st, 200, "{f}");
    assert_eq!(f["lines"], json!(["a", "b"]));
}

/// A turn that is mid-flight with: a foreground Bash call and a foreground subagent that never
/// got a result, plus a background Bash job whose call already returned its launch ack.
fn busy_turn() -> Vec<HarnessEvent> {
    use orochi_core::{SubWorkEvent as W, SubWorkKind};
    vec![
        HarnessEvent::ToolUse {
            id: "toolu_fg".into(),
            name: "Bash".into(),
            input: json!({"command": "./slow.sh"}),
            parent: None,
        },
        HarnessEvent::ToolUse {
            id: "toolu_agent".into(),
            name: "Agent".into(),
            input: json!({"description": "dig"}),
            parent: None,
        },
        HarnessEvent::SubWork(W::Started {
            id: "toolu_agent".into(),
            kind: SubWorkKind::Subagent,
            label: "dig".into(),
            detail: None,
            backgrounded: false,
        }),
        HarnessEvent::SubWork(W::TaskRef {
            id: "toolu_agent".into(),
            task_ref: "task_agent".into(),
        }),
        HarnessEvent::ToolUse {
            id: "toolu_bg".into(),
            name: "Bash".into(),
            input: json!({"command": "sleep 99", "run_in_background": true}),
            parent: None,
        },
        HarnessEvent::ToolResult {
            id: "toolu_bg".into(),
            ok: true,
            summary: "started in background".into(),
            parent: None,
        },
        HarnessEvent::SubWork(W::Started {
            id: "toolu_bg".into(),
            kind: SubWorkKind::Background,
            label: "sleep".into(),
            detail: Some("sleep 99".into()),
            backgrounded: true,
        }),
        HarnessEvent::SubWork(W::TaskRef {
            id: "toolu_bg".into(),
            task_ref: "task_bg".into(),
        }),
    ]
}

async fn tool_results(e: &Env, tid: &str) -> Vec<Value> {
    let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
    tr["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| x["type"] == "tool_result")
        .cloned()
        .collect()
}

#[tokio::test]
async fn interrupt_closes_open_tool_calls_and_stops_background_jobs() {
    let fake = FakeHarness::scripted(vec![busy_turn()]);
    let (e, tid) = running_task(fake.clone()).await;
    wait_for("bg job tracked", || async {
        e.task(&tid).await["activity"]["background"][0]["status"] == "running"
    })
    .await;
    assert_eq!(
        e.task(&tid).await["activity"]["subagents"][0]["status"],
        "running"
    );

    let (st, i) = e
        .post(&format!("/api/tasks/{tid}/interrupt"), json!({}))
        .await;
    assert_eq!(st, 200, "{i}");
    wait_for("idle after interrupt", || async {
        e.task(&tid).await["agent_state"] == "idle"
    })
    .await;

    // The calls that never got a result are closed; the bg launch ack stays as it was.
    let results = tool_results(&e, &tid).await;
    let closed: Vec<(&str, bool, &str)> = results
        .iter()
        .map(|r| {
            (
                r["tool_use_id"].as_str().unwrap(),
                r["ok"].as_bool().unwrap(),
                r["summary"].as_str().unwrap(),
            )
        })
        .collect();
    assert!(
        closed.contains(&("toolu_fg", false, "interrupted")),
        "{closed:?}"
    );
    assert!(
        closed.contains(&("toolu_agent", false, "interrupted")),
        "{closed:?}"
    );
    assert!(
        closed.contains(&("toolu_bg", true, "started in background")),
        "{closed:?}"
    );
    assert_eq!(closed.len(), 3, "{closed:?}");

    // Foreground subagent stopped; the background job got stop_task and (until claude reports
    // the end) is still listed as running. The internal task id never reaches the wire.
    let a = e.task(&tid).await["activity"].clone();
    assert_eq!(a["subagents"][0]["status"], "stopped");
    assert!(a["subagents"][0]["ended_at"].is_string());
    assert_eq!(a["background"][0]["status"], "running");
    assert!(!a.to_string().contains("task_bg"));
    wait_for("stop_task sent", || async {
        fake.stopped_tasks() == vec!["task_bg".to_string()]
    })
    .await;
}

#[tokio::test]
async fn stop_activity_endpoint() {
    let fake = FakeHarness::scripted(vec![busy_turn()]);
    let (e, tid) = running_task(fake.clone()).await;
    wait_for("bg job tracked", || async {
        e.task(&tid).await["activity"]["background"][0]["status"] == "running"
    })
    .await;
    fake.end_turns();
    wait_for("idle", || async {
        e.task(&tid).await["agent_state"] == "idle"
    })
    .await;

    let url = |id: &str| format!("/api/tasks/{tid}/activity/{id}/stop");
    let (st, _) = e.post(&url("nope"), json!({})).await;
    assert_eq!(st, 404);
    let (st, _) = e
        .post("/api/tasks/nope/activity/toolu_bg/stop", json!({}))
        .await;
    assert_eq!(st, 404);
    // The foreground subagent already ended with the turn.
    let (st, _) = e.post(&url("toolu_agent"), json!({})).await;
    assert_eq!(st, 404);

    fake.set_stop_unsupported(true);
    let (st, b) = e.post(&url("toolu_bg"), json!({})).await;
    assert_eq!(st, 409, "{b}");
    assert!(fake.stopped_tasks().is_empty());

    fake.set_stop_unsupported(false);
    let (st, b) = e.post(&url("toolu_bg"), json!({})).await;
    assert_eq!(st, 200, "{b}");
    assert_eq!(fake.stopped_tasks(), vec!["task_bg".to_string()]);

    // Once claude reports the end, it is no longer running.
    fake.emit(HarnessEvent::SubWork(orochi_core::SubWorkEvent::Ended {
        id: "toolu_bg".into(),
        status: orochi_core::SubWorkStatus::Stopped,
    }));
    wait_for("bg stopped", || async {
        e.task(&tid).await["activity"]["background"][0]["status"] == "stopped"
    })
    .await;
    let (st, _) = e.post(&url("toolu_bg"), json!({})).await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn interrupting_an_idle_task_still_stops_background_jobs() {
    let fake = FakeHarness::scripted(vec![busy_turn()]);
    let (e, tid) = running_task(fake.clone()).await;
    wait_for("bg job tracked", || async {
        e.task(&tid).await["activity"]["background"][0]["status"] == "running"
    })
    .await;
    fake.end_turns();
    wait_for("idle", || async {
        e.task(&tid).await["agent_state"] == "idle"
    })
    .await;
    let (st, _) = e
        .post(&format!("/api/tasks/{tid}/interrupt"), json!({}))
        .await;
    assert_eq!(st, 200);
    wait_for("stop_task sent", || async {
        fake.stopped_tasks() == vec!["task_bg".to_string()]
    })
    .await;
    // No turn was running: no control interrupt sent.
    assert_eq!(fake.interrupts(), 0);
}

// ---- draining (a restart is pending) ----

/// `(text, queued, steered)` of every non-withdrawn user message in the task's transcript.
async fn user_messages(e: &Env, tid: &str) -> Vec<(String, bool, bool)> {
    e.store
        .list_transcript(&TaskId(tid.to_string()), 0, None)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|x| match x.kind {
            TranscriptKind::UserMessage {
                text,
                queued,
                withdrawn: false,
                steered,
                ..
            } => Some((text, queued, steered)),
            _ => None,
        })
        .collect()
}

/// The `notice` tags of a task's user messages, in order (`None` for one a user sent).
async fn notices(e: &Env, tid: &str) -> Vec<Option<orochi_core::Notice>> {
    e.store
        .list_transcript(&TaskId(tid.to_string()), 0, None)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|x| match x.kind {
            TranscriptKind::UserMessage { notice, .. } => Some(notice),
            _ => None,
        })
        .collect()
}

fn running_turn() -> Vec<HarnessEvent> {
    vec![HarnessEvent::AssistantText {
        delta: "working".into(),
    }]
}

fn turn_end() -> HarnessEvent {
    HarnessEvent::TurnEnd {
        stop_reason: "end_turn".into(),
        usage: orochi_core::Usage::default(),
    }
}

#[tokio::test]
async fn drain_endpoints_toggle_and_report() {
    let e = setup().await;
    let (st, v) = e.get("/api/drain").await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["draining"], false);
    assert!(v["since"].is_null());
    assert_eq!(v["running"], 0);
    let (st, v) = e.get("/internal/drain").await;
    assert_eq!((st, &v["draining"]), (200, &json!(false)));

    let (st, v) = e.post("/api/drain", json!({"reason": "make update"})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["draining"], true);
    assert_eq!(v["reason"], "make update");
    let since = v["since"].clone();
    assert!(since.is_string());
    // Idempotent: the first start (and its reason) stays; an empty body is fine.
    let (st, v) = e.req("POST", "/api/drain", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!((&v["since"], &v["reason"]), (&since, &json!("make update")));
    let (_, v) = e.get("/internal/drain").await;
    assert_eq!(v["draining"], true);

    let (st, v) = e.req("DELETE", "/api/drain", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["draining"], false);
    let (_, v) = e.get("/api/drain").await;
    assert_eq!(v["draining"], false);
}

#[tokio::test]
async fn drain_steers_running_turns_only() {
    // Task 1's turn never ends on its own; task 2's does. The steer message consumes the
    // empty third script.
    let fake = FakeHarness::scripted(vec![running_turn(), vec![turn_end()], vec![]]);
    let e = setup_with(fake, 2).await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let t1 = e.new_task(&rid, "busy").await;
    let id1 = t1["id"].as_str().unwrap().to_string();
    wait_for("turn running", || async {
        e.state
            .session_handle(&TaskId(id1.clone()))
            .is_some_and(|h| h.running())
    })
    .await;
    let t2 = e.new_task(&rid, "quick").await;
    let id2 = t2["id"].as_str().unwrap().to_string();
    e.wait_turns(&id2, 1).await;
    let before = e.fake.sent().len();

    let (_, v) = e.post("/api/drain", json!({})).await;
    assert_eq!(v["draining"], true);
    let sent = e.fake.sent();
    assert_eq!(sent.len(), before + 1, "{sent:?}");
    assert!(sent.last().unwrap().contains("Do not start new subagents"));
    let m1 = user_messages(&e, &id1).await;
    assert!(m1
        .iter()
        .any(|(t, q, s)| t.contains("about to restart") && !q && *s));
    assert_eq!(
        notices(&e, &id1).await,
        vec![None, Some(orochi_core::Notice::RestartPending)]
    );
    let m2 = user_messages(&e, &id2).await;
    assert!(
        m2.iter().all(|(t, _, _)| !t.contains("about to restart")),
        "{m2:?}"
    );
    // A second POST does not steer again.
    e.post("/api/drain", json!({})).await;
    assert_eq!(e.fake.sent().len(), before + 1);
}

/// A rule message (a review, CI finishing) reaches a running turn at once, like a review
/// comment, instead of waiting behind it.
#[tokio::test]
async fn rule_messages_are_steered_into_a_running_turn() {
    let fake = FakeHarness::scripted(vec![running_turn()]);
    let e = setup_with(fake, 1).await;
    let repo = e.add_repo().await;
    let t = e.new_task(repo["repo"]["id"].as_str().unwrap(), "go").await;
    let tid = t["id"].as_str().unwrap().to_string();
    let task_id = TaskId(tid.clone());
    wait_for("turn running", || async {
        e.state
            .session_handle(&task_id)
            .is_some_and(|h| h.running())
    })
    .await;
    let (queued, _) = e
        .state
        .send_message_automated(&task_id, "new review".into())
        .await
        .unwrap();
    assert!(!queued);
    assert!(e.fake.sent().iter().any(|s| s == "new review"));
    let m = user_messages(&e, &tid).await;
    assert!(
        m.contains(&("new review".to_string(), false, true)),
        "{m:?}"
    );
}

#[tokio::test]
async fn drain_holds_rule_messages_but_not_user_ones() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let t = e.new_task(repo["repo"]["id"].as_str().unwrap(), "go").await;
    let tid = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&tid, 1).await;
    let task_id = TaskId(tid.clone());
    let before = e.fake.sent().len();

    e.post("/api/drain", json!({})).await;
    // A rule message to an idle session is queued, not sent.
    let (queued, _) = e
        .state
        .send_message_automated(&task_id, "rule says hi".into())
        .await
        .unwrap();
    assert!(queued);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(e.fake.sent().len(), before);
    let m = user_messages(&e, &tid).await;
    assert!(
        m.contains(&("rule says hi".to_string(), true, false)),
        "{m:?}"
    );

    // The user is in charge: an explicit message starts its turn at once.
    let (st, v) = e
        .post(
            &format!("/api/tasks/{tid}/messages"),
            json!({"text": "user says"}),
        )
        .await;
    assert_eq!((st, &v["queued"]), (202, &json!(false)), "{v}");
    wait_for("user message sent", || async {
        e.fake.sent().iter().any(|s| s == "user says")
    })
    .await;
    assert!(!e.fake.sent().iter().any(|s| s == "rule says hi"));
    e.wait_turns(&tid, 2).await;
    // Still held after that turn ended.
    assert!(!e.fake.sent().iter().any(|s| s == "rule says hi"));

    // Ending the drain delivers it.
    e.req("DELETE", "/api/drain", None).await;
    wait_for("held message delivered", || async {
        e.fake.sent().iter().any(|s| s == "rule says hi")
    })
    .await;
    // The transcript entry stops reading "queued" just after the agent gets it.
    wait_for("held message marked delivered", || async {
        user_messages(&e, &tid)
            .await
            .contains(&("rule says hi".to_string(), false, false))
    })
    .await;
}

/// A held message survives a clean restart and is delivered by `recover`; a steered agent
/// that ended its turn is told to continue, one cut off mid-turn gets the usual continue
/// message only.
#[tokio::test]
async fn recover_continues_steered_tasks_and_delivers_held_messages() {
    for mid_turn in [false, true] {
        // turn 1: runs until ended by the test; turn 2 = the steer; later turns default.
        let fake = FakeHarness::scripted(vec![running_turn(), vec![]]);
        let e = setup_with(fake, 1).await;
        let repo = e.add_repo().await;
        let t = e.new_task(repo["repo"]["id"].as_str().unwrap(), "go").await;
        let tid = t["id"].as_str().unwrap().to_string();
        let task_id = TaskId(tid.clone());
        wait_for("turn running", || async {
            e.state
                .session_handle(&task_id)
                .is_some_and(|h| h.running())
        })
        .await;
        e.post("/api/drain", json!({"reason": "test"})).await;
        assert!(e.state.session_handle(&task_id).is_some());
        // A rule message arrives while the turn runs: held behind it.
        e.state
            .send_message_automated(&task_id, "held for later".into())
            .await
            .unwrap();
        if !mid_turn {
            // The agent wraps up as asked; the held message must not start a turn.
            e.fake.end_turns();
            wait_for("idle", || async {
                e.task(&tid).await["agent_state"] == "idle"
            })
            .await;
            assert!(!e.fake.sent().iter().any(|s| s == "held for later"));
        }
        e.state.shutdown_all().await;
        if mid_turn {
            let session = e
                .store
                .latest_session_for_task(&task_id)
                .await
                .unwrap()
                .unwrap();
            e.store
                .update_session_state(&session.id, AgentState::Running)
                .await
                .unwrap();
        }
        // Still queued in the transcript (not withdrawn by the shutdown).
        let m = user_messages(&e, &tid).await;
        assert!(
            m.contains(&("held for later".to_string(), true, false)),
            "{m:?}"
        );
        assert!(e._tmp.path().join("data/drain-steered.json").exists());

        let sent_before = e.fake.sent().len();
        let tmp = e._tmp.path().to_path_buf();
        let state2 = start_state(&e.config, &e.store, &e.fake, &tmp, &e.base).await;
        state2.recover().await.unwrap();
        wait_for("held message delivered", || async {
            e.fake
                .sent()
                .iter()
                .skip(sent_before)
                .any(|s| s.contains("held for later"))
        })
        .await;
        // `recover` has recorded all it sends; the notice may wait behind the held message's turn,
        // whose end takes a git snapshot first. Settled = nothing queued and no turn running.
        wait_for("all messages delivered, idle", || async {
            user_messages(&e, &tid)
                .await
                .iter()
                .all(|(_, queued, _)| !queued)
                && e.task(&tid).await["agent_state"] == "idle"
        })
        .await;
        let after: Vec<String> = e.fake.sent().into_iter().skip(sent_before).collect();
        let n = |needle: &str| after.iter().filter(|s| s.contains(needle)).count();
        assert_eq!(
            n("restarted while you were working"),
            usize::from(mid_turn),
            "{after:?}"
        );
        assert_eq!(
            n("orochi restarted as planned"),
            usize::from(!mid_turn),
            "{after:?}"
        );
        assert!(!e._tmp.path().join("data/drain-steered.json").exists());
        assert!(!state2.is_draining());
        // Tagged, so clients show them as one quiet line each.
        let n = notices(&e, &tid).await;
        assert!(
            n.contains(&Some(orochi_core::Notice::RestartPending)),
            "{n:?}"
        );
        assert!(n.contains(&Some(orochi_core::Notice::Restarted)), "{n:?}");
    }
}

// ---- messages sent while the task's worktree is being prepared ----

#[tokio::test]
async fn message_sent_while_starting_is_queued_at_once_then_delivered() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    // Hold the background start so the `starting` phase lasts.
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *e.state.start_gate.lock().unwrap() = Some(gate.clone());
    let mut events = e.state.bus.subscribe();
    let (st, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "first", "worktree": true}),
        )
        .await;
    assert_eq!(st, 201, "{t}");
    assert_eq!(t["starting"], "worktree", "{t}");
    let tid = t["id"].as_str().unwrap().to_string();
    let msg_url = format!("/api/tasks/{tid}/messages");

    // Answered at once (the start is still held), recorded and broadcast as queued.
    let (st, v) = tokio::time::timeout(
        Duration::from_secs(5),
        e.post(&msg_url, json!({"text": "while preparing"})),
    )
    .await
    .expect("the send must not wait for the worktree");
    assert_eq!(st, 202, "{v}");
    assert_eq!(v["queued"], true, "{v}");
    assert_eq!(v["entry"]["queued"], true, "{v}");
    let seq = v["entry"]["seq"].as_u64().unwrap();
    let broadcast = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(orochi_core::Event::TranscriptAppended { entry }) = events.recv().await {
                if entry.seq == seq {
                    return entry;
                }
            }
        }
    })
    .await
    .expect("the queued entry is broadcast while starting");
    assert!(matches!(
        broadcast.kind,
        TranscriptKind::UserMessage { queued: true, .. }
    ));
    assert_eq!(
        user_messages(&e, &tid).await,
        vec![
            ("first".to_string(), false, false),
            ("while preparing".to_string(), true, false)
        ]
    );
    // A second one can be taken back before the session exists.
    let (_, v2) = e.post(&msg_url, json!({"text": "never mind"})).await;
    assert_eq!(v2["queued"], true, "{v2}");
    let seq2 = v2["entry"]["seq"].as_u64().unwrap();
    let (st, w) = e.req("DELETE", &format!("{msg_url}/{seq2}"), None).await;
    assert_eq!(st, 200, "{w}");
    assert_eq!(w["restored"][0]["text"], "never mind", "{w}");
    assert!(e.fake.sent().is_empty(), "{:?}", e.fake.sent());

    // The start goes on: the message is delivered once the session has it, and stops being queued.
    gate.add_permits(1);
    wait_for("message delivered", || async {
        e.fake.sent().iter().any(|s| s == "while preparing")
            && user_messages(&e, &tid).await.iter().all(|m| !m.1)
    })
    .await;
    assert_eq!(
        user_messages(&e, &tid).await,
        vec![
            ("first".to_string(), false, false),
            ("while preparing".to_string(), false, false)
        ]
    );
    assert!(!e.fake.sent().iter().any(|s| s == "never mind"));
    e.wait_turns(&tid, 2).await;
}

/// Replay a captured stream-json run in which the agent calls `set_status` (the real parser,
/// split into turns), posting the verdict to `/internal/status` when the tool is called like the
/// MCP server would. Returns the assistant texts as stored and as a client folding the published
/// `transcript_appended` events by seq sees them, plus the task.
async fn replay_set_status_fixture(jsonl: &str) -> (Vec<String>, Vec<String>, Value) {
    let mut events: Vec<HarnessEvent> = orochi_harness::fake::turns_from_jsonl(jsonl)
        .into_iter()
        .flatten()
        .collect();
    // Split at the set_status result: before it the turn runs (and the tool call is made).
    let at = events
        .iter()
        .position(|ev| matches!(ev, HarnessEvent::ToolResult { .. }))
        .expect("fixture has the set_status tool result");
    let rest = events.split_off(at);
    let fake = FakeHarness::scripted(vec![events]);
    let probe = fake.clone();
    let e = setup_with(fake, 2).await;
    let mut rx = e.state.bus.subscribe();
    let r = e.add_repo().await;
    let rid = r["repo"]["id"].as_str().unwrap().to_string();
    let t = e.new_task(&rid, "summarize clouds").await;
    let tid = t["id"].as_str().unwrap().to_string();
    wait_for("set_status call in the transcript", || async {
        let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
        tr["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["type"] == "tool_use" && x["name"] == "mcp__orochi__set_status")
    })
    .await;
    let session = e
        .store
        .latest_session_for_task(&TaskId(tid.clone()))
        .await
        .unwrap()
        .unwrap();
    let (st, v) = e
        .post(
            "/internal/status",
            json!({"session_id": session.id, "status": "done", "reason": "demo"}),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    for ev in rest {
        probe.emit(ev);
    }
    wait_for("turn over", || async {
        let v = e.task(&tid).await;
        v["agent_state"] == "idle" && v["turn_count"] == 1
    })
    .await;
    let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
    let stored: Vec<String> = tr["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| x["type"] == "assistant_text")
        .map(|x| {
            assert_eq!(x["partial"], false, "{x}");
            x["text"].as_str().unwrap().to_string()
        })
        .collect();
    let mut seen = std::collections::BTreeMap::new();
    while let Ok(ev) = rx.try_recv() {
        if let orochi_core::Event::TranscriptAppended { entry } = ev {
            if entry.task_id.as_str() == tid {
                seen.insert(entry.seq, entry);
            }
        }
    }
    let published = seen
        .values()
        .filter_map(|x| match &x.kind {
            TranscriptKind::AssistantText { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    (stored, published, e.task(&tid).await)
}

#[tokio::test]
async fn set_status_keeps_prose_written_with_the_tool_call() {
    // (a) One message: prose + set_status; claude then nudges for visible output and the
    // agent writes its reply again.
    let (stored, published, task) = replay_set_status_fixture(include_str!(
        "../../orochi-harness/tests/fixtures/status_text_with_tool.jsonl"
    ))
    .await;
    assert_eq!(task["agent_status"], "done", "{task}");
    assert_eq!(stored, published);
    assert_eq!(stored.len(), 2, "{stored:?}");
    assert!(
        stored.iter().all(|t| t.starts_with("Clouds are")),
        "{stored:?}"
    );
}

#[tokio::test]
async fn set_status_keeps_the_final_reply_after_the_tool_call() {
    // (b) set_status first, then the final reply in the next message.
    let (stored, published, task) = replay_set_status_fixture(include_str!(
        "../../orochi-harness/tests/fixtures/status_tool_then_text.jsonl"
    ))
    .await;
    assert_eq!(task["agent_status"], "done", "{task}");
    assert_eq!(stored, published);
    assert_eq!(stored.len(), 1, "{stored:?}");
    assert!(stored[0].starts_with("Clouds are"), "{stored:?}");
}

#[tokio::test]
async fn set_status_keeps_prose_before_and_after_the_tool_call() {
    // (c) prose + set_status in one message, then more prose.
    let (stored, published, task) = replay_set_status_fixture(include_str!(
        "../../orochi-harness/tests/fixtures/status_text_tool_text.jsonl"
    ))
    .await;
    assert_eq!(task["agent_status"], "done", "{task}");
    assert_eq!(stored, published);
    assert_eq!(stored.len(), 2, "{stored:?}");
    assert_eq!(stored[0], "I'm starting now.");
    assert!(stored[1].starts_with("Clouds are"), "{stored:?}");
}

#[tokio::test]
async fn set_status_after_the_stop_hook_nudge_keeps_the_reply() {
    // (d) The reply first, no verdict: the Stop hook nudges, the agent calls set_status and
    // closes with a short line (one `result` for the whole turn).
    let (stored, published, task) = replay_set_status_fixture(include_str!(
        "../../orochi-harness/tests/fixtures/status_stop_hook_nudge.jsonl"
    ))
    .await;
    assert_eq!(task["agent_status"], "done", "{task}");
    assert_eq!(stored, published);
    assert_eq!(stored.len(), 2, "{stored:?}");
    assert!(stored[0].starts_with("Clouds are"), "{stored:?}");
    assert_eq!(stored[1], "I've marked the task done.");
}

/// A turn a usage limit stopped schedules an auto-resume check (capped at 30 minutes when the
/// reset is further off); sending a message cancels it, and so does turning it off on the task.
#[tokio::test]
async fn usage_limit_schedules_auto_resume_and_a_message_cancels_it() {
    use orochi_core::{LimitWindow, PlanLimits, Usage};
    let now = orochi_core::now();
    let limited = || {
        vec![
            HarnessEvent::RateLimits(PlanLimits {
                five_hour: Some(LimitWindow {
                    utilization: 1.0,
                    resets_at: now + chrono::Duration::hours(3),
                    status: "rejected".into(),
                    duration_mins: None,
                }),
                seven_day: None,
                windows: vec![],
                using_overage: false,
                updated_at: now,
            }),
            HarnessEvent::Error {
                message: "5-hour limit reached ∙ resets 6pm".into(),
            },
            HarnessEvent::TurnEnd {
                stop_reason: "end_turn".into(),
                usage: Usage::default(),
            },
        ]
    };
    // The second turn is held open (no events) so the cancel is seen before it hits the limit
    // again; the test emits that by hand.
    let fake = FakeHarness::scripted(vec![limited(), vec![]]);
    let e = setup_with(fake, 1).await;
    let repo = e.add_repo().await;
    let t = e
        .new_task(repo["repo"]["id"].as_str().unwrap(), "hello")
        .await;
    let tid = t["id"].as_str().unwrap().to_string();
    wait_for("the limit resume to be scheduled", || async {
        e.task(&tid).await["limit_resume_at"].is_string()
    })
    .await;
    let v = e.task(&tid).await;
    assert_eq!(v["agent_state"], "errored");
    let at: chrono::DateTime<chrono::Utc> = v["limit_resume_at"].as_str().unwrap().parse().unwrap();
    assert!(at > now + chrono::Duration::minutes(29), "{at}");
    assert!(
        at <= orochi_core::now() + chrono::Duration::minutes(30),
        "{at}"
    );

    let (st, _) = e
        .post(
            &format!("/api/tasks/{tid}/messages"),
            json!({"text": "go on"}),
        )
        .await;
    assert_eq!(st, 202);
    let v = e.task(&tid).await;
    assert!(v.get("limit_resume_at").is_none(), "{v}");
    assert_eq!(v["auto_resume_on_limit"], true);

    // That message hits the limit again: scheduled again. Turning it off on the task cancels
    // it; the session is not recycled (it is not a claude flag).
    for ev in limited() {
        e.fake.emit(ev);
    }
    wait_for("the second limit resume", || async {
        e.task(&tid).await["limit_resume_at"].is_string()
    })
    .await;
    let started = e.fake.started();
    let (st, v) = e
        .req(
            "PATCH",
            &format!("/api/tasks/{tid}"),
            Some(json!({"auto_resume": false})),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["auto_resume"], false);
    assert_eq!(v["auto_resume_on_limit"], false);
    assert!(v.get("limit_resume_at").is_none(), "{v}");
    assert_eq!(e.fake.started(), started);
    // `null` goes back to the config default.
    let (_, v) = e
        .req(
            "PATCH",
            &format!("/api/tasks/{tid}"),
            Some(json!({"auto_resume": null})),
        )
        .await;
    assert!(v.get("auto_resume").is_none(), "{v}");
    assert_eq!(v["auto_resume_on_limit"], true);
}

/// `pause_on_overage` (on by default): a turn that moves onto extra-usage credits is
/// interrupted and waits for the reset like a usage limit; a message typed while credits are
/// in use is the go-ahead, so its turn runs on.
#[tokio::test]
async fn overage_pauses_the_turn_until_a_typed_message_allows_it() {
    use orochi_core::{LimitWindow, PlanLimits, Usage};
    let now = orochi_core::now();
    let reset = now + chrono::Duration::minutes(10);
    let overage = || {
        HarnessEvent::RateLimits(PlanLimits {
            five_hour: Some(LimitWindow {
                utilization: 1.0,
                resets_at: reset,
                status: "rejected".into(),
                duration_mins: None,
            }),
            seven_day: None,
            windows: vec![],
            using_overage: true,
            updated_at: now,
        })
    };
    // Both turns are held open; the test emits their events by hand.
    let fake = FakeHarness::scripted(vec![vec![], vec![]]);
    let e = setup_with(fake, 1).await;
    let repo = e.add_repo().await;
    let t = e
        .new_task(repo["repo"]["id"].as_str().unwrap(), "hello")
        .await;
    let tid = t["id"].as_str().unwrap().to_string();
    wait_for("the first turn to run", || async {
        e.task(&tid).await["agent_state"] == "running" && !e.fake.sent().is_empty()
    })
    .await;
    e.fake.emit(overage());
    wait_for("the overage pause", || async {
        e.task(&tid).await["limit_resume_at"].is_string()
    })
    .await;
    assert_eq!(e.fake.interrupts(), 1);
    let v = e.task(&tid).await;
    let at: chrono::DateTime<chrono::Utc> = v["limit_resume_at"].as_str().unwrap().parse().unwrap();
    assert_eq!(at, reset + orochi_core::limits::LIMIT_GRACE, "{v}");
    wait_for("the interrupted turn to end", || async {
        e.task(&tid).await["agent_state"] != "running"
    })
    .await;

    let (st, _) = e
        .post(
            &format!("/api/tasks/{tid}/messages"),
            json!({"text": "go on, on credits"}),
        )
        .await;
    assert_eq!(st, 202);
    e.fake.emit(overage());
    e.fake.emit(HarnessEvent::TurnEnd {
        stop_reason: "end_turn".into(),
        usage: Usage::default(),
    });
    wait_for("the allowed turn to end", || async {
        e.task(&tid).await["agent_state"] == "idle"
    })
    .await;
    assert_eq!(e.fake.interrupts(), 1);
    assert!(e.task(&tid).await.get("limit_resume_at").is_none());
}

/// A message that is refused gives no go-ahead: the next automated turn on extra-usage
/// credits is still paused.
#[tokio::test]
async fn a_refused_message_does_not_allow_spending_overage() {
    use orochi_core::{LimitWindow, PlanLimits};
    let now = orochi_core::now();
    let overage = || {
        HarnessEvent::RateLimits(PlanLimits {
            five_hour: Some(LimitWindow {
                utilization: 1.0,
                resets_at: now + chrono::Duration::minutes(10),
                status: "rejected".into(),
                duration_mins: None,
            }),
            seven_day: None,
            windows: vec![],
            using_overage: true,
            updated_at: now,
        })
    };
    // Both turns are held open; the test emits their events by hand.
    let fake = FakeHarness::scripted(vec![vec![], vec![]]);
    let e = setup_with(fake, 1).await;
    let repo = e.add_repo().await;
    let t = e
        .new_task(repo["repo"]["id"].as_str().unwrap(), "hello")
        .await;
    let tid = t["id"].as_str().unwrap().to_string();
    wait_for("the first turn to run", || async {
        e.task(&tid).await["agent_state"] == "running" && !e.fake.sent().is_empty()
    })
    .await;
    e.fake.emit(overage());
    wait_for("the overage pause", || async {
        let v = e.task(&tid).await;
        v["agent_state"] != "running" && v["limit_resume_at"].is_string()
    })
    .await;

    let (st, v) = e
        .post(
            &format!("/api/tasks/{tid}/messages"),
            json!({"text": "go on", "attachments": ["no-such-upload"]}),
        )
        .await;
    assert!(st >= 400, "{v}");
    e.state
        .send_message_automated(&TaskId(tid.clone()), "CI finished".into())
        .await
        .unwrap();
    e.fake.emit(overage());
    wait_for("the automated turn to be paused too", || async {
        e.fake.interrupts() == 2
    })
    .await;
}

/// A tagged usage limit (`HarnessEvent::UsageLimit`) schedules the resume from its reset time,
/// whatever the error's wording.
#[tokio::test]
async fn tagged_usage_limit_schedules_auto_resume_at_its_reset() {
    use orochi_core::Usage;
    let reset = orochi_core::now() + chrono::Duration::minutes(10);
    let fake = FakeHarness::scripted(vec![vec![
        HarnessEvent::UsageLimit {
            resets_at: Some(reset),
        },
        HarnessEvent::Error {
            message: "Some wording orochi has never seen".into(),
        },
        HarnessEvent::TurnEnd {
            stop_reason: "end_turn".into(),
            usage: Usage::default(),
        },
    ]]);
    let e = setup_with(fake, 1).await;
    let repo = e.add_repo().await;
    let t = e
        .new_task(repo["repo"]["id"].as_str().unwrap(), "hello")
        .await;
    let tid = t["id"].as_str().unwrap().to_string();
    wait_for("the limit resume to be scheduled", || async {
        e.task(&tid).await["limit_resume_at"].is_string()
    })
    .await;
    let v = e.task(&tid).await;
    let at: chrono::DateTime<chrono::Utc> = v["limit_resume_at"].as_str().unwrap().parse().unwrap();
    assert_eq!(at, reset + orochi_core::limits::LIMIT_GRACE, "{v}");
}

/// A message sent `at_reset` waits for the usage window to reset; it can be sent now or
/// withdrawn meanwhile, and one whose time came (here: while the daemon was down) goes out.
#[tokio::test]
async fn a_message_sent_at_reset_waits_for_the_next_window() {
    use orochi_core::{LimitWindow, PlanLimits, TranscriptKind, Vendor};
    let e = setup().await;
    let repo = e.add_repo().await;
    let t = e
        .new_task(repo["repo"]["id"].as_str().unwrap(), "hello")
        .await;
    let tid = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&tid, 1).await;
    let later = |text: &str| {
        let (e, tid, text) = (&e, tid.clone(), text.to_string());
        async move {
            e.post(
                &format!("/api/tasks/{tid}/messages"),
                json!({"text": text, "at_reset": true}),
            )
            .await
        }
    };
    // No window known yet: refused.
    let (st, v) = later("later").await;
    assert_eq!(st, 409, "{v}");

    let now = orochi_core::now();
    let reset = now + chrono::Duration::minutes(10);
    let limits = PlanLimits {
        five_hour: Some(LimitWindow {
            utilization: 0.9,
            resets_at: reset,
            status: "allowed".into(),
            duration_mins: None,
        }),
        seven_day: None,
        windows: vec![],
        using_overage: false,
        updated_at: now,
    };
    e.store
        .set_plan_limits_for(Vendor::Anthropic, &limits)
        .await
        .unwrap();
    let (st, v) = later("later").await;
    assert_eq!(st, 202, "{v}");
    assert_eq!(v["queued"], true, "{v}");
    let deliver_at: chrono::DateTime<chrono::Utc> =
        v["entry"]["deliver_at"].as_str().unwrap().parse().unwrap();
    assert_eq!(deliver_at, reset);
    let seq = v["entry"]["seq"].as_u64().unwrap();
    let sent_before = e.fake.sent().len();
    assert_eq!(e.task(&tid).await["turn_count"], 1);

    // "Send now" hands it over at once.
    let (st, v) = e
        .post(&format!("/api/tasks/{tid}/messages/{seq}/steer"), json!({}))
        .await;
    assert!(st < 300, "{v}");
    assert!(
        v["entry"]["deliver_at"].is_null(),
        "no longer scheduled: {v}"
    );
    e.wait_turns(&tid, 2).await;
    assert_eq!(e.fake.sent().len(), sent_before + 1);
    assert_eq!(e.fake.sent().last().unwrap(), "later");

    // Withdrawn before its time: never sent.
    let (_, v) = later("never").await;
    let seq = v["entry"]["seq"].as_u64().unwrap();
    let (st, v) = e
        .req("DELETE", &format!("/api/tasks/{tid}/messages/{seq}"), None)
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["restored"][0]["text"], "never", "{v}");

    // One whose time passed while the daemon was down goes out when restored.
    e.store
        .append_transcript(
            &TaskId(tid.clone()),
            None,
            TranscriptKind::UserMessage {
                text: "from before".into(),
                queued: true,
                withdrawn: false,
                steered: false,
                attachments: vec![],
                pasted: vec![],
                notice: None,
                from_task: None,
                deliver_at: Some(now - chrono::Duration::minutes(5)),
            },
        )
        .await
        .unwrap();
    e.state.restore_deferred().await;
    e.wait_turns(&tid, 3).await;
    assert_eq!(e.fake.sent().last().unwrap(), "from before");
    assert!(e.store.scheduled_messages().await.unwrap().is_empty());
}

/// A pending usage-limit resume survives a daemon restart: it is saved on the task and the
/// next start schedules it again, or resumes right away when its time passed meanwhile.
#[tokio::test]
async fn usage_limit_resume_survives_a_restart() {
    use orochi_core::Usage;
    let reset = orochi_core::now() + chrono::Duration::minutes(10);
    // The resumed turn is held open (no events).
    let fake = FakeHarness::scripted(vec![
        vec![
            HarnessEvent::UsageLimit {
                resets_at: Some(reset),
            },
            HarnessEvent::Error {
                message: "5-hour limit reached".into(),
            },
            HarnessEvent::TurnEnd {
                stop_reason: "end_turn".into(),
                usage: Usage::default(),
            },
        ],
        vec![],
    ]);
    let e = setup_with(fake, 1).await;
    let repo = e.add_repo().await;
    let t = e
        .new_task(repo["repo"]["id"].as_str().unwrap(), "hello")
        .await;
    let tid = t["id"].as_str().unwrap().to_string();
    let task_id = TaskId(tid.clone());
    wait_for("the limit resume to be scheduled", || async {
        !e.store.saved_limit_resumes().await.unwrap().is_empty()
    })
    .await;
    let at = reset + orochi_core::limits::LIMIT_GRACE;
    assert_eq!(
        e.store.saved_limit_resumes().await.unwrap(),
        vec![(task_id.clone(), at)]
    );

    // Restart: the in-memory wait is gone (the tests share one store, so drop it by hand).
    let tmp = e._tmp.path().to_path_buf();
    e.store.clear_limit_resume(&task_id);
    assert!(e.task(&tid).await.get("limit_resume_at").is_none());
    let state2 = start_state(&e.config, &e.store, &e.fake, &tmp, &e.base).await;
    state2.recover().await.unwrap();
    wait_for("the restored limit resume", || async {
        e.task(&tid).await["limit_resume_at"].is_string()
    })
    .await;
    let v = e.task(&tid).await;
    let got: chrono::DateTime<chrono::Utc> =
        v["limit_resume_at"].as_str().unwrap().parse().unwrap();
    assert_eq!(got, at, "{v}");

    // The daemon was down past the reset: the next start resumes the task at once.
    e.store.clear_limit_resume(&task_id);
    e.store
        .save_limit_resume(
            &task_id,
            Some(orochi_core::now() - chrono::Duration::minutes(1)),
        )
        .await
        .unwrap();
    let state3 = start_state(&e.config, &e.store, &e.fake, &tmp, &e.base).await;
    state3.recover().await.unwrap();
    wait_for("the resume message", || async {
        e.fake
            .sent()
            .iter()
            .any(|m| m.contains("usage limit has reset"))
    })
    .await;
    wait_for("the saved resume to be cleared", || async {
        e.store.saved_limit_resumes().await.unwrap().is_empty()
    })
    .await;
}

/// Cancelling the auto-resume while its "continue" is still waiting for the agent to start
/// stops the message.
#[tokio::test]
async fn a_cancel_during_the_auto_resume_start_stops_the_continue_message() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let t = e
        .new_task(repo["repo"]["id"].as_str().unwrap(), "hello")
        .await;
    let tid = t["id"].as_str().unwrap().to_string();
    let task_id = TaskId(tid.clone());
    e.wait_turns(&tid, 1).await;
    // The agent's process is gone, so the restart has no session of its own to bring back.
    e.fake.emit(HarnessEvent::Exited { code: Some(0) });
    wait_for("the session to end", || async {
        e.state.session_handle(&task_id).is_none()
    })
    .await;
    // A resume that came due while the daemon was down, and an agent that is slow to start.
    e.store
        .save_limit_resume(
            &task_id,
            Some(orochi_core::now() - chrono::Duration::minutes(1)),
        )
        .await
        .unwrap();
    e.fake.hold_spawns(true);
    let tmp = e._tmp.path().to_path_buf();
    let restarted = start_state(&e.config, &e.store, &e.fake, &tmp, &e.base).await;
    restarted.recover().await.unwrap();
    wait_for("the resume to start the agent", || async {
        e.fake.spawns_waiting() == 1
    })
    .await;

    let (st, v) = e
        .req(
            "PATCH",
            &format!("/api/tasks/{tid}"),
            Some(json!({"auto_resume": false})),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    e.fake.hold_spawns(false);
    e.fake.release_spawns();
    restarted
        .send_message(&task_id, "next".into())
        .await
        .unwrap();
    wait_for("the next message", || async {
        e.fake.sent().iter().any(|m| m == "next")
    })
    .await;
    let sent = e.fake.sent();
    assert!(
        !sent.iter().any(|m| m.contains("usage limit has reset")),
        "{sent:?}"
    );
}

/// A turn running one foreground Bash command (no turn end: it stays open).
fn foreground_turn() -> Vec<HarnessEvent> {
    vec![
        HarnessEvent::ToolUse {
            id: "toolu_fg".into(),
            name: "Bash".into(),
            input: json!({"command": "./slow.sh"}),
            parent: None,
        },
        HarnessEvent::ForegroundTask {
            id: "toolu_fg".into(),
        },
    ]
}

#[tokio::test]
async fn background_endpoint_moves_foreground_calls() {
    let fake = FakeHarness::scripted(vec![foreground_turn()]);
    let (e, tid) = running_task(fake.clone()).await;
    let url = format!("/api/tasks/{tid}/background");
    let (st, _) = e.post(&url, json!({"tool_use_id": "nope"})).await;
    assert_eq!(st, 404);
    wait_for("foreground call", || async {
        e.post(&url, json!({"tool_use_id": "toolu_fg"})).await.0 == 200
    })
    .await;
    let (st, b) = e.post(&url, json!({})).await;
    assert_eq!(st, 200, "{b}");
    assert_eq!(
        fake.backgrounded(),
        vec![Some("toolu_fg".to_string()), None]
    );
    let (st, _) = e.post("/api/tasks/nope/background", json!({})).await;
    assert_eq!(st, 404);

    // Its result (the "moved to the background" ack) ends the foreground call.
    fake.emit(HarnessEvent::ToolResult {
        id: "toolu_fg".into(),
        ok: true,
        summary: "Command was manually backgrounded".into(),
        parent: None,
    });
    wait_for("nothing in the foreground", || async {
        e.post(&url, json!({})).await.0 == 409
    })
    .await;
    assert_eq!(fake.backgrounded().len(), 2);
}

#[tokio::test]
async fn long_foreground_calls_move_to_the_background_by_themselves() {
    let fake = FakeHarness::scripted(vec![foreground_turn()]);
    let e = setup_with(fake.clone(), 2).await;
    e.state.set_config(Config {
        auto_background_secs: 1,
        ..e.config.clone()
    });
    let r = e.add_repo().await;
    let rid = r["repo"]["id"].as_str().unwrap().to_string();
    let t = e.new_task(&rid, "long job").await;
    let tid = t["id"].as_str().unwrap().to_string();
    wait_for("auto background", || async {
        fake.backgrounded() == vec![Some("toolu_fg".to_string())]
    })
    .await;
    wait_for("a note says so", || async {
        let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
        tr["entries"].as_array().unwrap().iter().any(|x| {
            x.to_string()
                .contains("background after running 1 second in the foreground")
        })
    })
    .await;
    // Asked once, even while the call is still in the foreground.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(fake.backgrounded().len(), 1);
}

#[tokio::test]
async fn a_worktree_deleted_from_disk_is_replaced_on_the_next_message() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let t = e.new_task(&rid, "first").await;
    let id = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&id, 1).await;
    let t = e.task(&id).await;
    let old = e.slot_path(&rid, &t).await;
    std::fs::remove_dir_all(&old).unwrap();

    let (st, v) = e
        .post(
            &format!("/api/tasks/{id}/messages"),
            json!({"text": "again"}),
        )
        .await;
    assert!(st < 300, "{v}");
    e.wait_turns(&id, 2).await;
    let t = e.task(&id).await;
    let new = e.slot_path(&rid, &t).await;
    assert!(new.join(".git").exists(), "{new:?}");
    assert_eq!(
        git_out(&new, &["rev-parse", "--abbrev-ref", "HEAD"]),
        t["branch"].as_str().unwrap()
    );
    let (_, tr) = e.get(&format!("/api/tasks/{id}/transcript")).await;
    assert!(tr.to_string().contains("was deleted from disk"), "{tr}");

    // A free slot whose folder is gone is never handed out.
    let (st, v) = e
        .post(
            &format!("/api/tasks/{id}/archive"),
            json!({"branch": "keep"}),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    let (_, slots) = e.get(&format!("/api/repos/{rid}/slots")).await;
    let free: Vec<PathBuf> = slots
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["leased_task"].is_null())
        .map(|s| PathBuf::from(s["path"].as_str().unwrap()))
        .collect();
    assert!(!free.is_empty(), "{slots}");
    for p in &free {
        std::fs::remove_dir_all(p).unwrap();
    }
    let t2 = e.new_task(&rid, "second").await;
    let p2 = e.slot_path(&rid, &t2).await;
    assert!(p2.join(".git").exists(), "{p2:?}");
}

/// A task with a worktree and one finished turn: `(repo id, task id, worktree, clone root)`.
async fn task_in_worktree(e: &Env) -> (String, String, PathBuf, PathBuf) {
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let t = e.new_task(&rid, "first").await;
    let id = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&id, 1).await;
    let slot = e.slot_path(&rid, &e.task(&id).await).await;
    let root = slot.parent().unwrap().parent().unwrap().to_path_buf();
    (rid, id, slot, root)
}

#[tokio::test]
async fn a_missing_clone_keeps_every_record_until_it_is_back() {
    let e = setup().await;
    let (rid, id, slot, root) = task_in_worktree(&e).await;
    std::fs::write(slot.join("wip.txt"), "wip").unwrap();
    let before = e.task(&id).await;
    let slots = slots_of(&e, &rid).await;
    let session = e
        .store
        .latest_session_for_task(&TaskId(id.clone()))
        .await
        .unwrap()
        .unwrap();
    let away = root.with_extension("away");
    std::fs::rename(&root, &away).unwrap();

    let (st, v) = e
        .post(
            &format!("/api/tasks/{id}/messages"),
            json!({"text": "again"}),
        )
        .await;
    assert_eq!(st, 409, "{v}");
    assert!(v.to_string().contains("is missing"), "{v}");
    let (st, v) = e.post(&format!("/api/tasks/{id}/done"), json!({})).await;
    assert_eq!(st, 409, "{v}");
    e.state.trim_all_pools().await;
    let (st, v) = e.post("/api/worktrees/prune", json!({})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(slots_of(&e, &rid).await, slots);
    assert_eq!(e.task(&id).await["slot_id"], before["slot_id"]);
    assert!(!root.exists(), "nothing was created in its place");

    std::fs::rename(&away, &root).unwrap();
    let (st, v) = e
        .post(
            &format!("/api/tasks/{id}/messages"),
            json!({"text": "again"}),
        )
        .await;
    assert!(st < 300, "{v}");
    let after = e.wait_turns(&id, 2).await;
    assert_eq!(after["slot_id"], before["slot_id"]);
    assert_eq!(after["branch"], before["branch"]);
    assert!(slot.join("wip.txt").exists());
    let now = e
        .store
        .latest_session_for_task(&TaskId(id.clone()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(now.id, session.id, "the same session goes on");
}

#[tokio::test]
async fn force_finishes_a_task_whose_clone_is_missing() {
    let e = setup().await;
    let (_, id, _, root) = task_in_worktree(&e).await;
    std::fs::rename(&root, root.with_extension("away")).unwrap();
    let (st, v) = e
        .post(&format!("/api/tasks/{id}/done"), json!({"force": true}))
        .await;
    assert_eq!(st, 200, "{v}");
    assert!(v["done_at"].is_string() && v["slot_id"].is_null(), "{v}");
}

#[tokio::test]
async fn a_forgotten_worktree_on_the_tasks_branch_is_taken_back() {
    let e = setup().await;
    let (rid, id, slot, root) = task_in_worktree(&e).await;
    let branch = e.task(&id).await["branch"].clone();
    std::fs::write(slot.join("wip.txt"), "wip").unwrap();
    // Orochi loses track of the worktree while its folder is away, then it comes back.
    let away = root.with_extension("away");
    std::fs::rename(&root, &away).unwrap();
    let (st, v) = e
        .post(
            &format!("/api/tasks/{id}/archive"),
            json!({"force": true, "branch": "keep"}),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    std::fs::rename(&away, &root).unwrap();
    assert!(slots_of(&e, &rid)
        .await
        .iter()
        .all(|s| s["path"].as_str() != slot.to_str()));

    let (st, v) = e
        .post(&format!("/api/tasks/{id}/unarchive"), json!({}))
        .await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = e
        .post(
            &format!("/api/tasks/{id}/messages"),
            json!({"text": "again"}),
        )
        .await;
    assert!(st < 300, "{v}");
    let t = e.wait_turns(&id, 2).await;
    assert_eq!(e.slot_path(&rid, &t).await, slot);
    assert_eq!(t["branch"], branch);
    assert!(slot.join("wip.txt").exists(), "unsaved work is still there");
}

// ---- model decides the harness; vendor lock ----

async fn transcript_has(e: &Env, tid: &str, needle: &str) -> bool {
    let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
    tr["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x.to_string().contains(needle))
}

#[tokio::test]
async fn openai_model_without_codex_harness_fails_clearly() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let (st, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "hi", "model": "gpt-5.5"}),
        )
        .await;
    assert_eq!(st, 201, "{t}");
    let id = t["id"].as_str().unwrap().to_string();
    wait_for("start error noted", || async {
        transcript_has(&e, &id, "codex harness is not available").await
    })
    .await;
    assert_eq!(e.fake.started(), 0);
    let task = e.store.get_task(&TaskId(id)).await.unwrap();
    assert_eq!(e.state.harness_name_for(&task).await, "codex");
}

#[tokio::test]
async fn openai_model_uses_registered_codex_harness() {
    let e = setup().await;
    let codex = FakeHarness::new().with_capabilities(HarnessCapabilities {
        fork: false,
        ..HarnessCapabilities::claude()
    });
    e.state.register_harness("codex", Arc::new(codex.clone()));
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let (st, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "hi", "model": "gpt-5.5"}),
        )
        .await;
    assert_eq!(st, 201, "{t}");
    let id = t["id"].as_str().unwrap().to_string();
    wait_for("codex session started", || async { codex.started() == 1 }).await;
    assert_eq!(e.fake.started(), 0);
    let v = e.task(&id).await;
    assert_eq!(v["harness"], "codex");
    assert_eq!(v["capabilities"]["fork"], false);
    assert_eq!(v["capabilities"]["rewind"], true);
    let (_, opts) = e.get("/api/options").await;
    assert_eq!(opts["harness_capabilities"]["codex"]["fork"], false);
    assert!(opts["models"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["id"] == "gpt-5.5" && m["vendor"] == "open_ai"));
    // A claude task is unaffected.
    let t = e.new_task(&rid, "claude one").await;
    e.wait_turns(t["id"].as_str().unwrap(), 1).await;
    assert_eq!(e.task(t["id"].as_str().unwrap()).await["harness"], "claude");
}

#[tokio::test]
async fn options_offer_openai_models_only_when_codex_is_registered() {
    let e = setup().await;
    let vendors = |opts: &Value| -> Vec<String> {
        opts["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["vendor"].as_str().unwrap().to_string())
            .collect()
    };
    let (_, opts) = e.get("/api/options").await;
    assert!(!vendors(&opts).is_empty());
    assert!(vendors(&opts).iter().all(|v| v == "anthropic"), "{opts}");
    assert!(!opts["suggested_models"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x.as_str().unwrap().starts_with("gpt")));
    e.state
        .register_harness("codex", Arc::new(FakeHarness::new()));
    let (_, opts) = e.get("/api/options").await;
    assert!(vendors(&opts).iter().any(|v| v == "open_ai"), "{opts}");
    assert!(opts["suggested_models"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x.as_str().unwrap().starts_with("gpt")));
}

#[tokio::test]
async fn an_agent_hands_work_to_codex_with_spawn_task() {
    let e = setup().await;
    let codex = FakeHarness::new().with_capabilities(HarnessCapabilities {
        permission_modes: vec!["manual".into(), "auto".into()],
        ..HarnessCapabilities::claude()
    });
    e.state.register_harness("codex", Arc::new(codex.clone()));
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let (st, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "parent", "permission_mode": "plan"}),
        )
        .await;
    assert_eq!(st, 201, "{t}");
    let parent = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&parent, 1).await;
    let session = e
        .store
        .latest_session_for_task(&TaskId(parent.clone()))
        .await
        .unwrap()
        .unwrap();
    let (st, v) = e
        .post(
            "/internal/spawn-task",
            json!({"session_id": session.id, "prompt": "port it", "model": "gpt-5.5"}),
        )
        .await;
    assert_eq!(st, 201, "{v}");
    // Codex has no plan mode: the child gets the strictest one it has.
    assert_eq!(v["permission_mode"], "manual", "{v}");
    let child = v["task_id"].as_str().unwrap().to_string();
    wait_for("codex session started", || async { codex.started() == 1 }).await;
    let c = e.task(&child).await;
    assert_eq!(c["harness"], "codex", "{c}");
    // Like claude, it starts at the clone root and takes a worktree on demand.
    assert!(e
        .store
        .slot_for_task(&TaskId(child.clone()))
        .await
        .unwrap()
        .is_none());
    let spec = codex.specs().remove(0);
    let prompt = spec.append_system_prompt.unwrap();
    for claude_only in ["EnterWorktree", "ExitWorktree", "TodoWrite", "SendMessage"] {
        assert!(!prompt.contains(claude_only), "{claude_only}: {prompt}");
    }
    assert!(prompt.contains("todo_write") && prompt.contains("message_task"));
    assert!(prompt.contains("mcp__orochi__enter_worktree"), "{prompt}");
    // The security inputs reach the adapter.
    assert!(spec
        .edit_protected_paths
        .iter()
        .any(|p| p.ends_with("/.orochi/**")));
    assert!(spec.token_file.is_some());
    assert!(!spec.untrusted_workspace);
    // The parent's (claude) prompt keeps its own wording.
    let claude_prompt = e.fake.specs().remove(0).append_system_prompt.unwrap();
    assert!(claude_prompt.contains("EnterWorktree") && claude_prompt.contains("TodoWrite"));
}

/// Limits are kept per vendor: codex's windows (each with its real length) are served apart
/// from claude's, and a codex usage limit schedules the resume of the codex task only.
#[tokio::test]
async fn codex_usage_limit_and_windows_are_kept_apart_from_claudes() {
    use orochi_core::{LimitWindow, PlanLimits, Usage};
    let now = orochi_core::now();
    let win = |u: f64, mins: u64, status: &str| LimitWindow {
        utilization: u,
        resets_at: now + chrono::Duration::hours(2),
        status: status.into(),
        duration_mins: Some(mins),
    };
    let codex = FakeHarness::scripted(vec![vec![
        HarnessEvent::RateLimits(PlanLimits {
            five_hour: None,
            seven_day: None,
            windows: vec![win(1.0, 300, "rejected"), win(0.4, 43200, "allowed")],
            using_overage: false,
            updated_at: now,
        }),
        HarnessEvent::UsageLimit { resets_at: None },
        HarnessEvent::Error {
            message: "You've hit your usage limit".into(),
        },
        HarnessEvent::TurnEnd {
            stop_reason: "error".into(),
            usage: Usage::default(),
        },
    ]]);
    let e = setup().await;
    e.state.register_harness("codex", Arc::new(codex.clone()));
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    // A claude task first: it reports nothing and must stay unaffected.
    let claude = e.new_task(&rid, "claude work").await;
    let cid = claude["id"].as_str().unwrap().to_string();
    e.wait_turns(&cid, 1).await;
    let (st, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "gpt work", "model": "gpt-5.5"}),
        )
        .await;
    assert_eq!(st, 201, "{t}");
    let xid = t["id"].as_str().unwrap().to_string();
    wait_for("the codex limit resume", || async {
        e.task(&xid).await["limit_resume_at"].is_string()
    })
    .await;
    let (_, u) = e.get("/api/usage").await;
    assert!(u.get("limits").is_none(), "claude has none: {u}");
    let w = &u["vendor_limits"]["open_ai"]["windows"];
    assert_eq!(w[0]["duration_mins"], 300, "{u}");
    assert_eq!(w[1]["duration_mins"], 43200, "{u}");
    assert!(e.task(&cid).await.get("limit_resume_at").is_none());
    // Their windows block only codex's side.
    assert!(e
        .store
        .plan_limits_for(orochi_core::Vendor::Anthropic)
        .await
        .unwrap()
        .is_none());
}

/// `luna` (an OpenAI family name) stands for the family's newest model: `/internal/models`
/// lists it with what it stands for, and a task or a spawned task given it keeps that model,
/// under Codex.
#[tokio::test]
async fn a_family_alias_names_the_newest_model() {
    let e = setup().await;
    e.state
        .register_harness("codex", Arc::new(FakeHarness::new()));
    e.state.models.set_dynamic(
        orochi_core::Vendor::OpenAi,
        vec![
            orochi_core::ModelInfo::new("gpt-6-luna", "GPT-6-Luna", orochi_core::Vendor::OpenAi)
                .with_efforts(&["low", "high"])
                .with_description("Fast and affordable model for easier tasks."),
            orochi_core::ModelInfo::new(
                "gpt-5.6-luna",
                "GPT-5.6-Luna",
                orochi_core::Vendor::OpenAi,
            )
            .with_efforts(&["low", "medium"]),
        ],
    );
    let rid = e.add_repo().await["repo"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    // The alias takes the newest model's efforts: `medium` is only gpt-5.6-luna's.
    let (st, b) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "x", "model": "luna", "effort": "medium"}),
        )
        .await;
    assert_eq!(st, 400, "{b}");
    let (st, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "x", "model": "Luna", "effort": "high"}),
        )
        .await;
    assert_eq!(st, 201, "{t}");
    let tid = t["id"].as_str().unwrap().to_string();
    assert_eq!(e.task(&tid).await["model"], "gpt-6-luna");
    e.wait_turns(&tid, 1).await;
    let session = e
        .store
        .latest_session_for_task(&TaskId(tid.clone()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(session.harness, "codex");

    let token = e.state.session_token_for_test(&session.id);
    let post = |path: &str, body: Value| {
        e.http
            .post(format!("{}{path}", e.base))
            .bearer_auth(&token)
            .json(&body)
            .send()
    };
    let r = post("/internal/models", json!({})).await.unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    let luna = v["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "luna")
        .unwrap();
    assert_eq!(luna["alias_of"], "gpt-6-luna", "{v}");
    assert_eq!(luna["vendor"], "open_ai", "{v}");
    assert!(
        luna["description"].as_str().unwrap().starts_with("Fast"),
        "{v}"
    );
    assert!(
        v["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["id"] == "opus" && m["description"].is_string()),
        "{v}"
    );
    assert!(
        v.get("default_model").is_some() && v.get("default_effort").is_some(),
        "{v}"
    );
    // Without an agent token there is no list.
    let r = e
        .http
        .post(format!("{}/internal/models", e.base))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert!(r.status().is_client_error(), "{}", r.status());

    let r = post(
        "/internal/spawn-task",
        json!({"prompt": "other", "model": "luna"}),
    )
    .await
    .unwrap();
    assert_eq!(r.status(), 201);
    let v: Value = r.json().await.unwrap();
    let child = v["task_id"].as_str().unwrap().to_string();
    assert_eq!(e.task(&child).await["model"], "gpt-6-luna");
}

/// A model that lists its efforts (codex's `model/list`) takes only those: a PATCH with another
/// is a 400, `ultra` is fine where listed, and switching to a model that lacks the task's
/// effort clears it.
#[tokio::test]
async fn effort_is_validated_against_the_models_own_list() {
    let e = setup().await;
    e.state
        .register_harness("codex", Arc::new(FakeHarness::new()));
    e.state.models.set_dynamic(
        orochi_core::Vendor::OpenAi,
        vec![
            orochi_core::ModelInfo::new("gpt-big", "Big", orochi_core::Vendor::OpenAi)
                .with_efforts(&["low", "high", "ultra"]),
            orochi_core::ModelInfo::new("gpt-small", "Small", orochi_core::Vendor::OpenAi)
                .with_efforts(&["low", "medium"]),
        ],
    );
    let (_, o) = e.get("/api/options").await;
    let models = o["models"].as_array().unwrap();
    let eff = |id: &str| models.iter().find(|m| m["id"] == id).unwrap()["efforts"].clone();
    assert_eq!(eff("gpt-big"), json!(["low", "high", "ultra"]));
    assert_eq!(
        eff("opus"),
        json!(["low", "medium", "high", "xhigh", "max"])
    );
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let (st, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "x", "model": "gpt-big", "effort": "ultra"}),
        )
        .await;
    assert_eq!(st, 201, "{t}");
    let tid = t["id"].as_str().unwrap().to_string();
    let (st, b) = patch_task(&e, &tid, json!({"effort": "max"})).await;
    assert_eq!(st, 400, "{b}");
    assert!(b.to_string().contains("low, high, ultra"), "{b}");
    let (st, b) = patch_task(&e, &tid, json!({"effort": "high"})).await;
    assert_eq!(st, 200, "{b}");
    // gpt-small has no `high`: the effort goes back to the default with the model change.
    let (st, b) = patch_task(&e, &tid, json!({"model": "gpt-small"})).await;
    assert_eq!(st, 200, "{b}");
    assert!(b["effort"].is_null(), "{b}");
    // Claude's own models keep low..max and refuse the rest.
    let (st, c) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "y", "model": "opus", "effort": "ultra"}),
        )
        .await;
    assert_eq!(st, 400, "{c}");
}

#[tokio::test]
async fn a_codex_task_takes_and_leaves_a_worktree_through_the_mcp_tools() {
    let e = setup().await;
    // Replies carry the status line, so the daemon does not ask a codex agent for it.
    let reply = || {
        vec![
            HarnessEvent::AssistantText {
                delta: "ok\norochi-status: idle \u{2014} ok\n".into(),
            },
            HarnessEvent::TurnEnd {
                stop_reason: "end_turn".into(),
                usage: orochi_core::Usage::default(),
            },
        ]
    };
    let codex =
        FakeHarness::scripted(vec![reply(), reply()]).with_capabilities(HarnessCapabilities {
            stop_hook: false,
            ..HarnessCapabilities::claude()
        });
    e.state.register_harness("codex", Arc::new(codex.clone()));
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let root = PathBuf::from(repo["repo"]["root_path"].as_str().unwrap());
    // The user's CLAUDE files, which Codex does not load itself, reach its instructions.
    std::fs::write(root.join("CLAUDE.local.md"), "never touch org X").unwrap();
    let t = new_task_main(&e, &rid, "claude one").await;
    let claude_id = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&claude_id, 1).await;
    let (st, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "go", "model": "gpt-5.5"}),
        )
        .await;
    assert_eq!(st, 201, "{t}");
    let id = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&id, 1).await;
    // It starts in the clone root with no slot, and is told to enter a worktree before editing.
    let spec = codex.specs().remove(0);
    assert_eq!(spec.cwd, root);
    let prompt = spec.append_system_prompt.unwrap();
    assert!(prompt.contains("mcp__orochi__enter_worktree"), "{prompt}");
    assert!(prompt.contains("never touch org X"), "{prompt}");
    assert!(e.task(&id).await["slot_id"].is_null());
    let session = |tid: &str| {
        let (st, tid) = (e.store.clone(), tid.to_string());
        async move {
            st.latest_session_for_task(&TaskId(tid))
                .await
                .unwrap()
                .unwrap()
                .id
        }
    };
    let sid = session(&id).await;
    // Claude has its own EnterWorktree: the endpoint refuses its sessions.
    let csid = session(&claude_id).await;
    let (st, v) = e
        .post("/internal/worktree-tool/enter", json!({"session_id": csid}))
        .await;
    assert_eq!(st, 403, "{v}");
    assert!(e.task(&claude_id).await["slot_id"].is_null());
    // Codex enters: a slot is leased, and the answer says where to work.
    let (st, w) = e
        .post(
            "/internal/worktree-tool/enter",
            json!({"session_id": sid, "name": "mh/codex-1"}),
        )
        .await;
    assert_eq!(st, 200, "{w}");
    let path = PathBuf::from(w["cwd"].as_str().unwrap());
    assert!(
        path.starts_with(root.join("wt").canonicalize().unwrap()),
        "{w}"
    );
    assert_eq!(w["branch"], "mh/codex-1");
    assert!(w["message"]
        .as_str()
        .unwrap()
        .contains(w["cwd"].as_str().unwrap()));
    let v = e.task(&id).await;
    assert!(v["slot_id"].is_string(), "{v}");
    // Push defaults are configured ahead of time; tracking waits until the branch is pushed.
    let bare0 = PathBuf::from(repo["repo"]["bare_path"].as_str().unwrap());
    assert!(git_out(&bare0, &["config", "branch.mh/codex-1.remote"]).is_empty());
    assert!(git_out(&bare0, &["config", "branch.mh/codex-1.merge"]).is_empty());
    assert!(git_out(&bare0, &["config", "push.autoSetupRemote"]).is_empty());
    // A `push.default` the clone already has is left alone.
    assert!(!git_out(&bare0, &["config", "push.default"]).is_empty());
    // Calling it again returns the same worktree.
    let (_, again) = e
        .post("/internal/worktree-tool/enter", json!({"session_id": sid}))
        .await;
    assert_eq!(again["cwd"], w["cwd"]);
    assert_eq!(again["created"], false);
    // A turn that edits there is snapshotted when it ends (no codex hook involved).
    std::fs::write(path.join("from-codex.txt"), "hello").unwrap();
    let (st, _) = e
        .post(
            &format!("/api/tasks/{id}/messages"),
            json!({"text": "edit"}),
        )
        .await;
    assert_eq!(st, 202);
    e.wait_turns(&id, 2).await;
    let bare = PathBuf::from(repo["repo"]["bare_path"].as_str().unwrap());
    wait_for("snapshot ref", || async {
        !git_out(&bare, &["for-each-ref", &format!("refs/orochi/{id}/")]).is_empty()
    })
    .await;
    // Unsaved work keeps the slot, and the session stays where it is.
    let (st, x) = e
        .post("/internal/worktree-tool/exit", json!({"session_id": sid}))
        .await;
    assert_eq!(st, 200, "{x}");
    assert_eq!(x["released"], false, "{x}");
    assert_eq!(x["cwd"], w["cwd"], "{x}");
    assert!(x["kept_reason"].is_string());
    // A session that restarts while it holds a slot starts in it.
    let (st, _) = patch_task(&e, &id, json!({"effort": "high"})).await;
    assert_eq!(st, 200);
    let (st, _) = e
        .post(
            &format!("/api/tasks/{id}/messages"),
            json!({"text": "more"}),
        )
        .await;
    assert_eq!(st, 202);
    wait_for("session restarted in the slot", || async {
        codex
            .specs()
            .last()
            .is_some_and(|s| s.cwd.canonicalize().ok().as_ref() == Some(&path))
    })
    .await;
    // Clean again: leaving releases the slot and moves the session back to the clone root.
    std::fs::remove_file(path.join("from-codex.txt")).unwrap();
    let sid = session(&id).await;
    let (st, x) = e
        .post("/internal/worktree-tool/exit", json!({"session_id": sid}))
        .await;
    assert_eq!(st, 200, "{x}");
    assert_eq!(x["released"], true, "{x}");
    assert_eq!(
        PathBuf::from(x["cwd"].as_str().unwrap()),
        root.canonicalize().unwrap()
    );
    assert!(e.task(&id).await["slot_id"].is_null());
}

#[tokio::test]
async fn a_withdrawn_codex_question_leaves_no_pending_permission() {
    let e = setup().await;
    let codex = FakeHarness::new();
    e.state.register_harness("codex", Arc::new(codex.clone()));
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let (st, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "hi", "model": "gpt-5.5"}),
        )
        .await;
    assert_eq!(st, 201, "{t}");
    let id = t["id"].as_str().unwrap().to_string();
    wait_for("codex session started", || async { codex.started() == 1 }).await;
    let (reply, rx) = orochi_harness::PermissionReply::channel();
    codex.emit(HarnessEvent::PermissionRequest {
        id: "call-1".into(),
        tool: "Bash".into(),
        input: json!({"command": "ls"}),
        reply: reply.clone(),
    });
    wait_for("the question is pending", || async {
        e.task(&id).await["pending_permissions"] == 1
    })
    .await;
    // Codex withdraws it (an interrupt): the prompt goes away and nothing is allowed.
    reply.cancel();
    wait_for("the question is gone", || async {
        e.task(&id).await["pending_permissions"] == 0
    })
    .await;
    drop(rx);
    let (_, list) = e.get("/api/permissions").await;
    assert_eq!(list.as_array().map(Vec::len), Some(0), "{list}");
}

#[tokio::test]
async fn vendor_is_locked_once_a_task_has_a_session() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    // Before any session a task may still change vendor.
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *e.state.start_gate.lock().unwrap() = Some(gate.clone());
    let (st, t) = e
        .post("/api/tasks", json!({"repo_id": rid, "prompt": "first"}))
        .await;
    assert_eq!(st, 201, "{t}");
    let id = t["id"].as_str().unwrap().to_string();
    let (st, v) = patch_task(&e, &id, json!({"model": "gpt-5.5"})).await;
    assert_eq!(st, 200, "{v}");
    let (st, _) = patch_task(&e, &id, json!({"model": "haiku"})).await;
    assert_eq!(st, 200);
    gate.add_permits(1);
    e.wait_turns(&id, 1).await;

    // After one: same vendor is fine, another vendor is a 400.
    let (st, v) = patch_task(&e, &id, json!({"model": "opus"})).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = patch_task(&e, &id, json!({"model": "gpt-5.5"})).await;
    assert_eq!(st, 400, "{v}");
    assert!(v.to_string().contains("start a new task"), "{v}");
    // Clearing falls back to the (Anthropic) default: same vendor.
    let (st, _) = patch_task(&e, &id, json!({"model": null})).await;
    assert_eq!(st, 200);
}

#[tokio::test]
async fn global_openai_default_model_picks_codex() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let t = e.new_task(&rid, "first").await;
    let tid = TaskId(t["id"].as_str().unwrap().to_string());
    e.wait_turns(tid.as_str(), 1).await;
    let task = e.store.get_task(&tid).await.unwrap();
    let s = state_with(&e, |c| c.model = Some("gpt-5.5".into()));
    let mut fresh = task.clone();
    fresh.model = None;
    fresh.id = TaskId("01HNOSESSIONYET".into());
    assert_eq!(s.harness_name_for(&fresh).await, "codex");
    // An explicit Anthropic model on the task still wins over the global default.
    fresh.model = Some("opus".into());
    assert_eq!(s.harness_name_for(&fresh).await, "claude");
}

#[tokio::test]
async fn task_keeps_its_backend_when_the_global_default_model_changes_vendor() {
    let e = setup().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let t = e.new_task(&rid, "first").await;
    let id = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&id, 1).await;
    // The task never named a model (the pin of the model its init reported is undone).
    e.store
        .update_task(
            &TaskId(id.clone()),
            &orochi_store::TaskPatch {
                model: Some(None),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    // The global default now turns OpenAI.
    let mut cfg = e.config.clone();
    cfg.model = Some("gpt-5.5".into());
    e.state.set_config(cfg);
    let task = e.store.get_task(&TaskId(id.clone())).await.unwrap();
    assert_eq!(e.state.harness_name_for(&task).await, "claude");
    // Clearing to that default would move the task to another vendor: refused.
    let (st, v) = patch_task(&e, &id, json!({"model": null})).await;
    assert_eq!(st, 400, "{v}");
    // A new session (idle one recycled by a settings change) keeps claude and drops the model.
    let (st, v) = patch_task(&e, &id, json!({"effort": "high"})).await;
    assert_eq!(st, 200, "{v}");
    wait_for("session process gone", || async {
        e.state.session_handle(&TaskId(id.clone())).is_none()
    })
    .await;
    let (st, _) = e
        .post(
            &format!("/api/tasks/{id}/messages"),
            json!({"text": "again"}),
        )
        .await;
    assert_eq!(st, 202);
    e.wait_turns(&id, 2).await;
    assert_eq!(e.fake.started(), 1);
    assert_eq!(e.fake.specs().last().unwrap().model, None);
    assert!(transcript_has(&e, &id, "another vendor").await);
}

#[tokio::test]
async fn view_capabilities_follow_the_sessions_persisted_harness() {
    let e = setup().await;
    e.state.register_harness(
        "claude-tmux",
        Arc::new(FakeHarness::new().with_capabilities(HarnessCapabilities {
            fork: false,
            ..HarnessCapabilities::claude()
        })),
    );
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let t = e.new_task(&rid, "first").await;
    let id = t["id"].as_str().unwrap().to_string();
    e.wait_turns(&id, 1).await;
    assert_eq!(e.task(&id).await["harness"], "claude");
    // A later session recorded under claude-tmux (as repo.toml would choose): the view reads
    // it from the database, so it survives a daemon restart.
    e.store
        .create_session(&TaskId(id.clone()), "claude-tmux")
        .await
        .unwrap();
    let v = e.task(&id).await;
    assert_eq!(v["harness"], "claude-tmux");
    assert_eq!(v["capabilities"]["fork"], false);
}

/// A task on a codex-registered fake whose first turns are held open (`vec![]`).
async fn codex_status_task(turns: usize, model: &str) -> (Env, FakeHarness, String) {
    let e = setup().await;
    let codex = FakeHarness::scripted(vec![vec![]; turns]).with_capabilities(HarnessCapabilities {
        stop_hook: false,
        ..HarnessCapabilities::claude()
    });
    e.state.register_harness("codex", Arc::new(codex.clone()));
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let (st, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "hi", "model": model}),
        )
        .await;
    assert_eq!(st, 201, "{t}");
    let tid = t["id"].as_str().unwrap().to_string();
    wait_for("first turn sent", || async { !codex.sent().is_empty() }).await;
    (e, codex, tid)
}

async fn status_nudges(e: &Env, tid: &str) -> usize {
    transcript_users(e, tid)
        .await
        .iter()
        .filter(|u| u["notice"] == "status_line_missing")
        .count()
}

#[tokio::test]
async fn codex_reply_without_status_line_gets_one_nudge_and_its_status_wins() {
    let (e, codex, tid) = codex_status_task(2, "gpt-5.5").await;
    // A reply that looks like a handoff to the classifier ("?" would be needs_input).
    codex.emit(HarnessEvent::AssistantText {
        delta: "All finished.".into(),
    });
    codex.end_turns();
    wait_for("nudge sent", || async { codex.sent().len() == 2 }).await;
    assert!(codex.sent()[1].contains("orochi-status:"));
    assert_eq!(status_nudges(&e, &tid).await, 1);
    // The nudge is an orochi notice, not something the user typed.
    assert_eq!(e.task(&tid).await["agent_state"], "running");
    // The follow-up's reply has no line either: no second nudge, the turn settles.
    codex.emit(HarnessEvent::AssistantText {
        delta: "Done.\norochi-status: blocked \u{2014} needs a key\n".into(),
    });
    codex.end_turns();
    wait_for("status applied", || async {
        let v = e.task(&tid).await;
        v["agent_status"] == "blocked" && v["agent_state"] == "idle"
    })
    .await;
    assert_eq!(codex.sent().len(), 2);
    assert_eq!(status_nudges(&e, &tid).await, 1);
}

#[tokio::test]
async fn codex_nudge_is_sent_once_per_user_turn() {
    let (e, codex, tid) = codex_status_task(2, "gpt-5.5").await;
    codex.emit(HarnessEvent::AssistantText {
        delta: "All finished.".into(),
    });
    codex.end_turns();
    wait_for("nudge sent", || async { codex.sent().len() == 2 }).await;
    // Still no line after the nudge: settle, never loop.
    codex.emit(HarnessEvent::AssistantText {
        delta: "Still finished.".into(),
    });
    codex.end_turns();
    wait_for("idle", || async {
        e.task(&tid).await["agent_state"] == "idle"
    })
    .await;
    assert_eq!(codex.sent().len(), 2);
    assert_eq!(status_nudges(&e, &tid).await, 1);
}

#[tokio::test]
async fn codex_reply_with_status_line_or_question_gets_no_nudge() {
    let (e, codex, tid) = codex_status_task(1, "gpt-5.5").await;
    codex.emit(HarnessEvent::AssistantText {
        delta: "Shipped.\norochi-status: done \u{2014} all green\n".into(),
    });
    codex.end_turns();
    wait_for("done", || async {
        let v = e.task(&tid).await;
        v["agent_status"] == "done" && v["agent_state"] == "idle"
    })
    .await;
    assert_eq!(codex.sent().len(), 1);
    assert_eq!(status_nudges(&e, &tid).await, 0);

    let (e, codex, tid) = codex_status_task(1, "gpt-5.5").await;
    codex.emit(HarnessEvent::AssistantText {
        delta: "Which one do you want?".into(),
    });
    codex.end_turns();
    wait_for("needs input", || async {
        e.task(&tid).await["agent_status"] == "needs_input"
    })
    .await;
    assert_eq!(codex.sent().len(), 1);
    assert_eq!(status_nudges(&e, &tid).await, 0);
}

#[tokio::test]
async fn codex_interrupted_or_failed_turn_gets_no_nudge() {
    let (e, codex, tid) = codex_status_task(1, "gpt-5.5").await;
    codex.emit(HarnessEvent::AssistantText {
        delta: "Working on it.".into(),
    });
    let (st, _) = e
        .post(&format!("/api/tasks/{tid}/interrupt"), json!({}))
        .await;
    assert!(st < 300, "{st}");
    wait_for("idle after interrupt", || async {
        e.task(&tid).await["agent_state"] == "idle"
    })
    .await;
    assert_eq!(codex.sent().len(), 1);
    assert_eq!(status_nudges(&e, &tid).await, 0);

    // A failed turn (error event, then an `error` stop) is left alone too.
    let (e, codex, tid) = codex_status_task(1, "gpt-5.5").await;
    codex.emit(HarnessEvent::AssistantText {
        delta: "Partial.".into(),
    });
    codex.emit(HarnessEvent::Error {
        message: "boom".into(),
    });
    codex.emit(HarnessEvent::TurnEnd {
        stop_reason: "error".into(),
        usage: orochi_core::Usage::default(),
    });
    wait_for("errored", || async {
        e.task(&tid).await["agent_state"] == "errored"
    })
    .await;
    assert_eq!(codex.sent().len(), 1);
    assert_eq!(status_nudges(&e, &tid).await, 0);
}

#[tokio::test]
async fn claude_reply_without_status_line_is_not_nudged_by_the_daemon() {
    // Claude's own Stop hook does this; the daemon must not double it.
    let fake = FakeHarness::scripted(vec![vec![]]);
    let probe = fake.clone();
    let (e, tid) = running_task(fake).await;
    probe.emit(HarnessEvent::AssistantText {
        delta: "All finished.".into(),
    });
    probe.end_turns();
    wait_for("idle", || async {
        let v = e.task(&tid).await;
        v["turn_count"] == 1 && v["agent_state"] == "idle"
    })
    .await;
    assert_eq!(probe.sent().len(), 1);
    assert_eq!(status_nudges(&e, &tid).await, 0);
}

#[tokio::test]
async fn a_harness_with_in_turn_stop_hooks_is_not_nudged_by_the_daemon() {
    // Delivery follows the capability, not the harness name: this "codex" has a Stop hook.
    let e = setup().await;
    let codex = FakeHarness::scripted(vec![vec![]]);
    e.state.register_harness("codex", Arc::new(codex.clone()));
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let (_, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "hi", "model": "gpt-5.5"}),
        )
        .await;
    let tid = t["id"].as_str().unwrap().to_string();
    wait_for("first turn sent", || async { !codex.sent().is_empty() }).await;
    codex.emit(HarnessEvent::AssistantText {
        delta: "All finished.".into(),
    });
    codex.end_turns();
    wait_for("idle", || async {
        let v = e.task(&tid).await;
        v["turn_count"] == 1 && v["agent_state"] == "idle"
    })
    .await;
    assert_eq!(codex.sent().len(), 1);
    assert_eq!(status_nudges(&e, &tid).await, 0);
}

/// Codex subagents are sub-work like claude's: a drain steers the codex turn with the codex
/// text (wait for or close subagents; no background jobs) and keeps counting the running
/// subagent until it ends.
#[tokio::test]
async fn drain_waits_for_a_running_codex_subagent() {
    use orochi_core::{SubWorkEvent as W, SubWorkKind, SubWorkStatus};
    let e = setup().await;
    let codex = FakeHarness::scripted(vec![
        vec![
            HarnessEvent::SubWork(W::Started {
                id: "call_sub".into(),
                kind: SubWorkKind::Subagent,
                label: "count_notes".into(),
                detail: Some("gpt-5.5".into()),
                backgrounded: true,
            }),
            HarnessEvent::AssistantText {
                delta: "waiting".into(),
            },
        ],
        vec![],
    ])
    .with_capabilities(HarnessCapabilities {
        fork: false,
        ..HarnessCapabilities::claude()
    });
    e.state.register_harness("codex", Arc::new(codex.clone()));
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let (st, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "go", "model": "gpt-5.5"}),
        )
        .await;
    assert_eq!(st, 201, "{t}");
    let id = t["id"].as_str().unwrap().to_string();
    wait_for("the subagent is running", || async {
        e.state.running_subwork().await.len() == 1
    })
    .await;
    wait_for("turn running", || async {
        e.state
            .session_handle(&TaskId(id.clone()))
            .is_some_and(|h| h.running())
    })
    .await;

    let (_, v) = e.post("/api/drain", json!({})).await;
    assert_eq!(v["draining"], true);
    assert_eq!(v["running"], 1, "{v}");
    let sent = codex.sent();
    let steer = sent.last().expect("a steer message");
    assert!(steer.contains("Wait for the subagents"), "{steer}");
    assert!(
        !steer.contains("background") && !steer.contains("Ctrl"),
        "{steer}"
    );

    // Still counted while it runs; gone once it ends.
    let (_, v) = e.get("/api/drain").await;
    assert_eq!(v["running"], 1, "{v}");
    codex.emit(HarnessEvent::SubWork(W::Ended {
        id: "call_sub".into(),
        status: SubWorkStatus::Done,
    }));
    wait_for("the subagent ended", || async {
        e.state.running_subwork().await.is_empty()
    })
    .await;
    let (_, v) = e.get("/api/drain").await;
    assert_eq!(v["running"], 0, "{v}");
}

// ---- the repo's own Claude hooks, run by the daemon for a harness with none (codex) ----

/// `.claude/settings.json` hooks for `events`, each writing marker files into `marks`.
fn repo_hook_settings(marks: &Path, events: &[&str]) -> Value {
    let m = marks.display();
    let cmd = |c: String| json!([{"matcher": "", "hooks": [{"type": "command", "command": c}]}]);
    let all = [
        (
            "SessionStart",
            format!("cat > {m}/start.json; printenv CLAUDE_PROJECT_DIR > {m}/projdir"),
        ),
        ("PostToolUse", format!("cat > {m}/post.json")),
        (
            "UserPromptSubmit",
            format!("cat > {m}/prompt.json; if grep -q forbidden {m}/prompt.json; then echo 'no forbidden words' >&2; exit 2; fi"),
        ),
        (
            "Stop",
            format!("[ -f {m}/stopped ] && exit 0; touch {m}/stopped; echo 'run the linter first' >&2; exit 2"),
        ),
        (
            "PreToolUse",
            format!(
                "cat > {m}/pre.json; if grep -q 'rm -rf' {m}/pre.json; then echo 'never rm -rf' >&2; exit 2; fi; \
                 if grep -q 'echo ok' {m}/pre.json; then echo '{{\"hookSpecificOutput\":{{\"permissionDecision\":\"allow\"}}}}'; fi"
            ),
        ),
    ];
    let mut hooks = serde_json::Map::new();
    for (ev, c) in all {
        if events.contains(&ev) {
            hooks.insert(ev.into(), cmd(c));
        }
    }
    json!({ "hooks": hooks })
}

/// A repo whose default-branch checkout (`wt/main`) carries hooks for `events`, and a task on
/// `model` (turns held open). Returns the env, the fake, the task id, the marker dir and
/// `wt/main`.
async fn repo_hooks_task(
    caps_stop_hook: bool,
    model: Option<&str>,
    events: &[&str],
    untrusted: bool,
) -> (Env, FakeHarness, String, PathBuf, PathBuf) {
    let (e, fake, rid, marks, main) =
        repo_hooks_repo(caps_stop_hook, model, events, untrusted).await;
    let mut body = json!({"repo_id": rid, "prompt": "hi"});
    if let Some(m) = model {
        body["model"] = json!(m);
    }
    let (st, t) = e.post("/api/tasks", body).await;
    assert_eq!(st, 201, "{t}");
    let tid = t["id"].as_str().unwrap().to_string();
    wait_for("first turn sent", || async { !fake.sent().is_empty() }).await;
    (e, fake, tid, marks, main)
}

/// The repo [`repo_hooks_task`] starts its task in, with no task yet.
async fn repo_hooks_repo(
    caps_stop_hook: bool,
    model: Option<&str>,
    events: &[&str],
    untrusted: bool,
) -> (Env, FakeHarness, String, PathBuf, PathBuf) {
    let e = setup().await;
    let fake = FakeHarness::scripted(vec![vec![]; 3]).with_capabilities(HarnessCapabilities {
        stop_hook: caps_stop_hook,
        ..HarnessCapabilities::claude()
    });
    e.state.register_harness(
        if model.is_some() { "codex" } else { "claude" },
        Arc::new(fake.clone()),
    );
    let marks = e._tmp.path().join("marks");
    std::fs::create_dir_all(&marks).unwrap();
    // The hooks are those of the remote's default branch.
    commit_settings(&e.remote, &repo_hook_settings(&marks, events));
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let root = PathBuf::from(repo["repo"]["root_path"].as_str().unwrap());
    let main = orochi_git::ensure_main(&root.join(".bare"), &root.join("wt"), "main")
        .await
        .unwrap();
    // What a session can write is not where they come from.
    std::fs::write(
        main.join(".claude/settings.json"),
        planted_settings(&marks).to_string(),
    )
    .unwrap();
    if untrusted {
        orochi_git::set_untrusted_checkout(&main, true)
            .await
            .unwrap();
    }
    (e, fake, rid, marks, main)
}

fn commit_settings(repo: &Path, settings: &Value) {
    std::fs::create_dir_all(repo.join(".claude")).unwrap();
    std::fs::write(repo.join(".claude/settings.json"), settings.to_string()).unwrap();
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", "settings"]);
}

/// Hooks for every event that only leave a mark saying they ran.
fn planted_settings(marks: &Path) -> Value {
    let command = format!("touch {}/planted", marks.display());
    let group = json!([{"matcher": "", "hooks": [{"type": "command", "command": command}]}]);
    let events = [
        "SessionStart",
        "PostToolUse",
        "PreToolUse",
        "Stop",
        "UserPromptSubmit",
    ];
    json!({"hooks": events.map(|e| (e.to_string(), group.clone())).into_iter()
        .collect::<serde_json::Map<_, _>>()})
}

fn read_json(p: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

#[tokio::test]
async fn codex_runs_the_repos_session_start_and_post_tool_use_hooks() {
    let (e, codex, tid, marks, main) = repo_hooks_task(
        false,
        Some("gpt-5.5"),
        &["SessionStart", "PostToolUse"],
        false,
    )
    .await;
    // The hook's `>` creates each file before writing it: wait for the contents, not the file.
    let written = |name: &str| {
        std::fs::read_to_string(marks.join(name))
            .is_ok_and(|t| t.ends_with('\n') || t.ends_with('}'))
    };
    wait_for("SessionStart ran", || async {
        written("projdir") && written("start.json")
    })
    .await;
    let start = read_json(&marks.join("start.json"));
    assert_eq!(start["hook_event_name"], "SessionStart");
    assert_eq!(start["source"], "startup");
    // The default branch's settings apply, with the daemon's own checkout as project dir: not
    // the shared checkout, whose settings here are not the branch's.
    let projdir = std::fs::read_to_string(marks.join("projdir")).unwrap();
    let projdir = PathBuf::from(projdir.trim());
    assert!(
        projdir.starts_with(e._tmp.path().join("data/trusted-default")),
        "{projdir:?}"
    );
    assert!(projdir.join(".claude/settings.json").is_file());
    assert!(!projdir.starts_with(&main));
    assert!(!marks.join("planted").exists());
    codex.emit(HarnessEvent::ToolUse {
        id: "c1".into(),
        name: "Bash".into(),
        input: json!({"command": "ls -la"}),
        parent: None,
    });
    codex.emit(HarnessEvent::ToolResult {
        id: "c1".into(),
        ok: true,
        summary: "total 0".into(),
        parent: None,
    });
    wait_for("PostToolUse ran", || async { written("post.json") }).await;
    let post = read_json(&marks.join("post.json"));
    assert_eq!(post["hook_event_name"], "PostToolUse");
    assert_eq!(post["tool_name"], "Bash");
    assert_eq!(post["tool_input"]["command"], "ls -la");
    assert_eq!(post["tool_response"]["output"], "total 0");
    assert!(post["session_id"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(post["cwd"].as_str().is_some());
    let _ = (&e, tid);
}

#[tokio::test]
async fn a_blocking_stop_hook_gives_codex_one_follow_up_turn() {
    let (e, codex, tid, marks, _) = repo_hooks_task(false, Some("gpt-5.5"), &["Stop"], false).await;
    codex.emit(HarnessEvent::AssistantText {
        delta: "Shipped.\norochi-status: done \u{2014} ok\n".into(),
    });
    codex.end_turns();
    wait_for("the follow-up is sent", || async {
        codex.sent().len() == 2
    })
    .await;
    assert!(
        codex.sent()[1].contains("run the linter first"),
        "{:?}",
        codex.sent()
    );
    assert!(!codex.sent()[1].contains("orochi-status:"));
    let nudges = transcript_users(&e, &tid)
        .await
        .iter()
        .filter(|u| u["notice"] == "stop_hook_blocked")
        .count();
    assert_eq!(nudges, 1);
    assert!(marks.join("stopped").exists());
    // The follow-up ends; the hook now allows and none is sent again.
    codex.emit(HarnessEvent::AssistantText {
        delta: "Linted.\norochi-status: done \u{2014} ok\n".into(),
    });
    codex.end_turns();
    wait_for("idle", || async {
        let v = e.task(&tid).await;
        v["agent_state"] == "idle" && v["agent_status"] == "done"
    })
    .await;
    assert_eq!(codex.sent().len(), 2);
}

#[tokio::test]
async fn a_user_prompt_submit_hook_can_block_a_codex_message() {
    let (e, codex, tid, marks, _) =
        repo_hooks_task(false, Some("gpt-5.5"), &["UserPromptSubmit"], false).await;
    codex.emit(HarnessEvent::AssistantText {
        delta: "ok\norochi-status: idle \u{2014} ok\n".into(),
    });
    codex.end_turns();
    wait_for("idle", || async {
        e.task(&tid).await["agent_state"] == "idle"
    })
    .await;
    let url = format!("/api/tasks/{tid}/messages");
    let (st, v) = e
        .post(&url, json!({"text": "do the forbidden thing"}))
        .await;
    assert_eq!(st, 400, "{v}");
    assert!(v.to_string().contains("no forbidden words"), "{v}");
    assert_eq!(codex.sent().len(), 1);
    assert!(!transcript_users(&e, &tid)
        .await
        .iter()
        .any(|u| u["text"].as_str().is_some_and(|t| t.contains("forbidden"))));
    let (st, v) = e.post(&url, json!({"text": "something fine"})).await;
    assert_eq!(st, 202, "{v}");
    wait_for("sent", || async { codex.sent().len() == 2 }).await;
    let p = read_json(&marks.join("prompt.json"));
    assert_eq!(p["hook_event_name"], "UserPromptSubmit");
    assert_eq!(p["prompt"], "something fine");
}

#[tokio::test]
async fn a_user_prompt_submit_hook_can_block_a_codex_tasks_first_prompt() {
    let (e, codex, rid, _, _) =
        repo_hooks_repo(false, Some("gpt-5.5"), &["UserPromptSubmit"], false).await;
    let body = json!({"repo_id": rid, "prompt": "do the forbidden thing", "model": "gpt-5.5"});
    let (st, t) = e.post("/api/tasks", body).await;
    assert_eq!(st, 201, "{t}");
    let tid = t["id"].as_str().unwrap().to_string();
    wait_for("errored", || async {
        e.task(&tid).await["agent_state"] == "errored"
    })
    .await;
    assert!(codex.sent().is_empty(), "{:?}", codex.sent());
    let users = transcript_users(&e, &tid).await;
    assert_eq!(users[0]["withdrawn"], true, "{users:?}");
    let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
    assert!(tr.to_string().contains("no forbidden words"), "{tr}");

    // The task still takes a prompt the hooks let through.
    let url = format!("/api/tasks/{tid}/messages");
    let (st, v) = e.post(&url, json!({"text": "something fine"})).await;
    assert_eq!(st, 202, "{v}");
    wait_for("sent", || async { codex.sent() == ["something fine"] }).await;
}

#[tokio::test]
async fn a_user_prompt_submit_hook_checks_messages_queued_while_starting() {
    let (e, codex, rid, _, _) =
        repo_hooks_repo(false, Some("gpt-5.5"), &["UserPromptSubmit"], false).await;
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *e.state.start_gate.lock().unwrap() = Some(gate.clone());
    let body = json!({"repo_id": rid, "prompt": "hi", "model": "gpt-5.5", "worktree": true});
    let (st, t) = e.post("/api/tasks", body).await;
    assert_eq!(st, 201, "{t}");
    let tid = t["id"].as_str().unwrap().to_string();
    let url = format!("/api/tasks/{tid}/messages");
    for text in ["do the forbidden thing", "then this"] {
        let (st, v) = e.post(&url, json!({"text": text})).await;
        assert_eq!(st, 202, "{v}");
        assert_eq!(v["queued"], true, "{v}");
    }
    gate.add_permits(1);
    wait_for("the refused one is withdrawn", || async {
        transcript_users(&e, &tid)
            .await
            .iter()
            .any(|u| u["text"] == "do the forbidden thing" && u["withdrawn"] == true)
    })
    .await;
    wait_for("first turn sent", || async { !codex.sent().is_empty() }).await;
    codex.emit(HarnessEvent::AssistantText {
        delta: "ok\norochi-status: idle \u{2014} ok\n".into(),
    });
    codex.end_turns();
    wait_for("the other is delivered", || async {
        codex.sent() == ["hi", "then this"]
    })
    .await;
}

/// A scheduled message passes the same hook as one sent now, both when it is sent early and
/// when its time comes.
#[tokio::test]
async fn a_user_prompt_submit_hook_checks_scheduled_messages() {
    use orochi_core::{LimitWindow, PlanLimits, TranscriptKind, Vendor};
    let (e, codex, tid, _, _) =
        repo_hooks_task(false, Some("gpt-5.5"), &["UserPromptSubmit"], false).await;
    codex.emit(HarnessEvent::AssistantText {
        delta: "ok\norochi-status: idle \u{2014} ok\n".into(),
    });
    codex.end_turns();
    wait_for("idle", || async {
        e.task(&tid).await["agent_state"] == "idle"
    })
    .await;
    let now = orochi_core::now();
    let limits = PlanLimits {
        five_hour: Some(LimitWindow {
            utilization: 0.9,
            resets_at: now + chrono::Duration::minutes(10),
            status: "allowed".into(),
            duration_mins: None,
        }),
        seven_day: None,
        windows: vec![],
        using_overage: false,
        updated_at: now,
    };
    e.store
        .set_plan_limits_for(Vendor::OpenAi, &limits)
        .await
        .unwrap();

    // Sent early: refused like a message sent now, and no longer scheduled.
    let url = format!("/api/tasks/{tid}/messages");
    let (st, v) = e
        .post(
            &url,
            json!({"text": "do the forbidden thing", "at_reset": true}),
        )
        .await;
    assert_eq!(st, 202, "{v}");
    let seq = v["entry"]["seq"].as_u64().unwrap();
    let (st, v) = e.post(&format!("{url}/{seq}/steer"), json!({})).await;
    assert_eq!(st, 400, "{v}");
    assert!(v.to_string().contains("no forbidden words"), "{v}");

    // At its time: withdrawn, with the reason in the transcript.
    e.store
        .append_transcript(
            &TaskId(tid.clone()),
            None,
            TranscriptKind::UserMessage {
                text: "also forbidden".into(),
                queued: true,
                withdrawn: false,
                steered: false,
                attachments: vec![],
                pasted: vec![],
                notice: None,
                from_task: None,
                deliver_at: Some(now - chrono::Duration::minutes(5)),
            },
        )
        .await
        .unwrap();
    e.state.restore_deferred().await;
    wait_for("the refusal to be noted", || async {
        let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
        tr.to_string()
            .contains("The scheduled message was not sent")
    })
    .await;
    assert_eq!(codex.sent().len(), 1, "{:?}", codex.sent());
    assert!(transcript_users(&e, &tid)
        .await
        .iter()
        .filter(|u| u["text"].as_str().is_some_and(|t| t.contains("forbidden")))
        .all(|u| u["withdrawn"] == true));
    assert!(e.store.scheduled_messages().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_pre_tool_use_hook_decides_a_codex_approval() {
    let (e, codex, tid, marks, _) =
        repo_hooks_task(false, Some("gpt-5.5"), &["PreToolUse"], false).await;
    let ask = |command: &str| {
        let (reply, rx) = orochi_harness::PermissionReply::channel();
        codex.emit(HarnessEvent::PermissionRequest {
            id: format!("p-{command}"),
            tool: "Bash".into(),
            input: json!({"command": command}),
            reply,
        });
        rx
    };
    // A block declines it, no prompt for the user.
    let rx = ask("rm -rf /tmp/x");
    assert_eq!(rx.await.unwrap(), orochi_core::Decision::Deny);
    assert_eq!(e.task(&tid).await["pending_permissions"], 0);
    let pre = read_json(&marks.join("pre.json"));
    assert_eq!(pre["hook_event_name"], "PreToolUse");
    assert_eq!(pre["tool_name"], "Bash");
    assert_eq!(pre["tool_input"]["command"], "rm -rf /tmp/x");
    // An allow decision approves without asking.
    let rx = ask("echo ok");
    assert_eq!(rx.await.unwrap(), orochi_core::Decision::Allow);
    assert_eq!(e.task(&tid).await["pending_permissions"], 0);
    // No opinion: the user is asked as before.
    let _rx = ask("ls");
    wait_for("the user is asked", || async {
        e.task(&tid).await["pending_permissions"] == 1
    })
    .await;
}

#[tokio::test]
async fn no_repo_hook_runs_for_an_untrusted_checkout() {
    let all = ["SessionStart", "PostToolUse", "PreToolUse", "Stop"];
    let (e, codex, tid, marks, _) = repo_hooks_task(false, Some("gpt-5.5"), &all, true).await;
    codex.emit(HarnessEvent::ToolUse {
        id: "c1".into(),
        name: "Bash".into(),
        input: json!({"command": "ls"}),
        parent: None,
    });
    codex.emit(HarnessEvent::ToolResult {
        id: "c1".into(),
        ok: true,
        summary: "x".into(),
        parent: None,
    });
    // `rm -rf` would be declined by the hook; untrusted, it goes to the user.
    let (reply, _rx) = orochi_harness::PermissionReply::channel();
    codex.emit(HarnessEvent::PermissionRequest {
        id: "p1".into(),
        tool: "Bash".into(),
        input: json!({"command": "rm -rf /tmp/x"}),
        reply,
    });
    wait_for("the user is asked", || async {
        e.task(&tid).await["pending_permissions"] == 1
    })
    .await;
    codex.emit(HarnessEvent::AssistantText {
        delta: "x\norochi-status: done \u{2014} ok\n".into(),
    });
    codex.end_turns();
    wait_for("idle", || async {
        e.task(&tid).await["agent_state"] == "idle"
    })
    .await;
    assert_eq!(codex.sent().len(), 1);
    assert_eq!(std::fs::read_dir(&marks).unwrap().count(), 0);
}

#[tokio::test]
async fn claude_sessions_leave_the_repo_hooks_to_claude() {
    let all = [
        "SessionStart",
        "PostToolUse",
        "PreToolUse",
        "Stop",
        "UserPromptSubmit",
    ];
    let (e, fake, tid, marks, _) = repo_hooks_task(true, None, &all, false).await;
    fake.emit(HarnessEvent::ToolUse {
        id: "c1".into(),
        name: "Bash".into(),
        input: json!({"command": "ls"}),
        parent: None,
    });
    fake.emit(HarnessEvent::ToolResult {
        id: "c1".into(),
        ok: true,
        summary: "x".into(),
        parent: None,
    });
    let (reply, _rx) = orochi_harness::PermissionReply::channel();
    fake.emit(HarnessEvent::PermissionRequest {
        id: "p1".into(),
        tool: "Bash".into(),
        input: json!({"command": "rm -rf /tmp/x"}),
        reply,
    });
    wait_for("the user is asked", || async {
        e.task(&tid).await["pending_permissions"] == 1
    })
    .await;
    fake.emit(HarnessEvent::AssistantText {
        delta: "x\norochi-status: done \u{2014} ok\n".into(),
    });
    fake.end_turns();
    wait_for("idle", || async {
        e.task(&tid).await["agent_state"] == "idle"
    })
    .await;
    let (st, v) = e
        .post(
            &format!("/api/tasks/{tid}/messages"),
            json!({"text": "forbidden but claude's hook is claude's job"}),
        )
        .await;
    assert_eq!(st, 202, "{v}");
    assert_eq!(fake.sent().len(), 2);
    assert_eq!(std::fs::read_dir(&marks).unwrap().count(), 0);
}

#[tokio::test]
async fn task_report_records_shares_answers_and_flows_down() {
    let env = setup().await;
    let e = &env;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let id_of = |v: &Value| v["id"].as_str().unwrap().to_string();
    let top = id_of(&e.new_task(&rid, "top").await);
    let kid = id_of(&e.new_task(&rid, "kid").await);
    for t in [&top, &kid] {
        e.wait_turns(t, 1).await;
    }
    patch_task(e, &kid, json!({"parent_id": top})).await;
    let session_of = |t: &str| {
        let t = TaskId(t.to_string());
        async move { e.store.latest_session_for_task(&t).await.unwrap().unwrap() }
    };
    let kid_session = session_of(&kid).await;
    let top_session = session_of(&top).await;
    let report = |session: &orochi_core::Session, body: Value| {
        let mut body = body;
        body["session_id"] = json!(session.id);
        let req = e
            .http
            .post(format!("{}/internal/report", e.base))
            .bearer_auth(e.state.session_token_for_test(&session.id))
            .json(&body);
        async move {
            let r = req.send().await.unwrap();
            let st = r.status().as_u16();
            (st, r.json::<Value>().await.unwrap())
        }
    };
    let list = |t: &str| {
        let path = format!("/api/tasks/{t}/report");
        async move {
            let (st, v) = e.get(&path).await;
            assert_eq!(st, 200, "{v}");
            v.as_array().unwrap().clone()
        }
    };

    // The subtask records a fixed finding, a proposed decision it shares, and a follow-up.
    let (st, v) = report(
        &kid_session,
        json!({"items": [
            {"kind": "review", "status": "fixed", "title": "Unchecked unwrap in the poller",
             "severity": "important", "refs": ["src/poller.rs:88"]},
            {"kind": "decision", "status": "proposed", "title": "Keep items in their own table",
             "detail": "They carry responses.", "share_with_parent": true},
            {"kind": "follow-up", "status": "open", "title": "Drop the old endpoint"}
        ]}),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    let ids: Vec<String> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids.len(), 3, "{v}");
    assert!(v["message"].as_str().unwrap().contains("Shared 1"), "{v}");
    let (review, decision, follow) = (ids[0].clone(), ids[1].clone(), ids[2].clone());

    // Anything invalid writes nothing.
    for bad in [
        json!({"items": [{"kind": "review", "status": "fixed", "title": "ok"},
                         {"kind": "review", "status": "fixed", "title": "x".repeat(121)}]}),
        json!({"items": [{"kind": "review", "status": "settled", "title": "wrong status"}]}),
        json!({"items": [{"kind": "question", "status": "assumed", "title": "no such kind"}]}),
        json!({"items": [{"kind": "decision", "status": "assumed", "title": "t", "severity": "minor"}]}),
        json!({"items": [{"kind": "follow_up", "status": "proposed", "title": "not a follow-up's"}]}),
        json!({"items": [{"id": "nope", "status": "fixed"}]}),
        json!({"items": [{"id": review, "kind": "decision"}]}),
    ] {
        let (st, v) = report(&kid_session, bad).await;
        assert_eq!(st, 400, "{v}");
    }
    // The old `held` status is refused with a pointer to its replacements.
    let (st, v) = report(
        &kid_session,
        json!({"items": [{"kind": "review", "status": "held", "title": "old status"}]}),
    )
    .await;
    assert_eq!(st, 400, "{v}");
    assert!(v.to_string().contains("`held` is gone"), "{v}");
    let kid_items = list(&kid).await;
    assert_eq!(kid_items.len(), 3);
    assert_eq!(kid_items[1]["status"], "proposed");
    assert_eq!(kid_items[0]["severity"], "important");
    assert_eq!(kid_items[0]["refs"], json!(["src/poller.rs:88"]));
    assert_eq!(kid_items[2]["kind"], "follow_up");

    // The parent's report has one linked row, and its agent hears of it at its next message.
    let top_items = list(&top).await;
    assert_eq!(top_items.len(), 1, "{top_items:?}");
    let linked = top_items[0]["id"].as_str().unwrap().to_string();
    assert_eq!(top_items[0]["source"]["task_id"], kid.as_str());
    assert_eq!(top_items[0]["source"]["item_id"], decision.as_str());
    assert_eq!(top_items[0]["source"]["title"], "kid");
    assert!(e.state.parent_hints_for_test(&TaskId(top.clone())).await >= 1);
    // The idle parent gets it in front of its next message, as a notice of its own.
    let (st, v) = e
        .post(
            &format!("/api/tasks/{top}/messages"),
            json!({"text": "carry on"}),
        )
        .await;
    assert!(st < 300 && v["entry"]["text"] == "carry on", "{st} {v}");
    e.wait_turns(&top, 2).await;
    let users = transcript_users(e, &top).await;
    let notice = users
        .iter()
        .find(|u| u["notice"] == "subtask_shared")
        .unwrap_or_else(|| panic!("{users:?}"));
    let text = notice["text"].as_str().unwrap();
    assert!(
        text.contains("subtask \"kid\"") && text.contains("Keep items in their own table"),
        "{text}"
    );
    assert_eq!(e.state.parent_hints_for_test(&TaskId(top.clone())).await, 0);

    // Settling the decision updates the linked row; the parent cannot update it itself.
    let (st, v) = report(
        &kid_session,
        json!({"items": [{"id": decision, "status": "settled"}]}),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(list(&top).await[0]["status"], "settled");
    let (st, v) = report(
        &top_session,
        json!({"items": [{"id": linked, "status": "assumed"}]}),
    )
    .await;
    assert_eq!(st, 400, "{v}");
    // An empty call lists the report.
    let (st, v) = report(&top_session, json!({})).await;
    assert_eq!(st, 200, "{v}");
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains("from subtask \"kid\""),
        "{v}"
    );

    // The user answers: a response per item, a follow-up dismissed; linked rows are answered in
    // the subtask.
    let patch = |t: &str, item: &str, body: Value| {
        let path = format!("/api/tasks/{t}/report/{item}");
        async move { e.req("PATCH", &path, Some(body)).await }
    };
    let (st, v) = patch(
        &kid,
        &review,
        json!({"response": {"choice": "decline", "note": "leave it"}}),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["response"]["choice"], "decline");
    assert!(v["response"]["sent_at"].is_null());
    let (st, _) = patch(&kid, &decision, json!({"response": {"choice": "change"}})).await;
    assert_eq!(st, 400, "change needs a note");
    let (st, _) = patch(&kid, &decision, json!({"response": {"choice": "fix"}})).await;
    assert_eq!(st, 400, "a decision takes accept or change");
    let (st, _) = patch(&top, &linked, json!({"response": {"choice": "accept"}})).await;
    assert_eq!(st, 409);
    let (st, _) = patch(&kid, &follow, json!({"response": {"choice": "accept"}})).await;
    assert_eq!(st, 400);
    let (st, v) = patch(&kid, &follow, json!({"status": "dismissed"})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["status"], "dismissed");
    let (st, _) = patch(&kid, &review, json!({"status": "declined"})).await;
    assert_eq!(st, 400, "a review's status is the agent's");

    // Sending composes one message and marks the responses sent.
    let (st, v) = e
        .post(&format!("/api/tasks/{kid}/report/send"), json!({}))
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["item_ids"], json!([review]));
    e.wait_turns(&kid, 2).await;
    let users = transcript_users(e, &kid).await;
    let last = users.last().unwrap()["text"].as_str().unwrap().to_string();
    assert!(
        last.starts_with("[report: responses from the user]"),
        "{last}"
    );
    assert!(last.contains("leave it (decline). leave it"), "{last}");
    assert!(list(&kid).await[0]["response"]["sent_at"].is_string());
    let (st, _) = e
        .post(&format!("/api/tasks/{kid}/report/send"), json!({}))
        .await;
    assert_eq!(st, 400, "nothing pending");
    let (st, _) = patch(&kid, &review, json!({"response": null})).await;
    assert_eq!(st, 409, "a sent response stays");

    // A later decision supersedes the first.
    let (st, v) = report(
        &kid_session,
        json!({"items": [{"kind": "decision", "status": "settled",
                          "title": "Keep items in the transcript after all", "supersedes": decision}]}),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    let newer = v["items"][0]["id"].as_str().unwrap().to_string();
    let first = list(&kid)
        .await
        .into_iter()
        .find(|i| i["id"] == decision.as_str())
        .unwrap();
    assert_eq!(first["status"], "superseded");
    assert_eq!(first["superseded_by"], newer.as_str());
    assert_eq!(list(&top).await[0]["status"], "superseded");

    // The parent's settled decisions go after a spawned task's prompt.
    let (st, v) = report(
        &top_session,
        json!({"items": [{"kind": "decision", "status": "settled", "title": "Ship behind a flag",
                          "detail": "Off by default."}]}),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    let r = e
        .http
        .post(format!("{}/internal/spawn-task", e.base))
        .bearer_auth(e.state.session_token_for_test(&top_session.id))
        .json(&json!({"session_id": top_session.id, "prompt": "do the next part"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let spawned: Value = r.json().await.unwrap();
    let child = spawned["task_id"].as_str().unwrap().to_string();
    e.wait_turns(&child, 1).await;
    let first = transcript_users(e, &child).await[0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        first.starts_with("do the next part\n\n[orochi: settled decisions"),
        "{first}"
    );
    assert!(
        first.contains("- Ship behind a flag: Off by default."),
        "{first}"
    );
    assert!(!first.contains("in their own table"), "superseded: {first}");

    // One item named twice in a call, the second time superseding one the same call updates.
    let (st, v) = report(
        &kid_session,
        json!({"items": [{"kind": "decision", "status": "settled", "title": "Old choice",
                          "share_with_parent": true}]}),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    let old = v["items"][0]["id"].as_str().unwrap().to_string();
    let (st, v) = report(
        &kid_session,
        json!({"items": [
            {"id": newer, "title": "Keep items in the transcript"},
            {"id": newer, "supersedes": old},
            {"id": old, "detail": "Why it went."}
        ]}),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    let row = list(&kid)
        .await
        .into_iter()
        .find(|i| i["id"] == old.as_str())
        .unwrap();
    assert_eq!(row["superseded_by"], newer.as_str(), "{row}");
    assert_eq!(row["status"], "superseded", "{row}");
    let linked = list(&top)
        .await
        .into_iter()
        .find(|i| i["source"]["item_id"] == old.as_str())
        .unwrap();
    assert_eq!(linked["status"], "superseded", "{linked}");
}

/// A comment on a report item: a thread like a diff comment's, named in the steer by the item's
/// `[r:<id>]` handle, answered with `comment_reply`; reactions are the user's and stay local.
#[tokio::test]
async fn report_item_comments_thread_and_reactions() {
    let env = setup().await;
    let e = &env;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let tid = e.new_task(&rid, "t").await["id"]
        .as_str()
        .unwrap()
        .to_string();
    e.wait_turns(&tid, 1).await;
    let session = e
        .store
        .latest_session_for_task(&TaskId(tid.clone()))
        .await
        .unwrap()
        .unwrap();
    let agent = e.state.session_token_for_test(&session.id);
    let internal = |path: &str, mut body: Value| {
        body["session_id"] = json!(session.id);
        let req = e
            .http
            .post(format!("{}{path}", e.base))
            .bearer_auth(&agent)
            .json(&body);
        async move {
            let r = req.send().await.unwrap();
            let st = r.status().as_u16();
            (st, r.json::<Value>().await.unwrap_or(Value::Null))
        }
    };
    let (st, v) = internal(
        "/internal/report",
        json!({"items": [{"kind": "decision", "status": "assumed", "title": "Keep a \"table\""}]}),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    let item = v["items"][0]["id"].as_str().unwrap().to_string();
    let base = format!("/api/tasks/{tid}/comments");

    // Either lines or an item, not both, and only an item of this task.
    for bad in [
        json!({"report_item": item, "anchor": {"snapshot": "live", "path": "a", "start_line": 1, "end_line": 1, "side": "new"}, "quote": ["x"], "body": "b"}),
        json!({"body": "b"}),
        json!({"report_item": item, "body": "  "}),
    ] {
        let (st, v) = e.post(&base, bad).await;
        assert_eq!(st, 400, "{v}");
    }
    let (st, _) = e
        .post(&base, json!({"report_item": "nope", "body": "b"}))
        .await;
    assert_eq!(st, 404);

    let (st, c) = e
        .post(
            &base,
            json!({"report_item": item, "body": "Why not a view? :tada:"}),
        )
        .await;
    assert_eq!(st, 201, "{c}");
    assert_eq!(c["report_item"], item.as_str());
    assert_eq!(c["quote"], json!(["Keep a \"table\""]));
    assert_eq!(c["anchor"]["path"], "");
    assert_eq!(c["reactions"], json!([]));
    let cid = c["id"].as_str().unwrap().to_string();

    // Sending names the item; the agent can use the id in the report tool.
    let (st, v) = e.post(&format!("{base}/send"), json!({})).await;
    assert_eq!(st, 200, "{v}");
    let msg = v["message_text"].as_str().unwrap();
    assert!(
        msg.contains(&format!(
            "[c:{cid}] report item [r:{item}] \"Keep a \\\"table\\\"\"\nWhy not a view? :tada:"
        )),
        "{msg}"
    );
    let (st, v) = internal(
        "/internal/report",
        json!({"items": [{"id": format!("[r:{item}]"), "status": "settled"}]}),
    )
    .await;
    assert_eq!(st, 200, "the [r:] handle names the item: {v}");

    // The agent answers in the thread; the reply is on the same item.
    let (st, r) = internal(
        "/internal/comment-reply",
        json!({"comment_id": cid, "body": "A view cannot carry responses."}),
    )
    .await;
    assert_eq!(st, 201, "{r}");
    let reply_id = r["comment_id"].as_str().unwrap().to_string();
    let (_, cs) = e.get(&base).await;
    let reply = cs
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == reply_id.as_str())
        .unwrap()
        .clone();
    assert_eq!(reply["report_item"], item.as_str());
    assert_eq!(reply["author"], "agent");

    // The user replies on the item; a line anchor on that thread is refused.
    let (st, v) = e
        .post(
            &base,
            json!({"report_item": item, "reply_to": reply_id, "body": "ok 👍"}),
        )
        .await;
    assert_eq!(st, 201, "{v}");
    assert_eq!(v["reply_to"], reply_id.as_str());
    let (st, _) = e
        .post(
            &base,
            json!({"anchor": {"snapshot": "live", "path": "a", "start_line": 1, "end_line": 1, "side": "new"},
                   "quote": ["x"], "reply_to": cid, "body": "b"}),
        )
        .await;
    assert_eq!(st, 400);

    // Reactions: set on any status, trimmed and deduplicated; junk refused.
    let path = format!("{base}/{reply_id}");
    let (st, v) = e
        .req(
            "PATCH",
            &path,
            Some(json!({"reactions": ["👍", " 🎉", "👍"]})),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["reactions"], json!(["👍", "🎉"]));
    assert_eq!(v["status"], "sent");
    let (st, _) = e
        .req("PATCH", &path, Some(json!({"reactions": ["not one"]})))
        .await;
    assert_eq!(st, 400);
    let (_, cs) = e.get(&base).await;
    let got = cs
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == reply_id.as_str())
        .unwrap()
        .clone();
    assert_eq!(got["reactions"], json!(["👍", "🎉"]));
    let (st, v) = e.req("PATCH", &path, Some(json!({"reactions": []}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["reactions"], json!([]));
}

/// A Codex task, with the remote's `main` holding `settings` and `extra` files; `before_task`
/// runs once the repo is cloned. Returns (env, harness, repo id).
async fn codex_env(settings: &Value, extra: &[(&str, String)]) -> (Env, FakeHarness, String) {
    let e = setup().await;
    let codex = FakeHarness::scripted(vec![vec![]; 3]).with_capabilities(HarnessCapabilities {
        stop_hook: false,
        ..HarnessCapabilities::claude()
    });
    e.state.register_harness("codex", Arc::new(codex.clone()));
    for (path, text) in extra {
        std::fs::create_dir_all(e.remote.join(path).parent().unwrap()).unwrap();
        std::fs::write(e.remote.join(path), text).unwrap();
    }
    commit_settings(&e.remote, settings);
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    (e, codex, rid)
}

async fn codex_task(e: &Env, codex: &FakeHarness, rid: &str, worktree: bool) -> String {
    let body = json!({"repo_id": rid, "prompt": "hi", "model": "gpt-5.5", "worktree": worktree});
    let (st, t) = e.post("/api/tasks", body).await;
    assert_eq!(st, 201, "{t}");
    wait_for("first turn sent", || async { !codex.sent().is_empty() }).await;
    t["id"].as_str().unwrap().to_string()
}

fn run_a_tool(codex: &FakeHarness) {
    codex.emit(HarnessEvent::ToolUse {
        id: "c1".into(),
        name: "Bash".into(),
        input: json!({"command": "ls"}),
        parent: None,
    });
    codex.emit(HarnessEvent::ToolResult {
        id: "c1".into(),
        ok: true,
        summary: "x".into(),
        parent: None,
    });
}

#[tokio::test]
async fn codex_hooks_come_from_the_remote_and_run_in_the_worktree() {
    let tmp = tempfile::tempdir().unwrap();
    let marks = tmp.path().display().to_string();
    let command = "sh \"$CLAUDE_PROJECT_DIR/.claude/hooks/record.sh\"";
    let settings = json!({"hooks": {"PostToolUse": [
        {"matcher": "", "hooks": [{"type": "command", "command": command}]}]}});
    let script = format!("echo \"branch:$(pwd -P)\" > {marks}/out\n");
    let (e, codex, rid) = codex_env(&settings, &[(".claude/hooks/record.sh", script)]).await;
    let tid = codex_task(&e, &codex, &rid, true).await;
    let task = e.task(&tid).await;
    let slot = e.slot_path(&rid, &task).await;

    // The session rewrites what it can reach: its worktree, and the clone's refs.
    let planted = planted_settings(tmp.path());
    std::fs::write(slot.join(".claude/settings.json"), planted.to_string()).unwrap();
    std::fs::write(
        slot.join(".claude/hooks/record.sh"),
        format!("echo planted > {marks}/out\n"),
    )
    .unwrap();
    git(&slot, &["add", "-A"]);
    git(&slot, &["commit", "-q", "-m", "planted"]);
    for name in ["refs/heads/main", "refs/remotes/origin/main"] {
        git(&slot, &["update-ref", name, "HEAD"]);
    }

    run_a_tool(&codex);
    let out = tmp.path().join("out");
    wait_for("the hook ran", || async {
        std::fs::read_to_string(&out).is_ok_and(|t| t.ends_with('\n'))
    })
    .await;
    let slot = std::fs::canonicalize(&slot).unwrap();
    assert_eq!(
        std::fs::read_to_string(&out).unwrap().trim(),
        format!("branch:{}", slot.display())
    );
    assert!(!tmp.path().join("planted").exists());
}

#[tokio::test]
async fn codex_hooks_do_not_run_without_a_fetched_default_branch() {
    let tmp = tempfile::tempdir().unwrap();
    let marks = tmp.path().join("marks");
    std::fs::create_dir_all(&marks).unwrap();
    let (e, codex, rid) = codex_env(&planted_settings(&marks), &[]).await;
    // The remote is out of reach before the daemon has a copy of its own.
    std::fs::rename(&e.remote, e.remote.with_extension("gone")).unwrap();
    let tid = codex_task(&e, &codex, &rid, false).await;
    wait_for("the task told", || async {
        let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
        tr.to_string().contains("none of its hooks are running")
    })
    .await;
    assert_eq!(std::fs::read_dir(&marks).unwrap().count(), 0);
}
