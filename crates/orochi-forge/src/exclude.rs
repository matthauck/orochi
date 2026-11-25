//! [`ExcludingForge`]: wraps any [`Forge`] so excluded owners never reach it (used by the daemon
//! around every forge client, in addition to the checks inside `GitHubForge`).

use std::sync::Arc;

use async_trait::async_trait;
use orochi_core::{TeamRef, Timestamp};

use crate::error::Result;
use crate::types::*;
use crate::Forge;

pub struct ExcludingForge {
    inner: Arc<dyn Forge>,
    exclude: ExcludeSet,
}

impl ExcludingForge {
    pub fn new<I, S>(inner: Arc<dyn Forge>, owners: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        Self {
            inner,
            exclude: ExcludeSet::new(owners),
        }
    }
}

#[async_trait]
impl Forge for ExcludingForge {
    async fn search_prs(&self, q: PrQuery) -> Result<Vec<PrSummary>> {
        let mut v = self.inner.search_prs(q).await?;
        v.retain(|s| !self.exclude.contains(&s.pr.owner));
        Ok(v)
    }

    async fn search_by_author(&self, login: &str) -> Result<Vec<PrSummary>> {
        let mut v = self.inner.search_by_author(login).await?;
        v.retain(|s| !self.exclude.contains(&s.pr.owner));
        Ok(v)
    }

    async fn pr_detail(&self, pr: &PrRef) -> Result<PrDetail> {
        self.exclude.check(&pr.owner)?;
        self.inner.pr_detail(pr).await
    }

    async fn pr_checks(&self, pr: &PrRef, sha: &str) -> Result<Option<ChecksSummary>> {
        self.exclude.check(&pr.owner)?;
        self.inner.pr_checks(pr, sha).await
    }

    async fn pr_updated_at(&self, pr: &PrRef) -> Result<Option<Timestamp>> {
        self.exclude.check(&pr.owner)?;
        self.inner.pr_updated_at(pr).await
    }

    async fn pr_files(&self, pr: &PrRef) -> Result<Vec<PrFile>> {
        self.exclude.check(&pr.owner)?;
        self.inner.pr_files(pr).await
    }

    async fn notifications(&self, since: Timestamp) -> Result<Vec<Notification>> {
        let mut v = self.inner.notifications(since).await?;
        v.retain(|n| !self.exclude.contains_repo(&n.repo));
        Ok(v)
    }

    async fn post_review(&self, pr: &PrRef, review: DraftReview) -> Result<()> {
        self.exclude.check(&pr.owner)?;
        self.inner.post_review(pr, review).await
    }

    async fn remove_review_request(
        &self,
        pr: &PrRef,
        users: &[String],
        teams: &[String],
    ) -> Result<()> {
        self.exclude.check(&pr.owner)?;
        self.inner.remove_review_request(pr, users, teams).await
    }

    async fn post_reply(&self, pr: &PrRef, in_reply_to: Option<u64>, body: &str) -> Result<()> {
        self.exclude.check(&pr.owner)?;
        self.inner.post_reply(pr, in_reply_to, body).await
    }

    async fn open_pr(&self, spec: PrSpec) -> Result<PrRef> {
        self.exclude.check(&spec.owner)?;
        self.inner.open_pr(spec).await
    }

    async fn my_teams(&self) -> Result<Vec<TeamRef>> {
        let mut v = self.inner.my_teams().await?;
        v.retain(|t| !self.exclude.contains(&t.org));
        Ok(v)
    }

    async fn team_members(&self, org: &str, slug: &str) -> Result<Vec<String>> {
        self.exclude.check(org)?;
        self.inner.team_members(org, slug).await
    }

    fn rate_limit(&self) -> Option<RateLimit> {
        self.inner.rate_limit()
    }

    fn api_calls(&self) -> ApiCalls {
        self.inner.api_calls()
    }

    fn export_cache(&self) -> Vec<CachedResponse> {
        self.inner.export_cache()
    }

    fn import_cache(&self, entries: Vec<CachedResponse>) {
        self.inner.import_cache(entries)
    }
}
