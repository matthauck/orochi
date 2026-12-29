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
    /// Files that were attached to the message (omitted when there are none).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentRef>,
}

/// An uploaded file (image, PDF, anything) attached to a user message
/// (`POST /api/tasks/:id/attachments`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentRef {
    pub id: String,
    pub media_type: String,
    pub size: u64,
    /// Original file name (sanitized); omitted for unnamed uploads such as pasted images.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// A range of a message's text, in Unicode scalar values (Rust `char`s, JS code points).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextSpan {
    pub start: u32,
    pub len: u32,
}

/// Keep the spans that are non-empty and inside `text` (`chars` long), sorted by start and
/// without overlaps (a span overlapping an earlier one is dropped).
pub fn normalize_spans(text: &str, mut spans: Vec<TextSpan>) -> Vec<TextSpan> {
    let n = text.chars().count() as u64;
    spans.sort_by_key(|s| s.start);
    let mut out: Vec<TextSpan> = Vec::with_capacity(spans.len());
    let mut end = 0u64;
    for s in spans {
        let (a, b) = (u64::from(s.start), u64::from(s.start) + u64::from(s.len));
        if s.len == 0 || b > n || a < end {
            continue;
        }
        end = b;
        out.push(s);
    }
    out
}

/// What a user message orochi wrote to the agent on its own is about. Clients show such a
/// message as one quiet line (opening to the full text) instead of a message bubble.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Notice {
    /// A restart is pending: the agent is asked to wrap up its turn.
    RestartPending,
    /// The pending restart was cancelled: the agent may carry on.
    RestartCancelled,
    /// The daemon restarted: the agent is asked to continue.
    Restarted,
    /// The daemon restarted and stopped some of the agent's subagents / background jobs.
    RestartStoppedWork,
    /// The final reply had no `orochi-status:` line: the agent is asked for it (Codex sessions,
    /// where the daemon does what claude's Stop hook does).
    StatusLineMissing,
    /// A blocking `Stop` hook of the repo's own `.claude/settings.json` kept the turn going
    /// (Codex sessions, where the daemon runs the repo's hooks).
    StopHookBlocked,
    /// A task grouped under this one ended a turn: a one-line hint for its parent's agent.
    SubtaskStopped,
    /// A task grouped under this one shared report items with it (docs/report.md).
    SubtaskShared,
    /// The session's temp directory grew large: the agent is asked to tidy it.
    TempDirLarge,
}

impl Notice {
    /// The one line clients show for the message.
    pub fn label(self) -> &'static str {
        match self {
            Notice::RestartPending => "Restart pending: asked the agent to wrap up",
            Notice::RestartCancelled => "Restart cancelled: told the agent to carry on",
            Notice::Restarted => "orochi restarted: asked the agent to continue",
            Notice::StatusLineMissing => "orochi asked the agent for its status line",
            Notice::StopHookBlocked => "A Stop hook of the repo asked the agent to continue",
            Notice::SubtaskStopped => "A subtask stopped: told the agent",
            Notice::SubtaskShared => "A subtask shared report items: told the agent",
            Notice::TempDirLarge => "Large temp directory: asked the agent to tidy it",
            Notice::RestartStoppedWork => {
                "orochi restarted: told the agent which subagents / background jobs it stopped"
            }
        }
    }
}

/// The task whose agent sent a user message (`message_task`), as it was when sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FromTask {
    pub task_id: TaskId,
    pub title: String,
    /// The sender was an untrusted task when it sent this: not the user's direction.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub untrusted: bool,
}

impl FromTask {
    /// The part of an agent message's `text` its sender wrote: everything after the header.
    pub fn body(text: &str) -> &str {
        match text.find("]\n\n") {
            Some(i) if text.starts_with('[') => &text[i + 3..],
            _ => text,
        }
    }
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
        /// Files attached to the message (omitted when empty).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<AttachmentRef>,
        /// Parts of `text` the user pasted as large blocks (clients show them collapsed);
        /// sorted, non-overlapping, in range. Omitted when empty.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pasted: Vec<TextSpan>,
        /// Set when orochi sent the message itself (not a user): what it is about.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        notice: Option<Notice>,
        /// Set when another task's agent sent the message (`message_task`). `text` then starts
        /// with a one-line header for the agent, up to and including the first `]\n\n`;
        /// clients show [`FromTask::body`] under their own label instead.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_task: Option<FromTask>,
        /// Sent to go out when the usage window resets (`at_reset`): while `queued`, orochi
        /// holds it until this time (later if a window is still exhausted then).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deliver_at: Option<crate::Timestamp>,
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
    /// A whole text (or, with `thinking`, thinking) block a subagent wrote: its working prose
    /// and its final report. Never part of the main conversation: clients show it with the
    /// subagent (`parent_tool_use_id` = the `Task`/`Agent` call), not in the main reply.
    SubagentText {
        parent_tool_use_id: String,
        text: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        thinking: bool,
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
    /// The turn's end-of-turn status, added by the daemon as the turn ends: from the final
    /// reply's `orochi-status:` line (removed from the reply), or `needs_input` with no reason
    /// when the reply ends in a question. Not added for a status reported with `set_status`.
    AgentStatus {
        status: crate::status::AgentStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// A `!` command the user ran in the worktree (never shown to the agent). Re-sent with the
    /// same `seq` when its status changes; live output arrives as `shell_output` events.
    ShellRun(crate::shell::ShellRun),
    /// The conversation was rewound to before the user message `from_seq`: entries
    /// `from_seq..=to_seq` are no longer part of the agent's conversation (clients show them
    /// collapsed; they can still be forked from). `turn` is the turn the task went back to;
    /// `code` = the worktree's files were restored to that turn's snapshot as well.
    Rewind {
        from_seq: u64,
        to_seq: u64,
        turn: u32,
        #[serde(default)]
        code: bool,
    },
}

/// Whether `seq` lies in the range of any of these `rewind` entries.
pub fn rewound(seq: u64, entries: &[TranscriptEntry]) -> bool {
    entries.iter().any(|e| match e.kind {
        TranscriptKind::Rewind {
            from_seq, to_seq, ..
        } => (from_seq..=to_seq).contains(&seq),
        _ => false,
    })
}

/// What a rewind restores (`POST /api/tasks/:id/rewind`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RewindRestore {
    /// Conversation and files.
    #[default]
    Both,
    /// Only the conversation; the files stay as they are.
    Conversation,
    /// Only the files; the conversation goes on.
    Code,
}

impl RewindRestore {
    pub fn conversation(self) -> bool {
        self != Self::Code
    }
    pub fn code(self) -> bool {
        self != Self::Conversation
    }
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

#[cfg(test)]
mod span_tests {
    use super::*;

    #[test]
    fn spans_are_sorted_clamped_and_disjoint() {
        let s = |start, len| TextSpan { start, len };
        // "héllo world": 11 chars (12 bytes).
        let t = "héllo world";
        assert_eq!(
            normalize_spans(t, vec![s(6, 5), s(0, 5), s(3, 4), s(2, 0), s(10, 2)]),
            vec![s(0, 5), s(6, 5)]
        );
        assert_eq!(normalize_spans(t, vec![s(0, 11)]), vec![s(0, 11)]);
        assert_eq!(normalize_spans("", vec![s(0, 1)]), vec![]);
    }
}
