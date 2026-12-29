//! orochi-forge: the `Forge` trait, a GitHub/GHE implementation, event normalization and a poller.

pub mod api_log;
mod auth;
mod error;
mod events;
mod exclude;
pub mod fake;
mod github;
mod poller;
mod types;

pub use auth::{api_urls, gh_auth_token, resolve_token, resolve_token_with};
pub use error::{ForgeError, Result};
pub use events::{diff_to_events, my_role, ForgeEvent};
pub use exclude::ExcludingForge;
pub use github::{GitHubConfig, GitHubForge};
pub use poller::{PollResult, PollState, Poller};
pub use types::*;

use async_trait::async_trait;
use orochi_core::{TeamRef, Timestamp};

#[async_trait]
pub trait Forge: Send + Sync {
    /// Open PRs matching one of the three inbox searches (all relative to the token's user).
    async fn search_prs(&self, q: PrQuery) -> Result<Vec<PrSummary>>;
    /// Open PRs authored by `login` (used for watched authors). Default: none.
    async fn search_by_author(&self, _login: &str) -> Result<Vec<PrSummary>> {
        Ok(Vec::new())
    }
    /// Full detail: reviews, threads, checks, head sha.
    async fn pr_detail(&self, pr: &PrRef) -> Result<PrDetail>;
    /// Only the checks rollup of `pr` at commit `sha` (cheaper than [`Forge::pr_detail`]; the
    /// poller uses it to settle CI that finished without bumping the PR's `updated_at`).
    /// Default: `None` (unsupported; the caller refetches the whole detail instead).
    async fn pr_checks(&self, _pr: &PrRef, _sha: &str) -> Result<Option<ChecksSummary>> {
        Ok(None)
    }
    /// Only the PR's `updated_at` (one conditional request; the poller uses it for watched PRs
    /// no search lists). Default: `None` (unsupported; the caller refetches the whole detail).
    async fn pr_updated_at(&self, _pr: &PrRef) -> Result<Option<Timestamp>> {
        Ok(None)
    }
    /// Files changed by the PR with their patches (read-only; fetched on demand, not polled).
    /// Default: none.
    async fn pr_files(&self, _pr: &PrRef) -> Result<Vec<PrFile>> {
        Ok(Vec::new())
    }
    async fn notifications(&self, since: Timestamp) -> Result<Vec<Notification>>;
    /// Submit a review. Callers must only do this after the user approved the draft.
    async fn post_review(&self, pr: &PrRef, review: DraftReview) -> Result<()>;
    /// Post a comment: a reply to review comment `in_reply_to`, or (None) a conversation
    /// comment on the PR. Callers must only do this after the user approved the draft.
    async fn post_reply(&self, pr: &PrRef, in_reply_to: Option<u64>, body: &str) -> Result<()>;
    /// Remove requested reviewers (users and/or team slugs of the PR's org) from a PR. Callers
    /// must only do this after the user confirmed. Default: unsupported.
    async fn remove_review_request(
        &self,
        _pr: &PrRef,
        _users: &[String],
        _teams: &[String],
    ) -> Result<()> {
        Err(ForgeError::Config(
            "removing review requests is not supported".into(),
        ))
    }
    /// Open a PR. Callers must only do this after the user approved the draft.
    async fn open_pr(&self, spec: PrSpec) -> Result<PrRef>;
    /// Teams I belong to (GitHub `GET /user/teams`). Default: unsupported, which callers treat
    /// as "membership unknown".
    async fn my_teams(&self) -> Result<Vec<TeamRef>> {
        Err(ForgeError::Config(
            "team membership is not supported".into(),
        ))
    }
    /// Logins of the members of team `org`/`slug` (GitHub `GET /orgs/{org}/teams/{slug}/members`).
    /// A very large team's list may be truncated, to no fewer than 201.
    async fn team_members(&self, _org: &str, _slug: &str) -> Result<Vec<String>> {
        Err(ForgeError::Config("team members are not supported".into()))
    }
    /// Last observed API budget, if the forge reports one.
    fn rate_limit(&self) -> Option<RateLimit> {
        None
    }
    /// Requests made so far. Default: none counted.
    fn api_calls(&self) -> ApiCalls {
        ApiCalls::default()
    }
    /// Snapshot of the ETag cache for persistence (most recently used first). Default: none.
    fn export_cache(&self) -> Vec<CachedResponse> {
        Vec::new()
    }
    /// Seed the ETag cache with a persisted snapshot. Default: ignored.
    fn import_cache(&self, _entries: Vec<CachedResponse>) {}
}
