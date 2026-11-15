//! Auto-resume after a subscription usage limit (`auto_resume_on_limit`, on by default).
//!
//! When claude fails a turn with a Pro/Max usage-limit error, the task gets a pending check
//! (`TaskView.limit_resume_at`). At that time orochi looks at the stored plan limits: while a
//! window is still exhausted it waits again (until just after its reset, at most
//! [`orochi_core::limits::LIMIT_RECHECK`]); otherwise it tells the agent to continue. If that turn hits the limit
//! again, the cycle repeats. A message sent to the task, marking it done or archiving it
//! cancels the wait. In memory only: a daemon restart forgets pending resumes.

use crate::state::AppState;
use orochi_core::limits::limit_check_at;
use orochi_core::{TaskId, Timestamp};
use std::sync::Arc;

/// Sent to the agent once the usage window has reset.
pub(crate) const CONTINUE_AFTER_LIMIT: &str = "Your usage limit has reset. Continue where you \
    left off; check the state of anything you were in the middle of (a command, a push) before \
    redoing it.";

impl AppState {
    /// A usage limit stopped the task's turn (`hint`: the reset time the error carried, if
    /// any). Schedule the check that resumes it, replacing any earlier one.
    pub(crate) fn schedule_limit_resume(
        self: &Arc<Self>,
        task_id: &TaskId,
        hint: Option<Timestamp>,
    ) {
        if !self.config().auto_resume_on_limit {
            return;
        }
        let state = self.clone();
        let task_id = task_id.clone();
        tokio::spawn(async move { state.limit_resume_loop(task_id, hint).await });
    }

    /// Cancel the task's pending auto-resume (a message was sent, the task ended).
    pub(crate) async fn cancel_limit_resume(&self, task_id: &TaskId) {
        if self.store.clear_limit_resume(task_id) {
            self.emit_task_updated_quiet(task_id).await;
        }
    }

    /// The reset the stored plan limits (or the error) point at, if a window is exhausted.
    async fn limit_reset(&self, hint: Option<Timestamp>, now: Timestamp) -> Option<Timestamp> {
        let stored = match self.store.plan_limits().await {
            Ok(l) => l.and_then(|l| l.blocked_until(now)),
            Err(e) => {
                tracing::debug!(error = %e, "reading plan limits failed");
                None
            }
        };
        stored.or(hint.filter(|h| *h > now))
    }

    async fn limit_resume_loop(self: Arc<Self>, task_id: TaskId, hint: Option<Timestamp>) {
        loop {
            let now = orochi_core::now();
            let at = limit_check_at(self.limit_reset(hint, now).await, now);
            let gen = self.store.set_limit_resume(&task_id, at);
            self.emit_task_updated_quiet(&task_id).await;
            tokio::time::sleep((at - now).to_std().unwrap_or_default()).await;
            if self.store.limit_resume(&task_id).map(|(g, _)| g) != Some(gen) {
                return; // cancelled or superseded
            }
            // Still exhausted on record (another session may have refreshed the limits): wait
            // again. Otherwise the reset has passed, or nothing says when it is and the 30
            // minute cap is up: retrying is the check (a turn that hits the limit again
            // schedules the next one).
            let now = orochi_core::now();
            if self.limit_reset(hint, now).await.is_none() {
                break;
            }
        }
        self.store.clear_limit_resume(&task_id);
        match self.store.get_task(&task_id).await {
            Ok(t) if t.done_at.is_none() && t.archived_at.is_none() => {}
            _ => {
                self.emit_task_updated_quiet(&task_id).await;
                return;
            }
        }
        if self.session_handle(&task_id).is_some_and(|h| h.running()) {
            self.emit_task_updated_quiet(&task_id).await;
            return;
        }
        tracing::info!(%task_id, "usage limit reset: resuming the task");
        if let Err(e) = self
            .send_message_automated(&task_id, CONTINUE_AFTER_LIMIT.to_string())
            .await
        {
            tracing::warn!(%task_id, error = %e, "resume after usage limit failed");
            self.emit_task_updated_quiet(&task_id).await;
        }
    }
}
