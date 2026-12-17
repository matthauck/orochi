//! One poll cycle: searches + notifications, detail only for PRs that moved, normalized events.
//! No timers here; the daemon decides cadence.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::{Duration, Utc};
use futures::{stream, StreamExt};
use orochi_core::Timestamp;

use crate::error::{ForgeError, Result};
use crate::events::{diff_to_events, ForgeEvent};
use crate::types::*;
use crate::Forge;

/// Last-seen state. Persist via [`PollState::to_details`] / [`PollState::from_details`].
#[derive(Debug, Clone, Default)]
pub struct PollState {
    pub seen: HashMap<PrRef, PrDetail>,
    pub notifications_since: Option<Timestamp>,
}

impl PollState {
    pub fn from_details(details: impl IntoIterator<Item = PrDetail>) -> Self {
        Self {
            seen: details.into_iter().map(|d| (d.pr.clone(), d)).collect(),
            notifications_since: None,
        }
    }

    pub fn to_details(&self) -> Vec<PrDetail> {
        let mut v: Vec<_> = self.seen.values().cloned().collect();
        v.sort_by(|a, b| a.pr.cmp(&b.pr));
        v
    }
}

#[derive(Debug, Default)]
pub struct PollResult {
    /// Details fetched this cycle (new or moved PRs).
    pub updated: Vec<PrDetail>,
    pub events: Vec<ForgeEvent>,
    pub notifications: Vec<Notification>,
    pub rate_limit: Option<RateLimit>,
    /// Per-PR failures that did not abort the cycle (state for those PRs is unchanged).
    pub errors: Vec<(PrRef, String)>,
    /// Open PRs that no longer match any search (not mine / not assigned / not directly
    /// requested / not watched). They were removed from the poller state; the consumer should
    /// stop showing them (unless something else, e.g. a task, still references them).
    pub dropped: Vec<PrRef>,
    /// The fresh detail of each `dropped` PR, so a consumer that keeps one (a task uses it)
    /// stores its last state (e.g. `repo_archived`) instead of a stale one.
    pub dropped_details: Vec<PrDetail>,
    /// Tracked PRs that no search matches any more and whose fetch says not found (the PR or
    /// its whole repo was deleted, or access was lost). Removed from the poller state; the
    /// consumer should forget them.
    pub gone: Vec<PrRef>,
}

pub struct Poller {
    forge: Arc<dyn Forge>,
    me: String,
    pub state: PollState,
    /// How far back the very first notifications request looks.
    pub initial_lookback: Duration,
    pub concurrency: usize,
    /// Also search `author:<login>` for these (watched authors), at most [`MAX_WATCHED`].
    pub watched_authors: Vec<String>,
    /// Owners that are never fetched, tracked or reported (defence in depth over the forge).
    pub exclude: ExcludeSet,
    /// Tracked PRs to refetch on the next [`Poller::poll`] even if their search `updated_at`
    /// did not move (state GitHub changes without bumping it, e.g. a dismissed review or a
    /// finished check, and PRs whose change hints were deferred). Cleared by the poll.
    pub force: HashSet<PrRef>,
    /// How often my open PRs are refetched even when nothing bumped their `updated_at`, so
    /// mergeability stays current: the base branch moving (a conflict appearing) and GitHub
    /// finishing its mergeability computation (`mergeable: null` at first) change neither.
    pub mergeable_recheck: Duration,
    /// When each PR's detail was last fetched (in memory; after a restart every one is due).
    fetched_at: HashMap<PrRef, Timestamp>,
    /// Open PRs kept although no search may match them (a manual watch, or a teammate's
    /// review that took one out of my team's review requests). They count as matched, and
    /// ones no search lists are checked with [`Forge::pr_updated_at`] each cycle.
    pub watched: HashSet<PrRef>,
}

/// Cap on `author:` searches per cycle (each costs a search request).
pub const MAX_WATCHED: usize = 20;

impl Poller {
    pub fn new(forge: Arc<dyn Forge>, me: impl Into<String>, state: PollState) -> Self {
        Self {
            forge,
            me: me.into(),
            state,
            initial_lookback: Duration::days(1),
            concurrency: 4,
            watched_authors: Vec::new(),
            force: HashSet::new(),
            watched: HashSet::new(),
            exclude: ExcludeSet::default(),
            mergeable_recheck: Duration::minutes(5),
            fetched_at: HashMap::new(),
        }
    }

    /// Re-fetch one PR now (webhook-triggered): same diff/normalization path as [`Poller::poll`].
    /// Works for PRs not seen before too (they get a baseline without events).
    pub async fn poll_pr(&mut self, pr: &PrRef) -> Result<PollResult> {
        self.exclude.check(&pr.owner)?;
        // Merged is final: nothing about the PR changes any more that we act on.
        if self
            .state
            .seen
            .get(pr)
            .is_some_and(|d| d.state == PrState::Merged)
        {
            tracing::debug!(%pr, "refresh: PR is merged; not refetching it");
            return Ok(PollResult {
                rate_limit: self.forge.rate_limit(),
                ..PollResult::default()
            });
        }
        let detail = self.forge.pr_detail(pr).await?;
        self.fetched_at.insert(pr.clone(), Utc::now());
        let mut result = PollResult::default();
        let unchanged = self.state.seen.get(pr) == Some(&detail);
        if !unchanged {
            result.events = diff_to_events(self.state.seen.get(pr), &detail, &self.me);
            self.state.seen.insert(pr.clone(), detail.clone());
            result.updated.push(detail);
        }
        result.rate_limit = self.forge.rate_limit();
        Ok(result)
    }

    pub async fn poll(&mut self) -> Result<PollResult> {
        let started = Utc::now();
        // Candidates: PR -> latest known updated_at (None forces a refresh).
        let mut cands: HashMap<PrRef, Option<Timestamp>> = HashMap::new();
        let bump = |m: &mut HashMap<PrRef, Option<Timestamp>>, pr: PrRef, ts: Option<Timestamp>| {
            let e = m.entry(pr).or_insert(ts);
            if let (Some(old), Some(new)) = (*e, ts) {
                *e = Some(old.max(new));
            }
        };

        // PRs matched by a search this cycle (everything else open is "dropped").
        let mut matched: HashSet<PrRef> = HashSet::new();
        for q in PrQuery::ALL {
            for s in self.forge.search_prs(q).await? {
                if !self.exclude.contains(&s.pr.owner) {
                    matched.insert(s.pr.clone());
                    bump(&mut cands, s.pr, Some(s.updated_at));
                }
            }
        }

        for pr in &self.watched {
            if !self.exclude.contains(&pr.owner) {
                matched.insert(pr.clone());
            }
        }

        for login in self.watched_authors.iter().take(MAX_WATCHED) {
            match self.forge.search_by_author(login).await {
                Ok(found) => {
                    for s in found
                        .into_iter()
                        .filter(|s| !self.exclude.contains(&s.pr.owner))
                    {
                        matched.insert(s.pr.clone());
                        bump(&mut cands, s.pr, Some(s.updated_at));
                    }
                }
                Err(e @ ForgeError::RateLimited { .. }) => return Err(e),
                Err(e) => tracing::warn!(%login, error = %e, "author search failed"),
            }
        }

        let since = self
            .state
            .notifications_since
            .unwrap_or(started - self.initial_lookback);
        let mut notifications = self.forge.notifications(since).await?;
        notifications.retain(|n| !self.exclude.contains_repo(&n.repo));
        for n in &notifications {
            // Notifications only refresh PRs that matched; they never pull a PR in by themselves.
            if let Some(pr) = n.pr.as_ref().filter(|p| matched.contains(p)) {
                bump(&mut cands, pr.clone(), Some(n.updated_at));
            }
        }

        // Open PRs we track that fell out of the searches (merged/closed/uninvolved): refresh
        // so closures are detected; still-open ones are dropped below.
        for (pr, d) in &self.state.seen {
            if d.state == PrState::Open
                && !matched.contains(pr)
                && !cands.contains_key(pr)
                && !self.exclude.contains(&pr.owner)
            {
                cands.insert(pr.clone(), None);
            }
        }

        // Watched PRs no search listed: new ones are fetched, known ones only when their
        // `updated_at` moved (a cheap conditional request each).
        let mut probe_errors: Vec<(PrRef, String)> = Vec::new();
        let mut probe: Vec<PrRef> = self
            .watched
            .iter()
            .filter(|pr| !cands.contains_key(*pr) && !self.exclude.contains(&pr.owner))
            .cloned()
            .collect();
        probe.sort();
        for pr in probe {
            if !self.state.seen.contains_key(&pr) {
                cands.insert(pr, None);
                continue;
            }
            match self.forge.pr_updated_at(&pr).await {
                Ok(Some(ts)) => bump(&mut cands, pr, Some(ts)),
                Ok(None) => {
                    cands.insert(pr, None);
                }
                Err(e @ ForgeError::RateLimited { .. }) => return Err(e),
                // Gone: the detail fetch below reports it.
                Err(e) if e.is_not_found() => {
                    cands.insert(pr, None);
                }
                Err(e) => {
                    tracing::warn!(%pr, error = %e, "watched PR check failed");
                    probe_errors.push((pr, e.to_string()));
                }
            }
        }

        for pr in std::mem::take(&mut self.force) {
            if self.state.seen.contains_key(&pr) && cands.contains_key(&pr) {
                cands.insert(pr, None);
            }
        }

        let mut to_fetch: Vec<PrRef> = cands
            .into_iter()
            .filter(|(pr, ts)| match (self.state.seen.get(pr), ts) {
                (None, _) | (Some(_), None) => true,
                (Some(seen), Some(ts)) => *ts > seen.updated_at,
            })
            .map(|(pr, _)| pr)
            .collect();

        // My open PRs whose mergeability may have gone stale (see `mergeable_recheck`).
        let mut recheck: Vec<PrRef> = self
            .state
            .seen
            .iter()
            .filter(|(pr, d)| {
                d.state == PrState::Open
                    && d.author.eq_ignore_ascii_case(&self.me)
                    && matched.contains(*pr)
                    && !to_fetch.contains(pr)
                    // A queued PR changes state (merged, or kicked out) without a reliable
                    // `updated_at` bump: look at it every poll.
                    && (d.merge_queued
                        || self
                            .fetched_at
                            .get(*pr)
                            .is_none_or(|at| started - *at >= self.mergeable_recheck))
            })
            .map(|(pr, _)| pr.clone())
            .collect();
        to_fetch.append(&mut recheck);
        to_fetch.sort();

        // Open PRs whose CI was still pending or red: a check finishing (or a failed job
        // re-run green) does not bump `updated_at`, so look at their checks alone and adopt
        // them when they changed. A forge without a checks call refetches the whole detail.
        let mut settle: Vec<(PrRef, String)> = self
            .state
            .seen
            .iter()
            .filter(|(pr, d)| {
                d.state == PrState::Open
                    && matches!(
                        d.checks.conclusion,
                        ChecksConclusion::Pending | ChecksConclusion::Failure
                    )
                    && matched.contains(*pr)
                    && !to_fetch.contains(pr)
            })
            .map(|(pr, d)| (pr.clone(), d.head_sha.clone()))
            .collect();
        settle.sort();
        let forge = self.forge.clone();
        let checked: Vec<(PrRef, Result<Option<ChecksSummary>>)> = stream::iter(settle)
            .map(|(pr, sha)| {
                let forge = forge.clone();
                async move {
                    let r = forge.pr_checks(&pr, &sha).await;
                    (pr, r)
                }
            })
            .buffered(self.concurrency.max(1))
            .collect()
            .await;
        let mut result = PollResult {
            errors: probe_errors,
            ..PollResult::default()
        };
        for (pr, r) in checked {
            match r {
                Ok(None) => to_fetch.push(pr),
                Ok(Some(checks)) => {
                    let Some(prev) = self.state.seen.get(&pr) else {
                        continue;
                    };
                    if prev.checks == checks {
                        continue;
                    }
                    let mut detail = prev.clone();
                    detail.checks = checks;
                    result
                        .events
                        .extend(diff_to_events(Some(prev), &detail, &self.me));
                    self.state.seen.insert(pr, detail.clone());
                    result.updated.push(detail);
                }
                Err(e @ ForgeError::RateLimited { .. }) => return Err(e),
                Err(e) => {
                    tracing::warn!(%pr, error = %e, "pr_checks failed");
                    result.errors.push((pr, e.to_string()));
                }
            }
        }

        let forge = self.forge.clone();
        let fetched: Vec<(PrRef, Result<PrDetail>)> = stream::iter(to_fetch)
            .map(|pr| {
                let forge = forge.clone();
                async move {
                    let r = forge.pr_detail(&pr).await;
                    (pr, r)
                }
            })
            .buffered(self.concurrency.max(1))
            .collect()
            .await;

        result.notifications = notifications;
        for (pr, r) in fetched {
            match r {
                Ok(detail) => {
                    self.fetched_at.insert(pr.clone(), started);
                    // Still open but no search matches it (archived repos are excluded from
                    // searches; an archived repo's PR is dropped even while the index lags).
                    if detail.state == PrState::Open
                        && (!matched.contains(&pr) || detail.repo_archived)
                    {
                        tracing::info!(
                            %pr, archived = detail.repo_archived,
                            "open PR no longer matches any search; dropping it"
                        );
                        self.state.seen.remove(&pr);
                        result.dropped.push(pr);
                        result.dropped_details.push(detail);
                        continue;
                    }
                    result.events.extend(diff_to_events(
                        self.state.seen.get(&pr),
                        &detail,
                        &self.me,
                    ));
                    self.state.seen.insert(pr, detail.clone());
                    result.updated.push(detail);
                }
                Err(e @ ForgeError::RateLimited { .. }) => return Err(e),
                Err(e)
                    if e.is_not_found()
                        && (!matched.contains(&pr) || self.watched.contains(&pr)) =>
                {
                    tracing::info!(%pr, error = %e, "PR is gone; forgetting it");
                    self.state.seen.remove(&pr);
                    self.fetched_at.remove(&pr);
                    result.gone.push(pr);
                }
                Err(e) => {
                    tracing::warn!(%pr, error = %e, "pr_detail failed");
                    result.errors.push((pr, e.to_string()));
                }
            }
        }
        self.state.notifications_since = Some(started);
        result.rate_limit = self.forge.rate_limit();
        Ok(result)
    }
}
