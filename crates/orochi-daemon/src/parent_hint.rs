//! A parent task's agent learns when a task grouped under it stops (ends a turn), so an agent
//! that spawned subtasks need not poll `list_tasks`. The hint is one line, labelled as coming
//! from orochi (`Notice::SubtaskStopped`):
//!
//! * the parent's agent is at work: steered in (it reads it at its next tool call);
//! * the parent's last verdict is `waiting` (likely on its subtasks): it starts a turn;
//! * otherwise (idle, done, asking the user): it is kept and goes in front of the parent's
//!   next message, so an idle parent spends no turn on it. Kept in the store, so a daemon
//!   restart does not lose it.
//!
//! Nothing is sent to a parent that is done or archived, or that never had a session, nor while
//! the subtask still runs a subagent or background job: its turn ended, but the job wakes it
//! again when it finishes, and the hint goes at the end of that turn.

use crate::state::AppState;
use orochi_core::{AgentState, AgentStatus, Notice, TaskId};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

impl AppState {
    /// `child` ended a turn: hint its parent, if it has one (see the module docs).
    ///
    /// Boxed: it is spawned from the end of a turn and may start a turn itself, a cycle the
    /// compiler cannot name the future type of otherwise.
    pub(crate) fn hint_parent_of_stop(
        self: Arc<Self>,
        child: TaskId,
    ) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(async move { self.hint_parent(&child).await })
    }

    async fn hint_parent(self: &Arc<Self>, child: &TaskId) {
        let Ok(view) = self.store.get_task_view(child).await else {
            return;
        };
        let Some(pid) = view.task.parent_id.clone() else {
            return;
        };
        // Still at work in the background: not stopped yet.
        if self.store.with_subwork(child, |t| t.any_running()) {
            return;
        }
        let Ok(parent) = self.store.get_task_view(&pid).await else {
            return;
        };
        if parent.task.done_at.is_some()
            || parent.task.archived_at.is_some()
            || parent.agent_state.is_none()
        {
            return;
        }
        let reason = view
            .agent_status_reason
            .as_deref()
            .map(|r| format!(" ({r})"))
            .unwrap_or_default();
        let text = format!(
            "[orochi: subtask {:?} (task {}) stopped: {}{reason}. A hint only, no need to answer; \
             list_tasks or message_task if you need more.]",
            view.task.title,
            child.as_str(),
            view.status.label(),
        );
        let at_work = matches!(
            parent.agent_state,
            Some(AgentState::Running | AgentState::WaitingPermission)
        );
        if at_work || parent.agent_status == Some(AgentStatus::Waiting) {
            if let Err(e) = self
                .send_notice_automated(&pid, Notice::SubtaskStopped, text)
                .await
            {
                tracing::debug!(parent = %pid, error = %e, "hinting the parent task failed");
            }
        } else if let Err(e) = self.store.add_parent_hint(&pid, &text).await {
            tracing::warn!(parent = %pid, error = %e, "keeping the hint for the parent task failed");
        }
    }

    /// The kept hints for `task`, joined, to go in front of the next message its agent gets.
    pub(crate) async fn take_parent_hints(&self, task: &TaskId) -> Option<String> {
        let hints = match self.store.take_parent_hints(task).await {
            Ok(h) => h,
            Err(e) => {
                tracing::warn!(%task, error = %e, "reading the kept subtask hints failed");
                return None;
            }
        };
        (!hints.is_empty()).then(|| hints.join("\n"))
    }
}
