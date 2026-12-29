//! Octobot change hints: update feed -> targeted refresh / full poll, poll cadence, status.
//! Fakes only: a counting wrapper around `FakeForge` and a channel standing in for the stream.

use chrono::Utc;
use futures::StreamExt;
use orochi_core::config::{ForgeConfig, OctobotConfig};
use orochi_core::{Config, OctobotCause, OctobotState, PrKey, ReviewDecision};
use orochi_daemon::forge::{Connector, Timing};
use orochi_daemon::octobot::OctobotSource;
use orochi_daemon::{AppState, DaemonInfo};
use orochi_forge::fake::{sample_pr, FakeForge};
use orochi_forge::{Forge, PrQuery, PrRef, Review, ReviewState};
use orochi_harness::fake::FakeHarness;
use orochi_octobot::{Change, DisconnectCause, Kind, Settings, Update};
use orochi_store::Store;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

/// Counts full polls (one `Author` search each), per-PR fetches and connects.
#[derive(Clone)]
struct Counting {
    inner: FakeForge,
    full: Arc<AtomicUsize>,
    details: Arc<AtomicUsize>,
    connects: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl Forge for Counting {
    async fn search_prs(
        &self,
        q: orochi_forge::PrQuery,
    ) -> orochi_forge::Result<Vec<orochi_forge::PrSummary>> {
        if matches!(q, PrQuery::Author) {
            self.full.fetch_add(1, Ordering::SeqCst);
        }
        self.inner.search_prs(q).await
    }
    async fn pr_detail(&self, pr: &PrRef) -> orochi_forge::Result<orochi_forge::PrDetail> {
        self.details.fetch_add(1, Ordering::SeqCst);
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
    fn api_calls(&self) -> orochi_forge::ApiCalls {
        self.inner.api_calls()
    }
}

struct Env {
    _tmp: tempfile::TempDir,
    state: Arc<AppState>,
    rt: Arc<orochi_daemon::forge::ForgeRuntime>,
    forge: Counting,
    tx: mpsc::UnboundedSender<Update>,
    settings: Arc<Mutex<Vec<Settings>>>,
}

fn octobot_cfg(poll_interval_secs: u64, fallback_poll_secs: u64, exclude: &[&str]) -> ForgeConfig {
    ForgeConfig {
        poll_interval_secs,
        exclude_owners: exclude.iter().map(|s| s.to_string()).collect(),
        octobot: Some(OctobotConfig {
            endpoint: "http://octobot.invalid".into(),
            fallback_poll_secs,
            ..OctobotConfig::default()
        }),
        ..ForgeConfig::default()
    }
}

/// Registers the forge and the octobot task (and, with `loop_`, the poll loop). Timing is
/// shrunk: no minimum interval, `window` for the unknown-PR fallback debounce.
async fn setup(cfg: ForgeConfig, loop_: bool, window: Duration) -> Env {
    setup_full(cfg, loop_, window, None).await
}

/// [`setup`], with a `rules.toml` and the rule engine running when `rules` is given.
async fn setup_full(cfg: ForgeConfig, loop_: bool, window: Duration, rules: Option<&str>) -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let cfg_dir = tmp.path().join("cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::write(cfg_dir.join("rules.toml"), rules.unwrap_or("")).unwrap();
    let config = Config {
        repos_root: tmp.path().join("src"),
        data_dir: Some(tmp.path().join("data")),
        source_dir: Some(cfg_dir),
        pr_commands: orochi_core::config::PrCommandsConfig::off(),
        ..Config::default()
    };
    let info = DaemonInfo {
        data_dir: tmp.path().join("data"),
        socket_path: tmp.path().join("data/orochi.sock"),
        url: "http://127.0.0.1:0".into(),
        web_dir: None,
    };
    let state = AppState::with_session(
        config,
        Store::open_in_memory().await.unwrap(),
        Arc::new(FakeHarness::new()),
        "t".into(),
        info,
    );
    let forge = Counting {
        inner: FakeForge::new("me"),
        full: Arc::default(),
        details: Arc::default(),
        connects: Arc::default(),
    };
    let f = forge.clone();
    let connector: Connector = Arc::new(move || {
        let f = f.clone();
        Box::pin(async move {
            f.connects.fetch_add(1, Ordering::SeqCst);
            let me = f.inner.me();
            Ok((Arc::new(f) as Arc<dyn Forge>, me))
        })
    });
    let rt = state.register_forge(cfg, connector);
    rt.set_timing(Timing {
        min_interval: Duration::ZERO,
        fallback_window: window,
        refresh_quiet: Duration::from_millis(100),
        refresh_max_wait: Duration::from_millis(400),
        resync_min_gap: Duration::ZERO,
        check_followups: [
            Duration::from_millis(600),
            Duration::from_millis(1200),
            Duration::from_millis(1800),
        ],
    });
    let (tx, rx) = mpsc::unbounded_channel();
    let rx = Arc::new(Mutex::new(Some(rx)));
    let settings = Arc::new(Mutex::new(Vec::new()));
    let seen = settings.clone();
    let source: OctobotSource = Arc::new(move |s| {
        seen.lock().unwrap().push(s);
        let rx = rx.lock().unwrap().take().ok_or("already subscribed")?;
        Ok(tokio_stream::wrappers::UnboundedReceiverStream::new(rx).boxed())
    });
    if rules.is_some() {
        state.reload_rules().await;
        state.start_rule_engine();
    }
    if loop_ {
        state.spawn_forge_loop(rt.clone());
    }
    state.spawn_octobot(rt.clone(), source);
    Env {
        _tmp: tmp,
        state,
        rt,
        forge,
        tx,
        settings,
    }
}

impl Env {
    fn full(&self) -> usize {
        self.forge.full.load(Ordering::SeqCst)
    }
    fn details(&self) -> usize {
        self.forge.details.load(Ordering::SeqCst)
    }
    fn send(&self, u: Update) {
        self.tx.send(u).unwrap();
    }
    fn change(&self, owner: &str, number: u64, kind: Kind) {
        self.change_action(owner, number, kind, "opened");
    }
    fn change_action(&self, owner: &str, number: u64, kind: Kind, action: &str) {
        self.send(Update::Change(Change {
            owner: owner.into(),
            repo: "r".into(),
            kind,
            action: action.into(),
            number: (number > 0).then_some(number),
        }));
    }
    async fn review_state(&self, n: u64) -> orochi_core::ReviewDecision {
        self.state
            .store
            .get_pr(&PrKey::new(&self.rt.cfg.id, "acme", "r", n))
            .await
            .unwrap()
            .review_state
    }
    fn octobot(&self) -> orochi_core::OctobotStatus {
        self.rt.status().octobot.expect("octobot status")
    }
}

async fn wait_for<F: Future<Output = bool>>(what: &str, mut f: impl FnMut() -> F) {
    for _ in 0..200 {
        if f().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {what}");
}

fn pr(owner: &str, n: u64) -> orochi_forge::PrDetail {
    let mut d = sample_pr(PrRef::new(owner, "r", n), "carol", Utc::now());
    d.requested_reviewers = vec!["me".into()];
    d
}

#[tokio::test]
async fn connected_triggers_a_full_poll_and_status_follows() {
    let e = setup(octobot_cfg(0, 3600, &[]), true, Duration::from_secs(30)).await;
    assert_eq!(e.octobot().state, OctobotState::Connecting);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(e.full(), 0, "manual mode, not connected: nothing polls");
    e.send(Update::Connected);
    wait_for("full poll", || async { e.full() == 1 }).await;
    wait_for("connected", || async {
        e.octobot().state == OctobotState::Connected
    })
    .await;
    // The username defaults to the forge's own login.
    let s = e.settings.lock().unwrap().clone();
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].username, "me");
    assert_eq!(s[0].endpoint, "http://octobot.invalid");
    // A reconnect resyncs again.
    e.send(Update::Disconnected {
        cause: DisconnectCause::Ended,
        error: "gone".into(),
        retry_in: Duration::from_secs(1),
    });
    e.send(Update::Connected);
    wait_for("second full poll", || async { e.full() == 2 }).await;
}

#[tokio::test]
async fn change_for_a_known_pr_refreshes_only_that_pr() {
    let e = setup(octobot_cfg(0, 3600, &[]), false, Duration::from_secs(30)).await;
    e.forge.inner.set_pr(pr("acme", 1));
    e.state.poll_forge(&e.rt).await;
    let (full, details) = (e.full(), e.details());
    e.forge.inner.update_pr(&PrRef::new("acme", "r", 1), |d| {
        d.title = "retitled".into();
    });
    e.change("acme", 1, Kind::PullRequest);
    wait_for("single refresh", || async { e.details() == details + 1 }).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(e.full(), full, "no full poll for a known PR");
    assert_eq!(e.details(), details + 1);
    assert_eq!(e.octobot().changes_received, 1);
    assert!(e.octobot().last_change_at.is_some());
}

#[tokio::test]
async fn unknown_pr_fallback_poll_is_debounced_with_one_trailing_poll() {
    let e = setup(octobot_cfg(0, 3600, &[]), false, Duration::from_millis(600)).await;
    e.forge.inner.set_pr(pr("acme", 1));
    e.state.poll_forge(&e.rt).await;
    let base = e.full();
    // Comments on PRs we do not track can never make them mine: no poll at all.
    for n in [40, 41] {
        e.change_action("acme", n, Kind::IssueComment, "created");
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(e.full(), base, "comments on untracked PRs are dropped");
    // Three hints for PRs we do not track that could be mine, in quick succession.
    for n in [50, 51, 52] {
        e.change("acme", n, Kind::PullRequest);
    }
    wait_for("immediate poll", || async { e.full() == base + 1 }).await;
    // Still inside the window: nothing more yet, then exactly one trailing poll.
    assert_eq!(e.full(), base + 1);
    wait_for("trailing poll", || async { e.full() == base + 2 }).await;
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(e.full(), base + 2, "no further polls");
}

#[tokio::test]
async fn excluded_owner_commit_comment_and_numberless_hints_are_ignored() {
    let e = setup(
        octobot_cfg(0, 3600, &["secret"]),
        false,
        Duration::from_secs(30),
    )
    .await;
    e.forge.inner.set_pr(pr("acme", 1));
    e.state.poll_forge(&e.rt).await;
    let (full, details, connects) = (
        e.full(),
        e.details(),
        e.forge.connects.load(Ordering::SeqCst),
    );
    e.change("Secret", 1, Kind::PullRequest);
    e.change_action("acme", 0, Kind::Push, "");
    e.change("acme", 1, Kind::CommitComment);
    e.change("acme", 0, Kind::PullRequest);
    wait_for("hints counted", || async {
        e.octobot().changes_received == 4
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(e.full(), full);
    assert_eq!(e.details(), details);
    assert_eq!(e.forge.connects.load(Ordering::SeqCst), connects);
}

#[tokio::test]
async fn manual_mode_gets_a_slow_timer_only_while_connected() {
    let e = setup(octobot_cfg(0, 1, &[]), true, Duration::from_secs(30)).await;
    e.send(Update::Connected);
    wait_for("resync", || async { e.full() == 1 }).await;
    assert_eq!(e.rt.status().interval_secs, 1, "fallback interval is shown");
    // Fallback timer: another poll about a second later, not before.
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(e.full(), 1);
    wait_for("fallback poll", || async { e.full() == 2 }).await;
    // Down: back to manual, nothing polls any more.
    e.send(Update::Disconnected {
        cause: DisconnectCause::Unreachable,
        error: "refused".into(),
        retry_in: Duration::from_secs(5),
    });
    wait_for("disconnected", || async {
        e.octobot().state == OctobotState::Disconnected
    })
    .await;
    let n = e.full();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(e.full(), n);
    assert_eq!(e.rt.status().interval_secs, 0);
    assert!(e.rt.status().next_poll_at.is_none());
}

#[tokio::test]
async fn poll_interval_resumes_on_disconnect_once_not_per_update() {
    // Normal interval 2s, fallback an hour while connected.
    let e = setup(octobot_cfg(2, 3600, &[]), true, Duration::from_secs(30)).await;
    wait_for("startup poll", || async { e.full() == 1 }).await;
    e.send(Update::Connected);
    wait_for("resync", || async { e.full() == 2 }).await;
    assert_eq!(e.rt.status().interval_secs, 3600);
    // Connected: the 2s timer no longer fires.
    tokio::time::sleep(Duration::from_millis(2600)).await;
    assert_eq!(e.full(), 2, "slow cadence while connected");
    // Down: the poll is overdue, so exactly one runs now; a burst adds none.
    for i in 0..5 {
        e.send(Update::Disconnected {
            cause: DisconnectCause::Unreachable,
            error: format!("refused {i}"),
            retry_in: Duration::from_secs(5),
        });
    }
    wait_for("overdue poll", || async { e.full() == 3 }).await;
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(e.full(), 3, "a burst of Disconnected does not poll again");
    assert_eq!(e.rt.status().interval_secs, 2);
}

#[tokio::test]
async fn status_reports_cause_error_and_retry() {
    let e = setup(octobot_cfg(0, 3600, &[]), false, Duration::from_secs(30)).await;
    e.send(Update::Disconnected {
        cause: DisconnectCause::Config,
        error: "no key was accepted".into(),
        retry_in: Duration::from_secs(60),
    });
    wait_for("config cause", || async {
        e.octobot().last_cause == Some(OctobotCause::Config)
    })
    .await;
    let o = e.octobot();
    assert_eq!(o.state, OctobotState::Disconnected);
    assert_eq!(o.last_error.as_deref(), Some("no key was accepted"));
    assert!(o.retry_at.is_some());
    assert_eq!(o.endpoint, "http://octobot.invalid");
    let json = serde_json::to_value(&o).unwrap();
    assert_eq!(json["state"], "disconnected");
    assert_eq!(json["last_cause"], "config");

    e.send(Update::Disconnected {
        cause: DisconnectCause::Ended,
        error: "stream ended".into(),
        retry_in: Duration::from_secs(2),
    });
    wait_for("ended cause", || async {
        e.octobot().last_cause == Some(OctobotCause::Ended)
    })
    .await;

    e.send(Update::Connected);
    wait_for("connected", || async {
        e.octobot().state == OctobotState::Connected
    })
    .await;
    let o = e.octobot();
    assert!(o.last_error.is_none() && o.last_cause.is_none() && o.retry_at.is_none());
}

#[tokio::test]
async fn disabled_octobot_reports_disabled_and_absent_has_no_status() {
    let mut cfg = octobot_cfg(0, 3600, &[]);
    cfg.octobot.as_mut().unwrap().enabled = false;
    let e = setup(cfg, false, Duration::from_secs(30)).await;
    assert_eq!(e.octobot().state, orochi_core::OctobotState::Disabled);
    let json = serde_json::to_value(e.rt.status()).unwrap();
    assert_eq!(json["octobot"]["state"], "disabled");

    let mut cfg = octobot_cfg(0, 3600, &[]);
    cfg.octobot = None;
    let e = setup(cfg, false, Duration::from_secs(30)).await;
    assert!(e.rt.status().octobot.is_none());
    let json = serde_json::to_value(e.rt.status()).unwrap();
    assert!(json.get("octobot").is_none());
}

fn review(id: u64, who: &str, state: ReviewState) -> Review {
    Review {
        id,
        author: who.into(),
        state,
        ..Default::default()
    }
}

/// My own PR, approved by bob (review id 5).
fn approved_mine(n: u64) -> orochi_forge::PrDetail {
    let mut d = sample_pr(PrRef::new("acme", "r", n), "me", Utc::now());
    d.reviews = vec![review(5, "bob", ReviewState::Approved)];
    d
}

#[tokio::test]
async fn a_burst_of_hints_is_one_refresh_and_counted() {
    let e = setup(octobot_cfg(0, 3600, &[]), false, Duration::from_secs(30)).await;
    e.forge.inner.set_pr(pr("acme", 1));
    e.state.poll_forge(&e.rt).await;
    let details = e.details();
    for _ in 0..10 {
        e.change_action("acme", 1, Kind::IssueComment, "created");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    wait_for("the refresh", || async { e.details() == details + 1 }).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(e.details(), details + 1, "ten hints, one refetch");
    let a = e.rt.status().activity;
    assert_eq!(a.hints, 10);
    assert_eq!(a.hints_coalesced, 9);
    assert_eq!(a.refreshes, 1);
    assert_eq!(a.refreshes_last_hour, 1);
    assert_eq!(a.polls, 1);
    assert!(
        a.api_requests >= 1 && a.api_requests_last_hour >= 1,
        "{a:?}"
    );
    let json = serde_json::to_value(e.rt.status()).unwrap();
    assert_eq!(json["activity"]["hints_coalesced"], 9);
}

#[tokio::test]
async fn a_constant_stream_still_refreshes_after_the_max_wait() {
    let e = setup(octobot_cfg(0, 3600, &[]), false, Duration::from_secs(30)).await;
    e.forge.inner.set_pr(pr("acme", 1));
    e.state.poll_forge(&e.rt).await;
    let details = e.details();
    let start = std::time::Instant::now();
    // A hint every 50ms (the quiet window is 100ms) for a second.
    while start.elapsed() < Duration::from_millis(1000) {
        e.change_action("acme", 1, Kind::IssueComment, "created");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // Max wait 400ms: at least two refreshes during the stream, far fewer than 20.
    let n = e.details() - details;
    assert!((2..=4).contains(&n), "{n} refreshes");
}

#[tokio::test]
async fn label_hints_and_prs_nobody_needs_only_mark_dirty() {
    let e = setup(octobot_cfg(0, 3600, &[]), false, Duration::from_secs(30)).await;
    e.forge.inner.set_pr(pr("acme", 1));
    // #2: I am only assigned (role mentioned): not in the inbox, no task.
    let mut other = sample_pr(PrRef::new("acme", "r", 2), "carol", Utc::now());
    other.assignees = vec!["me".into()];
    e.forge.inner.set_pr(other);
    e.state.poll_forge(&e.rt).await;
    let details = e.details();
    let k1 = PrKey::new(&e.rt.cfg.id, "acme", "r", 1);
    let k2 = PrKey::new(&e.rt.cfg.id, "acme", "r", 2);
    e.change_action("acme", 1, Kind::PullRequest, "labeled");
    e.change_action("acme", 2, Kind::IssueComment, "created");
    // The store is marked before the status count is published, so wait for both.
    wait_for("both dirty", || async {
        e.state.store.pr_dirty(&k1).await.unwrap()
            && e.state.store.pr_dirty(&k2).await.unwrap()
            && e.rt.status().activity.dirty_prs == 2
    })
    .await;
    assert_eq!(e.details(), details, "nothing refetched");
    let a = e.rt.status().activity;
    assert_eq!((a.hints_ignored, a.hints_deferred, a.dirty_prs), (1, 1, 2));
    // The next poll refetches both even though their updated_at did not move, and cleans them.
    e.state.poll_forge(&e.rt).await;
    assert_eq!(e.details(), details + 2);
    assert!(!e.state.store.pr_dirty(&k1).await.unwrap());
    assert!(!e.state.store.pr_dirty(&k2).await.unwrap());
    assert_eq!(e.rt.status().activity.dirty_prs, 0);
}

#[tokio::test]
async fn a_dismissal_hint_refetches_and_clears_the_approval() {
    let e = setup(octobot_cfg(0, 3600, &[]), false, Duration::from_secs(30)).await;
    e.forge.inner.set_pr(approved_mine(1));
    e.state.poll_forge(&e.rt).await;
    assert_eq!(e.review_state(1).await, ReviewDecision::Approved);
    // GitHub flips the same review to DISMISSED in place and does not bump updated_at.
    e.forge.inner.update_pr(&PrRef::new("acme", "r", 1), |d| {
        d.reviews[0].state = ReviewState::Dismissed;
    });
    // A plain poll does not see it (search updated_at unchanged) ...
    e.state.poll_forge(&e.rt).await;
    assert_eq!(e.review_state(1).await, ReviewDecision::Approved);
    // ... the `pull_request_review` / `dismissed` hint does.
    e.change_action("acme", 1, Kind::PullRequestReview, "dismissed");
    wait_for("approval gone", || async {
        e.review_state(1).await == ReviewDecision::None
    })
    .await;
}

#[tokio::test]
async fn githubs_review_decision_wins_over_the_review_list() {
    let e = setup(octobot_cfg(0, 3600, &[]), false, Duration::from_secs(30)).await;
    let mut d = approved_mine(1);
    d.review_decision = Some(orochi_forge::GhReviewDecision::ReviewRequired);
    e.forge.inner.set_pr(d);
    e.state.poll_forge(&e.rt).await;
    assert_eq!(e.review_state(1).await, ReviewDecision::None);
}

#[tokio::test]
async fn a_push_to_an_approved_pr_is_checked_again_for_dismissed_approvals() {
    let e = setup(octobot_cfg(0, 3600, &[]), false, Duration::from_secs(30)).await;
    e.forge.inner.set_pr(approved_mine(1));
    e.state.poll_forge(&e.rt).await;
    let key = PrRef::new("acme", "r", 1);
    e.forge.inner.update_pr(&key, |d| {
        d.head_sha = "pushed".into();
        d.updated_at = Utc::now() + chrono::Duration::seconds(5);
    });
    // octobot hints a push to a PR as a push with its number, not `pull_request`/`synchronize`.
    e.change_action("acme", 1, Kind::Push, "");
    wait_for("push seen", || async {
        e.state
            .store
            .get_pr(&PrKey::new(&e.rt.cfg.id, "acme", "r", 1))
            .await
            .unwrap()
            .head_sha
            == "pushed"
    })
    .await;
    assert_eq!(e.review_state(1).await, ReviewDecision::Approved);
    // "Dismiss stale approvals" lands a moment later, with no hint and no updated_at bump.
    e.forge.inner.update_pr(&key, |d| {
        d.reviews[0].state = ReviewState::Dismissed;
    });
    wait_for("follow-up refresh", || async {
        e.review_state(1).await == ReviewDecision::None
    })
    .await;
}

/// Failed checks of the stored detail of acme/r#n.
async fn stored_failed(e: &Env, n: u64) -> u64 {
    let key = PrKey::new(&e.rt.cfg.id, "acme", "r", n);
    let m = e.state.store.pr_details(Some(&key)).await.unwrap();
    m.values()
        .next()
        .and_then(|v| v["checks"]["failed"].as_u64())
        .unwrap_or(0)
}

#[tokio::test]
async fn a_failed_run_hint_read_too_early_is_followed_up_until_it_shows() {
    let e = setup(octobot_cfg(0, 3600, &[]), false, Duration::from_secs(30)).await;
    let mut d = pr("acme", 1);
    d.checks.total = 2;
    d.checks.pending = 2;
    d.checks.conclusion = orochi_forge::ChecksConclusion::Pending;
    e.forge.inner.set_pr(d);
    e.state.poll_forge(&e.rt).await;
    let details = e.details();
    // The hint arrives, but GitHub does not show the failed run yet when it is refetched.
    e.change_action("acme", 1, Kind::CheckRun, "completed");
    wait_for("hint refresh", || async { e.details() == details + 1 }).await;
    assert_eq!(stored_failed(&e, 1).await, 0);
    e.forge.inner.update_pr(&PrRef::new("acme", "r", 1), |d| {
        d.checks.pending = 1;
        d.checks.failed = 1;
        d.checks.failed_names = vec!["lint".into()];
    });
    // No other hint comes: the follow-up catches it.
    wait_for("failure mirrored", || async {
        stored_failed(&e, 1).await == 1
    })
    .await;
    let n = e.details();
    tokio::time::sleep(Duration::from_millis(2000)).await;
    assert_eq!(e.details(), n, "no more refetches once it shows");
}

#[tokio::test]
async fn a_failed_run_hint_that_reads_the_result_costs_no_follow_up() {
    let e = setup(octobot_cfg(0, 3600, &[]), false, Duration::from_secs(30)).await;
    let mut d = pr("acme", 1);
    d.checks.total = 2;
    d.checks.pending = 2;
    e.forge.inner.set_pr(d);
    e.state.poll_forge(&e.rt).await;
    let details = e.details();
    e.forge.inner.update_pr(&PrRef::new("acme", "r", 1), |d| {
        d.checks.pending = 1;
        d.checks.failed = 1;
    });
    e.change_action("acme", 1, Kind::CheckRun, "completed");
    wait_for("hint refresh", || async { e.details() == details + 1 }).await;
    tokio::time::sleep(Duration::from_millis(2000)).await;
    assert_eq!(e.details(), details + 1);
}

#[tokio::test]
async fn reconnect_resync_catches_state_github_does_not_date() {
    let e = setup(octobot_cfg(0, 3600, &[]), false, Duration::from_secs(30)).await;
    e.send(Update::Connected);
    wait_for("first resync", || async { e.full() == 1 }).await;
    e.forge.inner.set_pr(approved_mine(1));
    e.state.poll_forge(&e.rt).await;
    assert_eq!(e.review_state(1).await, ReviewDecision::Approved);
    e.send(Update::Disconnected {
        cause: DisconnectCause::Ended,
        error: "gone".into(),
        retry_in: Duration::from_secs(1),
    });
    // Missed while down: the approval was dismissed (no hint arrives, updated_at unchanged).
    e.forge.inner.update_pr(&PrRef::new("acme", "r", 1), |d| {
        d.reviews[0].state = ReviewState::Dismissed;
    });
    e.send(Update::Connected);
    wait_for("resync", || async {
        e.review_state(1).await == ReviewDecision::None
    })
    .await;
}

#[tokio::test]
async fn re_review_fires_a_debounce_after_the_push_despite_unrelated_hints() {
    let rules = r#"
[[rule]]
name = "rereview"
on = "PushedToPr"
debounce_secs = 1
when = { role = "reviewer" }
do = { notify = { title = "re-review", body = "x" } }
"#;
    let e = setup_full(
        octobot_cfg(0, 3600, &[]),
        false,
        Duration::from_secs(30),
        Some(rules),
    )
    .await;
    e.forge.inner.set_pr(pr("acme", 1));
    e.state.poll_forge(&e.rt).await;
    let pushed_at = std::time::Instant::now();
    e.forge.inner.update_pr(&PrRef::new("acme", "r", 1), |d| {
        d.head_sha = "pushed".into();
        d.updated_at = Utc::now() + chrono::Duration::seconds(5);
    });
    e.change_action("acme", 1, Kind::PullRequest, "synchronize");
    // Comments and reviews keep arriving on the same PR: they neither hold the refresh past
    // the max wait (400ms) nor restart the rule's debounce (only pushes do).
    let mut fired_after = None;
    while pushed_at.elapsed() < Duration::from_secs(4) {
        e.change_action("acme", 1, Kind::IssueComment, "created");
        let f = e
            .state
            .store
            .list_firings(Some("rereview"), 10)
            .await
            .unwrap();
        if !f.is_empty() {
            fired_after = Some(pushed_at.elapsed());
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let after = fired_after.expect("the rule fired");
    // Refresh within ~0.4s, then the 1s debounce.
    assert!(after >= Duration::from_millis(1000), "{after:?}");
    assert!(after < Duration::from_millis(2500), "{after:?}");
    let f = e
        .state
        .store
        .list_firings(Some("rereview"), 10)
        .await
        .unwrap();
    assert_eq!(f.len(), 1);
}

#[tokio::test]
async fn a_steady_stream_of_pushes_fires_the_rule_at_its_max_wait() {
    let rules = r#"
[[rule]]
name = "rereview"
on = "PushedToPr"
debounce_secs = 1
when = { role = "reviewer" }
do = { notify = { title = "re-review", body = "x" } }
"#;
    let e = setup_full(
        octobot_cfg(0, 3600, &[]),
        false,
        Duration::from_secs(30),
        Some(rules),
    )
    .await;
    e.forge.inner.set_pr(pr("acme", 1));
    e.state.poll_forge(&e.rt).await;
    // A push every 300ms, each a new head: the 1s quiet period never comes, but the rule still
    // fires at the latest 4 × 1s after the first push event.
    let started = std::time::Instant::now();
    let mut fired_after = None;
    let mut n = 0u32;
    while started.elapsed() < Duration::from_secs(9) {
        n += 1;
        e.forge.inner.update_pr(&PrRef::new("acme", "r", 1), |d| {
            d.head_sha = format!("push{n}");
            d.updated_at = Utc::now() + chrono::Duration::seconds(i64::from(n));
        });
        e.change_action("acme", 1, Kind::PullRequest, "synchronize");
        let f = e
            .state
            .store
            .list_firings(Some("rereview"), 10)
            .await
            .unwrap();
        if !f.is_empty() {
            fired_after = Some(started.elapsed());
            break;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let after = fired_after.expect("the rule fired despite the stream of pushes");
    // First event after the hint's coalescing (max 0.4s here), then at most 4s.
    assert!(after >= Duration::from_secs(3), "{after:?}");
    assert!(after < Duration::from_millis(5500), "{after:?}");
}

/// An ed25519 key file, encrypted with `passphrase` if given (mode 0600).
fn key_file(dir: &std::path::Path, passphrase: Option<&str>) -> String {
    let mut key =
        ssh_key::PrivateKey::random(&mut ssh_key::rand_core::OsRng, ssh_key::Algorithm::Ed25519)
            .unwrap();
    if let Some(p) = passphrase {
        key = key.encrypt(&mut ssh_key::rand_core::OsRng, p).unwrap();
    }
    let path = dir.join("octobot_ed25519");
    let text = key.to_openssh(ssh_key::LineEnding::LF).unwrap();
    std::fs::write(&path, text.as_bytes()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    path.display().to_string()
}

fn key_file_cfg(path: &str) -> ForgeConfig {
    let mut cfg = octobot_cfg(0, 3600, &[]);
    let o = cfg.octobot.as_mut().unwrap();
    o.key_file = Some(path.into());
    o.username = Some("me".into());
    cfg
}

#[tokio::test]
async fn encrypted_key_file_waits_locked_until_unlocked() {
    use orochi_daemon::keyring::UnlockError;
    let keys = tempfile::tempdir().unwrap();
    let path = key_file(keys.path(), Some("hunter2"));
    let e = setup(key_file_cfg(&path), false, Duration::from_secs(30)).await;
    wait_for("locked", || async {
        e.octobot().state == OctobotState::Locked
    })
    .await;
    assert_eq!(e.octobot().key_file.as_deref(), Some(path.as_str()));
    assert!(
        e.settings.lock().unwrap().is_empty(),
        "no stream while locked"
    );

    let key = e.state.keys.status(&path).expect("key registered");
    assert_eq!(key.state, orochi_core::KeyState::Locked);
    assert_eq!(key.used_by, vec![format!("octobot:{}", e.rt.cfg.id)]);
    let unlock = |p: &str| e.state.unlock_key(&path, p.to_string());
    assert!(matches!(unlock("").await, Err(UnlockError::Empty)));
    assert!(matches!(unlock("hunter3").await, Err(UnlockError::Wrong)));
    assert_eq!(e.octobot().state, OctobotState::Locked);
    assert!(matches!(
        e.state.unlock_key("/nope", "x".into()).await,
        Err(UnlockError::NoKey(_))
    ));

    let st = unlock("hunter2").await.expect("unlocked");
    assert_eq!(st.state, orochi_core::KeyState::Unlocked);
    wait_for("subscribed", || async {
        e.settings.lock().unwrap().len() == 1
    })
    .await;
    let signer = format!("{:?}", e.settings.lock().unwrap()[0].signer);
    assert_eq!(signer, "Key(LoadedKey(..))");
    assert!(matches!(
        unlock("hunter2").await,
        Err(UnlockError::NotLocked(_))
    ));
    e.send(Update::Connected);
    wait_for("connected", || async {
        e.octobot().state == OctobotState::Connected
    })
    .await;
}

#[tokio::test]
async fn unencrypted_key_file_subscribes_without_unlocking() {
    let keys = tempfile::tempdir().unwrap();
    let path = key_file(keys.path(), None);
    let e = setup(key_file_cfg(&path), false, Duration::from_secs(30)).await;
    wait_for("subscribed", || async {
        e.settings.lock().unwrap().len() == 1
    })
    .await;
    assert_eq!(e.octobot().state, OctobotState::Connecting);
    assert!(matches!(
        e.state.unlock_key(&path, "x".into()).await,
        Err(orochi_daemon::keyring::UnlockError::NotLocked(_))
    ));
}

#[tokio::test]
async fn missing_key_file_is_a_config_error() {
    let keys = tempfile::tempdir().unwrap();
    let path = keys.path().join("nope").display().to_string();
    let e = setup(key_file_cfg(&path), false, Duration::from_secs(30)).await;
    wait_for("config error", || async {
        e.octobot().last_cause == Some(OctobotCause::Config)
    })
    .await;
    assert_eq!(e.octobot().state, OctobotState::Disconnected);
    assert!(e.octobot().last_error.unwrap().contains("key_file"));
}

#[tokio::test]
async fn hints_past_the_queue_limit_are_covered_by_one_full_refetch() {
    let e = setup(octobot_cfg(0, 3600, &[]), false, Duration::from_secs(30)).await;
    // Long enough that no queued refresh leaves the queue while the hints come in.
    e.rt.set_timing(Timing {
        min_interval: Duration::ZERO,
        fallback_window: Duration::from_secs(30),
        refresh_quiet: Duration::from_secs(2),
        refresh_max_wait: Duration::from_secs(3),
        ..Timing::default()
    });
    e.forge.inner.set_pr(pr("acme", 1));
    e.state.poll_forge(&e.rt).await;
    let (full, details) = (e.full(), e.details());
    // A change GitHub does not date: only a forced refetch sees it.
    let title = "retitled";
    e.forge.inner.update_pr(&PrRef::new("acme", "r", 1), |d| {
        d.title = title.into();
    });
    // Fill the queue with comments on PRs nothing tracks, then hint the mirrored one.
    for n in 1000..2000 {
        e.change_action("acme", n, Kind::IssueComment, "created");
    }
    e.change("acme", 1, Kind::PullRequest);
    wait_for("the overflowed PR to be refetched", || async {
        e.state
            .store
            .get_pr(&PrKey::new(&e.rt.cfg.id, "acme", "r", 1))
            .await
            .unwrap()
            .title
            == title
    })
    .await;
    assert_eq!(e.full(), full + 1, "one poll covers what did not fit");
    assert_eq!(e.details(), details + 1);
}
