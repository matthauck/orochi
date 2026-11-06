//! M4 wire types: drafts (the gate for everything aimed outward) and rule firings
//! (docs/api-m4.md).

use crate::ids::{DraftId, TaskId};
use crate::pr::PrKey;
use crate::Timestamp;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftKind {
    Review,
    Reply,
    Push,
    OpenPr,
    /// Reset a dirty slot and lease it to the oldest queued task.
    ResetSlot,
}

impl DraftKind {
    pub fn as_str(self) -> &'static str {
        match self {
            DraftKind::Review => "review",
            DraftKind::Reply => "reply",
            DraftKind::Push => "push",
            DraftKind::OpenPr => "open_pr",
            DraftKind::ResetSlot => "reset_slot",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftStatus {
    Pending,
    /// An approval is executing right now (or was interrupted by a restart; see docs).
    Approving,
    Approved,
    Discarded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftSource {
    Agent,
    Rule,
    User,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewVerdict {
    Comment,
    Approve,
    RequestChanges,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommentSideKind {
    Left,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftComment {
    pub path: String,
    pub line: u32,
    #[serde(default = "default_side")]
    pub side: CommentSideKind,
    pub body: String,
}

fn default_side() -> CommentSideKind {
    CommentSideKind::Right
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushCommit {
    pub sha: String,
    pub subject: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushFile {
    pub path: String,
    pub additions: u32,
    pub deletions: u32,
}

/// Kind-specific content. Serialized as `"kind": "...", "payload": {...}` next to the other
/// draft fields.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
pub enum DraftBody {
    Review {
        event: ReviewVerdict,
        body: String,
        comments: Vec<DraftComment>,
        /// Head sha that was reviewed (pins the review to that commit).
        commit_id: Option<String>,
    },
    Reply {
        body: String,
        /// Review-comment id to reply to; `None` = a conversation comment on the PR.
        in_reply_to: Option<u64>,
    },
    Push {
        branch: String,
        remote: String,
        /// Ref the commits are counted against, e.g. `origin/main`.
        base: String,
        /// Exact commit that will be pushed.
        head_sha: String,
        ahead: u32,
        commits: Vec<PushCommit>,
        files: Vec<PushFile>,
        additions: u32,
        deletions: u32,
    },
    OpenPr {
        owner: String,
        repo: String,
        title: String,
        body: String,
        head: String,
        base: String,
        draft: bool,
    },
    /// Approving resets the dirty slot (discarding whatever is in it) and leases it to the
    /// draft's task. The fields describe what would be lost.
    ResetSlot {
        repo_id: String,
        slot_id: String,
        slot_name: String,
        branch: Option<String>,
        head: Option<String>,
        uncommitted: Vec<String>,
        unpushed: Vec<String>,
        /// One-line status, e.g. `2 unpushed commits, 3 uncommitted files`.
        summary: String,
    },
}

impl DraftBody {
    pub fn kind(&self) -> DraftKind {
        match self {
            DraftBody::Review { .. } => DraftKind::Review,
            DraftBody::Reply { .. } => DraftKind::Reply,
            DraftBody::Push { .. } => DraftKind::Push,
            DraftBody::OpenPr { .. } => DraftKind::OpenPr,
            DraftBody::ResetSlot { .. } => DraftKind::ResetSlot,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Draft {
    pub id: DraftId,
    #[serde(flatten)]
    pub body: DraftBody,
    pub status: DraftStatus,
    /// Incremented by every edit; approvals may pin the revision the user looked at.
    pub rev: u32,
    pub task_id: Option<TaskId>,
    pub pr: Option<PrKey>,
    pub title: String,
    pub source: DraftSource,
    /// Name of the rule that caused it (agent drafts of rule-started tasks).
    pub rule: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub decided_at: Option<Timestamp>,
    /// Last failed approval attempt (the draft stays pending).
    pub error: Option<String>,
    /// Outcome of the outward action after approval.
    pub result: Option<serde_json::Value>,
}

impl Draft {
    pub fn kind(&self) -> DraftKind {
        self.body.kind()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FiringOutcome {
    Fired,
    SkippedRateLimit,
    SkippedDedupe,
    SkippedCapacity,
    SkippedNoRepo,
    SkippedExistingTask,
    SkippedNoTask,
    Failed,
}

impl FiringOutcome {
    pub fn is_fired(self) -> bool {
        self == FiringOutcome::Fired
    }
}

/// One row of the `rule_firings` log (`GET /api/rules/firings`, `rule_fired` event).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleFiring {
    pub id: i64,
    pub rule: String,
    /// Normalized event name, e.g. `ReviewRequested`.
    pub event: String,
    pub pr: Option<PrKey>,
    pub head_sha: Option<String>,
    pub outcome: FiringOutcome,
    /// `start_task` | `wake_task` | `notify` | `tag`.
    pub action: String,
    pub task_id: Option<TaskId>,
    pub detail: String,
    pub at: Timestamp,
}

/// A rule as served by `GET /api/rules`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleView {
    pub name: String,
    /// Effective: the override if any, else the file's value.
    pub enabled: bool,
    pub file_enabled: bool,
    pub overridden: bool,
    pub on: String,
    pub when: serde_json::Value,
    #[serde(rename = "do")]
    pub action: serde_json::Value,
    pub max_per_hour: u32,
    /// Quiet seconds before a matching event acts (0 = at once).
    #[serde(default)]
    pub debounce_secs: u64,
    /// Built in from `[pr_commands]` rather than read from `rules.toml`.
    #[serde(default)]
    pub builtin: bool,
    /// Set for rules that failed validation (they never fire).
    pub error: Option<String>,
    pub warnings: Vec<String>,
    pub fired_last_hour: u32,
    pub last_fired_at: Option<Timestamp>,
}
