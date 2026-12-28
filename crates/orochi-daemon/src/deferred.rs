//! Messages that go out when the usage window resets (`POST /api/tasks/:id/messages` with
//! `at_reset`): the user stops short of the plan's limit (or of paying for overage) and still
//! gets the work going again as soon as the next window opens.
//!
//! The message is recorded at once as a `queued` user message with `deliver_at` (the soonest
//! reset of the task's vendor, [`orochi_core::PlanLimits::next_reset`]) and held here until
//! then. At that time, if the stored limits still show a window exhausted, it waits again like
//! the usage-limit auto-resume; otherwise it is handed to the task's session like a message
//! sent while the task was starting: delivered as a turn, or held behind a running one. It
//! can be withdrawn until then. The transcript is the record, so a restart schedules pending
//! ones again ([`AppState::restore_deferred`]); a task done or archived meanwhile gets nothing.

use crate::error::{ApiError, ApiResult};
use crate::state::{lock, AppState};
use orochi_core::limits::{limit_check_at, LIMIT_GRACE};
use orochi_core::transcript::{SystemLevel, WithdrawReason};
use orochi_core::{Event, TaskId, Timestamp, TranscriptEntry, TranscriptKind};
use std::sync::Arc;

impl AppState {
    /// Record `text` to be sent when the task's next usage window opens. `409` when no
    /// coming reset is known (the limits are learned from the agent's turns) or the task is
    /// done.
    pub async fn send_message_at_reset(
        self: &Arc<Self>,
        task_id: &TaskId,
        text: String,
        attachment_ids: &[String],
        pasted: Vec<orochi_core::TextSpan>,
    ) -> ApiResult<(bool, TranscriptEntry)> {
        if text.trim().is_empty() && attachment_ids.is_empty() {
            return Err(ApiError::BadRequest("text must not be empty".into()));
        }
        let task = self.store.get_task(task_id).await?;
        if task.done_at.is_some() || task.archived_at.is_some() {
            return Err(ApiError::Conflict("the task is done".into()));
        }
        let now = orochi_core::now();
        let vendor = self.task_vendor_now(task_id).await;
        let at = self
            .store
            .plan_limits_for(vendor)
            .await?
            .and_then(|l| l.next_reset(now))
            .ok_or_else(|| {
                ApiError::Conflict(
                    "no coming usage-window reset is known yet (orochi learns them from the \
                     agent's turns); send the message normally"
                        .into(),
                )
            })?;
        let (attachments, _) = self.resolve_attachments(task_id, attachment_ids).await?;
        let pasted = orochi_core::normalize_spans(&text, pasted);
        let session = self
            .store
            .latest_session_for_task(task_id)
            .await?
            .map(|s| s.id);
        let entry = self
            .store
            .append_transcript(
                task_id,
                session.as_ref(),
                TranscriptKind::UserMessage {
                    text: text.clone(),
                    queued: true,
                    withdrawn: false,
                    steered: false,
                    attachments,
                    pasted,
                    notice: None,
                    from_task: None,
                    deliver_at: Some(at),
                },
            )
            .await?;
        self.publish(Event::TranscriptAppended {
            entry: entry.clone(),
        });
        // The user said when the work goes on: a pending usage-limit "continue" would only
        // come first.
        self.cancel_limit_resume(task_id).await;
        self.schedule_deferred(task_id.clone(), entry.seq, text, at);
        self.emit_task_updated_quiet(task_id).await;
        Ok((true, entry))
    }

    /// At startup: schedule again the messages still waiting for their reset (a time that
    /// passed while the daemon was down is checked now). Public for tests.
    #[doc(hidden)]
    pub async fn restore_deferred(self: &Arc<Self>) {
        let entries = match self.store.scheduled_messages().await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "reading scheduled messages failed");
                return;
            }
        };
        for e in entries {
            if let TranscriptKind::UserMessage {
                text,
                deliver_at: Some(at),
                ..
            } = e.kind
            {
                self.schedule_deferred(e.task_id.clone(), e.seq, text, at);
            }
        }
    }

    fn schedule_deferred(self: &Arc<Self>, task_id: TaskId, seq: u64, text: String, at: Timestamp) {
        lock(&self.deferred)
            .entry(task_id.clone())
            .or_default()
            .push((seq, text));
        tokio::spawn(self.clone().deferred_wait(task_id, seq, at));
    }

    /// Take a message out of the deferred ones (to deliver or withdraw it).
    pub(crate) fn take_deferred(&self, task_id: &TaskId, seq: u64) -> Option<(u64, String)> {
        let mut map = lock(&self.deferred);
        let list = map.get_mut(task_id)?;
        let i = list.iter().position(|(s, _)| *s == seq)?;
        let item = list.remove(i);
        if list.is_empty() {
            map.remove(task_id);
        }
        Some(item)
    }

    fn is_deferred(&self, task_id: &TaskId, seq: u64) -> bool {
        lock(&self.deferred)
            .get(task_id)
            .is_some_and(|l| l.iter().any(|(s, _)| *s == seq))
    }

    /// Wait for the reset, then deliver. Boxed: delivery may start a session.
    fn deferred_wait(
        self: Arc<Self>,
        task_id: TaskId,
        seq: u64,
        at: Timestamp,
    ) -> futures::future::BoxFuture<'static, ()> {
        Box::pin(async move {
            let mut wake = at + LIMIT_GRACE;
            loop {
                let now = orochi_core::now();
                tokio::time::sleep((wake - now).to_std().unwrap_or_default()).await;
                if !self.is_deferred(&task_id, seq) {
                    return; // withdrawn
                }
                let now = orochi_core::now();
                match self.limit_reset(&task_id, None, now).await {
                    Some(r) => wake = limit_check_at(Some(r), now),
                    None => break,
                }
            }
            let live = matches!(
                self.store.get_task(&task_id).await,
                Ok(t) if t.done_at.is_none() && t.archived_at.is_none()
            );
            if !live {
                if let Some(item) = self.take_deferred(&task_id, seq) {
                    self.withdraw_entries(&task_id, vec![item], WithdrawReason::SessionEnded)
                        .await;
                    self.emit_task_updated_quiet(&task_id).await;
                }
                return;
            }
            tracing::info!(%task_id, seq, "usage window reset: sending the scheduled message");
            if let Err(e) = self.release_deferred(&task_id, seq).await {
                tracing::warn!(%task_id, seq, error = %e, "the scheduled message was refused");
                self.system_note(
                    &task_id,
                    None,
                    SystemLevel::Warning,
                    format!("The scheduled message was not sent: {e}"),
                )
                .await;
            }
        })
    }

    /// Hand a scheduled message to the task's session now: like a message sent now, it first
    /// passes the repo's `UserPromptSubmit` hooks. It stops being scheduled and is queued until
    /// delivered. False when it is not scheduled (any more). A message the hooks refuse is
    /// withdrawn (the text goes back to the user) and returned as the error.
    pub(crate) async fn release_deferred(
        self: &Arc<Self>,
        task_id: &TaskId,
        seq: u64,
    ) -> ApiResult<bool> {
        let Some(text) = lock(&self.deferred)
            .get(task_id)
            .and_then(|l| l.iter().find(|(s, _)| *s == seq))
            .map(|(_, t)| t.clone())
        else {
            return Ok(false);
        };
        let refusal = match self.ensure_session(task_id).await {
            Ok(handle) => self.prompt_refusal(task_id, &handle, &text).await,
            Err(e) => {
                // No session, no hooks to ask: not delivered, as for any message.
                tracing::warn!(%task_id, seq, error = %e, "no session for a scheduled message");
                if let Some(item) = self.take_deferred(task_id, seq) {
                    self.withdraw_entries(task_id, vec![item], WithdrawReason::SessionEnded)
                        .await;
                    self.emit_task_updated_quiet(task_id).await;
                }
                return Ok(true);
            }
        };
        // Withdrawn, or released by someone else, meanwhile.
        let Some(item) = self.take_deferred(task_id, seq) else {
            return Ok(false);
        };
        if let Some(why) = refusal {
            self.withdraw_entries(task_id, vec![item], WithdrawReason::Withdraw)
                .await;
            self.emit_task_updated_quiet(task_id).await;
            return Err(ApiError::BadRequest(why));
        }
        if let Ok(Some(mut e)) = self.store.get_transcript_entry(task_id, seq).await {
            if let TranscriptKind::UserMessage { deliver_at, .. } = &mut e.kind {
                if deliver_at.take().is_some() {
                    match self.store.upsert_transcript(&e).await {
                        Ok(()) => self.publish(Event::TranscriptAppended { entry: e }),
                        Err(err) => tracing::warn!(error = %err, "unscheduling a message failed"),
                    }
                }
            }
        }
        lock(&self.pre_held)
            .entry(task_id.clone())
            .or_default()
            .push(item);
        self.clone().deliver_pre_held(task_id.clone()).await;
        Ok(true)
    }
}
