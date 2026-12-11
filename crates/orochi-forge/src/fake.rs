//! In-memory [`Forge`] for tests (daemon integration tests, poller tests). Cloning shares state.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use orochi_core::{TeamRef, Timestamp};

use crate::error::{ForgeError, Result};
use crate::types::*;
use crate::Forge;

#[derive(Default)]
struct Inner {
    prs: HashMap<PrRef, PrDetail>,
    files: HashMap<PrRef, Vec<PrFile>>,
    me: String,
    fail: Option<String>,
    posted: Vec<(PrRef, DraftReview)>,
    replies: Vec<(PrRef, Option<u64>, String)>,
    opened: Vec<PrSpec>,
    removed: Vec<(PrRef, Vec<String>, Vec<String>)>,
    /// `None`: membership unsupported (the calls fail).
    teams: Option<Vec<TeamRef>>,
    members: HashMap<(String, String), Vec<String>>,
    /// Reads served (searches, details, notifications), as `api_calls().requests`.
    calls: u64,
}

/// A scripted forge: set PR details, the searches derive from them relative to `me`.
#[derive(Clone, Default)]
pub struct FakeForge {
    inner: Arc<Mutex<Inner>>,
}

fn lock(m: &Mutex<Inner>) -> std::sync::MutexGuard<'_, Inner> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl FakeForge {
    pub fn new(me: impl Into<String>) -> Self {
        let f = Self::default();
        lock(&f.inner).me = me.into();
        f
    }

    pub fn me(&self) -> String {
        lock(&self.inner).me.clone()
    }

    /// Insert or replace a PR.
    pub fn set_pr(&self, d: PrDetail) {
        lock(&self.inner).prs.insert(d.pr.clone(), d);
    }

    /// Set the files `pr_files` returns for a PR.
    pub fn set_files(&self, pr: PrRef, files: Vec<PrFile>) {
        lock(&self.inner).files.insert(pr, files);
    }

    /// Remove a PR (as if it or its repo was deleted): its fetch then answers 404.
    pub fn remove_pr(&self, pr: &PrRef) {
        lock(&self.inner).prs.remove(pr);
    }

    /// Mutate a PR in place (no-op if unknown).
    pub fn update_pr(&self, pr: &PrRef, f: impl FnOnce(&mut PrDetail)) {
        if let Some(d) = lock(&self.inner).prs.get_mut(pr) {
            f(d);
        }
    }

    /// Set my team memberships (`None` = unsupported, as on a token without `read:org`).
    pub fn set_teams(&self, teams: Option<Vec<TeamRef>>) {
        lock(&self.inner).teams = teams;
    }

    /// Set the members of a team.
    pub fn set_team_members(&self, org: &str, slug: &str, members: Vec<String>) {
        lock(&self.inner).members.insert(
            (org.to_ascii_lowercase(), slug.to_ascii_lowercase()),
            members,
        );
    }

    /// Make every call fail with an auth error (None restores).
    pub fn set_failure(&self, msg: Option<&str>) {
        lock(&self.inner).fail = msg.map(str::to_string);
    }

    /// Reviews posted through `post_review`.
    pub fn posted(&self) -> Vec<(PrRef, DraftReview)> {
        lock(&self.inner).posted.clone()
    }

    /// Replies posted through `post_reply`.
    pub fn replies(&self) -> Vec<(PrRef, Option<u64>, String)> {
        lock(&self.inner).replies.clone()
    }

    /// Calls to `remove_review_request`: (pr, users, teams).
    pub fn removed_requests(&self) -> Vec<(PrRef, Vec<String>, Vec<String>)> {
        lock(&self.inner).removed.clone()
    }

    /// PRs opened through `open_pr`.
    pub fn opened(&self) -> Vec<PrSpec> {
        lock(&self.inner).opened.clone()
    }

    fn check(&self) -> Result<()> {
        let mut g = lock(&self.inner);
        g.calls += 1;
        match &g.fail {
            Some(m) => Err(ForgeError::Auth(m.clone())),
            None => Ok(()),
        }
    }

    fn summary(d: &PrDetail) -> PrSummary {
        PrSummary {
            pr: d.pr.clone(),
            title: d.title.clone(),
            author: d.author.clone(),
            state: d.state,
            draft: d.draft,
            updated_at: d.updated_at,
            html_url: d.html_url.clone(),
        }
    }
}

/// A minimal open PR for tests.
pub fn sample_pr(pr: PrRef, author: &str, updated_at: Timestamp) -> PrDetail {
    PrDetail {
        title: format!("PR {}", pr.number),
        author: author.to_string(),
        head_sha: format!("sha{}", pr.number),
        head_ref: format!("branch-{}", pr.number),
        head_repo: Some(pr.full_repo()),
        base_ref: "main".into(),
        updated_at,
        html_url: format!("https://example.test/{}/pull/{}", pr.full_repo(), pr.number),
        pr,
        ..PrDetail::default()
    }
}

#[async_trait]
impl Forge for FakeForge {
    async fn search_prs(&self, q: PrQuery) -> Result<Vec<PrSummary>> {
        self.check()?;
        let g = lock(&self.inner);
        let me = g.me.clone();
        let mut out: Vec<PrSummary> = g
            .prs
            .values()
            .filter(|d| d.state == PrState::Open)
            // Like GitHub's `archived:false` in every search.
            .filter(|d| !d.repo_archived)
            .filter(|d| match q {
                PrQuery::Author => d.author.eq_ignore_ascii_case(&me),
                // Team requests aren't modelled per-user in the fake: any requested team counts.
                PrQuery::ReviewRequested => {
                    d.requested_reviewers
                        .iter()
                        .any(|r| r.eq_ignore_ascii_case(&me))
                        || !d.requested_teams.is_empty()
                }
                PrQuery::Assignee => d.assignees.iter().any(|r| r.eq_ignore_ascii_case(&me)),
                PrQuery::ReviewedBy => d.reviews.iter().any(|r| r.author.eq_ignore_ascii_case(&me)),
            })
            .map(Self::summary)
            .collect();
        out.sort_by(|a, b| a.pr.cmp(&b.pr));
        Ok(out)
    }

    async fn search_by_author(&self, login: &str) -> Result<Vec<PrSummary>> {
        self.check()?;
        let g = lock(&self.inner);
        let mut out: Vec<PrSummary> = g
            .prs
            .values()
            .filter(|d| d.state == PrState::Open && d.author.eq_ignore_ascii_case(login))
            .map(Self::summary)
            .collect();
        out.sort_by(|a, b| a.pr.cmp(&b.pr));
        Ok(out)
    }

    async fn pr_detail(&self, pr: &PrRef) -> Result<PrDetail> {
        self.check()?;
        lock(&self.inner)
            .prs
            .get(pr)
            .cloned()
            .ok_or_else(|| ForgeError::Status {
                status: 404,
                url: pr.to_string(),
                body: "not found".into(),
            })
    }

    async fn pr_checks(&self, pr: &PrRef, _sha: &str) -> Result<Option<ChecksSummary>> {
        self.check()?;
        Ok(lock(&self.inner).prs.get(pr).map(|d| d.checks.clone()))
    }

    async fn pr_updated_at(&self, pr: &PrRef) -> Result<Option<Timestamp>> {
        self.check()?;
        match lock(&self.inner).prs.get(pr) {
            Some(d) => Ok(Some(d.updated_at)),
            None => Err(ForgeError::Status {
                status: 404,
                url: pr.to_string(),
                body: "not found".into(),
            }),
        }
    }

    async fn pr_files(&self, pr: &PrRef) -> Result<Vec<PrFile>> {
        self.check()?;
        Ok(lock(&self.inner).files.get(pr).cloned().unwrap_or_default())
    }

    async fn notifications(&self, _since: Timestamp) -> Result<Vec<Notification>> {
        self.check()?;
        Ok(Vec::new())
    }

    async fn my_teams(&self) -> Result<Vec<TeamRef>> {
        self.check()?;
        lock(&self.inner)
            .teams
            .clone()
            .ok_or_else(|| ForgeError::Auth("missing read:org scope".into()))
    }

    async fn team_members(&self, org: &str, slug: &str) -> Result<Vec<String>> {
        self.check()?;
        Ok(lock(&self.inner)
            .members
            .get(&(org.to_ascii_lowercase(), slug.to_ascii_lowercase()))
            .cloned()
            .unwrap_or_default())
    }

    fn api_calls(&self) -> ApiCalls {
        ApiCalls {
            requests: lock(&self.inner).calls,
            not_modified: 0,
        }
    }

    async fn post_review(&self, pr: &PrRef, review: DraftReview) -> Result<()> {
        self.check()?;
        lock(&self.inner).posted.push((pr.clone(), review));
        Ok(())
    }

    async fn post_reply(&self, pr: &PrRef, in_reply_to: Option<u64>, body: &str) -> Result<()> {
        self.check()?;
        lock(&self.inner)
            .replies
            .push((pr.clone(), in_reply_to, body.to_string()));
        Ok(())
    }

    async fn remove_review_request(
        &self,
        pr: &PrRef,
        users: &[String],
        teams: &[String],
    ) -> Result<()> {
        self.check()?;
        let mut g = lock(&self.inner);
        g.removed.push((pr.clone(), users.to_vec(), teams.to_vec()));
        let d = g.prs.get_mut(pr).ok_or_else(|| ForgeError::Status {
            status: 404,
            url: pr.to_string(),
            body: "not found".into(),
        })?;
        d.requested_reviewers
            .retain(|r| !users.iter().any(|u| u.eq_ignore_ascii_case(r)));
        d.requested_teams
            .retain(|t| !teams.iter().any(|x| x.eq_ignore_ascii_case(t)));
        d.updated_at = chrono::Utc::now().max(d.updated_at + chrono::Duration::seconds(1));
        Ok(())
    }

    async fn open_pr(&self, spec: PrSpec) -> Result<PrRef> {
        self.check()?;
        let mut g = lock(&self.inner);
        let number = g.prs.keys().map(|p| p.number).max().unwrap_or(0) + 1;
        let out = PrRef::new(spec.owner.clone(), spec.repo.clone(), number);
        g.opened.push(spec);
        Ok(out)
    }
}
