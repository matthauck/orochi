//! Push notifications (docs/api-m3.md "Notifications"): a [`Notifier`] backend trait (ntfy, none),
//! a [`NotifyHub`] that coalesces bursts and applies per-kind toggles and quiet hours, and the
//! bus watcher that turns task events into candidates.
//!
//! Nothing here blocks the event bus: producers only push onto an unbounded channel; delivery
//! happens on the hub's own task with a timeout, and failures are logged.

use crate::state::AppState;
use async_trait::async_trait;
use chrono::{NaiveTime, Timelike};
use orch_core::config::{NotificationsConfig, NotifyKinds};
use orch_core::{AgentState, Event, PrKey, TaskId, Turn};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// What kind of transition into "my move" this is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum NotifyKind {
    Permission,
    TurnFinished,
    ChangesRequested,
    CiFailed,
    ReviewRequested,
    /// A draft is waiting for approval (M4).
    Draft,
    /// A `notify` rule action (M4).
    Rule,
}

impl NotifyKind {
    /// ntfy priority 1-5.
    pub fn priority(self) -> u8 {
        match self {
            NotifyKind::Permission | NotifyKind::ChangesRequested | NotifyKind::CiFailed => 4,
            NotifyKind::TurnFinished
            | NotifyKind::ReviewRequested
            | NotifyKind::Draft
            | NotifyKind::Rule => 3,
        }
    }

    /// ntfy emoji short code.
    pub fn tag(self) -> &'static str {
        match self {
            NotifyKind::Permission => "raised_hand",
            NotifyKind::TurnFinished => "white_check_mark",
            NotifyKind::ChangesRequested => "warning",
            NotifyKind::CiFailed => "x",
            NotifyKind::ReviewRequested => "eyes",
            NotifyKind::Draft => "memo",
            NotifyKind::Rule => "gear",
        }
    }

    pub fn enabled(self, k: &NotifyKinds) -> bool {
        match self {
            NotifyKind::Permission => k.permission,
            NotifyKind::TurnFinished => k.turn_finished,
            NotifyKind::ChangesRequested => k.changes_requested,
            NotifyKind::CiFailed => k.ci_failed,
            NotifyKind::ReviewRequested => k.review_requested,
            NotifyKind::Draft => k.draft,
            NotifyKind::Rule => k.rule,
        }
    }
}

/// Where a notification should take me in the web client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    Task(TaskId),
    Pr(PrKey),
    Draft(orch_core::DraftId),
}

impl Link {
    pub fn url(&self, base: &str) -> String {
        let base = base.trim_end_matches('/');
        match self {
            Link::Task(id) => format!("{base}/#/task/{id}"),
            Link::Draft(id) => format!("{base}/#/drafts/{id}"),
            Link::Pr(k) => format!(
                "{base}/#/pr/{}/{}/{}/{}",
                k.forge, k.owner, k.repo, k.number
            ),
        }
    }
}

/// One thing that wants my attention, before coalescing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub kind: NotifyKind,
    /// Identity for de-duplication within a burst.
    pub key: String,
    pub title: String,
    pub body: String,
    pub link: Option<Link>,
}

/// A rendered push, ready for a backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Push {
    pub title: String,
    pub body: String,
    pub click: Option<String>,
    pub priority: u8,
    pub tags: Vec<String>,
}

/// Delivery backend.
#[async_trait]
pub trait Notifier: Send + Sync {
    async fn send(&self, push: &Push) -> Result<(), String>;
}

/// Drops everything (backend `none`).
pub struct NoneNotifier;

#[async_trait]
impl Notifier for NoneNotifier {
    async fn send(&self, _push: &Push) -> Result<(), String> {
        Ok(())
    }
}

/// Records pushes in memory (tests).
#[derive(Clone, Default)]
pub struct RecordingNotifier {
    sent: Arc<Mutex<Vec<Push>>>,
}

impl RecordingNotifier {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn sent(&self) -> Vec<Push> {
        self.sent.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[async_trait]
impl Notifier for RecordingNotifier {
    async fn send(&self, push: &Push) -> Result<(), String> {
        self.sent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(push.clone());
        Ok(())
    }
}

fn b64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for c in input.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Header values must be visible ASCII; anything else is RFC 2047 base64-encoded (ntfy decodes it).
pub fn header_value(s: &str) -> String {
    let flat: String = s
        .chars()
        .map(|c| if c == '\n' || c == '\r' { ' ' } else { c })
        .collect();
    if flat.chars().all(|c| (' '..='~').contains(&c)) {
        flat
    } else {
        format!("=?UTF-8?B?{}?=", b64(flat.as_bytes()))
    }
}

/// ntfy.sh-compatible backend: `POST {url}/{topic}` with the message as body.
pub struct NtfyNotifier {
    client: reqwest::Client,
    url: String,
    token: Option<String>,
}

impl NtfyNotifier {
    pub fn new(base_url: &str, topic: &str, token: Option<String>) -> Self {
        Self {
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(15))
                .build()
                .unwrap_or_default(),
            url: format!(
                "{}/{}",
                base_url.trim_end_matches('/'),
                topic.trim_matches('/')
            ),
            token: token.filter(|t| !t.is_empty()),
        }
    }
}

#[async_trait]
impl Notifier for NtfyNotifier {
    async fn send(&self, push: &Push) -> Result<(), String> {
        let mut rb = self
            .client
            .post(&self.url)
            .header("Title", header_value(&push.title))
            .header("Priority", push.priority.clamp(1, 5).to_string())
            .body(push.body.clone());
        if !push.tags.is_empty() {
            rb = rb.header("Tags", header_value(&push.tags.join(",")));
        }
        if let Some(c) = &push.click {
            rb = rb.header("Click", header_value(c));
        }
        if let Some(t) = &self.token {
            rb = rb.bearer_auth(t);
        }
        let r = rb.send().await.map_err(|e| e.to_string())?;
        if !r.status().is_success() {
            return Err(format!("ntfy returned {}", r.status()));
        }
        Ok(())
    }
}

/// Local-time window like `22:00-07:00` (may wrap midnight).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuietHours {
    start: NaiveTime,
    end: NaiveTime,
}

impl QuietHours {
    /// Parse `HH:MM-HH:MM`. `None` for empty or malformed specs.
    pub fn parse(spec: &str) -> Option<Self> {
        let (a, b) = spec.trim().split_once('-')?;
        let p = |s: &str| NaiveTime::parse_from_str(s.trim(), "%H:%M").ok();
        let (start, end) = (p(a)?, p(b)?);
        (start != end).then_some(Self { start, end })
    }

    /// Is `t` inside the window? `[start, end)`; start > end means it wraps midnight.
    pub fn contains(&self, t: NaiveTime) -> bool {
        let t = t.with_second(0).unwrap_or(t);
        if self.start < self.end {
            t >= self.start && t < self.end
        } else {
            t >= self.start || t < self.end
        }
    }
}

/// Combine a burst into one push (`None` if empty). A single candidate is sent as itself.
pub fn compose(batch: &[Candidate], web_base: Option<&str>) -> Option<Push> {
    let mut seen = HashSet::new();
    let items: Vec<&Candidate> = batch
        .iter()
        .filter(|c| seen.insert((c.kind, c.key.clone())))
        .collect();
    let first = items.first()?;
    let top = items
        .iter()
        .map(|c| c.kind)
        .max_by_key(|k| (k.priority(), *k))?;
    if items.len() == 1 {
        return Some(Push {
            title: first.title.clone(),
            body: first.body.clone(),
            click: first.link.as_ref().zip(web_base).map(|(l, b)| l.url(b)),
            priority: first.kind.priority(),
            tags: vec![first.kind.tag().to_string()],
        });
    }
    let body = items
        .iter()
        .map(|c| format!("- {}", c.title))
        .collect::<Vec<_>>()
        .join("\n");
    Some(Push {
        title: format!("{} items need you", items.len()),
        body,
        click: web_base.map(|b| format!("{}/#/inbox", b.trim_end_matches('/'))),
        priority: top.priority(),
        tags: vec![top.tag().to_string()],
    })
}

/// Hub settings.
#[derive(Clone)]
pub struct HubConfig {
    pub kinds: NotifyKinds,
    pub quiet: Option<QuietHours>,
    pub web_base_url: Option<String>,
    /// Burst window.
    pub window: Duration,
}

impl HubConfig {
    pub fn from_config(c: &NotificationsConfig) -> Self {
        Self {
            kinds: c.kinds.clone(),
            quiet: c.quiet_hours.as_deref().and_then(QuietHours::parse),
            web_base_url: c.web_base_url.clone().filter(|u| !u.is_empty()),
            window: Duration::from_secs(c.coalesce_secs),
        }
    }
}

/// Clock for quiet hours (injectable for tests).
pub type Clock = Arc<dyn Fn() -> NaiveTime + Send + Sync>;

/// Local wall-clock time.
pub fn local_clock() -> Clock {
    Arc::new(|| chrono::Local::now().time())
}

/// Entry point for producers. Cheap to clone; `submit` never blocks.
#[derive(Clone)]
pub struct NotifyHub {
    tx: mpsc::UnboundedSender<Candidate>,
    kinds: NotifyKinds,
}

impl NotifyHub {
    /// Start the delivery task. It exits when every `NotifyHub` clone is dropped.
    pub fn spawn(notifier: Arc<dyn Notifier>, cfg: HubConfig, clock: Clock) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel::<Candidate>();
        let kinds = cfg.kinds.clone();
        tokio::spawn(async move {
            while let Some(first) = rx.recv().await {
                let mut batch = vec![first];
                let deadline = tokio::time::sleep(cfg.window);
                tokio::pin!(deadline);
                loop {
                    tokio::select! {
                        c = rx.recv() => match c {
                            Some(c) => batch.push(c),
                            None => break,
                        },
                        _ = &mut deadline => break,
                    }
                }
                batch.retain(|c| c.kind.enabled(&cfg.kinds));
                if cfg.quiet.is_some_and(|q| q.contains(clock())) {
                    tracing::debug!(n = batch.len(), "quiet hours: dropping notifications");
                    continue;
                }
                let Some(push) = compose(&batch, cfg.web_base_url.as_deref()) else {
                    continue;
                };
                match tokio::time::timeout(Duration::from_secs(20), notifier.send(&push)).await {
                    Ok(Ok(())) => tracing::debug!(title = %push.title, "notification sent"),
                    Ok(Err(e)) => tracing::warn!(error = %e, "notification failed"),
                    Err(_) => tracing::warn!("notification timed out"),
                }
            }
        });
        Self { tx, kinds }
    }

    /// Queue a candidate (dropped immediately if its kind is toggled off).
    pub fn submit(&self, c: Candidate) {
        if c.kind.enabled(&self.kinds) {
            let _ = self.tx.send(c);
        }
    }
}

/// Build a hub from config (`none` backend still builds one; pushes go nowhere).
pub fn hub_from_config(cfg: &NotificationsConfig) -> NotifyHub {
    let notifier: Arc<dyn Notifier> = match cfg.backend.as_str() {
        "ntfy" if !cfg.topic.is_empty() => Arc::new(NtfyNotifier::new(
            &cfg.ntfy_url,
            &cfg.topic,
            cfg.token.clone(),
        )),
        "ntfy" => {
            tracing::warn!("notifications.backend = ntfy but no topic configured; disabled");
            Arc::new(NoneNotifier)
        }
        "none" | "" => Arc::new(NoneNotifier),
        other => {
            tracing::warn!(backend = other, "unknown notifications backend; disabled");
            Arc::new(NoneNotifier)
        }
    };
    NotifyHub::spawn(notifier, HubConfig::from_config(cfg), local_clock())
}

/// Watch the bus for task transitions into `turn == me` and submit candidates.
pub fn spawn_task_watcher(state: Arc<AppState>, hub: NotifyHub, long_run: Duration) {
    let mut rx = state.bus.subscribe();
    let mut stop = state.shutdown.subscribe();
    tokio::spawn(async move {
        let mut running_since: HashMap<TaskId, Instant> = HashMap::new();
        loop {
            let ev = tokio::select! {
                r = rx.recv() => match r {
                    Ok(ev) => ev,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                },
                _ = stop.wait_for(|v| *v) => break,
            };
            match ev {
                Event::SessionStateChanged {
                    task_id,
                    state: st,
                    turn,
                    ..
                } => match st {
                    AgentState::Running => {
                        running_since.entry(task_id).or_insert_with(Instant::now);
                    }
                    AgentState::WaitingPermission => {
                        running_since.remove(&task_id);
                    }
                    AgentState::Idle | AgentState::WaitingInput | AgentState::Errored => {
                        let started = running_since.remove(&task_id);
                        if turn != Turn::Me {
                            continue;
                        }
                        let errored = st == AgentState::Errored;
                        let long = started.is_some_and(|s| s.elapsed() >= long_run);
                        if !(errored || long) {
                            continue;
                        }
                        let title = task_title(&state, &task_id).await;
                        hub.submit(Candidate {
                            kind: NotifyKind::TurnFinished,
                            key: task_id.to_string(),
                            title: if errored {
                                format!("Agent error: {title}")
                            } else {
                                format!("Turn finished: {title}")
                            },
                            body: if errored {
                                "The session hit an error and needs you.".into()
                            } else {
                                "The agent finished and is waiting for you.".into()
                            },
                            link: Some(Link::Task(task_id)),
                        });
                    }
                    AgentState::Stopped => {
                        running_since.remove(&task_id);
                    }
                },
                Event::PermissionRequested { permission } => {
                    let title = task_title(&state, &permission.task_id).await;
                    hub.submit(Candidate {
                        kind: NotifyKind::Permission,
                        key: permission.id.to_string(),
                        title: format!("Permission needed: {title}"),
                        body: format!("The agent wants to use {}.", permission.tool),
                        link: Some(Link::Task(permission.task_id)),
                    });
                }
                Event::DraftCreated { draft } => {
                    hub.submit(Candidate {
                        kind: NotifyKind::Draft,
                        key: draft.id.to_string(),
                        title: format!("Draft ready: {}", draft.title),
                        body: format!(
                            "A {} draft is waiting for your approval.",
                            draft.kind().as_str()
                        ),
                        link: Some(Link::Draft(draft.id)),
                    });
                }
                _ => {}
            }
        }
    });
}

async fn task_title(state: &AppState, id: &TaskId) -> String {
    state
        .store
        .get_task(id)
        .await
        .map(|t| t.title)
        .unwrap_or_else(|_| id.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;
    use axum::http::HeaderMap;
    use axum::routing::post;

    fn t(h: u32, m: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(h, m, 0).unwrap()
    }

    fn cand(kind: NotifyKind, key: &str, title: &str) -> Candidate {
        Candidate {
            kind,
            key: key.into(),
            title: title.into(),
            body: format!("body {key}"),
            link: Some(Link::Task(TaskId::from(key))),
        }
    }

    #[test]
    fn quiet_hours_wrap_and_plain() {
        let q = QuietHours::parse("22:00-07:00").unwrap();
        assert!(q.contains(t(23, 30)));
        assert!(q.contains(t(0, 0)));
        assert!(q.contains(t(6, 59)));
        assert!(!q.contains(t(7, 0)));
        assert!(!q.contains(t(12, 0)));
        assert!(q.contains(t(22, 0)));
        let q = QuietHours::parse(" 09:00 - 17:30 ").unwrap();
        assert!(q.contains(t(9, 0)));
        assert!(!q.contains(t(17, 30)));
        assert!(!q.contains(t(20, 0)));
        assert!(QuietHours::parse("").is_none());
        assert!(QuietHours::parse("garbage").is_none());
        assert!(QuietHours::parse("10:00-10:00").is_none());
    }

    #[test]
    fn compose_single_and_summary() {
        let one = compose(
            &[cand(NotifyKind::Permission, "T1", "Permission needed: fix")],
            Some("http://h:1/"),
        )
        .unwrap();
        assert_eq!(one.title, "Permission needed: fix");
        assert_eq!(one.click.as_deref(), Some("http://h:1/#/task/T1"));
        assert_eq!(one.priority, 4);
        assert_eq!(one.tags, vec!["raised_hand"]);
        assert!(compose(&[cand(NotifyKind::Permission, "T1", "x")], None)
            .unwrap()
            .click
            .is_none());

        let batch = vec![
            cand(NotifyKind::TurnFinished, "a", "Turn finished: a"),
            cand(NotifyKind::Permission, "b", "Permission needed: b"),
            cand(NotifyKind::Permission, "b", "Permission needed: b"), // duplicate
        ];
        let s = compose(&batch, Some("http://h:1")).unwrap();
        assert_eq!(s.title, "2 items need you");
        assert_eq!(s.body, "- Turn finished: a\n- Permission needed: b");
        assert_eq!(s.click.as_deref(), Some("http://h:1/#/inbox"));
        assert_eq!(s.priority, 4);
        assert!(compose(&[], None).is_none());
    }

    #[test]
    fn pr_link_and_header_encoding() {
        let l = Link::Pr(PrKey::new("github", "acme", "w", 7));
        assert_eq!(l.url("http://h"), "http://h/#/pr/github/acme/w/7");
        assert_eq!(header_value("plain title"), "plain title");
        assert_eq!(header_value("a\nb"), "a b");
        assert_eq!(header_value("é"), "=?UTF-8?B?w6k=?=");
        assert_eq!(b64(b"ab"), "YWI=");
        assert_eq!(b64(b"abc"), "YWJj");
    }

    fn hub(rec: &RecordingNotifier, cfg: HubConfig, clock: Clock) -> NotifyHub {
        NotifyHub::spawn(Arc::new(rec.clone()), cfg, clock)
    }

    fn cfg(window_ms: u64) -> HubConfig {
        HubConfig {
            kinds: NotifyKinds::default(),
            quiet: None,
            web_base_url: Some("http://h".into()),
            window: Duration::from_millis(window_ms),
        }
    }

    async fn settle(rec: &RecordingNotifier, n: usize) -> Vec<Push> {
        for _ in 0..100 {
            if rec.sent().len() >= n {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Give a (wrongly) extra push time to show up.
        tokio::time::sleep(Duration::from_millis(120)).await;
        rec.sent()
    }

    #[tokio::test]
    async fn hub_coalesces_a_burst_into_one_push() {
        let rec = RecordingNotifier::new();
        let h = hub(&rec, cfg(150), Arc::new(|| t(12, 0)));
        for i in 0..10 {
            h.submit(cand(
                NotifyKind::ReviewRequested,
                &format!("k{i}"),
                &format!("pr {i}"),
            ));
        }
        let sent = settle(&rec, 1).await;
        assert_eq!(sent.len(), 1, "one summary push");
        assert_eq!(sent[0].title, "10 items need you");
        assert_eq!(sent[0].body.lines().count(), 10);
        // A later event starts a new window and goes out on its own.
        h.submit(cand(NotifyKind::CiFailed, "z", "CI failed"));
        let sent = settle(&rec, 2).await;
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1].title, "CI failed");
    }

    #[tokio::test]
    async fn hub_respects_quiet_hours_and_kind_toggles() {
        let rec = RecordingNotifier::new();
        let mut c = cfg(30);
        c.quiet = QuietHours::parse("22:00-07:00");
        c.kinds.turn_finished = false;
        let now = Arc::new(Mutex::new(t(23, 0)));
        let clock: Clock = {
            let now = now.clone();
            Arc::new(move || *now.lock().unwrap())
        };
        let h = hub(&rec, c, clock);
        h.submit(cand(NotifyKind::Permission, "a", "quiet: dropped"));
        assert!(settle(&rec, 1).await.is_empty(), "dropped in quiet hours");
        *now.lock().unwrap() = t(8, 0);
        h.submit(cand(NotifyKind::TurnFinished, "b", "toggled off"));
        h.submit(cand(NotifyKind::Permission, "c", "delivered"));
        let sent = settle(&rec, 1).await;
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].title, "delivered");
    }

    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<(HeaderMap, String)>>>);

    #[tokio::test]
    async fn ntfy_request_shape_against_mock_server() {
        async fn handler(
            State(c): State<Captured>,
            headers: HeaderMap,
            body: String,
        ) -> &'static str {
            c.0.lock().unwrap().push((headers, body));
            "{}"
        }
        let cap = Captured::default();
        let app = axum::Router::new()
            .route("/mytopic", post(handler))
            .with_state(cap.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await });

        let n = NtfyNotifier::new(
            &format!("http://{addr}/"),
            "mytopic",
            Some("tk_secret".into()),
        );
        n.send(&Push {
            title: "Permission needed: fix thé bug".into(),
            body: "The agent wants to use Bash.".into(),
            click: Some("http://h:7878/#/task/T1".into()),
            priority: 4,
            tags: vec!["raised_hand".into(), "x".into()],
        })
        .await
        .unwrap();
        {
            let got = cap.0.lock().unwrap();
            assert_eq!(got.len(), 1);
            let (h, body) = &got[0];
            assert_eq!(body, "The agent wants to use Bash.");
            assert_eq!(h["priority"], "4");
            assert_eq!(h["tags"], "raised_hand,x");
            assert_eq!(h["click"], "http://h:7878/#/task/T1");
            assert_eq!(h["authorization"], "Bearer tk_secret");
            // Non-ASCII title is RFC 2047 encoded.
            assert!(h["title"].to_str().unwrap().starts_with("=?UTF-8?B?"));
        }

        // Non-2xx is an error.
        let bad = NtfyNotifier::new(&format!("http://{addr}"), "nope", None);
        assert!(bad
            .send(&Push {
                title: "t".into(),
                body: "b".into(),
                click: None,
                priority: 3,
                tags: vec![],
            })
            .await
            .is_err());
    }
}
