//! Rewind and fork: real HTTP server, FakeHarness, tempdir git repo.

use orochi_core::Config;
use orochi_daemon::{AppState, DaemonInfo};
use orochi_harness::fake::FakeHarness;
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

struct Env {
    _tmp: tempfile::TempDir,
    _state: Arc<AppState>,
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
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let fake = FakeHarness::new();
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
    // Never look at the real ~/.claude.
    state.set_claude_config_dir(tmp.path().join("claude"));
    tokio::spawn(orochi_daemon::serve_tcp(state.clone(), listener));
    Env {
        _tmp: tmp,
        _state: state,
        base,
        http: reqwest::Client::new(),
        fake,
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

    async fn get(&self, path: &str) -> Value {
        let (st, v) = self.req("GET", path, None).await;
        assert_eq!(st, 200, "{path}: {v}");
        v
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.req("POST", path, Some(body)).await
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
            let list = self.get("/api/repos").await;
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

    async fn task(&self, id: &str) -> Value {
        self.get(&format!("/api/tasks/{id}")).await
    }

    async fn wait_task(&self, id: &str, what: &str, ok: impl Fn(&Value) -> bool) -> Value {
        let mut last = Value::Null;
        for _ in 0..200 {
            last = self.task(id).await;
            if ok(&last) {
                return last;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("timed out waiting for {what}: {last}");
    }

    async fn wait_turns(&self, id: &str, n: u64) -> Value {
        self.wait_task(id, &format!("{n} turns, idle"), |t| {
            t["turn_count"].as_u64() == Some(n) && t["agent_state"] == "idle"
        })
        .await
    }

    async fn slot_path(&self, repo_id: &str, task: &Value) -> PathBuf {
        let slots = self.get(&format!("/api/repos/{repo_id}/slots")).await;
        let sid = task["slot_id"].as_str().unwrap();
        let s = slots
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == sid)
            .unwrap();
        PathBuf::from(s["path"].as_str().unwrap())
    }

    async fn send(&self, id: &str, text: &str) {
        let (st, v) = self
            .post(&format!("/api/tasks/{id}/messages"), json!({"text": text}))
            .await;
        assert_eq!(st, 202, "{v}");
    }

    async fn entries(&self, id: &str) -> Vec<Value> {
        let v = self.get(&format!("/api/tasks/{id}/transcript")).await;
        v["entries"].as_array().unwrap().clone()
    }

    /// Seq of the user message with this text.
    async fn seq_of(&self, id: &str, text: &str) -> u64 {
        self.entries(id)
            .await
            .iter()
            .find(|e| e["type"] == "user_message" && e["text"] == text)
            .unwrap_or_else(|| panic!("no message {text:?}"))["seq"]
            .as_u64()
            .unwrap()
    }
}

fn read(p: &Path) -> Option<String> {
    std::fs::read_to_string(p).ok()
}

#[tokio::test]
async fn rewind_conversation_and_code_then_fork_a_rewound_message() {
    let e = setup().await;
    let rid = e.add_repo().await;
    let (st, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "one", "worktree": true}),
        )
        .await;
    assert_eq!(st, 201, "{t}");
    let tid = t["id"].as_str().unwrap().to_string();
    let t = e.wait_turns(&tid, 1).await;
    let slot = e.slot_path(&rid, &t).await;
    // Turn 2 leaves a.txt=1; turn 3 a.txt=2 and b.txt.
    std::fs::write(slot.join("a.txt"), "1").unwrap();
    e.send(&tid, "two").await;
    e.wait_turns(&tid, 2).await;
    std::fs::write(slot.join("a.txt"), "2").unwrap();
    std::fs::write(slot.join("b.txt"), "b").unwrap();
    e.send(&tid, "three").await;
    e.wait_turns(&tid, 3).await;
    let three = e.seq_of(&tid, "three").await;
    let started_before = e.fake.started();

    let (st, r) = e
        .post(
            &format!("/api/tasks/{tid}/rewind"),
            json!({"seq": three, "restore": "both"}),
        )
        .await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(r["turn"], 2);
    assert_eq!(r["code"], true);
    assert_eq!(r["restored"]["text"], "three");
    assert_eq!(r["entry"]["type"], "rewind");
    assert_eq!(r["entry"]["from_seq"], three);
    // The files are turn 2's again.
    assert_eq!(read(&slot.join("a.txt")).as_deref(), Some("1"));
    assert_eq!(read(&slot.join("b.txt")), None);
    // Turn 3 is rewound (kept); the next turn snapshots after turn 2.
    let turns = e.get(&format!("/api/tasks/{tid}/turns")).await;
    let rewound: Vec<u64> = turns
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["rewound"] == true)
        .map(|t| t["n"].as_u64().unwrap())
        .collect();
    assert_eq!(rewound, [3]);

    // A rewound message cannot be rewound to again.
    let (st, _) = e
        .post(&format!("/api/tasks/{tid}/rewind"), json!({"seq": three}))
        .await;
    assert_eq!(st, 400);

    // The next message forks the old session at the point before "three".
    e.send(&tid, "three again").await;
    e.wait_turns(&tid, 4).await;
    let spec = e.fake.specs().last().cloned().unwrap();
    assert!(spec.fork_session);
    let at = spec.resume_at.clone().expect("resume_at");
    assert!(at.starts_with("uuid-"), "{at}");
    assert_eq!(e.fake.resumed().last().map(String::as_str), Some("fake-0"));
    assert!(e.fake.started() > started_before, "a fork gets a new id");

    // Fork from the rewound message: a new task with turn 2's files on its own branch.
    let (st, f) = e
        .post(&format!("/api/tasks/{tid}/fork"), json!({"seq": three}))
        .await;
    assert_eq!(st, 201, "{f}");
    assert_eq!(f["restored"]["text"], "three");
    let fid = f["task"]["id"].as_str().unwrap().to_string();
    let ft = e
        .wait_task(&fid, "the fork's worktree", |t| {
            t["slot_id"].is_string() && t["starting"].is_null()
        })
        .await;
    assert!(ft["title"].as_str().unwrap().ends_with("(fork)"));
    let fslot = e.slot_path(&rid, &ft).await;
    assert_ne!(fslot, slot);
    assert_eq!(read(&fslot.join("a.txt")).as_deref(), Some("1"));
    assert_eq!(read(&fslot.join("b.txt")), None);
    // Its history is the path to the fork point: "one" and "two", not "three".
    let texts: Vec<String> = e
        .entries(&fid)
        .await
        .iter()
        .filter(|e| e["type"] == "user_message")
        .map(|e| e["text"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(texts, ["one", "two"]);
    // Its first message continues the same conversation point, forked.
    e.send(&fid, "three, forked").await;
    e.wait_turns(&fid, 1).await;
    let spec = e.fake.specs().last().cloned().unwrap();
    assert!(spec.fork_session);
    assert_eq!(spec.resume_at.as_deref(), Some(at.as_str()));
    assert_eq!(
        spec.cwd.canonicalize().unwrap(),
        fslot.canonicalize().unwrap()
    );
}

/// A codex session rewinds "to before message X" by forking its thread at the previous turn:
/// the checkpoint is the turn id that ended before X, and codex's `lastTurnId` is inclusive,
/// so the fork keeps exactly the turns before X.
#[tokio::test]
async fn a_codex_session_rewinds_by_forking_at_the_previous_turn() {
    let e = setup().await;
    let codex = FakeHarness::new().with_capabilities(orochi_core::HarnessCapabilities {
        rewind: true,
        fork: true,
        ..orochi_core::HarnessCapabilities::claude()
    });
    e._state.register_harness("codex", Arc::new(codex.clone()));
    let rid = e.add_repo().await;
    let (st, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "one", "model": "gpt-5.5", "worktree": true}),
        )
        .await;
    assert_eq!(st, 201, "{t}");
    let tid = t["id"].as_str().unwrap().to_string();
    assert_eq!(e.task(&tid).await["harness"], "codex");
    let t = e.wait_turns(&tid, 1).await;
    let slot = e.slot_path(&rid, &t).await;
    std::fs::write(slot.join("a.txt"), "1").unwrap();
    e.send(&tid, "two").await;
    e.wait_turns(&tid, 2).await;
    std::fs::write(slot.join("a.txt"), "2").unwrap();
    e.send(&tid, "three").await;
    e.wait_turns(&tid, 3).await;
    let (two, three) = (e.seq_of(&tid, "two").await, e.seq_of(&tid, "three").await);

    // Before "three": the fork keeps turns one and two, so it is cut at turn two's id, the
    // checkpoint that ended just before "three".
    let (st, r) = e
        .post(
            &format!("/api/tasks/{tid}/rewind"),
            json!({"seq": three, "restore": "both"}),
        )
        .await;
    assert_eq!(st, 200, "{r}");
    // The files go back to turn two's, as for claude (snapshots are the daemon's).
    assert_eq!(read(&slot.join("a.txt")).as_deref(), Some("1"));
    e.send(&tid, "three again").await;
    e.wait_turns(&tid, 4).await;
    let spec = codex.specs().last().cloned().unwrap();
    assert!(spec.fork_session);
    let at = spec.resume_at.clone().unwrap();
    assert_eq!(codex.resumed().last().map(String::as_str), Some("fake-0"));

    // Before "two": cut one turn earlier (turn one's id), a different, earlier point.
    let (st, r) = e
        .post(
            &format!("/api/tasks/{tid}/rewind"),
            json!({"seq": two, "restore": "conversation"}),
        )
        .await;
    assert_eq!(st, 200, "{r}");
    e.send(&tid, "two again").await;
    e.wait_turns(&tid, 5).await;
    let spec = codex.specs().last().cloned().unwrap();
    assert!(spec.fork_session);
    let first = spec.resume_at.clone().unwrap();
    let n = |u: &str| u.trim_start_matches("uuid-").parse::<u64>().unwrap();
    assert!(n(&first) < n(&at), "{first} {at}");
}

#[tokio::test]
async fn rewind_to_the_first_message_starts_fresh_and_code_only_keeps_the_conversation() {
    let e = setup().await;
    let rid = e.add_repo().await;
    let (_, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "one", "worktree": true}),
        )
        .await;
    let tid = t["id"].as_str().unwrap().to_string();
    let t = e.wait_turns(&tid, 1).await;
    let slot = e.slot_path(&rid, &t).await;
    std::fs::write(slot.join("a.txt"), "x").unwrap();
    e.send(&tid, "two").await;
    e.wait_turns(&tid, 2).await;

    // Code only: the files go back to turn 1, the conversation stays.
    let two = e.seq_of(&tid, "two").await;
    let (st, r) = e
        .post(
            &format!("/api/tasks/{tid}/rewind"),
            json!({"seq": two, "restore": "code"}),
        )
        .await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(r["entry"]["type"], "system");
    assert!(r["restored"].is_null());
    // a.txt came with turn 2: gone now.
    assert_eq!(read(&slot.join("a.txt")), None);
    let resumed = e.fake.resumed().len();

    // Conversation only, to the first message: a fresh session, no resume.
    let one = e.seq_of(&tid, "one").await;
    let (st, r) = e
        .post(
            &format!("/api/tasks/{tid}/rewind"),
            json!({"seq": one, "restore": "conversation"}),
        )
        .await;
    assert_eq!(st, 200, "{r}");
    assert_eq!(r["turn"], 0);
    assert_eq!(r["code"], false);
    e.send(&tid, "one again").await;
    e.wait_task(&tid, "idle after the fresh turn", |t| {
        t["agent_state"] == "idle" && t["turn_count"].as_u64() > Some(2)
    })
    .await;
    assert_eq!(e.fake.resumed().len(), resumed, "nothing to resume");
    assert!(!e.fake.specs().last().unwrap().fork_session);

    // An unknown entry is not a point to go back to.
    let (st, _) = e
        .post(&format!("/api/tasks/{tid}/rewind"), json!({"seq": 9999}))
        .await;
    assert_eq!(st, 404);
}
