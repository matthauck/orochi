//! Stable JSON shape for transcript entries (stored, served over HTTP, pushed over WS).

use crate::ids::*;
use crate::model::Decision;
use crate::Timestamp;
use serde::{Deserialize, Serialize};

/// One transcript entry. `seq` is monotonically increasing per task (starts at 1).
///
/// JSON: `{ "seq": 12, "task_id": "...", "session_id": "...", "ts": "...",
///          "type": "assistant_text", "text": "..." }` -- the `type` tag and
/// variant fields are flattened next to the envelope fields.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptEntry {
    pub seq: u64,
    pub task_id: TaskId,
    pub session_id: Option<SessionId>,
    pub ts: Timestamp,
    #[serde(flatten)]
    pub kind: TranscriptKind,
}

/// A queued user message that was taken back before the agent saw it (interrupt, explicit
/// withdraw, or the session ended). Clients put `text` back into the message box.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoredMessage {
    pub seq: u64,
    pub text: String,
    /// Images that were attached to the message (omitted when there are none).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentRef>,
}

/// An uploaded image attached to a user message (`POST /api/tasks/:id/attachments`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentRef {
    pub id: String,
    pub media_type: String,
    pub size: u64,
}

/// Why queued messages were withdrawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WithdrawReason {
    Interrupt,
    Withdraw,
    SessionEnded,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TranscriptKind {
    /// Message from the user. `queued` = sent while a turn was running and still held by the
    /// daemon (not yet delivered to the agent); it becomes `false` when delivered at turn end.
    /// `withdrawn` = taken back before delivery (interrupt or explicit withdraw); the agent never saw it.
    UserMessage {
        text: String,
        #[serde(default)]
        queued: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        withdrawn: bool,
        /// Sent mid-turn straight to the agent ("steer now"): consumed at its next tool
        /// boundary, never held, so it cannot be withdrawn.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        steered: bool,
        /// Images attached to the message (omitted when empty).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<AttachmentRef>,
    },
    /// Assistant prose. Streaming deltas are coalesced by the daemon into one
    /// entry per assistant message; `partial` is true while it is still growing
    /// (clients replace by `message_id`).
    AssistantText {
        message_id: String,
        text: String,
        #[serde(default)]
        partial: bool,
    },
    /// Extended-thinking block. Coalesced like `AssistantText` (clients replace by `seq`);
    /// `partial` is true while it is still growing. `text` may be empty (the CLI often
    /// withholds the reasoning text, and `redacted_thinking` carries none); signatures and
    /// redacted payloads are never stored. `duration_ms` is set once the block is closed.
    Thinking {
        text: String,
        #[serde(default)]
        partial: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_ms: Option<u64>,
    },
    ToolUse {
        tool_use_id: String,
        name: String,
        input: serde_json::Value,
        /// Set when a subagent made this call: the `tool_use_id` of the `Task`/`Agent` call.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_tool_use_id: Option<String>,
    },
    ToolResult {
        tool_use_id: String,
        ok: bool,
        /// Possibly truncated summary/output.
        summary: String,
        /// As on `ToolUse`: set for results of a subagent's own calls.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_tool_use_id: Option<String>,
    },
    /// A permission prompt for the user; `decision` is filled once resolved.
    PermissionPrompt {
        permission_id: PermissionId,
        tool: String,
        input: serde_json::Value,
        decision: Option<Decision>,
    },
    /// System notices and errors (init, interrupted, process exited, ...).
    System { level: SystemLevel, text: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemLevel {
    Info,
    Warning,
    Error,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_shape_is_flat_and_tagged() {
        let e = TranscriptEntry {
            seq: 1,
            task_id: TaskId::from("T1"),
            session_id: None,
            ts: crate::now(),
            kind: TranscriptKind::AssistantText {
                message_id: "m1".into(),
                text: "hi".into(),
                partial: false,
            },
        };
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["type"], "assistant_text");
        assert_eq!(v["text"], "hi");
        assert_eq!(v["seq"], 1);
        let back: TranscriptEntry = serde_json::from_value(v).unwrap();
        assert_eq!(back, e);
    }

    #[test]
    fn thinking_shape_and_defaults() {
        let v = serde_json::json!({"seq":3,"task_id":"T","session_id":null,"ts":"2026-01-01T00:00:00Z","type":"thinking","text":"hm"});
        let e: TranscriptEntry = serde_json::from_value(v).unwrap();
        assert!(matches!(
            &e.kind,
            TranscriptKind::Thinking { text, partial: false, duration_ms: None } if text == "hm"
        ));
        let out = serde_json::to_value(&e).unwrap();
        assert_eq!(out["type"], "thinking");
        assert!(out.get("duration_ms").is_none());
    }

    #[test]
    fn user_message_defaults_queued() {
        let v = serde_json::json!({"seq":2,"task_id":"T","session_id":null,"ts":"2026-01-01T00:00:00Z","type":"user_message","text":"yo"});
        let e: TranscriptEntry = serde_json::from_value(v).unwrap();
        assert!(matches!(
            e.kind,
            TranscriptKind::UserMessage { queued: false, .. }
        ));
    }
}
