//! Forge-agnostic types shared by the trait, the GitHub client and the poller.

use std::fmt;

use orochi_core::Timestamp;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
pub struct PrRef {
    pub owner: String,
    pub repo: String,
    pub number: u64,
}

impl PrRef {
    pub fn new(owner: impl Into<String>, repo: impl Into<String>, number: u64) -> Self {
        Self {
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

impl fmt::Display for PrRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}#{}", self.owner, self.repo, self.number)
    }
}

/// Case-insensitive set of owner/org logins that must never reach the forge API.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExcludeSet(Vec<String>);

impl ExcludeSet {
    pub fn new<I, S>(owners: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut v: Vec<String> = owners
            .into_iter()
            .map(|o| o.as_ref().trim().to_ascii_lowercase())
            .filter(|o| !o.is_empty())
            .collect();
        v.sort();
        v.dedup();
        Self(v)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn owners(&self) -> &[String] {
        &self.0
    }

    pub fn contains(&self, owner: &str) -> bool {
        let o = owner.trim().to_ascii_lowercase();
        self.0.contains(&o)
    }

    /// `owner/repo` (or a bare owner) is excluded.
    pub fn contains_repo(&self, full_name: &str) -> bool {
        self.contains(full_name.split('/').next().unwrap_or(""))
    }

    /// Err(Excluded) when `owner` is excluded.
    pub fn check(&self, owner: &str) -> crate::Result<()> {
        if self.contains(owner) {
            Err(crate::ForgeError::Excluded(owner.to_string()))
        } else {
            Ok(())
        }
    }

    /// ` -org:x -user:x` qualifiers for every excluded owner (empty when none).
    pub fn search_suffix(&self) -> String {
        self.0
            .iter()
            .map(|o| format!(" -org:{o} -user:{o}"))
            .collect()
    }
}

/// The searches the inbox needs. All are relative to the authenticated user. Deliberately no
/// `involves:@me`: it also matches PRs I was merely mentioned in or commented on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrQuery {
    /// `author:@me`
    Author,
    /// `assignee:@me`
    Assignee,
    /// `review-requested:@me` (me directly or via one of my teams, e.g. CODEOWNERS).
    ReviewRequested,
    /// `reviewed-by:@me` (still-open PRs I already reviewed, so later pushes re-trigger).
    ReviewedBy,
}

impl PrQuery {
    pub const ALL: [PrQuery; 4] = [
        PrQuery::Author,
        PrQuery::Assignee,
        PrQuery::ReviewRequested,
        PrQuery::ReviewedBy,
    ];

    /// GitHub search qualifier string (open PRs only).
    pub fn search_string(self) -> &'static str {
        match self {
            PrQuery::Author => "is:pr is:open author:@me archived:false",
            PrQuery::Assignee => "is:pr is:open assignee:@me archived:false",
            PrQuery::ReviewRequested => "is:pr is:open review-requested:@me archived:false",
            PrQuery::ReviewedBy => "is:pr is:open reviewed-by:@me archived:false",
        }
    }
}

#[cfg(test)]
mod query_tests {
    use super::PrQuery;

    #[test]
    fn queries_are_narrow() {
        let s: Vec<_> = PrQuery::ALL.iter().map(|q| q.search_string()).collect();
        assert!(s.iter().all(|s| !s.contains("involves")));
        assert!(s.iter().any(|s| s.contains(" review-requested:@me")));
        assert!(s.iter().any(|s| s.contains("reviewed-by:@me")));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrState {
    #[default]
    Open,
    Closed,
    Merged,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PrSummary {
    pub pr: PrRef,
    pub title: String,
    pub author: String,
    pub state: PrState,
    pub draft: bool,
    pub updated_at: Timestamp,
    pub html_url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    Approved,
    ChangesRequested,
    #[default]
    Commented,
    Dismissed,
    Pending,
}

impl ReviewState {
    pub fn parse(s: &str) -> Self {
        match s.to_ascii_uppercase().as_str() {
            "APPROVED" => ReviewState::Approved,
            "CHANGES_REQUESTED" => ReviewState::ChangesRequested,
            "DISMISSED" => ReviewState::Dismissed,
            "PENDING" => ReviewState::Pending,
            _ => ReviewState::Commented,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Review {
    pub id: u64,
    pub author: String,
    pub state: ReviewState,
    pub body: String,
    pub submitted_at: Option<Timestamp>,
    pub commit_id: Option<String>,
}

/// A top-level (issue) comment on the PR conversation.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct IssueComment {
    pub id: u64,
    pub author: String,
    pub body: String,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ThreadComment {
    pub id: u64,
    pub author: String,
    pub body: String,
    pub created_at: Timestamp,
    /// The review this comment was submitted as part of, if any.
    pub review_id: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ReviewThread {
    pub id: String,
    pub path: String,
    pub line: Option<u32>,
    pub is_resolved: bool,
    pub is_outdated: bool,
    pub comments: Vec<ThreadComment>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChecksConclusion {
    /// No checks configured.
    #[default]
    None,
    /// At least one check still running/queued.
    Pending,
    Success,
    Failure,
}

impl ChecksConclusion {
    /// Success or failure (i.e. all checks finished).
    pub fn is_terminal(self) -> bool {
        matches!(self, ChecksConclusion::Success | ChecksConclusion::Failure)
    }
}

/// Classification of one check run / commit status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    #[default]
    Pending,
    Passed,
    Failed,
    /// Ran but is not a pass or a fail (skipped, neutral, cancelled).
    Skipped,
}

/// One check run or commit status, for the PR detail's checks list.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CheckItem {
    pub name: String,
    pub status: CheckStatus,
    /// Raw forge conclusion/state (`success`, `failure`, `timed_out`, `in_progress`, ...).
    #[serde(default)]
    pub detail: String,
    /// Link to the run (details page) when the forge provides one.
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ChecksSummary {
    pub total: u32,
    pub passed: u32,
    pub failed: u32,
    pub pending: u32,
    pub conclusion: ChecksConclusion,
    pub failed_names: Vec<String>,
    /// Every check, failures first. Older stored details lack it.
    #[serde(default)]
    pub items: Vec<CheckItem>,
}

/// One changed file of a PR as the forge reports it (`patch` is a unified diff body without
/// the `diff --git` header; absent for binary or very large files).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PrFile {
    pub path: String,
    pub old_path: Option<String>,
    /// added | removed | modified | renamed | copied | changed | unchanged
    pub status: String,
    pub additions: u32,
    pub deletions: u32,
    pub patch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct PrDetail {
    pub pr: PrRef,
    pub title: String,
    pub body: String,
    pub author: String,
    pub state: PrState,
    pub draft: bool,
    /// `None` while GitHub is still computing it.
    pub mergeable: Option<bool>,
    /// e.g. clean, dirty, blocked, behind, unstable.
    pub mergeable_state: Option<String>,
    pub head_sha: String,
    pub head_ref: String,
    /// `owner/name` of the repo the head branch lives in (differs from `pr` for a fork); `None`
    /// when the forge does not say (e.g. the fork was deleted).
    #[serde(default)]
    pub head_repo: Option<String>,
    pub base_ref: String,
    pub updated_at: Timestamp,
    pub html_url: String,
    pub requested_reviewers: Vec<String>,
    pub requested_teams: Vec<String>,
    #[serde(default)]
    pub assignees: Vec<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub additions: u32,
    #[serde(default)]
    pub deletions: u32,
    #[serde(default)]
    pub changed_files: u32,
    /// The PR's repo is archived (read-only): nothing can change on it any more. Searches skip
    /// archived repos, so such a PR is no longer tracked; clients keep it out of the inbox.
    #[serde(default)]
    pub repo_archived: bool,
    pub reviews: Vec<Review>,
    pub threads: Vec<ReviewThread>,
    pub comments: Vec<IssueComment>,
    pub checks: ChecksSummary,
    /// GitHub's own review decision (GraphQL `reviewDecision`): what the PR page shows, with
    /// dismissals, CODEOWNERS and required-review counts applied. `None` when the repo requires
    /// no reviews (or the forge does not say); then it is derived from `reviews`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_decision: Option<GhReviewDecision>,
    /// The PR is in the base branch's merge queue: still open, but GitHub merges it when its
    /// turn comes (GraphQL `isInMergeQueue`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub merge_queued: bool,
}

/// GitHub's PR-level `reviewDecision`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GhReviewDecision {
    Approved,
    ChangesRequested,
    /// Reviews are required and not (yet) given, e.g. an approval was dismissed.
    ReviewRequired,
}

impl GhReviewDecision {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_uppercase().as_str() {
            "APPROVED" => Some(Self::Approved),
            "CHANGES_REQUESTED" => Some(Self::ChangesRequested),
            "REVIEW_REQUIRED" => Some(Self::ReviewRequired),
            _ => None,
        }
    }
}

/// Requests a forge client made so far (for the forge status' API rate).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ApiCalls {
    pub requests: u64,
    /// Of those, conditional requests answered `304 Not Modified` (free on GitHub).
    pub not_modified: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Notification {
    pub id: String,
    /// GitHub reason: review_requested, mention, author, comment, ...
    pub reason: String,
    pub unread: bool,
    pub updated_at: Timestamp,
    pub title: String,
    pub repo: String,
    /// Subject type as reported by the forge (PullRequest, Issue, ...).
    pub subject_type: String,
    /// Set when the subject is a pull request.
    pub pr: Option<PrRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewEvent {
    Comment,
    Approve,
    RequestChanges,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffSide {
    Left,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftReviewComment {
    pub path: String,
    pub line: u32,
    pub side: DiffSide,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftReview {
    pub event: ReviewEvent,
    pub body: String,
    pub comments: Vec<DraftReviewComment>,
    /// Pin the review to a commit (recommended: the head sha that was reviewed).
    #[serde(default)]
    pub commit_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrSpec {
    pub owner: String,
    pub repo: String,
    pub title: String,
    pub body: String,
    /// Head branch (`branch` or `fork-owner:branch`).
    pub head: String,
    pub base: String,
    pub draft: bool,
}

/// Remaining API budget as reported by the forge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateLimit {
    pub limit: u32,
    pub remaining: u32,
    pub reset: Option<Timestamp>,
}

/// My relationship to a PR.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MyRole {
    Author,
    Reviewer,
    Mentioned,
    Watching,
}

/// One cached conditional-request response (ETag + body) so a restarted daemon can keep
/// revalidating with `If-None-Match` instead of re-downloading everything.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CachedResponse {
    pub url: String,
    pub etag: String,
    pub body: serde_json::Value,
    pub next: Option<String>,
}
