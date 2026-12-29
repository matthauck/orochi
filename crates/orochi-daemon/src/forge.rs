//! M3 forge integration: per-forge poll loops, the PR mirror, inbox recomputation, PR views
//! (docs/api-m3.md). The forge itself is behind `orochi_forge::Forge`, so tests inject a fake.

use crate::error::{ApiError, ApiResult};
use crate::notify::{Candidate, Link, NotifyKind};
use crate::state::{lock, AppState};
use chrono::Utc;
use futures::future::BoxFuture;
use orochi_core::config::ForgeConfig;
use orochi_core::InboxGroup;
use orochi_core::{
    now, CiState, Event, ForgePollError, ForgeRateLimit, ForgeStatus, OctobotState, OctobotStatus,
    PersonTag, PrKey, PrRole, PrState, PrView, PullRequest, Repo, RepoId, ReviewDecision, Task,
    TaskId, Timestamp,
};
use orochi_forge::{
    ChecksConclusion, Forge, ForgeError, ForgeEvent, GitHubConfig, GitHubForge, PollResult,
    PollState, Poller, PrDetail, ReviewState,
};
use orochi_store::{ForgeState, PrRow};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Builds the forge client and returns it with the authenticated login. Called lazily and retried
/// on every poll until it succeeds (so a missing token only shows up in the status).
pub type Connector =
    Arc<dyn Fn() -> BoxFuture<'static, Result<(Arc<dyn Forge>, String), String>> + Send + Sync>;

pub(crate) struct Conn {
    poller: Poller,
    pub(crate) me: String,
    /// Last rate-limit reading.
    rate: Option<orochi_forge::RateLimit>,
    /// First successful poll of a forge with no stored baseline: don't push notifications for
    /// the pre-existing state.
    first_sync: bool,
    /// No poll has succeeded since this connection was made (daemon start): the bulk catch-up
    /// does not announce PRs newly in the inbox.
    startup_sync: bool,
    /// Signature of the ETag set last written to the store (skip identical rewrites).
    etag_sig: u64,
    /// When team memberships were last fetched (or attempted).
    teams_at: Option<Instant>,
    /// A failed membership fetch was already logged.
    teams_warned: bool,
}

/// Team memberships (and teammates) are refreshed at most this often.
const TEAMS_REFRESH: Duration = Duration::from_secs(3600);
/// Teams with more members than this are ignored for "teammate" purposes (an org-wide team
/// would make everyone a teammate).
pub(crate) const TEAM_MEMBER_CAP: usize = 200;
/// Most teams whose members one refresh fetches; further teams of mine are still listed, but
/// contribute no teammates.
const TEAM_FETCH_CAP: usize = 200;

/// Timing knobs of a forge's poll loop. Defaults are the production values; tests shrink them
/// through [`ForgeRuntime::set_timing`].
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// Lower bound for any automatic poll interval.
    pub min_interval: Duration,
    /// At most one "unknown PR -> full poll" fallback per this window; a request inside it
    /// schedules one trailing poll at its end.
    pub fallback_window: Duration,
    /// A change hint's refresh waits until the PR has had no hint for this long ...
    pub refresh_quiet: Duration,
    /// ... but never longer than this after the burst's first hint.
    pub refresh_max_wait: Duration,
    /// At most one full resync (refetching every PR that matters) per this window.
    pub resync_min_gap: Duration,
    /// After a "check run completed" hint, when (from the hint) to check that the mirror shows
    /// it: a refetch that read GitHub too early would otherwise wait for the next hint, which
    /// for a failed run in a long suite is its completion, minutes later. Each check that
    /// still finds no new completed run refetches once more.
    pub check_followups: [Duration; 3],
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            min_interval: Duration::from_secs(5),
            fallback_window: Duration::from_secs(30),
            refresh_quiet: Duration::from_secs(15),
            refresh_max_wait: Duration::from_secs(60),
            resync_min_gap: Duration::from_secs(600),
            check_followups: [
                Duration::from_secs(30),
                Duration::from_secs(75),
                Duration::from_secs(150),
            ],
        }
    }
}

#[derive(Default)]
struct FallbackGate {
    last: Option<tokio::time::Instant>,
    trailing: bool,
}

enum FallbackDecision {
    Now,
    Covered,
    Defer(tokio::time::Instant),
}

/// One enabled forge.
pub struct ForgeRuntime {
    pub cfg: ForgeConfig,
    /// Wakes the poll loop to recompute its schedule (octobot state changed, ...).
    pub(crate) wake: tokio::sync::Notify,
    /// The octobot stream is connected (polling is at the slow fallback cadence).
    pub(crate) octobot_live: std::sync::atomic::AtomicBool,
    /// When the last full poll cycle ended (success or not).
    last_poll: Mutex<Option<tokio::time::Instant>>,
    /// Rate-limit hold: no automatic poll before this.
    hold_until: Mutex<Option<tokio::time::Instant>>,
    fallback_gate: Mutex<FallbackGate>,
    timing: Mutex<Timing>,
    connector: Connector,
    pub(crate) conn: tokio::sync::Mutex<Option<Conn>>,
    status: Mutex<ForgeStatus>,
    /// Connected client, shared by the poller and the PR endpoints.
    client: Mutex<Option<Arc<dyn Forge>>>,
    /// Last fetched `GET .../diff` per PR, valid while the head sha is unchanged.
    pub(crate) files_cache: Mutex<HashMap<orochi_forge::PrRef, (String, Arc<serde_json::Value>)>>,
    /// Traffic counters behind `status.activity`.
    pub(crate) activity: Mutex<crate::refresh::ActivityState>,
    /// Flips to true when a config reload removed the forge: its loops stop.
    retire: tokio::sync::watch::Sender<bool>,
    /// The next poll also refetches every PR that matters (octobot reconnected).
    resync: std::sync::atomic::AtomicBool,
    last_resync: Mutex<Option<tokio::time::Instant>>,
    /// The next poll refetches every open PR: change hints found the refresh queue full.
    pub(crate) refetch_all: std::sync::atomic::AtomicBool,
    /// A task is waiting to start that poll.
    pub(crate) overflow_timer: std::sync::atomic::AtomicBool,
}

impl ForgeRuntime {
    pub fn status(&self) -> ForgeStatus {
        lock(&self.status).clone()
    }

    pub(crate) fn timing(&self) -> Timing {
        *lock(&self.timing)
    }

    /// Mutate the status without publishing it.
    pub(crate) fn with_status(&self, f: impl FnOnce(&mut ForgeStatus)) {
        f(&mut lock(&self.status));
    }

    /// Request counters of the connected client (zero before the first connect).
    pub(crate) fn client_api_calls(&self) -> orochi_forge::ApiCalls {
        lock(&self.client)
            .as_ref()
            .map(|c| c.api_calls())
            .unwrap_or_default()
    }

    /// Stop this forge's loops (it was removed from the config).
    pub(crate) fn retire(&self) {
        self.retire.send_replace(true);
        self.wake.notify_waiters();
    }

    pub fn is_retired(&self) -> bool {
        *self.retire.borrow()
    }

    /// Resolves once the forge is retired.
    pub(crate) async fn retired(&self) {
        let mut rx = self.retire.subscribe();
        let _ = rx.wait_for(|v| *v).await;
    }

    /// Ask the next poll to refetch every PR that matters, not just those whose search
    /// `updated_at` moved (missed hints may have changed state GitHub does not date, like a
    /// dismissed review or finished checks). At most once per `Timing::resync_min_gap`.
    pub(crate) fn request_resync(&self) {
        let gap = lock(&self.timing).resync_min_gap;
        let now = tokio::time::Instant::now();
        let mut last = lock(&self.last_resync);
        if last.is_some_and(|l| now < l + gap) {
            return;
        }
        *last = Some(now);
        self.resync.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// [`Self::request_resync`] without the minimum gap: the user asked for a sync ("Sync now"),
    /// so state GitHub does not date (the merge queue, finished checks) must be refetched too.
    pub(crate) fn force_resync(&self) {
        *lock(&self.last_resync) = Some(tokio::time::Instant::now());
        self.resync.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Override the poll-loop timing (tests).
    pub fn set_timing(&self, t: Timing) {
        *lock(&self.timing) = t;
        self.wake.notify_one();
    }

    fn octobot_enabled(&self) -> Option<&orochi_core::config::OctobotConfig> {
        self.cfg.octobot.as_ref().filter(|o| o.enabled)
    }

    /// Interval between automatic polls right now; `None` = manual only. While the octobot
    /// stream is connected the (slow) fallback interval applies, even when polling is
    /// otherwise manual; the larger of the two wins when both are set.
    fn cadence(&self) -> Option<Duration> {
        let min = lock(&self.timing).min_interval;
        let base = (self.cfg.poll_interval_secs > 0)
            .then(|| Duration::from_secs(self.cfg.poll_interval_secs).max(min));
        let fallback = self
            .octobot_enabled()
            .filter(|_| self.octobot_live.load(std::sync::atomic::Ordering::SeqCst))
            .map(|o| Duration::from_secs(o.fallback_poll_secs).max(min));
        match (base, fallback) {
            (Some(b), Some(f)) => Some(b.max(f)),
            (b, f) => b.or(f),
        }
    }

    /// When the next automatic poll is due; `None` = manual only.
    fn next_due(&self, now: tokio::time::Instant) -> Option<tokio::time::Instant> {
        let iv = self.cadence()?;
        let mut due = lock(&self.last_poll).map_or(now, |l| l + iv);
        if let Some(h) = *lock(&self.hold_until) {
            due = due.max(h);
        }
        Some(due)
    }

    fn fallback_decision(&self) -> FallbackDecision {
        let window = lock(&self.timing).fallback_window;
        let now = tokio::time::Instant::now();
        let mut g = lock(&self.fallback_gate);
        match g.last {
            Some(l) if now < l + window => {
                if g.trailing {
                    FallbackDecision::Covered
                } else {
                    g.trailing = true;
                    FallbackDecision::Defer(l + window)
                }
            }
            _ => {
                g.last = Some(now);
                FallbackDecision::Now
            }
        }
    }
}

fn etag_signature(c: &[orochi_forge::CachedResponse]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let mut keys: Vec<(&str, &str)> = c
        .iter()
        .map(|r| (r.url.as_str(), r.etag.as_str()))
        .collect();
    keys.sort();
    keys.hash(&mut h);
    h.finish()
}

/// GHE REST url `https://h/api/v3` -> GraphQL `https://h/api/graphql`.
fn derive_graphql(api_url: &str) -> String {
    let base = api_url.trim_end_matches('/');
    match base.strip_suffix("/v3") {
        Some(root) => format!("{root}/graphql"),
        None => format!("{base}/graphql"),
    }
}

/// Connector for a `kind = "github"` forge config.
pub fn github_connector(cfg: ForgeConfig) -> Connector {
    Arc::new(move || {
        let cfg = cfg.clone();
        Box::pin(async move {
            let mut gc = GitHubConfig::new(cfg.host.clone());
            gc.token = cfg.token.clone().filter(|t| !t.trim().is_empty());
            gc.api_base = cfg.api_url.clone();
            gc.exclude_owners = cfg.exclude_owners.clone();
            gc.graphql_url = cfg
                .graphql_url
                .clone()
                .or_else(|| cfg.api_url.as_deref().map(derive_graphql));
            let f = GitHubForge::from_config(&gc)
                .await
                .map_err(|e| e.to_string())?;
            let me = f.current_user().await.map_err(|e| e.to_string())?;
            Ok((Arc::new(f) as Arc<dyn Forge>, me))
        })
    })
}

fn map_role(r: orochi_forge::MyRole) -> PrRole {
    match r {
        orochi_forge::MyRole::Author => PrRole::Author,
        orochi_forge::MyRole::Reviewer => PrRole::Reviewer,
        orochi_forge::MyRole::Mentioned => PrRole::Mentioned,
        orochi_forge::MyRole::Watching => PrRole::Watching,
    }
}

fn map_state(s: orochi_forge::PrState) -> orochi_core::PrState {
    match s {
        orochi_forge::PrState::Open => orochi_core::PrState::Open,
        orochi_forge::PrState::Closed => orochi_core::PrState::Closed,
        orochi_forge::PrState::Merged => orochi_core::PrState::Merged,
    }
}

/// Latest decisive review per reviewer; any `changes_requested` wins over `approved`.
/// GitHub's own `reviewDecision` wins when the forge reports one (it applies dismissals,
/// CODEOWNERS and required-review counts exactly as the PR page shows them).
pub fn review_decision(d: &PrDetail) -> ReviewDecision {
    match d.review_decision {
        Some(orochi_forge::GhReviewDecision::Approved) => return ReviewDecision::Approved,
        Some(orochi_forge::GhReviewDecision::ChangesRequested) => {
            return ReviewDecision::ChangesRequested
        }
        Some(orochi_forge::GhReviewDecision::ReviewRequired) => return ReviewDecision::None,
        None => {}
    }
    let mut latest: HashMap<String, ReviewState> = HashMap::new();
    let mut reviews: Vec<_> = d.reviews.iter().collect();
    reviews.sort_by_key(|r| r.id);
    for r in reviews {
        let who = r.author.to_ascii_lowercase();
        match r.state {
            ReviewState::Approved | ReviewState::ChangesRequested => {
                latest.insert(who, r.state);
            }
            ReviewState::Dismissed => {
                latest.remove(&who);
            }
            ReviewState::Commented | ReviewState::Pending => {}
        }
    }
    if latest.values().any(|s| *s == ReviewState::ChangesRequested) {
        ReviewDecision::ChangesRequested
    } else if latest.values().any(|s| *s == ReviewState::Approved) {
        ReviewDecision::Approved
    } else {
        ReviewDecision::None
    }
}

fn ci_state(d: &PrDetail) -> CiState {
    match d.checks.conclusion {
        ChecksConclusion::None => CiState::None,
        ChecksConclusion::Pending => CiState::Pending,
        ChecksConclusion::Success => CiState::Success,
        ChecksConclusion::Failure => CiState::Failure,
    }
}

/// Does `ev` need my attention given my role on the PR?
fn is_attention_event(role: PrRole, ev: &ForgeEvent) -> bool {
    match ev {
        ForgeEvent::ReviewRequested { .. }
        | ForgeEvent::ReviewSubmitted { .. }
        | ForgeEvent::CommentAdded { .. } => true,
        ForgeEvent::ChecksCompleted { conclusion, .. } => {
            role == PrRole::Author && *conclusion == ChecksConclusion::Failure
        }
        ForgeEvent::PushedToPr { .. } => role != PrRole::Author,
        ForgeEvent::MergeConflict { .. } => role == PrRole::Author,
        ForgeEvent::PrMerged { .. } | ForgeEvent::PrClosed { .. } => false,
    }
}

/// New `attention_since` for a PR after a poll (see docs/api-m3.md "Inbox semantics").
#[allow(clippy::too_many_arguments)]
pub(crate) fn next_attention(
    prev: Option<&PullRequest>,
    role: PrRole,
    evs: &[ForgeEvent],
    review_state: ReviewDecision,
    ci: CiState,
    review_requested: bool,
    updated_at: Timestamp,
    at: Timestamp,
) -> Option<Timestamp> {
    let eventful = evs.iter().any(|e| is_attention_event(role, e));
    match prev {
        Some(p) => eventful.then_some(at).or(p.attention_since),
        None => {
            // First sight: age the item by the forge's own timestamp, not by when we noticed.
            let author_needs = role == PrRole::Author
                && (review_state == ReviewDecision::ChangesRequested || ci == CiState::Failure);
            if author_needs || review_requested {
                Some(updated_at.min(at))
            } else {
                eventful.then_some(at)
            }
        }
    }
}

fn candidates_for(ev: &ForgeEvent, d: &PrDetail, role: PrRole, key: &PrKey) -> Option<Candidate> {
    let link = Some(Link::Pr(key.clone()));
    let name = format!("{}/{}#{}", key.owner, key.repo, key.number);
    match ev {
        ForgeEvent::ReviewRequested { .. } => Some(Candidate {
            kind: NotifyKind::ReviewRequested,
            key: format!("rr:{key}"),
            title: format!("Review requested: {name}"),
            body: format!("{} by @{}", d.title, d.author),
            link,
        }),
        ForgeEvent::ReviewSubmitted {
            state: ReviewState::ChangesRequested,
            author,
            review_id,
            ..
        } if role == PrRole::Author => Some(Candidate {
            kind: NotifyKind::ChangesRequested,
            key: format!("cr:{key}:{review_id}"),
            title: format!("Changes requested: {name}"),
            body: format!("@{author} on \"{}\"", d.title),
            link,
        }),
        ForgeEvent::ChecksCompleted {
            conclusion: ChecksConclusion::Failure,
            head_sha,
            ..
        } if role == PrRole::Author => Some(Candidate {
            kind: NotifyKind::CiFailed,
            key: format!("ci:{key}:{head_sha}"),
            title: format!("CI failed: {name}"),
            body: if d.checks.failed_names.is_empty() {
                d.title.clone()
            } else {
                format!("{}: {}", d.title, d.checks.failed_names.join(", "))
            },
            link,
        }),
        _ => None,
    }
}

impl AppState {
    /// A notification about a PR that a (not archived) task works on goes to that task and
    /// names it: the task is where I act on it. Other candidates pass through unchanged.
    pub(crate) async fn route_to_task(&self, mut c: Candidate) -> Candidate {
        let Some(Link::Pr(key)) = &c.link else {
            return c;
        };
        let Ok(Some(tid)) = self.store.task_for_pr(key).await else {
            return c;
        };
        let Ok(task) = self.store.get_task(&tid).await else {
            return c;
        };
        if task.archived_at.is_some() {
            return c;
        }
        let name = format!("{}/{}#{}", key.owner, key.repo, key.number);
        if c.title.contains(&name) {
            c.title = c.title.replace(&name, &task.title);
            c.body = format!("{name}: {}", c.body);
        }
        c.link = Some(Link::Task(task.id));
        c
    }
}

/// Registered repo that `owner/repo` on `forge_host` refers to.
fn repo_for(repos: &[Repo], forge_host: Option<&str>, owner: &str, name: &str) -> Option<RepoId> {
    let want = format!("{owner}/{name}").to_ascii_lowercase();
    let mut matches = repos.iter().filter(|r| {
        r.full_name
            .as_deref()
            .is_some_and(|f| f.to_ascii_lowercase() == want)
    });
    let first = matches.next()?;
    if let Some(host) = forge_host {
        let host = host.to_ascii_lowercase();
        let all = std::iter::once(first).chain(matches);
        for r in all {
            if orochi_git::parse_remote_url(&r.remote_url).is_ok_and(|s| s.host == host) {
                return Some(r.id.clone());
            }
        }
        return Some(first.id.clone());
    }
    Some(first.id.clone())
}

/// Everything needed to turn stored PRs into [`PrView`]s with one round of queries.
pub(crate) struct ViewCtx {
    people: HashMap<String, Vec<PersonTag>>,
    repos: Vec<Repo>,
    hosts: HashMap<String, String>,
    tasks: Vec<Task>,
    /// forge id -> my login there.
    mes: HashMap<String, String>,
    details: HashMap<PrKey, PrDetail>,
    /// forge id -> my team memberships (absent = unknown).
    teams: HashMap<String, orochi_core::TeamInfo>,
}

impl ViewCtx {
    pub(crate) fn view(&self, pr: PullRequest) -> PrView {
        let tags = self
            .people
            .get(&pr.author.to_ascii_lowercase())
            .cloned()
            .unwrap_or_default();
        let repo_id = repo_for(
            &self.repos,
            self.hosts.get(&pr.forge).map(String::as_str),
            &pr.owner,
            &pr.repo,
        );
        let at = now();
        let full = pr.key().full_repo();
        let on_forge = |id: &RepoId| {
            self.repos
                .iter()
                .find(|r| r.id == *id)
                .is_some_and(|r| r.forge_id.as_ref().is_none_or(|f| *f == pr.forge))
        };
        let task_ids: Vec<TaskId> = self
            .tasks
            .iter()
            .filter(|t| {
                t.pr_number == Some(pr.number)
                    && match &t.pr_repo {
                        None => repo_id.as_ref() == Some(&t.repo_id),
                        Some(r) => r.eq_ignore_ascii_case(&full) && on_forge(&t.repo_id),
                    }
            })
            .map(|t| t.id.clone())
            .collect();
        let signals = crate::pr_signals::compute_signals(
            &pr,
            self.details.get(&pr.key()),
            self.mes.get(&pr.forge).map(String::as_str),
        );
        // A team request only counts when one of the requested teams is mine.
        let my_requested_teams = orochi_core::matching_teams(
            &pr.owner,
            &pr.requested_teams,
            self.teams.get(&pr.forge).map(|i| i.teams.as_slice()),
        );
        let group = pr.group(&tags).filter(|g| {
            *g != orochi_core::InboxGroup::TeamReviewRequests || !my_requested_teams.is_empty()
        });
        PrView {
            signals,
            group,
            unseen: pr.unseen(),
            snoozed: pr.snoozed(at),
            repo_id,
            author_tags: tags,
            task_ids,
            my_requested_teams,
            pr,
        }
    }
}

impl AppState {
    /// Register an enabled forge. Does not start polling (see [`AppState::start_forges`]).
    pub fn register_forge(&self, cfg: ForgeConfig, connector: Connector) -> Arc<ForgeRuntime> {
        let status = ForgeStatus {
            id: cfg.id.clone(),
            kind: cfg.kind.clone(),
            host: cfg.host.clone(),
            enabled: true,
            me: None,
            interval_secs: cfg.poll_interval_secs,
            polling: false,
            last_poll_at: None,
            last_poll_ok: None,
            last_error: None,
            last_poll_ms: None,
            next_poll_at: None,
            rate_limit: None,
            pr_count: 0,
            poll_errors: vec![],
            octobot: cfg.octobot.as_ref().map(|o| OctobotStatus {
                state: if o.enabled {
                    OctobotState::Connecting
                } else {
                    OctobotState::Disabled
                },
                endpoint: o.endpoint.clone(),
                key_file: o.key_file.clone(),
                since: Some(now()),
                last_error: None,
                last_cause: None,
                retry_at: None,
                last_change_at: None,
                changes_received: 0,
            }),
            activity: Default::default(),
        };
        // Whatever client the connector builds is wrapped so excluded owners never reach it.
        let owners = cfg.exclude_owners.clone();
        let connector: Connector = Arc::new(move || {
            let fut = connector();
            let owners = owners.clone();
            Box::pin(async move {
                let (f, me) = fut.await?;
                let f: Arc<dyn Forge> = if owners.is_empty() {
                    f
                } else {
                    Arc::new(orochi_forge::ExcludingForge::new(f, owners))
                };
                Ok((f, me))
            })
        });
        let rt = Arc::new(ForgeRuntime {
            cfg,
            wake: tokio::sync::Notify::new(),
            octobot_live: std::sync::atomic::AtomicBool::new(false),
            last_poll: Mutex::new(None),
            hold_until: Mutex::new(None),
            fallback_gate: Mutex::new(FallbackGate::default()),
            timing: Mutex::new(Timing::default()),
            connector,
            conn: tokio::sync::Mutex::new(None),
            status: Mutex::new(status),
            client: Mutex::new(None),
            files_cache: Mutex::new(HashMap::new()),
            activity: Mutex::new(Default::default()),
            retire: tokio::sync::watch::channel(false).0,
            resync: std::sync::atomic::AtomicBool::new(false),
            last_resync: Mutex::new(None),
            refetch_all: std::sync::atomic::AtomicBool::new(false),
            overflow_timer: std::sync::atomic::AtomicBool::new(false),
        });
        lock(&self.forges).push(rt.clone());
        rt
    }

    /// Connected client of forge `id` (connecting now if no poll has yet).
    pub async fn forge_client(&self, id: &str) -> ApiResult<Arc<dyn Forge>> {
        let rt = self
            .forge_runtime(id)
            .ok_or_else(|| ApiError::NotFound(format!("forge {id} is not configured")))?;
        if let Some(c) = lock(&rt.client).clone() {
            return Ok(c);
        }
        let (f, _me) = (rt.connector)()
            .await
            .map_err(|e| ApiError::Conflict(format!("forge {id} is not connected: {e}")))?;
        *lock(&rt.client) = Some(f.clone());
        Ok(f)
    }

    pub fn forge_runtimes(&self) -> Vec<Arc<ForgeRuntime>> {
        lock(&self.forges).clone()
    }

    pub fn forge_runtime(&self, id: &str) -> Option<Arc<ForgeRuntime>> {
        lock(&self.forges).iter().find(|f| f.cfg.id == id).cloned()
    }

    /// Delete already-stored PRs, forge events and cached responses of every configured
    /// forge's excluded owners (run once at startup, before polling). Returns rows removed.
    pub async fn purge_excluded(&self) -> u64 {
        let mut total = 0;
        for cfg in &self.config().forges {
            for owner in &cfg.exclude_owners {
                match self.store.purge_forge_owner(&cfg.id, owner).await {
                    Ok((p, e, c)) => {
                        if p + e + c > 0 {
                            tracing::info!(forge = %cfg.id, %owner, prs = p, events = e, etags = c,
                                "purged excluded owner data");
                        }
                        total += p + e + c;
                    }
                    Err(err) => {
                        tracing::warn!(forge = %cfg.id, %owner, error = %err, "exclude purge failed");
                    }
                }
            }
        }
        total
    }

    /// Forge ids the config has enabled.
    fn configured_forge_ids(&self) -> std::collections::HashSet<String> {
        self.config()
            .forges
            .iter()
            .filter(|f| f.enabled)
            .map(|f| f.id.clone())
            .collect()
    }

    /// Delete the mirrored data (PRs, events, poll cursor, ETags, teams) of every forge the
    /// config no longer has (removed or disabled), so its PRs, hosts and events vanish from
    /// every view. Tasks stay. Run at startup after [`AppState::start_forges`].
    pub async fn purge_unconfigured_forges(&self) -> u64 {
        let keep: std::collections::HashSet<String> = self
            .forge_runtimes()
            .iter()
            .map(|r| r.cfg.id.clone())
            .chain(self.configured_forge_ids())
            .collect();
        let mut total = 0;
        for forge in self.store.mirrored_forges().await.unwrap_or_default() {
            if keep.contains(&forge) {
                continue;
            }
            total += self.purge_forge_data(&forge).await;
        }
        total
    }

    async fn purge_forge_data(&self, forge: &str) -> u64 {
        match self.store.purge_forge(forge).await {
            Ok(n) => {
                if n > 0 {
                    tracing::info!(%forge, rows = n, "purged the data of a forge no longer configured");
                }
                self.publish(Event::ForgeRemoved {
                    forge: forge.to_string(),
                });
                self.publish(Event::InboxChanged);
                n
            }
            Err(e) => {
                tracing::warn!(%forge, error = %e, "purging a removed forge failed");
                0
            }
        }
    }

    /// After a config reload from `old`: stop the forges the new config removed or disabled
    /// and purge their data. Returns their ids.
    pub async fn retire_removed_forges(&self, old: &orochi_core::Config) -> Vec<String> {
        let keep = self.configured_forge_ids();
        let removed: std::collections::HashSet<&str> = old
            .forges
            .iter()
            .filter(|f| f.enabled && !keep.contains(&f.id))
            .map(|f| f.id.as_str())
            .collect();
        let gone: Vec<Arc<ForgeRuntime>> = {
            let mut list = lock(&self.forges);
            let (gone, stay): (Vec<_>, Vec<_>) = list
                .drain(..)
                .partition(|r| removed.contains(r.cfg.id.as_str()));
            *list = stay;
            gone
        };
        let mut ids = Vec::new();
        for rt in gone {
            rt.retire();
            // Wait for a poll or refresh in flight so nothing writes after the purge.
            drop(rt.conn.lock().await);
            tracing::info!(forge = %rt.cfg.id, "forge removed from the config; stopped");
            self.purge_forge_data(&rt.cfg.id).await;
            self.release_keys(&format!("octobot:{}", rt.cfg.id));
            ids.push(rt.cfg.id.clone());
        }
        ids
    }

    /// Register the forges from config and start one poll loop each.
    pub fn start_forges(self: &Arc<Self>) {
        for cfg in self.config().forges.iter().filter(|f| f.enabled) {
            if cfg.kind != "github" {
                tracing::warn!(id = %cfg.id, kind = %cfg.kind, "unsupported forge kind; skipped");
                continue;
            }
            if self.forge_runtime(&cfg.id).is_some() {
                tracing::warn!(id = %cfg.id, "duplicate forge id; skipped");
                continue;
            }
            let rt = self.register_forge(cfg.clone(), github_connector(cfg.clone()));
            let octobot = rt.octobot_enabled().is_some();
            if cfg.poll_interval_secs == 0 && !octobot {
                // Manual only: polls happen on `POST /api/forge/poll` (the UI's refresh),
                // per-PR refresh and verified webhooks; nothing runs on a timer.
                tracing::info!(id = %cfg.id, "forge polling is manual (poll_interval_secs = 0)");
            } else {
                // With octobot the loop runs even when polling is manual: it takes over the
                // slow fallback timer while the stream is connected.
                self.spawn_forge_loop(rt.clone());
            }
            if octobot {
                self.spawn_octobot(rt, crate::octobot::real_source());
            }
        }
    }

    /// Poll `rt` when due until shutdown: right away, then every [`ForgeRuntime::cadence`].
    /// The schedule is recomputed whenever the loop is woken (octobot connected/disconnected),
    /// from the end of the last poll.
    pub fn spawn_forge_loop(self: &Arc<Self>, rt: Arc<ForgeRuntime>) {
        use tokio::time::Instant as TInstant;
        let state = self.clone();
        let mut stop = state.shutdown.subscribe();
        tokio::spawn(async move {
            let mut published: Option<(Option<TInstant>, u64)> = None;
            loop {
                if rt.is_retired() {
                    break;
                }
                let due = rt.next_due(TInstant::now());
                let interval = rt.cadence().map_or(0, |d| d.as_secs());
                if published != Some((due, interval)) {
                    published = Some((due, interval));
                    state.set_forge_status(&rt, |s| {
                        s.interval_secs = interval;
                        s.next_poll_at = due.and_then(|d| {
                            let left = d.saturating_duration_since(TInstant::now());
                            chrono::Duration::from_std(left)
                                .ok()
                                .map(|l| Utc::now() + l)
                        });
                    });
                }
                match due {
                    Some(d) if d <= TInstant::now() => {
                        orochi_forge::api_log::scope("scheduled poll", state.poll_forge(&rt)).await;
                    }
                    Some(d) => tokio::select! {
                        _ = tokio::time::sleep_until(d) => {}
                        _ = rt.wake.notified() => {}
                        _ = rt.retired() => break,
                        _ = stop.wait_for(|v| *v) => break,
                    },
                    None => tokio::select! {
                        _ = rt.wake.notified() => {}
                        _ = rt.retired() => break,
                        _ = stop.wait_for(|v| *v) => break,
                    },
                }
            }
        });
    }

    pub(crate) fn set_forge_status(&self, rt: &ForgeRuntime, f: impl FnOnce(&mut ForgeStatus)) {
        let status = {
            let mut g = lock(&rt.status);
            f(&mut g);
            g.clone()
        };
        self.publish(Event::ForgeStatus { status });
    }

    /// Run one poll cycle for `rt` (serialized per forge). Returns a longer wait when rate limited.
    pub async fn poll_forge(self: &Arc<Self>, rt: &Arc<ForgeRuntime>) -> Option<Duration> {
        let mut conn = rt.conn.lock().await;
        self.set_forge_status(rt, |s| s.polling = true);
        let started = Instant::now();
        let mut retry = None;
        let outcome = self.poll_locked(rt, &mut conn).await;
        let elapsed = started.elapsed();
        let pr_count = self
            .store
            .count_open_prs(&rt.cfg.id)
            .await
            .unwrap_or_default();
        let rate = conn
            .as_ref()
            .and_then(|c| c.rate.clone())
            .map(|r| ForgeRateLimit {
                limit: r.limit,
                remaining: r.remaining,
                reset: r.reset,
            });
        let me = conn.as_ref().map(|c| c.me.clone());
        match outcome {
            Ok(errors) => self.set_forge_status(rt, |s| {
                s.polling = false;
                s.me = me.or(s.me.take());
                s.last_poll_at = Some(now());
                s.last_poll_ok = Some(true);
                s.last_error = None;
                s.last_poll_ms = Some(elapsed.as_millis() as u64);
                s.rate_limit = rate.or(s.rate_limit.take());
                s.pr_count = pr_count;
                s.poll_errors = errors;
            }),
            Err((msg, wait)) => {
                tracing::warn!(forge = %rt.cfg.id, error = %msg, "forge poll failed");
                retry = wait;
                self.set_forge_status(rt, |s| {
                    s.polling = false;
                    s.me = me.or(s.me.take());
                    s.last_poll_at = Some(now());
                    s.last_poll_ok = Some(false);
                    s.last_error = Some(msg);
                    s.last_poll_ms = Some(elapsed.as_millis() as u64);
                    s.rate_limit = rate.or(s.rate_limit.take());
                    s.pr_count = pr_count;
                });
            }
        }
        *lock(&rt.last_poll) = Some(tokio::time::Instant::now());
        *lock(&rt.hold_until) = retry.map(|r| tokio::time::Instant::now() + r);
        drop(conn);
        self.note_activity(rt, crate::refresh::Traffic::Poll);
        self.publish_dirty_count(rt).await;
        retry
    }

    /// Connect (and load the stored baseline) if not yet connected.
    pub(crate) async fn ensure_conn(
        self: &Arc<Self>,
        rt: &ForgeRuntime,
        conn: &mut Option<Conn>,
    ) -> Result<(), (String, Option<Duration>)> {
        let fail = |m: String| (m, None);
        if conn.is_none() {
            let (forge, me) = (rt.connector)().await.map_err(fail)?;
            *lock(&rt.client) = Some(forge.clone());
            let stored = self
                .store
                .get_forge_state(&rt.cfg.id)
                .await
                .map_err(|e| fail(e.to_string()))?;
            let details: Vec<PrDetail> = self
                .store
                .list_pr_details(&rt.cfg.id)
                .await
                .map_err(|e| fail(e.to_string()))?
                .into_iter()
                .filter_map(|v| serde_json::from_value(v).ok())
                .collect();
            let first_sync = details.is_empty() && stored.is_none();
            // Restore the conditional-request cache so a restart revalidates (304s) instead of
            // re-downloading every search page.
            let mut etag_sig = 0;
            match self.store.list_forge_etags(&rt.cfg.id).await {
                Ok(rows) => {
                    let cached: Vec<orochi_forge::CachedResponse> = rows
                        .into_iter()
                        .map(|r| orochi_forge::CachedResponse {
                            url: r.url,
                            etag: r.etag,
                            body: r.body,
                            next: r.next,
                        })
                        .collect();
                    etag_sig = etag_signature(&cached);
                    forge.import_cache(cached);
                }
                Err(e) => tracing::warn!(error = %e, "load forge etags failed"),
            }
            let mut state = PollState::from_details(details);
            state.notifications_since = stored.as_ref().and_then(|s| s.notifications_since);
            let mut poller = Poller::new(forge, me.clone(), state);
            poller.exclude = orochi_forge::ExcludeSet::new(&rt.cfg.exclude_owners);
            *conn = Some(Conn {
                poller,
                me,
                rate: None,
                first_sync,
                startup_sync: true,
                etag_sig,
                teams_at: None,
                teams_warned: false,
            });
        }
        Ok(())
    }

    /// Webhook-triggered refresh of one PR through the poller (the same normalization path as
    /// polling). A PR the poller has not seen yet falls back to a full poll cycle.
    pub async fn refresh_pr(self: &Arc<Self>, forge_id: &str, pr: orochi_forge::PrRef) {
        self.refresh_one(forge_id, pr, false).await
    }

    /// Fetch one PR now through the poller, also one it has not seen (no full poll): a PR we
    /// know exists, like the one an agent just created, before any search lists it.
    pub(crate) async fn fetch_pr_now(self: &Arc<Self>, forge_id: &str, pr: orochi_forge::PrRef) {
        // Boxed (as is the work under it): the futures are large, and callers nest this deep
        // enough to come near a debug build's 2 MiB stack.
        Box::pin(self.refresh_one(forge_id, pr, true)).await
    }

    /// The configured forge serving `repo`: the one whose host is the remote's, else the only
    /// one. `None` when its owner is excluded there.
    pub(crate) fn forge_for_repo(&self, repo: &Repo) -> Option<Arc<ForgeRuntime>> {
        let rts = self.forge_runtimes();
        let host = orochi_git::parse_remote_url(&repo.remote_url)
            .ok()
            .map(|s| s.host);
        let rt = host
            .and_then(|h| {
                rts.iter()
                    .find(|r| r.cfg.host.eq_ignore_ascii_case(&h))
                    .cloned()
            })
            .or_else(|| match rts.as_slice() {
                [only] => Some(only.clone()),
                _ => None,
            })?;
        let owner = repo.full_name.as_deref()?.split_once('/')?.0;
        (!rt.cfg.is_excluded(owner)).then_some(rt)
    }

    async fn refresh_one(self: &Arc<Self>, forge_id: &str, pr: orochi_forge::PrRef, direct: bool) {
        let why = if direct { "pr fetch" } else { "pr refresh" };
        orochi_forge::api_log::scope(why, self.refresh_one_inner(forge_id, pr, direct)).await
    }

    async fn refresh_one_inner(
        self: &Arc<Self>,
        forge_id: &str,
        pr: orochi_forge::PrRef,
        direct: bool,
    ) {
        let Some(rt) = self.forge_runtime(forge_id) else {
            return;
        };
        if rt.cfg.is_excluded(&pr.owner) || rt.is_retired() {
            return;
        }
        let mut conn = rt.conn.lock().await;
        if let Err((m, _)) = self.ensure_conn(&rt, &mut conn).await {
            tracing::warn!(forge = forge_id, error = %m, "webhook refresh: connect failed");
            return;
        }
        let known = conn
            .as_ref()
            .is_some_and(|c| c.poller.state.seen.contains_key(&pr));
        if !known && !direct {
            drop(conn);
            tracing::info!(forge = forge_id, %pr, "refresh: the poller has not seen the PR; full poll instead");
            self.fallback_poll(&rt).await;
            return;
        }
        let Some(c) = conn.as_mut() else { return };
        let res = c.poller.poll_pr(&pr).await;
        self.note_activity(&rt, crate::refresh::Traffic::Refresh);
        let res = match res {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(forge = forge_id, %pr, error = %e, "webhook refresh failed");
                return;
            }
        };
        c.rate = res.rate_limit.clone().or(c.rate.take());
        let me = c.me.clone();
        let announce = !c.startup_sync;
        if let Err(e) = Box::pin(self.apply_poll(&rt, &me, res, false, announce)).await {
            tracing::warn!(forge = forge_id, %pr, error = %e, "webhook refresh: apply failed");
            return;
        }
        drop(conn);
        // Fresh now even when nothing changed (an unchanged refetch writes no row).
        let key = PrKey::new(forge_id, &pr.owner, &pr.repo, pr.number);
        if let Ok(true) = self.store.pr_dirty(&key).await {
            let _ = self.store.set_pr_dirty(&key, false).await;
            self.publish_dirty_count(&rt).await;
        }
    }

    /// Full poll for a PR the poller has not seen. Hints and webhooks also name issues and PRs
    /// we do not track, so this is debounced: at most one per window per forge, a request
    /// inside the window schedules a single trailing poll at its end.
    pub(crate) async fn fallback_poll(self: &Arc<Self>, rt: &Arc<ForgeRuntime>) {
        match rt.fallback_decision() {
            FallbackDecision::Now => {
                orochi_forge::api_log::scope("fallback poll", self.poll_forge(rt)).await;
            }
            FallbackDecision::Covered => {
                tracing::debug!(forge = %rt.cfg.id, "fallback poll already scheduled");
            }
            FallbackDecision::Defer(at) => {
                let state = self.clone();
                let rt = rt.clone();
                let mut stop = state.shutdown.subscribe();
                tokio::spawn(async move {
                    tokio::select! {
                        _ = tokio::time::sleep_until(at) => {}
                        _ = stop.wait_for(|v| *v) => return,
                    }
                    {
                        let mut g = lock(&rt.fallback_gate);
                        g.last = Some(tokio::time::Instant::now());
                        g.trailing = false;
                    }
                    let poll = state.poll_forge(&rt);
                    orochi_forge::api_log::scope("deferred fallback poll", poll).await;
                });
            }
        }
    }

    async fn poll_locked(
        self: &Arc<Self>,
        rt: &ForgeRuntime,
        conn: &mut Option<Conn>,
    ) -> Result<Vec<ForgePollError>, (String, Option<Duration>)> {
        let fail = |m: String| (m, None);
        self.ensure_conn(rt, conn).await?;
        let Some(c) = conn.as_mut() else {
            return Err(fail("not connected".into()));
        };
        self.refresh_teams(rt, c).await;
        let people = self
            .store
            .people_tags()
            .await
            .map_err(|e| fail(e.to_string()))?;
        let mut watched: Vec<String> = people
            .iter()
            .filter(|(_, t)| t.contains(&PersonTag::Watch) && !t.contains(&PersonTag::Mute))
            .map(|(l, _)| l.clone())
            .collect();
        watched.sort();
        c.poller.watched_authors = watched;
        // Deferred hints, and after a reconnect every PR that matters, are refetched even
        // when their search `updated_at` did not move.
        let mut force: std::collections::HashSet<orochi_forge::PrRef> = self
            .store
            .dirty_prs(&rt.cfg.id)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|k| orochi_forge::PrRef::new(k.owner, k.repo, k.number))
            .collect();
        let resync = rt.resync.swap(false, std::sync::atomic::Ordering::SeqCst);
        let refetch_all = rt
            .refetch_all
            .swap(false, std::sync::atomic::Ordering::SeqCst);
        if resync || refetch_all {
            let open = self
                .store
                .list_prs(&orochi_store::PrFilter {
                    forge: Some(rt.cfg.id.clone()),
                    state: Some(PrState::Open),
                })
                .await
                .unwrap_or_default();
            let live = self.live_prs(&open).await;
            force.extend(
                open.iter()
                    .filter(|p| refetch_all || live.contains(&p.key()))
                    .map(|p| orochi_forge::PrRef::new(&p.owner, &p.repo, p.number)),
            );
        }
        c.poller.force = force;
        c.poller.watched = self
            .store
            .watched_prs(&rt.cfg.id, &now())
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|k| orochi_forge::PrRef::new(k.owner, k.repo, k.number))
            .collect();
        let polled = c.poller.poll().await;
        if polled.is_err() && refetch_all {
            // The hints it stands for are still not covered.
            rt.refetch_all
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        let res = match polled {
            Ok(r) => r,
            Err(ForgeError::RateLimited { reset }) => {
                let wait = reset
                    .and_then(|r| (r - Utc::now()).to_std().ok())
                    .map(|d| d.min(Duration::from_secs(900)));
                return Err((format!("rate limited (resets at {reset:?})"), wait));
            }
            Err(e) => return Err(fail(e.to_string())),
        };
        c.rate = res.rate_limit.clone().or(c.rate.take());
        let errors = res
            .errors
            .iter()
            .take(20)
            .map(|(pr, m)| ForgePollError {
                pr: pr.to_string(),
                message: m.chars().take(300).collect(),
            })
            .collect();
        let me = c.me.clone();
        let suppress = c.first_sync;
        let announce = !c.first_sync && !c.startup_sync;
        self.apply_poll(rt, &me, res, suppress, announce)
            .await
            .map_err(|e| fail(e.to_string()))?;
        c.first_sync = false;
        c.startup_sync = false;
        let st = ForgeState {
            forge: rt.cfg.id.clone(),
            me: Some(me),
            notifications_since: c.poller.state.notifications_since,
        };
        if let Err(e) = self.store.set_forge_state(&st).await {
            tracing::warn!(error = %e, "persist forge state failed");
        }
        self.persist_etags(rt, c).await;
        Ok(errors)
    }

    /// Fetch my teams and their members (at connect, then at most hourly) into the store. A
    /// failed membership fetch (e.g. a token without `read:org`) is logged once and leaves
    /// whatever was stored; with nothing stored every requested team counts as mine and nobody
    /// as a teammate. A team that cannot be read, or has more than [`TEAM_MEMBER_CAP`] members,
    /// contributes no teammates.
    async fn refresh_teams(&self, rt: &ForgeRuntime, c: &mut Conn) {
        if c.teams_at.is_some_and(|t| t.elapsed() < TEAMS_REFRESH) {
            return;
        }
        c.teams_at = Some(Instant::now());
        let Some(forge) = lock(&rt.client).clone() else {
            return;
        };
        let teams = match forge.my_teams().await {
            Ok(t) => t,
            Err(e) => {
                if !c.teams_warned {
                    c.teams_warned = true;
                    tracing::warn!(
                        forge = %rt.cfg.id, error = %e,
                        "could not fetch team memberships; treating every requested team as mine"
                    );
                }
                return;
            }
        };
        // Excluded owners are never contacted (no member fetch) and never listed.
        let teams: Vec<_> = teams
            .into_iter()
            .filter(|t| !rt.cfg.is_excluded(&t.org))
            .collect();
        let me = c.me.to_ascii_lowercase();
        let mut members = Vec::new();
        if teams.len() > TEAM_FETCH_CAP {
            tracing::info!(
                forge = %rt.cfg.id, teams = teams.len(),
                "too many teams; only the members of the first {TEAM_FETCH_CAP} are fetched"
            );
        }
        for (i, t) in teams.iter().enumerate() {
            let fetched = if i < TEAM_FETCH_CAP {
                forge.team_members(&t.org, &t.slug).await
            } else {
                Ok(vec![])
            };
            let logins: Vec<String> = match fetched {
                Ok(m) if m.len() > TEAM_MEMBER_CAP => {
                    tracing::info!(
                        team = %format!("{}/{}", t.org, t.slug),
                        "team too large; its members are not counted as teammates"
                    );
                    vec![]
                }
                Ok(m) => {
                    let set: std::collections::BTreeSet<String> = m
                        .into_iter()
                        .map(|l| l.to_ascii_lowercase())
                        .filter(|l| *l != me)
                        .collect();
                    set.into_iter().collect()
                }
                Err(e) => {
                    tracing::warn!(
                        team = %format!("{}/{}", t.org, t.slug), error = %e,
                        "could not fetch team members"
                    );
                    vec![]
                }
            };
            members.push(orochi_core::TeamMembers {
                org: t.org.clone(),
                slug: t.slug.clone(),
                logins,
            });
        }
        members.sort_by(|a, b| (&a.org, &a.slug).cmp(&(&b.org, &b.slug)));
        let mut teams = teams;
        teams.sort();
        let info = orochi_core::TeamInfo { teams, members };
        match self.store.set_forge_team_info(&rt.cfg.id, &info).await {
            Ok(true) => self.publish(Event::InboxChanged),
            Ok(false) => {}
            Err(e) => tracing::warn!(error = %e, "persist team info failed"),
        }
    }

    /// Write the forge's ETag cache to the store when it changed.
    async fn persist_etags(&self, rt: &ForgeRuntime, c: &mut Conn) {
        let Some(forge) = lock(&rt.client).clone() else {
            return;
        };
        let cached = forge.export_cache();
        let sig = etag_signature(&cached);
        if sig == c.etag_sig {
            return;
        }
        let rows: Vec<orochi_store::EtagRow> = cached
            .into_iter()
            .map(|r| orochi_store::EtagRow {
                url: r.url,
                etag: r.etag,
                body: r.body,
                next: r.next,
            })
            .collect();
        match self.store.replace_forge_etags(&rt.cfg.id, &rows).await {
            Ok(()) => c.etag_sig = sig,
            Err(e) => tracing::warn!(error = %e, "persist forge etags failed"),
        }
    }

    async fn apply_poll(
        self: &Arc<Self>,
        rt: &ForgeRuntime,
        me: &str,
        res: PollResult,
        suppress_notify: bool,
        announce_inbox: bool,
    ) -> ApiResult<()> {
        let forge_id = rt.cfg.id.clone();
        let mut removed = false;
        let mut res = res;
        let mut kept = Vec::new();
        let dropped_team_info = match res.dropped.is_empty() {
            true => None,
            false => self.store.forge_team_info(&forge_id).await?,
        };
        for pr in &res.dropped {
            let key = PrKey::new(&forge_id, &pr.owner, &pr.repo, pr.number);
            let Some(row) = self.store.find_pr(&key).await? else {
                continue;
            };
            let fresh = res.dropped_details.iter().find(|d| &d.pr == pr);
            // A teammate's review fulfils my team's request, which takes the PR out of
            // `review-requested:@me` although I may still want to follow it: keep it watched.
            // A request someone removed (no teammate reviewed) is a real drop.
            let prev: Option<PrDetail> = self
                .store
                .pr_details(Some(&key))
                .await?
                .into_values()
                .next()
                .and_then(|v| serde_json::from_value(v).ok());
            if let (Some(prev), Some(d)) = (prev.as_ref(), fresh) {
                if !d.repo_archived {
                    if let Some(team) = teammate_fulfilled(prev, d, me, dropped_team_info.as_ref())
                    {
                        tracing::info!(
                            forge = %forge_id, %pr, %team,
                            "a teammate's review fulfilled my team's request; watching the PR"
                        );
                        let until = now() + chrono::Duration::days(orochi_core::WATCH_DAYS);
                        self.store
                            .set_pr_watch(
                                &key,
                                Some(until),
                                Some(orochi_core::WatchReason::TeamReviewed),
                            )
                            .await?;
                        self.log_tracking(
                            &key,
                            "pr_watched",
                            &d.title,
                            serde_json::json!({"reason": "team_reviewed", "team": team, "until": until}),
                        )
                        .await;
                        kept.push(d.clone());
                        continue;
                    }
                }
            }
            // Keep it when a task is attached to it, updated to its last state (it is not
            // polled any more, so a stale "CI failed" would otherwise stay forever).
            if self.pr_has_task(&row).await {
                if let Some(d) = fresh {
                    kept.push(d.clone());
                }
                tracing::info!(forge = %forge_id, %pr, "dropped PR kept: a task uses it");
                continue;
            }
            tracing::info!(forge = %forge_id, %pr, "no search matches the PR any more; forgetting it");
            self.store.delete_pr(&key).await?;
            self.log_tracking(
                &key,
                "pr_dropped",
                &row.title,
                serde_json::json!({"reason": "no_search_match"}),
            )
            .await;
            removed = true;
        }
        res.updated.extend(kept);
        // The PR or its whole repo no longer exists: forget it, task or not (there is nothing
        // left to show or poll).
        for pr in &res.gone {
            let key = PrKey::new(&forge_id, &pr.owner, &pr.repo, pr.number);
            if let Some(row) = self.store.find_pr(&key).await? {
                self.store.delete_pr(&key).await?;
                self.log_tracking(
                    &key,
                    "pr_dropped",
                    &row.title,
                    serde_json::json!({"reason": "gone"}),
                )
                .await;
                removed = true;
            }
        }
        if res.updated.is_empty() {
            if removed {
                self.publish(Event::InboxChanged);
            }
            return Ok(());
        }
        let at = now();
        let mut by_pr: HashMap<orochi_forge::PrRef, Vec<ForgeEvent>> = HashMap::new();
        for ev in res.events {
            by_pr.entry(ev.pr().clone()).or_default().push(ev);
        }
        let hub = self.notifier();
        // PRs newly in the inbox are announced (once, on entry): compare before and after.
        let inbox_hub = hub
            .clone()
            .filter(|h| announce_inbox && !suppress_notify && h.wants(NotifyKind::NewInboxPr));
        let inbox_before: Option<HashSet<PrKey>> = match &inbox_hub {
            Some(_) => Some(
                self.store
                    .shown_inbox_pr_keys()
                    .await?
                    .into_iter()
                    .map(|(k, _)| k)
                    .collect(),
            ),
            None => None,
        };
        // PRs some other candidate already announced in this pass.
        let mut announced: HashSet<PrKey> = HashSet::new();
        let team_info = self.store.forge_team_info(&forge_id).await?;
        let my_teams = |owner: &str, requested: &[String]| {
            orochi_core::matching_teams(
                owner,
                requested,
                team_info.as_ref().map(|i| i.teams.as_slice()),
            )
        };
        for d in res
            .updated
            .iter()
            .filter(|d| !rt.cfg.is_excluded(&d.pr.owner))
        {
            let key = PrKey::new(&forge_id, &d.pr.owner, &d.pr.repo, d.pr.number);
            let prev = self.store.find_pr(&key).await?;
            let evs = by_pr.remove(&d.pr).unwrap_or_default();
            // A push to an approved PR may get its approvals dismissed a moment later ("dismiss
            // stale approvals"), and GitHub does not always hint or date that: look again.
            let pushed = evs
                .iter()
                .any(|e| matches!(e, ForgeEvent::PushedToPr { .. }));
            if pushed
                && prev
                    .as_ref()
                    .is_some_and(|p| p.review_state == ReviewDecision::Approved)
            {
                if let Some(rt) = self.forge_runtime(&forge_id) {
                    self.schedule_followup(&rt, d.pr.clone());
                }
            }
            let role = map_role(orochi_forge::my_role(d, me));
            let review_state = review_decision(d);
            let ci = ci_state(d);
            let review_requested = d
                .requested_reviewers
                .iter()
                .any(|r| r.eq_ignore_ascii_case(me));
            let attention = next_attention(
                prev.as_ref(),
                role,
                &evs,
                review_state,
                ci,
                review_requested,
                d.updated_at,
                at,
            );
            let pr = PullRequest {
                forge: forge_id.clone(),
                owner: d.pr.owner.clone(),
                repo: d.pr.repo.clone(),
                number: d.pr.number,
                title: d.title.clone(),
                author: d.author.clone(),
                my_role: role,
                state: map_state(d.state),
                draft: d.draft,
                review_state,
                ci_state: ci,
                review_requested,
                requested_teams: d.requested_teams.clone(),
                html_url: d.html_url.clone(),
                head_sha: d.head_sha.clone(),
                head_ref: d.head_ref.clone(),
                base_ref: d.base_ref.clone(),
                last_activity: d.updated_at,
                attention_since: attention,
                last_seen: prev.as_ref().and_then(|p| p.last_seen),
                snoozed_until: prev.as_ref().and_then(|p| p.snoozed_until),
                snooze_until_activity: prev.as_ref().is_some_and(|p| p.snooze_until_activity),
                watch_until: prev.as_ref().and_then(|p| p.watch_until),
                watch_reason: prev.as_ref().and_then(|p| p.watch_reason),
            };
            let detail = serde_json::to_value(d).map_err(ApiError::internal)?;
            self.store
                .upsert_pr_from_poll(
                    &PrRow {
                        pr: pr.clone(),
                        detail,
                    },
                    !evs.is_empty(),
                )
                .await?;
            // First sight (not the bulk first sync of a new forge): say why it is tracked.
            if prev.is_none() && !suppress_notify {
                self.log_tracking(
                    &key,
                    "pr_tracked",
                    &pr.title,
                    serde_json::json!({"author": pr.author, "role": role}),
                )
                .await;
            }
            if role == PrRole::Author && pr.state == PrState::Open {
                Box::pin(self.link_branch_tasks(&pr)).await;
            }
            let time_snoozed = prev
                .as_ref()
                .is_some_and(|p| !p.snooze_until_activity && p.snoozed(at));
            // A review newly requested from one of my teams (not personally): off by default.
            if !suppress_notify
                && !time_snoozed
                && !review_requested
                && role != PrRole::Author
                && pr.state == PrState::Open
                && !my_teams(&pr.owner, &pr.requested_teams).is_empty()
                && prev
                    .as_ref()
                    .is_none_or(|p| my_teams(&p.owner, &p.requested_teams).is_empty())
            {
                if let Some(hub) = &hub {
                    if hub.wants(NotifyKind::TeamReviewRequested) {
                        announced.insert(key.clone());
                    }
                    let c = Candidate {
                        kind: NotifyKind::TeamReviewRequested,
                        key: format!("trr:{key}"),
                        title: format!(
                            "Team review requested: {}/{}#{}",
                            key.owner, key.repo, key.number
                        ),
                        body: format!("{} by @{}", d.title, d.author),
                        link: Some(Link::Pr(key.clone())),
                    };
                    hub.submit(self.route_to_task(c).await);
                }
            }
            for ev in &evs {
                let v = serde_json::to_value(ev).map_err(ApiError::internal)?;
                let kind = v["type"].as_str().unwrap_or("event").to_string();
                self.store.append_forge_event(&key, &kind, &v).await?;
                tracing::info!(forge = %forge_id, pr = %key, %kind, "forge event");
                if !suppress_notify {
                    self.feed_rules(crate::rule_engine::ForgeNote {
                        key: key.clone(),
                        event: ev.clone(),
                        detail: d.clone(),
                        role,
                        me: me.to_string(),
                    });
                }
                if suppress_notify || time_snoozed {
                    continue;
                }
                // A conflict on my PR goes to its work session (built-in rule "resolve merge
                // conflicts"); don't also announce the PR as newly needing me.
                if matches!(ev, ForgeEvent::MergeConflict { .. })
                    && role == PrRole::Author
                    && self.event_wakes_session(&key, ev).await
                {
                    announced.insert(key.clone());
                    continue;
                }
                if let (Some(hub), Some(c)) = (&hub, candidates_for(ev, d, role, &key)) {
                    if hub.wants(c.kind) {
                        announced.insert(key.clone());
                    }
                    hub.submit(self.route_to_task(c).await);
                }
            }
        }
        if let (Some(hub), Some(before)) = (&inbox_hub, inbox_before) {
            self.announce_new_inbox_prs(hub, &forge_id, &res.updated, &before, &announced)
                .await?;
        }
        // Views after all writes, one round of context queries.
        let ctx = self.view_ctx().await?;
        for d in &res.updated {
            let key = PrKey::new(&forge_id, &d.pr.owner, &d.pr.repo, d.pr.number);
            if let Some(pr) = self.store.find_pr(&key).await? {
                self.publish(Event::PrUpdated { pr: ctx.view(pr) });
            }
            // The linked task's status derives from the PR ("approved").
            if let Ok(Some(tid)) = self.store.task_for_pr(&key).await {
                self.emit_task_updated_quiet(&tid).await;
            }
        }
        self.publish(Event::InboxChanged);
        Ok(())
    }

    /// Push `new_inbox_pr` for the PRs of this pass that entered the inbox (they were not in
    /// `before`) and that no other candidate announced. The inbox already leaves out drafts
    /// and snoozed PRs; muted authors and (unless that kind is on) team requests are skipped.
    async fn announce_new_inbox_prs(
        &self,
        hub: &crate::notify::NotifyHub,
        forge_id: &str,
        updated: &[PrDetail],
        before: &HashSet<PrKey>,
        announced: &HashSet<PrKey>,
    ) -> ApiResult<()> {
        let touched: HashMap<PrKey, &PrDetail> = updated
            .iter()
            .map(|d| {
                (
                    PrKey::new(forge_id, &d.pr.owner, &d.pr.repo, d.pr.number),
                    d,
                )
            })
            .collect();
        let entered: Vec<(PrKey, InboxGroup)> = self
            .store
            .shown_inbox_pr_keys()
            .await?
            .into_iter()
            .filter(|(k, _)| {
                touched.contains_key(k) && !before.contains(k) && !announced.contains(k)
            })
            .collect();
        if entered.is_empty() {
            return Ok(());
        }
        let people = self.store.people_tags().await?;
        for (key, group) in entered {
            let Some(d) = touched.get(&key) else { continue };
            let muted = people
                .get(&d.author.to_ascii_lowercase())
                .is_some_and(|t| t.contains(&orochi_core::PersonTag::Mute));
            if muted || d.draft {
                continue;
            }
            if group == InboxGroup::TeamReviewRequests
                && !hub.wants(NotifyKind::TeamReviewRequested)
            {
                continue;
            }
            let why = match group {
                InboxGroup::MyPrs => "Your PR needs you",
                InboxGroup::ReviewRequests => "Review requested",
                InboxGroup::TeamReviewRequests => "Team review requested",
                _ => "New in your inbox",
            };
            let c = Candidate {
                kind: NotifyKind::NewInboxPr,
                key: format!("inbox:{key}"),
                title: format!("{why}: {}/{}#{}", key.owner, key.repo, key.number),
                body: format!("{} by @{}", d.title, d.author),
                link: Some(Link::Pr(key.clone())),
            };
            hub.submit(self.route_to_task(c).await);
        }
        Ok(())
    }

    pub(crate) async fn view_ctx(&self) -> ApiResult<ViewCtx> {
        self.view_ctx_for(None).await
    }

    /// `only`: load stored details for just this PR (single-PR views).
    pub(crate) async fn view_ctx_for(&self, only: Option<&PrKey>) -> ApiResult<ViewCtx> {
        let mes = self
            .forge_runtimes()
            .iter()
            .filter_map(|f| f.status().me.map(|m| (f.cfg.id.clone(), m)))
            .collect();
        let details = self
            .store
            .pr_details(only)
            .await?
            .into_iter()
            .filter_map(|(k, v)| serde_json::from_value::<PrDetail>(v).ok().map(|d| (k, d)))
            .collect();
        let hosts = self
            .forge_runtimes()
            .iter()
            .map(|f| (f.cfg.id.clone(), f.cfg.host.clone()))
            .collect();
        // Done and archived tasks stay linked: a merged PR is still that task's PR (its header
        // link, PR tab and "open on forge"), and a PR with a task is kept when it drops out of
        // the searches.
        let tasks = self
            .store
            .list_tasks(&orochi_store::TaskFilter {
                archived: orochi_store::ArchivedFilter::All,
                ..Default::default()
            })
            .await?
            .into_iter()
            .filter(|t| t.pr_number.is_some())
            .collect();
        Ok(ViewCtx {
            people: self.store.people_tags().await?,
            repos: self.store.list_repos().await?,
            hosts,
            tasks,
            mes,
            details,
            teams: self.store.all_forge_team_info().await?,
        })
    }

    pub async fn pr_views(&self, prs: Vec<PullRequest>) -> ApiResult<Vec<PrView>> {
        let ctx = self.view_ctx().await?;
        Ok(prs.into_iter().map(|p| ctx.view(p)).collect())
    }

    /// Tasks (any state, best first) that work on the PR's head branch: those in the PR's repo
    /// (`base`, when registered), then those in the registered fork it was opened from.
    pub(crate) async fn branch_tasks(
        &self,
        pr: &PullRequest,
        base: Option<&orochi_core::RepoId>,
    ) -> ApiResult<Vec<orochi_core::Task>> {
        let mut out = match base {
            Some(id) => self.branch_tasks_in(pr, id).await?,
            None => vec![],
        };
        if let Some(id) = self.head_repo_id(pr).await.filter(|id| Some(id) != base) {
            out.extend(self.branch_tasks_in(pr, &id).await?);
        }
        Ok(out)
    }

    /// The registered repo the PR's head branch is in.
    async fn head_repo_id(&self, pr: &PullRequest) -> Option<orochi_core::RepoId> {
        let row = self.store.get_pr_row(&pr.key()).await.ok()?;
        let (owner, name) = row.detail["head_repo"].as_str()?.split_once('/')?;
        let host = self.forge_runtime(&pr.forge).map(|rt| rt.cfg.host.clone());
        let repos: Vec<Repo> = self
            .store
            .list_repos()
            .await
            .ok()?
            .into_iter()
            .filter(|r| r.forge_id.as_ref().is_none_or(|f| *f == pr.forge))
            .collect();
        repo_for(&repos, host.as_deref(), owner, name)
    }

    /// [`Self::branch_tasks`] in one repo: not archived before archived, open before done, newest
    /// first. Review/triage tasks excluded.
    async fn branch_tasks_in(
        &self,
        pr: &PullRequest,
        repo_id: &orochi_core::RepoId,
    ) -> ApiResult<Vec<orochi_core::Task>> {
        if pr.head_ref.is_empty() {
            return Ok(vec![]);
        }
        let all = self
            .store
            .list_tasks(&orochi_store::TaskFilter {
                archived: orochi_store::ArchivedFilter::All,
                repo_id: Some(repo_id.clone()),
                ..Default::default()
            })
            .await?;
        let repo = self.store.get_repo(repo_id).await?;
        let own = repo.full_name.as_deref();
        let full = pr.key().full_repo();
        let links = |t: &orochi_core::Task| t.pr().map(|l| l.is(own, &full, pr.number));
        let is_work = |t: &orochi_core::Task| {
            !matches!(
                t.kind,
                orochi_core::TaskKind::Review | orochi_core::TaskKind::Triage
            ) && links(t) != Some(false)
        };
        // A fork chooses its branch name: the name alone does not make its PR a task's. A PR of
        // another repo is here because its head branch is in this one.
        let named = if own.is_some_and(|o| o.eq_ignore_ascii_case(&full)) {
            let branch = format!("refs/heads/{}", pr.head_ref);
            self.may_link_by_name(&repo, pr.number, &pr.head_sha, Some(&branch))
                .await
        } else {
            true
        };
        let mut tasks: Vec<_> = all
            .iter()
            .filter(|t| {
                is_work(t)
                    && t.branch.as_deref() == Some(pr.head_ref.as_str())
                    && (named || links(t) == Some(true))
            })
            .cloned()
            .collect();
        // The agent may have switched branches since the task was created: the worktree's
        // current branch is what counts.
        if tasks.is_empty() && named {
            if let BranchHolder::Task(id) = self.branch_holder(repo_id, &pr.head_ref).await {
                if let Some(t) = all.iter().find(|t| t.id == id && is_work(t)) {
                    tasks.push(t.clone());
                }
            }
        }
        // Or pushed it under another name (`git push origin HEAD:other`): the task whose
        // worktree has the PR's head commit checked out.
        if tasks.is_empty() && pr.state == PrState::Open && !pr.head_sha.is_empty() {
            if let Some(id) = self.commit_holder(repo_id, &pr.head_sha).await {
                if let Some(t) = all.iter().find(|t| t.id == id && is_work(t)) {
                    tasks.push(t.clone());
                }
            }
        }
        tasks.sort_by_key(|t| {
            (
                t.archived_at.is_some(),
                t.done_at.is_some(),
                std::cmp::Reverse(t.created_at),
            )
        });
        Ok(tasks)
    }

    /// The task whose leased slot has commit `sha` checked out (one `worktree list`).
    async fn commit_holder(
        &self,
        repo_id: &orochi_core::RepoId,
        sha: &str,
    ) -> Option<orochi_core::TaskId> {
        let repo = self.store.get_repo(repo_id).await.ok()?;
        let heads = orochi_git::worktree_heads(&repo.bare_path).await.ok()?;
        let canon =
            |p: &std::path::Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let slots = self.store.list_slots(repo_id).await.ok()?;
        heads
            .into_iter()
            .filter(|(_, h)| h == sha)
            .find_map(|(path, _)| {
                let c = canon(&path);
                slots
                    .iter()
                    .find(|s| canon(&s.path) == c)
                    .and_then(|s| s.leased_task.clone())
            })
    }

    /// Who has `branch` checked out in one of the repo's worktrees (one `worktree list`).
    pub(crate) async fn branch_holder(
        &self,
        repo_id: &orochi_core::RepoId,
        branch: &str,
    ) -> BranchHolder {
        let Ok(repo) = self.store.get_repo(repo_id).await else {
            return BranchHolder::Nobody;
        };
        let Ok(worktrees) = orochi_git::checked_out_branches(&repo.bare_path).await else {
            return BranchHolder::Nobody;
        };
        let canon =
            |p: &std::path::Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let slots = self.store.list_slots(repo_id).await.unwrap_or_default();
        let mut other = None;
        for (path, b) in worktrees.into_iter().filter(|(_, b)| b == branch) {
            let _ = b;
            let c = canon(&path);
            match slots.iter().find(|s| canon(&s.path) == c) {
                Some(s) if s.leased_task.is_some() => {
                    if let Some(id) = s.leased_task.clone() {
                        return BranchHolder::Task(id);
                    }
                }
                _ => other = other.or(Some(path)),
            }
        }
        match other {
            Some(p) => BranchHolder::Other(p),
            None => BranchHolder::Nobody,
        }
    }

    /// My PR's head branch equals a task's branch (the agent opened the PR itself): record the
    /// PR number on that task so the UI and rules agree.
    /// Whether any task is linked to this PR (by number or by head branch).
    pub(crate) async fn pr_has_task(&self, pr: &PullRequest) -> bool {
        let Ok(view) = self.pr_view(pr.clone()).await else {
            return false;
        };
        if !view.task_ids.is_empty() {
            return true;
        }
        // A PR some task checked out: whose code that was is judged from it.
        if let Some(repo_id) = &view.repo_id {
            if self
                .store
                .pr_is_a_checkout(repo_id, pr.number)
                .await
                .unwrap_or(true)
            {
                return true;
            }
        }
        // A PR some task worked on before switching to another branch.
        if self
            .store
            .pr_touched_by_task(&pr.key())
            .await
            .unwrap_or(true)
        {
            return true;
        }
        match self.branch_tasks(pr, view.repo_id.as_ref()).await {
            Ok(t) => !t.is_empty(),
            Err(_) => true,
        }
    }

    async fn link_branch_tasks(self: &Arc<Self>, pr: &PullRequest) {
        let Ok(view) = self.pr_view(pr.clone()).await else {
            return;
        };
        let Ok(tasks) = self.branch_tasks(pr, view.repo_id.as_ref()).await else {
            return;
        };
        for t in tasks.into_iter().filter(|t| t.pr_number.is_none()) {
            let Ok(repo) = self.store.get_repo(&t.repo_id).await else {
                continue;
            };
            let link = crate::branches::link_to(&repo, pr);
            let patch = orochi_store::TaskPatch {
                pr: Some(Some(link.clone())),
                ..Default::default()
            };
            match self.store.update_task(&t.id, &patch).await {
                Ok(_) => {
                    if let Err(e) = self
                        .store
                        .record_task_branch(&t.id, &pr.head_ref, Some(&link), &now())
                        .await
                    {
                        tracing::warn!(task = %t.id, error = %e, "recording the task branch failed");
                    }
                    // The PR now exists: the task status turns "ready for PR" into "in review".
                    self.emit_task_updated_quiet(&t.id).await;
                    self.enforce_trust(&t.id).await;
                }
                Err(e) => tracing::warn!(task = %t.id, error = %e, "linking task to PR failed"),
            }
        }
    }

    pub async fn pr_view(&self, pr: PullRequest) -> ApiResult<PrView> {
        let ctx = self.view_ctx_for(Some(&pr.key())).await?;
        Ok(ctx.view(pr))
    }

    /// Publish `pr_updated` + `inbox_changed` for a PR whose user-owned state changed.
    pub async fn emit_pr_changed(&self, pr: PullRequest) -> ApiResult<PrView> {
        let view = self.pr_view(pr).await?;
        self.publish(Event::PrUpdated { pr: view.clone() });
        self.publish(Event::InboxChanged);
        Ok(view)
    }

    /// Re-emit `pr_updated` for every open PR by `login` (its tags changed).
    pub async fn refresh_author_prs(&self, login: &str) {
        let prs = match self.store.list_prs(&Default::default()).await {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(error = %e, "list prs failed");
                return;
            }
        };
        let mine: Vec<_> = prs
            .into_iter()
            .filter(|p| p.author.eq_ignore_ascii_case(login))
            .collect();
        if let Ok(views) = self.pr_views(mine).await {
            for pr in views {
                self.publish(Event::PrUpdated { pr });
            }
        }
        self.publish(Event::InboxChanged);
    }
}

/// First message of a task opened for a PR ([`AppState::open_pr_task`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrTaskPrompt {
    /// The `[pr_commands]` one-liner for the kind: `review` for review tasks, `respond` for
    /// work tasks, with the PR URL.
    Default,
    /// This text, sent as is (empty = [`PrTaskPrompt::Default`]).
    Text(String),
    /// No first message: the session starts and waits for the user's.
    Blank,
}

/// Who has a branch checked out in a repo's worktrees.
pub(crate) enum BranchHolder {
    Nobody,
    /// A slot leased to this orochi task.
    Task(orochi_core::TaskId),
    /// A worktree no orochi task owns (plain `claude` session, ad-hoc worktree).
    Other(std::path::PathBuf),
}

impl AppState {
    /// Create a task linked to a mirrored PR and check out its head (`POST /api/prs/.../task`).
    pub async fn open_pr_task(
        self: &Arc<Self>,
        key: &PrKey,
        kind: orochi_core::TaskKind,
        prompt: PrTaskPrompt,
    ) -> ApiResult<orochi_core::event::TaskView> {
        self.open_pr_task_with_mode(key, kind, prompt, None, &|_| Ok(()))
            .await
    }

    /// [`Self::open_pr_task`] with a permission mode stored on the task (`None`: the config's).
    /// `check` may refuse the first message, whether it was given or is the configured default.
    pub async fn open_pr_task_with_mode(
        self: &Arc<Self>,
        key: &PrKey,
        kind: orochi_core::TaskKind,
        prompt: PrTaskPrompt,
        permission_mode: Option<String>,
        check: &(dyn Fn(&str) -> ApiResult<()> + Send + Sync),
    ) -> ApiResult<orochi_core::event::TaskView> {
        let row = self.store.get_pr_row(key).await?;
        let view = self.pr_view(row.pr.clone()).await?;
        let repo_id = view.repo_id.clone().ok_or_else(|| {
            ApiError::Conflict(format!(
                "no registered repo for {}/{}; add it with POST /api/repos first",
                key.owner, key.repo
            ))
        })?;
        let existing = self
            .store
            .list_tasks(&orochi_store::TaskFilter::default())
            .await?
            .into_iter()
            .find(|t| view.task_ids.contains(&t.id) && t.kind == kind);
        if let Some(t) = existing {
            return Err(ApiError::Conflict(format!(
                "task {} is already open for {key}",
                t.id
            )));
        }
        let pr = &row.pr;
        let name = format!("{}/{}#{}", key.owner, key.repo, key.number);
        let url = &pr.html_url;
        let title = match kind {
            orochi_core::TaskKind::Review | orochi_core::TaskKind::Triage => {
                format!("Review {name}: {}", pr.title)
            }
            _ => format!("PR {name}: {}", pr.title),
        };
        // Prompts are static: nothing from the forge (title, body, threads) is spliced in; the
        // agent reads it with `gh` (see `rules::agent_prompt`). The defaults are the
        // `[pr_commands]` one-liners (`Review this PR: <url>`).
        let blank = matches!(prompt, PrTaskPrompt::Blank);
        let first = match prompt {
            PrTaskPrompt::Text(p) if !p.trim().is_empty() => p,
            PrTaskPrompt::Blank => String::new(),
            PrTaskPrompt::Text(_) | PrTaskPrompt::Default => {
                let cmds = self.config().pr_commands.clone();
                let (what, cmd) = match kind {
                    orochi_core::TaskKind::Review | orochi_core::TaskKind::Triage => {
                        ("review", cmds.review)
                    }
                    _ => ("respond", cmds.respond),
                };
                let cmd = match cmd.trim() {
                    "" if what == "review" => orochi_core::config::DEFAULT_REVIEW.to_string(),
                    "" => orochi_core::config::PrCommandsConfig::default().respond,
                    _ => cmd,
                };
                crate::rules::check_static_prompt(&cmd)
                    .map_err(|e| ApiError::BadRequest(format!("[pr_commands] {what}: {e}")))?;
                crate::rules::agent_prompt(&cmd, url)
            }
        };
        check(&first)?;
        // A review of a PR one of our work tasks wrote gets what the user asked for and decided
        // there (`review_context`): local text, nothing from the forge. A slash command's
        // arguments are left alone, so a review skill still gets just the PR.
        let first = match kind {
            orochi_core::TaskKind::Review | orochi_core::TaskKind::Triage
                if !blank && !crate::rules::is_slash_command(&first) =>
            {
                match self.review_context(pr, &repo_id).await {
                    Some(ctx) => format!("{}\n\n{ctx}", first.trim_end()),
                    None => first,
                }
            }
            _ => first,
        };
        let req = crate::CreateTask {
            repo_id,
            title: Some(title),
            prompt: first,
            attachments: Vec::new(),
            kind: Some(kind),
            pr_number: Some(key.number),
            harness: None,
            settings: crate::TaskSettingsInput {
                permission_mode,
                ..Default::default()
            },
            worktree: true,
        };
        let task = if blank {
            self.create_task_blank(req).await?
        } else {
            self.create_task(req).await?
        };
        self.audit(
            "pr_task_opened",
            Some(task.task.id.as_str()),
            serde_json::json!({"pr": key.to_string(), "forge": key.forge, "kind": kind}),
        )
        .await;
        // The PR now lists the task.
        if let Ok(pr) = self.store.get_pr(key).await {
            let _ = self.emit_pr_changed(pr).await;
        }
        Ok(task)
    }
}

impl AppState {
    /// Record why orochi started or stopped tracking a PR in the forge event log (kinds
    /// `pr_tracked`, `pr_watched`, `pr_unwatched`, `pr_dropped`). The title is stored with the
    /// event, so the feed can still name a PR that is no longer mirrored.
    pub(crate) async fn log_tracking(
        &self,
        key: &PrKey,
        kind: &str,
        title: &str,
        extra: serde_json::Value,
    ) {
        let mut v = serde_json::json!({"type": kind, "title": title});
        if let (Some(o), serde_json::Value::Object(x)) = (v.as_object_mut(), extra) {
            o.extend(x);
        }
        tracing::info!(forge = %key.forge, pr = %key, %kind, event = %v, "tracking");
        if let Err(e) = self.store.append_forge_event(key, kind, &v).await {
            tracing::warn!(pr = %key, error = %e, "record tracking event failed");
        }
    }
}

/// The team of mine whose review request on `prev` is gone from `now` because someone on it
/// (not the author, not me) reviewed in between. Without a known roster (a team over the size
/// cap, or memberships unreadable) any such new review counts.
pub(crate) fn teammate_fulfilled(
    prev: &PrDetail,
    now: &PrDetail,
    me: &str,
    info: Option<&orochi_core::TeamInfo>,
) -> Option<String> {
    let mine = info.map(|i| i.teams.as_slice());
    let before = orochi_core::matching_teams(&prev.pr.owner, &prev.requested_teams, mine);
    let still = orochi_core::matching_teams(&now.pr.owner, &now.requested_teams, mine);
    let seen: HashSet<u64> = prev.reviews.iter().map(|r| r.id).collect();
    let reviewers: Vec<String> = now
        .reviews
        .iter()
        .filter(|r| {
            !seen.contains(&r.id)
                && !r.author.eq_ignore_ascii_case(&now.author)
                && !r.author.eq_ignore_ascii_case(me)
        })
        .map(|r| r.author.to_ascii_lowercase())
        .collect();
    if reviewers.is_empty() {
        return None;
    }
    before
        .into_iter()
        .filter(|t| !still.iter().any(|s| s.eq_ignore_ascii_case(t)))
        .find(|team| {
            let roster = info.and_then(|i| {
                i.members.iter().find(|m| {
                    m.org.eq_ignore_ascii_case(&now.pr.owner) && m.slug.eq_ignore_ascii_case(team)
                })
            });
            match roster {
                Some(m) if !m.logins.is_empty() => reviewers.iter().any(|r| m.logins.contains(r)),
                _ => true,
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as CD;
    use orochi_forge::{PrRef, Review};

    fn at() -> Timestamp {
        Utc::now()
    }

    fn ev_review(state: ReviewState) -> ForgeEvent {
        ForgeEvent::ReviewSubmitted {
            pr: PrRef::new("o", "r", 1),
            state,
            author: "bob".into(),
            review_id: 1,
        }
    }

    #[test]
    fn review_decision_rules() {
        let mut d = PrDetail::default();
        assert_eq!(review_decision(&d), ReviewDecision::None);
        let rv = |id, who: &str, st| Review {
            id,
            author: who.into(),
            state: st,
            ..Default::default()
        };
        d.reviews = vec![
            rv(1, "bob", ReviewState::ChangesRequested),
            rv(2, "carol", ReviewState::Approved),
        ];
        assert_eq!(review_decision(&d), ReviewDecision::ChangesRequested);
        // Bob later approves: approved overall.
        d.reviews.push(rv(3, "Bob", ReviewState::Approved));
        assert_eq!(review_decision(&d), ReviewDecision::Approved);
        // A later plain comment does not change his decision; dismissal clears it.
        d.reviews.push(rv(4, "bob", ReviewState::Commented));
        assert_eq!(review_decision(&d), ReviewDecision::Approved);
        d.reviews = vec![
            rv(1, "bob", ReviewState::ChangesRequested),
            rv(2, "bob", ReviewState::Dismissed),
        ];
        assert_eq!(review_decision(&d), ReviewDecision::None);
    }

    #[test]
    fn attention_rules() {
        let now = at();
        let old = now - CD::hours(3);
        // First sight: review request gets the forge time; plain watching gets nothing.
        assert_eq!(
            next_attention(
                None,
                PrRole::Reviewer,
                &[],
                ReviewDecision::None,
                CiState::None,
                true,
                old,
                now
            ),
            Some(old)
        );
        assert_eq!(
            next_attention(
                None,
                PrRole::Watching,
                &[],
                ReviewDecision::None,
                CiState::None,
                false,
                old,
                now
            ),
            None
        );
        // First sight of my PR with changes requested or failed CI.
        assert_eq!(
            next_attention(
                None,
                PrRole::Author,
                &[],
                ReviewDecision::ChangesRequested,
                CiState::None,
                false,
                old,
                now
            ),
            Some(old)
        );
        assert_eq!(
            next_attention(
                None,
                PrRole::Author,
                &[],
                ReviewDecision::None,
                CiState::Failure,
                false,
                old,
                now
            ),
            Some(old)
        );
        // Events on my PR: reviews/comments bump, CI success and my own pushes do not.
        let none = next_attention(
            None,
            PrRole::Author,
            &[],
            ReviewDecision::None,
            CiState::None,
            false,
            old,
            now,
        );
        assert_eq!(none, None);
        let ev = ev_review(ReviewState::Approved);
        assert_eq!(
            next_attention(
                None,
                PrRole::Author,
                std::slice::from_ref(&ev),
                ReviewDecision::Approved,
                CiState::None,
                false,
                old,
                now
            ),
            Some(now)
        );
        let ok = ForgeEvent::ChecksCompleted {
            pr: PrRef::new("o", "r", 1),
            conclusion: ChecksConclusion::Success,
            head_sha: "x".into(),
        };
        assert_eq!(
            next_attention(
                None,
                PrRole::Author,
                &[ok],
                ReviewDecision::None,
                CiState::Success,
                false,
                old,
                now
            ),
            None
        );
        let push = ForgeEvent::PushedToPr {
            pr: PrRef::new("o", "r", 1),
            head_sha: "y".into(),
        };
        assert_eq!(
            next_attention(
                None,
                PrRole::Author,
                std::slice::from_ref(&push),
                ReviewDecision::None,
                CiState::None,
                false,
                old,
                now
            ),
            None
        );
        assert_eq!(
            next_attention(
                None,
                PrRole::Reviewer,
                &[push],
                ReviewDecision::None,
                CiState::None,
                false,
                old,
                now
            ),
            Some(now)
        );
    }

    #[test]
    fn graphql_derivation() {
        assert_eq!(
            derive_graphql("https://ghe.example.com/api/v3/"),
            "https://ghe.example.com/api/graphql"
        );
        assert_eq!(
            derive_graphql("http://localhost:1/x"),
            "http://localhost:1/x/graphql"
        );
    }

    #[test]
    fn repo_matching_prefers_forge_host() {
        let mk = |id: &str, url: &str| Repo {
            id: id.into(),
            name: "w".into(),
            full_name: Some("Acme/w".into()),
            root_path: "/r".into(),
            bare_path: "/r/.bare".into(),
            remote_url: url.into(),
            default_branch: "main".into(),
            forge_id: None,
            pool_size: 1,
            created_at: now(),
            clone: None,
        };
        let repos = vec![
            mk("ghe", "git@ghe.example.com:Acme/w.git"),
            mk("com", "git@github.com:Acme/w.git"),
        ];
        assert_eq!(
            repo_for(&repos, Some("github.com"), "acme", "W"),
            Some("com".into())
        );
        assert_eq!(
            repo_for(&repos, Some("ghe.example.com"), "acme", "w"),
            Some("ghe".into())
        );
        assert_eq!(repo_for(&repos, None, "acme", "w"), Some("ghe".into()));
        assert_eq!(repo_for(&repos, None, "other", "w"), None);
    }
}
