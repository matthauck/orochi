//! Daemon startup after a restart (`orochi_daemon::start`): the API is served before any agent
//! session starts, and sessions wait while the `[ssh_agent]` key is locked. Also: an agent
//! process that fails to start for a transient reason is started again once.

use orochi_core::config::SshAgentConfig;
use orochi_core::transcript::SystemLevel;
use orochi_core::{AgentState, Config, TaskId, TranscriptKind};
use orochi_daemon::{AppState, DaemonInfo};
use orochi_harness::fake::FakeHarness;
use orochi_harness::HarnessEvent;
use orochi_store::Store;
use serde_json::{json, Value};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

const TOKEN: &str = "testtoken";
const PASSPHRASE: &str = "hunter2";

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

async fn wait_for<F, Fut>(what: &str, mut f: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    for _ in 0..300 {
        if f().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

/// An encrypted ed25519 key for `[ssh_agent]`.
fn write_key(dir: &Path) -> String {
    use ssh_key::{Algorithm, LineEnding, PrivateKey};
    let key = PrivateKey::random(&mut ssh_key::rand_core::OsRng, Algorithm::Ed25519)
        .unwrap()
        .encrypt(&mut ssh_key::rand_core::OsRng, PASSPHRASE)
        .unwrap();
    let path = dir.join("agent_ed25519");
    std::fs::write(&path, key.to_openssh(LineEnding::LF).unwrap().as_bytes()).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    path.display().to_string()
}

struct Env {
    tmp: tempfile::TempDir,
    store: Store,
    fake: FakeHarness,
    http: reqwest::Client,
    remote: PathBuf,
}

fn data_dir(tmp: &Path) -> PathBuf {
    tmp.join("data")
}

impl Env {
    async fn new() -> Self {
        // Short enough for socket paths under the data dir (macOS's $TMPDIR is not).
        let tmp = tempfile::Builder::new()
            .prefix("orochi-s")
            .tempdir_in("/tmp")
            .unwrap();
        let remote = tmp.path().join("origin").join("proj");
        std::fs::create_dir_all(&remote).unwrap();
        git(&remote, &["init", "-q", "-b", "main"]);
        std::fs::write(remote.join("README.md"), "# proj\n").unwrap();
        git(&remote, &["add", "-A"]);
        git(&remote, &["commit", "-q", "-m", "init"]);
        std::fs::create_dir_all(data_dir(tmp.path())).unwrap();
        Self {
            store: Store::open_in_memory().await.unwrap(),
            fake: FakeHarness::new(),
            http: reqwest::Client::new(),
            remote,
            tmp,
        }
    }

    fn config(&self, ssh_key: Option<&str>) -> Config {
        Config {
            repos_root: self.tmp.path().join("src"),
            data_dir: Some(data_dir(self.tmp.path())),
            pool_size: 1,
            branch_prefix: "tester".into(),
            ssh_agent: ssh_key.map(|k| SshAgentConfig {
                key_file: k.to_string(),
                hosts: vec!["git.example.com".into()],
                ..SshAgentConfig::default()
            }),
            ..Config::default()
        }
    }

    fn state(&self, config: Config, url: &str) -> Arc<AppState> {
        let info = DaemonInfo {
            data_dir: data_dir(self.tmp.path()),
            socket_path: data_dir(self.tmp.path()).join("orochi.sock"),
            url: url.to_string(),
            web_dir: None,
        };
        AppState::with_session(
            config,
            self.store.clone(),
            Arc::new(self.fake.clone()),
            TOKEN.to_string(),
            info,
        )
    }

    async fn req(&self, base: &str, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let mut rb = self
            .http
            .request(m, format!("{base}{path}"))
            .bearer_auth(TOKEN);
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        let r = rb.send().await.unwrap();
        let st = r.status().as_u16();
        let text = r.text().await.unwrap_or_default();
        (st, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    /// The "previous daemon": a repo and a task whose agent finished one turn, then a clean
    /// shutdown (the session stays active, to be resumed by the next start).
    async fn previous_daemon(&self) -> TaskId {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let state = self.state(self.config(None), &base);
        tokio::spawn(orochi_daemon::serve_tcp(state.clone(), listener));
        let (st, v) = self
            .req(
                &base,
                "POST",
                "/api/repos",
                Some(json!({"remote_url": self.remote.display().to_string()})),
            )
            .await;
        assert_eq!(st, 202, "{v}");
        let rid = v["repo"]["id"].as_str().unwrap().to_string();
        wait_for("clone", || async {
            let (_, list) = self.req(&base, "GET", "/api/repos", None).await;
            // A repo carries `clone` only while cloning (or after a failed clone).
            list.as_array()
                .into_iter()
                .flatten()
                .any(|r| r["id"] == rid.as_str() && r["clone"].is_null())
        })
        .await;
        let (st, t) = self
            .req(
                &base,
                "POST",
                "/api/tasks",
                Some(json!({"repo_id": rid, "prompt": "first", "worktree": true})),
            )
            .await;
        assert_eq!(st, 201, "{t}");
        let tid = t["id"].as_str().unwrap().to_string();
        wait_for("the first turn", || async {
            let (_, t) = self
                .req(&base, "GET", &format!("/api/tasks/{tid}"), None)
                .await;
            t["turn_count"] == 1 && t["agent_state"] == "idle"
        })
        .await;
        state.shutdown_all().await;
        let _ = state.shutdown.send(true);
        TaskId(tid)
    }

    /// The next daemon, brought up the way `orochi daemon` does.
    async fn start(
        &self,
        ssh_key: Option<&str>,
    ) -> (Arc<AppState>, String, orochi_daemon::Started) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let state = self.state(self.config(ssh_key), &base);
        let sock = data_dir(self.tmp.path()).join("orochi.sock");
        let _ = std::fs::remove_file(&sock);
        let unix = tokio::net::UnixListener::bind(&sock).unwrap();
        let started = orochi_daemon::start(state.clone(), listener, unix)
            .await
            .unwrap();
        (state, base, started)
    }

    async fn unlock(&self, base: &str, key: &str) {
        let (st, v) = self
            .req(
                base,
                "POST",
                "/api/keys/unlock",
                Some(json!({"key_file": key, "passphrase": PASSPHRASE})),
            )
            .await;
        assert_eq!(st, 200, "{v}");
    }
}

/// With the ssh key locked, the restarted daemon answers the API (so the UI loads and can ask
/// for the passphrase) while no session has been resumed; unlocking starts them.
#[tokio::test]
async fn api_is_up_before_sessions_resume_and_they_wait_for_the_ssh_key() {
    let e = Env::new().await;
    let task = e.previous_daemon().await;
    let key = write_key(e.tmp.path());
    let (state, base, started) = e.start(Some(&key)).await;

    // Up at once: tasks are listed, the key shows locked.
    let (st, tasks) = e.req(&base, "GET", "/api/tasks", None).await;
    assert_eq!(st, 200, "{tasks}");
    assert!(tasks.to_string().contains(task.as_str()), "{tasks}");
    let (_, keys) = e.req(&base, "GET", "/api/keys", None).await;
    assert_eq!(keys[0]["state"], "locked", "{keys}");
    // Not a wait for a state: this checks that nothing happens while the key stays locked.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        e.fake.resumed().is_empty(),
        "resumed while the key was locked"
    );
    assert!(state.session_handle(&task).is_none());
    assert!(!started.startup.is_finished());

    e.unlock(&base, &key).await;
    wait_for("the session to resume", || async {
        state.session_handle(&task).is_some()
    })
    .await;
    assert_eq!(e.fake.resumed(), vec!["fake-0".to_string()]);
    wait_for("startup to finish", || async {
        started.startup.is_finished()
    })
    .await;
}

/// Without `[ssh_agent]` nothing waits: the session comes back right after the API is up.
#[tokio::test]
async fn without_a_locked_key_sessions_resume_at_once() {
    let e = Env::new().await;
    let task = e.previous_daemon().await;
    let (state, _base, started) = e.start(None).await;
    wait_for("the session to resume", || async {
        state.session_handle(&task).is_some()
    })
    .await;
    wait_for("startup to finish", || async {
        started.startup.is_finished()
    })
    .await;
    assert_eq!(e.fake.resumed(), vec!["fake-0".to_string()]);
}

/// A message sent while startup waits for the key brings its own session back (the user is
/// there); unlocking afterwards does not start a second process for it.
#[tokio::test]
async fn a_message_during_the_wait_resumes_its_session_once() {
    let e = Env::new().await;
    let task = e.previous_daemon().await;
    let key = write_key(e.tmp.path());
    let (state, base, started) = e.start(Some(&key)).await;
    let (st, v) = e
        .req(
            &base,
            "POST",
            &format!("/api/tasks/{}/messages", task.as_str()),
            Some(json!({"text": "carry on"})),
        )
        .await;
    assert_eq!(st, 202, "{v}");
    wait_for("the second turn", || async {
        let (_, t) = e
            .req(&base, "GET", &format!("/api/tasks/{}", task.as_str()), None)
            .await;
        t["turn_count"] == 2 && t["agent_state"] == "idle"
    })
    .await;
    assert_eq!(e.fake.resumed().len(), 1);
    assert!(!started.startup.is_finished(), "still waiting for the key");

    e.unlock(&base, &key).await;
    wait_for("startup to finish", || async {
        started.startup.is_finished()
    })
    .await;
    assert_eq!(e.fake.resumed().len(), 1, "no second resume");
    assert!(state.session_handle(&task).is_some());
}

fn notes(entries: &[orochi_core::TranscriptEntry]) -> Vec<(SystemLevel, String)> {
    entries
        .iter()
        .filter_map(|x| match &x.kind {
            TranscriptKind::System { level, text, .. } => Some((*level, text.clone())),
            _ => None,
        })
        .collect()
}

const TRANSIENT: &str = "claude exited with status 1:\nUnable to verify organization for the \
     current authentication token. This machine requires organization <org-uuid> but the token \
     could not be validated. This may be a network error, or the token may have been revoked. \
     Try again, or run: claude auth login";

/// Turns that end like a claude process that died before it started (no `Init`).
fn dies_at_start() -> Vec<HarnessEvent> {
    vec![
        HarnessEvent::Error {
            message: TRANSIENT.into(),
        },
        HarnessEvent::Exited { code: Some(1) },
    ]
}

/// A process that fails to start with a transient error is started again with the same
/// message, once: one warning card, no error, and the turn completes.
#[tokio::test]
async fn a_transient_start_failure_is_retried_once() {
    let e = Env::new().await;
    let task = e.previous_daemon().await;
    let (state, _base, started) = e.start(None).await;
    wait_for("startup to finish", || async {
        started.startup.is_finished()
    })
    .await;
    // The resumed process is replaced by one that will not get going.
    assert_eq!(state.reap_idle(Duration::ZERO).await, 1);
    e.fake.hold_init(true);
    e.fake.script(vec![dies_at_start()]);
    let before = e.fake.sent().len();
    state
        .send_message(&task, "triage the review".into())
        .await
        .unwrap();
    wait_for("the retried turn", || async {
        let t = state.store.get_task_view(&task).await.unwrap();
        t.turn_count == 2 && t.agent_state == Some(AgentState::Idle)
    })
    .await;
    let sent = e.fake.sent();
    assert_eq!(
        &sent[before..],
        ["triage the review", "triage the review"],
        "sent again"
    );
    let all = state.store.list_transcript(&task, 0, None).await.unwrap();
    let n = notes(&all);
    let warnings: Vec<_> = n
        .iter()
        .filter(|(l, _)| *l == SystemLevel::Warning)
        .collect();
    assert_eq!(warnings.len(), 1, "{n:?}");
    assert!(warnings[0].1.contains("trying again"), "{n:?}");
    assert!(!n.iter().any(|(l, _)| *l == SystemLevel::Error), "{n:?}");
    let users = all
        .iter()
        .filter(|x| matches!(x.kind, TranscriptKind::UserMessage { .. }))
        .count();
    assert_eq!(users, 2, "the retry adds no transcript message");
}

/// The same failure twice: the second shows as one error card (no extra "process ended"
/// warning, no Rust debug text), and the task is errored.
#[tokio::test]
async fn a_second_start_failure_shows_one_error() {
    let e = Env::new().await;
    let task = e.previous_daemon().await;
    let (state, _base, started) = e.start(None).await;
    wait_for("startup to finish", || async {
        started.startup.is_finished()
    })
    .await;
    assert_eq!(state.reap_idle(Duration::ZERO).await, 1);
    e.fake.hold_init(true);
    e.fake.script(vec![dies_at_start(), dies_at_start()]);
    state.send_message(&task, "go".into()).await.unwrap();
    wait_for("the error", || async {
        let t = state.store.get_task_view(&task).await.unwrap();
        t.agent_state == Some(AgentState::Errored) && state.session_handle(&task).is_none()
    })
    .await;
    let n = notes(&state.store.list_transcript(&task, 0, None).await.unwrap());
    let errors: Vec<_> = n.iter().filter(|(l, _)| *l == SystemLevel::Error).collect();
    assert_eq!(errors.len(), 1, "{n:?}");
    assert!(
        errors[0].1.starts_with("claude exited with status 1:"),
        "{n:?}"
    );
    assert_eq!(
        n.iter().filter(|(l, _)| *l == SystemLevel::Warning).count(),
        1,
        "only the retry notice: {n:?}"
    );
    assert!(!n.iter().any(|(_, t)| t.contains("Some(")), "{n:?}");
}
