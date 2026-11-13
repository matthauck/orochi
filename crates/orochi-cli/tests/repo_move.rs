//! `orochi repo move --all [--dry-run]` against an in-process daemon (FakeHarness, tempdir git
//! repos with local remotes, no network). Never touches the user's config, data or ~/.claude.

use orochi_core::config::ReposLayout;
use orochi_core::Config;
use orochi_daemon::{AppState, DaemonInfo};
use orochi_harness::fake::FakeHarness;
use orochi_harness::HarnessEvent;
use orochi_store::Store;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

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
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn make_remote(base: &Path, name: &str) -> PathBuf {
    let remote = base.join("origin").join(name);
    std::fs::create_dir_all(&remote).unwrap();
    git(&remote, &["init", "-q", "-b", "main"]);
    std::fs::write(remote.join("README.md"), format!("# {name}\n")).unwrap();
    git(&remote, &["add", "-A"]);
    git(&remote, &["commit", "-q", "-m", "init"]);
    remote
}

struct Env {
    tmp: tempfile::TempDir,
    state: Arc<AppState>,
    base: String,
    http: reqwest::Client,
}

impl Env {
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> Value {
        let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let mut rb = self
            .http
            .request(m, format!("{}{path}", self.base))
            .bearer_auth(TOKEN);
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        let r = rb.send().await.unwrap();
        assert!(r.status().is_success(), "{method} {path}: {}", r.status());
        r.json().await.unwrap()
    }

    async fn add_repo(&self, remote: &Path) -> String {
        let v = self
            .call(
                "POST",
                "/api/repos",
                Some(json!({"remote_url": remote.display().to_string()})),
            )
            .await;
        let id = v["repo"]["id"].as_str().unwrap().to_string();
        for _ in 0..400 {
            if self.repo(&id).await["clone"].is_null() {
                return id;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("clone never finished");
    }

    async fn repo(&self, id: &str) -> Value {
        self.call("GET", "/api/repos", None)
            .await
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .unwrap()
            .clone()
    }

    /// Run the real `orochi` binary against this daemon.
    async fn orochi(&self, args: &[&str]) -> (bool, String) {
        let tmp = self.tmp.path();
        let out = tokio::process::Command::new(env!("CARGO_BIN_EXE_orochi"))
            .args(args)
            .env("OROCHI_DAEMON_URL", &self.base)
            .env("OROCHI_TOKEN", TOKEN)
            .env("OROCHI_CONFIG", tmp.join("cli-config.toml"))
            .env("OROCHI_DATA_DIR", tmp.join("cli-data"))
            .env("OROCHI_SOCKET", tmp.join("no.sock"))
            .env("HOME", tmp.join("home"))
            .env_remove("OROCHI_ACTIVE_PROFILE")
            .env_remove("CLAUDE_CONFIG_DIR")
            .output()
            .await
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), text)
    }
}

#[tokio::test]
async fn move_all_after_changing_repos_root_skips_busy_repos() {
    let tmp = tempfile::tempdir().unwrap();
    let busy_remote = make_remote(tmp.path(), "busy");
    let idle_remote = make_remote(tmp.path(), "idle");
    let config = Config {
        repos_root: tmp.path().join("src"),
        data_dir: Some(tmp.path().join("data")),
        pool_size: 1,
        ..Config::default()
    };
    // The first message streams and never ends on its own: that task stays at work.
    let fake = FakeHarness::scripted(vec![vec![HarnessEvent::AssistantText {
        delta: "working".into(),
    }]]);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let state = AppState::new(
        config.clone(),
        Store::open_in_memory().await.unwrap(),
        Arc::new(fake.clone()),
        TOKEN.to_string(),
        DaemonInfo {
            data_dir: tmp.path().join("data"),
            token_path: tmp.path().join("data/token"),
            socket_path: tmp.path().join("data/orochi.sock"),
            url: base.clone(),
            web_dir: None,
        },
    );
    std::fs::create_dir_all(tmp.path().join("claude/projects")).unwrap();
    state.set_claude_config_dir(tmp.path().join("claude"));
    tokio::spawn(orochi_daemon::serve_tcp(state.clone(), listener));
    let e = Env {
        tmp,
        state,
        base,
        http: reqwest::Client::new(),
    };

    let busy = e.add_repo(&busy_remote).await;
    let idle = e.add_repo(&idle_remote).await;
    let t = e
        .call(
            "POST",
            "/api/tasks",
            Some(json!({"repo_id": busy, "prompt": "work", "worktree": true})),
        )
        .await;
    let tid = t["id"].as_str().unwrap().to_string();
    for _ in 0..200 {
        let t = e.call("GET", &format!("/api/tasks/{tid}"), None).await;
        if t["agent_state"] == "running" && !fake.sent().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // repos_root changed (as after `orochi config reload`); flat layout under the new root.
    let new_root = e.tmp.path().join("newroot");
    e.state.set_config(Config {
        repos_root: new_root.clone(),
        repos_layout: ReposLayout::Flat,
        ..config.clone()
    });
    let old_idle = PathBuf::from(e.repo(&idle).await["root_path"].as_str().unwrap());
    let old_busy = PathBuf::from(e.repo(&busy).await["root_path"].as_str().unwrap());

    let (ok, out) = e.orochi(&["repo", "move", "--all", "--dry-run"]).await;
    assert!(ok, "{out}");
    assert!(
        out.contains(&format!(
            "would move origin/idle: {} -> {}",
            old_idle.display(),
            new_root.join("idle").display()
        )),
        "{out}"
    );
    assert!(out.contains("skip origin/busy:"), "{out}");
    assert!(out.contains("session at work"), "{out}");
    assert!(old_idle.join(".bare").is_dir());

    let (ok, out) = e.orochi(&["repo", "move", "--all"]).await;
    assert!(ok, "{out}");
    assert!(out.contains("moved origin/idle:"), "{out}");
    assert!(out.contains("skip origin/busy:"), "{out}");
    assert!(new_root.join("idle/.bare").is_dir());
    assert!(!old_idle.exists());
    assert!(old_busy.join(".bare").is_dir());

    // Once the busy one is idle the next run moves it; the moved one is left alone.
    fake.end_turns();
    for _ in 0..200 {
        let t = e.call("GET", &format!("/api/tasks/{tid}"), None).await;
        if t["agent_state"] == "idle" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (ok, out) = e.orochi(&["repo", "move", "--all"]).await;
    assert!(ok, "{out}");
    assert!(out.contains("moved origin/busy:"), "{out}");
    assert!(out.contains("1 repo already in place"), "{out}");
    assert_eq!(
        e.repo(&busy).await["root_path"],
        new_root.join("busy").display().to_string()
    );

    // A single repo by name: already there.
    let (ok, out) = e.orochi(&["repo", "move", "idle"]).await;
    assert!(ok, "{out}");
    assert!(out.contains("origin/idle is already at"), "{out}");
}
