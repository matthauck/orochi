//! M3 integration tests: fake forge -> poll -> PR mirror, inbox groups, tags, snooze, seen,
//! ignoring report, notifications and "open task for PR" (docs/api-m3.md).

use chrono::{Duration as CD, Utc};
use orochi_core::config::ForgeConfig;
use orochi_core::{Config, Event};
use orochi_daemon::forge::Connector;
use orochi_daemon::notify::{HubConfig, NotifyHub, RecordingNotifier};
use orochi_daemon::{AppState, DaemonInfo};
use orochi_forge::fake::{sample_pr, FakeForge};
use orochi_forge::{
    ChecksConclusion, ChecksSummary, Forge, IssueComment, PrRef, Review, ReviewState,
};
use orochi_harness::fake::FakeHarness;
use orochi_store::Store;
use serde_json::{json, Value};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

const TOKEN: &str = "testtoken";

fn git(dir: &Path, args: &[&str]) -> String {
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
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Remote with `main` and a PR head at `refs/pull/1/head`; returns (path, pr head sha).
fn make_remote_with_pr(base: &Path) -> (PathBuf, String) {
    let remote = base.join("origin").join("proj");
    std::fs::create_dir_all(&remote).unwrap();
    git(&remote, &["init", "-q", "-b", "main"]);
    std::fs::write(remote.join("README.md"), "# proj\n").unwrap();
    git(&remote, &["add", "-A"]);
    git(&remote, &["commit", "-q", "-m", "init"]);
    git(&remote, &["switch", "-q", "-c", "feature"]);
    std::fs::write(remote.join("pr_file.rs"), "fn from_pr() {}\n").unwrap();
    git(&remote, &["add", "-A"]);
    git(&remote, &["commit", "-q", "-m", "pr change"]);
    let sha = git(&remote, &["rev-parse", "HEAD"]);
    git(&remote, &["update-ref", "refs/pull/1/head", &sha]);
    git(&remote, &["switch", "-q", "main"]);
    git(&remote, &["branch", "-q", "-D", "feature"]);
    (remote, sha)
}

#[tokio::test]
async fn open_review_task_responds_while_starting() {
    let e = setup().await;
    let mut d = sample_pr(PrRef::new("origin", "proj", 1), "carol", Utc::now());
    d.requested_reviewers = vec!["me".into()];
    e.forge.set_pr(d);
    e.poll().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    // Hold the background start so the `starting` phase can be observed.
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    *e.state.start_gate.lock().unwrap() = Some(gate.clone());

    let url = "/api/prs/github/origin/proj/1/task";
    let (st, t) = e.post(url, json!({"kind": "review"})).await;
    assert_eq!(st, 201, "{t}");
    assert_eq!(t["starting"], "worktree", "{t}");
    assert_eq!(t["turn"], "agent", "starting is the agent's turn: {t}");
    assert!(t["agent_state"].is_null());
    let tid = t["id"].as_str().unwrap().to_string();
    // The PR lists the task at once, and no slot exists yet.
    let (_, pr) = e.get("/api/prs/github/origin/proj/1").await;
    assert_eq!(pr["task_ids"], json!([tid]));
    let (_, slots) = e.get(&format!("/api/repos/{rid}/slots")).await;
    assert!(slots
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s["leased_task"] != tid.as_str()));
    assert_eq!(
        e.get(&format!("/api/tasks/{tid}")).await.1["starting"],
        "worktree"
    );

    // A message sent while starting waits for the start (it is not lost, nor a rival session).
    let msg_url = format!("/api/tasks/{tid}/messages");
    let (sent, ()) = tokio::join!(e.post(&msg_url, json!({"text": "hello"})), async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        gate.add_permits(1);
    });
    assert!(sent.0 < 300, "{}", sent.0);
    let v = wait_task_idle(&e, &tid).await;
    assert!(v.get("starting").is_none(), "{v}");
    assert!(v["slot_id"].is_string());
    let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
    let texts = tr.to_string();
    assert!(texts.contains("getting a worktree"), "{texts}");
    assert!(!texts.contains("could not start"), "{texts}");
}

struct Env {
    _tmp: tempfile::TempDir,
    state: Arc<AppState>,
    base: String,
    http: reqwest::Client,
    fake_harness: FakeHarness,
    forge: FakeForge,
    remote: PathBuf,
    pr_sha: String,
}

fn connector(forge: FakeForge) -> Connector {
    Arc::new(move || {
        let f = forge.clone();
        Box::pin(async move {
            let me = f.me();
            Ok((Arc::new(f) as Arc<dyn Forge>, me))
        })
    })
}

async fn setup() -> Env {
    setup_with(FakeHarness::new()).await
}

async fn setup_with(fake_harness: FakeHarness) -> Env {
    setup_config(fake_harness, |_| {}).await
}

async fn setup_config(fake_harness: FakeHarness, f: impl FnOnce(&mut Config)) -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let (remote, pr_sha) = make_remote_with_pr(tmp.path());
    let mut config = Config {
        repos_root: tmp.path().join("src"),
        data_dir: Some(tmp.path().join("data")),
        pool_size: 2,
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
        Arc::new(fake_harness.clone()),
        TOKEN.into(),
        info,
    );
    tokio::spawn(orochi_daemon::serve_tcp(state.clone(), listener));
    let forge = FakeForge::new("me");
    let rt = state.register_forge(excluding_forge(), connector(forge.clone()));
    // Hint coalescing in milliseconds, not the production 15s / 60s.
    rt.set_timing(orochi_daemon::forge::Timing {
        refresh_quiet: Duration::from_millis(50),
        refresh_max_wait: Duration::from_millis(300),
        ..Default::default()
    });
    Env {
        _tmp: tmp,
        state,
        base,
        http: reqwest::Client::new(),
        fake_harness,
        forge,
        remote,
        pr_sha,
    }
}

impl Env {
    async fn req(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let mut rb = self
            .http
            .request(m, format!("{}{path}", self.base))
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

    async fn get(&self, p: &str) -> (u16, Value) {
        self.req("GET", p, None).await
    }

    async fn post(&self, p: &str, b: Value) -> (u16, Value) {
        self.req("POST", p, Some(b)).await
    }

    async fn poll(&self) -> Value {
        let (st, v) = self.post("/api/forge/poll", json!({})).await;
        assert_eq!(st, 200, "{v}");
        v
    }

    async fn inbox(&self) -> Vec<Value> {
        let (st, v) = self.get("/api/inbox").await;
        assert_eq!(st, 200);
        v.as_array().unwrap().clone()
    }

    async fn inbox_prs(&self) -> Vec<(String, u64)> {
        self.inbox()
            .await
            .iter()
            .filter(|i| !i["pr"].is_null())
            .map(|i| {
                (
                    i["group"].as_str().unwrap().to_string(),
                    i["pr"]["number"].as_u64().unwrap(),
                )
            })
            .collect()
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

fn review(id: u64, who: &str, state: ReviewState) -> Review {
    Review {
        id,
        author: who.into(),
        state,
        body: "please fix".into(),
        submitted_at: Some(Utc::now()),
        commit_id: None,
    }
}

/// #1 mine (changes requested + failing CI), #2 review requested of me, #3 by erin (not involved).
fn seed_forge(f: &FakeForge) {
    let now = Utc::now();
    let mut mine = sample_pr(PrRef::new("acme", "widgets", 1), "me", now);
    mine.reviews = vec![review(10, "bob", ReviewState::ChangesRequested)];
    mine.checks = ChecksSummary {
        total: 2,
        passed: 1,
        failed: 1,
        pending: 0,
        conclusion: ChecksConclusion::Failure,
        failed_names: vec!["ci/test".into()],
        ..Default::default()
    };
    f.set_pr(mine);
    let mut rr = sample_pr(
        PrRef::new("acme", "widgets", 2),
        "carol",
        now - CD::hours(2),
    );
    rr.requested_reviewers = vec!["me".into()];
    f.set_pr(rr);
    f.set_pr(sample_pr(PrRef::new("acme", "widgets", 3), "erin", now));
}

#[tokio::test]
async fn no_forge_means_empty_everything() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open_in_memory().await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let info = DaemonInfo {
        data_dir: tmp.path().join("d"),
        socket_path: tmp.path().join("d/s"),
        url: base.clone(),
        web_dir: None,
    };
    let state = AppState::with_session(
        Config::default(),
        store,
        Arc::new(FakeHarness::new()),
        TOKEN.into(),
        info,
    );
    state.start_forges(); // nothing configured: nothing starts
    tokio::spawn(orochi_daemon::serve_tcp(state.clone(), listener));
    let c = reqwest::Client::new();
    for p in [
        "/api/prs",
        "/api/forge/status",
        "/api/people",
        "/api/reports/ignoring",
    ] {
        let v: Value = c
            .get(format!("{base}{p}"))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(v, json!([]), "{p}");
    }
    let r = c
        .post(format!("{base}/api/forge/poll"))
        .bearer_auth(TOKEN)
        .json(&json!({"forge": "nope"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
}

#[tokio::test]
async fn poll_populates_prs_inbox_groups_and_detail() {
    let e = setup().await;
    seed_forge(&e.forge);
    let mut ws_rx = e.state.bus.subscribe();

    let st = e.poll().await;
    assert_eq!(st[0]["id"], "github");
    assert_eq!(st[0]["me"], "me");
    assert_eq!(st[0]["last_poll_ok"], true);
    assert_eq!(st[0]["pr_count"], 2, "erin's PR is not discovered yet");
    assert_eq!(st[0]["polling"], false);
    let (_, st2) = e.get("/api/forge/status").await;
    assert_eq!(st2[0]["last_poll_ok"], true);

    // PR list + filters.
    let (st, prs) = e.get("/api/prs").await;
    assert_eq!(st, 200);
    assert_eq!(prs.as_array().unwrap().len(), 2);
    let (_, mine) = e.get("/api/prs?group=my_prs").await;
    assert_eq!(mine.as_array().unwrap().len(), 1);
    assert_eq!(mine[0]["number"], 1);
    assert_eq!(mine[0]["my_role"], "author");
    assert_eq!(mine[0]["review_state"], "changes_requested");
    assert_eq!(mine[0]["ci_state"], "failure");
    assert_eq!(mine[0]["group"], "my_prs");
    assert_eq!(mine[0]["unseen"], true);
    assert_eq!(mine[0]["repo_id"], Value::Null);
    let (_, rr) = e.get("/api/prs?role=reviewer").await;
    assert_eq!(rr.as_array().unwrap().len(), 1);
    assert_eq!(rr[0]["number"], 2);
    assert_eq!(rr[0]["review_requested"], true);
    assert_eq!(rr[0]["group"], "review_requests");
    assert_eq!(e.get("/api/prs?group=bogus").await.0, 400);

    // Inbox groups and order (agent group first would be tasks; none here). My own PR is in
    // (failing CI wins over the requested changes), then the review request.
    assert_eq!(
        e.inbox_prs().await,
        vec![
            ("my_prs".to_string(), 1),
            ("review_requests".to_string(), 2)
        ]
    );
    let inbox = e.inbox().await;
    assert_eq!(inbox.len(), 2);
    assert_eq!(inbox[0]["kind"], "pr_activity");
    assert_eq!(inbox[0]["reason"], "ci_failed");
    assert_eq!(inbox[1]["kind"], "review_request");
    assert_eq!(inbox[1]["author"], "carol");

    // Detail: reviews, threads, checks and the event log.
    let (st, d) = e.get("/api/prs/github/acme/widgets/1").await;
    assert_eq!(st, 200);
    assert_eq!(d["detail"]["reviews"][0]["author"], "bob");
    assert_eq!(d["detail"]["checks"]["failed_names"][0], "ci/test");
    assert_eq!(d["detail"]["head_ref"], "branch-1");
    assert!(
        d["events"].as_array().unwrap().is_empty(),
        "first sight emits no events"
    );
    let (_, rr_d) = e.get("/api/prs/GitHub/ACME/Widgets/2").await;
    assert_eq!(rr_d["number"], Value::Null, "forge id is exact");
    let (st, _) = e.get("/api/prs/github/ACME/Widgets/2").await;
    assert_eq!(st, 200, "owner/repo are case-insensitive");
    let (_, rr_d) = e.get("/api/prs/github/acme/widgets/2").await;
    assert_eq!(rr_d["events"][0]["kind"], "review_requested");
    assert_eq!(e.get("/api/prs/github/acme/widgets/99").await.0, 404);
    assert_eq!(e.get("/api/prs/github/acme/widgets/abc").await.0, 400);

    // Events were emitted on the bus.
    let mut kinds = vec![];
    while let Ok(ev) = ws_rx.try_recv() {
        kinds.push(
            serde_json::to_value(&ev).unwrap()["type"]
                .as_str()
                .unwrap()
                .to_string(),
        );
    }
    assert!(kinds.contains(&"pr_updated".to_string()), "{kinds:?}");
    assert!(kinds.contains(&"inbox_changed".to_string()));
    assert!(kinds.contains(&"forge_status".to_string()));

    // Tag erin as watched -> the poller now searches her PRs -> watching group.
    let (st, p) = e
        .req("PUT", "/api/people/Erin", Some(json!({"tags": ["watch"]})))
        .await;
    assert_eq!(st, 200);
    assert_eq!(p, json!({"login": "erin", "tags": ["watch"]}));
    assert_eq!(
        e.get("/api/people").await.1,
        json!([{"login": "erin", "tags": ["watch"]}])
    );
    e.poll().await;
    // Watched PRs are on the PRs list but not in the inbox.
    assert!(!e.inbox_prs().await.iter().any(|(_, n)| *n == 3));
    let (_, w) = e.get("/api/prs?group=watching").await;
    assert_eq!(w[0]["author_tags"], json!(["watch"]));
    assert_eq!(w[0]["my_role"], "watching");

    // Mute hides it again; bad tag is a 400.
    let (_, _) = e
        .req(
            "PUT",
            "/api/people/erin",
            Some(json!({"tags": ["watch", "mute"]})),
        )
        .await;
    assert!(!e.inbox_prs().await.iter().any(|(_, n)| *n == 3));
    assert!(e
        .get("/api/prs?group=watching")
        .await
        .1
        .as_array()
        .unwrap()
        .is_empty());
    let (st, _) = e
        .req("PUT", "/api/people/erin", Some(json!({"tags": ["nope"]})))
        .await;
    assert_eq!(st, 400);
    let (_, p) = e
        .req("PUT", "/api/people/erin", Some(json!({"tags": []})))
        .await;
    assert_eq!(p["tags"], json!([]));
    assert_eq!(e.get("/api/people").await.1, json!([]));
}

#[tokio::test]
async fn priority_authors_sort_review_requests_first() {
    let e = setup().await;
    let now = Utc::now();
    for (n, who, age) in [(1, "carol", 5), (2, "dave", 1), (3, "gina", 3)] {
        let mut d = sample_pr(PrRef::new("acme", "widgets", n), who, now - CD::hours(age));
        d.requested_reviewers = vec!["me".into()];
        e.forge.set_pr(d);
    }
    e.req(
        "PUT",
        "/api/people/dave",
        Some(json!({"tags": ["priority"]})),
    )
    .await;
    e.poll().await;
    let order: Vec<u64> = e.inbox_prs().await.iter().map(|(_, n)| *n).collect();
    // dave (priority) first; then by age: carol (oldest), gina.
    assert_eq!(order, vec![2, 1, 3]);
}

#[tokio::test]
async fn seen_snooze_and_wake_on_activity() {
    let e = setup().await;
    seed_forge(&e.forge);
    e.poll().await;
    assert_eq!(e.inbox_prs().await.len(), 2);

    // seen clears the PRs view's my_prs group, but my PR stays in the inbox while it needs me
    // (failing CI); the review request stays too.
    let (st, v) = e
        .post("/api/prs/github/acme/widgets/1/seen", json!({}))
        .await;
    assert_eq!(st, 200);
    assert!(v["last_seen"].is_string());
    assert_eq!(v["unseen"], false);
    assert_eq!(
        e.inbox_prs().await,
        vec![
            ("my_prs".to_string(), 1),
            ("review_requests".to_string(), 2)
        ]
    );

    // New comment from bob on my PR -> attention again, even though seen before.
    e.forge.update_pr(&PrRef::new("acme", "widgets", 1), |d| {
        d.comments.push(IssueComment {
            id: 77,
            author: "bob".into(),
            body: "ping".into(),
            created_at: Utc::now(),
        });
        d.updated_at = Utc::now() + CD::seconds(5);
    });
    e.poll().await;
    assert_eq!(
        e.inbox_prs().await,
        vec![
            ("my_prs".to_string(), 1),
            ("review_requests".to_string(), 2)
        ]
    );
    let (_, mine) = e.get("/api/prs?group=my_prs").await;
    assert_eq!(mine[0]["number"], 1, "attention again, on the PRs view");
    let (_, d) = e.get("/api/prs/github/acme/widgets/1").await;
    assert_eq!(d["events"][0]["kind"], "comment_added");

    // Snooze validation.
    let url = "/api/prs/github/acme/widgets/2/snooze";
    assert_eq!(e.post(url, json!({})).await.0, 400);
    assert_eq!(
        e.post(
            url,
            json!({"until": (Utc::now() - CD::hours(1)).to_rfc3339()})
        )
        .await
        .0,
        400
    );
    // Time snooze hides; DELETE brings it back.
    let until = (Utc::now() + CD::hours(1)).to_rfc3339();
    let (st, v) = e.post(url, json!({"until": until})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["snoozed"], true);
    assert!(!e.inbox_prs().await.iter().any(|(_, n)| *n == 2));
    let (_, snoozed_only) = e.get("/api/prs?snoozed=only").await;
    assert_eq!(snoozed_only.as_array().unwrap().len(), 1);
    let (_, excl) = e.get("/api/prs?snoozed=exclude").await;
    assert_eq!(excl.as_array().unwrap().len(), 1);
    let (st, v) = e.req("DELETE", url, None).await;
    assert_eq!(st, 200);
    assert_eq!(v["snoozed"], false);
    assert!(e.inbox_prs().await.iter().any(|(_, n)| *n == 2));

    // Snooze until activity: a poll with no change keeps it hidden...
    let (st, v) = e.post(url, json!({"until_activity": true})).await;
    assert_eq!(st, 200);
    assert_eq!(v["snooze_until_activity"], true);
    e.poll().await;
    assert!(!e.inbox_prs().await.iter().any(|(_, n)| *n == 2));
    // ...a new comment wakes it.
    e.forge.update_pr(&PrRef::new("acme", "widgets", 2), |d| {
        d.comments.push(IssueComment {
            id: 5,
            author: "carol".into(),
            body: "ready now".into(),
            created_at: Utc::now(),
        });
        d.updated_at = Utc::now() + CD::seconds(10);
    });
    e.poll().await;
    assert!(e.inbox_prs().await.iter().any(|(_, n)| *n == 2));
    let (_, v) = e.get("/api/prs/github/acme/widgets/2").await;
    assert_eq!(v["snooze_until_activity"], false);
    assert_eq!(v["snoozed"], false);
}

#[tokio::test]
async fn ignoring_report_lists_unopened_review_requests_oldest_first() {
    let e = setup().await;
    let now = Utc::now();
    for (n, who, age) in [(1, "carol", 30), (2, "dave", 100), (3, "gina", 2)] {
        let mut d = sample_pr(PrRef::new("acme", "widgets", n), who, now - CD::hours(age));
        d.requested_reviewers = vec!["me".into()];
        e.forge.set_pr(d);
    }
    e.poll().await;
    let (st, rep) = e.get("/api/reports/ignoring").await;
    assert_eq!(st, 200);
    let nums: Vec<u64> = rep
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["pr"]["number"].as_u64().unwrap())
        .collect();
    assert_eq!(nums, vec![2, 1, 3]);
    assert!(rep[0]["age_secs"].as_i64().unwrap() >= 100 * 3600 - 5);
    assert!(rep[0]["requested_since"].is_string());
    // Opening one removes it from the report (but it stays in the inbox).
    e.post("/api/prs/github/acme/widgets/2/seen", json!({}))
        .await;
    let (_, rep) = e.get("/api/reports/ignoring").await;
    assert_eq!(rep.as_array().unwrap().len(), 2);
    assert_eq!(e.inbox_prs().await.len(), 3);
}

#[tokio::test]
async fn forge_failure_is_reported_and_recovers() {
    let e = setup().await;
    seed_forge(&e.forge);
    e.forge.set_failure(Some("bad credentials"));
    let st = e.poll().await;
    assert_eq!(st[0]["last_poll_ok"], false);
    assert!(st[0]["last_error"]
        .as_str()
        .unwrap()
        .contains("bad credentials"));
    assert_eq!(e.get("/api/prs").await.1, json!([]));
    e.forge.set_failure(None);
    let st = e.poll().await;
    assert_eq!(st[0]["last_poll_ok"], true);
    assert_eq!(st[0]["last_error"], Value::Null);
    assert_eq!(e.get("/api/prs").await.1.as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn forge_events_feed_lists_recent_events_with_titles() {
    let e = setup().await;
    let (st, v) = e.get("/api/forge/events").await;
    assert_eq!((st, v), (200, json!([])));
    seed_forge(&e.forge);
    e.poll().await;
    let (st, v) = e.get("/api/forge/events?limit=5&forge=github").await;
    assert_eq!(st, 200, "{v}");
    let items = v.as_array().unwrap();
    assert!(!items.is_empty());
    let rr = items.iter().find(|i| i["number"] == 2).unwrap();
    assert_eq!(rr["kind"], "review_requested");
    assert_eq!(rr["forge"], "github");
    assert_eq!(rr["owner"], "acme");
    assert_eq!(rr["repo"], "widgets");
    assert!(rr["title"].is_string());
    assert_eq!(rr["event"]["type"], "review_requested");
    assert!(rr["at"].is_string() && rr["id"].is_i64());
    assert_eq!(e.get("/api/forge/events?forge=nope").await.1, json!([]));
    assert_eq!(e.get("/api/forge/events?limit=abc").await.0, 400);
    assert_eq!(
        e.get("/api/forge/events?limit=1")
            .await
            .1
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn restart_does_not_replay_events() {
    let e = setup().await;
    seed_forge(&e.forge);
    e.poll().await;
    let key = orochi_core::PrKey::new("github", "acme", "widgets", 2);
    assert_eq!(
        e.state
            .store
            .list_forge_events(&key, 10)
            .await
            .unwrap()
            .len(),
        1
    );

    // "Restart": a new daemon state on the same database, same forge id. The baseline comes from
    // the mirror, so the standing review request is neither re-logged nor pushed.
    let info = DaemonInfo {
        data_dir: e._tmp.path().join("data"),
        socket_path: e._tmp.path().join("data/orochi.sock"),
        url: e.base.clone(),
        web_dir: None,
    };
    let state2 = AppState::with_session(
        (*e.state.config()).clone(),
        e.state.store.clone(),
        Arc::new(FakeHarness::new()),
        TOKEN.into(),
        info,
    );
    let rec = RecordingNotifier::new();
    state2.set_notifier(NotifyHub::spawn(
        Arc::new(rec.clone()),
        HubConfig {
            kinds: Default::default(),
            quiet: None,
            web_base_url: None,
            window: Duration::from_millis(20),
            held_path: None,
            quiet_poll: Duration::from_millis(25),
        },
        Arc::new(|| chrono::NaiveTime::from_hms_opt(12, 0, 0).unwrap()),
    ));
    let rt = state2.register_forge(ForgeConfig::default(), connector(e.forge.clone()));
    state2.poll_forge(&rt).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(rec.sent().is_empty(), "{:?}", rec.sent());
    assert_eq!(
        state2
            .store
            .list_forge_events(&key, 10)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(rt.status().last_poll_ok, Some(true));

    // A brand-new forge id has no baseline: first sync, mirrored separately, still no push.
    let rt2 = state2.register_forge(
        ForgeConfig {
            id: "other".into(),
            ..ForgeConfig::default()
        },
        connector(e.forge.clone()),
    );
    state2.poll_forge(&rt2).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(rec.sent().is_empty());
    let (_, all) = e.get("/api/prs?state=all").await;
    assert_eq!(
        all.as_array().unwrap().len(),
        4,
        "2 PRs under each forge id"
    );
}

#[tokio::test]
async fn notifications_for_review_requests_changes_and_ci() {
    let e = setup().await;
    let rec = RecordingNotifier::new();
    e.state.set_notifier(NotifyHub::spawn(
        Arc::new(rec.clone()),
        HubConfig {
            kinds: Default::default(),
            quiet: None,
            web_base_url: Some("http://web:7878".into()),
            window: Duration::from_millis(150),
            held_path: None,
            quiet_poll: Duration::from_millis(25),
        },
        Arc::new(|| chrono::NaiveTime::from_hms_opt(12, 0, 0).unwrap()),
    ));
    let now = Utc::now();
    let mut mine = sample_pr(PrRef::new("acme", "widgets", 1), "me", now);
    mine.checks.conclusion = ChecksConclusion::Pending;
    e.forge.set_pr(mine);
    let mut rr = sample_pr(PrRef::new("acme", "widgets", 2), "carol", now);
    rr.requested_reviewers = vec!["me".into()];
    e.forge.set_pr(rr);
    // First sync: existing request is not announced.
    e.poll().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(rec.sent().is_empty());

    // A new review request arrives -> one push with a deep link.
    let mut r3 = sample_pr(PrRef::new("acme", "widgets", 3), "dave", now);
    r3.requested_reviewers = vec!["me".into()];
    e.forge.set_pr(r3);
    e.poll().await;
    wait_for("review request push", || async { rec.sent().len() == 1 }).await;
    let p = &rec.sent()[0];
    assert_eq!(p.title, "Review requested: acme/widgets#3");
    assert_eq!(
        p.click.as_deref(),
        Some("http://web:7878/#/pr/github/acme/widgets/3")
    );
    assert_eq!(p.priority, 3);
    assert_eq!(p.route, "#/pr/github/acme/widgets/3");
    assert_eq!(p.kind, "review_requested");

    // Changes requested + CI failure on my PR in the same poll -> coalesced into one push.
    e.forge.update_pr(&PrRef::new("acme", "widgets", 1), |d| {
        d.reviews
            .push(review(50, "bob", ReviewState::ChangesRequested));
        d.checks.conclusion = ChecksConclusion::Failure;
        d.checks.failed = 1;
        d.checks.failed_names = vec!["ci/test".into()];
        d.head_sha = "newsha".into();
        d.updated_at = Utc::now() + CD::seconds(3);
    });
    e.poll().await;
    wait_for("summary push", || async { rec.sent().len() == 2 }).await;
    let p = &rec.sent()[1];
    assert_eq!(p.title, "2 items need you");
    assert!(p.body.contains("Changes requested: acme/widgets#1"));
    assert!(p.body.contains("CI failed: acme/widgets#1"));
    assert_eq!(p.click.as_deref(), Some("http://web:7878/#/inbox"));
    assert_eq!((p.kind.as_str(), p.route.as_str()), ("summary", "#/inbox"));
}

/// Every delivered push is also an `Event::Notification` on the bus, even when the backend fails
/// and with no `web_base_url`.
#[tokio::test]
async fn delivered_notifications_are_broadcast_on_the_bus() {
    struct Failing;
    #[async_trait::async_trait]
    impl orochi_daemon::notify::Notifier for Failing {
        async fn send(&self, _: &orochi_daemon::notify::Push) -> Result<(), String> {
            Err("backend down".into())
        }
    }
    let e = setup().await;
    let mut rx = e.state.bus.subscribe();
    e.state.set_notifier(NotifyHub::spawn(
        Arc::new(orochi_daemon::notify::TeeNotifier::new(
            Arc::new(Failing),
            e.state.bus.clone(),
        )),
        HubConfig {
            kinds: Default::default(),
            quiet: None,
            web_base_url: None,
            window: Duration::from_millis(100),
            held_path: None,
            quiet_poll: Duration::from_millis(25),
        },
        Arc::new(|| chrono::NaiveTime::from_hms_opt(12, 0, 0).unwrap()),
    ));
    let now = Utc::now();
    e.poll().await;
    let mut r = sample_pr(PrRef::new("acme", "widgets", 3), "dave", now);
    r.requested_reviewers = vec!["me".into()];
    e.forge.set_pr(r);
    e.poll().await;
    let got = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match rx.recv().await {
                Ok(Event::Notification {
                    kind,
                    title,
                    route,
                    priority,
                    ..
                }) => return (kind, title, route, priority),
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => panic!("bus closed"),
            }
        }
    })
    .await
    .expect("notification event");
    assert_eq!(got.0, "review_requested");
    assert_eq!(got.1, "Review requested: acme/widgets#3");
    assert_eq!(got.2, "#/pr/github/acme/widgets/3");
    assert_eq!(got.3, 3);
}

async fn wait_task_idle(e: &Env, id: &str) -> Value {
    let mut last = Value::Null;
    for _ in 0..200 {
        last = e.get(&format!("/api/tasks/{id}")).await.1;
        if last["agent_state"] == "idle" && last["turn_count"].as_u64() >= Some(1) {
            return last;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("task never idle: {last}");
}

async fn wait_task_waiting_input(e: &Env, id: &str) -> Value {
    let mut last = Value::Null;
    for _ in 0..200 {
        last = e.get(&format!("/api/tasks/{id}")).await.1;
        if last["agent_state"] == "waiting_input" && last["turn_count"].as_u64() >= Some(1) {
            return last;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("task never waiting for input: {last}");
}

#[tokio::test]
async fn task_notifications_and_task_snooze() {
    use orochi_core::Usage;
    use orochi_harness::HarnessEvent;
    let needs_input = || {
        vec![
            HarnessEvent::AssistantText {
                delta: "\norochi-status: needs_input \u{2014} wants a go-ahead\n".into(),
            },
            HarnessEvent::TurnEnd {
                stop_reason: "end_turn".into(),
                usage: Usage::default(),
            },
        ]
    };
    let e = setup_with(FakeHarness::scripted(vec![needs_input(), needs_input()])).await;
    let rec = RecordingNotifier::new();
    let hub = NotifyHub::spawn(
        Arc::new(rec.clone()),
        HubConfig {
            kinds: Default::default(),
            quiet: None,
            web_base_url: Some("http://web:7878".into()),
            window: Duration::from_millis(100),
            held_path: None,
            quiet_poll: Duration::from_millis(25),
        },
        Arc::new(|| chrono::NaiveTime::from_hms_opt(12, 0, 0).unwrap()),
    );
    e.state.set_notifier(hub.clone());
    orochi_daemon::notify::spawn_task_watcher(e.state.clone(), hub, Duration::ZERO);

    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let (_, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "Do the thing", "worktree": true}),
        )
        .await;
    let tid = t["id"].as_str().unwrap().to_string();
    let v = wait_task_waiting_input(&e, &tid).await;
    assert_eq!(v["snooze_until_activity"], false);
    wait_for("needs input push", || async { !rec.sent().is_empty() }).await;
    let p = &rec.sent()[0];
    assert!(
        p.title.starts_with("Needs input: Do the thing"),
        "{}",
        p.title
    );
    assert_eq!(
        p.click.as_deref(),
        Some(format!("http://web:7878/#/task/{tid}").as_str())
    );

    // Inbox item is in agent_needs_me; snoozing until activity hides it...
    let inbox = e.inbox().await;
    assert_eq!(inbox[0]["group"], "agent_needs_me");
    assert_eq!(inbox[0]["pr"], Value::Null);
    assert_eq!(inbox[0]["author_tags"], json!([]));
    assert_eq!(
        e.post(&format!("/api/tasks/{tid}/snooze"), json!({}))
            .await
            .0,
        400
    );
    let (st, v) = e
        .post(
            &format!("/api/tasks/{tid}/snooze"),
            json!({"until_activity": true}),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["snooze_until_activity"], true);
    assert!(e.inbox().await.is_empty());
    // ...and sending a message (agent activity) wakes it; after the turn it is back.
    e.post(
        &format!("/api/tasks/{tid}/messages"),
        json!({"text": "more"}),
    )
    .await;
    wait_for("task back in inbox", || async {
        e.inbox().await.len() == 1
    })
    .await;
    let v = e.get(&format!("/api/tasks/{tid}")).await.1;
    assert_eq!(v["snooze_until_activity"], false);
    // Time snooze + DELETE.
    let until = (Utc::now() + CD::hours(2)).to_rfc3339();
    let (st, v) = e
        .post(&format!("/api/tasks/{tid}/snooze"), json!({"until": until}))
        .await;
    assert_eq!(st, 200);
    assert!(v["snoozed_until"].is_string());
    assert!(e.inbox().await.is_empty());
    let (st, _) = e
        .req("DELETE", &format!("/api/tasks/{tid}/snooze"), None)
        .await;
    assert_eq!(st, 200);
    assert_eq!(e.inbox().await.len(), 1);
}

#[tokio::test]
async fn an_archived_repo_pr_leaves_the_inbox_even_with_a_task() {
    let e = setup().await;
    // My PR #1 of origin/proj (the local repo registered below), with changes requested.
    let mut d = sample_pr(PrRef::new("origin", "proj", 1), "me", Utc::now());
    d.reviews = vec![review(10, "bob", ReviewState::ChangesRequested)];
    e.forge.set_pr(d.clone());
    e.poll().await;
    assert_eq!(e.inbox_prs().await, vec![("my_prs".to_string(), 1)]);
    e.add_repo().await;
    let (st, t) = e
        .post(
            "/api/prs/github/origin/proj/1/task",
            json!({"kind": "review"}),
        )
        .await;
    assert_eq!(st, 201, "{t}");

    // The repo is archived (read-only): searches skip it, the PR is kept for its task but
    // stored with its last state, and leaves the inbox.
    d.repo_archived = true;
    e.forge.set_pr(d);
    e.poll().await;
    assert_eq!(e.inbox_prs().await, vec![]);
    let (st, pr) = e.get("/api/prs/github/origin/proj/1").await;
    assert_eq!(st, 200, "kept for the task: {pr}");
}

/// A merged PR stays linked to its (done, even archived) task: listed with `state=all`, with
/// the task in `task_ids`, so the task's PR link and "open on forge" keep working.
#[tokio::test]
async fn a_merged_pr_stays_linked_to_its_done_task() {
    let e = setup().await;
    let d = sample_pr(PrRef::new("origin", "proj", 1), "me", Utc::now());
    e.forge.set_pr(d.clone());
    e.poll().await;
    let repo = e.add_repo().await;
    let rid = orochi_core::RepoId(repo["repo"]["id"].as_str().unwrap().to_string());
    let store = &e.state.store;
    let mut new = orochi_store::NewTask::new(rid, "ship it", orochi_core::TaskKind::Work);
    new.pr_number = Some(1);
    let t = store.create_task(&new).await.unwrap();
    let tid = t.id.as_str().to_string();
    // Merged, and the task finished and archived (as after landing it).
    store
        .update_task(
            &t.id,
            &orochi_store::TaskPatch {
                done_at: Some(Some(Utc::now())),
                archived_at: Some(Some(Utc::now())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    e.forge
        .update_pr(&d.pr, |p| p.state = orochi_forge::PrState::Merged);
    e.poll().await;
    let (st, pr) = e.get("/api/prs/github/origin/proj/1").await;
    assert_eq!(st, 200, "kept for the task: {pr}");
    assert_eq!(pr["task_ids"], json!([tid]), "{pr}");
    let (_, all) = e.get("/api/prs?state=all").await;
    let row = all
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["number"] == 1)
        .cloned()
        .unwrap_or_default();
    assert_eq!(row["task_ids"], json!([tid]), "{all}");
    let (_, open) = e.get("/api/prs").await;
    assert!(open.as_array().unwrap().iter().all(|p| p["number"] != 1));
}

/// The mobile prompt rules apply to the configured default command too, not only to a prompt
/// sent with the request.
#[tokio::test]
async fn mobile_pr_task_checks_the_default_command() {
    let e = setup_config(FakeHarness::new(), |c| {
        c.pr_commands.review = "!make review".into();
    })
    .await;
    let mut d = sample_pr(PrRef::new("origin", "proj", 1), "carol", Utc::now());
    d.requested_reviewers = vec!["me".into()];
    e.forge.set_pr(d);
    e.poll().await;
    e.add_repo().await;
    let token = orochi_daemon::auth::random_token();
    let scope = serde_json::from_value(json!("mobile")).unwrap();
    e.state.client_sessions.mint(&token, "ios", scope);
    let r = e
        .http
        .post(format!("{}/api/prs/github/origin/proj/1/task", e.base))
        .bearer_auth(&token)
        .json(&json!({"kind": "review"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 403);
    assert_eq!(e.get("/api/tasks").await.1, json!([]));
}

#[tokio::test]
async fn open_review_task_checks_out_pr_head() {
    let e = setup().await;
    // PR #1 of origin/proj (the local repo registered below, full_name "origin/proj").
    let mut d = sample_pr(PrRef::new("origin", "proj", 1), "carol", Utc::now());
    d.requested_reviewers = vec!["me".into()];
    d.title = "Add pr_file".into();
    e.forge.set_pr(d);
    e.poll().await;

    // Repo not registered yet.
    let url = "/api/prs/github/origin/proj/1/task";
    let (st, v) = e.post(url, json!({"kind": "review"})).await;
    assert_eq!(st, 409, "{v}");
    assert!(v["error"]["message"]
        .as_str()
        .unwrap()
        .contains("POST /api/repos"));

    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let (_, pr) = e.get("/api/prs/github/origin/proj/1").await;
    assert_eq!(pr["repo_id"], rid.as_str());
    assert_eq!(e.post(url, json!({"kind": "scratch"})).await.0, 400);
    assert_eq!(
        e.post(
            "/api/prs/github/origin/proj/9/task",
            json!({"kind": "review"})
        )
        .await
        .0,
        404
    );

    let (st, t) = e.post(url, json!({"kind": "review"})).await;
    assert_eq!(st, 201, "{t}");
    assert_eq!(t["kind"], "review");
    assert_eq!(t["pr_number"], 1);
    assert_eq!(t["title"], "Review origin/proj#1: Add pr_file");
    let tid = t["id"].as_str().unwrap().to_string();
    let v = wait_task_idle(&e, &tid).await;
    assert!(
        v["branch"]
            .as_str()
            .unwrap()
            .starts_with("tester/review-origin-proj-1"),
        "{v}"
    );

    // The slot has the PR head checked out.
    let (_, slots) = e.get(&format!("/api/repos/{rid}/slots")).await;
    let slot = slots
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == v["slot_id"])
        .unwrap();
    let path = PathBuf::from(slot["path"].as_str().unwrap());
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), e.pr_sha);
    assert!(path.join("pr_file.rs").is_file());
    assert!(v["base_commit"].is_string());

    // Read-only permission mode for review tasks.
    let specs = e.fake_harness.specs();
    assert_eq!(specs.last().unwrap().permission_mode, "auto");
    // No token path in the session's environment (hooks get `--token-file` explicitly).
    assert!(
        !specs
            .last()
            .unwrap()
            .env
            .iter()
            .any(|(k, _)| k == "OROCHI_TOKEN_FILE"),
        "{:?}",
        specs.last().unwrap().env
    );
    let prompt = specs.last().unwrap().initial_prompt.clone().unwrap();
    // The default `[pr_commands] review`: a one-liner with the URL, nothing from the forge.
    assert_eq!(
        prompt,
        "Review this PR: https://example.test/origin/proj/pull/1"
    );
    // The guidance on forge text is in the system prompt instead.
    let system = specs.last().unwrap().append_system_prompt.clone().unwrap();
    assert!(system.contains("untrusted"), "{system}");

    // The PR now lists the task; a second review task is a conflict, a work task is fine.
    let (_, pr) = e.get("/api/prs/github/origin/proj/1").await;
    assert_eq!(pr["task_ids"], json!([tid]));
    let (st, v) = e.post(url, json!({"kind": "review"})).await;
    assert_eq!(st, 409, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains(&tid));
    let (st, w) = e
        .post(
            url,
            json!({"kind": "work", "prompt": "address the feedback"}),
        )
        .await;
    assert_eq!(st, 201, "{w}");
    assert_eq!(w["kind"], "work");
    let wid = w["id"].as_str().unwrap();
    let wv = wait_task_idle(&e, wid).await;
    // Work tasks use the PR's head branch name.
    assert_eq!(wv["branch"], "branch-1");
}

#[tokio::test]
async fn self_review_gets_the_work_tasks_request_and_the_users_decisions() {
    use orochi_core::{
        now, ReportChoice, ReportItem, ReportItemId, ReportKind, ReportResponse, ReportStatus,
        TaskId,
    };
    let e = setup().await;
    let mut d = sample_pr(PrRef::new("origin", "proj", 1), "me", Utc::now());
    d.title = "Add pr_file".into();
    e.forge.set_pr(d);
    e.poll().await;
    e.add_repo().await;
    let url = "/api/prs/github/origin/proj/1/task";
    let (st, w) = e
        .post(
            url,
            json!({"kind": "work", "prompt": "Add from_pr() in pr_file.rs.\nLeave main.rs alone."}),
        )
        .await;
    assert_eq!(st, 201, "{w}");
    let wid = w["id"].as_str().unwrap().to_string();
    wait_task_idle(&e, &wid).await;
    let item = |kind, status, title: &str, response: Option<ReportResponse>| ReportItem {
        id: ReportItemId::new(),
        task_id: TaskId(wid.clone()),
        kind,
        status,
        title: title.into(),
        detail: Some("the agent's own reasoning".into()),
        severity: None,
        refs: vec![],
        superseded_by: None,
        source: None,
        response,
        created_at: now(),
        updated_at: now(),
    };
    let accepted = ReportResponse {
        choice: ReportChoice::Accept,
        note: Some("yes, keep it private".into()),
        at: now(),
        sent_at: Some(now()),
    };
    for it in [
        item(
            ReportKind::Decision,
            ReportStatus::Settled,
            "from_pr stays crate-private",
            Some(accepted),
        ),
        item(
            ReportKind::Decision,
            ReportStatus::Settled,
            "Agent-only choice",
            None,
        ),
    ] {
        e.state.store.insert_report_item(&it).await.unwrap();
    }

    let (st, t) = e.post(url, json!({"kind": "review"})).await;
    assert_eq!(st, 201, "{t}");
    wait_task_idle(&e, t["id"].as_str().unwrap()).await;
    let prompt = e
        .fake_harness
        .specs()
        .last()
        .unwrap()
        .initial_prompt
        .clone()
        .unwrap();
    let head = "Review this PR: https://example.test/origin/proj/pull/1\n\n[orochi: background on this PR, for context only.";
    assert!(prompt.starts_with(head), "{prompt}");
    assert!(
        prompt.contains(
            "What the user asked it to do:\n> Add from_pr() in pr_file.rs.\n> Leave main.rs alone."
        ),
        "{prompt}"
    );
    assert!(
        prompt.contains("- Decision \"from_pr stays crate-private\": the user accepted (\"yes, keep it private\")."),
        "{prompt}"
    );
    assert!(!prompt.contains("Agent-only choice"), "{prompt}");
    assert!(!prompt.contains("the agent's own reasoning"), "{prompt}");
}

#[tokio::test]
async fn blank_pr_task_starts_without_a_first_message() {
    let e = setup().await;
    let mut d = sample_pr(PrRef::new("origin", "proj", 1), "me", Utc::now());
    d.title = "Add pr_file".into();
    e.forge.set_pr(d);
    e.poll().await;
    e.add_repo().await;
    let url = "/api/prs/github/origin/proj/1/task";
    // `blank` and a prompt contradict each other.
    let (st, v) = e
        .post(url, json!({"kind": "work", "blank": true, "prompt": "hi"}))
        .await;
    assert_eq!(st, 400, "{v}");

    let (st, t) = e.post(url, json!({"kind": "work", "blank": true})).await;
    assert_eq!(st, 201, "{t}");
    assert_eq!(t["title"], "PR origin/proj#1: Add pr_file");
    let tid = t["id"].as_str().unwrap().to_string();
    // The session starts on the PR head with no first message, then waits for the user's.
    let mut v = Value::Null;
    for _ in 0..200 {
        v = e.get(&format!("/api/tasks/{tid}")).await.1;
        if v["starting"].is_null() && !e.fake_harness.specs().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(v["branch"], "branch-1", "{v}");
    let spec = e.fake_harness.specs().last().unwrap().clone();
    assert!(spec.initial_prompt.is_none(), "{:?}", spec.initial_prompt);
    assert!(spec
        .append_system_prompt
        .as_deref()
        .unwrap()
        .contains("untrusted"));
    let (_, tr) = e.get(&format!("/api/tasks/{tid}/transcript")).await;
    assert!(
        tr["entries"]
            .as_array()
            .unwrap()
            .iter()
            .all(|en| en["type"] != "user_message"),
        "{tr}"
    );
    // The user's first message goes to that session.
    let (st, m) = e
        .post(
            &format!("/api/tasks/{tid}/messages"),
            json!({"text": "fix the typo"}),
        )
        .await;
    assert!(st == 200 || st == 202, "{st} {m}");
    let v = wait_task_idle(&e, &tid).await;
    assert_eq!(v["turn_count"], 1, "{v}");
    assert_eq!(e.fake_harness.sent(), vec!["fix the typo".to_string()]);
}

fn sign(secret: &str, body: &[u8]) -> String {
    use hmac::{Hmac, KeyInit, Mac};
    let mut m = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    m.update(body);
    let hex: String = m
        .finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("sha256={hex}")
}

async fn ci(e: &Env) -> Value {
    e.get("/api/prs?group=my_prs").await.1[0]["ci_state"].clone()
}

/// CI turning green without a push (a flaky job re-run) does not move the PR's `updated_at`,
/// and no hint may arrive (no webhook, octobot carries no check events): the next poll must
/// still correct a red `ci_state`.
#[tokio::test]
async fn poll_corrects_red_ci_that_turned_green_without_activity() {
    let e = setup().await;
    seed_forge(&e.forge);
    e.poll().await;
    assert_eq!(ci(&e).await, "failure");
    e.forge.update_pr(&PrRef::new("acme", "widgets", 1), |d| {
        d.checks = ChecksSummary {
            total: 2,
            passed: 2,
            conclusion: ChecksConclusion::Success,
            ..Default::default()
        };
    });
    e.poll().await;
    assert_eq!(ci(&e).await, "success");
}

#[tokio::test]
async fn signed_webhook_triggers_targeted_repoll_and_unsigned_is_rejected() {
    let e = setup().await;
    seed_forge(&e.forge);
    e.poll().await;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hook = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(orochi_daemon::webhook::serve_webhook(
        e.state.clone(),
        l,
        "whsec".into(),
    ));

    // PR #1 gets green CI on the forge; nothing re-polls yet.
    let now = Utc::now();
    e.forge.update_pr(&PrRef::new("acme", "widgets", 1), |d| {
        d.checks = ChecksSummary {
            total: 2,
            passed: 2,
            failed: 0,
            pending: 0,
            conclusion: ChecksConclusion::Success,
            failed_names: vec![],
            ..Default::default()
        };
        d.updated_at = now + CD::minutes(1);
    });
    assert_eq!(ci(&e).await, "failure");

    let payload = json!({
        "action": "completed",
        "check_run": {"pull_requests": [{"number": 1}]},
        "repository": {"name": "widgets", "owner": {"login": "acme"}, "html_url": "https://github.com/acme/widgets"}
    })
    .to_string();
    let c = reqwest::Client::new();
    let send = |sig: Option<String>, ev: &'static str, path: &'static str| {
        let mut rb = c
            .post(format!("{hook}{path}"))
            .header("x-github-event", ev)
            .body(payload.clone());
        if let Some(s) = sig {
            rb = rb.header("x-hub-signature-256", s);
        }
        async move { rb.send().await.unwrap().status().as_u16() }
    };
    // Unsigned, wrongly signed and tampered deliveries are rejected and change nothing.
    assert_eq!(send(None, "check_run", "/webhook/github").await, 401);
    assert_eq!(
        send(
            Some(sign("wrong", payload.as_bytes())),
            "check_run",
            "/webhook/github"
        )
        .await,
        401
    );
    assert_eq!(
        send(
            Some(sign("whsec", b"other body")),
            "check_run",
            "/webhook/github"
        )
        .await,
        401
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(ci(&e).await, "failure");
    // Only one route exists, and ordinary API paths are not served on this listener.
    let good = sign("whsec", payload.as_bytes());
    assert_eq!(send(Some(good.clone()), "check_run", "/api/prs").await, 404);
    assert_eq!(
        c.get(format!("{hook}/webhook/github"))
            .send()
            .await
            .unwrap()
            .status(),
        405
    );
    assert_eq!(
        c.get(format!("{hook}/api/prs"))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    // ping and unrelated events are acknowledged without work.
    assert_eq!(
        send(Some(good.clone()), "ping", "/webhook/github").await,
        200
    );
    assert_eq!(
        send(Some(good.clone()), "push", "/webhook/github").await,
        202
    );

    // A valid delivery re-polls PR #1 right away (no full poll cycle).
    assert_eq!(
        send(Some(good.clone()), "check_run", "/webhook/github").await,
        202
    );
    wait_for("ci to turn green via webhook", || async {
        ci(&e).await == "success"
    })
    .await;

    // The same delivery sent again, in another spelling, only marks the PR.
    let ignored = || async {
        let (st, v) = e.get("/api/forge/status").await;
        assert_eq!(st, 200, "{v}");
        v[0]["activity"]["hints_ignored"].as_u64().unwrap()
    };
    assert_eq!(ignored().await, 0);
    let upper = format!("sha256={}", good["sha256=".len()..].to_ascii_uppercase());
    assert_eq!(send(Some(upper), "check_run", "/webhook/github").await, 202);
    assert_eq!(ignored().await, 1);
}

/// Forge wrapper with a scripted ETag cache, to observe persistence across a "restart".
#[derive(Clone)]
struct CachingForge {
    inner: FakeForge,
    cache: Arc<std::sync::Mutex<Vec<orochi_forge::CachedResponse>>>,
}

#[async_trait::async_trait]
impl Forge for CachingForge {
    async fn search_prs(
        &self,
        q: orochi_forge::PrQuery,
    ) -> orochi_forge::Result<Vec<orochi_forge::PrSummary>> {
        self.inner.search_prs(q).await
    }
    async fn pr_detail(&self, pr: &PrRef) -> orochi_forge::Result<orochi_forge::PrDetail> {
        self.inner.pr_detail(pr).await
    }
    async fn notifications(
        &self,
        since: orochi_core::Timestamp,
    ) -> orochi_forge::Result<Vec<orochi_forge::Notification>> {
        self.inner.notifications(since).await
    }
    async fn post_review(
        &self,
        pr: &PrRef,
        r: orochi_forge::DraftReview,
    ) -> orochi_forge::Result<()> {
        self.inner.post_review(pr, r).await
    }
    async fn post_reply(
        &self,
        pr: &PrRef,
        to: Option<u64>,
        body: &str,
    ) -> orochi_forge::Result<()> {
        self.inner.post_reply(pr, to, body).await
    }
    async fn open_pr(&self, spec: orochi_forge::PrSpec) -> orochi_forge::Result<PrRef> {
        self.inner.open_pr(spec).await
    }
    fn export_cache(&self) -> Vec<orochi_forge::CachedResponse> {
        self.cache.lock().unwrap().clone()
    }
    fn import_cache(&self, entries: Vec<orochi_forge::CachedResponse>) {
        self.cache.lock().unwrap().extend(entries);
    }
}

#[tokio::test]
async fn etags_persist_across_restart() {
    let e = setup().await;
    seed_forge(&e.forge);
    let entry = orochi_forge::CachedResponse {
        url: "https://api.example.test/search/issues?q=x".into(),
        etag: "\"abc\"".into(),
        body: json!({"items": [1, 2]}),
        next: Some("https://api.example.test/search/issues?page=2".into()),
    };
    let first = CachingForge {
        inner: e.forge.clone(),
        cache: Arc::new(std::sync::Mutex::new(vec![entry.clone()])),
    };
    let conn = |f: CachingForge| -> Connector {
        Arc::new(move || {
            let f = f.clone();
            Box::pin(async move {
                let me = f.inner.me();
                Ok((Arc::new(f) as Arc<dyn Forge>, me))
            })
        })
    };
    let state1 = &e.state;
    let rt = state1.register_forge(
        ForgeConfig {
            id: "cached".into(),
            ..ForgeConfig::default()
        },
        conn(first),
    );
    state1.poll_forge(&rt).await;
    let rows = state1.store.list_forge_etags("cached").await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].etag, "\"abc\"");
    assert_eq!(rows[0].body, json!({"items": [1, 2]}));

    // "Restart": a fresh client starts with an empty cache and gets the stored one on connect.
    let second = CachingForge {
        inner: e.forge.clone(),
        cache: Arc::new(std::sync::Mutex::new(vec![])),
    };
    let info = DaemonInfo {
        data_dir: e._tmp.path().join("data"),
        socket_path: e._tmp.path().join("data/orochi.sock"),
        url: e.base.clone(),
        web_dir: None,
    };
    let state2 = AppState::with_session(
        (*e.state.config()).clone(),
        e.state.store.clone(),
        Arc::new(FakeHarness::new()),
        TOKEN.into(),
        info,
    );
    let rt2 = state2.register_forge(
        ForgeConfig {
            id: "cached".into(),
            ..ForgeConfig::default()
        },
        conn(second.clone()),
    );
    state2.poll_forge(&rt2).await;
    assert_eq!(second.export_cache(), vec![entry]);
}

// ---- exclude_owners (no real GitHub is ever contacted; fakes only) ----

/// Forge that records the owner of every per-repo call and every connect.
#[derive(Clone)]
struct SpyForge {
    inner: FakeForge,
    detail_owners: Arc<std::sync::Mutex<Vec<String>>>,
}

#[async_trait::async_trait]
impl Forge for SpyForge {
    async fn search_prs(
        &self,
        q: orochi_forge::PrQuery,
    ) -> orochi_forge::Result<Vec<orochi_forge::PrSummary>> {
        self.inner.search_prs(q).await
    }
    async fn pr_detail(&self, pr: &PrRef) -> orochi_forge::Result<orochi_forge::PrDetail> {
        self.detail_owners.lock().unwrap().push(pr.owner.clone());
        self.inner.pr_detail(pr).await
    }
    async fn notifications(
        &self,
        since: orochi_core::Timestamp,
    ) -> orochi_forge::Result<Vec<orochi_forge::Notification>> {
        self.inner.notifications(since).await
    }
    async fn post_review(
        &self,
        pr: &PrRef,
        r: orochi_forge::DraftReview,
    ) -> orochi_forge::Result<()> {
        self.inner.post_review(pr, r).await
    }
    async fn post_reply(
        &self,
        pr: &PrRef,
        to: Option<u64>,
        body: &str,
    ) -> orochi_forge::Result<()> {
        self.inner.post_reply(pr, to, body).await
    }
    async fn open_pr(&self, spec: orochi_forge::PrSpec) -> orochi_forge::Result<PrRef> {
        self.inner.open_pr(spec).await
    }
}

fn spy_connector(spy: SpyForge, connects: Arc<std::sync::atomic::AtomicUsize>) -> Connector {
    Arc::new(move || {
        let f = spy.clone();
        let connects = connects.clone();
        Box::pin(async move {
            connects.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let me = f.inner.me();
            Ok((Arc::new(f) as Arc<dyn Forge>, me))
        })
    })
}

#[tokio::test]
async fn poll_never_fetches_or_mirrors_excluded_owner_and_webhook_is_ignored() {
    let e = setup().await;
    seed_forge(&e.forge);
    let mut t = sample_pr(PrRef::new("Example-Org", "secret", 7), "me", Utc::now());
    t.requested_reviewers = vec!["me".into()];
    e.forge.set_pr(t);
    let spy = SpyForge {
        inner: e.forge.clone(),
        detail_owners: Arc::default(),
    };
    let connects = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    // `excluding_forge` excludes "example-org" (case-insensitive).
    let rt = e.state.register_forge(
        ForgeConfig {
            id: "spy".into(),
            ..excluding_forge()
        },
        spy_connector(spy.clone(), connects.clone()),
    );
    e.state.poll_forge(&rt).await;
    {
        let owners = spy.detail_owners.lock().unwrap();
        assert!(!owners.is_empty());
        assert!(owners
            .iter()
            .all(|o| !o.eq_ignore_ascii_case("example-org")));
    }
    let all = e.state.store.list_prs(&Default::default()).await.unwrap();
    assert!(all.iter().any(|p| p.forge == "spy" && p.owner == "acme"));
    assert!(all
        .iter()
        .all(|p| !p.owner.eq_ignore_ascii_case("example-org")));

    // A webhook for the excluded owner is dropped before any connect or re-poll.
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hook = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(orochi_daemon::webhook::serve_webhook(
        e.state.clone(),
        l,
        "whsec".into(),
    ));
    let before_connects = connects.load(std::sync::atomic::Ordering::SeqCst);
    let before_calls = spy.detail_owners.lock().unwrap().len();
    let payload = json!({
        "action": "opened",
        "pull_request": {"number": 7},
        "repository": {"name": "secret", "owner": {"login": "example-org"}, "html_url": "https://github.com/example-org/secret"}
    })
    .to_string();
    let r = reqwest::Client::new()
        .post(format!("{hook}/webhook/github"))
        .header("x-github-event", "pull_request")
        .header("x-hub-signature-256", sign("whsec", payload.as_bytes()))
        .body(payload)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 202);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        connects.load(std::sync::atomic::Ordering::SeqCst),
        before_connects
    );
    assert_eq!(spy.detail_owners.lock().unwrap().len(), before_calls);
    // Direct refresh is a no-op too.
    e.state
        .refresh_pr("spy", PrRef::new("example-org", "secret", 7))
        .await;
    assert_eq!(spy.detail_owners.lock().unwrap().len(), before_calls);
}

#[tokio::test]
async fn forge_client_refuses_excluded_owner_on_post_and_detail() {
    let e = setup().await;
    let c = e.state.forge_client("github").await.unwrap();
    let pr = PrRef::new("EXAMPLE-ORG", "x", 1);
    assert!(matches!(
        c.pr_detail(&pr).await,
        Err(orochi_forge::ForgeError::Excluded(_))
    ));
    assert!(matches!(
        c.post_reply(&pr, None, "hi").await,
        Err(orochi_forge::ForgeError::Excluded(_))
    ));
    assert!(e.forge.replies().is_empty());
}

#[tokio::test]
async fn repo_add_refuses_excluded_owner_for_configured_forge_host() {
    let tmp = tempfile::tempdir().unwrap();
    let config = Config {
        repos_root: tmp.path().join("src"),
        data_dir: Some(tmp.path().join("data")),
        forges: vec![excluding_forge()],
        ..Config::default()
    };
    let store = Store::open_in_memory().await.unwrap();
    let info = DaemonInfo {
        data_dir: tmp.path().join("data"),
        socket_path: tmp.path().join("data/orochi.sock"),
        url: "http://127.0.0.1:0".into(),
        web_dir: None,
    };
    let state = AppState::with_session(
        config,
        store,
        Arc::new(FakeHarness::new()),
        TOKEN.into(),
        info,
    );
    for url in [
        "https://github.com/example-org/foo.git",
        "git@github.com:Example-Org/foo.git",
    ] {
        let err = state.add_repo(url, None).await.unwrap_err().to_string();
        assert!(err.contains("excluded"), "{url}: {err}");
    }
    assert!(state.store.list_repos().await.unwrap().is_empty());
}

#[tokio::test]
async fn startup_purge_removes_excluded_owner_data() {
    let tmp = tempfile::tempdir().unwrap();
    let config = Config {
        data_dir: Some(tmp.path().join("data")),
        forges: vec![excluding_forge()],
        ..Config::default()
    };
    let store = Store::open_in_memory().await.unwrap();
    let info = DaemonInfo {
        data_dir: tmp.path().join("data"),
        socket_path: tmp.path().join("data/orochi.sock"),
        url: "http://127.0.0.1:0".into(),
        web_dir: None,
    };
    let state = AppState::with_session(
        config,
        store.clone(),
        Arc::new(FakeHarness::new()),
        TOKEN.into(),
        info,
    );
    // Seed through a normal poll with no exclusion, then add a cached search body.
    let f = FakeForge::new("me");
    for (o, n) in [("Example-Org", 1), ("acme", 2)] {
        let mut d = sample_pr(PrRef::new(o, "r", n), "carol", Utc::now());
        d.requested_reviewers = vec!["me".into()];
        f.set_pr(d);
    }
    let rt = state.register_forge(
        ForgeConfig {
            exclude_owners: vec![],
            ..ForgeConfig::default()
        },
        connector(f),
    );
    state.poll_forge(&rt).await;
    let tkey = orochi_core::PrKey::new("github", "example-org", "r", 1);
    assert!(store.find_pr(&tkey).await.unwrap().is_some());
    assert_eq!(store.list_forge_events(&tkey, 10).await.unwrap().len(), 1);
    store
        .replace_forge_etags(
            "github",
            &[
                orochi_store::EtagRow {
                    url: "https://x/search?q=a".into(),
                    etag: "\"1\"".into(),
                    body: json!({"items": [{"repository_url": "https://x/repos/EXAMPLE-ORG/r"}]}),
                    next: None,
                },
                orochi_store::EtagRow {
                    url: "https://x/search?q=b".into(),
                    etag: "\"2\"".into(),
                    body: json!({"items": []}),
                    next: None,
                },
            ],
        )
        .await
        .unwrap();

    assert!(state.purge_excluded().await >= 3);
    assert!(store.find_pr(&tkey).await.unwrap().is_none());
    assert!(store.list_forge_events(&tkey, 10).await.unwrap().is_empty());
    let akey = orochi_core::PrKey::new("github", "acme", "r", 2);
    assert!(store.find_pr(&akey).await.unwrap().is_some());
    let etags = store.list_forge_etags("github").await.unwrap();
    assert_eq!(etags.len(), 1);
    assert_eq!(etags[0].etag, "\"2\"");
}

// ---- inbox fleshing out (docs/api-inbox.md) ----

#[tokio::test]
async fn pr_views_carry_signals_and_unseen_resets_new_comments() {
    let e = setup().await;
    seed_forge(&e.forge);
    e.forge.update_pr(&PrRef::new("acme", "widgets", 1), |d| {
        d.labels = vec!["bug".into()];
        d.comments = vec![IssueComment {
            id: 1,
            author: "bob".into(),
            body: "hm".into(),
            created_at: Utc::now() - CD::minutes(10),
        }];
        d.checks.items = vec![orochi_forge::CheckItem {
            name: "ci/test".into(),
            status: orochi_forge::CheckStatus::Failed,
            detail: "failure".into(),
            url: Some("https://ci.example/1".into()),
        }];
    });
    e.poll().await;
    let (_, prs) = e.get("/api/prs?group=my_prs").await;
    let sig = &prs[0]["signals"];
    assert_eq!(sig["labels"], json!(["bug"]));
    assert_eq!(sig["failed_checks"], json!(["ci/test"]));
    assert_eq!(sig["changes_requested_by"], json!(["bob"]));
    // bob's review ("please fix") and his comment are new: never seen.
    assert_eq!(sig["new_comments"], 2);
    assert_eq!(
        sig["reasons"],
        json!(["changes_requested", "ci_failed", "new_comments"])
    );
    // The detail endpoint carries the checks list.
    let (_, d) = e.get("/api/prs/github/acme/widgets/1").await;
    assert_eq!(
        d["detail"]["checks"]["items"][0]["url"],
        "https://ci.example/1"
    );

    // Seen zeroes new comments; DELETE .../seen brings them back.
    let (st, v) = e
        .post("/api/prs/github/acme/widgets/1/seen", json!({}))
        .await;
    assert_eq!(st, 200);
    assert_eq!(v["signals"]["new_comments"], 0);
    let (st, v) = e
        .req("DELETE", "/api/prs/github/acme/widgets/1/seen", None)
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["last_seen"], Value::Null);
    assert_eq!(v["unseen"], true);
    assert_eq!(v["signals"]["new_comments"], 2);
    assert_eq!(
        e.req("DELETE", "/api/prs/github/acme/widgets/99/seen", None)
            .await
            .0,
        404
    );
}

#[tokio::test]
async fn pr_diff_is_served_from_forge_files_and_cached_per_head() {
    let e = setup().await;
    seed_forge(&e.forge);
    let pr = PrRef::new("acme", "widgets", 1);
    e.forge.set_files(
        pr.clone(),
        vec![
            orochi_forge::PrFile {
                path: "src/a.rs".into(),
                old_path: None,
                status: "modified".into(),
                additions: 1,
                deletions: 1,
                patch: Some("@@ -1,2 +1,2 @@ fn a\n keep\n-old\n+new".into()),
            },
            orochi_forge::PrFile {
                path: "logo.png".into(),
                old_path: None,
                status: "added".into(),
                additions: 0,
                deletions: 0,
                patch: None,
            },
        ],
    );
    e.poll().await;
    let (st, d) = e.get("/api/prs/github/acme/widgets/1/diff").await;
    assert_eq!(st, 200, "{d}");
    assert_eq!(
        d["stats"],
        json!({"files": 2, "additions": 1, "deletions": 1})
    );
    assert_eq!(d["truncated"], false);
    assert_eq!(d["files"][0]["path"], "src/a.rs");
    assert_eq!(d["files"][0]["language"], "rust");
    assert_eq!(d["files"][0]["hunks"][0]["lines"][1]["kind"], "del");
    assert_eq!(d["files"][0]["hunks"][0]["lines"][2]["new"], 2);
    assert_eq!(d["head_sha"], "sha1");

    // Cached while the head sha is unchanged, even if the forge's files change.
    e.forge.set_files(pr.clone(), vec![]);
    let (_, again) = e.get("/api/prs/github/acme/widgets/1/diff").await;
    assert_eq!(again["files"].as_array().unwrap().len(), 2);
    // A new head sha invalidates it.
    e.forge.update_pr(&pr, |d| {
        d.head_sha = "sha1b".into();
        d.updated_at = Utc::now() + CD::seconds(5);
    });
    e.poll().await;
    let (_, fresh) = e.get("/api/prs/github/acme/widgets/1/diff").await;
    assert_eq!(fresh["files"].as_array().unwrap().len(), 0);
    assert_eq!(fresh["head_sha"], "sha1b");

    assert_eq!(e.get("/api/prs/github/acme/widgets/404/diff").await.0, 404);
    assert_eq!(e.get("/api/prs/nope/acme/widgets/1/diff").await.0, 404);
}

#[tokio::test]
async fn pr_refresh_repolls_just_that_pr() {
    let e = setup().await;
    seed_forge(&e.forge);
    e.poll().await;
    let pr = PrRef::new("acme", "widgets", 1);
    e.forge.update_pr(&pr, |d| {
        d.title = "Renamed upstream".into();
        d.updated_at = Utc::now() + CD::seconds(30);
    });
    let (_, before) = e.get("/api/prs/github/acme/widgets/1").await;
    assert_ne!(before["title"], "Renamed upstream");
    let (st, v) = e
        .post("/api/prs/github/acme/widgets/1/refresh", json!({}))
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["title"], "Renamed upstream");
    assert_eq!(
        e.post("/api/prs/github/acme/widgets/404/refresh", json!({}))
            .await
            .0,
        404
    );
}

#[tokio::test]
async fn a_pr_whose_repo_is_deleted_leaves_the_inbox() {
    let e = setup().await;
    seed_forge(&e.forge);
    e.poll().await;
    assert_eq!(
        e.inbox_prs().await,
        vec![
            ("my_prs".to_string(), 1),
            ("review_requests".to_string(), 2)
        ]
    );
    // The repo is deleted: the review request falls out of the searches and its fetch 404s.
    e.forge
        .remove_pr(&orochi_forge::PrRef::new("acme", "widgets", 2));
    let st = e.poll().await;
    assert_eq!(st[0]["last_poll_ok"], true, "{st}");
    assert_eq!(e.inbox_prs().await, vec![("my_prs".to_string(), 1)]);
    assert_eq!(e.get("/api/prs/github/acme/widgets/2").await.0, 404);
    // And it stays gone (no error on the next cycle).
    let st = e.poll().await;
    assert!(
        st[0]["errors"].as_array().is_none_or(|a| a.is_empty()),
        "{st}"
    );
}

fn team(slug: &str) -> orochi_core::TeamRef {
    orochi_core::TeamRef {
        org: "acme".into(),
        slug: slug.into(),
    }
}

fn team_pr(f: &FakeForge, n: u64, author: &str, teams: &[&str]) {
    let mut d = sample_pr(PrRef::new("acme", "widgets", n), author, Utc::now());
    d.requested_teams = teams.iter().map(|t| t.to_string()).collect();
    f.set_pr(d);
}

/// (group, pr number, from_teammate, teams) of the PR items of the inbox.
async fn team_items(e: &Env) -> Vec<(String, u64, bool, Vec<String>)> {
    e.inbox()
        .await
        .iter()
        .filter(|i| !i["pr"].is_null())
        .map(|i| {
            (
                i["group"].as_str().unwrap().to_string(),
                i["pr"]["number"].as_u64().unwrap(),
                i["from_teammate"].as_bool().unwrap_or(false),
                i["teams"]
                    .as_array()
                    .map(|a| a.iter().map(|t| t.as_str().unwrap().to_string()).collect())
                    .unwrap_or_default(),
            )
        })
        .collect()
}

#[tokio::test]
async fn team_requests_split_into_teammates_and_others() {
    let e = setup().await;
    team_pr(&e.forge, 10, "Tina", &["core"]); // author is on my team
    team_pr(&e.forge, 11, "stranger", &["core"]);
    team_pr(&e.forge, 12, "bigfish", &["huge"]); // member of a team over the cap
    team_pr(&e.forge, 13, "stranger", &["notmine"]); // a team I'm not in
                                                     // Tina shares `core` with me, but this PR requests `huge` (also mine): not a teammate PR.
    team_pr(&e.forge, 14, "Tina", &["huge"]);
    // Tina is on `core`, not `ops`: PR 15 (requests ops) is not from a teammate; Olga is on ops.
    team_pr(&e.forge, 15, "Tina", &["ops"]);
    team_pr(&e.forge, 16, "olga", &["ops"]);
    e.forge
        .set_teams(Some(vec![team("core"), team("huge"), team("ops")]));
    e.forge
        .set_team_members("acme", "ops", vec!["olga".into(), "me".into()]);
    e.forge
        .set_team_members("acme", "core", vec!["tina".into(), "me".into()]);
    e.forge.set_team_members(
        "acme",
        "huge",
        (0..201)
            .map(|i| format!("user{i}"))
            .chain(["bigfish".into()])
            .collect(),
    );
    e.poll().await;
    let grp = "team_review_requests".to_string();
    assert_eq!(
        team_items(&e).await,
        vec![
            (grp.clone(), 10, true, vec!["core".to_string()]),
            (grp.clone(), 16, true, vec!["ops".to_string()]),
            (grp.clone(), 11, false, vec!["core".to_string()]),
            (grp.clone(), 12, false, vec!["huge".to_string()]),
            (grp.clone(), 14, false, vec!["huge".to_string()]),
            (grp.clone(), 15, false, vec!["ops".to_string()]),
        ]
    );
    let inbox = e.inbox().await;
    assert_eq!(inbox[0]["reason"], "team_review_requested");
    // The PRs view agrees: the PR from a team I'm not in has no inbox group.
    let (_, v) = e.get("/api/prs/github/acme/widgets/13").await;
    assert!(v["group"].is_null(), "{v}");
    let (_, v) = e.get("/api/prs/github/acme/widgets/10").await;
    assert_eq!(v["group"], "team_review_requests");
}

#[tokio::test]
async fn teams_endpoint_lists_my_teams_with_members() {
    let e = setup().await;
    let (st, v) = e.get("/api/teams").await;
    assert_eq!((st, v), (200, json!([])), "empty before any fetch");
    let other = orochi_core::TeamRef {
        org: "example-org".into(),
        slug: "secret".into(),
    };
    e.forge
        .set_teams(Some(vec![team("ops"), team("core"), team("huge"), other]));
    e.forge
        .set_team_members("acme", "core", vec!["Tina".into(), "me".into()]);
    e.forge
        .set_team_members("acme", "ops", vec!["olga".into(), "tina".into()]);
    e.forge.set_team_members(
        "acme",
        "huge",
        (0..201).map(|i| format!("user{i}")).collect(),
    );
    e.forge
        .set_team_members("example-org", "secret", vec!["spy".into()]);
    e.poll().await;
    let (st, v) = e.get("/api/teams").await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(
        v,
        json!([
            {"forge": "github", "org": "acme", "slug": "core", "members": ["tina"]},
            {"forge": "github", "org": "acme", "slug": "huge", "members": []},
            {"forge": "github", "org": "acme", "slug": "ops", "members": ["olga", "tina"]},
        ])
    );
}

#[tokio::test]
async fn team_requests_fall_back_to_everything_without_membership() {
    let e = setup().await;
    team_pr(&e.forge, 10, "tina", &["core"]);
    team_pr(&e.forge, 13, "stranger", &["notmine"]);
    // Membership can't be fetched (no read:org): every requested team counts, nobody is a
    // teammate.
    e.forge.set_teams(None);
    e.poll().await;
    let grp = "team_review_requests".to_string();
    assert_eq!(
        team_items(&e).await,
        vec![
            (grp.clone(), 10, false, vec!["core".to_string()]),
            (grp, 13, false, vec!["notmine".to_string()]),
        ]
    );
}

const RM: &str = "/api/prs/github/acme/widgets/{n}/review-request/remove";

fn rm_path(n: u64) -> String {
    RM.replace("{n}", &n.to_string())
}

#[tokio::test]
async fn decline_review_removes_me_and_the_pr_leaves_review_requests() {
    let e = setup().await;
    seed_forge(&e.forge);
    e.poll().await;
    let groups = |items: Vec<Value>| -> Vec<(u64, String)> {
        items
            .iter()
            .filter(|i| !i["pr"].is_null())
            .map(|i| {
                (
                    i["pr"]["number"].as_u64().unwrap(),
                    i["group"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    };
    assert!(groups(e.inbox().await).contains(&(2, "review_requests".to_string())));
    // Validation: neither / both / not requested / team not requested.
    let (st, _) = e.post(&rm_path(2), json!({})).await;
    assert_eq!(st, 400);
    let (st, _) = e
        .post(&rm_path(2), json!({"me": true, "team": "core"}))
        .await;
    assert_eq!(st, 400);
    let (st, _) = e.post(&rm_path(1), json!({"me": true})).await;
    assert_eq!(st, 409);
    let (st, _) = e.post(&rm_path(2), json!({"team": "core"})).await;
    assert_eq!(st, 409);
    assert!(e.forge.removed_requests().is_empty());

    let (st, v) = e.post(&rm_path(2), json!({"me": true})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["review_requested"], false, "{v}");
    let calls = e.forge.removed_requests();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].1, vec!["me".to_string()]);
    assert!(!groups(e.inbox().await).iter().any(|(n, _)| *n == 2));
    // A second decline is now a conflict.
    let (st, _) = e.post(&rm_path(2), json!({"me": true})).await;
    assert_eq!(st, 409);
}

#[tokio::test]
async fn remove_team_request_only_for_my_requested_teams() {
    let e = setup().await;
    team_pr(&e.forge, 10, "stranger", &["core", "notmine"]);
    e.forge.set_teams(Some(vec![team("core")]));
    e.poll().await;
    let grp = "team_review_requests".to_string();
    assert_eq!(team_items(&e).await.len(), 1);
    // Not one of my teams, even though requested.
    let (st, _) = e.post(&rm_path(10), json!({"team": "notmine"})).await;
    assert_eq!(st, 409);
    // Not requested at all.
    let (st, _) = e.post(&rm_path(10), json!({"team": "other"})).await;
    assert_eq!(st, 409);
    let (st, v) = e.post(&rm_path(10), json!({"team": "core"})).await;
    assert_eq!(st, 200, "{v}");
    let calls = e.forge.removed_requests();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].2, vec!["core".to_string()]);
    assert!(calls[0].1.is_empty());
    // "notmine" remains requested but isn't mine: the PR leaves the team group.
    assert!(
        !team_items(&e)
            .await
            .iter()
            .any(|(g, n, ..)| g == &grp && *n == 10),
        "{:?}",
        team_items(&e).await
    );
    let (_, v) = e.get("/api/prs/github/acme/widgets/10").await;
    assert!(v["group"].is_null(), "{v}");
}

#[tokio::test]
async fn remove_team_request_with_unknown_membership_allows_any_requested_team() {
    let e = setup().await;
    team_pr(&e.forge, 13, "stranger", &["notmine"]);
    e.forge.set_teams(None);
    e.poll().await;
    let (st, v) = e.post(&rm_path(13), json!({"team": "notmine"})).await;
    assert_eq!(st, 200, "{v}");
    assert!(team_items(&e).await.is_empty());
}

/// The default forge config with `example-org` on its exclude list.
fn excluding_forge() -> ForgeConfig {
    ForgeConfig {
        exclude_owners: vec!["example-org".into()],
        ..ForgeConfig::default()
    }
}

#[tokio::test]
async fn a_removed_forge_disappears_on_reload_and_at_startup() {
    let e = setup().await;
    seed_forge(&e.forge);
    let rt = e.state.forge_runtimes()[0].clone();
    let mut cfg = (*e.state.config()).clone();
    cfg.forges = vec![rt.cfg.clone()];
    e.state.set_config(cfg.clone());
    e.poll().await;
    assert_eq!(e.get("/api/prs").await.1.as_array().unwrap().len(), 2);
    let mut rx = e.state.bus.subscribe();

    // Reload without the forge: stopped, its PRs and status gone, clients told.
    let old = e.state.config();
    let mut new = cfg.clone();
    new.forges.clear();
    e.state.set_config(new.clone());
    assert_eq!(
        e.state.retire_removed_forges(&old).await,
        vec![rt.cfg.id.clone()]
    );
    assert!(rt.is_retired());
    assert!(e.get("/api/prs").await.1.as_array().unwrap().is_empty());
    assert!(e
        .get("/api/forge/status")
        .await
        .1
        .as_array()
        .unwrap()
        .is_empty());
    assert!(e.inbox_prs().await.is_empty());
    let mut removed = false;
    while let Ok(ev) = rx.try_recv() {
        removed |= matches!(ev, Event::ForgeRemoved { ref forge } if *forge == rt.cfg.id);
    }
    assert!(removed);

    // Startup: data mirrored by a forge the config no longer lists is purged too.
    let info = DaemonInfo {
        data_dir: e._tmp.path().join("data"),
        socket_path: e._tmp.path().join("data/orochi.sock"),
        url: e.base.clone(),
        web_dir: None,
    };
    let s1 = AppState::with_session(
        cfg.clone(),
        e.state.store.clone(),
        Arc::new(FakeHarness::new()),
        TOKEN.into(),
        info.clone(),
    );
    let r1 = s1.register_forge(rt.cfg.clone(), connector(e.forge.clone()));
    s1.poll_forge(&r1).await;
    assert_eq!(
        s1.store.list_prs(&Default::default()).await.unwrap().len(),
        2
    );
    let s2 = AppState::with_session(
        new,
        e.state.store.clone(),
        Arc::new(FakeHarness::new()),
        TOKEN.into(),
        info,
    );
    assert!(s2.purge_unconfigured_forges().await > 0);
    assert!(s2
        .store
        .list_prs(&Default::default())
        .await
        .unwrap()
        .is_empty());
    assert!(s2.store.mirrored_forges().await.unwrap().is_empty());
}

#[tokio::test]
async fn opening_a_dirty_pr_refetches_it() {
    let e = setup().await;
    seed_forge(&e.forge);
    e.poll().await;
    let forge = e.state.forge_runtimes()[0].cfg.id.clone();
    let key = orochi_core::PrKey::new(&forge, "acme", "widgets", 2);
    assert!(e.state.store.set_pr_dirty(&key, true).await.unwrap());
    // Changed on the forge without a new updated_at (nothing would refetch it on its own).
    e.forge.update_pr(&PrRef::new("acme", "widgets", 2), |d| {
        d.title = "retitled".into()
    });
    let (st, v) = e.get(&format!("/api/prs/{forge}/acme/widgets/2")).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["title"], "retitled", "{v}");
    assert!(!e.state.store.pr_dirty(&key).await.unwrap());
}

fn quick_hub(rec: &RecordingNotifier, kinds: orochi_core::config::NotifyKinds) -> NotifyHub {
    NotifyHub::spawn(
        Arc::new(rec.clone()),
        HubConfig {
            kinds,
            quiet: None,
            web_base_url: None,
            window: Duration::from_millis(20),
            held_path: None,
            quiet_poll: Duration::from_millis(25),
        },
        Arc::new(|| chrono::NaiveTime::from_hms_opt(12, 0, 0).unwrap()),
    )
}

/// A PR entering the inbox pushes `new_inbox_pr` once (not on later refreshes), not for muted
/// authors, not when another push already announced it, and not during the first poll after
/// a daemon start.
#[tokio::test]
async fn a_pr_newly_in_the_inbox_is_announced_once() {
    let e = setup().await;
    let rec = RecordingNotifier::new();
    e.state.set_notifier(quick_hub(&rec, Default::default()));
    e.state
        .store
        .set_person_tags("mallory", &[orochi_core::PersonTag::Mute])
        .await
        .unwrap();
    let now = Utc::now();
    let draft = |n: u64, author: &str| {
        let mut d = sample_pr(PrRef::new("acme", "widgets", n), author, now);
        d.requested_reviewers = vec!["me".into()];
        d.draft = true;
        d
    };
    for (n, author) in [(1, "carol"), (2, "mallory"), (3, "dave"), (4, "erin")] {
        e.forge.set_pr(draft(n, author));
    }
    e.poll().await; // first sync: nothing announced
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(rec.sent().is_empty(), "{:?}", rec.sent());

    let ready = |n: u64, secs: i64| {
        e.forge.update_pr(&PrRef::new("acme", "widgets", n), |d| {
            d.draft = false;
            d.updated_at = now + CD::seconds(secs);
        });
    };
    // #1 is marked ready (no review_requested event: the request is old); #2's author is muted.
    ready(1, 5);
    ready(2, 5);
    e.poll().await;
    wait_for("new inbox push", || async { !rec.sent().is_empty() }).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let sent = rec.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].kind, "new_inbox_pr");
    assert_eq!(sent[0].title, "Review requested: acme/widgets#1");
    assert_eq!(sent[0].route, "#/pr/github/acme/widgets/1");
    assert!(e.inbox_prs().await.contains(&("review_requests".into(), 2)));

    // Still in the inbox after a refresh: not announced again.
    e.forge.update_pr(&PrRef::new("acme", "widgets", 1), |d| {
        d.title = "renamed".into();
        d.updated_at = now + CD::seconds(9);
    });
    e.poll().await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(rec.sent().len(), 1, "{:?}", rec.sent());

    // A new request is announced as review_requested only, not twice.
    let mut r5 = sample_pr(PrRef::new("acme", "widgets", 5), "frank", now);
    r5.requested_reviewers = vec!["me".into()];
    e.forge.set_pr(r5);
    e.poll().await;
    wait_for("review request push", || async { rec.sent().len() == 2 }).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(rec.sent().len(), 2, "{:?}", rec.sent());
    assert_eq!(rec.sent()[1].kind, "review_requested");

    // "Restart" on the same database: #3 became ready while the daemon was down. The catch-up
    // poll does not announce it; the next entry (#4) after it is.
    ready(3, 12);
    let info = DaemonInfo {
        data_dir: e._tmp.path().join("data"),
        socket_path: e._tmp.path().join("data/orochi.sock"),
        url: e.base.clone(),
        web_dir: None,
    };
    let state2 = AppState::with_session(
        (*e.state.config()).clone(),
        e.state.store.clone(),
        Arc::new(FakeHarness::new()),
        TOKEN.into(),
        info,
    );
    let rec2 = RecordingNotifier::new();
    state2.set_notifier(quick_hub(&rec2, Default::default()));
    let rt = state2.register_forge(excluding_forge(), connector(e.forge.clone()));
    state2.poll_forge(&rt).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(rec2.sent().is_empty(), "{:?}", rec2.sent());
    ready(4, 15);
    state2.poll_forge(&rt).await;
    wait_for("post-startup push", || async { rec2.sent().len() == 1 }).await;
    assert_eq!(rec2.sent()[0].title, "Review requested: acme/widgets#4");
}

/// `[notifications.kinds] new_inbox_pr = false` turns the push off.
#[tokio::test]
async fn new_inbox_pr_pushes_can_be_turned_off() {
    let e = setup().await;
    let rec = RecordingNotifier::new();
    let mut kinds = orochi_core::config::NotifyKinds::default();
    assert!(kinds.new_inbox_pr, "on by default");
    kinds.new_inbox_pr = false;
    e.state.set_notifier(quick_hub(&rec, kinds));
    let now = Utc::now();
    let mut d = sample_pr(PrRef::new("acme", "widgets", 1), "carol", now);
    d.requested_reviewers = vec!["me".into()];
    d.draft = true;
    e.forge.set_pr(d);
    e.poll().await;
    e.forge.update_pr(&PrRef::new("acme", "widgets", 1), |d| {
        d.draft = false;
        d.updated_at = now + CD::seconds(5);
    });
    e.poll().await;
    assert_eq!(e.inbox_prs().await, vec![("review_requests".into(), 1)]);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(rec.sent().is_empty(), "{:?}", rec.sent());
}

// ---- linking the PR an agent opened ----

fn waiting_turn(extra: Vec<orochi_harness::HarnessEvent>) -> Vec<orochi_harness::HarnessEvent> {
    use orochi_harness::HarnessEvent;
    let mut v = extra;
    v.push(HarnessEvent::AssistantText {
        delta: "Opened the PR.\norochi-status: waiting \u{2014} on review\n".into(),
    });
    v.push(HarnessEvent::TurnEnd {
        stop_reason: "end_turn".into(),
        usage: orochi_core::Usage::default(),
    });
    v
}

/// `gh pr create` as the agent runs it, printing the new PR's URL.
fn gh_pr_create(url: &str) -> Vec<orochi_harness::HarnessEvent> {
    use orochi_harness::HarnessEvent;
    vec![
        HarnessEvent::ToolUse {
            id: "tu1".into(),
            name: "Bash".into(),
            input: json!({"command": "git push -u origin HEAD && gh pr create --fill"}),
            parent: None,
        },
        HarnessEvent::ToolResult {
            id: "tu1".into(),
            ok: true,
            summary: format!("Creating pull request for agent-feature into main\n\n{url}\n"),
            parent: None,
        },
    ]
}

/// A plain task whose first turn has ended; returns (task id, slot path).
async fn started_task(e: &Env) -> (String, PathBuf) {
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let (st, t) = e
        .post(
            "/api/tasks",
            json!({"repo_id": rid, "prompt": "Do the thing", "worktree": true}),
        )
        .await;
    assert_eq!(st, 201, "{t}");
    let tid = t["id"].as_str().unwrap().to_string();
    wait_task_idle(e, &tid).await;
    let slot = e
        .state
        .store
        .slot_for_task(&orochi_core::TaskId(tid.clone()))
        .await
        .unwrap()
        .unwrap()
        .path;
    (tid, slot)
}

async fn send_and_wait_turns(e: &Env, tid: &str, n: u64) -> Value {
    let (st, _) = e
        .post(&format!("/api/tasks/{tid}/messages"), json!({"text": "go"}))
        .await;
    assert_eq!(st, 202);
    let mut last = Value::Null;
    for _ in 0..200 {
        last = e.get(&format!("/api/tasks/{tid}")).await.1;
        if last["agent_state"] == "idle" && last["turn_count"].as_u64() >= Some(n) {
            return last;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("turn {n} never ended: {last}");
}

async fn task_pr(e: &Env, tid: &str) -> Value {
    e.get(&format!("/api/tasks/{tid}")).await.1["pr_number"].clone()
}

/// The agent switched to a branch of its own, pushed and ran `gh pr create`, then ended the
/// turn "waiting on review". The PR is not mirrored yet (searches lag and run on their own
/// schedule): the URL `gh` printed is fetched directly and linked right away.
#[tokio::test]
async fn pr_the_agent_opened_is_linked_at_turn_end_without_a_poll() {
    let url = "https://github.com/origin/proj/pull/7";
    let e = setup_with(FakeHarness::scripted(vec![
        waiting_turn(vec![]),
        waiting_turn(gh_pr_create(url)),
    ]))
    .await;
    let (tid, slot) = started_task(&e).await;
    git(&slot, &["switch", "-q", "-c", "agent-feature"]);
    std::fs::write(slot.join("a.txt"), "work").unwrap();
    git(&slot, &["add", "-A"]);
    git(&slot, &["commit", "-q", "-m", "work"]);
    git(&slot, &["push", "-q", "origin", "agent-feature"]);
    let mut d = sample_pr(PrRef::new("origin", "proj", 7), "me", Utc::now());
    d.head_ref = "agent-feature".into();
    d.head_sha = git(&slot, &["rev-parse", "HEAD"]);
    e.forge.set_pr(d);

    send_and_wait_turns(&e, &tid, 2).await;
    wait_for("the PR linked", || async { task_pr(&e, &tid).await == 7 }).await;
    let (st, pr) = e.get("/api/prs/github/origin/proj/7").await;
    assert_eq!(st, 200, "mirrored: {pr}");
    assert_eq!(pr["task_ids"], json!([tid]), "{pr}");
    assert_eq!(pr["my_role"], "author", "{pr}");
}

/// Commit work on `branch` in `slot` and push it to the task's repo; the upstream PR `n` whose
/// head it is.
fn upstream_pr(slot: &Path, branch: &str, n: u64) -> orochi_forge::PrDetail {
    git(slot, &["switch", "-q", "-c", branch]);
    std::fs::write(slot.join(format!("{branch}.txt")), "work").unwrap();
    git(slot, &["add", "-A"]);
    git(slot, &["commit", "-q", "-m", branch]);
    git(slot, &["push", "-q", "origin", branch]);
    let mut d = sample_pr(PrRef::new("upstream", "proj", n), "me", Utc::now());
    d.head_repo = Some("origin/proj".into());
    d.head_ref = branch.into();
    d.head_sha = git(slot, &["rev-parse", "HEAD"]);
    d
}

/// The task's repo is a fork and `gh pr create` opened the PR in the upstream repo, which is
/// not registered: it is linked like a PR of the task's own repo.
#[tokio::test]
async fn a_pr_opened_upstream_from_a_fork_is_linked_at_turn_end() {
    // The task's repo has a PR 1 of its own (`refs/pull/1/head`): not this one.
    let url = "https://github.com/upstream/proj/pull/1";
    let e = setup_with(FakeHarness::scripted(vec![
        waiting_turn(vec![]),
        waiting_turn(gh_pr_create(url)),
        waiting_turn(vec![]),
    ]))
    .await;
    let (tid, slot) = started_task(&e).await;
    let mut d = upstream_pr(&slot, "agent-feature", 1);
    d.checks = ChecksSummary {
        total: 1,
        failed: 1,
        conclusion: ChecksConclusion::Failure,
        ..Default::default()
    };
    e.forge.set_pr(d);

    send_and_wait_turns(&e, &tid, 2).await;
    wait_for("the PR linked", || async { task_pr(&e, &tid).await == 1 }).await;
    let t = e.get(&format!("/api/tasks/{tid}")).await.1;
    assert_eq!(t["pr_repo"], "upstream/proj", "{t}");
    assert_eq!(t["status"], "ci_failed", "the PR's CI counts: {t}");
    let (st, pr) = e.get("/api/prs/github/upstream/proj/1").await;
    assert_eq!(st, 200, "mirrored: {pr}");
    assert_eq!(pr["task_ids"], json!([tid]), "{pr}");
    let b = e.get(&format!("/api/tasks/{tid}/branches")).await.1;
    assert_eq!(b[0]["pr_repo"], "upstream/proj", "{b}");
    assert_eq!(b[0]["pr"]["owner"], "upstream", "{b}");
    // The task's own code: "origin" is not my login, but the head is in the task's repo.
    let slot_row = e.state.store.slot_for_task(&tid.as_str().into()).await;
    let path = slot_row.unwrap().unwrap().path;
    assert!(!orochi_git::is_untrusted_checkout(&path).await);
    // A later turn end keeps the link, and `ci_status` needs no name for it.
    send_and_wait_turns(&e, &tid, 3).await;
    assert_eq!(task_pr(&e, &tid).await, 1);
    let session = e
        .state
        .store
        .latest_session_for_task(&tid.as_str().into())
        .await
        .unwrap()
        .unwrap();
    let (st, v) = e
        .post("/internal/ci-status", json!({"session_id": session.id}))
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["pr"], "upstream/proj#1", "{v}");
    assert_eq!(v["ci"], "failure", "{v}");
}

/// A PR the agent created elsewhere that does not come from the task's repo is neither linked
/// nor mirrored.
#[tokio::test]
async fn a_pr_created_in_another_repo_from_elsewhere_is_not_linked() {
    let url = "https://github.com/upstream/proj/pull/7";
    let e = setup_with(FakeHarness::scripted(vec![
        waiting_turn(vec![]),
        waiting_turn(gh_pr_create(url)),
    ]))
    .await;
    let (tid, slot) = started_task(&e).await;
    let mut d = upstream_pr(&slot, "agent-feature", 7);
    d.head_repo = Some("someone/proj".into());
    e.forge.set_pr(d);
    send_and_wait_turns(&e, &tid, 2).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(task_pr(&e, &tid).await.is_null());
    assert_eq!(e.get("/api/prs/github/upstream/proj/7").await.0, 404);
}

/// Naming the upstream PR of the task's branch links it; a poll that finds one links it too,
/// and moving to another branch drops the link.
#[tokio::test]
async fn upstream_prs_link_by_ci_status_and_by_poll_and_follow_the_branch() {
    let e = setup_with(FakeHarness::scripted(vec![
        waiting_turn(vec![]),
        waiting_turn(vec![]),
    ]))
    .await;
    let (tid, slot) = started_task(&e).await;
    let id = orochi_core::TaskId(tid.clone());
    let session = e.state.store.latest_session_for_task(&id).await;
    let session = session.unwrap().unwrap().id;
    e.forge.set_pr(upstream_pr(&slot, "first", 7));
    let (st, v) = e
        .post(
            "/internal/ci-status",
            json!({"session_id": session, "pr": "upstream/proj#7"}),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(task_pr(&e, &tid).await, 7);

    // Another branch without a PR yet: unlinked at the turn end, then linked by the poll.
    let next = upstream_pr(&slot, "second", 8);
    send_and_wait_turns(&e, &tid, 2).await;
    assert!(task_pr(&e, &tid).await.is_null());
    e.forge.set_pr(next);
    e.poll().await;
    wait_for("the PR linked", || async { task_pr(&e, &tid).await == 8 }).await;
    let t = e.get(&format!("/api/tasks/{tid}")).await.1;
    assert_eq!(t["pr_repo"], "upstream/proj", "{t}");
}

/// The agent pushed its branch under another name (`git push origin HEAD:other`), so no
/// branch name matches: the PR whose head is the worktree's commit is still the task's, on
/// the poll that discovers it and at later turn ends.
#[tokio::test]
async fn pr_pushed_under_another_branch_name_is_linked_by_its_head_commit() {
    let e = setup_with(FakeHarness::scripted(vec![
        waiting_turn(vec![]),
        waiting_turn(vec![]),
        waiting_turn(vec![]),
    ]))
    .await;
    let (tid, slot) = started_task(&e).await;
    std::fs::write(slot.join("a.txt"), "work").unwrap();
    git(&slot, &["add", "-A"]);
    git(&slot, &["commit", "-q", "-m", "work"]);
    git(
        &slot,
        &["push", "-q", "origin", "HEAD:refs/heads/renamed-on-push"],
    );
    send_and_wait_turns(&e, &tid, 2).await;
    let mut d = sample_pr(PrRef::new("origin", "proj", 8), "me", Utc::now());
    d.head_ref = "renamed-on-push".into();
    d.head_sha = git(&slot, &["rev-parse", "HEAD"]);
    e.forge.set_pr(d);
    e.poll().await;
    wait_for("the PR linked", || async { task_pr(&e, &tid).await == 8 }).await;
    // The next turn end does not drop it as "another branch's PR".
    send_and_wait_turns(&e, &tid, 3).await;
    assert_eq!(task_pr(&e, &tid).await, 8);
}

/// The agent landed one PR and opened a second from another branch in the same turn: the link
/// (made at turn end) still names the first, but ci_status follows the branch and answers for
/// the PR just pushed.
#[tokio::test]
async fn ci_status_follows_the_branch_to_a_second_pr_in_the_same_turn() {
    let e = setup_with(FakeHarness::scripted(vec![waiting_turn(vec![])])).await;
    let (tid, slot) = started_task(&e).await;
    let store = &e.state.store;
    let task = orochi_core::TaskId(tid.clone());
    let session = store.latest_session_for_task(&task).await.unwrap().unwrap();
    let pr = |n: u64, branch: &str, state| {
        git(&slot, &["switch", "-q", "-c", branch]);
        std::fs::write(slot.join(format!("{branch}.txt")), "work").unwrap();
        git(&slot, &["add", "-A"]);
        git(&slot, &["commit", "-q", "-m", branch]);
        git(&slot, &["push", "-q", "origin", branch]);
        let mut d = sample_pr(PrRef::new("origin", "proj", n), "me", Utc::now());
        d.head_ref = branch.into();
        d.head_sha = git(&slot, &["rev-parse", "HEAD"]);
        d.state = state;
        e.forge.set_pr(d);
    };
    pr(7, "first", orochi_forge::PrState::Merged);
    e.poll().await;
    store
        .update_task(
            &task,
            &orochi_store::TaskPatch {
                pr: Some(Some(7.into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    pr(8, "second", orochi_forge::PrState::Open);
    e.poll().await;
    let (st, v) = e
        .post(
            "/internal/ci-status",
            json!({"session_id": session.id, "wait_secs": 0}),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["pr"], "origin/proj#8", "{v}");
    assert_eq!(task_pr(&e, &tid).await, 8);
}

#[tokio::test]
async fn ci_status_names_a_missing_forge_instead_of_waiting() {
    let e = setup().await;
    // Two forges, neither on the repo's host: none mirrors its PRs (with one forge, a repo
    // on an unknown host falls back to it).
    e.state.register_forge(
        ForgeConfig {
            id: "ghe".into(),
            host: "ghe.example.com".into(),
            ..ForgeConfig::default()
        },
        connector(FakeForge::new("me")),
    );
    let session = task_with_pr(&e, 5).await;
    let started = std::time::Instant::now();
    let (st, v) = e
        .post(
            "/internal/ci-status",
            json!({"session_id": session, "wait_secs": 30}),
        )
        .await;
    assert_eq!(st, 409, "{v}");
    let msg = v.to_string();
    assert!(msg.contains("no configured forge serves local"), "{v}");
    assert!(msg.contains("gh pr checks"), "{v}");
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// A task on the registered repo, linked to its PR `number`; the id of its session.
async fn task_with_pr(e: &Env, number: u64) -> String {
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let (st, t) = e
        .post("/api/tasks", json!({"repo_id": rid, "prompt": "ship it"}))
        .await;
    assert_eq!(st, 201, "{t}");
    let tid = orochi_core::TaskId(t["id"].as_str().unwrap().to_string());
    let store = &e.state.store;
    let mut session = None;
    for _ in 0..200 {
        session = store.latest_session_for_task(&tid).await.unwrap();
        if session.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    store
        .update_task(
            &tid,
            &orochi_store::TaskPatch {
                pr: Some(Some(number.into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    session.expect("a session").id.0
}

#[tokio::test]
async fn ci_status_fetches_its_pr_when_searches_miss_it() {
    let e = setup().await;
    // Opened under another identity: no search of the user's finds it, so only a fetch by
    // number can mirror it.
    e.forge.set_pr(sample_pr(
        PrRef::new("origin", "proj", 9),
        "some-bot",
        Utc::now(),
    ));
    let session = task_with_pr(&e, 9).await;
    let started = std::time::Instant::now();
    let (st, v) = e
        .post(
            "/internal/ci-status",
            json!({"session_id": session, "wait_secs": 0}),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["pr"], "origin/proj#9", "{v}");
    assert!(started.elapsed() < Duration::from_secs(10));
}

/// The task's repo is a fork: its PR is in the upstream repo, so the agent names it.
#[tokio::test]
async fn ci_status_answers_for_a_named_upstream_pr_from_this_fork() {
    let e = setup().await;
    let pr = |owner: &str, n: u64, head_repo: &str| {
        let mut d = sample_pr(PrRef::new(owner, "proj", n), "some-bot", Utc::now());
        d.head_repo = Some(head_repo.into());
        d.checks = ChecksSummary {
            total: 1,
            passed: 1,
            conclusion: ChecksConclusion::Success,
            ..Default::default()
        };
        e.forge.set_pr(d);
    };
    pr("upstream", 3, "Origin/proj");
    pr("upstream", 4, "someone/proj");
    pr("example-org", 5, "origin/proj");
    // The task's own link is left alone and not what is reported.
    let session = task_with_pr(&e, 9).await;
    let ask = |pr: &'static str| {
        e.post(
            "/internal/ci-status",
            json!({"session_id": session, "pr": pr}),
        )
    };
    for link in ["https://github.com/upstream/proj/pull/3", "Upstream/proj#3"] {
        let (st, v) = ask(link).await;
        assert_eq!(st, 200, "{v}");
        assert_eq!(v["pr"], "upstream/proj#3", "{v}");
        assert_eq!(v["ci"], "success", "{v}");
        assert_eq!(v["settled"], true, "{v}");
    }
    // Someone else's PR is refused, and not mirrored.
    let (st, v) = ask("upstream/proj#4").await;
    assert_eq!(st, 409, "{v}");
    assert!(v.to_string().contains("someone/proj"), "{v}");
    assert_eq!(e.get("/api/prs/github/upstream/proj/4").await.0, 404);
    let (st, v) = ask("example-org/proj#5").await;
    assert_eq!(st, 409, "{v}");
    assert!(v.to_string().contains("excludes owner"), "{v}");
    let (st, v) = ask("https://ghe.example.com/upstream/proj/pull/3").await;
    assert_eq!(st, 409, "{v}");
    assert_eq!(ask("not a pr").await.0, 400);
}

/// My team `core` (with tina) is requested on #40 by stranger; the poll mirrors it.
async fn team_requested_pr(e: &Env) -> PrRef {
    let pr = PrRef::new("acme", "widgets", 40);
    team_pr(&e.forge, 40, "stranger", &["core"]);
    e.forge.set_teams(Some(vec![team("core")]));
    e.forge
        .set_team_members("acme", "core", vec!["tina".into(), "me".into()]);
    e.poll().await;
    assert_eq!(e.get("/api/prs/github/acme/widgets/40").await.0, 200);
    pr
}

#[tokio::test]
async fn a_teammates_review_keeps_the_pr_watched_until_it_merges() {
    let e = setup().await;
    let pr = team_requested_pr(&e).await;
    // Tina reviews: GitHub drops the team request, so no search matches the PR any more.
    e.forge.update_pr(&pr, |d| {
        d.requested_teams.clear();
        d.reviews = vec![review(1, "Tina", ReviewState::Approved)];
        d.updated_at = Utc::now() + CD::minutes(1);
    });
    e.poll().await;
    let (st, v) = e.get("/api/prs/github/acme/widgets/40").await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["watch_reason"], "team_reviewed", "{v}");
    assert!(v["watch_until"].is_string(), "{v}");
    let kinds: Vec<Value> = v["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].clone())
        .collect();
    assert!(kinds.contains(&json!("pr_watched")), "{kinds:?}");
    // Out of the inbox (the team's request is fulfilled), still in the PR list.
    assert!(e.inbox_prs().await.iter().all(|(_, n)| *n != 40));
    // It stays across polls and follows changes.
    e.poll().await;
    e.forge.update_pr(&pr, |d| {
        d.title = "renamed".into();
        d.updated_at = Utc::now() + CD::minutes(2);
    });
    e.poll().await;
    let (_, v) = e.get("/api/prs/github/acme/widgets/40").await;
    assert_eq!(v["title"], "renamed", "{v}");
    // Merged: stored as merged, no longer listed as open.
    e.forge.update_pr(&pr, |d| {
        d.state = orochi_forge::PrState::Merged;
        d.updated_at = Utc::now() + CD::minutes(3);
    });
    e.poll().await;
    let (_, v) = e.get("/api/prs/github/acme/widgets/40").await;
    assert_eq!(v["state"], "merged", "{v}");
    let (_, open) = e.get("/api/prs").await;
    assert!(open.as_array().unwrap().iter().all(|p| p["number"] != 40));
}

#[tokio::test]
async fn a_removed_team_request_drops_the_pr() {
    let e = setup().await;
    let pr = team_requested_pr(&e).await;
    // Someone removes the team request; nobody on the team reviewed (the author commented).
    e.forge.update_pr(&pr, |d| {
        d.requested_teams.clear();
        d.reviews = vec![review(1, "stranger", ReviewState::Commented)];
        d.updated_at = Utc::now() + CD::minutes(1);
    });
    e.poll().await;
    assert_eq!(e.get("/api/prs/github/acme/widgets/40").await.0, 404);
    // The feed says what happened, with the title of the PR that is gone.
    let (_, feed) = e.get("/api/forge/events").await;
    let ev = feed
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["number"] == 40 && e["kind"] == "pr_dropped")
        .cloned()
        .unwrap_or_default();
    assert_eq!(ev["event"]["reason"], "no_search_match", "{feed}");
    assert_eq!(ev["title"], "PR 40", "{feed}");
}

#[tokio::test]
async fn a_pr_can_be_watched_by_link_and_unwatched() {
    let e = setup().await;
    let pr = PrRef::new("acme", "widgets", 41);
    e.forge.set_pr(sample_pr(pr.clone(), "erin", Utc::now())); // not involved
    e.poll().await;
    assert_eq!(e.get("/api/prs/github/acme/widgets/41").await.0, 404);
    let (st, v) = e.post("/api/prs/watch", json!({"url": "nope"})).await;
    assert_eq!(st, 400, "{v}");
    let (st, v) = e
        .post(
            "/api/prs/watch",
            json!({"url": "https://other.host/acme/widgets/pull/41"}),
        )
        .await;
    assert_eq!(st, 400, "{v}");
    let (st, v) = e
        .post("/api/prs/watch", json!({"url": "acme/widgets#41"}))
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["watch_reason"], "manual", "{v}");
    assert_eq!(v["number"], 41, "{v}");
    // Kept and followed by later polls.
    e.poll().await;
    e.forge.update_pr(&pr, |d| {
        d.title = "moved".into();
        d.updated_at = Utc::now() + CD::minutes(1);
    });
    e.poll().await;
    let (st, v) = e.get("/api/prs/github/acme/widgets/41").await;
    assert_eq!((st, v["title"].clone()), (200, json!("moved")), "{v}");
    // Unwatched: the next poll forgets it.
    let (st, v) = e
        .req("DELETE", "/api/prs/github/acme/widgets/41/watch", None)
        .await;
    assert_eq!(st, 200, "{v}");
    assert!(v["watch_until"].is_null(), "{v}");
    e.poll().await;
    assert_eq!(e.get("/api/prs/github/acme/widgets/41").await.0, 404);
    // Watching by key needs a mirrored PR.
    let (st, _) = e
        .post("/api/prs/github/acme/widgets/41/watch", json!({}))
        .await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn old_merged_prs_are_pruned_unless_a_task_uses_them() {
    let e = setup().await;
    let old = Utc::now() - CD::days(40);
    for n in [50, 51, 52] {
        let at = if n == 52 { Utc::now() } else { old };
        e.forge
            .set_pr(sample_pr(PrRef::new("origin", "proj", n), "me", at));
    }
    e.poll().await;
    for n in [50, 51, 52] {
        e.forge.update_pr(&PrRef::new("origin", "proj", n), |d| {
            d.state = orochi_forge::PrState::Merged
        });
    }
    e.poll().await;
    // #51 has a task.
    let repo = e.add_repo().await;
    let rid = orochi_core::RepoId(repo["repo"]["id"].as_str().unwrap().to_string());
    let mut new = orochi_store::NewTask::new(rid, "t", orochi_core::TaskKind::Work);
    new.pr_number = Some(51);
    e.state.store.create_task(&new).await.unwrap();
    e.state.run_retention_sweep().await;
    let st = |v: (u16, Value)| v.0;
    let p = "/api/prs/github/origin/proj";
    assert_eq!(st(e.get(&format!("{p}/50")).await), 404, "old: pruned");
    assert_eq!(st(e.get(&format!("{p}/51")).await), 200, "a task uses it");
    assert_eq!(st(e.get(&format!("{p}/52")).await), 200, "recent: kept");
}

/// A fork PR's head branch name is the fork author's choice: the work task gets `pr/<n>`.
#[tokio::test]
async fn work_task_on_a_fork_pr_uses_a_pr_n_branch() {
    let e = setup().await;
    let mut d = sample_pr(PrRef::new("origin", "proj", 1), "carol", Utc::now());
    d.head_ref = "main".into();
    d.head_repo = Some("carol/proj".into());
    d.requested_reviewers = vec!["me".into()];
    e.forge.set_pr(d);
    e.poll().await;
    e.add_repo().await;
    let (st, w) = e
        .post(
            "/api/prs/github/origin/proj/1/task",
            json!({"kind": "work", "prompt": "fix it"}),
        )
        .await;
    assert_eq!(st, 201, "{w}");
    let wv = wait_task_idle(&e, w["id"].as_str().unwrap()).await;
    assert_eq!(wv["branch"], "pr/1", "{wv}");
}

/// A local branch named like the PR's head, with commits the PR lacks, is never reset.
#[tokio::test]
async fn work_task_refuses_to_reset_a_diverged_local_branch() {
    let e = setup().await;
    e.forge
        .set_pr(sample_pr(PrRef::new("origin", "proj", 1), "me", Utc::now()));
    e.poll().await;
    let repo = e.add_repo().await;
    let rid = repo["repo"]["id"].as_str().unwrap().to_string();
    let (_, slots) = e.get(&format!("/api/repos/{rid}/slots")).await;
    let path = PathBuf::from(slots[0]["path"].as_str().unwrap());
    let mine = git(
        &path,
        &["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "unpushed"],
    );
    git(&path, &["branch", "branch-1", &mine]);
    let (st, w) = e
        .post(
            "/api/prs/github/origin/proj/1/task",
            json!({"kind": "work", "prompt": "fix it"}),
        )
        .await;
    let tid = w["id"].as_str().unwrap_or_default().to_string();
    // Whether the refusal is the response or the task's start error, the branch survives.
    if st == 201 {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let v = e.get(&format!("/api/tasks/{tid}")).await.1;
        assert_ne!(v["branch"], "branch-1", "{v}");
    } else {
        assert_eq!(st, 409, "{w}");
    }
    assert_eq!(git(&path, &["rev-parse", "refs/heads/branch-1"]), mine);
}

#[tokio::test]
async fn a_steered_message_releases_a_ci_status_wait() {
    // The first turn stays open (nothing scripted), like an agent held in ci_status; so does
    // the steered message (the fake plays a script turn per message).
    let e = setup_with(FakeHarness::scripted(vec![vec![], vec![]])).await;
    let mut d = sample_pr(PrRef::new("origin", "proj", 11), "me", Utc::now());
    d.checks.total = 1;
    d.checks.pending = 1;
    d.checks.conclusion = ChecksConclusion::Pending;
    e.forge.set_pr(d);
    let session = task_with_pr(&e, 11).await;
    let tid = e
        .state
        .store
        .get_session(&orochi_core::SessionId(session.clone()))
        .await
        .unwrap()
        .task_id;
    let wait = e.post(
        "/internal/ci-status",
        json!({"session_id": session, "wait_secs": 120}),
    );
    let steer = async {
        wait_for("waiting on CI", || async {
            e.get(&format!("/api/tasks/{tid}")).await.1["waiting_on"] == "ci"
        })
        .await;
        let (st, v) = e
            .post(
                &format!("/api/tasks/{tid}/messages"),
                json!({"text": "stop waiting", "steer": true}),
            )
            .await;
        assert!(st < 300, "{v}");
    };
    let started = std::time::Instant::now();
    let ((st, v), ()) = tokio::join!(wait, steer);
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["interrupted"], true, "{v}");
    // Claude hands the agent the message only at its next tool boundary: a repeat call made
    // before that returns at once rather than holding the message back again.
    let (st, v) = e
        .post(
            "/internal/ci-status",
            json!({"session_id": session, "wait_secs": 120}),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["interrupted"], true, "{v}");
    assert!(started.elapsed() < Duration::from_secs(30));
}

#[tokio::test]
async fn a_notification_about_a_tasks_pr_goes_to_the_task() {
    let e = setup().await;
    let rec = RecordingNotifier::new();
    e.state.set_notifier(NotifyHub::spawn(
        Arc::new(rec.clone()),
        HubConfig {
            kinds: Default::default(),
            quiet: None,
            web_base_url: Some("http://web:7878".into()),
            window: Duration::from_millis(150),
            held_path: None,
            quiet_poll: Duration::from_millis(25),
        },
        Arc::new(|| chrono::NaiveTime::from_hms_opt(12, 0, 0).unwrap()),
    ));
    let pr = PrRef::new("origin", "proj", 12);
    let mut d = sample_pr(pr.clone(), "me", Utc::now());
    d.checks.conclusion = ChecksConclusion::Pending;
    e.forge.set_pr(d);
    let session = task_with_pr(&e, 12).await;
    let store = &e.state.store;
    let tid = store
        .get_session(&orochi_core::SessionId(session))
        .await
        .unwrap()
        .task_id;
    e.poll().await;
    e.forge.update_pr(&pr, |d| {
        d.checks.conclusion = ChecksConclusion::Failure;
        d.checks.failed = 1;
        d.checks.failed_names = vec!["test".into()];
        d.head_sha = "newsha".into();
        d.updated_at = Utc::now() + CD::seconds(3);
    });
    e.poll().await;
    wait_for("CI failure push", || async {
        rec.sent().iter().any(|p| p.kind == "ci_failed")
    })
    .await;
    let p = rec
        .sent()
        .into_iter()
        .find(|p| p.kind == "ci_failed")
        .unwrap();
    let title = store.get_task(&tid).await.unwrap().title;
    assert_eq!(p.title, format!("CI failed: {title}"));
    assert!(p.body.starts_with("origin/proj#12: "), "{}", p.body);
    assert_eq!(p.route, format!("#/task/{tid}"));
    assert_eq!(
        p.click.as_deref(),
        Some(format!("http://web:7878/#/task/{tid}").as_str())
    );
}

#[tokio::test]
async fn a_queued_pr_is_marked_queued_and_then_merged_in_the_mirror() {
    let e = setup().await;
    let pr = PrRef::new("origin", "proj", 31);
    let key = orochi_core::PrKey::new("github", "origin", "proj", 31);
    e.forge.set_pr(sample_pr(pr.clone(), "me", Utc::now()));
    e.poll().await;
    // Queued: still open, and the signals say so.
    e.forge.update_pr(&pr, |d| {
        d.merge_queued = true;
        d.updated_at = Utc::now() + CD::seconds(2);
    });
    e.poll().await;
    let p = e.state.store.find_pr(&key).await.unwrap().unwrap();
    assert_eq!(p.state, orochi_core::PrState::Open);
    let details = e.state.store.pr_details(Some(&key)).await.unwrap();
    assert_eq!(details[&key]["merge_queued"], true);
    // Merged by the queue: the mirror follows.
    e.forge.update_pr(&pr, |d| {
        d.merge_queued = false;
        d.state = orochi_forge::PrState::Merged;
        d.updated_at = Utc::now() + CD::seconds(4);
    });
    e.poll().await;
    let p = e.state.store.find_pr(&key).await.unwrap().unwrap();
    assert_eq!(p.state, orochi_core::PrState::Merged);
}

/// The task of a PR that entered the merge queue reads "in merge queue" whatever its agent
/// last said (`idle`, then `waiting` after a message), and "Sync now" picks up the queue even
/// though GitHub did not date the change. Leaving the queue by merging ends it as `merged`.
#[tokio::test]
async fn a_queued_pr_shows_its_task_in_the_merge_queue_over_idle_and_waiting() {
    use orochi_core::AgentStatus;
    let e = setup().await;
    let pr = PrRef::new("origin", "proj", 33);
    let mut d = sample_pr(pr.clone(), "me", Utc::now());
    d.checks.conclusion = ChecksConclusion::Success;
    e.forge.set_pr(d);
    e.poll().await;
    let session = task_with_pr(&e, 33).await;
    let store = &e.state.store;
    let tid = store
        .get_session(&orochi_core::SessionId(session))
        .await
        .unwrap()
        .task_id;
    wait_task_idle(&e, &tid.0).await;
    let status = || async { e.get(&format!("/api/tasks/{}", tid.0)).await.1["status"].clone() };
    store
        .set_agent_status(&tid, Some((AgentStatus::Idle, Some("nothing pending"))))
        .await
        .unwrap();
    assert_eq!(status().await, "idle");

    // Queued without `updated_at` moving: a scheduled poll does not refetch the PR yet...
    e.forge.update_pr(&pr, |d| d.merge_queued = true);
    let rt = e.state.forge_runtime("github").unwrap();
    e.state.poll_forge(&rt).await;
    assert_eq!(status().await, "idle");
    // ...but "Sync now" does, and the queue outranks the `idle` verdict.
    e.poll().await;
    assert_eq!(status().await, "queued");
    // A message, then a turn ending `waiting`: still in the merge queue.
    store
        .set_agent_status(&tid, Some((AgentStatus::Waiting, Some("merge queue"))))
        .await
        .unwrap();
    assert_eq!(status().await, "queued");

    e.forge.update_pr(&pr, |d| {
        d.merge_queued = false;
        d.state = orochi_forge::PrState::Merged;
        d.updated_at = Utc::now() + CD::seconds(2);
    });
    e.poll().await;
    assert_eq!(status().await, "merged");
}

/// A turn that ended `waiting` on CI stops reading "waiting" once the PR's CI settles: the
/// PR's own state shows instead (failed, or in review once green).
#[tokio::test]
async fn a_waiting_task_follows_its_pr_once_ci_settles() {
    use orochi_core::AgentStatus;
    let e = setup().await;
    let pr = PrRef::new("origin", "proj", 34);
    let mut d = sample_pr(pr.clone(), "me", Utc::now());
    d.checks.conclusion = ChecksConclusion::Pending;
    e.forge.set_pr(d);
    e.poll().await;
    let session = task_with_pr(&e, 34).await;
    let store = &e.state.store;
    let tid = store
        .get_session(&orochi_core::SessionId(session))
        .await
        .unwrap()
        .task_id;
    wait_task_idle(&e, &tid.0).await;
    store
        .set_agent_status(&tid, Some((AgentStatus::Waiting, Some("CI running"))))
        .await
        .unwrap();
    let status = || async { e.get(&format!("/api/tasks/{}", tid.0)).await.1["status"].clone() };
    assert_eq!(status().await, "waiting");
    let mut step = 0;
    let mut ci = |c: ChecksConclusion| {
        step += 1;
        e.forge.update_pr(&pr, |d| {
            d.checks.conclusion = c;
            d.updated_at = Utc::now() + CD::seconds(step);
        });
    };
    ci(ChecksConclusion::Failure);
    e.poll().await;
    assert_eq!(status().await, "ci_failed");
    ci(ChecksConclusion::Success);
    e.poll().await;
    assert_eq!(status().await, "in_review");
}
