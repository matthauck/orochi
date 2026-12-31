//! Session supervisor: one tokio task per harness session, turning `HarnessEvent`s into
//! transcript entries, agent-state changes, usage and turn snapshots.

use crate::error::{ApiError, ApiResult};
use crate::state::{lock, AppState};
use futures::StreamExt;
use orochi_core::transcript::{RestoredMessage, SystemLevel, WithdrawReason};
use orochi_core::{
    AgentState, AgentStatus, Decision, Event, PermissionId, Session, SessionId, Task, TaskId,
    TranscriptEntry, TranscriptKind, Usage,
};
use orochi_harness::{HarnessEvent, HarnessSession, SessionSpec, UserMessage};
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

/// What the agent is told when a message I send skips its pending question.
pub(crate) const QUESTION_SUPERSEDED: &str = "The user sent a message instead of answering \
     this question; read their message (it follows) and do what it says.";

/// A send (or a wait inside one) slower than this is logged with where the time went.
const SLOW_SEND: Duration = Duration::from_secs(2);

/// How long [`AppState::live_session_handle`] waits for a closed session's runner to finish
/// cleaning up (a few DB writes) before starting a new session anyway.
const CLOSED_HANDLE_WAIT: Duration = Duration::from_secs(10);

/// How many sessions a message is offered to when the one it was sent to ends before
/// taking it: the first plus fresh ones started for it.
const SEND_ATTEMPTS: usize = 3;

/// How long a failed write waits to see whether the session is ending (then the message is
/// sent to a new one) before it counts as an error of a live session.
const CLOSE_AFTER_WRITE_ERROR: Duration = Duration::from_secs(2);

/// Whether `handle` is [closed](SessionHandle::is_closed) within `wait`.
async fn handle_closes(handle: &SessionHandle, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    while !handle.is_closed() {
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    true
}

/// How [`AppState::deliver`] hands a recorded message to the agent.
struct Delivery {
    /// What the agent reads (the message, after any hints put in front of it).
    agent_text: String,
    att_files: Vec<orochi_harness::Attachment>,
    /// Asked to steer into a running turn.
    steer: bool,
    /// Steered into the running turn of the session it goes to first.
    steered: bool,
    /// Held behind that session's running turn.
    queued: bool,
    /// Automated: held while the daemon drains.
    hold_for_drain: bool,
}

/// Why a session process is being shut down (decides what happens to its DB state).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitMode {
    /// Idle timeout / capacity: process goes away, state stays as is, resumable.
    Reap,
    /// Task done: session becomes `stopped`.
    Done,
    /// Daemon shutdown: leave everything marked active so it resumes on restart.
    Daemon,
}

pub(crate) enum Cmd {
    Send {
        text: String,
        attachments: Vec<orochi_harness::Attachment>,
        /// Written into a running turn ("steer now"): not a new turn.
        steer: bool,
        /// Transcript seqs of the user messages this hands to the agent (none for a turn sent
        /// again). Starting a turn records the first one's checkpoint as it goes out.
        seqs: Vec<u64>,
        reply: oneshot::Sender<Result<(), String>>,
    },
    Interrupt,
    /// Stop one running sub-work entry (`tool_use` id) via the harness (`stop_task`).
    StopTask {
        subwork_id: String,
        reply: oneshot::Sender<ApiResult<()>>,
    },
    /// Move a foreground command / subagent (`tool_use` id; `None` = all of them) to the
    /// background via the harness (Ctrl+B).
    Background {
        tool_use_id: Option<String>,
        reply: oneshot::Sender<ApiResult<()>>,
    },
    /// Deliver held messages now if no turn is running (closes the race where a message was
    /// held just as the turn ended).
    DeliverHeld,
    Shutdown {
        mode: ExitMode,
        reply: oneshot::Sender<()>,
    },
}

/// Handle to a live session actor.
pub struct SessionHandle {
    pub session_id: SessionId,
    pub task_id: TaskId,
    pub(crate) tx: mpsc::UnboundedSender<Cmd>,
    /// Turns sent but not yet ended (initial prompt + messages).
    pending_turns: AtomicUsize,
    last_activity: Mutex<Instant>,
    exit_mode: Mutex<Option<ExitMode>>,
    /// Task settings changed mid-turn: recycle the process when the turn ends.
    restart_pending: AtomicBool,
    /// Messages the user sent while a turn was running, `(transcript seq, text)`. They are not
    /// written to claude (its stdin queue cannot be taken back, and survives an interrupt, see
    /// PROTOCOL.md), so interrupt / withdraw can return them. Delivered when the turn ends.
    held: Mutex<Vec<(u64, String)>>,
    /// Verdict the agent reported this turn with the `set_status` MCP tool (last call wins).
    /// Takes precedence over the `orochi-status:` line when the turn ends; cleared when a new
    /// turn begins or a steered message is written mid-turn.
    tool_status: Mutex<Option<(AgentStatus, String)>>,
    /// The harness runs none of the repo's own Claude hooks (`HarnessCapabilities::stop_hook`
    /// is false), so the daemon does ([`crate::repo_hooks`]).
    repo_hooks: bool,
    /// Launched in `bypassPermissions`: stopped if a config reload no longer allows it.
    bypass: bool,
    /// Launched as for an untrusted checkout ([`crate::trust`]). One launched trusted whose
    /// task turns untrusted is restarted before it gets anything more.
    pub(crate) untrusted: bool,
    /// The runner left its loop: the process is gone or going, and nothing sent to `tx` is
    /// read any more. Set before the runner's cleanup (`Runner::finish`), which still holds the
    /// handle registered for a while; [`AppState::ensure_session`] never hands out a closed
    /// handle, so a message sent meanwhile starts a new session instead of being dropped.
    closed: AtomicBool,
}

impl SessionHandle {
    /// See [`SessionHandle::closed`].
    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Remember the `set_status` tool's verdict for the current turn.
    pub(crate) fn set_tool_status(&self, status: AgentStatus, reason: String) {
        *lock(&self.tool_status) = Some((status, reason));
    }

    /// Forget the pending tool verdict (a new turn began, or a steered message made it stale).
    pub(crate) fn clear_tool_status(&self) {
        *lock(&self.tool_status) = None;
    }

    fn take_tool_status(&self) -> Option<(AgentStatus, String)> {
        lock(&self.tool_status).take()
    }

    pub fn running(&self) -> bool {
        self.pending_turns.load(Ordering::SeqCst) > 0
    }

    pub(crate) fn has_held(&self) -> bool {
        !lock(&self.held).is_empty()
    }

    fn take_held(&self) -> Vec<(u64, String)> {
        std::mem::take(&mut *lock(&self.held))
    }

    /// Ask the runner to recycle the process (new flags) once the running turn ends.
    pub(crate) fn request_restart(&self) {
        self.restart_pending.store(true, Ordering::SeqCst);
    }

    fn begin_turn(&self) {
        self.clear_tool_status();
        self.pending_turns.fetch_add(1, Ordering::SeqCst);
        self.touch();
    }

    /// Returns the number of turns still pending.
    fn end_turn(&self) -> usize {
        self.touch();
        // Decrement without going below zero. A compare-exchange loop rather than `fetch_update`,
        // which newer toolchains deprecate in favour of `try_update` (not in our MSRV).
        let mut cur = self.pending_turns.load(Ordering::SeqCst);
        let prev = loop {
            match self.pending_turns.compare_exchange_weak(
                cur,
                cur.saturating_sub(1),
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(prev) => break prev,
                Err(actual) => cur = actual,
            }
        };
        prev.saturating_sub(1)
    }

    fn touch(&self) {
        *lock(&self.last_activity) = Instant::now();
    }

    pub fn idle_for(&self) -> Duration {
        lock(&self.last_activity).elapsed()
    }
}

fn summarize(text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    let mut s: String = t.chars().take(200).collect();
    if t.chars().count() > 200 {
        s.push('…');
    }
    Some(s)
}

impl AppState {
    /// `set_status` MCP tool: remember the verdict of `session_id`'s current turn. `404` when
    /// the session is not live (no running process to report for).
    pub async fn record_tool_status(
        &self,
        session_id: &SessionId,
        status: AgentStatus,
        reason: String,
    ) -> ApiResult<()> {
        let session = self.store.get_session(session_id).await?;
        let handle = self
            .session_handle(&session.task_id)
            .filter(|h| h.session_id == *session_id)
            .ok_or_else(|| ApiError::NotFound("session is not live".into()))?;
        handle.set_tool_status(status, reason);
        Ok(())
    }

    /// Persist and broadcast an agent state change for a session.
    pub async fn set_agent_state(&self, session_id: &SessionId, task_id: &TaskId, st: AgentState) {
        if let Err(e) = self.store.update_session_state(session_id, st).await {
            tracing::warn!(%session_id, error = %e, "update session state failed");
            return;
        }
        if let Err(e) = self.store.wake_task_snooze(task_id).await {
            tracing::warn!(%task_id, error = %e, "wake task snooze failed");
        }
        if st == AgentState::Running {
            // A new turn: the previous end-of-turn verdict no longer applies.
            if let Err(e) = self.store.set_agent_status(task_id, None).await {
                tracing::warn!(%task_id, error = %e, "clear agent status failed");
            }
        }
        match self.store.get_task_view(task_id).await {
            Ok(view) => {
                self.publish(Event::SessionStateChanged {
                    task_id: task_id.clone(),
                    session_id: session_id.clone(),
                    state: st,
                    turn: view.turn,
                });
                self.publish(Event::TaskUpdated { task: view });
                self.publish(Event::InboxChanged);
            }
            Err(e) => tracing::warn!(%task_id, error = %e, "task view failed"),
        }
    }

    /// Start (or resume) a harness process for `session` and register its actor.
    pub(crate) async fn spawn_session(
        self: &Arc<Self>,
        task: &Task,
        cwd: &std::path::Path,
        session: &Session,
        resume_id: Option<&str>,
        initial_prompt: Option<String>,
        extra_system: Option<&str>,
    ) -> ApiResult<Arc<SessionHandle>> {
        self.enforce_capacity().await;
        let mut spec = SessionSpec::new(cwd.to_path_buf(), session.id.clone(), task.id.clone());
        let in_slot = self.store.slot_for_task(&task.id).await?.is_some();
        // A PR head under review, or any checkout holding code from someone else's fork: none
        // of its project settings, hooks or MCP servers load, on this and every later launch
        // (resume, respawn after the worktree moved to new pushes). The marker check also
        // catches a checkout that still holds such code whatever the task's record says.
        let untrusted = self.settle_trust(task, Some(&session.id)).await.is_some()
            || orochi_git::is_untrusted_checkout(cwd).await;
        // Codex has none of claude's tools (EnterWorktree, TodoWrite, SendMessage, subagents):
        // its prompt says nothing about them. claude's text is unchanged.
        let codex = crate::tasks::harness_vendor(&session.harness) == orochi_core::Vendor::OpenAi;
        let (worktree, tools, peers) = if codex {
            (
                crate::worktrees::worktree_prompt_codex(in_slot),
                crate::worktrees::TOOLS_PROMPT_CODEX,
                crate::agent_tasks::PEERS_PROMPT_CODEX,
            )
        } else {
            (
                crate::worktrees::worktree_prompt(in_slot),
                crate::worktrees::TOOLS_PROMPT,
                crate::agent_tasks::PEERS_PROMPT,
            )
        };
        spec.append_system_prompt = Some(format!(
            "{}\n\n{}\n\n{}\n\n{}",
            worktree,
            crate::worktrees::status_prompt(),
            tools,
            crate::worktrees::DAEMON_ACCESS_PROMPT
        ));
        let repo = self.store.get_repo(&task.repo_id).await?;
        if orochi_git::awaits_first_push(&repo.bare_path, &repo.default_branch)
            .await
            .unwrap_or(false)
        {
            if let Some(s) = spec.append_system_prompt.as_mut() {
                s.push_str("\n\n");
                s.push_str(&crate::worktrees::empty_remote_prompt(&repo.default_branch));
            }
        }
        if task.pr_number.is_some() {
            // The first message is just `Review this PR: <url>`; the standing guidance for
            // forge text lives here instead.
            if let Some(p) = spec.append_system_prompt.as_mut() {
                p.push_str("\n\n");
                p.push_str(crate::worktrees::PR_SESSION_PROMPT);
            }
        }
        // My rules for this repo (`.orochi/AGENTS.md`), read fresh at each start or resume.
        if let Ok(repo) = self.store.get_repo(&task.repo_id).await {
            // A predictable name in Claude's own session lists (`list_tasks` reports it too);
            // agents talk through `message_task`, so the prompt does not mention it.
            spec.name = Some(orochi_core::peer_name(&repo.name, &task.id));
            if let Some(p) = spec.append_system_prompt.as_mut() {
                p.push_str("\n\n");
                p.push_str(peers);
                if crate::bazel_pool::uses_pool(&repo.root_path, cwd) {
                    p.push_str("\n\n");
                    p.push_str(crate::bazel_pool::BAZEL_PROMPT);
                }
            }
            if codex {
                // Claude Code loads CLAUDE.md / CLAUDE.local.md itself; Codex only knows
                // AGENTS.md, and does not find the clone root's files at all.
                let slot = self.store.slot_for_task(&task.id).await.ok().flatten();
                let slot_dir = slot.as_ref().map(|s| s.path.as_path());
                let slot_dir = slot_dir.filter(|_| !untrusted);
                let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
                if let (Some(sec), Some(p)) = (
                    crate::agent_rules::claude_md_section(
                        home.as_deref(),
                        &repo.root_path,
                        slot_dir,
                    )
                    .await,
                    spec.append_system_prompt.as_mut(),
                ) {
                    p.push_str("\n\n");
                    p.push_str(&sec);
                }
            }
            let rules = crate::agent_rules::read_rules(&repo).await;
            if let (Some(sec), Some(p)) = (
                crate::agent_rules::prompt_section(&rules),
                spec.append_system_prompt.as_mut(),
            ) {
                p.push_str("\n\n");
                p.push_str(&sec);
            }
        }
        if let (Some(extra), Some(p)) = (extra_system, spec.append_system_prompt.as_mut()) {
            p.push_str("\n\n");
            p.push_str(extra);
        }
        spec.initial_prompt = initial_prompt.clone();
        if initial_prompt.is_some() {
            // The first message is transcript seq 1.
            spec.initial_attachments = self.held_attachments(&task.id, &[1]).await;
        }
        // Attached files are referenced by path; let the agent read them without asking.
        let att_dir = self.attachment_dir(&task.id);
        match tokio::fs::create_dir_all(&att_dir).await {
            Ok(()) => spec.add_dirs.push(att_dir),
            Err(e) => {
                tracing::warn!(task = %task.id, error = %e, "could not create attachment dir")
            }
        }
        spec.untrusted_workspace = untrusted;
        let (mode, model, effort) = self.session_settings(task)?;
        let bypass = mode == orochi_core::settings::BYPASS_MODE;
        spec.permission_mode = mode;
        // The session's backend was fixed by the task's first session. If the effective model
        // now belongs to another vendor (the config's default changed), use the backend's own
        // default model instead of handing it a model it cannot run.
        let model = match model {
            Some(m)
                if orochi_core::models::vendor_of(&m)
                    != crate::tasks::harness_vendor(&session.harness) =>
            {
                tracing::warn!(task = %task.id, model = %m, harness = %session.harness,
                    "effective model is another vendor's than the task's backend; using the backend default");
                self.system_note(
                    &task.id,
                    Some(&session.id),
                    SystemLevel::Warning,
                    format!(
                        "model {m} belongs to another vendor than this task's backend ({}); using the backend's default model",
                        session.harness
                    ),
                )
                .await;
                None
            }
            other => other,
        };
        spec.model = model;
        spec.effort = effort;
        // The clone's WorktreeCreate hook tells orochi sessions apart from plain `claude` runs
        // by OROCHI_SESSION_ID; (re)install it so the session's cwd always has it.
        let repo = self.store.get_repo(&task.repo_id).await.ok();
        if let Some(repo) = &repo {
            self.install_clone_hooks(repo, cwd);
            if codex {
                if in_slot {
                    self.configure_codex_push_defaults(repo).await;
                }
                spec.edit_protected_paths = crate::clone_codex_protected_paths(&repo.root_path);
                // Exists before the sandbox lists what to deny (Linux lists existing paths).
                if let Err(e) = std::fs::create_dir_all(self.trusted_defaults_dir()) {
                    tracing::warn!(error = %e, "could not create the trusted checkouts' directory");
                }
                spec.write_dirs = crate::clone_write_dirs(&repo.root_path);
                spec.read_dirs = vec![repo.root_path.clone()];
                spec.deny_paths = Some(crate::protected_paths_for(
                    &self.config(),
                    Some(&repo.root_path),
                ));
            } else {
                spec.edit_protected_paths = crate::clone_edit_protected_paths(&repo.root_path);
            }
        }
        spec.base_env = self.user_env.get().await;
        spec.env = vec![
            ("OROCHI_SESSION_ID".into(), session.id.as_str().to_string()),
            ("OROCHI_DAEMON_URL".into(), self.info.url.clone()),
            (
                "OROCHI_SOCKET".into(),
                self.info.socket_path.display().to_string(),
            ),
        ];
        let base = spec.base_env.clone();
        spec.env.extend(
            self.task_env(
                &task.id,
                repo.as_ref(),
                base.as_deref().map(|v| &v[..]),
                untrusted,
            )
            .await,
        );
        // The first prompt passes the repo's `UserPromptSubmit` hooks like any typed message,
        // for a harness that runs none. A refused one fails the start, so the task does not
        // look as if it were working on it.
        let hooks_ours = self
            .harness_for(&session.harness)
            .map(|h| !h.capabilities().stop_hook)
            .unwrap_or(false);
        if let Some(prompt) = initial_prompt.as_deref().filter(|_| hooks_ours) {
            if let Some(why) = self.hook_refusal(&task.id, &session.id, prompt).await {
                self.withdraw_entries(
                    &task.id,
                    vec![(1, prompt.to_string())],
                    WithdrawReason::Withdraw,
                )
                .await;
                return Err(ApiError::BadRequest(why));
            }
        }
        // Its own cgroup scope on Linux ([`crate::cgroups`]); a tmux session's outlives us.
        let kind = if session.harness == orochi_harness::tmux::HARNESS_NAME {
            crate::cgroups::ScopeKind::Tmux
        } else {
            crate::cgroups::ScopeKind::Session
        };
        spec.launch_prefix = self.scope_prefix(kind, session.id.as_str());
        let harness = self.harness_for(&session.harness)?;
        // This launch's own agent token, revoked (and its file removed) when the session ends,
        // including when this function fails before the runner starts.
        let token_guard = SessionTokenGuard::issue(self, &session.id)
            .map_err(|e| ApiError::Internal(format!("writing the session token: {e}")))?;
        spec.token_file = Some(token_guard.path.clone());
        // A session made by a rewind or fork begins as a fork of an earlier conversation point.
        let fork = match resume_id {
            Some(_) => None,
            None => self.store.session_fork(&session.id).await?,
        };
        let chain = match &fork {
            Some(p) => Some(p.clone()),
            None => self.store.session_chain(&session.id).await?,
        };
        if initial_prompt.is_some() {
            // The task's first message (transcript seq 1) starts the conversation.
            self.record_checkpoint(&task.id, 1, chain.clone()).await;
        }
        let hs = match (resume_id, &fork) {
            (Some(id), _) => harness.resume(spec, id).await?,
            (None, Some(p)) => {
                self.place_claude_session(cwd, &p.harness_session_id).await;
                spec.fork_session = true;
                spec.resume_at = Some(p.message_uuid.clone());
                tracing::info!(task = %task.id, from = %p.harness_session_id, at = %p.message_uuid, "forking session");
                harness.resume(spec, &p.harness_session_id).await?
            }
            (None, None) => harness.start(spec).await?,
        };
        let (tx, rx) = mpsc::unbounded_channel();
        let handle = Arc::new(SessionHandle {
            session_id: session.id.clone(),
            task_id: task.id.clone(),
            tx,
            pending_turns: AtomicUsize::new(usize::from(initial_prompt.is_some())),
            last_activity: Mutex::new(Instant::now()),
            exit_mode: Mutex::new(None),
            restart_pending: AtomicBool::new(false),
            held: Mutex::new(Vec::new()),
            tool_status: Mutex::new(None),
            closed: AtomicBool::new(false),
            bypass,
            untrusted,
            repo_hooks: self
                .harness_for(&session.harness)
                .map(|h| !h.capabilities().stop_hook)
                .unwrap_or(false),
        });
        lock(&self.sessions).insert(task.id.clone(), handle.clone());
        let runner = Runner {
            state: self.clone(),
            handle: handle.clone(),
            vendor: crate::tasks::harness_vendor(&session.harness),
            nudge_status: self
                .harness_for(&session.harness)
                .map(|h| !h.capabilities().stop_hook)
                .unwrap_or(false),
            nudged: false,
            send_nudge: false,
            cur: None,
            dirty: false,
            think_started: None,
            turn_errored: false,
            limit_seen: false,
            overage_ok: false,
            last_text: String::new(),
            raw_text: String::new(),
            last_final: None,
            line_status: None,
            deliver_held: false,
            ordered_stream: session.harness != orochi_harness::tmux::HARNESS_NAME,
            open_tools: Vec::new(),
            repo_calls: std::collections::HashMap::new(),
            nudge_text: None,
            foreground: Vec::new(),
            interrupted: false,
            hid: None,
            chain,
            chain_dirty: false,
            last_turn: None,
            start_error: None,
            exit_reported: false,
        };
        // Held by the runner task, so every way the session ends (shutdown, crash, recycle,
        // kill, even a panic) unregisters the pid.
        if handle.repo_hooks {
            // SessionStart: the repo's hooks, for a harness that runs none. Their output is not
            // fed to the agent.
            let (state, tid, sid) = (self.clone(), task.id.clone(), session.id.clone());
            let source = if resume_id.is_some() {
                "resume"
            } else {
                "startup"
            };
            tokio::spawn(async move {
                state
                    .run_repo_hook(&tid, &sid, "SessionStart", json!({"source": source}))
                    .await;
            });
        }
        let pid_guard = AgentPidGuard::register(self, hs.pid(), &session.id);
        // For the next daemon, should this one be killed. A tmux session is meant to outlive us.
        let pid_file = match kind {
            crate::cgroups::ScopeKind::Tmux => None,
            _ => hs.pid().and_then(|p| {
                crate::leftovers::PidFile::write(&self.info.run_dir(), session.id.as_str(), p)
            }),
        };
        tokio::spawn(async move {
            let _pid_guard = pid_guard;
            let _pid_file = pid_file;
            let _token_guard = token_guard;
            runner.run(hs, rx).await
        });
        Ok(handle)
    }

    /// The task's worktree was deleted from disk: nothing in it can be saved, but its branch
    /// lives in the repo. Forget the slot and start over like an unarchived task: a fresh
    /// session (Claude cannot resume in another directory) that [`Self::ensure_session`] puts
    /// on a new worktree of that branch with a recap. An idle process still sitting in the
    /// deleted folder goes first; a running turn is left to finish. When the whole clone is
    /// missing nothing is touched: `409` until it is back.
    async fn recover_gone_worktree(self: &Arc<Self>, task_id: &TaskId) -> ApiResult<()> {
        let task = self.store.get_task(task_id).await?;
        let repo = self.store.get_repo(&task.repo_id).await?;
        if let Err(e) = crate::worktrees::require_clone(&repo) {
            return match self.session_handle(task_id) {
                Some(h) if h.running() => Ok(()),
                _ => Err(e),
            };
        }
        let Some(slot) = self.store.slot_for_task(task_id).await? else {
            return Ok(());
        };
        if orochi_git::is_worktree_root(&slot.path).await {
            // None when the daemon started while the clone was missing.
            if !lock(&self.watchers).contains_key(task_id) {
                self.start_watcher(&task, &slot).await;
            }
            return Ok(());
        }
        crate::worktrees::require_clone(&repo)?;
        if let Some(h) = self.session_handle(task_id) {
            if h.running() {
                return Ok(());
            }
            self.shutdown_session(&h, ExitMode::Reap).await;
        }
        if !self.forget_if_gone(&repo, &slot).await? {
            return Ok(());
        }
        let harness = self.harness_name_for(&task).await;
        let session = self.store.create_session(task_id, &harness).await?;
        let what = match task.branch.as_deref() {
            Some(b) => format!("setting up a new one on branch {b}"),
            None => "continuing in the main checkout".to_string(),
        };
        self.system_note(
            task_id,
            Some(&session.id),
            SystemLevel::Warning,
            format!(
                "worktree {} was deleted from disk (uncommitted changes in it are gone); {what}",
                slot.name
            ),
        )
        .await;
        self.emit_task_updated_quiet(task_id).await;
        Ok(())
    }

    /// Make sure the task has a live session process, resuming it if it was reaped/stopped.
    pub(crate) async fn ensure_session(
        self: &Arc<Self>,
        task_id: &TaskId,
    ) -> ApiResult<Arc<SessionHandle>> {
        // A task still starting up gets its first prompt from that start, not from a second
        // session spawned here; wait before taking the spawn lock (startup needs it).
        self.wait_activation(task_id).await;
        // Right after a restart: not before the last daemon's leftovers are sorted out, or
        // `recover_state` would judge a turn this message started.
        self.wait_recovered().await;
        self.recover_gone_worktree(task_id).await?;
        // A live session needs no spawn lock. The lock is global and held through a whole
        // spawn (which can reap another session to stay under `max_sessions` and wait for the
        // login-shell environment), so taking it here made every message wait for any task's
        // session to start.
        if let Some(h) = self.live_session_handle(task_id).await {
            if h.untrusted || !self.turned_untrusted(task_id).await {
                return Ok(h);
            }
            self.enforce_trust(task_id).await;
            // A running turn is interrupted and restarted when it ends; the caller's message
            // waits for that.
            if h.running() {
                return Ok(h);
            }
            self.shutdown_session(&h, ExitMode::Reap).await;
        }
        let waited = Instant::now();
        let _g = self.spawn_lock.lock().await;
        let waited = waited.elapsed();
        if waited > SLOW_SEND {
            tracing::info!(%task_id, waited_ms = waited.as_millis() as u64, "waited for the spawn lock");
        }
        if let Some(h) = self.live_session_handle(task_id).await {
            return Ok(h);
        }
        let mut task = self.task_not_done(task_id).await?;
        // An unarchived task that worked on a branch comes back with a fresh session (made by
        // `unarchive_task`, no Claude id yet) and no worktree: lease one on its branch. Claude
        // Code keeps sessions per working directory, so the old session cannot be resumed from
        // the new slot; the fresh one starts with a recap of the old conversation instead.
        let mut recap = None;
        if task.branch.is_some() && self.store.slot_for_task(task_id).await?.is_none() {
            if let Some(session) = self
                .store
                .latest_session_for_task(task_id)
                .await?
                .filter(|s| s.harness_session_id.is_none())
            {
                let (_slot, note) = self.reattach_task_worktree(&task).await?;
                task = self.store.get_task(task_id).await?;
                self.system_note(task_id, Some(&session.id), SystemLevel::Info, note)
                    .await;
                // A pending fork (rewind) brings its conversation along: no recap.
                if self.store.session_fork(&session.id).await?.is_none() {
                    recap = Some((session, self.continuation_prompt(&task).await));
                }
            }
        }
        let cwd = self.task_cwd(&task).await?;
        if let Some((session, recap)) = recap {
            return self
                .spawn_session(&task, &cwd, &session, None, None, Some(&recap))
                .await;
        }
        let session = match self.store.latest_session_for_task(task_id).await? {
            Some(s) => s,
            None => {
                let harness = self.harness_name_for(&task).await;
                self.store.create_session(task_id, &harness).await?
            }
        };
        let resume = session.harness_session_id.clone();
        if resume.is_some() {
            tracing::info!(%task_id, "resuming session");
        }
        self.spawn_session(&task, &cwd, &session, resume.as_deref(), None, None)
            .await
    }

    async fn turned_untrusted(&self, task_id: &TaskId) -> bool {
        match self.store.get_task(task_id).await {
            Ok(task) => self.untrusted(&task).await.is_some(),
            Err(_) => false,
        }
    }

    /// Replace a session launched trusted whose task no longer is: a running turn is
    /// interrupted and nothing more is delivered to the old process.
    pub(crate) fn restart_untrusted(self: &Arc<Self>, handle: Arc<SessionHandle>) {
        handle.request_restart();
        tokio::spawn(self.clone().restart_untrusted_task(handle));
    }

    /// Boxed: it starts a session, which can end up here again.
    fn restart_untrusted_task(
        self: Arc<Self>,
        handle: Arc<SessionHandle>,
    ) -> futures::future::BoxFuture<'static, ()> {
        Box::pin(async move {
            if handle.running() {
                // The turn's end restarts it.
                if let Err(e) = self.interrupt(&handle.task_id, true).await {
                    tracing::warn!(task = %handle.task_id, error = %e, "interrupt failed");
                }
            } else {
                let held = handle.take_held();
                self.shutdown_session(&handle, ExitMode::Reap).await;
                self.redeliver_held(handle.task_id.clone(), held).await;
            }
        })
    }

    /// The task's registered session unless it is [closed](SessionHandle::is_closed). A closed
    /// one is still registered while its runner cleans up: wait (bounded) for it to go, so a new
    /// session is not registered over it.
    async fn live_session_handle(&self, task_id: &TaskId) -> Option<Arc<SessionHandle>> {
        let deadline = Instant::now() + CLOSED_HANDLE_WAIT;
        loop {
            let h = self.session_handle(task_id)?;
            if !h.is_closed() {
                return Some(h);
            }
            if Instant::now() >= deadline {
                tracing::warn!(%task_id, "a closed session is still registered; starting a new one");
                return None;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Start the agent again and send `text` once more: the turn it started never got going
    /// (`Runner::failed_to_start`). Its transcript entry exists already. Skipped when the user
    /// brought the session back meanwhile (their message went out with it).
    ///
    /// Boxed with a named type: it runs in a session's runner and starts another session,
    /// which an `async fn` here would make a recursive opaque type.
    fn retry_turn(
        self: Arc<Self>,
        task_id: TaskId,
        session_id: SessionId,
        text: String,
        attachments: Vec<orochi_harness::Attachment>,
    ) -> futures::future::BoxFuture<'static, ()> {
        Box::pin(async move {
            self.retry_turn_inner(&task_id, &session_id, text, attachments)
                .await
        })
    }

    async fn retry_turn_inner(
        self: &Arc<Self>,
        task_id: &TaskId,
        session_id: &SessionId,
        text: String,
        attachments: Vec<orochi_harness::Attachment>,
    ) {
        if self.session_handle(task_id).is_some() || self.is_draining() {
            return;
        }
        let r: ApiResult<()> = async {
            let h = self.ensure_session(task_id).await?;
            if h.running() {
                return Ok(());
            }
            h.begin_turn();
            self.set_agent_state(&h.session_id, task_id, AgentState::Running)
                .await;
            let (reply, rx) = oneshot::channel();
            let sent = h.tx.send(Cmd::Send {
                text,
                attachments,
                steer: false,
                seqs: Vec::new(),
                reply,
            });
            let r = match sent {
                Err(_) => Err("the session ended".to_string()),
                Ok(()) => rx.await.unwrap_or_else(|_| Err("the session ended".into())),
            };
            if let Err(e) = r {
                h.end_turn();
                return Err(ApiError::Internal(e));
            }
            Ok(())
        }
        .await;
        if let Err(e) = r {
            tracing::warn!(task = %task_id, error = %e, "starting the agent again failed");
            self.system_note(
                task_id,
                Some(session_id),
                SystemLevel::Error,
                format!("could not start the agent again: {e}"),
            )
            .await;
            self.set_agent_state(session_id, task_id, AgentState::Errored)
                .await;
            tokio::spawn(self.clone().hint_parent_of_stop(task_id.clone()));
        }
    }

    /// Send a user message to a task's agent (resuming the session if needed).
    pub async fn send_message(
        self: &Arc<Self>,
        task_id: &TaskId,
        text: String,
    ) -> ApiResult<(bool, TranscriptEntry)> {
        self.send_message_opts(task_id, text, false).await
    }

    /// Like [`send_message`](Self::send_message). With `steer`, a message sent while a turn
    /// runs is written to the agent's stdin right away instead of being held: claude takes it
    /// at its next tool boundary and answers it within the same turn (PROTOCOL.md, "Queued
    /// messages"). The transcript entry is `steered` and cannot be withdrawn. Without a
    /// running turn `steer` makes no difference.
    pub async fn send_message_opts(
        self: &Arc<Self>,
        task_id: &TaskId,
        text: String,
        steer: bool,
    ) -> ApiResult<(bool, TranscriptEntry)> {
        self.send_message_full(task_id, text, steer, &[]).await
    }

    /// [`send_message_opts`](Self::send_message_opts) with uploaded images
    /// (`POST /api/tasks/:id/attachments`) attached. The text may be empty when there is at
    /// least one attachment.
    pub async fn send_message_full(
        self: &Arc<Self>,
        task_id: &TaskId,
        text: String,
        steer: bool,
        attachment_ids: &[String],
    ) -> ApiResult<(bool, TranscriptEntry)> {
        self.send_message_inner(
            task_id,
            text,
            steer,
            attachment_ids,
            Shown::default(),
            false,
        )
        .await
    }

    /// A message orochi writes to the agent itself, tagged with what it is about (clients show
    /// it as one quiet line). With `steer` it goes into a running turn right away.
    pub async fn send_notice(
        self: &Arc<Self>,
        task_id: &TaskId,
        notice: orochi_core::Notice,
        text: String,
        steer: bool,
    ) -> ApiResult<(bool, TranscriptEntry)> {
        let shown = Shown {
            notice: Some(notice),
            ..Shown::default()
        };
        self.send_message_inner(task_id, text, steer, &[], shown, false)
            .await
    }

    /// [`send_notice`](Self::send_notice) for a notice orochi sends on its own accord, like
    /// [`send_message_automated`](Self::send_message_automated): steered into a running turn,
    /// else it starts one; held while the daemon drains.
    pub(crate) async fn send_notice_automated(
        self: &Arc<Self>,
        task_id: &TaskId,
        notice: orochi_core::Notice,
        text: String,
    ) -> ApiResult<(bool, TranscriptEntry)> {
        let shown = Shown {
            notice: Some(notice),
            ..Shown::default()
        };
        self.send_message_inner(task_id, text, true, &[], shown, true)
            .await
    }

    /// A message typed in a client: [`send_message_full`](Self::send_message_full) plus the
    /// spans of `text` that were pasted (kept for display; invalid spans are dropped).
    pub async fn send_user_message(
        self: &Arc<Self>,
        task_id: &TaskId,
        text: String,
        steer: bool,
        attachment_ids: &[String],
        pasted: Vec<orochi_core::TextSpan>,
    ) -> ApiResult<(bool, TranscriptEntry)> {
        let pasted = orochi_core::normalize_spans(&text, pasted);
        // The user took over: a pending usage-limit auto-resume is not wanted any more.
        self.cancel_limit_resume(task_id).await;
        let shown = Shown {
            pasted,
            on_credits: self.using_overage(task_id).await,
            ..Shown::default()
        };
        self.send_message_inner(task_id, text, steer, attachment_ids, shown, false)
            .await
    }

    /// Whether the plan reports extra-usage credits in use. A message typed then is the
    /// go-ahead to spend them (`pause_on_overage`): the turn that carries it is not paused.
    async fn using_overage(&self, task_id: &TaskId) -> bool {
        let vendor = self.task_vendor_now(task_id).await;
        matches!(self.store.plan_limits_for(vendor).await, Ok(Some(l)) if l.using_overage)
    }

    /// Record that go-ahead with the message, once it is accepted.
    fn allow_overage(&self, task_id: &TaskId, seq: u64) {
        lock(&self.overage_consent).insert((task_id.clone(), seq));
    }

    /// Take the go-ahead of any of these messages; true if one of them had it.
    fn take_overage_consent(&self, task_id: &TaskId, seqs: &[u64]) -> bool {
        let mut consent = lock(&self.overage_consent);
        let mut any = false;
        for &seq in seqs {
            any |= consent.remove(&(task_id.clone(), seq));
        }
        any
    }

    /// A message was written to the agent while it may be held in a `ci_status` wait: release
    /// the wait, and make a repeat call return at once until the agent has moved on (see
    /// `AppState::ci_released`). No-op when it is not waiting.
    pub(crate) fn release_ci_wait(&self, task_id: &TaskId) {
        let Some(n) = lock(&self.ci_waits).get(task_id).cloned() else {
            return;
        };
        lock(&self.ci_released).insert(task_id.clone());
        n.notify_one();
    }

    /// A message orochi sends on its own (a rule firing), not one a user typed. Like a review
    /// comment it is steered into a running turn (and releases a `ci_status` wait), so an
    /// agent hears about a new review or CI result while it is still working. While the daemon
    /// is draining it is never steered and never starts a turn: it is recorded as queued and
    /// held (also for an idle session) and delivered once the drain ends or after the restart.
    pub async fn send_message_automated(
        self: &Arc<Self>,
        task_id: &TaskId,
        text: String,
    ) -> ApiResult<(bool, TranscriptEntry)> {
        self.send_message_inner(task_id, text, true, &[], Shown::default(), true)
            .await
    }

    /// The "continue" of auto-resume wait `gen`, sent like
    /// [`send_message_automated`](Self::send_message_automated) unless that wait is cancelled
    /// before the message goes out (starting the session can take a while).
    pub(crate) async fn send_limit_resume(
        self: &Arc<Self>,
        task_id: &TaskId,
        gen: u64,
        text: String,
    ) -> ApiResult<(bool, TranscriptEntry)> {
        let shown = Shown {
            limit_resume: Some(gen),
            ..Shown::default()
        };
        self.send_message_inner(task_id, text, true, &[], shown, true)
            .await
    }

    /// A message from another task's agent (`message_task`): delivered like
    /// [`send_message_automated`](Self::send_message_automated), its transcript entry naming
    /// the sender so clients show it as such.
    pub async fn send_task_message(
        self: &Arc<Self>,
        task_id: &TaskId,
        text: String,
        from: orochi_core::FromTask,
    ) -> ApiResult<(bool, TranscriptEntry)> {
        let shown = Shown {
            from_task: Some(from),
            ..Shown::default()
        };
        self.send_message_inner(task_id, text, true, &[], shown, true)
            .await
    }

    async fn send_message_inner(
        self: &Arc<Self>,
        task_id: &TaskId,
        text: String,
        steer: bool,
        attachment_ids: &[String],
        shown: Shown,
        hold_for_drain: bool,
    ) -> ApiResult<(bool, TranscriptEntry)> {
        // While draining, an automated message is held, never written into the running turn
        // (which is busy wrapping up for the restart).
        let held_for_drain = hold_for_drain && self.is_draining();
        let steer = steer && !held_for_drain;
        // An agent held in a `ci_status` wait cannot read anything until it returns: a message
        // is steered to it right away and releases the wait, so it can answer.
        let ci_wait = if held_for_drain {
            None
        } else {
            lock(&self.ci_waits).get(task_id).cloned()
        };
        // A message I type while the agent waits on its question answers it: the question is
        // skipped and the message steered in, so the agent reads that instead. (Automated
        // messages leave a question to me.)
        let questions: Vec<PermissionId> = if hold_for_drain {
            Vec::new()
        } else {
            self.store
                .list_pending_permissions_for_task(task_id)
                .await
                .unwrap_or_default()
                .into_iter()
                .filter(|p| p.tool == crate::permissions::ASK_USER_QUESTION)
                .map(|p| p.id)
                .collect()
        };
        let out = self
            .send_message_core(
                task_id,
                text,
                steer || ci_wait.is_some() || !questions.is_empty(),
                attachment_ids,
                shown,
                hold_for_drain,
            )
            .await;
        if let (Ok(_), Some(_)) = (&out, ci_wait) {
            self.release_ci_wait(task_id);
        }
        if out.is_ok() {
            for id in &questions {
                if let Err(e) = self
                    .resolve_permission(
                        id,
                        Decision::Deny,
                        Some(QUESTION_SUPERSEDED.into()),
                        "superseded_by_message",
                    )
                    .await
                {
                    tracing::debug!(permission = %id, error = %e, "skipping the question failed");
                }
            }
        }
        if out.is_ok() {
            self.refresh_main_for_turn(task_id);
        }
        out
    }

    async fn send_message_core(
        self: &Arc<Self>,
        task_id: &TaskId,
        text: String,
        steer: bool,
        attachment_ids: &[String],
        shown: Shown,
        hold_for_drain: bool,
    ) -> ApiResult<(bool, TranscriptEntry)> {
        if text.trim().is_empty() && attachment_ids.is_empty() {
            return Err(ApiError::BadRequest("text must not be empty".into()));
        }
        self.store.get_task(task_id).await?;
        let (att_refs, att_files) = self.resolve_attachments(task_id, attachment_ids).await?;
        // The task's first session is still being prepared (worktree, PR checkout, spawn): record
        // the message as queued now instead of waiting (and showing nothing) until it exists.
        if self.is_activating(task_id) {
            self.check_still_wanted(task_id, &shown)?;
            return self
                .queue_while_activating(task_id, text, att_refs, shown)
                .await;
        }
        let began = Instant::now();
        let handle = self.ensure_session(task_id).await?;
        // Rule and task messages are not prompts.
        if !hold_for_drain && shown.notice.is_none() {
            if let Some(why) = self.prompt_refusal(task_id, &handle, &text).await {
                return Err(ApiError::BadRequest(why));
            }
        }
        self.check_still_wanted(task_id, &shown)?;
        // Messages queued during activation go first (their waiter may not have run yet).
        self.refuse_pre_held(task_id, &handle).await;
        self.adopt_pre_held(task_id, &handle);
        // Held while a turn runs (or while earlier held messages are about to be delivered, to
        // keep the order); delivered when the turn ends.
        let steered = steer && handle.running();
        // While draining, an explicit send to an idle session starts its turn even if drain-held
        // messages are waiting (the user is in charge); an automated one is held.
        let draining = self.is_draining();
        let queued = !steered
            && (handle.running()
                || (handle.has_held() && !draining)
                || (hold_for_drain && draining));
        // Hints kept for this task that a subtask stopped go in front of the message, shown as
        // a notice of their own ([`crate::parent_hint`]).
        let mut agent_text = text.clone();
        if let Some((hints, notice)) = self.take_parent_hints(task_id).await {
            match self
                .store
                .append_transcript(
                    task_id,
                    Some(&handle.session_id),
                    TranscriptKind::UserMessage {
                        text: hints.clone(),
                        queued: false,
                        withdrawn: false,
                        steered: false,
                        attachments: Vec::new(),
                        pasted: Vec::new(),
                        notice: Some(notice),
                        from_task: None,
                        deliver_at: None,
                    },
                )
                .await
            {
                Ok(entry) => self.publish(Event::TranscriptAppended { entry }),
                Err(e) => tracing::warn!(error = %e, "recording the subtask hints failed"),
            }
            agent_text = format!("{hints}\n\n{text}");
        }
        let entry = self
            .store
            .append_transcript(
                task_id,
                Some(&handle.session_id),
                TranscriptKind::UserMessage {
                    text: text.clone(),
                    queued,
                    withdrawn: false,
                    steered,
                    attachments: att_refs,
                    pasted: shown.pasted,
                    notice: shown.notice,
                    from_task: shown.from_task.clone(),
                    deliver_at: None,
                },
            )
            .await?;
        if shown.on_credits {
            self.allow_overage(task_id, entry.seq);
        }
        self.publish(Event::TranscriptAppended {
            entry: entry.clone(),
        });
        let to_session = began.elapsed();
        let out = self
            .deliver(
                task_id,
                handle,
                &entry,
                Delivery {
                    agent_text,
                    att_files,
                    steer,
                    steered,
                    queued,
                    hold_for_drain,
                },
            )
            .await;
        let total = began.elapsed();
        if total > SLOW_SEND {
            tracing::warn!(
                %task_id,
                seq = entry.seq,
                session_ms = to_session.as_millis() as u64,
                total_ms = total.as_millis() as u64,
                ok = out.is_ok(),
                "slow message send"
            );
        }
        out.map(|queued| (queued, entry))
    }

    /// Why the repo's `UserPromptSubmit` hooks refuse a message a user typed (`None`: they let
    /// it through). Only for a harness that runs no hooks itself: exit 2 refuses, with the
    /// hook's stderr as the reason.
    pub(crate) async fn prompt_refusal(
        &self,
        task_id: &TaskId,
        handle: &SessionHandle,
        text: &str,
    ) -> Option<String> {
        if !handle.repo_hooks {
            return None;
        }
        self.hook_refusal(task_id, &handle.session_id, text).await
    }

    async fn hook_refusal(
        &self,
        task_id: &TaskId,
        session_id: &SessionId,
        text: &str,
    ) -> Option<String> {
        let d = self
            .run_repo_hook(
                task_id,
                session_id,
                "UserPromptSubmit",
                json!({"prompt": text}),
            )
            .await;
        if d.code != 2 {
            return None;
        }
        let why = d.stderr.trim();
        Some(if why.is_empty() {
            "blocked by the repository's UserPromptSubmit hook".into()
        } else {
            format!("blocked by the repository's UserPromptSubmit hook: {why}")
        })
    }

    /// Refuse an auto-resume's message once its wait is cancelled.
    fn check_still_wanted(&self, task_id: &TaskId, shown: &Shown) -> ApiResult<()> {
        match shown.limit_resume {
            Some(gen) if !self.store.limit_resume_live(task_id, gen) => {
                Err(ApiError::Conflict("the auto-resume was cancelled".into()))
            }
            _ => Ok(()),
        }
    }

    /// Hand the message recorded as `entry` to the task's agent: write it (a new turn, or
    /// steered into the running one) or hold it behind the running turn. True when held.
    ///
    /// A session can end between [`Self::ensure_session`] and the write (an idle reap, a crash,
    /// a recycle): its runner then never reads the message. That is retried on a fresh session
    /// (up to [`SEND_ATTEMPTS`] in all). A message that still reaches no agent is marked
    /// withdrawn, so the transcript does not show it as delivered, and the send fails.
    async fn deliver(
        self: &Arc<Self>,
        task_id: &TaskId,
        mut handle: Arc<SessionHandle>,
        entry: &TranscriptEntry,
        d: Delivery,
    ) -> ApiResult<bool> {
        let Delivery {
            agent_text,
            mut att_files,
            steer,
            mut steered,
            mut queued,
            hold_for_drain,
        } = d;
        for attempt in 1..=SEND_ATTEMPTS {
            if attempt > 1 {
                tracing::warn!(%task_id, seq = entry.seq, attempt, "the session ended before taking the message; sending it to a new one");
                handle = match self.ensure_session(task_id).await {
                    Ok(h) => h,
                    Err(e) => {
                        self.message_not_delivered(task_id, entry, &format!("{e}"))
                            .await;
                        return Err(e);
                    }
                };
                // Decide again for the new session (it may already run a resumed turn).
                let was = (queued, steered);
                steered = steer && handle.running();
                queued = !steered
                    && (handle.running()
                        || handle.has_held()
                        || (hold_for_drain && self.is_draining()));
                if was != (queued, steered) {
                    self.restate_entry(task_id, entry.seq, queued, steered)
                        .await;
                }
            }
            if queued {
                lock(&handle.held).push((entry.seq, agent_text.clone()));
                // The turn may have ended between the check above and the push.
                if !handle.running() && !self.is_draining() {
                    let _ = handle.tx.send(Cmd::DeliverHeld);
                }
                if handle.is_closed() {
                    // The runner is gone and may never deliver it: take it back, unless its
                    // cleanup already did (and marked it withdrawn).
                    let mine = {
                        let mut held = lock(&handle.held);
                        held.iter()
                            .position(|(s, _)| *s == entry.seq)
                            .map(|i| held.remove(i))
                    };
                    if mine.is_none() {
                        return Err(ApiError::Conflict(
                            "the agent session ended before the message was delivered".into(),
                        ));
                    }
                    continue;
                }
                self.emit_task_updated_quiet(task_id).await;
                return Ok(true);
            }
            if !steered {
                handle.begin_turn();
                self.set_agent_state(&handle.session_id, task_id, AgentState::Running)
                    .await;
            }
            if steered {
                // The agent may change course: a verdict reported so far could be stale.
                handle.clear_tool_status();
            }
            let (reply, rx) = oneshot::channel();
            let sent = handle.tx.send(Cmd::Send {
                text: agent_text.clone(),
                // Only the last attempt may take them; earlier ones that fail never wrote.
                attachments: if attempt == SEND_ATTEMPTS {
                    std::mem::take(&mut att_files)
                } else {
                    att_files.clone()
                },
                steer: steered,
                seqs: vec![entry.seq],
                reply,
            });
            let written = match sent {
                // The runner had stopped reading: never written.
                Err(_) => None,
                // Dropped unread when the runner stopped: never written.
                Ok(()) => rx.await.ok(),
            };
            match written {
                Some(Ok(())) => {
                    if steered && !handle.running() {
                        // The turn ended just before the write: claude runs the message as a
                        // new turn.
                        handle.begin_turn();
                        self.set_agent_state(&handle.session_id, task_id, AgentState::Running)
                            .await;
                    }
                    return Ok(false);
                }
                Some(Err(msg)) => {
                    if !steered {
                        handle.end_turn();
                    }
                    // The write failed because the process is gone (a broken pipe): its runner
                    // stops right after, and the message goes to a new session.
                    if handle_closes(&handle, CLOSE_AFTER_WRITE_ERROR).await {
                        tracing::warn!(%task_id, error = %msg, "writing the message failed as its session ended");
                        continue;
                    }
                    self.system_note(
                        task_id,
                        Some(&handle.session_id),
                        SystemLevel::Error,
                        format!("failed to send message: {msg}"),
                    )
                    .await;
                    self.message_not_delivered(task_id, entry, &msg).await;
                    self.set_agent_state(&handle.session_id, task_id, AgentState::Errored)
                        .await;
                    return Err(ApiError::Internal(msg));
                }
                None => {
                    if !steered {
                        handle.end_turn();
                    }
                }
            }
        }
        let why = "the agent session ended before the message was delivered";
        self.system_note(
            task_id,
            Some(&handle.session_id),
            SystemLevel::Error,
            format!("{why}; it was not sent ({SEND_ATTEMPTS} attempts)"),
        )
        .await;
        self.message_not_delivered(task_id, entry, why).await;
        Err(ApiError::Conflict(format!("{why}; send it again")))
    }

    /// Mark a message the agent never got as withdrawn (the transcript no longer shows it as
    /// delivered), and log why.
    async fn message_not_delivered(&self, task_id: &TaskId, entry: &TranscriptEntry, why: &str) {
        tracing::warn!(%task_id, seq = entry.seq, reason = why, "message not delivered");
        let text = match &entry.kind {
            TranscriptKind::UserMessage { text, .. } => text.clone(),
            _ => String::new(),
        };
        self.withdraw_entries(
            task_id,
            vec![(entry.seq, text)],
            WithdrawReason::SessionEnded,
        )
        .await;
    }

    /// Update the `queued` / `steered` flags of a recorded user message.
    async fn restate_entry(&self, task_id: &TaskId, seq: u64, queued: bool, steered: bool) {
        if let Ok(Some(mut e)) = self.store.get_transcript_entry(task_id, seq).await {
            if let TranscriptKind::UserMessage {
                queued: q,
                steered: st,
                ..
            } = &mut e.kind
            {
                *q = queued;
                *st = steered;
            }
            match self.store.upsert_transcript(&e).await {
                Ok(()) => self.publish(Event::TranscriptAppended { entry: e }),
                Err(err) => tracing::warn!(error = %err, "restating a message failed"),
            }
        }
    }

    /// A message sent while the task's first session is being prepared: append it as `queued`
    /// (no session yet) and broadcast it at once, then hand it to the session's held queue once
    /// activation is over. It is delivered like any held message (as the next turn, or right
    /// away when the new session is idle) and withdrawn if no session can be started.
    async fn queue_while_activating(
        self: &Arc<Self>,
        task_id: &TaskId,
        text: String,
        attachments: Vec<orochi_core::AttachmentRef>,
        shown: Shown,
    ) -> ApiResult<(bool, TranscriptEntry)> {
        let entry = self
            .store
            .append_transcript(
                task_id,
                None,
                TranscriptKind::UserMessage {
                    text: text.clone(),
                    queued: true,
                    withdrawn: false,
                    steered: false,
                    attachments,
                    pasted: shown.pasted,
                    notice: shown.notice,
                    from_task: shown.from_task.clone(),
                    deliver_at: None,
                },
            )
            .await?;
        if shown.on_credits {
            self.allow_overage(task_id, entry.seq);
        }
        lock(&self.pre_held)
            .entry(task_id.clone())
            .or_default()
            .push((entry.seq, text));
        self.publish(Event::TranscriptAppended {
            entry: entry.clone(),
        });
        self.emit_task_updated_quiet(task_id).await;
        let this = self.clone();
        let tid = task_id.clone();
        tokio::spawn(this.deliver_pre_held(tid));
        Ok((true, entry))
    }

    /// Wait for the task's activation, then move its pre-held messages into the session's held
    /// queue (delivering them now if the session is idle). Boxed: it reaches `ensure_session`.
    pub(crate) fn deliver_pre_held(
        self: Arc<Self>,
        task_id: TaskId,
    ) -> futures::future::BoxFuture<'static, ()> {
        Box::pin(async move {
            match self.ensure_session(&task_id).await {
                Ok(handle) => {
                    self.refuse_pre_held(&task_id, &handle).await;
                    if self.adopt_pre_held(&task_id, &handle)
                        && !handle.running()
                        && !self.is_draining()
                    {
                        let _ = handle.tx.send(Cmd::DeliverHeld);
                    }
                    self.emit_task_updated_quiet(&task_id).await;
                }
                Err(e) => {
                    let items = lock(&self.pre_held).remove(&task_id).unwrap_or_default();
                    if !items.is_empty() {
                        tracing::warn!(%task_id, error = %e, "no session for messages sent while starting");
                        self.withdraw_entries(&task_id, items, WithdrawReason::SessionEnded)
                            .await;
                        self.emit_task_updated_quiet(&task_id).await;
                    }
                }
            }
        })
    }

    /// Withdraw the messages typed while `task_id` was activating (there was no session to ask
    /// then) that the repo's `UserPromptSubmit` hooks refuse, with a note saying why. Each
    /// stays in `pre_held` until judged, so a concurrent sender judges it too rather than get
    /// ahead of it.
    async fn refuse_pre_held(&self, task_id: &TaskId, handle: &SessionHandle) {
        if !handle.repo_hooks {
            return;
        }
        let items = lock(&self.pre_held)
            .get(task_id)
            .cloned()
            .unwrap_or_default();
        for (seq, text) in items {
            // Recorded before any session existed, and typed by the user.
            let unchecked = matches!(
                self.store.get_transcript_entry(task_id, seq).await,
                Ok(Some(TranscriptEntry {
                    session_id: None,
                    kind: TranscriptKind::UserMessage {
                        notice: None,
                        from_task: None,
                        ..
                    },
                    ..
                }))
            );
            if !unchecked {
                continue;
            }
            let Some(why) = self.prompt_refusal(task_id, handle, &text).await else {
                continue;
            };
            let taken = lock(&self.pre_held).get_mut(task_id).and_then(|l| {
                let i = l.iter().position(|(s, _)| *s == seq)?;
                Some(l.remove(i))
            });
            let Some(item) = taken else { continue };
            self.withdraw_entries(task_id, vec![item], WithdrawReason::Withdraw)
                .await;
            self.system_note(task_id, Some(&handle.session_id), SystemLevel::Warning, why)
                .await;
        }
    }

    /// Move messages queued while `task_id` was activating to the front of `handle`'s held
    /// queue. True when there were any.
    fn adopt_pre_held(&self, task_id: &TaskId, handle: &SessionHandle) -> bool {
        let items = lock(&self.pre_held).remove(task_id).unwrap_or_default();
        if items.is_empty() {
            return false;
        }
        let mut held = lock(&handle.held);
        let later = std::mem::replace(&mut *held, items);
        held.extend(later);
        true
    }

    /// Mark held messages as withdrawn (the agent never saw them), broadcast, and return their
    /// texts so the caller can hand them back to the user.
    pub(crate) async fn withdraw_entries(
        &self,
        task_id: &TaskId,
        items: Vec<(u64, String)>,
        reason: WithdrawReason,
    ) -> Vec<RestoredMessage> {
        let mut restored = Vec::with_capacity(items.len());
        for (seq, text) in items {
            // Never seen by the agent: neither is the go-ahead typed with it.
            self.take_overage_consent(task_id, &[seq]);
            let mut attachments = Vec::new();
            match self.store.get_transcript_entry(task_id, seq).await {
                Ok(Some(mut e)) => {
                    if let TranscriptKind::UserMessage {
                        queued,
                        withdrawn,
                        attachments: atts,
                        ..
                    } = &mut e.kind
                    {
                        *queued = false;
                        *withdrawn = true;
                        attachments = atts.clone();
                    }
                    match self.store.upsert_transcript(&e).await {
                        Ok(()) => self.publish(Event::TranscriptAppended { entry: e }),
                        Err(err) => tracing::warn!(error = %err, "withdraw: upsert failed"),
                    }
                }
                Ok(None) => {}
                Err(err) => tracing::warn!(error = %err, "withdraw: lookup failed"),
            }
            restored.push(RestoredMessage {
                seq,
                text,
                attachments,
            });
        }
        if !restored.is_empty() {
            self.publish(Event::MessagesWithdrawn {
                task_id: task_id.clone(),
                restored: restored.clone(),
                reason,
            });
        }
        restored
    }

    /// Mark a held message as delivered (no longer `queued`).
    async fn mark_delivered(&self, task_id: &TaskId, seq: u64) {
        if let Ok(Some(mut e)) = self.store.get_transcript_entry(task_id, seq).await {
            if let TranscriptKind::UserMessage { queued, .. } = &mut e.kind {
                *queued = false;
            }
            match self.store.upsert_transcript(&e).await {
                Ok(()) => self.publish(Event::TranscriptAppended { entry: e }),
                Err(err) => tracing::warn!(error = %err, "mark delivered: upsert failed"),
            }
        }
    }

    /// Re-send messages held by a session that was recycled for new settings. Boxed: it is
    /// reached from the runner task that `spawn_session` spawns.
    fn redeliver_held(
        self: Arc<Self>,
        task_id: TaskId,
        items: Vec<(u64, String)>,
    ) -> futures::future::BoxFuture<'static, ()> {
        Box::pin(async move {
            if items.is_empty() {
                return;
            }
            let handle = match self.ensure_session(&task_id).await {
                Ok(h) => h,
                Err(e) => {
                    tracing::warn!(%task_id, error = %e, "redeliver held messages failed");
                    self.withdraw_entries(&task_id, items, WithdrawReason::SessionEnded)
                        .await;
                    return;
                }
            };
            let text = items
                .iter()
                .map(|(_, t)| t.as_str())
                .filter(|t| !t.trim().is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
            let seqs: Vec<u64> = items.iter().map(|(s, _)| *s).collect();
            let attachments = self.held_attachments(&task_id, &seqs).await;
            handle.begin_turn();
            self.set_agent_state(&handle.session_id, &task_id, AgentState::Running)
                .await;
            let (reply, rx) = oneshot::channel();
            let ok = handle
                .tx
                .send(Cmd::Send {
                    text,
                    attachments,
                    steer: false,
                    seqs,
                    reply,
                })
                .is_ok()
                && matches!(rx.await, Ok(Ok(())));
            if ok {
                for (seq, _) in &items {
                    self.mark_delivered(&task_id, *seq).await;
                }
            } else {
                handle.end_turn();
                self.withdraw_entries(&task_id, items, WithdrawReason::SessionEnded)
                    .await;
                self.set_agent_state(&handle.session_id, &task_id, AgentState::Errored)
                    .await;
            }
        })
    }

    /// Interrupt the running turn (no-op when idle or no process). Messages queued behind the
    /// turn that the agent has not seen are withdrawn and returned, so they are not delivered;
    /// with `keep_queued` they stay held and the turn end the interrupt causes delivers them.
    pub async fn interrupt(
        &self,
        task_id: &TaskId,
        keep_queued: bool,
    ) -> ApiResult<Vec<RestoredMessage>> {
        self.store.get_task(task_id).await?;
        let Some(h) = self.session_handle(task_id) else {
            return Ok(vec![]);
        };
        // Take the held messages first so the turn end that the interrupt causes finds none.
        let restored = if keep_queued {
            vec![]
        } else {
            self.withdraw_entries(task_id, h.take_held(), WithdrawReason::Interrupt)
                .await
        };
        // Also when idle: background jobs outlive the turn and an interrupt stops them.
        let bg = self
            .store
            .with_subwork(task_id, |t| !t.running_background_refs().is_empty());
        if h.running() || bg {
            let _ = h.tx.send(Cmd::Interrupt);
        }
        Ok(restored)
    }

    /// Stop one running subagent / background job (`id` = its `tool_use` id). `404` when the
    /// task or entry is unknown or no longer running; `409` when the harness cannot stop it
    /// (claude-tmux, no live session, a claude without `stop_task`).
    pub async fn stop_activity(&self, task_id: &TaskId, subwork_id: &str) -> ApiResult<()> {
        self.store.get_task(task_id).await?;
        if !self
            .store
            .with_subwork(task_id, |t| t.is_running(subwork_id))
        {
            return Err(ApiError::NotFound(format!(
                "no running activity {subwork_id}"
            )));
        }
        let h = self
            .session_handle(task_id)
            .ok_or_else(|| ApiError::Conflict("the task has no live session".into()))?;
        let (reply, rx) = oneshot::channel();
        h.tx.send(Cmd::StopTask {
            subwork_id: subwork_id.to_string(),
            reply,
        })
        .map_err(|_| ApiError::Conflict("the task has no live session".into()))?;
        rx.await
            .map_err(|_| ApiError::Conflict("the session ended".into()))?
    }

    /// Move a foreground command / subagent of the running turn to the background (Ctrl+B):
    /// `tool_use_id`, or every foreground call when `None`. `404` when the task is unknown or
    /// the call is not running in the foreground; `409` when nothing is, there is no live
    /// session, or the harness cannot.
    pub async fn background(&self, task_id: &TaskId, tool_use_id: Option<String>) -> ApiResult<()> {
        self.store.get_task(task_id).await?;
        let h = self
            .session_handle(task_id)
            .ok_or_else(|| ApiError::Conflict("the task has no live session".into()))?;
        let (reply, rx) = oneshot::channel();
        h.tx.send(Cmd::Background { tool_use_id, reply })
            .map_err(|_| ApiError::Conflict("the task has no live session".into()))?;
        rx.await
            .map_err(|_| ApiError::Conflict("the session ended".into()))?
    }

    /// Take back one queued message that has not been delivered yet.
    pub async fn withdraw_message(&self, task_id: &TaskId, seq: u64) -> ApiResult<RestoredMessage> {
        self.store.get_task(task_id).await?;
        let take = |held: &mut Vec<(u64, String)>| {
            let i = held.iter().position(|(s, _)| *s == seq)?;
            Some(held.remove(i))
        };
        // Waiting for a usage-window reset, or sent while the task was starting and not
        // handed to its session yet?
        let taken = self.take_deferred(task_id, seq);
        let taken = taken.or_else(|| lock(&self.pre_held).get_mut(task_id).and_then(take));
        let taken = taken.or_else(|| {
            self.session_handle(task_id)
                .and_then(|h| take(&mut lock(&h.held)))
        });
        let Some(item) = taken else {
            return Err(ApiError::Conflict(
                "message is not queued (already delivered or withdrawn)".into(),
            ));
        };
        let mut r = self
            .withdraw_entries(task_id, vec![item], WithdrawReason::Withdraw)
            .await;
        self.emit_task_updated_quiet(task_id).await;
        r.pop()
            .ok_or_else(|| ApiError::Internal("withdraw failed".into()))
    }

    /// "Steer now" for a message that was queued (held) while the turn runs: take it out of the
    /// held queue and write it to the agent right away, like a `steer: true` send. The
    /// transcript entry flips to `queued: false, steered: true` (same seq). `409` when the
    /// message is not held any more (delivered, withdrawn, or the turn ended and the run loop
    /// already delivered it as the next turn).
    pub async fn steer_queued_message(
        self: &Arc<Self>,
        task_id: &TaskId,
        seq: u64,
    ) -> ApiResult<TranscriptEntry> {
        self.store.get_task(task_id).await?;
        // Scheduled for a usage-window reset: "send now" hands it over at once instead.
        if self.release_deferred(task_id, seq).await? {
            return self
                .store
                .get_transcript_entry(task_id, seq)
                .await?
                .ok_or_else(|| ApiError::NotFound("no such message".into()));
        }
        let not_held =
            || ApiError::Conflict("message is not queued (already delivered or withdrawn)".into());
        let handle = self.session_handle(task_id).ok_or_else(not_held)?;
        let (_, text) = {
            let mut held = lock(&handle.held);
            let i = held
                .iter()
                .position(|(s, _)| *s == seq)
                .ok_or_else(not_held)?;
            held.remove(i)
        };
        let attachments = self.held_attachments(task_id, &[seq]).await;
        handle.clear_tool_status();
        let (reply, rx) = oneshot::channel();
        let sent = handle
            .tx
            .send(Cmd::Send {
                text: text.clone(),
                attachments,
                steer: true,
                seqs: vec![seq],
                reply,
            })
            .is_ok();
        let result = if sent {
            match rx.await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(msg)) => Err(ApiError::Internal(msg)),
                Err(_) => Err(ApiError::Conflict("session ended".into())),
            }
        } else {
            Err(ApiError::Conflict("session is shutting down".into()))
        };
        if result.is_ok() {
            // Written to the agent: like a steered send, it releases a `ci_status` wait.
            self.release_ci_wait(task_id);
        }
        if let Err(e) = result {
            // Never written: hand it back to the user rather than losing it.
            self.withdraw_entries(task_id, vec![(seq, text)], WithdrawReason::Withdraw)
                .await;
            self.emit_task_updated_quiet(task_id).await;
            return Err(e);
        }
        if !handle.running() {
            // The turn ended just before the write: claude runs the message as a new turn.
            handle.begin_turn();
            self.set_agent_state(&handle.session_id, task_id, AgentState::Running)
                .await;
        }
        let mut entry = self
            .store
            .get_transcript_entry(task_id, seq)
            .await?
            .ok_or_else(|| ApiError::Internal("queued message entry missing".into()))?;
        if let TranscriptKind::UserMessage {
            queued, steered, ..
        } = &mut entry.kind
        {
            *queued = false;
            *steered = true;
        }
        self.store.upsert_transcript(&entry).await?;
        self.publish(Event::TranscriptAppended {
            entry: entry.clone(),
        });
        self.emit_task_updated_quiet(task_id).await;
        Ok(entry)
    }

    /// Shut one session process down and wait for it.
    pub(crate) async fn shutdown_session(&self, handle: &Arc<SessionHandle>, mode: ExitMode) {
        let (reply, rx) = oneshot::channel();
        if handle.tx.send(Cmd::Shutdown { mode, reply }).is_err() {
            let mut s = lock(&self.sessions);
            if s.get(&handle.task_id)
                .is_some_and(|h| Arc::ptr_eq(h, handle))
            {
                s.remove(&handle.task_id);
            }
            return;
        }
        if tokio::time::timeout(Duration::from_secs(20), rx)
            .await
            .is_err()
        {
            tracing::warn!(session = %handle.session_id, "session shutdown timed out");
        }
    }

    /// Stop every session running in `bypassPermissions`, mid-turn or not: the config no
    /// longer allows it. Starting one again is refused until its task has another mode.
    pub(crate) async fn stop_bypass_sessions(&self) {
        // A spawn that read the old config holds this lock until its session is registered.
        drop(self.spawn_lock.lock().await);
        let handles: Vec<_> = lock(&self.sessions)
            .values()
            .filter(|h| h.bypass)
            .cloned()
            .collect();
        futures::future::join_all(handles.iter().map(|h| async move {
            self.system_note(
                &h.task_id,
                Some(&h.session_id),
                SystemLevel::Warning,
                "The config no longer allows bypassPermissions, so this session was stopped. \
                 Choose another permission mode to go on."
                    .to_string(),
            )
            .await;
            self.shutdown_session(h, ExitMode::Done).await;
        }))
        .await;
    }

    /// Reap sessions idle longer than `idle` (process goes away; state stays resumable).
    pub async fn reap_idle(&self, idle: Duration) -> usize {
        let handles: Vec<_> = lock(&self.sessions).values().cloned().collect();
        let mut n = 0;
        for h in handles {
            if h.running()
                || h.has_held()
                || h.idle_for() < idle
                || self.has_running_subwork(&h.task_id)
            {
                continue;
            }
            match self
                .store
                .list_pending_permissions_for_task(&h.task_id)
                .await
            {
                Ok(p) if p.is_empty() => {}
                _ => continue,
            }
            tracing::info!(task = %h.task_id, "reaping idle session");
            self.shutdown_session(&h, ExitMode::Reap).await;
            n += 1;
        }
        n
    }

    /// Background tasks / subagents still running in the task's session (reaping the process
    /// would kill them).
    fn has_running_subwork(&self, task_id: &TaskId) -> bool {
        self.store.with_subwork(task_id, |t| t.any_running())
    }

    /// Keep at most `max_sessions` processes: reap the longest-idle non-running one if full.
    async fn enforce_capacity(&self) {
        let max = self.config().max_sessions as usize;
        if max == 0 {
            return;
        }
        let candidate = {
            let s = lock(&self.sessions);
            if s.len() < max {
                return;
            }
            s.values()
                .filter(|h| !h.running() && !self.has_running_subwork(&h.task_id))
                .max_by_key(|h| h.idle_for())
                .cloned()
        };
        match candidate {
            Some(h) => {
                tracing::info!(task = %h.task_id, "reaping idle session to stay under max_sessions");
                self.shutdown_session(&h, ExitMode::Reap).await;
            }
            None => tracing::warn!("max_sessions reached and all sessions are busy"),
        }
    }

    /// Graceful daemon shutdown: stop every process, leave DB state marked active.
    pub async fn shutdown_all(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
        self.kill_all_shells();
        self.hang_up_terminals();
        // Tells the next start that turns cut off now were stopped on purpose (resume them),
        // not by a crash (mark them errored). Written first: a slow shutdown still counts.
        let marker = self.clean_shutdown_marker();
        if let Some(dir) = marker.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = std::fs::write(&marker, b"") {
            tracing::warn!(error = %e, "could not write clean-shutdown marker");
        }
        let handles: Vec<_> = lock(&self.sessions).values().cloned().collect();
        futures::future::join_all(
            handles
                .iter()
                .map(|h| self.shutdown_session(h, ExitMode::Daemon)),
        )
        .await;
        for (_, w) in lock(&self.watchers).drain() {
            w.abort();
        }
        self.release_paused_builds();
        self.stop_bazel_pool().await;
        self.stop_session_scopes().await;
    }

    /// `<data_dir>/clean-shutdown`: present iff the previous daemon stopped via
    /// [`shutdown_all`](Self::shutdown_all).
    fn clean_shutdown_marker(&self) -> std::path::PathBuf {
        self.info.data_dir.join("clean-shutdown")
    }

    /// On startup: [`recover_state`](Self::recover_state) then
    /// [`resume_recovered`](Self::resume_recovered), with no wait in between ([`crate::run`]
    /// waits for the ssh key there, see [`session_start_gate`](Self::session_start_gate)).
    pub async fn recover(self: &Arc<Self>) -> ApiResult<()> {
        let r = self.recover_state().await?;
        self.resume_recovered(r).await;
        Ok(())
    }

    /// The first half of startup recovery, which starts no agent process: resolve stale
    /// permissions, shell runs and sub-work, and decide per active session what happens to a
    /// turn that was running when the daemon stopped. A turn is continued after a clean
    /// shutdown (restart / upgrade) and marked errored after a crash (it might be what crashed
    /// it). Ends [`AppState::wait_recovered`]'s wait.
    pub async fn recover_state(self: &Arc<Self>) -> ApiResult<Recovery> {
        let r = self.recover_state_inner().await;
        self.recovering.send_replace(false);
        r
    }

    /// Entries a killed daemon left streaming: nothing will ever finish them.
    async fn close_stale_partials(&self) {
        match self.store.close_partial_entries().await {
            Ok(v) => {
                for entry in v {
                    self.publish(Event::TranscriptAppended { entry });
                }
            }
            Err(e) => tracing::warn!(error = %e, "could not close stale partial entries"),
        }
    }

    async fn recover_state_inner(self: &Arc<Self>) -> ApiResult<Recovery> {
        let clean = std::fs::remove_file(self.clean_shutdown_marker()).is_ok();
        // Before anything can resume a session next to its old process.
        crate::leftovers::stop_all(&self.info.run_dir()).await;
        self.deny_stale_permissions().await;
        self.finish_stale_shell_runs().await;
        self.close_stale_partials().await;
        let killed = self.stop_subwork_after_restart().await;
        let mut to_continue: Vec<(TaskId, Vec<(u64, String)>)> = Vec::new();
        let mut idle_queued: Vec<(TaskId, Vec<(u64, String)>)> = Vec::new();
        let mut to_resume: Vec<(Task, Option<orochi_core::Slot>, Session, String)> = Vec::new();
        let mut latest: std::collections::HashMap<TaskId, Session> = Default::default();
        for s in self.store.list_active_sessions().await? {
            latest.insert(s.task_id.clone(), s);
        }
        let active: std::collections::HashSet<TaskId> = latest.keys().cloned().collect();
        let mut sessions: Vec<_> = latest.into_values().collect();
        sessions.sort_by_key(|s| s.started_at);
        for s in sessions {
            let Ok(task) = self.store.get_task(&s.task_id).await else {
                continue;
            };
            let slot = self.store.slot_for_task(&task.id).await.ok().flatten();
            if let Some(slot) = &slot {
                self.start_watcher(&task, slot).await;
            }
            if matches!(s.state, AgentState::Running | AgentState::WaitingPermission) {
                let (level, note) = if clean {
                    (
                        SystemLevel::Info,
                        "daemon restarted while a turn was in progress; resuming the turn",
                    )
                } else {
                    (
                        SystemLevel::Error,
                        "daemon stopped unexpectedly while a turn was in progress; the turn was interrupted",
                    )
                };
                self.system_note(&task.id, Some(&s.id), level, note).await;
                // Messages queued behind that turn only lived in memory.
                let stale = self.queued_entries(&task.id).await;
                if clean {
                    // Continued below; the queued messages stay queued behind it.
                    to_continue.push((task.id.clone(), stale));
                } else {
                    self.withdraw_entries(&task.id, stale, WithdrawReason::SessionEnded)
                        .await;
                    // The turn died unfinished: show it as an error (badge + inbox), not idle.
                    self.set_agent_state(&s.id, &task.id, AgentState::Errored)
                        .await;
                    // Sent once recovery is over (`send_message` waits for it).
                    tokio::spawn(self.clone().hint_parent_of_stop(task.id.clone()));
                }
            } else {
                // Idle at shutdown with messages held back (drain): deliver them after the
                // restart; after a crash they only lived in memory.
                let q = self.queued_entries(&task.id).await;
                if !q.is_empty() {
                    if clean {
                        idle_queued.push((task.id.clone(), q));
                    } else {
                        self.withdraw_entries(&task.id, q, WithdrawReason::SessionEnded)
                            .await;
                    }
                }
            }
            if let Some(hid) = s.harness_session_id.clone() {
                to_resume.push((task, slot, s, hid));
            }
        }
        Ok(Recovery {
            clean,
            killed,
            active,
            to_resume,
            to_continue,
            idle_queued,
        })
    }

    /// The second half of startup recovery: resume the active sessions (`--resume`), continue
    /// the turns a clean shutdown cut off and deliver held-back messages. A session a user
    /// message already brought back in the meantime is left alone.
    pub async fn resume_recovered(self: &Arc<Self>, r: Recovery) {
        let Recovery {
            clean,
            killed,
            active,
            to_resume,
            to_continue,
            idle_queued,
        } = r;
        for (task, slot, s, hid) in to_resume {
            if lock(&self.sessions).len() >= self.config().max_sessions as usize {
                continue; // resumed lazily on the next message
            }
            if let Ok(repo) = self.store.get_repo(&task.repo_id).await {
                if let Err(e) = crate::worktrees::require_clone(&repo) {
                    // Resumed lazily too, once the clone is back.
                    tracing::warn!(task = %task.id, error = %e, "session not resumed");
                    continue;
                }
            }
            let cwd = match &slot {
                Some(slot) => slot.path.clone(),
                None => match self.task_cwd(&task).await {
                    Ok(p) => p,
                    Err(e) => {
                        tracing::warn!(task = %task.id, error = %e, "no checkout to resume in");
                        continue;
                    }
                },
            };
            let _g = self.spawn_lock.lock().await;
            if self.session_handle(&task.id).is_some() {
                continue; // a message got there first (`ensure_session`)
            }
            // The task may have been archived or deleted while startup waited.
            let Ok(task) = self.task_not_done(&task.id).await else {
                continue;
            };
            if let Err(e) = self
                .spawn_session(&task, &cwd, &s, Some(&hid), None, None)
                .await
            {
                tracing::warn!(task = %task.id, error = %e, "resume failed");
                self.system_note(
                    &task.id,
                    Some(&s.id),
                    SystemLevel::Error,
                    format!("failed to resume session: {e}"),
                )
                .await;
                self.set_agent_state(&s.id, &task.id, AgentState::Errored)
                    .await;
            }
        }
        let mut killed = killed;
        let to_continue_ids: Vec<TaskId> = to_continue.iter().map(|(t, _)| t.clone()).collect();
        for (task_id, stale) in to_continue {
            let mut msg = CONTINUE_AFTER_RESTART.to_string();
            let mut notice = orochi_core::Notice::Restarted;
            if let Some(list) = killed.remove(&task_id) {
                msg.push_str("\n\n");
                msg.push_str(&subwork_lost_continue(&list));
                notice = orochi_core::Notice::RestartStoppedWork;
            }
            match self.send_notice(&task_id, notice, msg, false).await {
                Ok(_) => {
                    // Still `queued` in the transcript: hold them again behind the new turn.
                    if let Some(h) = self.session_handle(&task_id) {
                        lock(&h.held).extend(stale);
                        if !h.running() {
                            let _ = h.tx.send(Cmd::DeliverHeld);
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!(task = %task_id, error = %e, "continue after restart failed");
                    self.withdraw_entries(&task_id, stale, WithdrawReason::SessionEnded)
                        .await;
                    if let Ok(Some(s)) = self.store.latest_session_for_task(&task_id).await {
                        self.system_note(
                            &task_id,
                            Some(&s.id),
                            SystemLevel::Error,
                            format!("could not resume the interrupted turn: {e}"),
                        )
                        .await;
                        self.set_agent_state(&s.id, &task_id, AgentState::Errored)
                            .await;
                    }
                }
            }
        }
        let continuing: std::collections::HashSet<TaskId> = to_continue_ids.into_iter().collect();
        // Held-back messages of idle sessions start their turn now.
        for (task_id, q) in idle_queued {
            match self.ensure_session(&task_id).await {
                Ok(h) => {
                    lock(&h.held).extend(q);
                    let _ = h.tx.send(Cmd::DeliverHeld);
                }
                Err(e) => {
                    tracing::warn!(task = %task_id, error = %e, "delivering held messages failed");
                    self.withdraw_entries(&task_id, q, WithdrawReason::SessionEnded)
                        .await;
                }
            }
        }
        // Agents that were steered to wrap up for the drain and ended their turn: tell them to
        // continue. Not those already continued above, or told what the restart killed below.
        let steered = self.take_steered();
        if clean {
            for t in steered {
                if continuing.contains(&t)
                    || killed.contains_key(&t)
                    || !active.contains(&t)
                    || !self.task_wants_continue(&t).await
                {
                    continue;
                }
                if let Err(e) = self
                    .send_notice(
                        &t,
                        orochi_core::Notice::Restarted,
                        crate::drain::CONTINUE_AFTER_DRAIN.to_string(),
                        false,
                    )
                    .await
                {
                    tracing::warn!(task = %t, error = %e, "continue after drain failed");
                }
            }
        }
        // Idle sessions (typically waiting for backgrounded work to report back) hear about
        // what the restart killed, but only after a clean shutdown: after a crash we do not
        // start unprompted turns (a mid-turn session is marked errored above; keep that
        // consistent) and the transcript note is all there is.
        if clean {
            for (task_id, list) in killed {
                if !active.contains(&task_id) {
                    continue;
                }
                if let Err(e) = self
                    .send_notice(
                        &task_id,
                        orochi_core::Notice::RestartStoppedWork,
                        subwork_lost_message(&list),
                        false,
                    )
                    .await
                {
                    tracing::warn!(task = %task_id, error = %e, "telling agent about lost sub-work failed");
                }
            }
        }
        // Usage-limit waits that were pending when the daemon stopped.
        self.restore_limit_resumes().await;
        // Messages waiting for a usage window to reset.
        self.restore_deferred().await;
    }

    /// Messages still `queued` in the task's transcript: `(seq, text)`.
    async fn queued_entries(&self, task_id: &TaskId) -> Vec<(u64, String)> {
        self.store
            .list_transcript(task_id, 0, None)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter_map(|e| match e.kind {
                // Scheduled for a usage-window reset: rescheduled by `restore_deferred`.
                TranscriptKind::UserMessage {
                    text,
                    queued: true,
                    withdrawn: false,
                    deliver_at: None,
                    ..
                } => Some((e.seq, text)),
                _ => None,
            })
            .collect()
    }

    /// Load the persisted sub-work trackers and mark what was still running `stopped` (the
    /// restart killed it). Notes each affected task in its transcript; returns what was
    /// stopped per task.
    async fn stop_subwork_after_restart(
        &self,
    ) -> std::collections::HashMap<TaskId, Vec<(orochi_core::SubWorkKind, orochi_core::SubWork)>>
    {
        let mut out = std::collections::HashMap::new();
        let ids = match self.store.load_subwork().await {
            Ok(ids) => ids,
            Err(e) => {
                tracing::warn!(error = %e, "loading persisted sub-work failed");
                return out;
            }
        };
        for id in ids {
            // A tmux session outlives the daemon (it is reattached), and so does its sub-work.
            if let Ok(Some(s)) = self.store.latest_session_for_task(&id).await {
                if s.harness == orochi_harness::tmux::HARNESS_NAME {
                    continue;
                }
            }
            let stopped = self
                .store
                .with_subwork(&id, |t| t.stop_all_after_restart(orochi_core::now()));
            if stopped.is_empty() {
                continue;
            }
            self.subwork_changed(&id).await;
            self.system_note(
                &id,
                None,
                SystemLevel::Warning,
                format!("daemon restart stopped {}", subwork_summary(&stopped)),
            )
            .await;
            out.insert(id, stopped);
        }
        out
    }
}

fn subwork_item(w: &orochi_core::SubWork) -> String {
    match w.detail.as_deref().filter(|d| !d.is_empty()) {
        Some(d) => format!("{} ({d})", w.label),
        None => w.label.clone(),
    }
}

/// `2 subagents and 1 background job: a, b, c`
/// `5 minutes`, `90 seconds`, `1 minute`.
fn human_secs(secs: u64) -> String {
    let (n, unit) = if secs >= 60 && secs % 60 == 0 {
        (secs / 60, "minute")
    } else {
        (secs, "second")
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

fn subwork_summary(list: &[(orochi_core::SubWorkKind, orochi_core::SubWork)]) -> String {
    let n = |k| list.iter().filter(|(kind, _)| *kind == k).count();
    let (a, b) = (
        n(orochi_core::SubWorkKind::Subagent),
        n(orochi_core::SubWorkKind::Background),
    );
    let mut parts = Vec::new();
    if a > 0 {
        parts.push(format!("{a} subagent{}", if a == 1 { "" } else { "s" }));
    }
    if b > 0 {
        parts.push(format!(
            "{b} background job{}",
            if b == 1 { "" } else { "s" }
        ));
    }
    let labels: Vec<String> = list.iter().map(|(_, w)| w.label.clone()).collect();
    format!("{}: {}", parts.join(" and "), labels.join(", "))
}

fn subwork_bullets(list: &[(orochi_core::SubWorkKind, orochi_core::SubWork)]) -> String {
    list.iter()
        .map(|(_, w)| format!("- {}", subwork_item(w)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Sentence(s) appended to the continue message when the interrupted turn also had sub-work.
fn subwork_lost_continue(list: &[(orochi_core::SubWorkKind, orochi_core::SubWork)]) -> String {
    format!(
        "The restart also stopped these subagents / background jobs before they reported back:\n{}\nTheir results will not arrive. Check what they got done (files, output) and restart the ones you still need.",
        subwork_bullets(list)
    )
}

/// Sent to an idle agent whose subagents / background jobs a clean restart killed.
fn subwork_lost_message(list: &[(orochi_core::SubWorkKind, orochi_core::SubWork)]) -> String {
    format!(
        "The orochi daemon restarted, which stopped these subagents / background jobs before they reported back:\n{}\nTheir results will not arrive. Check what they got done (files, output) and restart the ones you still need.",
        subwork_bullets(list)
    )
}

/// How a sent message's transcript entry is shown (the agent gets the text), and what typing it
/// allows.
#[derive(Default)]
struct Shown {
    /// Spans of the text the user pasted (normalized).
    pasted: Vec<orochi_core::TextSpan>,
    /// Set when orochi wrote the message itself.
    notice: Option<orochi_core::Notice>,
    /// Set when another task's agent sent it (`message_task`).
    from_task: Option<orochi_core::FromTask>,
    /// The user typed it while extra-usage credits were in use (see `using_overage`).
    on_credits: bool,
    /// The auto-resume wait it belongs to: sent only while that is still live.
    limit_resume: Option<u64>,
}

/// Sent to an agent whose turn a daemon restart cut off (after a clean shutdown).
/// What [`AppState::recover_state`] found for [`AppState::resume_recovered`] to act on.
pub struct Recovery {
    /// The previous daemon shut down cleanly (not a crash).
    clean: bool,
    /// Sub-work the restart stopped, by task.
    killed:
        std::collections::HashMap<TaskId, Vec<(orochi_core::SubWorkKind, orochi_core::SubWork)>>,
    /// Tasks with an active session.
    active: std::collections::HashSet<TaskId>,
    /// Sessions to bring back with `--resume <id>`, oldest first.
    to_resume: Vec<(Task, Option<orochi_core::Slot>, Session, String)>,
    /// Turns cut off by a clean shutdown, with the messages queued behind them.
    to_continue: Vec<(TaskId, Vec<(u64, String)>)>,
    /// Idle sessions' held-back messages.
    idle_queued: Vec<(TaskId, Vec<(u64, String)>)>,
}

const CONTINUE_AFTER_RESTART: &str = "The orochi daemon restarted while you were working, which \
    interrupted your turn. Continue where you left off; check the state of anything you were in \
    the middle of (a command, a push) before redoing it.";

/// An agent session's root pid in [`AppState::agent_pids`] for as long as this is alive.
struct AgentPidGuard {
    state: Arc<AppState>,
    pid: Option<u32>,
}

impl AgentPidGuard {
    fn register(state: &Arc<AppState>, pid: Option<u32>, session: &orochi_core::SessionId) -> Self {
        let pid = pid.filter(|p| state.agent_pids.insert(*p));
        if let Some(p) = pid {
            tracing::debug!(%session, pid = p, "registered agent root pid");
        }
        Self {
            state: state.clone(),
            pid,
        }
    }
}

impl Drop for AgentPidGuard {
    fn drop(&mut self) {
        if let Some(p) = self.pid {
            self.state.agent_pids.remove(p);
            tracing::debug!(pid = p, "unregistered agent root pid");
        }
    }
}

/// A session launch's agent token (see [`crate::auth::AgentTokens`]): minted and written to
/// `<data_dir>/run/<session>.token` (0600) for its MCP server and hooks; revoked, and the file
/// removed if it still holds this token, when dropped. A relaunch of the same session writes a
/// new token to the same path, which the long-lived `mcp-approve` re-reads before each request.
struct SessionTokenGuard {
    state: Arc<AppState>,
    token: String,
    path: std::path::PathBuf,
}

impl SessionTokenGuard {
    fn issue(state: &Arc<AppState>, session: &orochi_core::SessionId) -> std::io::Result<Self> {
        let path = state.info.session_token_path(session);
        let token = state.agent_tokens.mint(session);
        let guard = Self {
            state: state.clone(),
            token,
            path,
        };
        crate::auth::write_token(&guard.path, &guard.token)?;
        Ok(guard)
    }
}

impl Drop for SessionTokenGuard {
    fn drop(&mut self) {
        self.state.agent_tokens.revoke(&self.token);
        if crate::auth::read_token(&self.path).is_ok_and(|t| t == self.token) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// A call running in the foreground (see `Runner::foreground`).
struct Foreground {
    id: String,
    since: Instant,
    /// `auto_background_secs` already asked for it to be backgrounded.
    auto_sent: bool,
}

struct Runner {
    state: Arc<AppState>,
    handle: Arc<SessionHandle>,
    /// Whose plan limits this session reports and runs under (its harness's vendor).
    vendor: orochi_core::Vendor,
    /// The harness has no in-turn Stop hook (`HarnessCapabilities::stop_hook`), so the daemon
    /// runs the end-of-turn policy ([`crate::turn_end`]) itself: a failing reply gets one
    /// automated follow-up turn.
    nudge_status: bool,
    /// The status nudge was already sent since the last real (user / held) turn began: at most
    /// one per user turn, like the Stop hook's `stop_hook_active` guard.
    nudged: bool,
    /// The turn that just ended wants the nudge: the run loop sends it next.
    send_nudge: bool,
    /// The assistant message currently streaming.
    cur: Option<TranscriptEntry>,
    dirty: bool,
    /// When the streaming `Thinking` entry in `cur` started (for `duration_ms`).
    think_started: Option<std::time::Instant>,
    turn_errored: bool,
    /// The current turn reported a usage limit ([`HarnessEvent::UsageLimit`]) and scheduled
    /// the resume, so its error text is not matched.
    limit_seen: bool,
    /// The current turn may run on extra-usage credits: the user typed it while they were
    /// already in use, or `pause_on_overage` already stopped it once.
    overage_ok: bool,
    /// Text of the current turn's assistant output (for the turn summary).
    last_text: String,
    /// Raw text of the assistant message streaming now, status line included. Only what
    /// [`orochi_core::streaming_visible`] allows is stored and broadcast; the `orochi-status:`
    /// line never reaches a client.
    raw_text: String,
    /// The last assistant text entry closed in the current turn (a later tool call clears it):
    /// the reply the trailing-`?` fallback looks at.
    last_final: Option<TranscriptEntry>,
    /// Status line of the last assistant message closed in the current turn (a later tool
    /// call clears it): the turn's verdict if the turn ends there.
    line_status: Option<(AgentStatus, Option<String>)>,
    /// The turn just ended with held messages waiting: the run loop delivers them next.
    deliver_held: bool,
    /// The harness streams events in order (stream-json), so main-stream output after a
    /// `result` is certainly new activity. False for `claude-tmux`, whose transcript tail also
    /// sees turns the human typed in the pane, which are intentionally not shown as running.
    ordered_stream: bool,
    /// Top-level `tool_use` ids of the current turn that have no `tool_result` yet.
    open_tools: Vec<String>,
    /// Tool calls in flight `(name, input)` by id, kept for the repo's PostToolUse hooks
    /// (only when the daemon runs them, `SessionHandle::repo_hooks`).
    repo_calls: std::collections::HashMap<String, (String, serde_json::Value)>,
    /// The follow-up turn `turn_end` decided on: its text (see `crate::turn_end`).
    nudge_text: Option<String>,
    /// Top-level calls running in the foreground that can be moved to the background
    /// ([`HarnessEvent::ForegroundTask`]), until their result.
    foreground: Vec<Foreground>,
    /// An interrupt was sent for the running turn.
    interrupted: bool,
    /// The harness session id of this process (from `Init`).
    hid: Option<String>,
    /// The newest point of the conversation's message chain (see [`HarnessEvent::Checkpoint`]):
    /// what a rewind to "before the next message" resumes at.
    chain: Option<orochi_core::ChainPoint>,
    /// `chain` changed since it was last stored.
    chain_dirty: bool,
    /// What the latest turn was started with, so it can be sent again if the process dies
    /// before it got going (see `start_error`).
    last_turn: Option<(String, Vec<orochi_harness::Attachment>)>,
    /// A transient error ([`orochi_core::claude_auth::is_transient_start_error`]) from a
    /// process that had not started yet (no `Init`): held back, since `finish` may start the
    /// process again instead of showing it.
    start_error: Option<String>,
    /// The last event before the process ended was an error, which already said so: no
    /// second card for the exit.
    exit_reported: bool,
}

/// After an agent process fails to start for a transient reason, the turn is tried again once
/// after this long...
const START_RETRY_DELAY: Duration = Duration::from_secs(3);
/// ...at most once per task in this window, so a lasting failure shows instead of looping.
const START_RETRY_EVERY: Duration = Duration::from_secs(10 * 60);

impl Runner {
    fn sid(&self) -> &SessionId {
        &self.handle.session_id
    }

    fn tid(&self) -> &TaskId {
        &self.handle.task_id
    }

    async fn run(
        mut self,
        mut session: Box<dyn HarnessSession>,
        mut rx: mpsc::UnboundedReceiver<Cmd>,
    ) {
        let mut events = session.events();
        let mut tick = tokio::time::interval(Duration::from_millis(150));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut shutdown_reply: Option<oneshot::Sender<()>> = None;
        let mut code = None;
        loop {
            tokio::select! {
                cmd = rx.recv() => {
                    let Some(cmd) = cmd else { break };
                    match cmd {
                        Cmd::Send { text, attachments, steer, seqs, reply } => {
                            let consented = self.state.take_overage_consent(self.tid(), &seqs);
                            if !steer {
                                self.nudged = false;
                                self.turn_errored = false;
                                self.limit_seen = false;
                                self.overage_ok = consented;
                            } else {
                                self.overage_ok |= consented;
                            }
                            if let Some(&seq) = seqs.first().filter(|_| !steer) {
                                self.record_checkpoint(seq).await;
                            }
                            if !steer {
                                self.last_turn = Some((text.clone(), attachments.clone()));
                            }
                            let msg = UserMessage::text(text).with_attachments(attachments);
                            let r = session.send(msg).await.map_err(|e| e.to_string());
                            let _ = reply.send(r);
                        }
                        Cmd::DeliverHeld => {
                            if !self.handle.running() && !self.state.is_draining() {
                                self.deliver_held(session.as_mut()).await;
                            }
                        }
                        Cmd::Interrupt => {
                            if self.handle.running() {
                                self.interrupted = true;
                                if let Err(e) = session.interrupt().await {
                                    self.state.system_note(self.tid(), Some(self.sid()), SystemLevel::Warning,
                                        format!("interrupt failed: {e}")).await;
                                }
                            }
                            self.stop_background(session.as_mut()).await;
                        }
                        Cmd::StopTask { subwork_id, reply } => {
                            let r = self.stop_one(session.as_mut(), &subwork_id).await;
                            let _ = reply.send(r);
                        }
                        Cmd::Background { tool_use_id, reply } => {
                            let r = self.background(session.as_mut(), tool_use_id.as_deref()).await;
                            let _ = reply.send(r);
                        }
                        Cmd::Shutdown { mode, reply } => {
                            *lock(&self.handle.exit_mode) = Some(mode);
                            shutdown_reply = Some(reply);
                            if let Err(e) = session.shutdown().await {
                                tracing::warn!(error = %e, "session shutdown error");
                            }
                            // keep draining events until Exited (bounded)
                            let drain = async {
                                while let Some(ev) = events.next().await {
                                    if let HarnessEvent::Exited { code: c } = ev {
                                        return c;
                                    }
                                    self.on_event(ev).await;
                                }
                                None
                            };
                            code = tokio::time::timeout(Duration::from_secs(15), drain)
                                .await
                                .unwrap_or(None);
                            break;
                        }
                    }
                }
                ev = events.next() => {
                    match ev {
                        Some(HarnessEvent::Exited { code: c }) => { code = c; break; }
                        Some(ev) => {
                            self.on_event(ev).await;
                            if std::mem::take(&mut self.deliver_held) {
                                self.deliver_held(session.as_mut()).await;
                            } else if std::mem::take(&mut self.send_nudge) {
                                self.send_status_nudge(session.as_mut()).await;
                            }
                        }
                        None => break,
                    }
                }
                _ = tick.tick() => {
                    if self.dirty {
                        self.flush(false).await;
                    }
                    self.auto_background(session.as_mut()).await;
                }
            }
        }
        self.handle.closed.store(true, Ordering::SeqCst);
        // Commands still in the channel were never run: a `Send` among them gets its reply
        // dropped, which tells the sender the message was not written.
        rx.close();
        while rx.try_recv().is_ok() {}
        self.finish(code).await;
        if let Some(r) = shutdown_reply {
            let _ = r.send(());
        }
    }

    /// Persist + broadcast the streaming assistant message; `final_` closes it.
    async fn flush(&mut self, final_: bool) {
        let text_open = matches!(
            self.cur.as_ref().map(|e| &e.kind),
            Some(TranscriptKind::AssistantText { .. })
        );
        if final_ && !text_open && !self.raw_text.is_empty() {
            self.close_hidden_text().await;
        }
        let Some(mut e) = self.cur.take() else { return };
        if !self.dirty && !final_ {
            self.cur = Some(e);
            return;
        }
        match &mut e.kind {
            TranscriptKind::AssistantText { partial, text, .. } => {
                *partial = !final_;
                if final_ {
                    let (status, shown) =
                        orochi_core::split_status_line(&std::mem::take(&mut self.raw_text));
                    self.line_status = status;
                    *text = shown;
                }
            }
            TranscriptKind::Thinking {
                partial,
                duration_ms,
                ..
            } => {
                *partial = !final_;
                if final_ {
                    if let Some(t0) = self.think_started.take() {
                        *duration_ms = Some(t0.elapsed().as_millis() as u64);
                    }
                }
            }
            _ => {}
        }
        self.dirty = false;
        match self.state.store.upsert_transcript(&e).await {
            Ok(()) => self
                .state
                .publish(Event::TranscriptAppended { entry: e.clone() }),
            Err(err) => tracing::warn!(error = %err, "upsert transcript failed"),
        }
        if !final_ {
            self.cur = Some(e);
        } else if matches!(e.kind, TranscriptKind::AssistantText { .. }) {
            // A newer text supersedes the previous one as the turn's final reply.
            self.last_final = Some(e);
        }
    }

    /// Close an assistant message none of which was shown yet (all of it could still have
    /// become the status line): record its status line, and add what remains as an entry.
    async fn close_hidden_text(&mut self) {
        let (status, shown) = orochi_core::split_status_line(&std::mem::take(&mut self.raw_text));
        self.line_status = status;
        if shown.trim().is_empty() {
            return;
        }
        let kind = TranscriptKind::AssistantText {
            message_id: format!("msg_{}", ulid::Ulid::generate()),
            text: shown,
            partial: false,
        };
        match self
            .state
            .store
            .append_transcript(self.tid(), Some(self.sid()), kind)
            .await
        {
            Ok(entry) => {
                self.state.publish(Event::TranscriptAppended {
                    entry: entry.clone(),
                });
                self.last_final = Some(entry);
            }
            Err(e) => tracing::warn!(error = %e, "append assistant failed"),
        }
    }

    /// Persist `chain` (a later process resumes from it).
    async fn store_chain(&mut self) {
        if !std::mem::take(&mut self.chain_dirty) {
            return;
        }
        if let Some(p) = &self.chain {
            if let Err(e) = self.state.store.set_session_chain(self.sid(), p).await {
                tracing::warn!(error = %e, "storing the session's chain point failed");
            }
        }
    }

    /// Remember where conversation and code stand before the user message `seq` goes out.
    async fn record_checkpoint(&mut self, seq: u64) {
        self.store_chain().await;
        self.state
            .record_checkpoint(self.tid(), seq, self.chain.clone())
            .await;
    }

    async fn append(&self, kind: TranscriptKind) {
        match self
            .state
            .store
            .append_transcript(self.tid(), Some(self.sid()), kind)
            .await
        {
            Ok(entry) => self.state.publish(Event::TranscriptAppended { entry }),
            Err(e) => tracing::warn!(error = %e, "append transcript failed"),
        }
    }

    async fn on_event(&mut self, ev: HarnessEvent) {
        self.handle.touch();
        self.exit_reported = matches!(ev, HarnessEvent::Error { .. });
        // A start error held back for `finish`, but the process went on: show it after all.
        if let Some(m) = self.start_error.take() {
            self.show_error(m).await;
        }
        match ev {
            HarnessEvent::Init {
                harness_id,
                model,
                slash_commands,
                skills,
                ..
            } => {
                self.state
                    .record_init_commands(
                        self.tid(),
                        orochi_core::InitCommands {
                            slash_commands,
                            skills,
                        },
                    )
                    .await;
                if let Err(e) = self
                    .state
                    .store
                    .set_harness_session_id(self.sid(), &harness_id)
                    .await
                {
                    tracing::warn!(error = %e, "store harness id failed");
                }
                self.hid = Some(harness_id);
                if let Some(m) = &model {
                    self.state.pin_default_model(self.tid(), m).await;
                }
                let text = match model {
                    Some(m) => format!("session started (model {m})"),
                    None => "session started".to_string(),
                };
                self.state
                    .system_note(self.tid(), Some(self.sid()), SystemLevel::Info, text)
                    .await;
            }
            HarnessEvent::Effort { level } => {
                self.state.pin_default_effort(self.tid(), &level).await;
            }
            HarnessEvent::Checkpoint { uuid } => {
                if let Some(h) = &self.hid {
                    self.chain = Some(orochi_core::ChainPoint {
                        harness_session_id: h.clone(),
                        message_uuid: uuid,
                    });
                    self.chain_dirty = true;
                }
            }
            HarnessEvent::Thinking { delta } => {
                self.resume_unprompted_turn().await;
                if !self.raw_text.is_empty()
                    || matches!(
                        self.cur.as_ref().map(|e| &e.kind),
                        Some(TranscriptKind::AssistantText { .. })
                    )
                {
                    self.flush(true).await;
                }
                if let Some(TranscriptEntry {
                    kind: TranscriptKind::Thinking { text, .. },
                    ..
                }) = self.cur.as_mut()
                {
                    if !delta.is_empty() {
                        text.push_str(&delta);
                        self.dirty = true;
                    }
                } else {
                    let kind = TranscriptKind::Thinking {
                        text: delta,
                        partial: true,
                        duration_ms: None,
                    };
                    match self
                        .state
                        .store
                        .append_transcript(self.tid(), Some(self.sid()), kind)
                        .await
                    {
                        Ok(entry) => {
                            self.state.publish(Event::TranscriptAppended {
                                entry: entry.clone(),
                            });
                            self.cur = Some(entry);
                            self.think_started = Some(std::time::Instant::now());
                            self.dirty = false;
                        }
                        Err(e) => tracing::warn!(error = %e, "append thinking failed"),
                    }
                }
            }
            HarnessEvent::AssistantText { delta } => {
                self.resume_unprompted_turn().await;
                if matches!(
                    self.cur.as_ref().map(|e| &e.kind),
                    Some(TranscriptKind::Thinking { .. })
                ) {
                    self.flush(true).await;
                }
                self.last_text.push_str(&delta);
                self.raw_text.push_str(&delta);
                let shown = orochi_core::streaming_visible(&self.raw_text);
                if let Some(TranscriptEntry {
                    kind: TranscriptKind::AssistantText { text, .. },
                    ..
                }) = self.cur.as_mut()
                {
                    if *text != shown {
                        *text = shown;
                        self.dirty = true;
                    }
                } else if !shown.trim().is_empty() {
                    let kind = TranscriptKind::AssistantText {
                        message_id: format!("msg_{}", ulid::Ulid::generate()),
                        text: shown,
                        partial: true,
                    };
                    match self
                        .state
                        .store
                        .append_transcript(self.tid(), Some(self.sid()), kind)
                        .await
                    {
                        Ok(entry) => {
                            self.state.publish(Event::TranscriptAppended {
                                entry: entry.clone(),
                            });
                            self.cur = Some(entry);
                            self.dirty = false;
                        }
                        Err(e) => tracing::warn!(error = %e, "append assistant failed"),
                    }
                }
            }
            HarnessEvent::BlockEnd => self.flush(true).await,
            // Like a subagent's tool call: appended as is, leaving the main reply alone.
            HarnessEvent::SubagentText {
                parent,
                text,
                thinking,
            } => {
                self.append(TranscriptKind::SubagentText {
                    parent_tool_use_id: parent,
                    text,
                    thinking,
                })
                .await;
            }
            HarnessEvent::ToolUse {
                id,
                name,
                input,
                parent,
            } => {
                // A subagent's own call is appended without closing the main stream's text.
                if parent.is_none() {
                    // Any other tool means the agent moved on after a released CI wait.
                    if !name.ends_with(crate::mcp::CI_STATUS_TOOL) {
                        lock(&self.state.ci_released).remove(self.tid());
                    }
                    self.resume_unprompted_turn().await;
                    self.flush(true).await;
                    // More work follows: the text so far is not the final reply.
                    self.last_final = None;
                    self.line_status = None;
                    self.open_tools.push(id.clone());
                }
                if self.handle.repo_hooks {
                    self.repo_calls
                        .insert(id.clone(), (name.clone(), input.clone()));
                }
                self.append(TranscriptKind::ToolUse {
                    tool_use_id: id,
                    name,
                    input,
                    parent_tool_use_id: parent,
                })
                .await;
            }
            HarnessEvent::ToolResult {
                id,
                ok,
                summary,
                parent,
            } => {
                if parent.is_none() {
                    self.flush(true).await;
                    self.open_tools.retain(|t| *t != id);
                    self.foreground.retain(|f| f.id != id);
                }
                if let Some((name, input)) = self.repo_calls.remove(&id) {
                    // The repo's PostToolUse hooks, off the event loop. Non-blocking: what they
                    // print is only logged.
                    let (state, tid, sid) =
                        (self.state.clone(), self.tid().clone(), self.sid().clone());
                    let event = if ok {
                        "PostToolUse"
                    } else {
                        "PostToolUseFailure"
                    };
                    let fields = json!({
                        "tool_name": name,
                        "tool_input": input,
                        "tool_use_id": id,
                        "tool_response": {"success": ok, "output": summary},
                    });
                    tokio::spawn(async move {
                        let d = state.run_repo_hook(&tid, &sid, event, fields).await;
                        if d.code != 0 || !d.stdout.is_empty() {
                            tracing::debug!(task = %tid, code = d.code, "repo {event} hook output not fed back");
                        }
                    });
                }
                self.append(TranscriptKind::ToolResult {
                    tool_use_id: id,
                    ok,
                    summary,
                    parent_tool_use_id: parent,
                })
                .await;
            }
            HarnessEvent::ForegroundTask { id } => {
                if !self.foreground.iter().any(|f| f.id == id) {
                    self.foreground.push(Foreground {
                        id,
                        since: Instant::now(),
                        auto_sent: false,
                    });
                }
            }
            HarnessEvent::SubWork(ev) => {
                let tid = self.tid().clone();
                let follow = match &ev {
                    orochi_core::SubWorkEvent::OutputFile { id, path } => {
                        Some((id.clone(), path.clone()))
                    }
                    _ => None,
                };
                let changed = self
                    .state
                    .store
                    .with_subwork(&tid, |t| t.apply(ev, orochi_core::now()));
                if changed {
                    self.state.subwork_changed(&tid).await;
                }
                // A background job's output file: follow it (if the tracker took it, i.e. the job
                // is one it knows), and keep the path so the output stays readable later.
                if let Some((id, path)) = follow {
                    let known = self
                        .state
                        .store
                        .with_subwork(&tid, |t| t.output_file(&id).is_some());
                    if known {
                        if let Err(e) = self.state.store.save_subwork(&tid).await {
                            tracing::warn!(task_id = %tid, error = %e, "persist sub-work failed");
                        }
                        self.state.follow_background_output(tid, id, path);
                    }
                }
            }
            HarnessEvent::PermissionRequest {
                id,
                tool,
                input,
                reply,
            } => {
                self.flush(true).await;
                let state = self.state.clone();
                let sid = self.sid().clone();
                let tid = self.tid().clone();
                let repo_hooks = self.handle.repo_hooks;
                tokio::spawn(async move {
                    // The repo's PreToolUse hooks decide first, where the daemon runs them (it
                    // can only pre-empt calls the harness asks about): a block declines, an
                    // allow approves without asking the user.
                    if repo_hooks && tool != crate::permissions::ASK_USER_QUESTION {
                        let d = state
                            .run_repo_hook(
                                &tid,
                                &sid,
                                "PreToolUse",
                                json!({"tool_name": tool, "tool_input": input}),
                            )
                            .await;
                        match crate::repo_hooks::pre_tool_decision(&d) {
                            Some(crate::repo_hooks::PreToolDecision::Deny(why)) => {
                                let text = if why.is_empty() {
                                    format!("A PreToolUse hook of the repository declined {tool}")
                                } else {
                                    format!("A PreToolUse hook of the repository declined {tool}: {why}")
                                };
                                state
                                    .system_note(&tid, Some(&sid), SystemLevel::Warning, text)
                                    .await;
                                reply.send(orochi_core::Decision::Deny);
                                return;
                            }
                            Some(crate::repo_hooks::PreToolDecision::Allow) => {
                                reply.send(orochi_core::Decision::Allow);
                                return;
                            }
                            None => {}
                        }
                    }
                    // A harness can withdraw the question (Codex: the turn was interrupted,
                    // the process went away). Dropping the request then denies it in the
                    // store and takes the prompt off the user's screen.
                    let asked = state.request_permission(&sid, &tool, Some(&id), input);
                    let res = tokio::select! {
                        res = asked => res,
                        () = reply.cancelled() => return,
                    };
                    match res {
                        Ok(res) => {
                            reply.send(res.decision);
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "permission request failed");
                            reply.send(orochi_core::Decision::Deny);
                        }
                    }
                });
            }
            HarnessEvent::Context { tokens, window } => {
                match self
                    .state
                    .store
                    .set_session_context(self.sid(), tokens, window)
                    .await
                {
                    Ok(true) => {
                        let tid = self.tid().clone();
                        self.state.emit_task_updated_quiet(&tid).await;
                    }
                    Ok(false) => {}
                    Err(e) => tracing::warn!(error = %e, "store context failed"),
                }
            }
            HarnessEvent::RateLimits(report) => {
                let vendor = self.vendor;
                let mut limits = match self.state.store.plan_limits_for(vendor).await {
                    Ok(Some(l)) => l,
                    _ => report.clone(),
                };
                limits.merge(&report);
                match self.state.store.set_plan_limits_for(vendor, &limits).await {
                    Ok(()) => self.state.publish(orochi_core::Event::PlanLimits {
                        limits: limits.clone(),
                        vendor,
                    }),
                    Err(e) => tracing::warn!(error = %e, "store plan limits failed"),
                }
                if report.using_overage {
                    self.pause_for_overage(&limits).await;
                }
            }
            HarnessEvent::TurnEnd { stop_reason, usage } => self.turn_end(stop_reason, usage).await,
            HarnessEvent::UsageLimit { resets_at } => {
                self.limit_seen = true;
                self.state.schedule_limit_resume(self.tid(), resets_at);
            }
            HarnessEvent::Error { message } => {
                self.flush(true).await;
                // Not started yet and likely to work on a second try: `finish` decides.
                if self.hid.is_none()
                    && self.last_turn.is_some()
                    && orochi_core::claude_auth::is_transient_start_error(&message)
                {
                    self.start_error = Some(message);
                    return;
                }
                self.show_error(message).await;
            }
            HarnessEvent::Exited { .. } => {}
        }
    }

    /// An error from the agent: a card in the transcript, and the task errored.
    async fn show_error(&mut self, message: String) {
        self.turn_errored = true;
        // Fallback for a CLI that does not tag the error (`api_error`).
        if !self.limit_seen && orochi_core::limits::is_limit_error(&message) {
            let hint = orochi_core::limits::limit_error_reset(&message);
            self.state.schedule_limit_resume(self.tid(), hint);
        }
        if orochi_core::claude_auth::is_auth_error(&message) {
            let (state, message) = (self.state.clone(), message.clone());
            tokio::spawn(async move { state.claude_auth_rejected(&message).await });
        }
        self.state
            .system_note(self.tid(), Some(self.sid()), SystemLevel::Error, message)
            .await;
        let (sid, tid) = (self.sid().clone(), self.tid().clone());
        self.state
            .set_agent_state(&sid, &tid, AgentState::Errored)
            .await;
    }

    /// Output arrived while no turn is pending: claude started a turn on its own, which it does
    /// when a background task or subagent finishes (it is told, and answers). Show the task as
    /// running again; the `result` that follows ends this turn like any other. Besides the
    /// sub-work case, claude also keeps going on its own after an interrupt (it runs a message
    /// that was already on its stdin as a new turn). With an ordered stream (stream-json) any
    /// main-stream output after a `result` is new activity; for tmux (transcript tail, may
    /// include turns typed in the pane) it is only trusted once sub-work has been seen.
    async fn resume_unprompted_turn(&mut self) {
        if self.handle.running() {
            return;
        }
        let tid = self.tid().clone();
        if !self.ordered_stream && !self.state.store.with_subwork(&tid, |t| t.seen_any()) {
            return;
        }
        self.handle.begin_turn();
        self.nudged = false;
        self.turn_errored = false;
        self.limit_seen = false;
        self.overage_ok = false;
        let sid = self.sid().clone();
        self.state
            .set_agent_state(&sid, &tid, AgentState::Running)
            .await;
    }

    /// Stop every running backgrounded sub-work entry that has a harness task id. Failures are
    /// logged, not surfaced: an unsupported harness (tmux, old claude) just leaves them running.
    async fn stop_background(&self, session: &mut dyn HarnessSession) {
        let refs = self
            .state
            .store
            .with_subwork(self.tid(), |t| t.running_background_refs());
        for (id, task_ref) in refs {
            match session.stop_task(&task_ref).await {
                Ok(()) => tracing::debug!(%id, "stop_task sent"),
                Err(orochi_harness::HarnessError::Unsupported(m)) => {
                    tracing::debug!(%id, "stop_task unsupported: {m}");
                    break;
                }
                Err(e) => tracing::warn!(%id, error = %e, "stop_task failed"),
            }
        }
    }

    async fn stop_one(&self, session: &mut dyn HarnessSession, subwork_id: &str) -> ApiResult<()> {
        let task_ref = self
            .state
            .store
            .with_subwork(self.tid(), |t| {
                t.is_running(subwork_id)
                    .then(|| t.task_ref(subwork_id).map(str::to_string))
            })
            .ok_or_else(|| ApiError::NotFound(format!("no running activity {subwork_id}")))?
            .ok_or_else(|| ApiError::Conflict("the harness reported no task id for it".into()))?;
        session.stop_task(&task_ref).await.map_err(|e| match e {
            orochi_harness::HarnessError::Unsupported(m) => ApiError::Conflict(m),
            e => ApiError::Internal(e.to_string()),
        })
    }

    /// Move one foreground call (or all of them) to the background. `404` for a call that is
    /// not running in the foreground, `409` when nothing is or the harness cannot.
    async fn background(
        &self,
        session: &mut dyn HarnessSession,
        tool_use_id: Option<&str>,
    ) -> ApiResult<()> {
        match tool_use_id {
            Some(id) if !self.foreground.iter().any(|f| f.id == id) => {
                return Err(ApiError::NotFound(format!(
                    "{id} is not running in the foreground"
                )))
            }
            None if self.foreground.is_empty() => {
                return Err(ApiError::Conflict(
                    "nothing is running in the foreground".into(),
                ))
            }
            _ => {}
        }
        session.background(tool_use_id).await.map_err(|e| match e {
            orochi_harness::HarnessError::Unsupported(m) => ApiError::Conflict(m),
            e => ApiError::Internal(e.to_string()),
        })
    }

    /// `auto_background_secs`: background every foreground call that has run that long (once
    /// each; it stays in `foreground` until its result, which the move produces at once).
    async fn auto_background(&mut self, session: &mut dyn HarnessSession) {
        let secs = self.state.config().auto_background_secs;
        if secs == 0 {
            return;
        }
        let after = Duration::from_secs(secs);
        let due: Vec<String> = self
            .foreground
            .iter_mut()
            .filter(|f| !f.auto_sent && f.since.elapsed() >= after)
            .map(|f| {
                f.auto_sent = true;
                f.id.clone()
            })
            .collect();
        for id in due {
            match session.background(Some(&id)).await {
                Ok(()) => {
                    tracing::info!(task_id = %self.tid(), tool_use_id = %id, "moved a long foreground call to the background");
                    self.state
                        .system_note(
                            self.tid(),
                            Some(self.sid()),
                            SystemLevel::Info,
                            format!(
                                "Moved to the background after running {} in the foreground; the agent goes on and is told when it ends.",
                                human_secs(secs)
                            ),
                        )
                        .await;
                }
                Err(orochi_harness::HarnessError::Unsupported(m)) => {
                    tracing::debug!(tool_use_id = %id, "auto background unsupported: {m}");
                }
                Err(e) => tracing::warn!(tool_use_id = %id, error = %e, "auto background failed"),
            }
        }
    }

    /// The turn ended by interrupt: give every top-level tool call that never got a result a
    /// synthetic failed `tool_result` ("interrupted") so clients stop showing it as running.
    /// Backgrounded sub-work (its call already returned a launch ack) is left alone.
    async fn close_open_tools(&mut self) {
        let open = std::mem::take(&mut self.open_tools);
        for id in open {
            self.append(TranscriptKind::ToolResult {
                tool_use_id: id,
                ok: false,
                summary: "interrupted".into(),
                parent_tool_use_id: None,
            })
            .await;
        }
    }

    /// `pause_on_overage`: the turn moved onto paid extra-usage credits. Unless the user
    /// allowed that, stop it and treat it like a usage limit (the auto-resume wait applies).
    async fn pause_for_overage(&mut self, limits: &orochi_core::PlanLimits) {
        if self.overage_ok || !self.handle.running() || !self.state.config().pause_on_overage {
            return;
        }
        // Once per turn; the interrupt's own turn end must not schedule a second check.
        self.overage_ok = true;
        self.limit_seen = true;
        let tid = self.tid().clone();
        tracing::info!(task_id = %tid, "plan limit reached, extra usage would be billed: pausing the turn");
        let _ = self.handle.tx.send(Cmd::Interrupt);
        let sid = self.sid().clone();
        self.state
            .system_note(
                &tid,
                Some(&sid),
                SystemLevel::Warning,
                "Paused: the plan's usage limit is reached and this turn would run on extra-usage \
                 credits. Send a message to continue on credits."
                    .to_string(),
            )
            .await;
        let reset = limits.blocked_until(orochi_core::now());
        self.state.schedule_limit_resume(&tid, reset);
    }

    async fn turn_end(&mut self, stop_reason: String, usage: Usage) {
        self.flush(true).await;
        self.store_chain().await;
        let interrupted =
            std::mem::take(&mut self.interrupted) || stop_reason == "aborted_streaming";
        if interrupted {
            self.close_open_tools().await;
        } else {
            self.open_tools.clear();
        }
        self.foreground.clear();
        let remaining = self.handle.end_turn();
        let (sid, tid) = (self.sid().clone(), self.tid().clone());
        // A `ci_status` wait cannot outlive its turn (an interrupt cancels the tool call but the
        // daemon request may linger): drop its "waiting on CI" marker and release it.
        if let Some(n) = lock(&self.state.ci_waits).get(&tid).cloned() {
            self.state.store.set_waiting_on(&tid, None);
            n.notify_one();
        }
        lock(&self.state.ci_released).remove(&tid);
        // Foreground subagents cannot outlive their turn (an interrupt ends them without a
        // notification); background work keeps going.
        if self
            .state
            .store
            .with_subwork(&tid, |t| t.end_foreground(orochi_core::now()))
        {
            self.state.subwork_changed(&tid).await;
        }
        if let Err(e) = self.state.store.add_session_usage(&sid, &usage).await {
            tracing::warn!(error = %e, "add usage failed");
        }
        if let (Ok(session), Ok(task)) = (
            self.state.store.get_session(&sid).await,
            self.state.store.get_task(&tid).await,
        ) {
            if session.harness == "codex" {
                if let (Some(slot_id), Ok(repo)) = (
                    task.slot_id.as_ref(),
                    self.state.store.get_repo(&task.repo_id).await,
                ) {
                    if let Ok(slot) = self.state.store.get_slot(slot_id).await {
                        let branch = tokio::process::Command::new("git")
                            .arg("-C")
                            .arg(&slot.path)
                            .args(["branch", "--show-current"])
                            .output()
                            .await
                            .ok()
                            .filter(|o| o.status.success())
                            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                            .filter(|b| !b.is_empty());
                        if let Some(branch) = branch {
                            self.state.configure_pushed_branch(&repo, &branch).await;
                        }
                    }
                }
            }
        }
        if stop_reason == "aborted_streaming" {
            self.state
                .system_note(&tid, Some(&sid), SystemLevel::Info, "turn interrupted")
                .await;
        }
        let summary = summarize(&orochi_core::split_status_line(&self.last_text).1);
        self.last_text.clear();
        let nudge = remaining == 0 && self.wants_status_nudge(&stop_reason, interrupted).await;
        if remaining == 0 {
            if self.handle.has_held()
                && !self.handle.restart_pending.load(Ordering::SeqCst)
                && !self.state.is_draining()
            {
                // Messages were queued behind this turn: the run loop sends them next, so the
                // task stays running.
                self.deliver_held = true;
                // The queued messages start another turn: no verdict yet.
                self.last_final = None;
                self.line_status = None;
                self.state.emit_task_updated_quiet(&tid).await;
            } else if nudge {
                // The run loop sends the follow-up next; the task stays running and the verdict
                // comes from its reply.
                self.send_nudge = true;
                self.state.emit_task_updated_quiet(&tid).await;
            } else {
                self.settle_idle().await;
            }
        } else {
            self.state.emit_task_updated_quiet(&tid).await;
        }
        // Last: git can take seconds in a big repo, and the status line / idle state must not
        // wait for it.
        if let Err(e) = self
            .state
            .take_turn_snapshot(&tid, Some(sid.clone()), usage, summary)
            .await
        {
            tracing::warn!(%tid, error = %e, "turn snapshot failed");
            self.state
                .system_note(
                    &tid,
                    Some(&sid),
                    SystemLevel::Warning,
                    format!("snapshot failed: {e}"),
                )
                .await;
        }
    }

    /// The Stop hook's check, for a harness without one: what [`crate::turn_end`] wants of a
    /// turn that ended normally: a verdict (no `orochi-status:` line, no `set_status` call, not
    /// ending in `?`) and no blocking `Stop` hook in the repo's own settings. Never while the
    /// turn was interrupted or failed, a usage limit is pending, a permission prompt is open,
    /// the daemon is draining or shutting the session down, a restart or queued message is
    /// waiting, or the nudge was already sent for this user turn. Sets `nudge_text`.
    async fn wants_status_nudge(&mut self, stop_reason: &str, interrupted: bool) -> bool {
        if !self.nudge_status
            || self.nudged
            || interrupted
            || stop_reason != "end_turn"
            || self.turn_errored
            || self.limit_seen
            || self.handle.has_held()
            || self.handle.restart_pending.load(Ordering::SeqCst)
            || lock(&self.handle.exit_mode).is_some()
            || self.state.is_draining()
        {
            return false;
        }
        // A pending permission prompt is the user's to answer, not a finished reply.
        match self
            .state
            .store
            .list_pending_permissions_for_task(self.tid())
            .await
        {
            Ok(p) if p.is_empty() => {}
            _ => return false,
        }
        let text = match self.last_final.as_ref().map(|e| &e.kind) {
            Some(TranscriptKind::AssistantText { text, .. }) => Some(text.clone()),
            _ => None,
        };
        // The repo's Stop hooks (the daemon runs them for this harness).
        let repo_stop = if self.handle.repo_hooks {
            let d = self
                .state
                .run_repo_hook(
                    self.tid(),
                    self.sid(),
                    "Stop",
                    json!({"stop_hook_active": false,
                        "last_assistant_message": text.clone().unwrap_or_default()}),
                )
                .await;
            crate::repo_hooks::stop_block_reason(&d)
        } else {
            None
        };
        let verdict = crate::turn_end::check(&crate::turn_end::FinalReply {
            text: text.as_deref(),
            set_status_called: self.line_status.is_some()
                || lock(&self.handle.tool_status).is_some(),
            repo_stop_block: repo_stop.as_deref(),
        });
        let crate::turn_end::Verdict::Nudge(t) = verdict else {
            return false;
        };
        self.nudge_text = Some(t.into_owned());
        true
    }

    /// Send the end-of-turn nudge as an automated follow-up turn (a `notice` user message, shown
    /// as one quiet line). Its reply's status line wins over the classifier on the first reply.
    async fn send_status_nudge(&mut self, session: &mut dyn HarnessSession) {
        let Some(text) = self.nudge_text.take() else {
            return;
        };
        let notice = if crate::turn_end::asks_for_status(&text) {
            orochi_core::Notice::StatusLineMissing
        } else {
            orochi_core::Notice::StopHookBlocked
        };
        let (sid, tid) = (self.sid().clone(), self.tid().clone());
        self.nudged = true;
        match self
            .state
            .store
            .append_transcript(
                &tid,
                Some(&sid),
                TranscriptKind::UserMessage {
                    text: text.clone(),
                    queued: false,
                    withdrawn: false,
                    steered: false,
                    attachments: Vec::new(),
                    pasted: Vec::new(),
                    notice: Some(notice),
                    from_task: None,
                    deliver_at: None,
                },
            )
            .await
        {
            Ok(entry) => self.state.publish(Event::TranscriptAppended { entry }),
            Err(e) => tracing::warn!(error = %e, "append status nudge failed"),
        }
        self.handle.begin_turn();
        self.turn_errored = false;
        self.limit_seen = false;
        self.state
            .set_agent_state(&sid, &tid, AgentState::Running)
            .await;
        if let Err(e) = session.send(UserMessage::text(text)).await {
            self.handle.end_turn();
            self.state
                .system_note(
                    &tid,
                    Some(&sid),
                    SystemLevel::Warning,
                    format!("status reminder failed: {e}"),
                )
                .await;
            self.settle_idle().await;
        }
    }

    /// No turn is running and nothing is waiting: mark the session idle (or errored).
    async fn settle_idle(&mut self) {
        let (sid, tid) = (self.sid().clone(), self.tid().clone());
        let mut st = if self.turn_errored {
            AgentState::Errored
        } else {
            AgentState::Idle
        };
        let final_text = self.last_final.take();
        let tool_status = self.handle.take_tool_status();
        let line_status = self.line_status.take();
        if st == AgentState::Idle {
            // The linked PR follows the branch the worktree has checked out now.
            match self.state.follow_branch(&tid).await {
                Ok(Some(pr)) => {
                    // The agent created a PR the mirror does not have yet: fetch and link it
                    // off the turn's path (a forge round trip).
                    let (state, tid) = (self.state.clone(), tid.clone());
                    tokio::spawn(orochi_forge::api_log::scope(
                        "agent opened a PR",
                        async move { state.link_created_pr(&tid, pr).await },
                    ));
                }
                Ok(None) => {}
                Err(e) => tracing::debug!(%tid, error = %e, "following the task's branch failed"),
            }
            if let Some(status) = self
                .apply_status(&tid, final_text, tool_status, line_status)
                .await
            {
                // `waiting` (on CI, a reviewer...) is not the user's turn: the session stays Idle.
                if status == AgentStatus::NeedsInput {
                    st = AgentState::WaitingInput;
                }
                if status == AgentStatus::Done {
                    self.record_shipped(&tid).await;
                }
                if status == AgentStatus::Waiting {
                    let (state, tid) = (self.state.clone(), tid.clone());
                    tokio::spawn(state.catch_up_ci_finished(tid));
                }
            }
        }
        self.state.set_agent_state(&sid, &tid, st).await;
        {
            let (state, tid) = (self.state.clone(), tid.clone());
            tokio::spawn(state.hint_parent_of_stop(tid));
        }
        if self.handle.restart_pending.swap(false, Ordering::SeqCst) {
            // Settings changed during the turn: recycle the process so the next message
            // resumes with the new flags. Off the runner task (shutdown waits for it). Messages
            // held meanwhile are re-sent to the fresh process.
            let held = self.handle.take_held();
            let (state, handle) = (self.state.clone(), self.handle.clone());
            tokio::spawn(async move {
                state.shutdown_session(&handle, ExitMode::Reap).await;
                state.redeliver_held(handle.task_id.clone(), held).await;
            });
        }
    }

    /// A task that ended a turn `done`: record where its commits stand, the one input of the
    /// task status that needs git (`orochi_core::Shipped`). Checked lazily, only here; local git
    /// only. Review tasks and any error record nothing ("ready for review").
    async fn record_shipped(&self, tid: &TaskId) {
        let store = &self.state.store;
        let ship = match self.compute_shipped(tid).await {
            Ok(s) => s,
            Err(e) => {
                tracing::debug!(%tid, error = %e, "ship state check failed");
                None
            }
        };
        if let Err(e) = store.set_shipped(tid, ship).await {
            tracing::warn!(%tid, error = %e, "store ship state failed");
        }
    }

    async fn compute_shipped(
        &self,
        tid: &TaskId,
    ) -> Result<Option<orochi_core::Shipped>, Box<dyn std::error::Error + Send + Sync>> {
        use orochi_core::Shipped;
        let store = &self.state.store;
        let task = store.get_task(tid).await?;
        if task.kind == orochi_core::TaskKind::Review {
            // A review ships nothing; its status follows the PR (`your_verdict`).
            return Ok(None);
        }
        // Only slot tasks have a worktree of their own to inspect.
        let Some(slot) = store.slot_for_task(tid).await? else {
            return Ok(None);
        };
        let status = orochi_git::slot_status(&slot.path).await?;
        if !status.is_clean() {
            return Ok(Some(Shipped::Unpushed));
        }
        let repo = store.get_repo(&task.repo_id).await?;
        let ahead = orochi_git::commits_ahead_of_default(&slot.path, &repo.default_branch).await?;
        let mut has_pr = task.pr_number.is_some();
        if !has_pr && ahead > 0 {
            // The agent may have opened the PR after the last forge poll (or the forge never
            // links it): look in the synced PRs, then in what the agent said.
            if let Some(n) = self.detect_pr(&task, &repo, status.branch.as_deref()).await {
                let patch = orochi_store::TaskPatch {
                    pr: Some(Some(n.into())),
                    ..Default::default()
                };
                store.update_task(tid, &patch).await?;
                if let Some(b) = status.branch.as_deref() {
                    store
                        .record_task_branch(tid, b, Some(&n.into()), &orochi_core::now())
                        .await?;
                }
                has_pr = true;
                self.state.enforce_trust(tid).await;
            }
        }
        if has_pr {
            return Ok(Some(Shipped::Pushed));
        }
        Ok((ahead > 0).then_some(Shipped::NoPr))
    }

    /// The PR number of an open PR of the task's branch: a synced PR whose head matches the
    /// slot's branch or the task's, else the last PR URL of the task's repo in its transcript.
    async fn detect_pr(
        &self,
        task: &orochi_core::Task,
        repo: &orochi_core::Repo,
        slot_branch: Option<&str>,
    ) -> Option<u64> {
        let store = &self.state.store;
        let full = repo.full_name.as_deref()?.to_ascii_lowercase();
        let prs = store
            .list_prs(&orochi_store::PrFilter {
                forge: repo.forge_id.clone(),
                state: Some(orochi_core::PrState::Open),
            })
            .await
            .unwrap_or_default();
        let synced = prs.iter().find(|p| {
            format!("{}/{}", p.owner, p.repo).to_ascii_lowercase() == full
                && !p.head_ref.is_empty()
                && (Some(p.head_ref.as_str()) == slot_branch
                    || Some(p.head_ref.as_str()) == task.branch.as_deref())
        });
        if let Some(p) = synced {
            let rev = slot_branch
                .or(task.branch.as_deref())
                .map(|b| format!("refs/heads/{b}"));
            if self
                .state
                .may_link_by_name(repo, p.number, &p.head_sha, rev.as_deref())
                .await
            {
                return Some(p.number);
            }
        }
        let entries = store.list_transcript(&task.id, 0, None).await.ok()?;
        let found = crate::branches::pr_in_transcript(&entries, &full, true)?;
        // A PR the forge knows to be of another branch is an earlier branch's PR (the agent
        // has switched branches since), not this one's.
        if let Some(p) = self.state.repo_pr(repo, &found.into()).await {
            if !p.head_ref.is_empty() && slot_branch.is_some_and(|b| b != p.head_ref) {
                return None;
            }
        }
        Some(found)
    }

    /// End-of-turn verdict: the `set_status` tool's call if there was one (sessions started
    /// before the status line came back), else the final reply's status line, else the
    /// trailing-`?` fallback on its text. The latter two also add an `agent_status` entry, so
    /// clients draw the status at the end of the turn.
    async fn apply_status(
        &self,
        tid: &TaskId,
        final_text: Option<TranscriptEntry>,
        tool_status: Option<(AgentStatus, String)>,
        line_status: Option<(AgentStatus, Option<String>)>,
    ) -> Option<AgentStatus> {
        let (status, reason, entry) = if let Some((status, reason)) = tool_status {
            let reason = Some(reason.trim().to_string()).filter(|r| !r.is_empty());
            (status, reason, false)
        } else if let Some((status, reason)) = line_status {
            (status, reason, true)
        } else {
            let text = match final_text.map(|e| e.kind) {
                Some(TranscriptKind::AssistantText { text, .. }) => text,
                _ => return None,
            };
            let (status, reason, _) = orochi_core::classify_final_text(&text)?;
            (status, reason, true)
        };
        if let Err(e) = self
            .state
            .store
            .set_agent_status(tid, Some((status, reason.as_deref())))
            .await
        {
            tracing::warn!(%tid, error = %e, "store agent status failed");
        }
        if entry {
            self.append(TranscriptKind::AgentStatus { status, reason })
                .await;
        }
        Some(status)
    }

    /// Send the held messages to the agent as one user turn (they were typed while it worked).
    async fn deliver_held(&mut self, session: &mut dyn HarnessSession) {
        let items = self.handle.take_held();
        if items.is_empty() {
            self.settle_idle().await;
            return;
        }
        let text = items
            .iter()
            .map(|(_, t)| t.as_str())
            .filter(|t| !t.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        let (sid, tid) = (self.sid().clone(), self.tid().clone());
        let seqs: Vec<u64> = items.iter().map(|(s, _)| *s).collect();
        let attachments = self.state.held_attachments(&tid, &seqs).await;
        // Queued messages go out together: only "before the first" is a point to go back to.
        if let Some(first) = seqs.first() {
            self.record_checkpoint(*first).await;
        }
        self.handle.begin_turn();
        self.nudged = false;
        self.turn_errored = false;
        self.limit_seen = false;
        // A go-ahead typed with one of the held messages carries over.
        self.overage_ok = self.state.take_overage_consent(self.tid(), &seqs);
        self.state
            .set_agent_state(&sid, &tid, AgentState::Running)
            .await;
        self.last_turn = Some((text.clone(), attachments.clone()));
        match session
            .send(UserMessage::text(text).with_attachments(attachments))
            .await
        {
            Ok(()) => {
                for (seq, _) in &items {
                    self.state.mark_delivered(&tid, *seq).await;
                }
            }
            Err(e) => {
                self.handle.end_turn();
                self.state
                    .system_note(
                        &tid,
                        Some(&sid),
                        SystemLevel::Error,
                        format!("failed to send queued message: {e}"),
                    )
                    .await;
                self.state
                    .withdraw_entries(&tid, items, WithdrawReason::SessionEnded)
                    .await;
                self.state
                    .set_agent_state(&sid, &tid, AgentState::Errored)
                    .await;
            }
        }
    }

    /// The process ended before it got going, with a transient error: send the turn again in
    /// a new process after `START_RETRY_DELAY`, once per `START_RETRY_EVERY`. Otherwise (or
    /// with no turn to repeat) the error shows as usual. One card either way. Returns whether it
    /// tries again.
    async fn failed_to_start(&mut self, message: String) -> bool {
        let (sid, tid) = (self.sid().clone(), self.tid().clone());
        let retry = self.last_turn.take().filter(|_| {
            let mut m = lock(&self.state.start_retries);
            let now = Instant::now();
            if m.get(&tid)
                .is_some_and(|at| now.duration_since(*at) < START_RETRY_EVERY)
            {
                return false;
            }
            m.insert(tid.clone(), now);
            true
        });
        let Some((text, attachments)) = retry else {
            self.state
                .system_note(&tid, Some(&sid), SystemLevel::Error, message)
                .await;
            self.state
                .set_agent_state(&sid, &tid, AgentState::Errored)
                .await;
            return false;
        };
        tracing::info!(task = %tid, error = %message, "agent failed to start; trying again");
        self.state
            .system_note(
                &tid,
                Some(&sid),
                SystemLevel::Warning,
                format!(
                    "{message}\n\nThe agent could not start; trying again in {} s.",
                    START_RETRY_DELAY.as_secs()
                ),
            )
            .await;
        let state = self.state.clone();
        tokio::spawn(async move {
            tokio::time::sleep(START_RETRY_DELAY).await;
            state.retry_turn(tid, sid, text, attachments).await;
        });
        true
    }

    /// Process is gone: clean up registry, permissions and (if unexpected) state.
    async fn finish(&mut self, code: Option<i32>) {
        self.flush(true).await;
        self.store_chain().await;
        let (sid, tid) = (self.sid().clone(), self.tid().clone());
        // On a daemon shutdown the held messages stay `queued` in the transcript: `recover`
        // holds them again behind the resumed session (after a crash it withdraws them).
        let held = if *lock(&self.handle.exit_mode) == Some(ExitMode::Daemon) {
            self.handle.take_held();
            Vec::new()
        } else {
            self.handle.take_held()
        };
        if !held.is_empty() {
            let n = held.len();
            self.state
                .withdraw_entries(&tid, held, WithdrawReason::SessionEnded)
                .await;
            self.state
                .system_note(
                    &tid,
                    Some(&sid),
                    SystemLevel::Warning,
                    format!("agent process ended; {n} queued message(s) were not delivered"),
                )
                .await;
        }
        let mode = *lock(&self.handle.exit_mode);
        // A turn that ended normally told the parent task already; one cut off here did not.
        let cut_off = self.handle.running();
        // The process is gone, and with it everything it was running. Except on a daemon
        // shutdown: the persisted state keeps those entries `running` so the next start's
        // `recover` can tell the agent what the restart killed.
        if mode != Some(ExitMode::Daemon)
            && self
                .state
                .store
                .with_subwork(&tid, |t| t.end_all(orochi_core::now()))
        {
            self.state.subwork_changed(&tid).await;
        }
        {
            let mut s = lock(&self.state.sessions);
            if s.get(&tid).is_some_and(|h| Arc::ptr_eq(h, &self.handle)) {
                s.remove(&tid);
            }
        }
        // The last session gone (not for a daemon shutdown): a safe moment to update claude.
        if mode != Some(ExitMode::Daemon) {
            self.state.maybe_update_claude("last session ended");
        }
        self.state
            .deny_session_permissions(&sid, "agent session ended")
            .await;
        match mode {
            Some(ExitMode::Reap) | Some(ExitMode::Daemon) => {}
            Some(ExitMode::Done) => {
                self.state
                    .set_agent_state(&sid, &tid, AgentState::Stopped)
                    .await;
            }
            None => {
                let mut retrying = false;
                if let Some(message) = self.start_error.take() {
                    retrying = self.failed_to_start(message).await;
                } else if self.exit_reported {
                    // The error just shown is the exit; the task stays errored.
                } else {
                    let how = match code {
                        Some(c) => format!("with status {c}"),
                        None => "(killed by a signal)".to_string(),
                    };
                    self.state
                        .system_note(
                            &tid,
                            Some(&sid),
                            SystemLevel::Warning,
                            format!("the agent process ended unexpectedly {how}"),
                        )
                        .await;
                    self.state
                        .set_agent_state(&sid, &tid, AgentState::Stopped)
                        .await;
                }
                // Not while it is being started again: it goes on then.
                if cut_off && !retrying {
                    tokio::spawn(self.state.clone().hint_parent_of_stop(tid));
                }
            }
        }
    }
}

/// Claude Code leaves its Artifact tools (`Artifact`, `ArtifactComments`, `ArtifactData`) out
/// of `claude -p` sessions unless this (undocumented) variable is set.
const ARTIFACT_ENV: &str = "CLAUDE_CODE_ARTIFACT";

impl AppState {
    /// The variables every process orochi runs for `task` gets on top of the environment it
    /// starts from (`base`: the login shell's, else the daemon's): its agent sessions, its
    /// `!` commands and its terminal. The one place they are decided; agent sessions add only `OROCHI_*`.
    pub(crate) async fn task_env(
        self: &Arc<Self>,
        task: &TaskId,
        repo: Option<&orochi_core::Repo>,
        base: Option<&[(String, String)]>,
        untrusted: bool,
    ) -> Vec<(String, String)> {
        // Marks every environment orochi sets up for a task (the terminal's too, which gets no
        // `OROCHI_SESSION_ID`), so rc files can leave orochi's choices (`SSH_AUTH_SOCK`) alone.
        // Nothing in orochi keys on it.
        let mut env = vec![("OROCHI_TASK_ID".into(), task.as_str().to_string())];
        // `gh api`, `gh search` and `gh` outside a checkout default to github.com; point them
        // at the repo's host. Overrides a GH_HOST in the user's environment.
        if let Some(host) = repo.and_then(|r| gh_host(&self.config(), r)) {
            env.push(("GH_HOST".into(), host));
        }
        // Someone else's code gets no ssh agent: not orochi's, and not the user's from the
        // starting environment. Else `[ssh_agent]`: the task's own socket replaces the user's.
        if untrusted {
            self.close_ssh_agent(task);
            env.extend(
                orochi_harness::NO_SSH_AGENT_ENV.map(|(k, v)| (k.to_string(), v.to_string())),
            );
        } else if let Some(sock) = self.ssh_agent_socket(task).await {
            env.push(("SSH_AUTH_SOCK".into(), sock.display().to_string()));
        }
        // The Artifact tools for headless sessions (and a `claude -p` run from a `!` command),
        // unless the starting environment already says otherwise (e.g. `0` to opt out).
        let inherited = match base {
            Some(vars) => vars.iter().any(|(k, _)| k == ARTIFACT_ENV),
            None => std::env::var_os(ARTIFACT_ENV).is_some(),
        };
        if !inherited {
            env.push((ARTIFACT_ENV.into(), "1".into()));
        }
        // The shared Bazel pool: its shim first on `PATH` and the rc it passes, in repos that
        // enable it ([`crate::bazel_pool`]).
        env.extend(self.bazel_env(repo, base).await);
        // The shared jobserver: `MAKEFLAGS` naming the task's pipe ([`crate::jobserver`]).
        env.extend(self.jobserver_env(task, repo, base));
        // The memory gate: its build tool shims on `PATH` ([`crate::build_gate`]).
        self.gate_env(base, &mut env);
        env
    }
}

/// `GH_HOST` for `repo`'s agent sessions and `!` commands: its forge's host when one is
/// attached (the remote may name an SSH alias), else the remote URL's host. `None` for local
/// remotes and URLs that do not parse.
pub(crate) fn gh_host(cfg: &orochi_core::Config, repo: &orochi_core::Repo) -> Option<String> {
    if let Some(f) = repo
        .forge_id
        .as_deref()
        .and_then(|id| cfg.forges.iter().find(|f| f.id == id))
    {
        return Some(f.host.clone());
    }
    let spec = orochi_git::parse_remote_url(&repo.remote_url).ok()?;
    (spec.host != "local").then_some(spec.host)
}

#[cfg(test)]
mod tests {
    use super::gh_host;
    use orochi_core::config::ForgeConfig;
    use orochi_core::{Config, Repo, RepoId};

    fn repo(url: &str, forge: Option<&str>) -> Repo {
        Repo {
            id: RepoId::new(),
            name: "r".into(),
            full_name: None,
            root_path: "/x".into(),
            bare_path: "/x/.bare".into(),
            remote_url: url.into(),
            default_branch: "main".into(),
            forge_id: forge.map(Into::into),
            pool_size: 1,
            created_at: orochi_core::now(),
            clone: None,
        }
    }

    #[test]
    fn gh_host_from_forge_then_remote() {
        let mut cfg = Config::default();
        cfg.forges.push(ForgeConfig {
            id: "ghe".into(),
            host: "ghe.example.com".into(),
            ..ForgeConfig::default()
        });
        let host = |url, forge| gh_host(&cfg, &repo(url, forge));
        // The forge's host wins over an SSH alias in the remote.
        assert_eq!(
            host("git@work-gh:o/r.git", Some("ghe")).as_deref(),
            Some("ghe.example.com")
        );
        assert_eq!(
            host("https://GHE.example.com/o/r", None).as_deref(),
            Some("ghe.example.com")
        );
        assert_eq!(
            host("git@github.com:o/r.git", Some("gone")).as_deref(),
            Some("github.com")
        );
        assert_eq!(host("/srv/git/r.git", None), None);
    }
}
