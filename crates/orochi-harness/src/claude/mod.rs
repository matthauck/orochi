//! Claude Code adapter: drives `claude -p --input-format stream-json --output-format stream-json`.

mod parse;
pub mod trust;

pub(crate) use parse::usage_limit;
pub use parse::{parse_version, StreamParser};

use crate::types::*;
use async_trait::async_trait;
use futures::stream::BoxStream;
use futures::StreamExt;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Per-server MCP timeout (ms) for orochi's server: a week, longer than anyone leaves a question.
pub const MCP_TIMEOUT_MS: u64 = 7 * 24 * 60 * 60 * 1000;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Oldest `claude` version the stream-json parsing was verified against.
pub const MIN_CLAUDE_VERSION: (u32, u32, u32) = (2, 1, 0);

/// Name of the MCP server / tool used for permission routing (`mcp__orochi__approve`).
pub const APPROVE_TOOL: &str = "mcp__orochi__approve";

/// `orochi` MCP tools that are pre-allowed: `comment_reply` answers a diff line comment,
/// `ci_status` reads (and can wait for) the PR's CI, `todo_write` keeps the agent's task list
/// `set_base_branch` picks the branch the task's diff is against, `set_parent` regroups tasks in
/// the task list, `get_repo_rules` reads the user's per-repo rules and `report` keeps the task's
/// report (docs/report.md); they write only to
/// orochi's own state (or nothing at all), so they
/// never raise a permission prompt, even in the read-only review/triage permission modes.
/// `archive_task` is not here: the session's permission mode decides it (`auto`'s classifier,
/// else a prompt), and with `force` the daemon asks the user itself as well.
/// `set_repo_rules` is not here: rules reach every later session, so a write asks. Nor is
/// `spawn_task`: it starts a new agent. `list_tasks` only reads orochi's task list. Nor is
/// `message_task`: it makes another agent act (with that agent's permissions), so it goes
/// through the session's permission mode: `auto`'s classifier judges each message, manual
/// asks.
pub const PREALLOWED_TOOLS: [&str; 8] = [
    "mcp__orochi__comment_reply",
    "mcp__orochi__report",
    "mcp__orochi__ci_status",
    "mcp__orochi__todo_write",
    "mcp__orochi__set_base_branch",
    "mcp__orochi__set_parent",
    "mcp__orochi__get_repo_rules",
    "mcp__orochi__list_tasks",
];

#[derive(Debug, Clone)]
pub struct ClaudeConfig {
    /// Path or name of the `claude` binary.
    pub binary: PathBuf,
    /// Extra flags appended to every invocation (e.g. `--add-dir`). Never put `--bare` here.
    pub default_args: Vec<String>,
    /// Pass `--include-partial-messages` (token-level `AssistantText` deltas).
    pub partial_messages: bool,
    /// The `orochi` binary: runs `mcp-approve` (MCP server) and `snapshot` (hooks).
    pub orochi_binary: PathBuf,
    /// Daemon base URL handed to `orochi mcp-approve --daemon`.
    pub daemon_url: String,
    /// Absolute paths (gitignore-style patterns, e.g. `/home/me/.config/orochi/**`) the agent's
    /// Read/Edit tools are denied: session token files, the database and config. Not a sandbox
    /// (Bash runs as the same user), but it keeps the agent from stumbling onto credentials.
    pub protected_paths: Vec<String>,
    /// Directory for generated per-session files (MCP config, appended system prompt, the
    /// default agent token file).
    pub runtime_dir: PathBuf,
    /// How long `shutdown` waits for a clean exit before killing the process group.
    pub shutdown_timeout: Duration,
    /// Claude config dir used to find the session transcript for the effort lookup (default
    /// `$CLAUDE_CONFIG_DIR` / the session env, else `~/.claude`). Tests inject a temp dir.
    pub claude_config_dir: Option<PathBuf>,
    /// Mark each session's workspace trusted in Claude's global config before launching (see
    /// [`trust`]). Off by default so tests never touch the real `~/.claude.json`.
    pub trust_workspaces: bool,
}

impl ClaudeConfig {
    pub fn new(orochi_binary: impl Into<PathBuf>, daemon_url: impl Into<String>) -> Self {
        Self {
            binary: "claude".into(),
            default_args: Vec::new(),
            partial_messages: true,
            orochi_binary: orochi_binary.into(),
            daemon_url: daemon_url.into(),
            protected_paths: Vec::new(),
            runtime_dir: std::env::temp_dir().join("orochi-harness"),
            shutdown_timeout: Duration::from_secs(5),
            claude_config_dir: None,
            trust_workspaces: false,
        }
    }

    /// Where a session's appended system prompt is written (`--append-system-prompt-file`):
    /// `<runtime_dir>/<session id>.system-prompt.md`. Passing a file instead of the text keeps
    /// the `ps` line short. Written with mode 0600 at each launch, removed when the session ends.
    pub fn system_prompt_path(&self, session_id: &str) -> PathBuf {
        self.runtime_dir
            .join(format!("{session_id}.system-prompt.md"))
    }

    /// The session's agent token file: `spec.token_file`, else `<runtime_dir>/<id>.token`.
    pub fn token_file(&self, spec: &SessionSpec) -> PathBuf {
        spec.token_file.clone().unwrap_or_else(|| {
            self.runtime_dir
                .join(format!("{}.token", spec.session_id.as_str()))
        })
    }
}

/// Write `spec.append_system_prompt` to its private file (see
/// [`ClaudeConfig::system_prompt_path`]); `None` when the spec has none (a stale file from an
/// earlier launch is removed then).
pub async fn write_system_prompt(
    cfg: &ClaudeConfig,
    spec: &SessionSpec,
) -> Result<Option<PathBuf>> {
    let path = cfg.system_prompt_path(spec.session_id.as_str());
    match &spec.append_system_prompt {
        Some(text) => {
            tokio::fs::create_dir_all(&cfg.runtime_dir).await?;
            write_private(&path, text.as_bytes()).await?;
            Ok(Some(path))
        }
        None => {
            remove_system_prompt(&path).await;
            Ok(None)
        }
    }
}

/// Remove a session's system prompt file; a missing file is fine.
pub async fn remove_system_prompt(path: &std::path::Path) {
    match tokio::fs::remove_file(path).await {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "removing system prompt file failed")
        }
    }
}

#[derive(Debug, Clone)]
pub struct ClaudeAdapter {
    cfg: ClaudeConfig,
}

impl ClaudeAdapter {
    pub fn new(cfg: ClaudeConfig) -> Self {
        Self { cfg }
    }

    pub fn config(&self) -> &ClaudeConfig {
        &self.cfg
    }

    /// Run `claude --version` and return the raw trimmed output (`2.1.312 (Claude Code)`).
    pub async fn version(&self) -> Result<String> {
        claude_version(&self.cfg.binary).await
    }

    /// Fail unless the installed `claude` is at least [`MIN_CLAUDE_VERSION`].
    pub async fn check_version(&self) -> Result<(u32, u32, u32)> {
        let raw = self.version().await?;
        let v = parse_version(&raw)
            .ok_or_else(|| HarnessError::Version(format!("cannot parse `{raw}`")))?;
        if v < MIN_CLAUDE_VERSION {
            return Err(HarnessError::Version(format!(
                "claude {raw} is older than {}.{}.{}",
                MIN_CLAUDE_VERSION.0, MIN_CLAUDE_VERSION.1, MIN_CLAUDE_VERSION.2
            )));
        }
        Ok(v)
    }

    /// Build the full argument list (without the binary). Public for tests/diagnostics.
    pub fn build_args(
        &self,
        spec: &SessionSpec,
        resume: Option<&str>,
        mcp_config: &std::path::Path,
    ) -> Vec<String> {
        let mut a: Vec<String> = [
            "-p",
            "--verbose",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
        ]
        .map(String::from)
        .to_vec();
        if self.cfg.partial_messages {
            a.push("--include-partial-messages".into());
        }
        a.extend(["--permission-mode".into(), spec.permission_mode.clone()]);
        a.extend(["--permission-prompt-tool".into(), APPROVE_TOOL.into()]);
        a.extend(["--mcp-config".into(), mcp_config.display().to_string()]);
        a.extend(["--allowedTools".into(), allowed_tools()]);
        for d in &spec.add_dirs {
            a.extend(["--add-dir".into(), d.display().to_string()]);
        }
        if let Some(id) = resume {
            a.extend(["--resume".into(), id.into()]);
            if spec.fork_session {
                a.push("--fork-session".into());
                if let Some(at) = &spec.resume_at {
                    a.extend(["--resume-session-at".into(), at.clone()]);
                }
            }
        }
        if let Some(n) = &spec.name {
            a.extend(["--name".into(), n.clone()]);
        }
        if let Some(m) = &spec.model {
            a.extend(["--model".into(), m.clone()]);
        }
        if let Some(e) = &spec.effort {
            a.extend(["--effort".into(), e.clone()]);
        }
        if spec.append_system_prompt.is_some() {
            // The text is written to this file at launch (`write_system_prompt`).
            let path = self.cfg.system_prompt_path(spec.session_id.as_str());
            a.extend([
                "--append-system-prompt-file".into(),
                path.display().to_string(),
            ]);
        }
        if spec.untrusted_workspace {
            a.extend(crate::types::UNTRUSTED_WORKSPACE_ARGS.map(String::from));
        }
        a.extend(["--settings".into(), self.hooks_settings(spec).to_string()]);
        a.extend(self.cfg.default_args.iter().cloned());
        a
    }

    /// MCP config registering the `orochi` stdio server (`orochi mcp-approve ...`). Its calls
    /// wait on me (a permission, an `AskUserQuestion`) or on CI for as long as that takes, so
    /// Claude's MCP tool idle timeout (30 min by default) is raised for it alone; the server
    /// also sends progress while it waits.
    pub fn mcp_config_json(&self, spec: &SessionSpec) -> Value {
        json!({"mcpServers": {"orochi": {
            "type": "stdio",
            "timeout": MCP_TIMEOUT_MS,
            "command": self.cfg.orochi_binary.display().to_string(),
            "args": [
                "mcp-approve",
                "--session", spec.session_id.as_str(),
                "--daemon", self.cfg.daemon_url,
                "--token-file", self.cfg.token_file(spec).display().to_string(),
            ],
        }}})
    }

    /// `--settings` JSON installing Stop/PostToolUse hooks that call `orochi snapshot --task <id>`.
    pub fn hooks_settings(&self, spec: &SessionSpec) -> Value {
        let cmd = snapshot_command(&self.cfg, spec);
        let hook = json!([{"type": "command", "command": cmd}]);
        // WorktreeCreate / WorktreeRemove live in each clone's `.claude/settings.local.json`
        // (installed by the daemon), so a plain `claude` run there uses the pool too.
        // PreToolUse: `orochi hook-pre-tool-use` refuses new subagents / background jobs while
        // the daemon is draining for a restart (fails open). Not installed for tmux sessions:
        // they survive restarts.
        let pre = json!([{"type": "command", "timeout": 5, "command": format!(
            "{} hook-pre-tool-use --session {} --daemon {} --token-file {}",
            shell_quote(&self.cfg.orochi_binary.display().to_string()),
            shell_quote(spec.session_id.as_str()),
            shell_quote(&self.cfg.daemon_url),
            shell_quote(&self.cfg.token_file(spec).display().to_string()),
        )}]);
        json!({
            "hooks": {
                "Stop": [{"hooks": hook}],
                "PostToolUse": [{"matcher": "*", "hooks": hook}],
                "PreToolUse": [{"matcher": "Task|Agent|Bash", "hooks": pre}],
            },
            "permissions": {"deny": deny_rules(&self.cfg, spec)},
        })
    }

    async fn launch(
        &self,
        spec: SessionSpec,
        resume: Option<&str>,
    ) -> Result<Box<dyn HarnessSession>> {
        tokio::fs::create_dir_all(&self.cfg.runtime_dir).await?;
        let mcp_path = self
            .cfg
            .runtime_dir
            .join(format!("{}.mcp.json", spec.session_id));
        write_private(
            &mcp_path,
            &serde_json::to_vec_pretty(&self.mcp_config_json(&spec))?,
        )
        .await?;
        let system_prompt = write_system_prompt(&self.cfg, &spec).await?;
        // An untrusted checkout loads no project settings, so trust would only matter to the
        // code in it; leave it unaccepted.
        if self.cfg.trust_workspaces && !spec.untrusted_workspace {
            let mut env: Vec<(String, String)> =
                spec.base_env.as_deref().cloned().unwrap_or_default();
            env.extend(spec.env.iter().cloned());
            trust::trust_workspace(spec.cwd.clone(), env).await;
        }

        let args = self.build_args(&spec, resume, &mcp_path);
        let mut cmd = crate::types::prefixed_command(&spec.launch_prefix, &self.cfg.binary);
        // Start from the user's login-shell environment when the daemon resolved one.
        let remove = match &spec.base_env {
            Some(base) => {
                cmd.env_clear();
                cmd.envs(base.iter().map(|(k, v)| (k, v)));
                crate::hostenv::host_vars_to_remove(base.iter().cloned())
            }
            None => crate::hostenv::current_host_vars_to_remove(),
        };
        // Drop a Claude host's session vars (see `hostenv`); explicit spec.env wins.
        for k in remove {
            cmd.env_remove(k);
        }
        cmd.args(&args)
            .current_dir(&spec.cwd)
            .envs(spec.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .process_group(0);
        let mut child = cmd.spawn().map_err(|source| HarnessError::Spawn {
            binary: self.cfg.binary.display().to_string(),
            source,
        })?;
        let pid = child.id();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        tracing::info!(?pid, cwd = %spec.cwd.display(), resume = ?resume, "spawned claude");

        let harness_id = Arc::new(OnceLock::new());
        // A fork gets a new id, reported by its `init`.
        if let Some(id) = resume.filter(|_| !spec.fork_session) {
            let _ = harness_id.set(id.to_string());
        }
        let stderr_tail = Arc::new(Mutex::new(VecDeque::<String>::new()));
        let shutting_down = Arc::new(AtomicBool::new(false));
        let stop_unsupported = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::unbounded_channel();

        if let Some(err) = stderr {
            let tail = stderr_tail.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(err).lines();
                while let Ok(Some(l)) = lines.next_line().await {
                    tracing::warn!(target: "claude_stderr", "{l}");
                    if let Ok(mut t) = tail.lock() {
                        if t.len() >= 20 {
                            t.pop_front();
                        }
                        t.push_back(l);
                    }
                }
            });
        }

        let config_dir = self
            .cfg
            .claude_config_dir
            .clone()
            .unwrap_or_else(|| crate::tmux::transcript::claude_config_dir(&spec.env));
        let cost_baseline = match resume {
            Some(id) => resumed_cost_baseline(&config_dir, &spec.cwd, id).await,
            None => 0.0,
        };
        let monitor = tokio::spawn(monitor(
            child,
            stdout,
            StreamParser::new(self.cfg.partial_messages)
                .with_cost_baseline(cost_baseline)
                .with_stop_unsupported_flag(stop_unsupported.clone()),
            tx,
            harness_id.clone(),
            stderr_tail,
            shutting_down.clone(),
            system_prompt,
            EffortLookup {
                config_dir,
                cwd: spec.cwd.clone(),
            },
        ));

        let mut session = ClaudeSession {
            stdin,
            pid,
            harness_id,
            rx: Some(rx),
            monitor: Some(monitor),
            shutting_down,
            next_request: AtomicU64::new(1),
            stop_unsupported,
            shutdown_timeout: self.cfg.shutdown_timeout,
        };
        if let Some(p) = spec.initial_prompt {
            session
                .send(UserMessage::text(p).with_attachments(spec.initial_attachments))
                .await?;
        }
        Ok(Box::new(session))
    }
}

/// The cumulative cost a `--resume`d claude process starts from: the last
/// `cost-state.totalCostUSD` in the session transcript (0 when there is none).
async fn resumed_cost_baseline(
    config_dir: &std::path::Path,
    cwd: &std::path::Path,
    claude_id: &str,
) -> f64 {
    use crate::tmux::transcript;
    let mut path = transcript::transcript_path(config_dir, cwd, claude_id);
    if !path.is_file() {
        match transcript::find_transcript(config_dir, claude_id) {
            Some(p) => path = p,
            None => return 0.0,
        }
    }
    match tokio::fs::read_to_string(&path).await {
        Ok(text) => {
            let c = transcript::last_cost(&text);
            tracing::debug!(cost = c, path = %path.display(), "resume cost baseline");
            c
        }
        Err(_) => 0.0,
    }
}

#[async_trait]
impl Harness for ClaudeAdapter {
    fn capabilities(&self) -> HarnessCapabilities {
        HarnessCapabilities::claude()
    }

    async fn start(&self, spec: SessionSpec) -> Result<Box<dyn HarnessSession>> {
        self.launch(spec, None).await
    }

    async fn resume(&self, spec: SessionSpec, harness_id: &str) -> Result<Box<dyn HarnessSession>> {
        self.launch(spec, Some(harness_id)).await
    }
}

/// `claude --version`, trimmed.
pub async fn claude_version(binary: &std::path::Path) -> Result<String> {
    let out = Command::new(binary)
        .arg("--version")
        .output()
        .await
        .map_err(|source| HarnessError::Spawn {
            binary: binary.display().to_string(),
            source,
        })?;
    if !out.status.success() {
        return Err(HarnessError::Other(format!(
            "`claude --version` failed: {}",
            out.status
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Where to find the session transcript for the effort lookup.
#[derive(Clone)]
struct EffortLookup {
    config_dir: PathBuf,
    cwd: PathBuf,
}

#[allow(clippy::too_many_arguments)]
async fn monitor(
    mut child: Child,
    stdout: Option<tokio::process::ChildStdout>,
    mut parser: StreamParser,
    tx: mpsc::UnboundedSender<HarnessEvent>,
    harness_id: Arc<OnceLock<String>>,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    shutting_down: Arc<AtomicBool>,
    system_prompt: Option<PathBuf>,
    effort: EffortLookup,
) {
    let mut effort_done = false;
    if let Some(out) = stdout {
        let mut lines = BufReader::new(out).lines();
        loop {
            match lines.next_line().await {
                Ok(Some(line)) => {
                    for ev in parser.parse_line(&line) {
                        if let HarnessEvent::Init { harness_id: id, .. } = &ev {
                            let _ = harness_id.set(id.clone());
                        }
                        // The stream carries no effort level; claude's own session transcript
                        // does. Look once per process, after the first turn is on disk.
                        if !effort_done && matches!(ev, HarnessEvent::TurnEnd { .. }) {
                            effort_done = true;
                            if let Some(id) = harness_id.get().cloned() {
                                let (tx, lookup) = (tx.clone(), effort.clone());
                                tokio::task::spawn_blocking(move || {
                                    if let Some(level) = crate::tmux::transcript::read_effort(
                                        &lookup.config_dir,
                                        &lookup.cwd,
                                        &id,
                                    ) {
                                        let _ = tx.send(HarnessEvent::Effort { level });
                                    }
                                });
                            }
                        }
                        let _ = tx.send(ev);
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    tracing::warn!(error = %e, "reading claude stdout failed");
                    break;
                }
            }
        }
    }
    let status = child.wait().await.ok();
    // Claude read its system prompt file at startup; the next launch writes a fresh one.
    if let Some(p) = &system_prompt {
        remove_system_prompt(p).await;
    }
    let code = status.and_then(|s| s.code());
    let ok = status.map(|s| s.success()).unwrap_or(false);
    if !ok && !parser.error_seen() && !shutting_down.load(Ordering::SeqCst) {
        let tail = stderr_tail
            .lock()
            .map(|t| t.iter().cloned().collect::<Vec<_>>().join("\n"))
            .unwrap_or_default();
        let _ = tx.send(HarnessEvent::Error {
            message: crate::exit_message("claude", status, &tail),
        });
    }
    let _ = tx.send(HarnessEvent::Exited { code });
}

struct ClaudeSession {
    stdin: Option<ChildStdin>,
    pid: Option<u32>,
    harness_id: Arc<OnceLock<String>>,
    rx: Option<mpsc::UnboundedReceiver<HarnessEvent>>,
    monitor: Option<JoinHandle<()>>,
    shutting_down: Arc<AtomicBool>,
    next_request: AtomicU64,
    /// claude answered `stop_task` with an unsupported-subtype error (see the parser).
    stop_unsupported: Arc<AtomicBool>,
    shutdown_timeout: Duration,
}

impl ClaudeSession {
    async fn write_line(&mut self, v: &Value) -> Result<()> {
        let stdin = self.stdin.as_mut().ok_or(HarnessError::NotRunning)?;
        let mut line = serde_json::to_vec(v)?;
        line.push(b'\n');
        stdin
            .write_all(&line)
            .await
            .map_err(|_| HarnessError::NotRunning)?;
        stdin.flush().await.map_err(|_| HarnessError::NotRunning)
    }

    async fn signal_group(&self, sig: &str) {
        if let Some(pid) = self.pid {
            // The child leads its own process group (pgid == pid); `--` + negative pid targets the group.
            let _ = Command::new("kill")
                .args(["-s", sig, "--", &format!("-{pid}")])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;
        }
    }
}

#[async_trait]
impl HarnessSession for ClaudeSession {
    fn harness_id(&self) -> Option<&str> {
        self.harness_id.get().map(String::as_str)
    }

    fn pid(&self) -> Option<u32> {
        self.pid
    }

    async fn send(&mut self, msg: UserMessage) -> Result<()> {
        let content = user_content(&msg).await?;
        self.write_line(&json!({"type": "user", "message": {"role": "user", "content": content}}))
            .await
    }

    async fn interrupt(&mut self) -> Result<()> {
        let id = self.next_request.fetch_add(1, Ordering::SeqCst);
        let req = json!({
            "type": "control_request",
            "request_id": format!("orochi_int_{id}"),
            "request": {"subtype": "interrupt"},
        });
        if self.write_line(&req).await.is_err() {
            tracing::warn!("interrupt control_request failed; falling back to SIGINT");
            self.signal_group("INT").await;
        }
        Ok(())
    }

    async fn stop_task(&mut self, task_id: &str) -> Result<()> {
        if self.stop_unsupported.load(Ordering::SeqCst) {
            return Err(HarnessError::Unsupported(
                "this claude version does not support stop_task".into(),
            ));
        }
        let id = self.next_request.fetch_add(1, Ordering::SeqCst);
        self.write_line(&json!({
            "type": "control_request",
            "request_id": format!("orochi_stop_{id}"),
            "request": {"subtype": "stop_task", "task_id": task_id},
        }))
        .await
    }

    async fn background(&mut self, tool_use_id: Option<&str>) -> Result<()> {
        let id = self.next_request.fetch_add(1, Ordering::SeqCst);
        let mut request = json!({"subtype": "background_tasks"});
        if let Some(t) = tool_use_id {
            request["tool_use_id"] = json!(t);
        }
        self.write_line(&json!({
            "type": "control_request",
            "request_id": format!("orochi_bg_{id}"),
            "request": request,
        }))
        .await
    }

    fn events(&mut self) -> BoxStream<'static, HarnessEvent> {
        match self.rx.take() {
            Some(rx) => {
                futures::stream::unfold(
                    rx,
                    |mut rx| async move { rx.recv().await.map(|e| (e, rx)) },
                )
                .boxed()
            }
            None => futures::stream::empty().boxed(),
        }
    }

    async fn shutdown(&mut self) -> Result<()> {
        self.shutting_down.store(true, Ordering::SeqCst);
        drop(self.stdin.take());
        if let Some(mut h) = self.monitor.take() {
            if tokio::time::timeout(self.shutdown_timeout, &mut h)
                .await
                .is_err()
            {
                tracing::warn!("claude did not exit after stdin close; killing process group");
                self.signal_group("TERM").await;
                if tokio::time::timeout(Duration::from_secs(2), &mut h)
                    .await
                    .is_err()
                {
                    self.signal_group("KILL").await;
                    let _ = h.await;
                }
            }
        }
        Ok(())
    }
}

impl Drop for ClaudeSession {
    fn drop(&mut self) {
        // kill_on_drop covers the child; best-effort cleanup of grandchildren (MCP server, tools).
        if self.monitor.as_ref().is_some_and(|h| !h.is_finished()) {
            if let Some(pid) = self.pid {
                let _ = std::process::Command::new("kill")
                    .args(["-s", "TERM", "--", &format!("-{pid}")])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        }
    }
}

/// Claude Code's worktree tools. Pre-allowed: entering a worktree goes through the
/// `WorktreeCreate` hook (`orochi hook-worktree`, in the clone's settings), which the daemon
/// controls.
pub const WORKTREE_TOOLS: [&str; 2] = ["EnterWorktree", "ExitWorktree"];

/// `--allowedTools` value shared by both harnesses.
pub(crate) fn allowed_tools() -> String {
    PREALLOWED_TOOLS
        .iter()
        .chain(WORKTREE_TOOLS.iter())
        .copied()
        .collect::<Vec<_>>()
        .join(",")
}

/// `orochi snapshot --task <id> --token-file <session token>` (the hook gets its token
/// explicitly; sessions carry no token path in their environment).
pub(crate) fn snapshot_command(cfg: &ClaudeConfig, spec: &SessionSpec) -> String {
    format!(
        "{} snapshot --task {} --token-file {}",
        shell_quote(&cfg.orochi_binary.display().to_string()),
        shell_quote(spec.task_id.as_str()),
        shell_quote(&cfg.token_file(spec).display().to_string()),
    )
}

/// `permissions.deny` entries for [`ClaudeConfig::protected_paths`] (read and write) and the
/// session's [`SessionSpec::edit_protected_paths`] (write only). Claude Code writes an absolute
/// path as `//abs/path`; `Edit` also covers `Write`.
pub(crate) fn deny_rules(cfg: &ClaudeConfig, spec: &SessionSpec) -> Vec<String> {
    let rw = cfg
        .protected_paths
        .iter()
        .filter(|p| p.starts_with('/'))
        .flat_map(|p| [format!("Read(/{p})"), format!("Edit(/{p})")]);
    let edit = spec
        .edit_protected_paths
        .iter()
        .filter(|p| p.starts_with('/'))
        .map(|p| format!("Edit(/{p})"));
    rw.chain(edit).collect()
}

pub(crate) fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-:=@".contains(c))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

pub(crate) async fn write_private(path: &std::path::Path, bytes: &[u8]) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let path = path.to_owned();
    let bytes = bytes.to_vec();
    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(&bytes)
    })
    .await
    .map_err(|e| HarnessError::Other(e.to_string()))??;
    Ok(())
}

/// `message.content` of a stream-json user message: the plain text, or (with inline images)
/// an array of base64 image blocks followed by the text block. Other files (PDFs, text, ...)
/// are referenced by `[attached file: <path>]` lines appended to the text; the agent reads
/// them with its own tools (the attachment dir is an `--add-dir`).
pub(crate) async fn user_content(msg: &UserMessage) -> Result<Value> {
    let text = msg.text_with_paths_of(
        msg.attachments
            .iter()
            .filter(|a| !crate::is_inline_image(&a.media_type)),
    );
    let images: Vec<_> = msg
        .attachments
        .iter()
        .filter(|a| crate::is_inline_image(&a.media_type))
        .collect();
    if images.is_empty() {
        return Ok(Value::String(text));
    }
    let mut blocks = Vec::with_capacity(images.len() + 1);
    for a in images {
        let bytes = tokio::fs::read(&a.path).await?;
        blocks.push(image_block(&a.media_type, &bytes));
    }
    if !text.trim().is_empty() {
        blocks.push(json!({"type": "text", "text": text}));
    }
    Ok(Value::Array(blocks))
}

pub(crate) fn image_block(media_type: &str, bytes: &[u8]) -> Value {
    use base64::Engine;
    json!({"type": "image", "source": {
        "type": "base64",
        "media_type": media_type,
        "data": base64::engine::general_purpose::STANDARD.encode(bytes),
    }})
}

#[cfg(test)]
mod cost_baseline_tests {
    use super::*;

    #[tokio::test]
    async fn baseline_is_the_last_cost_state_of_the_transcript() {
        let cfg = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        assert_eq!(
            resumed_cost_baseline(cfg.path(), cwd.path(), "s1").await,
            0.0
        );
        let path = crate::tmux::transcript::transcript_path(cfg.path(), cwd.path(), "s1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            "{\"type\":\"cost-state\",\"totalCostUSD\":0.5}\n{\"type\":\"user\"}\n{\"type\":\"cost-state\",\"totalCostUSD\":1.25}\n{\"type\":\"last-prompt\"}\n",
        )
        .unwrap();
        assert_eq!(
            resumed_cost_baseline(cfg.path(), cwd.path(), "s1").await,
            1.25
        );
        // Found by id when the slug does not match (moved / hashed project dir).
        let other = tempfile::tempdir().unwrap();
        assert_eq!(
            resumed_cost_baseline(cfg.path(), other.path(), "s1").await,
            1.25
        );
    }
}

#[cfg(test)]
mod attachment_tests {
    use super::*;
    use crate::Attachment;

    #[tokio::test]
    async fn content_is_a_string_without_attachments() {
        let c = user_content(&UserMessage::text("hi")).await.unwrap();
        assert_eq!(c, json!("hi"));
    }

    #[tokio::test]
    async fn content_is_images_then_text_with_attachments() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a");
        std::fs::write(&p, [1u8, 2, 3]).unwrap();
        let msg = UserMessage::text("look").with_attachments(vec![Attachment {
            media_type: "image/png".into(),
            path: p,
        }]);
        let c = user_content(&msg).await.unwrap();
        assert_eq!(
            c,
            json!([
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AQID"}},
                {"type": "text", "text": "look"}
            ])
        );
    }
    #[tokio::test]
    async fn other_files_are_referenced_by_path() {
        let dir = tempfile::tempdir().unwrap();
        let img = dir.path().join("a.png");
        std::fs::write(&img, [1u8, 2, 3]).unwrap();
        let pdf = std::path::PathBuf::from("/att/01J/spec.pdf");
        let only_pdf = UserMessage::text("read this").with_attachments(vec![Attachment {
            media_type: "application/pdf".into(),
            path: pdf.clone(),
        }]);
        assert_eq!(
            user_content(&only_pdf).await.unwrap(),
            json!("read this\n[attached file: /att/01J/spec.pdf (application/pdf)]")
        );
        let mixed = UserMessage::text("").with_attachments(vec![
            Attachment {
                media_type: "application/pdf".into(),
                path: pdf,
            },
            Attachment {
                media_type: "image/png".into(),
                path: img,
            },
        ]);
        assert_eq!(
            user_content(&mixed).await.unwrap(),
            json!([
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AQID"}},
                {"type": "text", "text": "[attached file: /att/01J/spec.pdf (application/pdf)]"}
            ])
        );
    }
}
