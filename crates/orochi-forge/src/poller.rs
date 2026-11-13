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
            exclude: ExcludeSet::default(),
        }
    }

    /// Re-fetch one PR now (webhook-triggered): same diff/normalization path as [`Poller::poll`].
    /// Works for PRs not seen before too (they get a baseline without events).
    pub async fn poll_pr(&mut self, pr: &PrRef) -> Result<PollResult> {
        self.exclude.check(&pr.owner)?;
        let detail = self.forge.pr_detail(pr).await?;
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
        to_fetch.sort();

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

        let mut result = PollResult {
            notifications,
            ..PollResult::default()
        };
        for (pr, r) in fetched {
            match r {
                Ok(detail) => {
                    // Still open but no search matches it (archived repos are excluded from
                    // searches; an archived repo's PR is dropped even while the index lags).
                    if detail.state == PrState::Open
                        && (!matched.contains(&pr) || detail.repo_archived)
                    {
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
                Err(e) if e.is_not_found() && !matched.contains(&pr) => {
                    tracing::info!(%pr, error = %e, "PR is gone; forgetting it");
                    self.state.seen.remove(&pr);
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
