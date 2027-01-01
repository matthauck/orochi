//! Harness-agnostic types: the traits, the event enum and the session spec.

use async_trait::async_trait;
use futures::stream::BoxStream;
use orochi_core::{Decision, SessionId, SubWorkEvent, TaskId, Usage};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

#[derive(Debug, thiserror::Error)]
pub enum HarnessError {
    #[error("failed to spawn harness `{binary}`: {source}")]
    Spawn {
        binary: String,
        #[source]
        source: std::io::Error,
    },
    #[error("harness process is not running")]
    NotRunning,
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unsupported harness version: {0}")]
    Version(String),
    /// The harness (or this version of it) cannot do what was asked.
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("harness error: {0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, HarnessError>;

/// What gives the processes of an untrusted checkout no SSH agent. Set rather than removed, since
/// a tmux server or the login environment would otherwise supply one; the ssh command also
/// overrides an `IdentityAgent` in `~/.ssh/config`, and a shell that sets the variable again.
pub const NO_SSH_AGENT_ENV: [(&str, &str); 2] = [
    ("SSH_AUTH_SOCK", ""),
    ("GIT_SSH_COMMAND", "ssh -o IdentityAgent=none"),
];

/// Everything the harness needs to start or resume a session.
#[derive(Debug, Clone)]
pub struct SessionSpec {
    /// Working directory: the leased slot path.
    pub cwd: PathBuf,
    /// orochi's own session id (used in the generated MCP config / logs).
    pub session_id: SessionId,
    /// Task id, used by the snapshot hooks (`orochi snapshot --task <id>`).
    pub task_id: TaskId,
    /// Sent as the first user message right after spawn, if set.
    pub initial_prompt: Option<String>,
    /// Files attached to `initial_prompt`.
    pub initial_attachments: Vec<Attachment>,
    /// Passed verbatim to `--permission-mode` (`manual`, `acceptEdits`, `plan`, `auto`, ...).
    pub permission_mode: String,
    /// `--model` (alias or full name); `None` = claude's default.
    pub model: Option<String>,
    /// `--effort` (`low`..`max`); `None` = claude's default.
    pub effort: Option<String>,
    /// `--append-system-prompt`.
    pub append_system_prompt: Option<String>,
    /// Extra environment variables for the child process (layered on top of `base_env`).
    pub env: Vec<(String, String)>,
    /// The environment to start from instead of the daemon's own: the user's login-shell
    /// environment (`[env] login_shell`). `None` = inherit the daemon's.
    pub base_env: Option<std::sync::Arc<Vec<(String, String)>>>,
    /// `--add-dir` directories the agent may read without asking (e.g. the task's attachments).
    pub add_dirs: Vec<PathBuf>,
    /// Codex only: directories, besides `cwd` and `add_dirs`, whose files read-only shell
    /// commands may read without asking (the repo's clone).
    pub read_dirs: Vec<PathBuf>,
    /// Directories outside the cwd the agent's shell commands may write (Codex's sandbox: a
    /// clone's `.bare/`, where commits go), minus `edit_protected_paths`.
    pub write_dirs: Vec<PathBuf>,
    /// Absolute paths (gitignore-style patterns) the agent's file tools may read but not write
    /// (`Edit(...)` deny rules, which also cover `Write`): the session's clone's own files that
    /// orochi or git act on outside the agent's permission prompts (`.orochi/`, `.bare/`, the
    /// `.git` pointer files).
    pub edit_protected_paths: Vec<String>,
    /// Codex only: paths its sandbox denies reading and writing for this session, replacing the
    /// adapter's `protected_paths` (which can contain a directory that holds the session's
    /// clone). `None` = the adapter's.
    pub deny_paths: Option<Vec<String>>,
    /// With `resume`: continue in a copy of the session under a new harness id instead of
    /// appending to it (`--fork-session`). The new id arrives in `Init`.
    pub fork_session: bool,
    /// With `resume`: drop everything after this message of the session's chain (claude's
    /// message `uuid`, see [`HarnessEvent::Checkpoint`]; `--resume-session-at`). Only valid
    /// together with `fork_session`, so the original session stays intact.
    pub resume_at: Option<String>,
    /// This session's agent token file, which its MCP server and hooks read (`--token-file`).
    /// The daemon writes it before launching; `None` = `<runtime_dir>/<session id>.token`.
    pub token_file: Option<PathBuf>,
    /// `--name`: the session's display name, which is also the name other Claude sessions on
    /// this machine address it by (`ListAgents` / `SendMessage`). `None` = claude's own pick.
    pub name: Option<String>,
    /// `cwd` holds code the user did not write (a PR head under review): claude loads only
    /// the user's own settings and orochi's (`--setting-sources user --strict-mcp-config`),
    /// never the checkout's `.claude/settings*.json` hooks/permissions/env or its `.mcp.json`
    /// servers, and the workspace is not pre-trusted. Set on every launch of such a task.
    pub untrusted_workspace: bool,
    /// argv to run the agent under, before its own command: e.g. `systemd-run --user --scope
    /// ... --`, which puts it in a cgroup of its own and then execs it (same pid). Empty = none.
    pub launch_prefix: Vec<String>,
}

/// A `Command` for `program`, run through `prefix` (see [`SessionSpec::launch_prefix`]).
pub fn prefixed_command(prefix: &[String], program: &std::path::Path) -> tokio::process::Command {
    match prefix.split_first() {
        Some((first, rest)) => {
            let mut c = tokio::process::Command::new(first);
            c.args(rest).arg(program);
            c
        }
        None => tokio::process::Command::new(program),
    }
}

/// Flags that keep a checkout's project config out of a session (see
/// [`SessionSpec::untrusted_workspace`]). orochi's own hooks and MCP server still apply: they
/// come from `--settings` and `--mcp-config`.
pub const UNTRUSTED_WORKSPACE_ARGS: [&str; 3] =
    ["--setting-sources", "user", "--strict-mcp-config"];

impl SessionSpec {
    pub fn new(cwd: impl Into<PathBuf>, session_id: SessionId, task_id: TaskId) -> Self {
        Self {
            cwd: cwd.into(),
            session_id,
            task_id,
            initial_prompt: None,
            initial_attachments: Vec::new(),
            permission_mode: "manual".into(),
            model: None,
            effort: None,
            append_system_prompt: None,
            env: Vec::new(),
            base_env: None,
            add_dirs: Vec::new(),
            read_dirs: Vec::new(),
            write_dirs: Vec::new(),
            edit_protected_paths: Vec::new(),
            deny_paths: None,
            fork_session: false,
            resume_at: None,
            token_file: None,
            name: None,
            untrusted_workspace: false,
            launch_prefix: Vec::new(),
        }
    }
}

/// A message from the user to the agent.
#[derive(Debug, Clone, PartialEq)]
pub struct UserMessage {
    pub text: String,
    /// Files sent with the message, in order.
    pub attachments: Vec<Attachment>,
}

/// Image types sent inline as base64 image blocks (by harnesses that can carry bytes).
pub const INLINE_IMAGE_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

/// Whether an attachment of this media type travels as an inline image block; every other
/// file is referenced by path and the agent reads it itself (Read handles PDFs, text, ...).
pub fn is_inline_image(media_type: &str) -> bool {
    INLINE_IMAGE_TYPES.contains(&media_type)
}

/// A file on disk that goes with a [`UserMessage`]. Harnesses that take image bytes
/// (stream-json) inline images; everything else (and every file for tmux) is referenced by
/// path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    pub media_type: String,
    /// Absolute path of the stored file.
    pub path: PathBuf,
}

impl UserMessage {
    pub fn text(s: impl Into<String>) -> Self {
        Self {
            text: s.into(),
            attachments: Vec::new(),
        }
    }

    pub fn with_attachments(mut self, attachments: Vec<Attachment>) -> Self {
        self.attachments = attachments;
        self
    }

    /// The text with `[attached image: <path>]` / `[attached file: <path>]` lines appended,
    /// for harnesses that cannot carry image bytes (the agent reads the files itself).
    pub fn text_with_attachment_paths(&self) -> String {
        self.text_with_paths_of(self.attachments.iter())
    }

    /// The text with a path line for each of `atts` appended.
    pub fn text_with_paths_of<'a>(&self, atts: impl Iterator<Item = &'a Attachment>) -> String {
        let mut out = self.text.clone();
        for a in atts {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&attachment_line(a));
        }
        out
    }
}

/// `[attached image: <path>]` for images, `[attached file: <path> (<media type>)]` otherwise.
pub fn attachment_line(a: &Attachment) -> String {
    if a.media_type.starts_with("image/") {
        format!("[attached image: {}]", a.path.display())
    } else {
        format!("[attached file: {} ({})]", a.path.display(), a.media_type)
    }
}

/// Handle used to answer a [`HarnessEvent::PermissionRequest`]. Clonable so events can be
/// broadcast; only the first `send` takes effect.
#[derive(Debug, Clone)]
pub struct PermissionReply {
    tx: Arc<Mutex<Option<oneshot::Sender<Decision>>>>,
    /// Set by the harness when the question went away without an answer (the turn was
    /// interrupted, the process exited): whoever is still asking the user can stop.
    cancel: Arc<tokio::sync::watch::Sender<bool>>,
}

impl PermissionReply {
    pub fn channel() -> (Self, oneshot::Receiver<Decision>) {
        let (tx, rx) = oneshot::channel();
        let (cancel, _) = tokio::sync::watch::channel(false);
        (
            Self {
                tx: Arc::new(Mutex::new(Some(tx))),
                cancel: Arc::new(cancel),
            },
            rx,
        )
    }

    /// Returns true if the decision was delivered.
    pub fn send(&self, d: Decision) -> bool {
        let tx = self.tx.lock().ok().and_then(|mut g| g.take());
        tx.map(|tx| tx.send(d).is_ok()).unwrap_or(false)
    }

    /// The harness no longer waits for an answer (and so will not read one).
    pub fn cancel(&self) {
        self.cancel.send_replace(true);
    }

    /// Resolves once the harness [`cancel`](Self::cancel)led the question. Harnesses whose
    /// questions can outlive their turn (Codex) use it; for the others it never resolves.
    pub async fn cancelled(&self) {
        let mut rx = self.cancel.subscribe();
        let _ = rx.wait_for(|c| *c).await;
    }
}

/// Events a harness session emits, in order.
#[derive(Debug, Clone)]
pub enum HarnessEvent {
    /// Session established. `harness_id` is the id to pass to `resume` later.
    /// Emitted once per process (the CLI repeats `init` every turn; the adapter dedups).
    Init {
        harness_id: String,
        model: Option<String>,
        tools: Vec<String>,
        /// Names `claude` accepts as `/<name>` in a user message, skills included (init's
        /// `slash_commands` minus `terminal_slash_commands`, which only work in the TUI).
        slash_commands: Vec<String>,
        /// The subset of `slash_commands` that are skills (init's `skills`; names only).
        skills: Vec<String>,
    },
    /// The reasoning-effort level claude actually runs this session with (`low`..`max`), when
    /// the harness can see it. The stream-json `init` carries none; the interactive
    /// transcript stamps it on assistant entries, so the tmux backend reports it once, from
    /// the first one. The daemon pins a default effort to it.
    Effort {
        level: String,
    },
    /// A message of the main conversation was recorded under this id (claude's message
    /// `uuid`): the newest point a later session can be resumed or forked at
    /// ([`SessionSpec::resume_at`]). Comes after the message's other events. Subagent
    /// messages never produce one.
    Checkpoint {
        uuid: String,
    },
    /// Incremental assistant text (a full block when partial messages are off).
    AssistantText {
        delta: String,
    },
    /// Extended-thinking text (a delta with partial messages, else a whole block). May be
    /// empty: a marker that a thinking block started (the CLI often withholds the text) or
    /// that a `redacted_thinking` block arrived. Signatures/redacted payloads are dropped.
    Thinking {
        delta: String,
    },
    /// The main conversation's current text or thinking block is complete: no more deltas for
    /// it. What comes next can take a while (a tool call is only reported once its whole input
    /// is written), so the daemon closes the streaming transcript entry here instead of
    /// waiting for it. May also follow other blocks, where it means nothing.
    BlockEnd,
    /// A whole text or thinking block a subagent wrote (never a delta): its working prose, and
    /// its final report. `parent` is the tool_use id of the Task/Agent call that started it.
    /// Kept apart from `AssistantText`/`Thinking`, which are the main conversation's.
    SubagentText {
        parent: String,
        text: String,
        thinking: bool,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
        /// `Some(tool_use id of the Task/Agent call)` when a subagent made this call.
        parent: Option<String>,
    },
    ToolResult {
        id: String,
        ok: bool,
        /// Truncated text of the result.
        summary: String,
        /// As on `ToolUse`: the result of a subagent's own call.
        parent: Option<String>,
    },
    /// A subagent or background task started, progressed or ended (see PROTOCOL.md).
    SubWork(SubWorkEvent),
    /// The main conversation's tool call `id` (a `Bash` command, a foreground subagent) now
    /// runs in the foreground as something [`HarnessSession::background`] can move to the
    /// background. It stops being one at its `ToolResult` (or the end of the turn).
    ForegroundTask {
        id: String,
    },
    /// NOT emitted by the Claude adapter: its permission prompts arrive at the daemon via the
    /// `mcp__orochi__approve` MCP tool (see PROTOCOL.md). Kept for harnesses that stream them
    /// (and for `FakeHarness`).
    PermissionRequest {
        id: String,
        tool: String,
        input: Value,
        reply: PermissionReply,
    },
    /// Context size changed: `tokens` is the prompt size (input + cache creation + cache read)
    /// of the latest assistant message, or the post-compaction size; `window` is the model's
    /// context window when the harness reports it. Either may be absent.
    Context {
        tokens: Option<u64>,
        window: Option<u64>,
    },
    /// A turn finished. `stop_reason` is the model stop reason (`end_turn`, ...) or, when
    /// absent, the CLI terminal reason (e.g. `aborted_streaming` after an interrupt).
    /// `usage.cost_usd` is the cost of this turn only.
    TurnEnd {
        stop_reason: String,
        usage: Usage,
    },
    /// Subscription limit windows (claude's `rate_limit_event`): account-wide, carries only
    /// the windows the CLI reported this time.
    RateLimits(orochi_core::PlanLimits),
    /// claude said a subscription usage limit stopped the turn (`api_error:
    /// "usage_limit_reached"` on its API-error message), with the reset its `rate_limit_info`
    /// carries. Comes before the turn's [`Error`](Self::Error).
    UsageLimit {
        resets_at: Option<orochi_core::Timestamp>,
    },
    Error {
        message: String,
    },
    /// Process exited; always the last event.
    Exited {
        code: Option<i32>,
    },
}

/// Harness name of the OpenAI Codex backend (`codex app-server`).
pub const CODEX_HARNESS_NAME: &str = "codex";

pub use orochi_core::HarnessCapabilities;

#[async_trait]
pub trait Harness: Send + Sync {
    /// What this backend can do; clients hide the rest. Defaults to the full Claude set.
    fn capabilities(&self) -> HarnessCapabilities {
        HarnessCapabilities::claude()
    }
    async fn start(&self, spec: SessionSpec) -> Result<Box<dyn HarnessSession>>;
    async fn resume(&self, spec: SessionSpec, harness_id: &str) -> Result<Box<dyn HarnessSession>>;
}

#[async_trait]
pub trait HarnessSession: Send {
    /// The harness's own session id; known after `Init` (immediately for `resume`).
    fn harness_id(&self) -> Option<&str>;
    /// The OS pid of the root process the session runs under (the claude child, the tmux pane's
    /// process), if it has one. The daemon uses it to tell its own agents' processes apart from
    /// other local clients.
    fn pid(&self) -> Option<u32> {
        None
    }
    /// Start a new turn, or queue a follow-up if a turn is running.
    async fn send(&mut self, msg: UserMessage) -> Result<()>;
    /// Abort the current turn; the process stays alive for the next `send`.
    async fn interrupt(&mut self) -> Result<()>;
    /// Stop one running task (subagent / background job) by the harness's own task id (see
    /// `SubWorkEvent::TaskRef`). The end is reported through the event stream. `Unsupported`
    /// when the harness cannot (claude-tmux, an old CLI).
    async fn stop_task(&mut self, _task_id: &str) -> Result<()> {
        Err(HarnessError::Unsupported(
            "this harness cannot stop background tasks".into(),
        ))
    }
    /// Move foreground work to the background, as Ctrl+B does in claude's terminal UI: the
    /// call `tool_use_id` (see [`HarnessEvent::ForegroundTask`]), or every foreground task
    /// when `None`. The turn goes on; a backgrounded command is then reported as background
    /// sub-work. `Unsupported` when the harness cannot.
    async fn background(&mut self, _tool_use_id: Option<&str>) -> Result<()> {
        Err(HarnessError::Unsupported(
            "this harness cannot move work to the background".into(),
        ))
    }
    /// Take the event stream. Can be taken once; later calls return an empty stream.
    fn events(&mut self) -> BoxStream<'static, HarnessEvent>;
    /// Close stdin, wait briefly, then kill the process group.
    async fn shutdown(&mut self) -> Result<()>;
}

/// The `summary` of a tool result: its first `max` characters (then `…`). PR URLs
/// (`…/pull/<n>`) in the part cut off are appended, so the daemon still sees the PR a
/// `git push && gh pr create` opened when the push output alone fills the summary.
pub fn result_summary(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let cut = text.char_indices().nth(max).map_or(text.len(), |(i, _)| i);
    let mut out = text[..cut].to_string();
    out.push('…');
    let mut urls: Vec<&str> = Vec::new();
    for word in text[cut..].split(|c: char| c.is_whitespace() || "()[]<>\"'`,".contains(c)) {
        let is_pr = (word.starts_with("https://") || word.starts_with("http://"))
            && word
                .rsplit_once("/pull/")
                .is_some_and(|(_, n)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        if is_pr && !urls.contains(&word) {
            urls.push(word);
        }
    }
    for u in urls {
        out.push('\n');
        out.push_str(u);
    }
    out
}

#[cfg(test)]
mod summary_tests {
    use super::result_summary;

    #[test]
    fn long_results_keep_pr_urls_from_the_cut_tail() {
        assert_eq!(result_summary("short", 10), "short");
        let push = "remote: x\n".repeat(20);
        let text = format!(
            "{push}remote: https://ghe.example/o/r/pull/new/feat\nhttps://ghe.example/o/r/pull/12\n"
        );
        let s = result_summary(&text, 50);
        assert!(s.starts_with("remote: x\n"), "{s}");
        assert!(s.ends_with("…\nhttps://ghe.example/o/r/pull/12"), "{s}");
        assert!(!s.contains("pull/new"), "{s}");
    }
}

#[cfg(test)]
mod attachment_tests {
    use super::*;

    #[test]
    fn paths_are_appended_for_harnesses_without_image_support() {
        let m = UserMessage::text("look").with_attachments(vec![Attachment {
            media_type: "image/png".into(),
            path: "/d/a.png".into(),
        }]);
        assert_eq!(
            m.text_with_attachment_paths(),
            "look\n[attached image: /d/a.png]"
        );
        assert_eq!(UserMessage::text("x").text_with_attachment_paths(), "x");
        let only = UserMessage::text("").with_attachments(m.attachments.clone());
        assert_eq!(
            only.text_with_attachment_paths(),
            "[attached image: /d/a.png]"
        );
        let pdf = UserMessage::text("x").with_attachments(vec![Attachment {
            media_type: "application/pdf".into(),
            path: "/d/b/spec.pdf".into(),
        }]);
        assert_eq!(
            pdf.text_with_attachment_paths(),
            "x\n[attached file: /d/b/spec.pdf (application/pdf)]"
        );
    }
}
