//! Targeted PR refreshes from change hints (octobot changes, webhook deliveries): what a hint is
//! worth, per-PR coalescing, lazy (dirty) refresh of PRs nothing depends on, and the forge
//! traffic counters shown in `ForgeStatus.activity`.
//!
//! A hint never refetches at once. It opens (or extends) a per-PR burst; the refresh runs once
//! the PR has been quiet for `Timing::refresh_quiet`, or `Timing::refresh_max_wait` after the
//! burst began when hints keep coming. Hints arriving while that refresh runs open the next
//! burst, so at most one refresh per PR waits at any time.

use crate::forge::ForgeRuntime;
use crate::state::{lock, AppState};
use crate::webhook::Target;
use orochi_core::{ForgeActivity, InboxGroup, PrKey, PrRole, PrState, PullRequest};
use orochi_forge::{ApiCalls, PrRef};
use std::collections::{HashSet, VecDeque};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::time::Instant;

/// What a hint is worth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HintClass {
    /// May change inbox, rule or review state: refetch (coalesced).
    Refresh,
    /// Only changes things the inbox and the rules never look at (labels, assignees,
    /// milestones, ...): mark the PR dirty, refetch when it is opened or at the next poll.
    Dirty,
}

/// Classify a hint by its GitHub event name and action. Unknown actions refresh.
pub fn classify(event: &str, action: &str) -> HintClass {
    match (event, action) {
        (
            "pull_request",
            "labeled"
            | "unlabeled"
            | "assigned"
            | "unassigned"
            | "milestoned"
            | "demilestoned"
            | "locked"
            | "unlocked"
            | "auto_merge_enabled"
            | "auto_merge_disabled",
        ) => HintClass::Dirty,
        // `enqueued` / `dequeued` (the merge queue) are refetched: a linked task's status
        // reads "in merge queue" from the PR, and a poll only refetches what `updated_at` dates.
        // Every check run fires `created` then `completed`; only completion can finish CI.
        ("check_run" | "check_suite", a) if !a.is_empty() && a != "completed" => HintClass::Dirty,
        _ => HintClass::Refresh,
    }
}

/// Whether a hint about a PR we do not mirror could make it one of mine (only the searches
/// pull PRs in: author, assignee, review requested, reviewed by me). Anything else about an
/// untracked PR (comments, labels, CI) is dropped instead of costing a full poll.
pub fn may_involve_me(event: &str, action: &str) -> bool {
    matches!(
        (event, action),
        (
            "pull_request",
            "opened" | "reopened" | "review_requested" | "ready_for_review" | "assigned" | ""
        ) | ("pull_request_review", "submitted" | "")
    )
}

/// A per-minute sliding hour of counts.
#[derive(Debug, Default)]
pub(crate) struct HourWindow {
    buckets: VecDeque<(u64, u32)>,
}

impl HourWindow {
    fn prune(&mut self, minute: u64) {
        while self.buckets.front().is_some_and(|(m, _)| m + 60 <= minute) {
            self.buckets.pop_front();
        }
    }

    pub(crate) fn add(&mut self, minute: u64, n: u32) {
        self.prune(minute);
        match self.buckets.back_mut() {
            Some((m, c)) if *m == minute => *c = c.saturating_add(n),
            _ => self.buckets.push_back((minute, n)),
        }
    }

    pub(crate) fn total(&mut self, minute: u64) -> u32 {
        self.prune(minute);
        self.buckets.iter().map(|(_, c)| *c).sum()
    }
}

/// Counters behind `ForgeStatus.activity` (the hour windows need more than the wire type).
#[derive(Debug)]
pub(crate) struct ActivityState {
    start: Instant,
    polls: HourWindow,
    refreshes: HourWindow,
    api: HourWindow,
    /// The client's counters at the last reading.
    last_api: ApiCalls,
}

impl Default for ActivityState {
    fn default() -> Self {
        Self {
            start: Instant::now(),
            polls: HourWindow::default(),
            refreshes: HourWindow::default(),
            api: HourWindow::default(),
            last_api: ApiCalls::default(),
        }
    }
}

/// What happened, for [`AppState::note_activity`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Traffic {
    Poll,
    Refresh,
}

impl ActivityState {
    fn minute(&self) -> u64 {
        Instant::now()
            .saturating_duration_since(self.start)
            .as_secs()
            / 60
    }
}

/// Most PRs with a refresh waiting at once. Hints for more are not queued one by one: they are
/// covered together by [`AppState::refresh_overflow`].
const MAX_PENDING: usize = 1000;

/// What became of a hint given to [`AppState::enqueue`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Queued {
    /// It started a new burst (and its waiter).
    New,
    /// It joined the PR's pending burst.
    Joined,
    /// Too many PRs are pending: the overflow pass covers it.
    Overflow,
}

/// A burst of hints for one PR, waiting to go quiet.
#[derive(Debug, Clone)]
pub(crate) struct Pending {
    first: Instant,
    last: Instant,
    /// Some hint of the burst asked for a refetch (not just "mark dirty").
    refresh: bool,
    /// Some hint could make an untracked PR one of mine.
    involve: bool,
    /// Refetch even if nothing depends on the PR (a follow-up after a push).
    force: bool,
    /// What opened the burst, for [`orochi_forge::api_log`].
    why: String,
}

/// Coalescing key: forge plus the PR, case-folded (hints and the store may disagree on case).
fn queue_key(forge: &str, pr: &PrRef) -> (String, PrRef) {
    (
        forge.to_string(),
        PrRef::new(
            pr.owner.to_ascii_lowercase(),
            pr.repo.to_ascii_lowercase(),
            pr.number,
        ),
    )
}

impl AppState {
    /// Update `rt`'s activity counters (and the API request rate from its client) and publish
    /// the status.
    pub(crate) fn note_activity(&self, rt: &ForgeRuntime, what: Traffic) {
        let calls = rt.client_api_calls();
        let mut a = lock(&rt.activity);
        let minute = a.minute();
        let delta = calls.requests.saturating_sub(a.last_api.requests);
        a.last_api = calls;
        a.api.add(minute, delta.min(u32::MAX as u64) as u32);
        match what {
            Traffic::Poll => a.polls.add(minute, 1),
            Traffic::Refresh => a.refreshes.add(minute, 1),
        }
        let (polls, refreshes, api) = (
            a.polls.total(minute),
            a.refreshes.total(minute),
            a.api.total(minute),
        );
        drop(a);
        self.set_forge_status(rt, |s| {
            let x = &mut s.activity;
            match what {
                Traffic::Poll => x.polls += 1,
                Traffic::Refresh => x.refreshes += 1,
            }
            x.polls_last_hour = polls;
            x.refreshes_last_hour = refreshes;
            x.api_requests += delta;
            x.api_requests_last_hour = api;
            x.api_not_modified = calls.not_modified.max(x.api_not_modified);
        });
    }

    /// Bump hint counters without publishing (they ride along with the next status event).
    fn count_hint(rt: &ForgeRuntime, f: impl FnOnce(&mut ForgeActivity)) {
        rt.with_status(|s| f(&mut s.activity));
    }

    /// Queue a coalesced refresh for each PR of a hint. Returns how many PRs started a new burst.
    pub(crate) fn queue_forge_refresh(self: &Arc<Self>, forge: &str, t: Target) -> usize {
        let Some(rt) = self.forge_runtime(forge) else {
            return 0;
        };
        let why = match t.action.as_str() {
            "" => format!("hint {}", t.event),
            a => format!("hint {}.{a}", t.event),
        };
        if rt.cfg.is_excluded(&t.owner) {
            tracing::info!(forge, owner = %t.owner, %why, "refresh hint ignored: owner excluded");
            return 0;
        }
        let class = if t.repeated {
            HintClass::Dirty
        } else {
            classify(&t.event, &t.action)
        };
        let involve = !t.repeated && may_involve_me(&t.event, &t.action);
        let mut started = 0;
        for n in &t.numbers {
            Self::count_hint(&rt, |a| a.hints += 1);
            let pr = PrRef::new(&t.owner, &t.repo, *n);
            if class == HintClass::Dirty {
                Self::count_hint(&rt, |a| a.hints_ignored += 1);
            }
            let label = pr.to_string();
            if !t.repeated && t.event == "check_run" && t.action == "completed" {
                self.verify_check_hint(&rt, pr.clone());
            }
            match self.enqueue(&rt, pr, class == HintClass::Refresh, involve, false, &why) {
                Queued::New => {
                    started += 1;
                    let quiet = rt.timing().refresh_quiet;
                    match class {
                        HintClass::Refresh => tracing::info!(forge, pr = %label, %why,
                            "refresh hint: refetch queued once the PR is quiet for {quiet:?}"),
                        HintClass::Dirty => tracing::info!(forge, pr = %label, %why,
                            "refresh hint: no refetch needed; the PR will be marked to refetch lazily"),
                    }
                }
                Queued::Joined => {
                    Self::count_hint(&rt, |a| a.hints_coalesced += 1);
                    tracing::info!(forge, pr = %label, %why,
                        "refresh hint coalesced into the PR's pending refresh");
                }
                Queued::Overflow => {
                    Self::count_hint(&rt, |a| a.hints_coalesced += 1);
                    tracing::debug!(forge, pr = %label, %why,
                        "refresh hint left to the overflow pass");
                }
            }
        }
        started
    }

    /// A check run of `pr` completed: make sure the mirror ends up showing it. The hint's
    /// refetch can read GitHub before the run's result is visible, and no further hint comes
    /// until something else changes (octobot hints only failed runs and whole suites), so a
    /// `ci_status` wait could sit on a failure for the rest of the suite. At each of
    /// [`crate::forge::Timing::check_followups`], if the stored checks still show no more
    /// completed runs than at the hint, refetch once more. Driven by the hint, not a poll: it
    /// stops as soon as the result shows, and after the last follow-up.
    fn verify_check_hint(self: &Arc<Self>, rt: &Arc<ForgeRuntime>, pr: PrRef) {
        let state = self.clone();
        let rt = rt.clone();
        let mut stop = self.shutdown.subscribe();
        let watch = queue_key(&rt.cfg.id, &pr);
        let task = tokio::spawn(async move {
            let key = PrKey::new(&rt.cfg.id, &pr.owner, &pr.repo, pr.number);
            let Some(before) = state.completed_checks(&key).await else {
                return; // Not mirrored: nothing waits on it.
            };
            let start = Instant::now();
            for at in rt.timing().check_followups {
                tokio::select! {
                    _ = tokio::time::sleep_until(start + at) => {}
                    _ = stop.wait_for(|v| *v) => return,
                    _ = rt.retired() => return,
                }
                // Done once the run shows, or a new push replaced the commit it ran on.
                match state.completed_checks(&key).await {
                    Some((sha, n)) if sha == before.0 && n <= before.1 => {}
                    _ => return,
                }
                tracing::info!(forge = %rt.cfg.id, %pr, after = ?at,
                    "check run hint: the mirror does not show it yet; refetching");
                state.enqueue(&rt, pr.clone(), true, false, true, "check run follow-up");
            }
        });
        // One watch per PR: a newer hint's takes over, with what the mirror shows by then.
        let mut watches = lock(&self.check_watches);
        watches.retain(|_, w| !w.is_finished());
        if let Some(old) = watches.insert(watch, task.abort_handle()) {
            old.abort();
        }
    }

    /// Cover every hint that did not fit the queue with one poll that refetches all open
    /// mirrored PRs (and, as every poll does, finds PRs not mirrored yet). Hints arriving once
    /// that poll has begun arm the next one.
    fn refresh_overflow(self: &Arc<Self>, rt: &Arc<ForgeRuntime>) {
        rt.refetch_all.store(true, Ordering::SeqCst);
        if rt.overflow_timer.swap(true, Ordering::SeqCst) {
            return;
        }
        tracing::warn!(forge = %rt.cfg.id,
            "too many PRs waiting for a refresh; refetching all open ones at once");
        let state = self.clone();
        let rt = rt.clone();
        let mut stop = self.shutdown.subscribe();
        tokio::spawn(async move {
            tokio::select! {
                _ = tokio::time::sleep(rt.timing().refresh_quiet) => {}
                _ = stop.wait_for(|v| *v) => return,
                _ = rt.retired() => return,
            }
            rt.overflow_timer.store(false, Ordering::SeqCst);
            state.fallback_poll(&rt).await;
        });
    }

    /// Completed (not pending) checks of the stored detail of `key`; `None` if not mirrored.
    async fn completed_checks(&self, key: &PrKey) -> Option<(String, u32)> {
        let d = self.mirrored_pr(key).await.ok()??;
        Some((
            d.head_sha.clone(),
            d.checks.total.saturating_sub(d.checks.pending),
        ))
    }

    /// Re-check a PR after `delay` even if no hint arrives (state GitHub may change a moment
    /// after a push without telling anyone, like dismissing stale approvals).
    pub(crate) fn schedule_followup(self: &Arc<Self>, rt: &Arc<ForgeRuntime>, pr: PrRef) {
        let delay = rt.timing().refresh_max_wait;
        let state = self.clone();
        let rt = rt.clone();
        let mut stop = self.shutdown.subscribe();
        tokio::spawn(async move {
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = stop.wait_for(|v| *v) => return,
            }
            state.enqueue(&rt, pr, true, false, true, "push follow-up");
        });
    }

    /// Add a hint to the PR's burst, starting one (and its waiter) when there is none.
    fn enqueue(
        self: &Arc<Self>,
        rt: &Arc<ForgeRuntime>,
        pr: PrRef,
        refresh: bool,
        involve: bool,
        force: bool,
        why: &str,
    ) -> Queued {
        let key = queue_key(&rt.cfg.id, &pr);
        let now = Instant::now();
        {
            let mut q = lock(&self.webhook_pending);
            if let Some(p) = q.get_mut(&key) {
                p.last = now;
                p.refresh |= refresh;
                p.involve |= involve;
                p.force |= force;
                return Queued::Joined;
            }
            if q.len() >= MAX_PENDING {
                drop(q);
                self.refresh_overflow(rt);
                return Queued::Overflow;
            }
            q.insert(
                key.clone(),
                Pending {
                    first: now,
                    last: now,
                    refresh,
                    involve,
                    force,
                    why: why.to_string(),
                },
            );
        }
        let state = self.clone();
        let rt = rt.clone();
        let mut stop = self.shutdown.subscribe();
        tokio::spawn(async move {
            let t = rt.timing();
            loop {
                let Some(p) = lock(&state.webhook_pending).get(&key).cloned() else {
                    return;
                };
                let due = (p.last + t.refresh_quiet).min(p.first + t.refresh_max_wait);
                if Instant::now() >= due {
                    break;
                }
                tokio::select! {
                    _ = tokio::time::sleep_until(due) => {}
                    _ = stop.wait_for(|v| *v) => return,
                    _ = rt.retired() => return,
                }
            }
            // Forget the burst first so hints arriving mid-fetch open the next one.
            let Some(p) = lock(&state.webhook_pending).remove(&key) else {
                return;
            };
            let why = p.why.clone();
            orochi_forge::api_log::scope(why, state.run_refresh(&rt, pr, p)).await;
        });
        Queued::New
    }

    /// The end of a burst: refetch, mark dirty, fall back to a full poll, or drop it.
    async fn run_refresh(self: &Arc<Self>, rt: &Arc<ForgeRuntime>, pr: PrRef, p: Pending) {
        let key = PrKey::new(&rt.cfg.id, &pr.owner, &pr.repo, pr.number);
        let row = match self.store.find_pr(&key).await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(error = %e, "refresh: reading the PR failed");
                return;
            }
        };
        let forge = rt.cfg.id.as_str();
        let why = p.why.as_str();
        let Some(row) = row else {
            // Not mirrored: only worth a (gated) full poll when it could become mine.
            if p.involve {
                tracing::info!(forge, %pr, why,
                    "refresh: PR not tracked but may now involve me; checking with a poll");
                self.refresh_pr(&rt.cfg.id, pr).await;
            } else {
                tracing::info!(forge, %pr, why, "refresh dropped: PR not tracked");
            }
            return;
        };
        // The store's spelling is the poller's.
        let canon = PrRef::new(&row.owner, &row.repo, row.number);
        let live = p.force
            || self
                .live_prs(std::slice::from_ref(&row))
                .await
                .contains(&row.key());
        if !p.refresh || !live {
            if p.refresh {
                Self::count_hint(rt, |a| a.hints_deferred += 1);
                tracing::info!(forge, %pr, why,
                    "refresh deferred: nothing depends on the PR now; marked to refetch lazily");
            } else {
                tracing::info!(forge, %pr, why, "refresh: PR marked to refetch lazily");
            }
            if let Err(e) = self.store.set_pr_dirty(&row.key(), true).await {
                tracing::warn!(error = %e, "marking the PR dirty failed");
            }
            self.publish_dirty_count(rt).await;
            return;
        }
        tracing::info!(forge, pr = %canon, why, "refresh: refetching the PR");
        self.refresh_pr(&rt.cfg.id, canon).await;
    }

    /// Refresh the `dirty_prs` count in the forge status.
    pub(crate) async fn publish_dirty_count(&self, rt: &ForgeRuntime) {
        let n = self
            .store
            .dirty_prs(&rt.cfg.id)
            .await
            .map(|v| v.len() as u32)
            .unwrap_or_default();
        self.set_forge_status(rt, |s| s.activity.dirty_prs = n);
    }

    /// Those of `prs` something depends on right now, so a change must be refetched at once:
    /// mine or reviewed by me (respond / re-review rules), my review requested, in the inbox
    /// (team requests, my PRs that need me), or linked to a live task (rules wake it).
    pub(crate) async fn live_prs(&self, prs: &[PullRequest]) -> HashSet<PrKey> {
        let mut out: HashSet<PrKey> = prs
            .iter()
            .filter(|p| {
                p.state == PrState::Open
                    && (matches!(p.my_role, PrRole::Author | PrRole::Reviewer)
                        || p.review_requested)
            })
            .map(PullRequest::key)
            .collect();
        let rest: Vec<PrKey> = prs
            .iter()
            .map(PullRequest::key)
            .filter(|k| !out.contains(k))
            .collect();
        if rest.is_empty() {
            return out;
        }
        match self.store.inbox_pr_keys().await {
            Ok(inbox) => {
                let inbox: HashSet<PrKey> = inbox
                    .into_iter()
                    .filter(|(_, g)| *g != InboxGroup::Watching)
                    .map(|(k, _)| k)
                    .collect();
                out.extend(rest.iter().filter(|k| inbox.contains(k)).cloned());
            }
            // Unknown: refetch rather than miss something.
            Err(_) => out.extend(rest.iter().cloned()),
        }
        let rest: Vec<PrKey> = rest.into_iter().filter(|k| !out.contains(k)).collect();
        match self.store.prs_with_live_tasks(&rest).await {
            Ok(t) => out.extend(t),
            Err(_) => out.extend(rest),
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hint_classes() {
        for a in [
            "labeled",
            "unlabeled",
            "assigned",
            "unassigned",
            "milestoned",
        ] {
            assert_eq!(classify("pull_request", a), HintClass::Dirty, "{a}");
        }
        for a in [
            "opened",
            "synchronize",
            "edited",
            "closed",
            "review_requested",
            "ready_for_review",
            "enqueued",
            "dequeued",
            "",
        ] {
            assert_eq!(classify("pull_request", a), HintClass::Refresh, "{a}");
        }
        assert_eq!(
            classify("pull_request_review", "dismissed"),
            HintClass::Refresh
        );
        assert_eq!(classify("issue_comment", "created"), HintClass::Refresh);
        assert_eq!(classify("check_run", "created"), HintClass::Dirty);
        assert_eq!(classify("check_run", "completed"), HintClass::Refresh);
        assert!(may_involve_me("pull_request", "review_requested"));
        assert!(may_involve_me("pull_request_review", "submitted"));
        assert!(!may_involve_me("issue_comment", "created"));
        assert!(!may_involve_me("pull_request", "labeled"));
        assert!(!may_involve_me("pull_request", "synchronize"));
    }

    #[test]
    fn hour_window_slides() {
        let mut w = HourWindow::default();
        w.add(0, 5);
        w.add(0, 1);
        w.add(30, 2);
        assert_eq!(w.total(30), 8);
        assert_eq!(w.total(59), 8);
        assert_eq!(w.total(60), 2);
        assert_eq!(w.total(90), 0);
    }
}
