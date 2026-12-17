//! M3 wire types for the PR mirror, inbox groups and forge status (docs/api-m3.md).

use crate::ids::{RepoId, TaskId};
use crate::model::PersonTag;
use crate::Timestamp;
use serde::{Deserialize, Serialize};

/// My relationship to a PR.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrRole {
    Author,
    Reviewer,
    Mentioned,
    Watching,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrState {
    #[default]
    Open,
    Closed,
    Merged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDecision {
    #[default]
    None,
    Approved,
    ChangesRequested,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CiState {
    #[default]
    None,
    Pending,
    Success,
    Failure,
}

/// Inbox groups, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxGroup {
    AgentNeedsMe,
    MyPrs,
    ReviewRequests,
    /// A review requested from one of my teams (not me personally).
    TeamReviewRequests,
    Watching,
}

/// Identity of a PR in the mirror.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PrKey {
    pub forge: String,
    pub owner: String,
    pub repo: String,
    pub number: u64,
}

impl PrKey {
    pub fn new(
        forge: impl Into<String>,
        owner: impl Into<String>,
        repo: impl Into<String>,
        number: u64,
    ) -> Self {
        Self {
            forge: forge.into(),
            owner: owner.into(),
            repo: repo.into(),
            number,
        }
    }

    /// `owner/repo`.
    pub fn full_repo(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }
}

impl std::fmt::Display for PrKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}#{}", self.owner, self.repo, self.number)
    }
}

/// The persisted summary of a mirrored PR.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PullRequest {
    pub forge: String,
    pub owner: String,
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub author: String,
    pub my_role: PrRole,
    pub state: PrState,
    pub draft: bool,
    pub review_state: ReviewDecision,
    pub ci_state: CiState,
    /// A review is requested of me personally.
    pub review_requested: bool,
    /// Slugs of the teams a review is requested from (as the forge reports them; the owning org
    /// is the PR's `owner`). Not narrowed to my teams: see [`matching_team`].
    #[serde(default)]
    pub requested_teams: Vec<String>,
    pub html_url: String,
    pub head_sha: String,
    pub head_ref: String,
    pub base_ref: String,
    /// Forge `updated_at`.
    pub last_activity: Timestamp,
    /// When something needing me last happened (see docs/api-m3.md).
    pub attention_since: Option<Timestamp>,
    pub last_seen: Option<Timestamp>,
    pub snoozed_until: Option<Timestamp>,
    pub snooze_until_activity: bool,
    /// Kept and polled until this time even when no search matches it (see [`WatchReason`]).
    /// A PR past it is treated like any other again. Not set by polls.
    #[serde(default)]
    pub watch_until: Option<Timestamp>,
    #[serde(default)]
    pub watch_reason: Option<WatchReason>,
}

/// Why a PR is watched (kept although no search matches it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchReason {
    /// I asked for it (`POST /api/prs/watch`).
    Manual,
    /// My team's review request was fulfilled by a teammate's review, which takes the PR out of
    /// `review-requested:@me`.
    TeamReviewed,
}

/// How long a watch lasts (manual or after a teammate's review).
pub const WATCH_DAYS: i64 = 30;

impl PullRequest {
    /// Is a watch keeping this PR at `at`?
    pub fn watched(&self, at: Timestamp) -> bool {
        self.watch_until.is_some_and(|u| u > at)
    }
}

/// A PR reference typed or pasted by me: `https://<host>/<owner>/<repo>/pull/<n>` (anything
/// after the number, like `/files` or `#discussion`, is ignored) or `<owner>/<repo>#<n>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrLink {
    /// `None` for the `owner/repo#n` form.
    pub host: Option<String>,
    pub owner: String,
    pub repo: String,
    pub number: u64,
}

pub fn parse_pr_link(s: &str) -> Option<PrLink> {
    let s = s.trim();
    let ok = |p: &str| {
        !p.is_empty()
            && p.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if let Some(rest) = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
    {
        let mut parts = rest.split('/');
        let host = parts.next()?;
        let owner = parts.next()?;
        let repo = parts.next()?;
        if parts.next()? != "pull" {
            return None;
        }
        let num = parts.next()?;
        let num = num.split(['#', '?']).next()?;
        let number = num.parse().ok().filter(|n| *n > 0)?;
        return (ok(host) && ok(owner) && ok(repo)).then(|| PrLink {
            host: Some(host.to_ascii_lowercase()),
            owner: owner.into(),
            repo: repo.into(),
            number,
        });
    }
    let (full, num) = s.rsplit_once('#')?;
    let (owner, repo) = full.split_once('/')?;
    let number = num.parse().ok().filter(|n| *n > 0)?;
    (ok(owner) && ok(repo)).then(|| PrLink {
        host: None,
        owner: owner.into(),
        repo: repo.into(),
        number,
    })
}

/// Is a snooze (time and/or until-activity) currently hiding the item?
pub fn snooze_active(until: Option<Timestamp>, until_activity: bool, at: Timestamp) -> bool {
    if until_activity {
        until.is_none_or(|u| u > at)
    } else {
        until.is_some_and(|u| u > at)
    }
}

/// A team I belong to on a forge (`GET /user/teams`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TeamRef {
    /// Org login (the owner of the repos the team can be requested on).
    pub org: String,
    pub slug: String,
}

/// One of my teams and its members, as listed by `GET /api/teams`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamView {
    /// Forge id (`[[forge]] id`).
    pub forge: String,
    pub org: String,
    pub slug: String,
    /// Lowercased logins (excluding me); empty when unknown or over the size cap.
    pub members: Vec<String>,
}

/// The members of one of my teams.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamMembers {
    pub org: String,
    pub slug: String,
    /// Lowercased logins (excluding me). Empty for a team over the size cap or unreadable.
    pub logins: Vec<String>,
}

/// My team memberships on a forge and, per team, who else is in it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamInfo {
    pub teams: Vec<TeamRef>,
    /// Per-team members. Absent in the pre-per-team stored shape (parses as empty until the next
    /// refresh rewrites it).
    #[serde(default)]
    pub members: Vec<TeamMembers>,
}

impl TeamInfo {
    /// Is `author` a member of one of the `requested` teams of `owner` that I am also in?
    pub fn author_in_requested_team(
        &self,
        owner: &str,
        requested: &[String],
        author: &str,
    ) -> bool {
        let author = author.to_ascii_lowercase();
        requested.iter().any(|t| {
            let t = t.trim();
            let (org, slug) = t.split_once('/').unwrap_or((owner, t));
            let mine = self
                .teams
                .iter()
                .any(|m| m.org.eq_ignore_ascii_case(org) && m.slug.eq_ignore_ascii_case(slug));
            mine && self.members.iter().any(|m| {
                m.org.eq_ignore_ascii_case(org)
                    && m.slug.eq_ignore_ascii_case(slug)
                    && m.logins.contains(&author)
            })
        })
    }
}

/// The requested teams that are mine, sorted by slug (case-insensitive). `requested` entries
/// are team slugs of the PR's `owner` org; an `org/slug` entry is accepted too. `mine = None`
/// means the membership list is unknown: every requested team counts as mine.
pub fn matching_teams(owner: &str, requested: &[String], mine: Option<&[TeamRef]>) -> Vec<String> {
    let mut out: Vec<String> = requested
        .iter()
        .filter_map(|t| {
            let t = t.trim();
            let (org, slug) = t.split_once('/').unwrap_or((owner, t));
            if slug.is_empty() {
                return None;
            }
            let is_mine = mine.is_none_or(|m| {
                m.iter()
                    .any(|t| t.org.eq_ignore_ascii_case(org) && t.slug.eq_ignore_ascii_case(slug))
            });
            is_mine.then(|| slug.to_string())
        })
        .collect();
    out.sort_by_key(|s| s.to_ascii_lowercase());
    out.dedup();
    out
}

/// Sort rank of an author: `priority` first, then `watch`, then everyone else.
pub fn author_rank(tags: &[PersonTag]) -> u8 {
    if tags.contains(&PersonTag::Priority) {
        0
    } else if tags.contains(&PersonTag::Watch) {
        1
    } else {
        2
    }
}

impl PullRequest {
    pub fn key(&self) -> PrKey {
        PrKey::new(&self.forge, &self.owner, &self.repo, self.number)
    }

    /// Never opened, or forge activity since the last time I opened it.
    pub fn unseen(&self) -> bool {
        self.last_seen.is_none_or(|s| s < self.last_activity)
    }

    /// `attention_since` is set and I have not opened the PR since.
    pub fn attention_unseen(&self) -> bool {
        self.attention_since
            .is_some_and(|a| self.last_seen.is_none_or(|s| s < a))
    }

    pub fn snoozed(&self, at: Timestamp) -> bool {
        snooze_active(self.snoozed_until, self.snooze_until_activity, at)
    }

    /// Why my own open PR (draft or not) needs me, most urgent first (the inbox `reason` of a
    /// `my_prs` item; draft items are flagged and hidden by clients unless asked for): `conflicts` (see [`pr_has_conflicts`]), `ci_failed`, `changes_requested`,
    /// `approved` (ready to merge). `None` when it is just waiting on review, or not mine.
    pub fn author_attention(&self, conflicts: bool) -> Option<&'static str> {
        if self.my_role != PrRole::Author || self.state != PrState::Open {
            return None;
        }
        if conflicts {
            Some("conflicts")
        } else if self.ci_state == CiState::Failure {
            Some("ci_failed")
        } else if self.review_state == ReviewDecision::ChangesRequested {
            Some("changes_requested")
        } else if self.review_state == ReviewDecision::Approved {
            Some("approved")
        } else {
            None
        }
    }

    /// The inbox group this PR belongs to right now (ignoring snooze), given the author's tags.
    pub fn group(&self, author_tags: &[PersonTag]) -> Option<InboxGroup> {
        if self.state != PrState::Open {
            return None;
        }
        if self.my_role == PrRole::Author {
            return self.attention_unseen().then_some(InboxGroup::MyPrs);
        }
        if self.review_requested {
            return Some(InboxGroup::ReviewRequests);
        }
        // A personal request wins over a team request. Whether the team is one of mine is
        // decided by the caller with [`matching_team`] (it needs the membership list).
        if !self.requested_teams.is_empty() {
            return Some(InboxGroup::TeamReviewRequests);
        }
        let watched =
            author_tags.contains(&PersonTag::Watch) && !author_tags.contains(&PersonTag::Mute);
        (watched && self.unseen()).then_some(InboxGroup::Watching)
    }

    /// Why a PR inbox item exists (for `InboxItem.reason`).
    pub fn reason(&self, group: InboxGroup) -> &'static str {
        match group {
            InboxGroup::MyPrs => {
                if self.review_state == ReviewDecision::ChangesRequested {
                    "changes_requested"
                } else if self.ci_state == CiState::Failure {
                    "ci_failed"
                } else if self.review_state == ReviewDecision::Approved {
                    "approved"
                } else {
                    "activity"
                }
            }
            InboxGroup::ReviewRequests => "review_requested",
            InboxGroup::TeamReviewRequests => "team_review_requested",
            InboxGroup::Watching => "new_activity",
            _ => "activity",
        }
    }
}

/// Whether GitHub reports the PR as conflicting with its base: `mergeable` false or
/// `mergeable_state` "dirty". The one rule behind the PR view's `conflicts` reason and the task
/// status `ship_state: conflicts`.
pub fn pr_has_conflicts(mergeable: Option<bool>, mergeable_state: Option<&str>) -> bool {
    mergeable == Some(false) || mergeable_state == Some("dirty")
}

/// Why a PR wants (or deserves) a look, shown as chips on inbox rows. Order = priority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrReason {
    ChangesRequested,
    CiFailed,
    ReviewRequested,
    NewComments,
    Conflicts,
    ReadyToMerge,
    Approved,
    CiPending,
    /// In the base branch's merge queue: GitHub merges it when its turn comes.
    MergeQueued,
}

/// Facts derived from the stored forge detail, so list rows can say why a PR is where it is
/// without fetching the detail (`PrView.signals`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrSignals {
    pub labels: Vec<String>,
    /// `None` while the forge computes it.
    pub mergeable: Option<bool>,
    pub mergeable_state: Option<String>,
    /// In the merge queue (open, but already handed to GitHub to merge).
    #[serde(default)]
    pub merge_queued: bool,
    pub checks_total: u32,
    pub checks_passed: u32,
    pub checks_failed: u32,
    pub checks_pending: u32,
    /// Names of failing checks (at most 5).
    pub failed_checks: Vec<String>,
    /// Reviewers whose latest decisive review is an approval / a change request.
    pub approvals: Vec<String>,
    pub changes_requested_by: Vec<String>,
    /// Unresolved review threads.
    pub open_threads: u32,
    /// All comments (conversation + review threads) and reviews with a body, by anyone.
    pub comment_count: u32,
    /// Comments/reviews by others since `last_seen` (all of them when never seen).
    pub new_comments: u32,
    pub additions: u32,
    pub deletions: u32,
    pub changed_files: u32,
    pub reasons: Vec<PrReason>,
}

/// A PR as served by `/api/prs` and carried by `pr_updated`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrView {
    #[serde(flatten)]
    pub pr: PullRequest,
    #[serde(default)]
    pub signals: PrSignals,
    pub repo_id: Option<RepoId>,
    pub author_tags: Vec<PersonTag>,
    pub group: Option<InboxGroup>,
    pub unseen: bool,
    pub snoozed: bool,
    pub task_ids: Vec<TaskId>,
    /// The requested teams (slugs) that are mine (all requested teams while membership is
    /// unknown). Empty (and omitted) when none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub my_requested_teams: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ForgeRateLimit {
    pub limit: u32,
    pub remaining: u32,
    pub reset: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ForgePollError {
    pub pr: String,
    pub message: String,
}

/// Daemon draining state (`GET/POST /api/drain`, `drain_status` event): a restart is pending,
/// so agents are asked not to start new sub-work. Not persisted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DrainStatus {
    pub draining: bool,
    pub since: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Running subagents / background jobs the restart would kill (tmux sessions excluded).
    pub running: u32,
}

/// State of one forge connection (`GET /api/forge/status`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ForgeStatus {
    pub id: String,
    pub kind: String,
    pub host: String,
    pub enabled: bool,
    pub me: Option<String>,
    pub interval_secs: u64,
    pub polling: bool,
    pub last_poll_at: Option<Timestamp>,
    pub last_poll_ok: Option<bool>,
    pub last_error: Option<String>,
    pub last_poll_ms: Option<u64>,
    pub next_poll_at: Option<Timestamp>,
    pub rate_limit: Option<ForgeRateLimit>,
    pub pr_count: u32,
    pub poll_errors: Vec<ForgePollError>,
    /// Octobot change-event stream; absent when the forge has none configured and enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub octobot: Option<OctobotStatus>,
    /// How much forge traffic the daemon causes (since start, and over the last hour).
    #[serde(default)]
    pub activity: ForgeActivity,
}

/// Forge traffic counters (`ForgeStatus.activity`). Totals are since daemon start; the
/// `*_last_hour` fields are a sliding hour.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ForgeActivity {
    /// Full poll cycles (searches + notifications + changed details).
    pub polls: u64,
    pub polls_last_hour: u32,
    /// Targeted single-PR refetches (change hints, webhooks, `refresh`, opening a dirty PR).
    pub refreshes: u64,
    pub refreshes_last_hour: u32,
    /// HTTP requests to the forge API (REST + GraphQL).
    pub api_requests: u64,
    pub api_requests_last_hour: u32,
    /// Of `api_requests`, conditional requests answered `304 Not Modified` (no rate-limit cost).
    pub api_not_modified: u64,
    /// Change hints received (octobot changes and webhook deliveries naming a PR).
    pub hints: u64,
    /// Hints folded into a refresh that was already waiting for the PR to go quiet.
    pub hints_coalesced: u64,
    /// Hints whose action cannot change inbox or rule state (labels, assignees, ...): the PR
    /// is only marked dirty.
    pub hints_ignored: u64,
    /// Hints for PRs nothing depends on right now (not in the inbox, no task, not mine): the
    /// PR is marked dirty and refetched when opened or at the next poll.
    pub hints_deferred: u64,
    /// PRs currently marked dirty.
    pub dirty_prs: u32,
}

/// `disabled` | `locked` | `connecting` | `connected` | `disconnected`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OctobotState {
    /// `[forge.octobot]` is configured with `enabled = false`: no stream, plain polling.
    Disabled,
    /// `key_file` is encrypted: waiting for a client to send its passphrase
    /// (`POST /api/forge/octobot/unlock`). Plain polling meanwhile.
    Locked,
    Connecting,
    Connected,
    Disconnected,
}

/// Why the octobot stream is down (`OctobotStatus.last_cause`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OctobotCause {
    /// Something to fix in config or on the account (no key accepted, bad endpoint, ...).
    Config,
    /// octobot could not be reached or did not answer.
    Unreachable,
    /// A live stream closed, was aborted or went silent.
    Ended,
}

/// State of a forge's octobot event stream (`ForgeStatus.octobot`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OctobotStatus {
    pub state: OctobotState,
    pub endpoint: String,
    /// The configured `key_file` (as written in config), when the stream signs with one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_file: Option<String>,
    /// When `state` last changed.
    pub since: Option<Timestamp>,
    pub last_error: Option<String>,
    /// Cause of the last disconnect; set while `disconnected`, null otherwise.
    #[serde(default)]
    pub last_cause: Option<OctobotCause>,
    /// When the client retries (disconnected, if the client reports it).
    pub retry_at: Option<Timestamp>,
    pub last_change_at: Option<Timestamp>,
    /// Change hints received since the daemon started.
    pub changes_received: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, Utc};

    fn pr(role: PrRole) -> PullRequest {
        let now = Utc::now();
        PullRequest {
            forge: "github".into(),
            owner: "o".into(),
            repo: "r".into(),
            number: 1,
            title: "t".into(),
            author: "a".into(),
            my_role: role,
            state: PrState::Open,
            draft: false,
            review_state: ReviewDecision::None,
            ci_state: CiState::None,
            review_requested: false,
            requested_teams: vec![],
            html_url: String::new(),
            head_sha: String::new(),
            head_ref: String::new(),
            base_ref: "main".into(),
            last_activity: now,
            attention_since: None,
            last_seen: None,
            snoozed_until: None,
            snooze_until_activity: false,
            watch_until: None,
            watch_reason: None,
        }
    }

    #[test]
    fn pr_links() {
        let l = parse_pr_link("https://GHE.example/o-1/r.s/pull/12/files#x").unwrap();
        assert_eq!(l.host.as_deref(), Some("ghe.example"));
        assert_eq!(
            (l.owner.as_str(), l.repo.as_str(), l.number),
            ("o-1", "r.s", 12)
        );
        let l = parse_pr_link(" o/r#7 ").unwrap();
        assert_eq!((l.host, l.number), (None, 7));
        assert!(parse_pr_link("https://h/o/r/issues/3").is_none());
        assert!(parse_pr_link("https://h/o/r/pull/0").is_none());
        assert!(parse_pr_link("o/r#x").is_none());
        assert!(parse_pr_link("o r/x#1").is_none());
    }

    #[test]
    fn snooze_rules() {
        let now = Utc::now();
        let later = now + Duration::hours(1);
        let earlier = now - Duration::hours(1);
        assert!(!snooze_active(None, false, now));
        assert!(snooze_active(Some(later), false, now));
        assert!(!snooze_active(Some(earlier), false, now));
        assert!(snooze_active(None, true, now));
        assert!(snooze_active(Some(later), true, now));
        assert!(!snooze_active(Some(earlier), true, now));
    }

    #[test]
    fn groups() {
        let now = Utc::now();
        let mut p = pr(PrRole::Author);
        assert_eq!(p.group(&[]), None);
        p.attention_since = Some(now);
        assert_eq!(p.group(&[]), Some(InboxGroup::MyPrs));
        p.last_seen = Some(now + Duration::seconds(1));
        assert_eq!(p.group(&[]), None);
        p.state = PrState::Merged;
        p.last_seen = None;
        assert_eq!(p.group(&[]), None);

        let mut p = pr(PrRole::Reviewer);
        p.review_requested = true;
        p.last_seen = Some(now + Duration::seconds(5));
        assert_eq!(p.group(&[]), Some(InboxGroup::ReviewRequests));

        // Team request: only when not personally requested, not mine, open.
        let mut p = pr(PrRole::Reviewer);
        p.requested_teams = vec!["core".into()];
        assert_eq!(p.group(&[]), Some(InboxGroup::TeamReviewRequests));
        assert_eq!(
            p.reason(InboxGroup::TeamReviewRequests),
            "team_review_requested"
        );
        p.review_requested = true;
        assert_eq!(
            p.group(&[]),
            Some(InboxGroup::ReviewRequests),
            "personal wins"
        );
        p.review_requested = false;
        p.my_role = PrRole::Author;
        assert_eq!(p.group(&[]), None, "own PRs are never team requests");
        p.my_role = PrRole::Watching;
        p.state = PrState::Closed;
        assert_eq!(p.group(&[]), None);

        let mut p = pr(PrRole::Watching);
        assert_eq!(p.group(&[]), None);
        assert_eq!(p.group(&[PersonTag::Watch]), Some(InboxGroup::Watching));
        assert_eq!(
            p.group(&[PersonTag::Watch, PersonTag::Mute]),
            None,
            "mute hides from watching"
        );
        p.last_seen = Some(now + Duration::seconds(5));
        assert_eq!(p.group(&[PersonTag::Watch]), None, "seen after activity");
    }

    #[test]
    fn team_matching() {
        let mine = vec![
            TeamRef {
                org: "Acme".into(),
                slug: "core".into(),
            },
            TeamRef {
                org: "acme".into(),
                slug: "alpha".into(),
            },
            TeamRef {
                org: "other".into(),
                slug: "zed".into(),
            },
        ];
        let req = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // Mine only, sorted by slug.
        assert_eq!(
            matching_teams("acme", &req(&["core", "alpha", "nope"]), Some(&mine)),
            vec!["alpha", "core"]
        );
        assert!(matching_teams("acme", &req(&["nope"]), Some(&mine)).is_empty());
        // Membership is per org: `zed` belongs to another org.
        assert!(matching_teams("acme", &req(&["zed"]), Some(&mine)).is_empty());
        assert_eq!(
            matching_teams("other", &req(&["zed"]), Some(&mine)),
            vec!["zed"]
        );
        // `org/slug` form.
        assert_eq!(
            matching_teams("x", &req(&["acme/core"]), Some(&mine)),
            vec!["core"]
        );
        // Unknown membership: everything counts; empty request: nothing.
        assert_eq!(
            matching_teams("acme", &req(&["b", "a"]), None),
            vec!["a", "b"]
        );
        assert!(matching_teams("acme", &[], None).is_empty());
        assert!(matching_teams("acme", &req(&["core"]), Some(&[])).is_empty());
    }

    #[test]
    fn ranks() {
        assert!(author_rank(&[PersonTag::Priority]) < author_rank(&[PersonTag::Watch]));
        assert!(author_rank(&[PersonTag::Watch]) < author_rank(&[]));
    }
}
