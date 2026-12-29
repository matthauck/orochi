//! Domain model from docs/design.md "Core concepts and data model".

use crate::ids::*;
use crate::Timestamp;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Status axis 1: what the agent process is doing (from the harness event stream).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    Running,
    WaitingPermission,
    WaitingInput,
    Idle,
    Errored,
    Stopped,
}

/// Status axis 2: whose move it is (derived from `TaskStatus::turn`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Turn {
    Me,
    Agent,
    Others,
    Nobody,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Repo {
    pub id: RepoId,
    /// Short name, e.g. `orochi`.
    pub name: String,
    /// `<owner>/<name>` when known.
    pub full_name: Option<String>,
    /// Repo root dir (contains `.bare/`, `wt/`, `.orochi/`).
    pub root_path: PathBuf,
    pub bare_path: PathBuf,
    /// Stored as given; serialized without credentials ([`crate::redact_url_userinfo`]).
    #[serde(serialize_with = "crate::redact::url")]
    pub remote_url: String,
    pub default_branch: String,
    /// Forge config id (M3); `None` until a forge is attached.
    pub forge_id: Option<String>,
    pub pool_size: u32,
    pub created_at: Timestamp,
    /// Background clone status; `None` once the repo is ready.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clone: Option<RepoClone>,
}

/// Result of `POST /api/repos/:id/move`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RepoMove {
    /// The repo after the move (unchanged for a dry run or when it already was there).
    pub repo: Repo,
    pub from: PathBuf,
    pub to: PathBuf,
    /// False for a dry run and when `to` already is the repo's path.
    pub moved: bool,
    #[serde(default)]
    pub dry_run: bool,
    /// Claude Code project dirs (`~/.claude/projects/<cwd slug>`) renamed with the move, so
    /// sessions in the moved checkouts still resume.
    #[serde(default)]
    pub claude_projects_moved: u32,
    /// Best-effort steps that did not work out (the move itself did).
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloneState {
    Cloning,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClonePhase {
    Clone,
    Fetch,
    Worktrees,
}

/// Progress of a repo that is still being cloned (or whose clone failed).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RepoClone {
    pub state: CloneState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<ClonePhase>,
    /// git's progress label, e.g. "Receiving objects", "Resolving deltas", or "worktree 01".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// 0..=100 within the current step when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
    /// Failed: git stderr / error text.
    #[serde(
        serialize_with = "crate::redact::text",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub error: Option<String>,
    pub started_at: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotState {
    Free,
    Leased,
    Dirty,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Slot {
    pub id: SlotId,
    pub repo_id: RepoId,
    /// Slot name, e.g. `00` or `review-1234`.
    pub name: String,
    pub path: PathBuf,
    pub state: SlotState,
    pub leased_task: Option<TaskId>,
    pub last_reset: Option<Timestamp>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    Work,
    Review,
    Triage,
    Scratch,
}

impl TaskKind {
    /// Review and triage tasks work in code someone else wrote (a PR head, possibly from a
    /// fork): the repo's setup/teardown hooks never run in their worktree, and their agent
    /// ignores the checkout's project settings, hooks and MCP servers. A task of another kind
    /// is untrusted too when its checkout holds a PR from someone else's fork (the daemon
    /// decides that).
    pub fn untrusted_checkout(self) -> bool {
        matches!(self, TaskKind::Review | TaskKind::Triage)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: TaskId,
    pub title: String,
    pub repo_id: RepoId,
    pub slot_id: Option<SlotId>,
    pub branch: Option<String>,
    pub kind: TaskKind,
    /// Merge-base commit recorded at lease time (turn 0 of snapshots).
    pub base_commit: Option<String>,
    /// Branch the diff is against, when picked (`PATCH /api/tasks/:id`, the agent's
    /// `set_base_branch`); `None` = the PR's base branch, else the repo's default branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_branch: Option<String>,
    /// The task this one is grouped under: the task that spawned it (`spawn_task`), or one it
    /// was moved under (`PATCH /api/tasks/:id`, the agent's `set_parent`). Omitted at top level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<TaskId>,
    /// Number of the linked PR, in `pr_repo` when set, else in the task's repo ([`Task::pr`]).
    pub pr_number: Option<u64>,
    /// `owner/name` of the repo the linked PR is in when it is not the task's own: the upstream
    /// of a fork.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_repo: Option<String>,
    /// Harness requested for this task at creation (`claude`, `claude-tmux`); `None` = resolve
    /// from `.orochi/repo.toml` / config at session start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    /// Permission mode requested for this task (`None` = use config defaults). Canonical
    /// names only (`manual`, `acceptEdits`, `plan`, `auto`, `dontAsk`, `bypassPermissions`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    /// Model requested for this task (`None` = config / claude default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Effort requested for this task (`None` = config / claude default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Continue after a Pro/Max usage limit resets (`None` = the config's
    /// `auto_resume_on_limit`). The effective value is `TaskView.auto_resume_on_limit`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_resume: Option<bool>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Set when the user marks the task done (slot released).
    pub done_at: Option<Timestamp>,
    /// Set when a done task is archived (hidden from lists by default; reversible).
    #[serde(default)]
    pub archived_at: Option<Timestamp>,
    /// Last time the user viewed the task's diff ("seen" snapshot), turn number.
    pub seen_turn: Option<u32>,
}

impl Task {
    /// The linked PR.
    pub fn pr(&self) -> Option<TaskPr> {
        Some(TaskPr {
            number: self.pr_number?,
            repo: self.pr_repo.clone(),
        })
    }

    /// The linked PR's number when it is in the task's own repo: the only PRs whose head can be
    /// checked out from `origin` (`refs/pull/<n>/head`).
    pub fn own_pr(&self) -> Option<u64> {
        self.pr_number.filter(|_| self.pr_repo.is_none())
    }
}

impl TaskBranch {
    /// The branch's PR.
    pub fn pr(&self) -> Option<TaskPr> {
        Some(TaskPr {
            number: self.pr_number?,
            repo: self.pr_repo.clone(),
        })
    }
}

/// The PR a task (or one of its branches) is linked to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskPr {
    pub number: u64,
    /// `owner/name` when the PR is not in the task's own repo.
    pub repo: Option<String>,
}

/// A PR of the task's own repo.
impl From<u64> for TaskPr {
    fn from(number: u64) -> Self {
        TaskPr { number, repo: None }
    }
}

impl TaskPr {
    /// PR `number` of `full` (`owner/name`), as linked by a task whose repo is `own`.
    pub fn new(own: Option<&str>, full: &str, number: u64) -> Self {
        let is_own = own.is_some_and(|o| o.eq_ignore_ascii_case(full));
        TaskPr {
            number,
            repo: (!is_own).then(|| full.to_string()),
        }
    }

    /// `owner/name` of the repo the PR is in, for a task whose repo is `own`.
    pub fn full_repo<'a>(&'a self, own: Option<&'a str>) -> Option<&'a str> {
        self.repo.as_deref().or(own)
    }

    /// Whether this is PR `number` of `full`, for a task whose repo is `own`.
    pub fn is(&self, own: Option<&str>, full: &str, number: u64) -> bool {
        self.number == number
            && self
                .full_repo(own)
                .is_some_and(|f| f.eq_ignore_ascii_case(full))
    }
}

/// `#7`, or `owner/name#7` for a PR of another repo.
impl std::fmt::Display for TaskPr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}#{}", self.repo.as_deref().unwrap_or(""), self.number)
    }
}

/// A branch a task's worktree has had checked out (`GET /api/tasks/:id/branches`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskBranch {
    pub branch: String,
    /// The PR of this branch, when one was found (a synced PR, or the agent's own output).
    pub pr_number: Option<u64>,
    /// See [`Task::pr_repo`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_repo: Option<String>,
    pub first_seen: Timestamp,
    pub last_seen: Timestamp,
}

/// One harness process run for a task.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub id: SessionId,
    pub task_id: TaskId,
    /// Harness name, e.g. `claude`.
    pub harness: String,
    /// The harness's own session id (for `--resume`).
    pub harness_session_id: Option<String>,
    pub state: AgentState,
    pub started_at: Timestamp,
    pub ended_at: Option<Timestamp>,
    pub usage: Usage,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
    pub cost_usd: f64,
}

impl Usage {
    pub fn add(&mut self, o: &Usage) {
        self.input_tokens += o.input_tokens;
        self.output_tokens += o.output_tokens;
        self.cache_read_tokens += o.cache_read_tokens;
        self.cache_creation_tokens += o.cache_creation_tokens;
        self.cost_usd += o.cost_usd;
    }
}

/// One agent turn inside a session (the spec's `Turn` entity; named `TurnRecord`
/// to avoid clashing with the `Turn` whose-move enum).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnRecord {
    /// 1-based turn number within the task. Turn 0 is the base and has no record.
    pub n: u32,
    pub task_id: TaskId,
    pub session_id: Option<SessionId>,
    /// Snapshot commit sha under `refs/orochi/<task>/<n>`.
    pub snapshot_ref: Option<String>,
    pub summary: Option<String>,
    pub files_touched: Vec<String>,
    pub usage: Usage,
    pub created_at: Timestamp,
    /// First line of the first user message that started this turn (max 200 chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Diff stats of `turn:n-1` -> `turn:n`, computed when the snapshot was taken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<DiffStats>,
    /// The conversation was rewound to before this turn: it is not part of the agent's
    /// conversation any more (its snapshot is kept, to diff or fork from).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rewound: bool,
}

/// A point in a harness session's message chain: resume (or fork) `harness_session_id` with
/// everything after `message_uuid` dropped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainPoint {
    pub harness_session_id: String,
    pub message_uuid: String,
}

/// Where the conversation and the code stood just before a user message was delivered (the
/// point a rewind or fork "before this message" goes back to).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    /// Transcript `seq` of the user message.
    pub seq: u64,
    /// `None` = the message started the conversation (nothing to resume).
    pub chain: Option<ChainPoint>,
    /// The latest turn when it was sent (0 = the base): the code state before it.
    pub turn: u32,
}

/// File/line counts of a diff (`stats` of the diff response).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffStats {
    pub files: u32,
    pub additions: u32,
    pub deletions: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxKind {
    /// Agent needs a permission decision.
    Permission,
    /// Agent finished a turn (idle) and awaits my next message.
    TurnFinished,
    /// Session errored.
    Error,
    /// Activity on my PR (M3).
    PrActivity,
    /// Review requested of me (M3).
    ReviewRequest,
    /// Watched-author activity (M3).
    Watching,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InboxItem {
    pub id: InboxId,
    pub kind: InboxKind,
    pub task_id: Option<TaskId>,
    /// Pending permission id when `kind == permission`.
    pub permission_id: Option<PermissionId>,
    pub title: String,
    /// When the item started waiting on me.
    pub since: Timestamp,
    pub snoozed_until: Option<Timestamp>,
    /// Inbox group (M3).
    pub group: crate::pr::InboxGroup,
    /// Set for PR items.
    #[serde(default)]
    pub pr: Option<crate::pr::PrKey>,
    /// PR author (PR items).
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub author_tags: Vec<PersonTag>,
    /// Why a PR item is here (PR items), e.g. `changes_requested`.
    #[serde(default)]
    pub reason: Option<String>,
    /// `team_review_requests` items: the PR author is a member of one of the requested teams that I am also in ("From your teammates").
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_teammate: bool,
    /// `team_review_requests` items: the requested teams that are mine.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub teams: Vec<String>,
    /// PR items: the PR is a draft. Clients hide these unless the filter asks for drafts
    /// (`is:draft`); omitted when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub draft: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PersonTag {
    Watch,
    Mute,
    Priority,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Person {
    pub login: String,
    pub tags: Vec<PersonTag>,
}

/// Decision on a permission request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allow,
    Deny,
}

/// A permission request from the harness awaiting the user's decision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingPermission {
    pub id: PermissionId,
    pub task_id: TaskId,
    pub session_id: SessionId,
    pub tool: String,
    pub input: serde_json::Value,
    pub requested_at: Timestamp,
}

/// What `DELETE /api/tasks/:id` removed (or, with `dry_run`, would remove). Wire type.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskDeleteSummary {
    pub task_id: TaskId,
    pub title: String,
    pub dry_run: bool,
    pub sessions: u32,
    pub turns: u32,
    pub transcript_entries: u32,
    pub comments: u32,
    pub permissions: u32,
    /// `refs/orochi/<task>/*` snapshot refs deleted from the bare repo.
    pub snapshot_refs: u32,
    pub branch: BranchOutcome,
    /// The audit log is history and is never touched.
    pub audit_kept: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchAction {
    /// The task has no branch (never started), or it is already gone.
    #[default]
    None,
    Deleted,
    Kept,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BranchOutcome {
    pub name: Option<String>,
    pub action: BranchAction,
    /// Why the branch was deleted / kept, e.g. `pushed to origin/x`, `has unpushed commits`.
    pub reason: Option<String>,
}

impl BranchOutcome {
    /// One line for humans: `kept branch X (has unpushed commits)`.
    pub fn describe(&self) -> String {
        let name = self.name.as_deref().unwrap_or("-");
        let why = self
            .reason
            .as_deref()
            .map(|r| format!(" ({r})"))
            .unwrap_or_default();
        match self.action {
            BranchAction::None => "no local branch".to_string(),
            BranchAction::Deleted => format!("branch {name} deleted{why}"),
            BranchAction::Kept => format!("kept branch {name}{why}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enums_are_snake_case() {
        assert_eq!(
            serde_json::to_string(&AgentState::WaitingPermission).unwrap(),
            "\"waiting_permission\""
        );
        assert_eq!(serde_json::to_string(&Turn::Me).unwrap(), "\"me\"");
        assert_eq!(
            serde_json::to_string(&TaskKind::Review).unwrap(),
            "\"review\""
        );
        assert_eq!(
            serde_json::to_string(&SlotState::Dirty).unwrap(),
            "\"dirty\""
        );
    }
}
