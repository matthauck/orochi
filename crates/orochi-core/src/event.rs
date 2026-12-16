//! Harness-agnostic events carried on the in-process bus and over `WS /api/events`.

use crate::ids::*;
use crate::model::*;
use crate::transcript::TranscriptEntry;
use serde::{Deserialize, Serialize};

fn default_true() -> bool {
    true
}

/// JSON: `{ "type": "task_updated", ... }` (internally tagged, snake_case).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// Sent once on WS connect, before any other event.
    Hello {
        version: String,
        /// Identifies the served web build (changes when the web assets are reinstalled);
        /// clients reload themselves when it changes across reconnects.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        web_build: Option<String>,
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
    /// Live output of a running `!` command (coalesced, at most every ~100ms). `offset` is the
    /// output bytes before `data` and `output_bytes` the total after it; a chunk at or below
    /// what a client has is a duplicate, one past it means skipped bytes (see docs/api.md).
    ShellOutput {
        task_id: TaskId,
        seq: u64,
        run_id: ShellRunId,
        offset: u64,
        data: String,
        output_bytes: u64,
    },
    /// Live output of a running background job (the agent's backgrounded Bash), read from the
    /// file the harness named; `id` is its `tool_use_id` (as in `TaskView.activity`). Offsets
    /// work as on `ShellOutput`; there is no final entry: `GET .../activity/:id/output` gives
    /// the tail at any time.
    BackgroundOutput {
        task_id: TaskId,
        id: String,
        offset: u64,
        data: String,
        output_bytes: u64,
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
    /// Live progress of a repo's background clone (throttled); see `Repo.clone`.
    RepoCloneProgress {
        repo_id: RepoId,
        clone: RepoClone,
    },
    /// A failed clone was removed (`DELETE /api/repos/:id`).
    RepoRemoved {
        repo_id: RepoId,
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
    /// An item of a task's report was created or changed (docs/report.md). Clients upsert by
    /// `id`.
    ReportItem {
        item: crate::ReportItem,
    },
    /// M3 (docs/api-m3.md): a mirrored PR changed. Clients upsert by (forge, owner, repo, number).
    PrUpdated {
        pr: crate::pr::PrView,
    },
    /// M3: forge poll state changed.
    ForgeStatus {
        status: crate::pr::ForgeStatus,
    },
    /// A forge was removed from (or disabled in) the config: its status, PRs and events are
    /// gone. Clients drop them (PRs with `pr.forge == forge`).
    ForgeRemoved {
        forge: String,
    },
    /// The daemon started or stopped draining (`POST/DELETE /api/drain`). `running` is the
    /// count when the event was emitted; clients poll `GET /api/drain` to keep it fresh.
    DrainStatus {
        status: crate::pr::DrainStatus,
    },
    /// The host's Codex login changed or a sign-in moved on; same body as
    /// `GET /api/codex/auth`.
    CodexAuth {
        status: crate::codex_auth::CodexAuthStatus,
    },
    /// The daemon host's Claude login changed or a remote login flow moved on
    /// (`/api/claude/auth`); same body as `GET /api/claude/auth`.
    ClaudeAuth {
        status: crate::claude_auth::ClaudeAuthStatus,
    },
    /// The shared Bazel pool changed state (`/api/bazel-pool`); same body as
    /// `GET /api/bazel-pool`.
    BazelPool {
        status: crate::bazel_pool::BazelPoolStatus,
    },
    /// A gated build was queued, started, paused, resumed or ended (`/api/builds`); same body
    /// as `GET /api/builds`.
    Builds {
        status: crate::build_gate::BuildsStatus,
    },
    /// A key the daemon holds changed state (`/api/keys`): loaded, locked, unlocked, unusable.
    KeyStatus {
        key: crate::keys::KeyStatus,
    },
    /// A push the notification hub delivered (after coalescing and quiet hours), published for
    /// any backend including `none`. `route` is an in-app hash route; `kind` is a notify kind
    /// or `"summary"`.
    Notification {
        kind: String,
        title: String,
        body: String,
        route: String,
        priority: u8,
    },
    /// M4: a rule matched an event (or was skipped by a limit); see `RuleFiring.outcome`.
    RuleFired {
        firing: crate::RuleFiring,
    },
    /// The account's subscription limit windows changed (`GET /api/usage` `limits`).
    PlanLimits {
        limits: crate::PlanLimits,
        /// Whose limits: claude's (`anthropic`, absent on older daemons) or codex's (`open_ai`).
        #[serde(default = "anthropic")]
        vendor: crate::Vendor,
    },
}

fn anthropic() -> crate::Vendor {
    crate::Vendor::Anthropic
}

/// Task plus derived status, as served by `GET /api/tasks`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskView {
    #[serde(flatten)]
    pub task: Task,
    pub turn: Turn,
    /// `None` when the task has no session yet.
    pub agent_state: Option<AgentState>,
    /// The agent's own end-of-turn verdict (see `status::parse_status_line`); cleared when a
    /// new turn starts or the task is done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_status: Option<crate::AgentStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_status_reason: Option<String>,
    /// Where the task stands, from [`crate::TaskStatus::derive`]: the one status clients show.
    pub status: crate::TaskStatus,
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
    /// The harness (`claude`, `claude-tmux`, `codex`) the task's sessions run under, derived
    /// from its model; `None` when the daemon cannot say (tests, no resolver attached).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    /// What that harness supports, so clients hide what it cannot do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Box<crate::HarnessCapabilities>>,
    /// Running (and recently finished) subagents / background tasks of the live session.
    #[serde(default)]
    pub activity: crate::SubWorkActivity,
    /// Context fill and spend (see [`TaskUsage`]).
    #[serde(default)]
    pub usage: TaskUsage,
    /// What the running agent is blocked on, if anything: `ci` while it waits in the
    /// `ci_status` tool. Omitted otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<String>,
    /// A subscription usage limit stopped the agent's turn: when orochi next checks whether
    /// the window has reset and, if it has, tells the agent to continue. Cleared when that
    /// happens or when a message is sent. Omitted otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_resume_at: Option<crate::Timestamp>,
    /// Whether a turn a usage limit stopped is continued once the window resets: the task's
    /// own `auto_resume`, else the config's `auto_resume_on_limit`.
    #[serde(default = "default_true")]
    pub auto_resume_on_limit: bool,
    /// Set while the task's first session is being prepared; omitted otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starting: Option<StartPhase>,
}

/// Which part of starting a task is under way (`TaskView.starting`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartPhase {
    /// The repo is still being cloned; the start continues when it is ready.
    Clone,
    /// A worktree is being leased / created and its branch (the PR head) checked out.
    Worktree,
    /// The agent session is being spawned.
    Agent,
}

/// Context window assumed when the harness has not reported one (tmux transcripts carry none,
/// and headless only reports it at the end of a turn).
pub const DEFAULT_CONTEXT_WINDOW: u64 = 200_000;
/// Window assumed instead when the context already exceeds [`DEFAULT_CONTEXT_WINDOW`].
pub const LARGE_CONTEXT_WINDOW: u64 = 1_000_000;

/// The context window a model name implies on its own: claude's `[1m]` suffix (e.g.
/// `opus[1m]`, `claude-opus-5-5[1m]`) selects the 1M window.
pub fn window_hint(model: &str) -> Option<u64> {
    model
        .trim()
        .to_ascii_lowercase()
        .ends_with("[1m]")
        .then_some(LARGE_CONTEXT_WINDOW)
}

/// Per-task context and cost, served as `TaskView.usage`.
///
/// Tokens and cost are summed over all of the task's sessions. The context figures describe the
/// current (latest) session: the prompt size (input + cache creation + cache read tokens) of its
/// most recent assistant message, which drops after Claude compacts.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TaskUsage {
    /// Tokens in the last prompt the model saw; `None` before the first assistant message.
    pub context_tokens: Option<u64>,
    /// Context window size; `None` when there is no context yet.
    pub context_window: Option<u64>,
    /// True when `context_window` is a guess (the harness never reported it).
    pub context_window_assumed: bool,
    /// `context_tokens / context_window` in percent (0-100+, one decimal).
    pub context_pct: Option<f64>,
    pub cost_usd: f64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    /// Cache creation (write) tokens.
    pub cache_write_tokens: u64,
}

impl TaskUsage {
    /// `reported_window`: the window the harness reported (this session, else the last one the
    /// task knew).
    pub fn new(
        totals: &crate::Usage,
        context_tokens: Option<u64>,
        reported_window: Option<u64>,
    ) -> Self {
        let (context_window, assumed) = match (context_tokens, reported_window) {
            (None, _) => (None, false),
            (Some(_), Some(w)) if w > 0 => (Some(w), false),
            (Some(t), _) if t > DEFAULT_CONTEXT_WINDOW => (Some(LARGE_CONTEXT_WINDOW), true),
            (Some(_), _) => (Some(DEFAULT_CONTEXT_WINDOW), true),
        };
        let context_pct = match (context_tokens, context_window) {
            (Some(t), Some(w)) => Some((t as f64 / w as f64 * 1000.0).round() / 10.0),
            _ => None,
        };
        Self {
            context_tokens,
            context_window,
            context_window_assumed: assumed,
            context_pct,
            cost_usd: totals.cost_usd,
            input_tokens: totals.input_tokens,
            output_tokens: totals.output_tokens,
            cache_read_tokens: totals.cache_read_tokens,
            cache_write_tokens: totals.cache_creation_tokens,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_usage_context_pct_and_assumed_window() {
        let t = crate::Usage::default();
        let u = TaskUsage::new(&t, Some(84_100), Some(200_000));
        assert_eq!(
            (u.context_pct, u.context_window_assumed),
            (Some(42.1), false)
        );
        let u = TaskUsage::new(&t, Some(50_000), None);
        assert_eq!(u.context_window, Some(DEFAULT_CONTEXT_WINDOW));
        assert!(u.context_window_assumed);
        let u = TaskUsage::new(&t, Some(300_000), None);
        assert_eq!(u.context_window, Some(LARGE_CONTEXT_WINDOW));
        assert_eq!(
            window_hint("claude-opus-5-5[1m]"),
            Some(LARGE_CONTEXT_WINDOW)
        );
        assert_eq!(window_hint("opus"), None);
        let u = TaskUsage::new(&t, None, Some(200_000));
        assert_eq!((u.context_pct, u.context_window), (None, None));
    }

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
