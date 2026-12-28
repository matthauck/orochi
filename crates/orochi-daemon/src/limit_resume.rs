//! Auto-resume after a subscription usage limit (`auto_resume_on_limit`, on by default;
//! per task with `PATCH /api/tasks/:id {"auto_resume": bool | null}`).
//!
//! When claude fails a turn with a Pro/Max usage-limit error, the task gets a pending check
//! (`TaskView.limit_resume_at`). At that time orochi looks at the stored plan limits: while a
//! window is still exhausted it waits again (until just after its reset, at most
//! [`orochi_core::limits::LIMIT_RECHECK`]); otherwise it tells the agent to continue. If that turn hits the limit
//! again, the cycle repeats. A message sent to the task, marking it done or archiving it
//! cancels the wait. The next check is also saved on the task, so a daemon restart schedules
//! it again ([`AppState::restore_limit_resumes`]); one whose time passed while the daemon was
//! down is checked right away.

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
        // Before the first await, so a cancel from here on reaches this wait.
        let gen = self.store.begin_limit_resume(task_id);
        let state = self.clone();
        let task_id = task_id.clone();
        tokio::spawn(async move {
            if state.auto_resume_enabled(&task_id).await {
                state.limit_resume_loop(task_id, gen, hint, None).await;
            } else {
                state.store.end_limit_resume(&task_id, gen);
            }
        });
    }

    /// At startup: schedule again the pending resumes saved before the daemon stopped (they
    /// only lived in memory with it). A saved check time that has passed is checked now.
    pub(crate) async fn restore_limit_resumes(self: &Arc<Self>) {
        let saved = match self.store.saved_limit_resumes().await {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(error = %e, "reading saved usage-limit resumes failed");
                return;
            }
        };
        let saved: Vec<_> = saved
            .into_iter()
            .map(|(task_id, at)| {
                let gen = self.store.begin_limit_resume(&task_id);
                (task_id, gen, at)
            })
            .collect();
        for (task_id, gen, at) in saved {
            if !self.auto_resume_enabled(&task_id).await {
                self.store.end_limit_resume(&task_id, gen);
                self.save_limit_resume(&task_id, None).await;
                continue;
            }
            tracing::info!(%task_id, %at, "restoring the usage-limit auto-resume");
            let state = self.clone();
            tokio::spawn(
                async move { state.limit_resume_loop(task_id, gen, None, Some(at)).await },
            );
        }
    }

    async fn save_limit_resume(&self, task_id: &TaskId, at: Option<Timestamp>) {
        if let Err(e) = self.store.save_limit_resume(task_id, at).await {
            tracing::warn!(%task_id, error = %e, "saving the usage-limit resume failed");
        }
    }

    /// The task's own `auto_resume`, else the config's `auto_resume_on_limit`.
    async fn auto_resume_enabled(&self, task_id: &TaskId) -> bool {
        match self.store.get_task(task_id).await {
            Ok(t) => t
                .auto_resume
                .unwrap_or_else(|| self.config().auto_resume_on_limit),
            Err(_) => false,
        }
    }

    /// Cancel the task's pending auto-resume (a message was sent, the task ended, it was
    /// turned off).
    pub(crate) async fn cancel_limit_resume(&self, task_id: &TaskId) {
        let had = self.store.clear_limit_resume(task_id);
        self.save_limit_resume(task_id, None).await;
        if had {
            self.emit_task_updated_quiet(task_id).await;
        }
    }

    /// `PATCH /api/tasks/:id` `auto_resume`: set (or with `None` clear back to the config
    /// default) the task's override. Turning it off cancels a pending resume. Not a claude
    /// flag, so the session is left alone.
    pub(crate) async fn set_task_auto_resume(
        &self,
        task_id: &TaskId,
        value: Option<bool>,
    ) -> crate::error::ApiResult<()> {
        let patch = orochi_store::TaskPatch {
            auto_resume: Some(value),
            ..Default::default()
        };
        self.store.update_task(task_id, &patch).await?;
        if !self.auto_resume_enabled(task_id).await {
            self.store.clear_limit_resume(task_id);
            self.save_limit_resume(task_id, None).await;
        }
        self.emit_task_updated_quiet(task_id).await;
        Ok(())
    }

    /// The vendor whose limits govern the task: its latest session's harness (a task keeps its
    /// vendor), else what its model implies. A codex usage limit never pauses or resumes a
    /// claude task, and the other way round.
    pub(crate) async fn task_vendor_now(&self, task_id: &TaskId) -> orochi_core::Vendor {
        if let Ok(Some(s)) = self.store.latest_session_for_task(task_id).await {
            return crate::tasks::harness_vendor(&s.harness);
        }
        match self.store.get_task(task_id).await {
            Ok(t) => self.task_vendor(&t),
            Err(_) => orochi_core::Vendor::Anthropic,
        }
    }

    /// The reset the stored plan limits (or the error) point at, if a window is exhausted.
    pub(crate) async fn limit_reset(
        &self,
        task_id: &TaskId,
        hint: Option<Timestamp>,
        now: Timestamp,
    ) -> Option<Timestamp> {
        let vendor = self.task_vendor_now(task_id).await;
        let stored = match self.store.plan_limits_for(vendor).await {
            Ok(l) => l.and_then(|l| l.blocked_until(now)),
            Err(e) => {
                tracing::debug!(error = %e, "reading plan limits failed");
                None
            }
        };
        stored.or(hint.filter(|h| *h > now))
    }

    /// `gen`: this wait ([`orochi_store::Store::begin_limit_resume`]); it ends as soon as that
    /// is no longer live, checked after every await. `first`: the first check time, when
    /// restoring a saved resume (else it is worked out from the limits and `hint`).
    async fn limit_resume_loop(
        self: Arc<Self>,
        task_id: TaskId,
        gen: u64,
        hint: Option<Timestamp>,
        mut first: Option<Timestamp>,
    ) {
        loop {
            let now = orochi_core::now();
            let at = match first.take() {
                Some(at) => at.max(now),
                None => limit_check_at(self.limit_reset(&task_id, hint, now).await, now),
            };
            if !self.store.arm_limit_resume(&task_id, gen, Some(at)) {
                return; // cancelled or superseded
            }
            self.save_limit_resume(&task_id, Some(at)).await;
            if !self.store.limit_resume_live(&task_id, gen) {
                // Cancelled (or superseded) while saving: don't leave this one on record.
                if self.store.limit_resume(&task_id).is_none() {
                    self.save_limit_resume(&task_id, None).await;
                }
                return;
            }
            self.emit_task_updated_quiet(&task_id).await;
            tokio::time::sleep((at - now).to_std().unwrap_or_default()).await;
            if !self.store.limit_resume_live(&task_id, gen) {
                return; // cancelled or superseded
            }
            // Still exhausted on record (another session may have refreshed the limits): wait
            // again. Otherwise the reset has passed, or nothing says when it is and the 30
            // minute cap is up: retrying is the check (a turn that hits the limit again
            // schedules the next one).
            let now = orochi_core::now();
            if self.limit_reset(&task_id, hint, now).await.is_none() {
                break;
            }
        }
        // No check is pending any more, but the wait stays live until the message is out.
        if !self.store.arm_limit_resume(&task_id, gen, None) {
            return;
        }
        self.save_limit_resume(&task_id, None).await;
        self.emit_task_updated_quiet(&task_id).await;
        self.continue_after_limit(&task_id, gen).await;
        self.store.end_limit_resume(&task_id, gen);
    }

    /// Tell the agent to go on, if the task still wants that.
    async fn continue_after_limit(self: &Arc<Self>, task_id: &TaskId, gen: u64) {
        if !self.auto_resume_enabled(task_id).await {
            return;
        }
        match self.store.get_task(task_id).await {
            Ok(t) if t.done_at.is_none() && t.archived_at.is_none() => {}
            _ => return,
        }
        if self.session_handle(task_id).is_some_and(|h| h.running()) {
            return;
        }
        tracing::info!(%task_id, "usage limit reset: resuming the task");
        if let Err(e) = self
            .send_limit_resume(task_id, gen, CONTINUE_AFTER_LIMIT.to_string())
            .await
        {
            tracing::warn!(%task_id, error = %e, "resume after usage limit failed");
            self.emit_task_updated_quiet(task_id).await;
        }
    }
}
