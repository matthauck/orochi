//! Harness-agnostic events carried on the in-process bus and over `WS /api/events`.

use crate::ids::*;
use crate::model::*;
use crate::transcript::TranscriptEntry;
use serde::{Deserialize, Serialize};

/// JSON: `{ "type": "task_updated", ... }` (internally tagged, snake_case).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// Sent once on WS connect, before any other event.
    Hello {
        version: String,
    },
    /// Task created or any field / derived status changed. Carries the full view.
    TaskUpdated {
        task: TaskView,
    },
    TaskRemoved {
        task_id: TaskId,
    },
    SessionStateChanged {
        task_id: TaskId,
        session_id: SessionId,
        state: AgentState,
        turn: Turn,
    },
    /// Queued (undelivered) user messages were taken back; the matching transcript entries are
    /// re-sent with `withdrawn: true`. A client that did not cause it can offer the texts again.
    MessagesWithdrawn {
        task_id: TaskId,
        restored: Vec<crate::transcript::RestoredMessage>,
        reason: crate::transcript::WithdrawReason,
    },
    TranscriptAppended {
        entry: TranscriptEntry,
    },
    PermissionRequested {
        permission: PendingPermission,
    },
    PermissionResolved {
        permission_id: PermissionId,
        task_id: TaskId,
        decision: Decision,
    },
    TurnSnapshotted {
        task_id: TaskId,
        turn: TurnRecord,
    },
    /// Live working tree diff changed (debounced); clients refetch the diff.
    DiffChanged {
        task_id: TaskId,
    },
    /// Inbox membership/order changed; clients refetch `GET /api/inbox`.
    InboxChanged,
    RepoUpdated {
        repo: Repo,
    },
    /// M2 line comments (docs/api-m2.md). Clients upsert by `id`.
    CommentCreated {
        comment: crate::Comment,
    },
    CommentUpdated {
        comment: crate::Comment,
    },
    CommentDeleted {
        task_id: TaskId,
        comment_id: CommentId,
    },
    CommentsSent {
        task_id: TaskId,
        comment_ids: Vec<CommentId>,
        comments: Vec<crate::Comment>,
        message_text: String,
        queued: bool,
    },
    /// M3 (docs/api-m3.md): a mirrored PR changed. Clients upsert by (forge, owner, repo, number).
    PrUpdated {
        pr: crate::pr::PrView,
    },
    /// M3: forge poll state changed.
    ForgeStatus {
        status: crate::pr::ForgeStatus,
    },
    /// M4 (docs/api-m4.md): a draft was created. Clients upsert by `id`.
    DraftCreated {
        draft: crate::Draft,
    },
    /// M4: a draft changed (edited, approved, discarded, approval failed).
    DraftUpdated {
        draft: crate::Draft,
    },
    /// M4: a rule matched an event (or was skipped by a limit); see `RuleFiring.outcome`.
    RuleFired {
        firing: crate::RuleFiring,
    },
}

/// Task plus derived status, as served by `GET /api/tasks`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskView {
    #[serde(flatten)]
    pub task: Task,
    pub turn: Turn,
    /// `None` when the task has no session yet.
    pub agent_state: Option<AgentState>,
    pub pending_permissions: u32,
    /// Number of snapshotted turns.
    pub turn_count: u32,
    pub repo_name: Option<String>,
    pub slot_name: Option<String>,
    /// How long (since) the task has been waiting on me, when `turn == me`.
    pub waiting_since: Option<crate::Timestamp>,
    /// Snooze (M3): hidden from the inbox until this time.
    #[serde(default)]
    pub snoozed_until: Option<crate::Timestamp>,
    /// Snooze (M3): hidden until the agent next does something.
    #[serde(default)]
    pub snooze_until_activity: bool,
    /// What the task runs with after task > kind > global > claude default resolution. Filled
    /// by the store from the daemon's config; `None` only when no config is attached (tests).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective: Option<crate::EffectiveSettings>,
    /// Running (and recently finished) subagents / background tasks of the live session.
    #[serde(default)]
    pub activity: crate::SubWorkActivity,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_is_tagged() {
        let v = serde_json::to_value(Event::InboxChanged).unwrap();
        assert_eq!(v["type"], "inbox_changed");
        let v = serde_json::to_value(Event::DiffChanged {
            task_id: "T".into(),
        })
        .unwrap();
        assert_eq!(v["type"], "diff_changed");
        assert_eq!(v["task_id"], "T");
        let e: Event = serde_json::from_value(v).unwrap();
        assert!(matches!(e, Event::DiffChanged { .. }));
    }
}
