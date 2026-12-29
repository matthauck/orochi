//! `POST /api/repos/:id/move`: real HTTP server, FakeHarness, tempdir git repos (local remote).

use orochi_core::{Config, TaskId};
use orochi_daemon::{AppState, DaemonInfo};
use orochi_harness::fake::FakeHarness;
use orochi_harness::tmux::transcript::project_slug;
use orochi_harness::HarnessEvent;
use orochi_store::Store;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

const TOKEN: &str = "testtoken";

fn git(dir: &Path, args: &[&str]) -> std::process::Output {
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
        "git {args:?} in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

struct Env {
    tmp: tempfile::TempDir,
    state: Arc<AppState>,
    base: String,
    http: reqwest::Client,
    fake: FakeHarness,
    remote: PathBuf,
    config: Config,
}

async fn setup(fake: FakeHarness) -> Env {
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
        // Repos start in the host layout; the tests move them to flat.
        repos_layout: orochi_core::config::ReposLayout::Host,
        ..Config::default()
    };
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
        config.clone(),
        store,
        Arc::new(fake.clone()),
        TOKEN.to_string(),
        info,
    );
    // Never the user's real ~/.claude.
    std::fs::create_dir_all(tmp.path().join("claude/projects")).unwrap();
    state.set_claude_config_dir(tmp.path().join("claude"));
    tokio::spawn(orochi_daemon::serve_tcp(state.clone(), listener));
    Env {
        tmp,
        state,
        base,
        http: reqwest::Client::new(),
        fake,
        remote,
        config,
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

    async fn get(&self, path: &str) -> Value {
        let (st, v) = self.req("GET", path, None).await;
        assert_eq!(st, 200, "{path}: {v}");
        v
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.req("POST", path, Some(body)).await
    }

    async fn repo(&self, id: &str) -> Value {
        self.get("/api/repos")
            .await
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .unwrap()
            .clone()
    }

    async fn add_repo(&self) -> String {
        let (st, v) = self
            .post(
                "/api/repos",
                json!({"remote_url": self.remote.display().to_string()}),
            )
            .await;
        assert_eq!(st, 202, "{v}");
        let id = v["repo"]["id"].as_str().unwrap().to_string();
        for _ in 0..400 {
            let r = self.repo(&id).await;
            match r["clone"]["state"].as_str() {
                None => return id,
                Some("failed") => panic!("clone failed: {r}"),
                _ => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
        panic!("clone never finished");
    }

    async fn slots(&self, repo: &str) -> Vec<Value> {
        self.get(&format!("/api/repos/{repo}/slots"))
            .await
            .as_array()
            .unwrap()
            .clone()
    }

    async fn task(&self, id: &str) -> Value {
        self.get(&format!("/api/tasks/{id}")).await
    }

    /// Wait until `f(task)` holds.
    async fn wait_task(&self, id: &str, what: &str, f: impl Fn(&Value) -> bool) -> Value {
        let mut last = Value::Null;
        for _ in 0..200 {
            last = self.task(id).await;
            if f(&last) {
                return last;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("task never {what}: {last}");
    }

    async fn move_repo(&self, repo: &str, body: Value) -> (u16, Value) {
        self.post(&format!("/api/repos/{repo}/move"), body).await
    }
}

/// Streams some text and never ends on its own (until `fake.end_turns()`).
fn working_turn() -> Vec<HarnessEvent> {
    vec![HarnessEvent::AssistantText {
        delta: "working".into(),
    }]
}

#[tokio::test]
async fn move_repo_to_flat_layout_with_a_leased_slot() {
    let e = setup(FakeHarness::scripted(vec![working_turn()])).await;
    let rid = e.add_repo().await;
    let root = e.config.repos_root.clone();
    let old_root = root.join("local/origin/proj");
    assert_eq!(
        e.repo(&rid).await["root_path"],
        old_root.display().to_string()
    );

    let (st, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "work", "worktree": true}),
        )
        .await;
    assert_eq!(st, 201, "{t}");
    let tid = t["id"].as_str().unwrap().to_string();
    let t = e
        .wait_task(&tid, "ran", |t| {
            t["slot_id"].is_string() && t["agent_state"] == "running"
        })
        .await;
    for _ in 0..200 {
        if !e.fake.sent().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(!e.fake.sent().is_empty());
    let slot_id = t["slot_id"].as_str().unwrap().to_string();
    let old_slot = PathBuf::from(
        e.slots(&rid)
            .await
            .iter()
            .find(|s| s["id"] == slot_id.as_str())
            .unwrap()["path"]
            .as_str()
            .unwrap(),
    );

    // Host layout: already where it belongs.
    let (st, v) = e.move_repo(&rid, json!({})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["moved"], false);

    e.state.set_config(Config {
        repos_layout: orochi_core::config::ReposLayout::Flat,
        ..e.config.clone()
    });
    let new_root = root.join("proj");

    // A turn is running: refused.
    let (st, v) = e.move_repo(&rid, json!({})).await;
    assert_eq!(st, 409, "{v}");
    assert!(
        v["error"]["message"].as_str().unwrap().contains(&tid),
        "{v}"
    );

    e.fake.end_turns();
    e.wait_task(&tid, "went idle", |t| t["agent_state"] == "idle")
        .await;
    assert!(e.state.session_handle(&TaskId(tid.clone())).is_some());

    // Dry run: reports the flat target, touches nothing.
    let (st, v) = e.move_repo(&rid, json!({"dry_run": true})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["to"], new_root.display().to_string());
    assert_eq!(v["moved"], false);
    assert!(old_root.join(".bare").is_dir());

    // Refusals: outside repos_root, `..`, an occupied target, the repo's own subdirectory.
    let outside = e.tmp.path().join("elsewhere");
    let (st, v) = e
        .move_repo(&rid, json!({"path": outside.display().to_string()}))
        .await;
    assert_eq!(st, 400, "{v}");
    let (st, v) = e
        .move_repo(&rid, json!({"path": format!("{}/../x", root.display())}))
        .await;
    assert_eq!(st, 400, "{v}");
    let occupied = root.join("occupied");
    std::fs::create_dir_all(&occupied).unwrap();
    std::fs::write(occupied.join("f"), "x").unwrap();
    let (st, v) = e
        .move_repo(&rid, json!({"path": occupied.display().to_string()}))
        .await;
    assert_eq!(st, 409, "{v}");
    let (st, v) = e
        .move_repo(
            &rid,
            json!({"path": old_root.join("wt/inner").display().to_string()}),
        )
        .await;
    assert_eq!(st, 400, "{v}");

    // Claude's history of the slot's session, under its cwd slug.
    let claude = e.tmp.path().join("claude/projects");
    let old_slug = claude.join(project_slug(&old_slot));
    std::fs::create_dir_all(&old_slug).unwrap();
    std::fs::write(old_slug.join("fake-0.jsonl"), "{}\n").unwrap();

    let (st, v) = e.move_repo(&rid, json!({})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["moved"], true);
    assert_eq!(v["from"], old_root.display().to_string());
    assert_eq!(v["to"], new_root.display().to_string());
    assert_eq!(v["claude_projects_moved"], 1, "{v}");
    assert!(v["warnings"].as_array().unwrap().is_empty(), "{v}");
    // The idle process was reaped so it resumes in the new place.
    assert!(e.state.session_handle(&TaskId(tid.clone())).is_none());

    assert!(!old_root.exists());
    let repo = e.repo(&rid).await;
    assert_eq!(repo["root_path"], new_root.display().to_string());
    assert_eq!(
        repo["bare_path"],
        new_root.join(".bare").display().to_string()
    );
    let slots = e.slots(&rid).await;
    assert!(!slots.is_empty());
    for s in &slots {
        let p = PathBuf::from(s["path"].as_str().unwrap());
        assert!(p.starts_with(&new_root), "{s}");
        git(&p, &["status", "--short"]);
    }
    let new_slot = new_root.join(old_slot.strip_prefix(&old_root).unwrap());
    let st = git(&new_slot, &["rev-parse", "--show-toplevel"]);
    assert_eq!(
        PathBuf::from(String::from_utf8_lossy(&st.stdout).trim()),
        std::fs::canonicalize(&new_slot).unwrap()
    );
    git(&new_root.join(".bare"), &["worktree", "list"]);
    let wt_list = git(
        &new_root.join(".bare"),
        &["worktree", "list", "--porcelain"],
    );
    assert!(
        !String::from_utf8_lossy(&wt_list.stdout).contains("prunable"),
        "{}",
        String::from_utf8_lossy(&wt_list.stdout)
    );
    assert!(claude
        .join(project_slug(&new_slot))
        .join("fake-0.jsonl")
        .is_file());
    assert!(!old_slug.exists());

    // The next message resumes the session in the moved slot.
    let (st, _) = e
        .post(
            &format!("/api/tasks/{tid}/messages"),
            json!({"text": "again"}),
        )
        .await;
    assert_eq!(st, 202);
    e.wait_task(&tid, "resumed", |t| t["turn_count"].as_u64() == Some(2))
        .await;
    assert_eq!(e.fake.resumed().len(), 1);
    assert_eq!(e.fake.specs().last().unwrap().cwd, new_slot);

    // An explicit target (parents are created); moving back to the flat place again works.
    let custom = root.join("nested/dir/proj2");
    e.wait_task(&tid, "went idle", |t| t["agent_state"] == "idle")
        .await;
    let (st, v) = e
        .move_repo(&rid, json!({"path": custom.display().to_string()}))
        .await;
    assert_eq!(st, 200, "{v}");
    assert!(custom.join(".bare").is_dir());
    assert!(!new_root.exists());
    for s in e.slots(&rid).await {
        git(Path::new(s["path"].as_str().unwrap()), &["status"]);
    }
}

#[tokio::test]
async fn move_refused_while_cloning_and_for_unknown_repo() {
    let e = setup(FakeHarness::new()).await;
    *e.state.clone_gate.lock().unwrap() = Some(Arc::new(tokio::sync::Semaphore::new(0)));
    let (st, v) = e
        .post(
            "/api/repos",
            json!({"remote_url": e.remote.display().to_string()}),
        )
        .await;
    assert_eq!(st, 202, "{v}");
    let rid = v["repo"]["id"].as_str().unwrap();
    let (st, v) = e.move_repo(rid, json!({})).await;
    assert_eq!(st, 409, "{v}");
    let (st, v) = e.move_repo("nope", json!({})).await;
    assert_eq!(st, 404, "{v}");
}

#[tokio::test]
async fn move_refused_onto_another_repo() {
    let e = setup(FakeHarness::new()).await;
    let a = e.add_repo().await;
    // A second remote; its clone sits at `<root>/local/origin/other`.
    let other = e.tmp.path().join("origin").join("other");
    std::fs::create_dir_all(&other).unwrap();
    git(&other, &["init", "-q", "-b", "main"]);
    std::fs::write(other.join("f"), "x").unwrap();
    git(&other, &["add", "-A"]);
    git(&other, &["commit", "-q", "-m", "init"]);
    let (st, v) = e
        .post(
            "/api/repos",
            json!({"remote_url": other.display().to_string()}),
        )
        .await;
    assert_eq!(st, 202, "{v}");
    let b = v["repo"]["id"].as_str().unwrap().to_string();
    for _ in 0..400 {
        if e.repo(&b).await["clone"].is_null() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let b_root = e.repo(&b).await["root_path"].as_str().unwrap().to_string();
    let (st, v) = e.move_repo(&a, json!({"path": b_root})).await;
    assert_eq!(st, 409, "{v}");
    let (st, v) = e
        .move_repo(&a, json!({"path": format!("{b_root}/sub")}))
        .await;
    assert_eq!(st, 409, "{v}");
}

#[tokio::test]
async fn move_to_a_changed_repos_root() {
    let e = setup(FakeHarness::new()).await;
    let rid = e.add_repo().await;
    let old_root = e.config.repos_root.join("local/origin/proj");
    assert!(old_root.join(".bare").is_dir());
    // `repos_root` changed (and `config reload`): the repo now lives outside it.
    let new_repos_root = e.tmp.path().join("volume/code");
    e.state.set_config(Config {
        repos_root: new_repos_root.clone(),
        repos_layout: orochi_core::config::ReposLayout::Flat,
        ..e.config.clone()
    });
    let target = new_repos_root.join("proj");
    let (st, v) = e.move_repo(&rid, json!({"dry_run": true})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["from"], old_root.display().to_string());
    assert_eq!(v["to"], target.display().to_string());
    assert_eq!(v["moved"], false);
    // The destination has to be under the new root, the source does not.
    let (st, v) = e
        .move_repo(
            &rid,
            json!({"path": e.config.repos_root.join("again").display().to_string()}),
        )
        .await;
    assert_eq!(st, 400, "{v}");

    let (st, v) = e.move_repo(&rid, json!({})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["moved"], true);
    assert!(!old_root.exists());
    assert_eq!(
        e.repo(&rid).await["root_path"],
        target.display().to_string()
    );
    for s in e.slots(&rid).await {
        let p = PathBuf::from(s["path"].as_str().unwrap());
        assert!(p.starts_with(&target), "{s}");
        git(&p, &["status"]);
    }
    // In place now: a second run is a no-op that reports `to == from`.
    let (st, v) = e.move_repo(&rid, json!({})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["moved"], false);
    assert_eq!(v["from"], v["to"]);
}

/// `POST /api/repos/:id/rename`: the remote moved; the same repo follows it with its tasks.
#[tokio::test]
async fn rename_follows_the_remote_and_keeps_tasks() {
    let e = setup(FakeHarness::scripted(vec![working_turn()])).await;
    let rid = e.add_repo().await;
    let before = e.repo(&rid).await;
    let (st, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "work", "worktree": true}),
        )
        .await;
    assert_eq!(st, 201, "{t}");
    let tid = t["id"].as_str().unwrap().to_string();
    let t = e
        .wait_task(&tid, "got a slot", |t| {
            t["slot_id"].is_string() && t["agent_state"] == "running"
        })
        .await;
    // `running` shows before the message reaches the agent; only then can its turn be ended.
    for _ in 0..200 {
        if !e.fake.sent().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(!e.fake.sent().is_empty());

    let old_url = e.remote.display().to_string();
    let new_remote = e.tmp.path().join("neworg").join("renamed");
    let new_url = new_remote.display().to_string();
    let path = format!("/api/repos/{rid}/rename");
    let bare = PathBuf::from(before["bare_path"].as_str().unwrap());

    // Nothing answers there yet: refused, and nothing changed.
    let (st, v) = e.post(&path, json!({"remote_url": new_url})).await;
    assert_eq!(st, 400, "{v}");
    assert_eq!(e.repo(&rid).await, before);
    assert_eq!(orochi_git::bare_origin_url(&bare), Some(old_url.clone()));

    std::fs::create_dir_all(new_remote.parent().unwrap()).unwrap();
    std::fs::rename(&e.remote, &new_remote).unwrap();
    // Allowed while a session is at work: no path changes.
    let (st, v) = e.post(&path, json!({"remote_url": new_url})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["id"], rid.as_str());
    assert_eq!(v["name"], "renamed");
    assert_eq!(v["full_name"], "neworg/renamed");
    assert_eq!(v["remote_url"], new_url);
    assert_eq!(v["root_path"], before["root_path"]);
    assert_eq!(e.repo(&rid).await, v);
    assert_eq!(orochi_git::bare_origin_url(&bare), Some(new_url.clone()));
    git(&bare, &["fetch", "-q", "origin"]);
    let after = e.task(&tid).await;
    assert_eq!(after["repo_id"], rid.as_str());
    assert_eq!(after["slot_id"], t["slot_id"]);

    // The same URL again changes nothing.
    let (st, again) = e.post(&path, json!({"remote_url": new_url})).await;
    assert_eq!((st, &again), (200, &v));

    // The directory can follow the new name.
    e.fake.end_turns();
    e.wait_task(&tid, "went idle", |t| t["agent_state"] == "idle")
        .await;
    let (st, m) = e.move_repo(&rid, json!({})).await;
    assert_eq!(st, 200, "{m}");
    let want = e.config.repos_root.join("local/neworg/renamed");
    assert_eq!(m["repo"]["root_path"], want.display().to_string());
}

#[tokio::test]
async fn rename_refuses_bad_urls_and_another_repos_url() {
    let e = setup(FakeHarness::scripted(vec![])).await;
    let rid = e.add_repo().await;
    let path = format!("/api/repos/{rid}/rename");
    for url in ["", "nonsense"] {
        let (st, v) = e.post(&path, json!({"remote_url": url})).await;
        assert_eq!(st, 400, "{url:?}: {v}");
    }
    let other = e.tmp.path().join("second").join("other");
    std::fs::create_dir_all(&other).unwrap();
    git(&other, &["init", "-q", "-b", "main"]);
    let url = other.display().to_string();
    let (st, v) = e.post("/api/repos", json!({"remote_url": url})).await;
    assert_eq!(st, 202, "{v}");
    let (st, v) = e.post(&path, json!({"remote_url": url})).await;
    assert_eq!(st, 409, "{v}");
    let (st, _) = e
        .post("/api/repos/nope/rename", json!({"remote_url": url}))
        .await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn removal_with_files_is_announced_once() {
    let e = setup(FakeHarness::scripted(vec![])).await;
    let rid = e.add_repo().await;
    let root = PathBuf::from(e.repo(&rid).await["root_path"].as_str().unwrap());
    let mut rx = e.state.bus.subscribe();
    let (st, v) = e
        .req(
            "DELETE",
            &format!("/api/repos/{rid}?delete_files=true"),
            None,
        )
        .await;
    assert_eq!(st, 204, "{v}");
    assert!(!root.exists());
    let mut removed = 0;
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev, orochi_core::Event::RepoRemoved { .. }) {
            removed += 1;
        }
    }
    assert_eq!(removed, 1);
}
