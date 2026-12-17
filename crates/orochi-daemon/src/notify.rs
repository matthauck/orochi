//! Push notifications (docs/api-m3.md "Notifications"): a [`Notifier`] backend trait (ntfy, none),
//! a [`NotifyHub`] that coalesces bursts and applies per-kind toggles and quiet hours, and the
//! bus watcher that turns task events into candidates.
//!
//! Nothing here blocks the event bus: producers only push onto an unbounded channel; delivery
//! happens on the hub's own task with a timeout, and failures are logged.

use crate::state::AppState;
use async_trait::async_trait;
use chrono::{NaiveTime, Timelike};
use orochi_core::config::{NotificationsConfig, NotifyKinds};
use orochi_core::{AgentState, Event, PrKey, TaskId, Turn};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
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
    /// My PR was merged (also by the merge queue, after I stopped watching).
    Merged,
    ReviewRequested,
    /// A review requested from one of my teams (off by default).
    TeamReviewRequested,
    /// A `notify` rule action (M4).
    Rule,
    /// A PR newly in the inbox that no other kind already announced.
    NewInboxPr,
}

impl NotifyKind {
    /// ntfy priority 1-5.
    pub fn priority(self) -> u8 {
        match self {
            NotifyKind::Permission | NotifyKind::ChangesRequested | NotifyKind::CiFailed => 4,
            NotifyKind::TurnFinished
            | NotifyKind::Merged
            | NotifyKind::ReviewRequested
            | NotifyKind::Rule
            | NotifyKind::NewInboxPr => 3,
            NotifyKind::TeamReviewRequested => 2,
        }
    }

    /// ntfy emoji short code.
    pub fn tag(self) -> &'static str {
        match self {
            NotifyKind::Permission => "raised_hand",
            NotifyKind::TurnFinished => "white_check_mark",
            NotifyKind::ChangesRequested => "warning",
            NotifyKind::CiFailed => "x",
            NotifyKind::Merged => "tada",
            NotifyKind::ReviewRequested => "eyes",
            NotifyKind::TeamReviewRequested => "busts_in_silhouette",
            NotifyKind::Rule => "gear",
            NotifyKind::NewInboxPr => "inbox_tray",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            NotifyKind::Permission => "permission",
            NotifyKind::TurnFinished => "turn_finished",
            NotifyKind::ChangesRequested => "changes_requested",
            NotifyKind::CiFailed => "ci_failed",
            NotifyKind::Merged => "merged",
            NotifyKind::ReviewRequested => "review_requested",
            NotifyKind::TeamReviewRequested => "team_review_requested",
            NotifyKind::Rule => "rule",
            NotifyKind::NewInboxPr => "new_inbox_pr",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "permission" => NotifyKind::Permission,
            "turn_finished" => NotifyKind::TurnFinished,
            "changes_requested" => NotifyKind::ChangesRequested,
            "ci_failed" => NotifyKind::CiFailed,
            "merged" => NotifyKind::Merged,
            "review_requested" => NotifyKind::ReviewRequested,
            "team_review_requested" => NotifyKind::TeamReviewRequested,
            "rule" => NotifyKind::Rule,
            "new_inbox_pr" => NotifyKind::NewInboxPr,
            _ => return None,
        })
    }

    pub fn enabled(self, k: &NotifyKinds) -> bool {
        match self {
            NotifyKind::Permission => k.permission,
            NotifyKind::TurnFinished => k.turn_finished,
            NotifyKind::ChangesRequested => k.changes_requested,
            NotifyKind::CiFailed => k.ci_failed,
            NotifyKind::Merged => k.merged,
            NotifyKind::ReviewRequested => k.review_requested,
            NotifyKind::TeamReviewRequested => k.team_review_requested,
            NotifyKind::Rule => k.rule,
            NotifyKind::NewInboxPr => k.new_inbox_pr,
        }
    }
}

/// Where a notification should take me in the web client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    Task(TaskId),
    Pr(PrKey),
}

impl Link {
    /// The in-app hash route, independent of where the web client is hosted.
    pub fn route(&self) -> String {
        match self {
            Link::Task(id) => format!("#/task/{id}"),
            Link::Pr(k) => format!("#/pr/{}/{}/{}/{}", k.forge, k.owner, k.repo, k.number),
        }
    }

    pub fn url(&self, base: &str) -> String {
        format!("{}/{}", base.trim_end_matches('/'), self.route())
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

impl Candidate {
    fn to_json(&self) -> serde_json::Value {
        let link = self.link.as_ref().map(|l| match l {
            Link::Task(id) => serde_json::json!({"type": "task", "id": id}),
            Link::Pr(k) => serde_json::json!({"type": "pr", "forge": k.forge,
                "owner": k.owner, "repo": k.repo, "number": k.number}),
        });
        serde_json::json!({"kind": self.kind.as_str(), "key": self.key, "title": self.title,
            "body": self.body, "link": link})
    }

    fn from_json(v: &serde_json::Value) -> Option<Self> {
        let s = |x: &serde_json::Value, k: &str| x[k].as_str().map(str::to_string);
        let link = match &v["link"] {
            l if l.is_null() => None,
            l => Some(match l["type"].as_str()? {
                "task" => Link::Task(TaskId::from(s(l, "id")?)),
                "pr" => Link::Pr(PrKey::new(
                    s(l, "forge")?,
                    s(l, "owner")?,
                    s(l, "repo")?,
                    l["number"].as_u64()?,
                )),
                _ => return None,
            }),
        };
        Some(Self {
            kind: NotifyKind::parse(v["kind"].as_str()?)?,
            key: s(v, "key")?,
            title: s(v, "title")?,
            body: s(v, "body")?,
            link,
        })
    }
}

/// Held notifications survive restarts: a small JSON file (`held-notifications.json` in the data
/// dir), rewritten on every change. A missing/corrupt file is an empty hold.
fn load_held(path: &std::path::Path) -> Vec<Candidate> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    match serde_json::from_str::<Vec<serde_json::Value>>(&text) {
        Ok(v) => v.iter().filter_map(Candidate::from_json).collect(),
        Err(e) => {
            tracing::warn!(error = %e, path = %path.display(), "ignoring unreadable held notifications");
            Vec::new()
        }
    }
}

fn save_held(path: &std::path::Path, held: &[Candidate]) {
    let res = if held.is_empty() {
        match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    } else {
        let v: Vec<_> = held.iter().map(Candidate::to_json).collect();
        std::fs::write(path, serde_json::Value::Array(v).to_string())
    };
    if let Err(e) = res {
        tracing::warn!(error = %e, path = %path.display(), "saving held notifications failed");
    }
}

/// The most notifications held through one quiet period (oldest dropped beyond this).
const MAX_HELD: usize = 200;

/// The single push that ends quiet hours: one held item is sent as itself, several as
/// "N items held during quiet hours".
pub fn compose_digest(held: &[Candidate], web_base: Option<&str>) -> Option<Push> {
    let mut seen = HashSet::new();
    let n = held
        .iter()
        .filter(|c| seen.insert((c.kind, &c.key)))
        .count();
    let mut push = compose(held, web_base)?;
    if n > 1 {
        push.title = format!("{n} items held during quiet hours");
    }
    Some(push)
}

/// A rendered push, ready for a backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Push {
    pub title: String,
    pub body: String,
    pub click: Option<String>,
    pub priority: u8,
    pub tags: Vec<String>,
    /// The `NotifyKind` string, or `"summary"` for a multi-item push.
    pub kind: String,
    /// In-app hash route (`#/task/<id>`, ...; `#/inbox` for a summary).
    pub route: String,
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

/// Wraps the configured backend and also publishes every delivered push on the event bus as
/// `Event::Notification`, so connected clients can raise their own desktop notifications. The
/// bus event is published first and regardless of the backend's outcome.
pub struct TeeNotifier {
    inner: Arc<dyn Notifier>,
    bus: crate::bus::EventBus,
}

impl TeeNotifier {
    pub fn new(inner: Arc<dyn Notifier>, bus: crate::bus::EventBus) -> Self {
        Self { inner, bus }
    }
}

#[async_trait]
impl Notifier for TeeNotifier {
    async fn send(&self, push: &Push) -> Result<(), String> {
        self.bus.publish(Event::Notification {
            kind: push.kind.clone(),
            title: push.title.clone(),
            body: push.body.clone(),
            route: push.route.clone(),
            priority: push.priority,
        });
        self.inner.send(push).await
    }
}

/// Native macOS notifications for a daemon running on the Mac itself: `terminal-notifier` when
/// it is on PATH, else `osascript`. Elsewhere, or with neither binary, warns once and drops.
pub struct MacosNotifier {
    web_base: Option<String>,
    warned: std::sync::atomic::AtomicBool,
}

impl MacosNotifier {
    pub fn new(web_base: Option<String>) -> Self {
        Self {
            web_base: web_base.filter(|u| !u.is_empty()),
            warned: std::sync::atomic::AtomicBool::new(false),
        }
    }

    fn warn_once(&self, why: &str) {
        if !self.warned.swap(true, std::sync::atomic::Ordering::Relaxed) {
            tracing::warn!("notifications.backend = macos: {why}; notifications are dropped");
        }
    }
}

fn find_in_path(bin: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(bin))
        .find(|p| p.is_file())
}

/// Argv (after the program name) for `terminal-notifier`.
pub fn terminal_notifier_args(push: &Push, web_base: Option<&str>) -> Vec<String> {
    let mut a = vec![
        "-title".to_string(),
        "orochi".into(),
        "-subtitle".into(),
        push.title.clone(),
        "-message".into(),
        if push.body.is_empty() {
            " ".to_string()
        } else {
            push.body.clone()
        },
        "-group".into(),
        format!("orochi-{}-{}", push.kind, push.route),
    ];
    if let Some(b) = web_base {
        a.push("-open".into());
        a.push(format!("{}/{}", b.trim_end_matches('/'), push.route));
    }
    a
}

/// Argv (after the program name) for `osascript`; title and body travel as script arguments so
/// nothing needs escaping.
pub fn osascript_args(push: &Push) -> Vec<String> {
    vec![
        "-e".to_string(),
        "on run argv".into(),
        "-e".into(),
        "display notification (item 2 of argv) with title \"orochi\" subtitle (item 1 of argv)"
            .into(),
        "-e".into(),
        "end run".into(),
        push.title.clone(),
        push.body.clone(),
    ]
}

#[async_trait]
impl Notifier for MacosNotifier {
    async fn send(&self, push: &Push) -> Result<(), String> {
        if !cfg!(target_os = "macos") {
            self.warn_once("not running on macOS");
            return Ok(());
        }
        let (bin, args) = if let Some(p) = find_in_path("terminal-notifier") {
            (p, terminal_notifier_args(push, self.web_base.as_deref()))
        } else if let Some(p) = find_in_path("osascript") {
            (p, osascript_args(push))
        } else {
            self.warn_once("neither terminal-notifier nor osascript found on PATH");
            return Ok(());
        };
        let out = tokio::process::Command::new(&bin)
            .args(&args)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|e| format!("{}: {e}", bin.display()))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!(
                "{} exited with {}: {}",
                bin.display(),
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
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
            kind: first.kind.as_str().to_string(),
            route: first
                .link
                .as_ref()
                .map_or_else(|| "#/inbox".to_string(), Link::route),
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
        kind: "summary".to_string(),
        route: "#/inbox".to_string(),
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
    /// Where quiet-hours holds are persisted (`None`: in memory only, e.g. tests).
    pub held_path: Option<PathBuf>,
    /// How often to check whether quiet hours ended while something is held.
    pub quiet_poll: Duration,
}

impl HubConfig {
    pub fn from_config(c: &NotificationsConfig) -> Self {
        Self {
            held_path: None,
            quiet_poll: Duration::from_secs(30),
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
            let mut held: Vec<Candidate> =
                cfg.held_path.as_deref().map(load_held).unwrap_or_default();
            let in_quiet = |clock: &Clock| cfg.quiet.is_some_and(|q| q.contains(clock()));
            let send = |push: Push| {
                let notifier = notifier.clone();
                async move {
                    match tokio::time::timeout(Duration::from_secs(20), notifier.send(&push)).await
                    {
                        Ok(Ok(())) => {
                            tracing::debug!(title = %push.title, "notification sent");
                            true
                        }
                        Ok(Err(e)) => {
                            tracing::warn!(error = %e, "notification failed");
                            false
                        }
                        Err(_) => {
                            tracing::warn!("notification timed out");
                            false
                        }
                    }
                }
            };
            // When the last push went out: only pushes inside its window wait for the window.
            let mut last_sent: Option<tokio::time::Instant> = None;
            let mut tick = tokio::time::interval(cfg.quiet_poll);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                // Quiet hours over: deliver everything held as one digest. A failed send keeps
                // the hold for the next tick.
                if !held.is_empty() && !in_quiet(&clock) {
                    if let Some(push) = compose_digest(&held, cfg.web_base_url.as_deref()) {
                        if send(push).await {
                            held.clear();
                        }
                    } else {
                        held.clear();
                    }
                    if held.is_empty() {
                        if let Some(p) = &cfg.held_path {
                            save_held(p, &held);
                        }
                    }
                }
                let first = tokio::select! {
                    c = rx.recv() => match c {
                        Some(c) => c,
                        None => break,
                    },
                    _ = tick.tick() => continue,
                };
                let mut batch = vec![first];
                // Leading edge: after a quiet spell the first candidate goes out almost at once
                // (a short gather catches events of the same moment, like a permission and its
                // turn); one arriving within `window` of the last push waits out that window.
                let now = tokio::time::Instant::now();
                let soon = now + cfg.window.min(LEAD_GATHER);
                let until = match last_sent {
                    Some(t) if t + cfg.window > soon => t + cfg.window,
                    _ => soon,
                };
                let deadline = tokio::time::sleep_until(until);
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
                if in_quiet(&clock) {
                    tracing::debug!(n = batch.len(), "quiet hours: holding notifications");
                    held.extend(batch);
                    if held.len() > MAX_HELD {
                        let extra = held.len() - MAX_HELD;
                        held.drain(..extra);
                    }
                    if let Some(p) = &cfg.held_path {
                        save_held(p, &held);
                    }
                    continue;
                }
                let Some(push) = compose(&batch, cfg.web_base_url.as_deref()) else {
                    continue;
                };
                last_sent = Some(tokio::time::Instant::now());
                send(push).await;
            }
        });
        Self { tx, kinds }
    }

    /// Whether candidates of this kind would be kept (lets producers skip costly work).
    pub fn wants(&self, kind: NotifyKind) -> bool {
        kind.enabled(&self.kinds)
    }

    /// Queue a candidate (dropped immediately if its kind is toggled off).
    pub fn submit(&self, c: Candidate) {
        if c.kind.enabled(&self.kinds) {
            let _ = self.tx.send(c);
        }
    }
}

/// Build a hub from config (`none` backend still builds one; pushes go nowhere).
pub fn hub_from_config(
    cfg: &NotificationsConfig,
    data_dir: &std::path::Path,
    bus: crate::bus::EventBus,
) -> NotifyHub {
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
        "macos" => Arc::new(MacosNotifier::new(cfg.web_base_url.clone())),
        "none" | "" => Arc::new(NoneNotifier),
        other => {
            tracing::warn!(backend = other, "unknown notifications backend; disabled");
            Arc::new(NoneNotifier)
        }
    };
    let notifier: Arc<dyn Notifier> = Arc::new(TeeNotifier::new(notifier, bus));
    let mut hc = HubConfig::from_config(cfg);
    hc.held_path = Some(data_dir.join("held-notifications.json"));
    NotifyHub::spawn(notifier, hc, local_clock())
}

/// How long a candidate arriving after a quiet spell waits for others of the same moment.
const LEAD_GATHER: Duration = Duration::from_millis(400);

/// Watch the bus for task transitions into `turn == me` and submit candidates.
/// Pushes for agent turns that need me, and for permission requests. A `needs_input` turn that
/// ran shorter than `long_run` while I am in a back-and-forth with the task ([`in_conversation`])
/// does not push: I see the reply arrive (it is still in the inbox). `long_run` of zero pushes
/// every such turn.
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
                        // Only turns that need me notify (asking for input, or an error). A plain
                        // finished/idle turn is not an inbox item, so it does not push either.
                        let asks = st == AgentState::WaitingInput && started.is_some();
                        if !(errored || asks) {
                            continue;
                        }
                        if asks
                            && started.is_some_and(|t| t.elapsed() < long_run)
                            && in_conversation(&state, &task_id, long_run).await
                        {
                            continue;
                        }
                        let title = task_title(&state, &task_id).await;
                        // (`waiting` on CI or a reviewer is not my turn: skipped above.)
                        let status = if errored {
                            None
                        } else {
                            state
                                .store
                                .get_task_view(&task_id)
                                .await
                                .ok()
                                .filter(|v| v.agent_status.is_some())
                                .map(|v| (v.status, v.agent_status_reason))
                        };
                        state
                            .notifier()
                            .unwrap_or_else(|| hub.clone())
                            .submit(Candidate {
                                kind: NotifyKind::TurnFinished,
                                key: task_id.to_string(),
                                title: if errored {
                                    format!("Agent error: {title}")
                                } else if asks {
                                    format!("Needs input: {title}")
                                } else {
                                    format!("Turn finished: {title}")
                                },
                                body: if errored {
                                    "The session hit an error and needs you.".into()
                                } else if let Some((s, reason)) = status {
                                    status_body(s, reason.as_deref())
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
                    state
                        .notifier()
                        .unwrap_or_else(|| hub.clone())
                        .submit(Candidate {
                            kind: NotifyKind::Permission,
                            key: permission.id.to_string(),
                            title: format!("Permission needed: {title}"),
                            body: format!("The agent wants to use {}.", permission.tool),
                            link: Some(Link::Task(permission.task_id)),
                        });
                }
                _ => {}
            }
        }
    });
}

/// Whether I am in a back-and-forth with the task: I (not orochi, a rule or another task) sent
/// it a message in the last `window`, and its first message is older than that (a task I just
/// started and walked away from still pushes).
async fn in_conversation(state: &AppState, task_id: &TaskId, window: Duration) -> bool {
    let Ok(window) = chrono::Duration::from_std(window) else {
        return false;
    };
    let since = orochi_core::now() - window;
    let Ok(msgs) = state.store.user_messages_after(task_id, None).await else {
        return false;
    };
    let mine = |e: &orochi_core::TranscriptEntry| {
        matches!(
            &e.kind,
            orochi_core::TranscriptKind::UserMessage {
                notice: None,
                from_task: None,
                withdrawn: false,
                ..
            }
        )
    };
    msgs.first().is_some_and(|e| e.ts < since) && msgs.iter().any(|e| e.ts >= since && mine(e))
}

/// Notification body for a turn that ended with an agent verdict: the task status's label.
fn status_body(status: orochi_core::TaskStatus, reason: Option<&str>) -> String {
    let head = status.label();
    match reason {
        Some(r) => format!("{head}: {r}"),
        None => head.to_string(),
    }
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
            held_path: None,
            quiet_poll: Duration::from_millis(25),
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

    #[test]
    fn status_body_labels() {
        use orochi_core::TaskStatus as S;
        assert_eq!(
            status_body(S::ReviewSubmitted, Some("approved")),
            "review submitted: approved"
        );
        assert_eq!(status_body(S::Ready, None), "ready for review");
        assert_eq!(status_body(S::Unpushed, None), "ready to push");
        assert_eq!(status_body(S::NoPr, Some("x")), "ready for PR: x");
        assert_eq!(status_body(S::InReview, None), "waiting on review");
        assert_eq!(status_body(S::NeedsInput, Some("q")), "needs your input: q");
        assert_eq!(status_body(S::Waiting, None), "waiting");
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
    async fn after_a_quiet_spell_the_first_push_does_not_wait_out_the_window() {
        let rec = RecordingNotifier::new();
        let h = hub(&rec, cfg(10_000), Arc::new(|| t(12, 0)));
        let began = Instant::now();
        h.submit(cand(NotifyKind::Permission, "a", "Permission needed: a"));
        h.submit(cand(NotifyKind::CiFailed, "b", "CI failed: b"));
        let sent = settle(&rec, 1).await;
        assert!(
            began.elapsed() < Duration::from_secs(5),
            "{:?}",
            began.elapsed()
        );
        assert_eq!(sent.len(), 1, "same-moment events still coalesce");
        assert_eq!(sent[0].title, "2 items need you");
        // Inside the window of that push, the next one is held for the rest of it.
        h.submit(cand(NotifyKind::Rule, "c", "Rule fired: c"));
        assert_eq!(settle(&rec, 2).await.len(), 1);
    }

    type Now = Arc<Mutex<NaiveTime>>;

    fn fake_clock(at: NaiveTime) -> (Now, Clock) {
        let now = Arc::new(Mutex::new(at));
        let c = now.clone();
        (now, Arc::new(move || *c.lock().unwrap()))
    }

    #[tokio::test]
    async fn quiet_hours_hold_then_deliver_one_digest_and_respect_toggles() {
        let rec = RecordingNotifier::new();
        let mut c = cfg(30);
        c.quiet = QuietHours::parse("22:00-07:00");
        c.kinds.turn_finished = false;
        let (now, clock) = fake_clock(t(23, 0));
        let h = hub(&rec, c, clock);
        h.submit(cand(NotifyKind::Permission, "a", "Permission needed: a"));
        h.submit(cand(NotifyKind::CiFailed, "b", "CI failed: b"));
        assert!(settle(&rec, 1).await.is_empty(), "held during quiet hours");
        // A toggled-off kind is never held; a later burst in quiet hours is held too.
        h.submit(cand(NotifyKind::TurnFinished, "t", "toggled off"));
        h.submit(cand(NotifyKind::Rule, "d", "Rule fired: d"));
        assert!(settle(&rec, 1).await.is_empty());
        // Quiet hours end: exactly one coalesced digest, then back to normal delivery.
        *now.lock().unwrap() = t(7, 0);
        let sent = settle(&rec, 1).await;
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0].title, "3 items held during quiet hours");
        assert_eq!(sent[0].body.lines().count(), 3);
        assert!(!sent[0].body.contains("toggled off"));
        assert_eq!(sent[0].priority, 4);
        h.submit(cand(NotifyKind::Permission, "c", "delivered"));
        let sent = settle(&rec, 2).await;
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1].title, "delivered");
    }

    #[tokio::test]
    async fn a_single_held_item_is_delivered_as_itself() {
        let rec = RecordingNotifier::new();
        let mut c = cfg(30);
        c.quiet = QuietHours::parse("22:00-07:00");
        let (now, clock) = fake_clock(t(23, 0));
        let h = hub(&rec, c, clock);
        h.submit(cand(NotifyKind::Permission, "a", "Permission needed: a"));
        assert!(settle(&rec, 1).await.is_empty());
        *now.lock().unwrap() = t(8, 0);
        let sent = settle(&rec, 1).await;
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].title, "Permission needed: a");
    }

    #[tokio::test]
    async fn held_notifications_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("held.json");
        let mut c = cfg(30);
        c.quiet = QuietHours::parse("22:00-07:00");
        c.held_path = Some(path.clone());
        let rec1 = RecordingNotifier::new();
        let (_now, clock) = fake_clock(t(23, 0));
        let h = hub(&rec1, c.clone(), clock);
        h.submit(cand(NotifyKind::Permission, "a", "Permission needed: a"));
        h.submit(Candidate {
            kind: NotifyKind::ReviewRequested,
            key: "pr".into(),
            title: "Review: pr".into(),
            body: "b".into(),
            link: Some(Link::Pr(PrKey::new("github", "acme", "w", 7))),
        });
        assert!(settle(&rec1, 1).await.is_empty());
        assert!(path.exists(), "hold is persisted");
        drop(h); // the daemon "restarts"

        let rec2 = RecordingNotifier::new();
        let (_now, clock) = fake_clock(t(8, 0));
        let _h2 = hub(&rec2, c, clock);
        let sent = settle(&rec2, 1).await;
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0].title, "2 items held during quiet hours");
        assert!(!path.exists(), "hold cleared after delivery");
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
            kind: "permission".into(),
            route: "#/task/T1".into(),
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
                kind: "rule".into(),
                route: "#/inbox".into(),
            })
            .await
            .is_err());
    }

    fn sample_push() -> Push {
        Push {
            title: "Turn finished: \"quoted\" task".into(),
            body: "line1\nline2 'x'".into(),
            click: None,
            priority: 3,
            tags: vec![],
            kind: "turn_finished".into(),
            route: "#/task/T1".into(),
        }
    }

    #[test]
    fn terminal_notifier_argv() {
        let p = sample_push();
        let a = terminal_notifier_args(&p, Some("http://h:1/"));
        assert_eq!(
            &a[..6],
            [
                "-title",
                "orochi",
                "-subtitle",
                &p.title,
                "-message",
                &p.body
            ]
        );
        assert_eq!(a[6], "-group");
        assert_eq!(a[7], "orochi-turn_finished-#/task/T1");
        assert_eq!(&a[8..], ["-open", "http://h:1/#/task/T1"]);
        assert_eq!(terminal_notifier_args(&p, None).len(), 8);
    }

    #[test]
    fn osascript_argv_needs_no_escaping() {
        let p = sample_push();
        let a = osascript_args(&p);
        assert_eq!(a[a.len() - 2], p.title);
        assert_eq!(a[a.len() - 1], p.body);
        assert!(a.iter().any(|x| x.contains("item 2 of argv")));
        // The script text never embeds the title/body.
        assert!(!a[..a.len() - 2].iter().any(|x| x.contains("quoted")));
    }

    #[test]
    fn routes() {
        assert_eq!(
            Link::Task(TaskId::from("T1".to_string())).route(),
            "#/task/T1"
        );
        assert_eq!(
            Link::Pr(PrKey::new("github", "o", "r", 1)).route(),
            "#/pr/github/o/r/1"
        );
    }
}
