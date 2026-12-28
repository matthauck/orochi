//! `claude-tmux`: interactive `claude` (no `-p`) in a detached tmux session per orochi session.
//!
//! Events come from tailing the session's transcript JSONL ([`transcript`]); input goes in with
//! `tmux send-keys` / `paste-buffer`. A human can `tmux attach` to the same pane. Limitations
//! are listed in PROTOCOL.md ("Interactive tmux adapter").

pub mod transcript;

use crate::claude::{allowed_tools, parse_version, MIN_CLAUDE_VERSION};
use crate::claude::{
    claude_version, deny_rules, shell_quote, snapshot_command, write_private, ClaudeAdapter,
    ClaudeConfig,
};
use crate::types::*;
use async_trait::async_trait;
use futures::stream::BoxStream;
use futures::StreamExt;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use transcript::TranscriptParser;

/// Harness name stored in `sessions.harness` / accepted in config.
pub const HARNESS_NAME: &str = "claude-tmux";

/// Prefix of the tmux session name (`orochi-<orochi session id>`).
pub const SESSION_PREFIX: &str = "orochi-";

/// Where a human attaches: the tmux session name and (optional) server socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachTarget {
    pub target: String,
    pub socket: Option<String>,
}

impl AttachTarget {
    pub fn new(session_id: &str, socket: Option<&str>) -> Self {
        Self {
            target: session_name(session_id),
            socket: socket.map(str::to_string),
        }
    }

    fn base(&self, tmux: &str) -> Vec<String> {
        let mut a = vec![tmux.to_string()];
        if let Some(s) = &self.socket {
            a.extend(["-L".into(), s.clone()]);
        }
        a
    }

    /// argv for `tmux attach-session -t <target>`.
    pub fn attach_argv(&self, tmux: &str) -> Vec<String> {
        let mut a = self.base(tmux);
        a.extend(["attach-session".into(), "-t".into(), self.target.clone()]);
        a
    }

    /// argv for `tmux switch-client -t <target>` (when already inside tmux).
    pub fn switch_argv(&self, tmux: &str) -> Vec<String> {
        let mut a = self.base(tmux);
        a.extend(["switch-client".into(), "-t".into(), self.target.clone()]);
        a
    }

    /// Shell-quoted `tmux attach-session -t ...` for display.
    pub fn command(&self, tmux: &str) -> String {
        self.attach_argv(tmux)
            .iter()
            .map(|s| shell_quote(s))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Pane command wrapper: load the env file ($0), delete it, run the rest.
const ENV_WRAPPER: &str = ". \"$0\"; rm -f \"$0\"; exec \"$@\"";

fn sh_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// tmux session name for an orochi session.
pub fn session_name(orochi_session_id: &str) -> String {
    format!("{SESSION_PREFIX}{orochi_session_id}")
}

/// Is the tmux session for `orochi_session_id` running right now?
pub async fn session_alive(tmux_bin: &Path, socket: Option<&str>, orochi_session_id: &str) -> bool {
    let t = Tmux {
        bin: tmux_bin.to_path_buf(),
        socket: socket.map(str::to_string),
    };
    t.has_session(&session_name(orochi_session_id)).await
}

/// The tmux session option marking a pane launched for an untrusted checkout.
const UNTRUSTED_OPTION: &str = "@orochi_untrusted";

/// How a message reaches the input box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendPlan {
    /// `send-keys -l -- <text>` then Enter.
    Literal(String),
    /// `load-buffer` + `paste-buffer -p` (bracketed paste) then Enter.
    Paste(String),
}

/// Pick the safe way to type `text`: short single-line text goes through `send-keys -l`;
/// anything with newlines/control characters, or ending in `;` (tmux reads a trailing `;` as a
/// command separator), is pasted instead.
pub fn plan_send(text: &str) -> SendPlan {
    let t = text.replace("\r\n", "\n").replace('\r', "\n");
    let t = t.trim_end_matches('\n').to_string();
    let simple = !t.is_empty()
        && t.chars().count() <= 400
        && !t.ends_with(';')
        && !t.chars().any(|c| c.is_control());
    if simple {
        SendPlan::Literal(t)
    } else {
        SendPlan::Paste(t)
    }
}

#[derive(Debug, Clone)]
pub struct TmuxClaudeConfig {
    /// Shared with the headless adapter: `claude` binary, `orochi` binary, daemon URL, token file,
    /// runtime dir, `default_args`, `shutdown_timeout`. (`partial_messages` is unused.)
    pub claude: ClaudeConfig,
    pub tmux_bin: PathBuf,
    /// `tmux -L <name>`: a dedicated server (tests); `None` = the default server.
    pub socket: Option<String>,
    pub width: u16,
    pub height: u16,
    /// How long `send` waits for the prompt (and answers the folder-trust dialog).
    pub ready_timeout: Duration,
    /// Transcript poll interval.
    pub poll_interval: Duration,
    /// Claude config dir override (default `$CLAUDE_CONFIG_DIR` or `~/.claude`).
    pub claude_config_dir: Option<PathBuf>,
}

impl TmuxClaudeConfig {
    pub fn new(claude: ClaudeConfig) -> Self {
        Self {
            claude,
            tmux_bin: "tmux".into(),
            socket: None,
            width: 200,
            height: 50,
            ready_timeout: Duration::from_secs(30),
            poll_interval: Duration::from_millis(150),
            claude_config_dir: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TmuxClaudeAdapter {
    cfg: TmuxClaudeConfig,
}

impl TmuxClaudeAdapter {
    pub fn new(cfg: TmuxClaudeConfig) -> Self {
        Self { cfg }
    }

    pub fn config(&self) -> &TmuxClaudeConfig {
        &self.cfg
    }

    /// `tmux -V`, e.g. `tmux 3.7c`; a clear error when tmux is not installed.
    pub async fn check_tmux(&self) -> Result<String> {
        check_tmux(&self.cfg.tmux_bin).await
    }

    /// Attach info for an orochi session id.
    pub fn attach_target(&self, orochi_session_id: &str) -> AttachTarget {
        AttachTarget::new(orochi_session_id, self.cfg.socket.as_deref())
    }

    /// Interactive `claude` argv (without the binary). `claude_session_id` is passed as
    /// `--session-id` on a fresh start, or `--resume` when `resume`.
    ///
    /// `--permission-prompt-tool` is deliberately absent: interactive `claude` ignores it (the
    /// dialog is shown instead). Permissions are routed by a `PermissionRequest` hook in
    /// `--settings` ([`Self::hooks_settings`]).
    pub fn build_args(
        &self,
        spec: &SessionSpec,
        claude_session_id: &str,
        resume: bool,
        mcp_config: &Path,
    ) -> Vec<String> {
        let mut a: Vec<String> = Vec::new();
        if resume {
            a.extend(["--resume".into(), claude_session_id.into()]);
        } else {
            a.extend(["--session-id".into(), claude_session_id.into()]);
        }
        a.extend(["--permission-mode".into(), spec.permission_mode.clone()]);
        a.extend(["--mcp-config".into(), mcp_config.display().to_string()]);
        a.extend(["--allowedTools".into(), allowed_tools()]);
        for d in &spec.add_dirs {
            a.extend(["--add-dir".into(), d.display().to_string()]);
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
            // Written at launch (`write_system_prompt`); the text would make `ps` lines huge.
            let path = self.cfg.claude.system_prompt_path(spec.session_id.as_str());
            a.extend([
                "--append-system-prompt-file".into(),
                path.display().to_string(),
            ]);
        }
        if spec.untrusted_workspace {
            a.extend(crate::types::UNTRUSTED_WORKSPACE_ARGS.map(String::from));
        }
        a.extend(["--settings".into(), self.hooks_settings(spec).to_string()]);
        a.extend(self.cfg.claude.default_args.iter().cloned());
        a
    }

    /// `--settings` JSON: Stop/PostToolUse call `orochi snapshot --task <id>` (as headless), and
    /// `PermissionRequest` calls `orochi hook-permission` which long-polls the daemon.
    pub fn hooks_settings(&self, spec: &SessionSpec) -> Value {
        let c = &self.cfg.claude;
        let orochi = shell_quote(&c.orochi_binary.display().to_string());
        let snap = json!([{"type": "command", "command": snapshot_command(c, spec)}]);
        let perm = json!([{"type": "command", "timeout": 86_400, "command": format!(
            "{orochi} hook-permission --session {} --daemon {} --token-file {}",
            shell_quote(spec.session_id.as_str()),
            shell_quote(&c.daemon_url),
            shell_quote(&c.token_file(spec).display().to_string()),
        )}]);
        // WorktreeCreate / WorktreeRemove live in each clone's `.claude/settings.local.json`
        // (installed by the daemon), so a plain `claude` run there uses the pool too.
        json!({
            "hooks": {
                "Stop": [{"hooks": snap}],
                "PostToolUse": [{"matcher": "*", "hooks": snap}],
                "PermissionRequest": [{"hooks": perm}],
            },
            "permissions": {"deny": deny_rules(c, spec)},
        })
    }

    /// `tmux new-session ...` argv (without the tmux binary and `-L`). The session's
    /// environment is not in the argv (any local user can read it with `ps`): the pane
    /// command sources and deletes `env_file`, which holds [`Self::env_script`].
    pub fn new_session_args(
        &self,
        spec: &SessionSpec,
        name: &str,
        claude_args: &[String],
        env_file: &Path,
    ) -> Vec<String> {
        let remove = match &spec.base_env {
            Some(base) => crate::hostenv::host_vars_to_remove(base.iter().cloned()),
            None => crate::hostenv::current_host_vars_to_remove(),
        };
        self.new_session_args_with(spec, name, claude_args, &remove, env_file)
    }

    /// The environment the session's command runs with: the login-shell environment
    /// (if resolved), then orochi's own vars over it, minus `remove_env`.
    pub fn session_env(spec: &SessionSpec, remove_env: &[String]) -> Vec<(String, String)> {
        let mut env: Vec<(String, String)> = spec
            .base_env
            .iter()
            .flat_map(|b| b.iter())
            .filter(|(k, _)| !remove_env.contains(k) && !spec.env.iter().any(|(sk, _)| sk == k))
            .cloned()
            .collect();
        env.extend(spec.env.iter().cloned());
        if !env.iter().any(|(k, _)| k == "PATH") {
            if let Some(p) = std::env::var_os("PATH") {
                env.push(("PATH".into(), p.to_string_lossy().into_owned()));
            }
        }
        env
    }

    /// The `sh` script (one `export K='v'` per var) the pane command sources.
    pub fn env_script(env: &[(String, String)]) -> String {
        let mut out = String::new();
        for (k, v) in env {
            let valid = !k.is_empty()
                && !k.starts_with(|c: char| c.is_ascii_digit())
                && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if valid {
                out.push_str(&format!("export {k}={}\n", sh_single_quote(v)));
            }
        }
        out
    }

    /// [`Self::new_session_args`] with an explicit list of inherited vars to unset.
    pub fn new_session_args_with(
        &self,
        spec: &SessionSpec,
        name: &str,
        claude_args: &[String],
        remove_env: &[String],
        env_file: &Path,
    ) -> Vec<String> {
        let mut a: Vec<String> = vec![
            "new-session".into(),
            "-d".into(),
            "-s".into(),
            name.into(),
            "-x".into(),
            self.cfg.width.to_string(),
            "-y".into(),
            self.cfg.height.to_string(),
            "-c".into(),
            spec.cwd.display().to_string(),
        ];
        // Drop a Claude host's session vars (see `hostenv`) that the tmux server may
        // have inherited; vars set explicitly via `-e` above are not removed.
        let mut unset: Vec<String> = Vec::new();
        for k in remove_env {
            if !spec.env.iter().any(|(sk, _)| sk == k) {
                unset.extend(["-u".into(), k.clone()]);
            }
        }
        let prefix: Vec<String> = if unset.is_empty() {
            Vec::new()
        } else {
            std::iter::once("env".to_string()).chain(unset).collect()
        };
        let cmd = prefix
            .into_iter()
            .chain(spec.launch_prefix.iter().cloned())
            .chain(std::iter::once(
                self.cfg.claude.binary.display().to_string(),
            ))
            .chain(claude_args.iter().cloned())
            .map(|s| shell_quote(&s))
            .collect::<Vec<_>>()
            .join(" ");
        // `sh -c SCRIPT FILE cmd...`: $0 is the env file, "$@" the command.
        a.push(format!(
            "exec sh -c {} {} {cmd}",
            shell_quote(ENV_WRAPPER),
            shell_quote(&env_file.display().to_string())
        ));
        // Keep the pane (and claude's last words) around when claude dies with an error.
        a.extend([
            ";".into(),
            "set-option".into(),
            "-w".into(),
            "-t".into(),
            name.into(),
            "remain-on-exit".into(),
            "failed".into(),
        ]);
        if spec.untrusted_workspace {
            // Says what this pane was launched as, for a later reattach.
            a.extend([
                ";".into(),
                "set-option".into(),
                "-t".into(),
                name.into(),
                UNTRUSTED_OPTION.into(),
                "1".into(),
            ]);
        }
        a
    }

    async fn launch(
        &self,
        spec: SessionSpec,
        resume: Option<&str>,
    ) -> Result<Box<dyn HarnessSession>> {
        if spec.fork_session {
            // `--resume-session-at` only works in print mode.
            return Err(HarnessError::Unsupported(
                "claude-tmux sessions cannot be forked or rewound".into(),
            ));
        }
        let tmux = Tmux::new(&self.cfg);
        check_tmux(&self.cfg.tmux_bin).await?;
        let version = claude_version(&self.cfg.claude.binary).await?;
        match parse_version(&version) {
            Some(v) if v >= MIN_CLAUDE_VERSION => {}
            _ => {
                return Err(HarnessError::Version(format!(
                    "claude `{version}` is not supported"
                )))
            }
        }
        let name = session_name(spec.session_id.as_str());
        let claude_id = resume.map(str::to_string).unwrap_or_else(new_uuid);

        let mut existing = tmux.has_session(&name).await;
        if existing && resume.is_none() {
            return Err(HarnessError::Other(format!(
                "tmux session {name} already exists"
            )));
        }
        // A pane launched with the project's settings must not be reattached to once the
        // checkout is untrusted.
        if existing && spec.untrusted_workspace && !tmux.launched_untrusted(&name).await {
            tmux.kill_session(&name).await;
            existing = false;
        }
        let config_dir = self
            .cfg
            .claude_config_dir
            .clone()
            .unwrap_or_else(|| transcript::claude_config_dir(&spec.env));
        if !existing {
            tokio::fs::create_dir_all(&self.cfg.claude.runtime_dir).await?;
            let mcp_path = self
                .cfg
                .claude
                .runtime_dir
                .join(format!("{}.mcp.json", spec.session_id));
            let mcp = ClaudeAdapter::new(self.cfg.claude.clone()).mcp_config_json(&spec);
            write_private(&mcp_path, &serde_json::to_vec_pretty(&mcp)?).await?;
            crate::claude::write_system_prompt(&self.cfg.claude, &spec).await?;
            let args = self.build_args(&spec, &claude_id, resume.is_some(), &mcp_path);
            // The environment goes through a 0600 file the pane command sources and
            // deletes, never through argv (visible to every local user via `ps`).
            let env_file = self
                .cfg
                .claude
                .runtime_dir
                .join(format!("{}.env", spec.session_id));
            let remove = match &spec.base_env {
                Some(base) => crate::hostenv::host_vars_to_remove(base.iter().cloned()),
                None => crate::hostenv::current_host_vars_to_remove(),
            };
            let script = Self::env_script(&Self::session_env(&spec, &remove));
            write_private(&env_file, script.as_bytes()).await?;
            let ns = self.new_session_args_with(&spec, &name, &args, &remove, &env_file);
            let out = tmux.run(&ns).await;
            if !matches!(&out, Ok(o) if o.status.success()) {
                let _ = tokio::fs::remove_file(&env_file).await;
            }
            let out = out?;
            if !out.status.success() {
                return Err(HarnessError::Other(format!(
                    "tmux new-session failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
            tracing::info!(%name, cwd = %spec.cwd.display(), resume = ?resume, "started claude in tmux");
        } else {
            tracing::info!(%name, "reattaching to existing tmux session");
        }

        let (tx, rx) = mpsc::unbounded_channel();
        let _ = tx.send(HarnessEvent::Init {
            harness_id: claude_id.clone(),
            model: spec.model.clone(),
            tools: Vec::new(),
            // The interactive transcript has no init line: the daemon falls back to a scan.
            slash_commands: Vec::new(),
            skills: Vec::new(),
        });
        let shutting_down = Arc::new(AtomicBool::new(false));
        let tail = tokio::spawn(tail_transcript(
            Tail {
                tmux: tmux.clone(),
                name: name.clone(),
                path: transcript::transcript_path(&config_dir, &spec.cwd, &claude_id),
                config_dir,
                claude_id: claude_id.clone(),
                start_at_end: resume.is_some(),
                poll: self.cfg.poll_interval,
            },
            tx,
            shutting_down.clone(),
        ));
        let pid = tmux.pane_pid(&name).await;
        let mut session = TmuxSession {
            tmux,
            name,
            harness_id: claude_id,
            rx: Some(rx),
            tail: Some(tail),
            shutting_down,
            ready: false,
            ready_timeout: self.cfg.ready_timeout,
            shutdown_timeout: self.cfg.claude.shutdown_timeout,
            system_prompt: self.cfg.claude.system_prompt_path(spec.session_id.as_str()),
            pid,
        };
        if let Some(p) = spec.initial_prompt {
            session
                .send(UserMessage::text(p).with_attachments(spec.initial_attachments))
                .await?;
        }
        Ok(Box::new(session))
    }
}

#[async_trait]
impl Harness for TmuxClaudeAdapter {
    /// Interactive claude in tmux: no fork / rewind (`--resume-session-at` is print-mode only),
    /// no control channel (stop_task, background) and no sub-work or image input.
    fn capabilities(&self) -> HarnessCapabilities {
        HarnessCapabilities {
            rewind: false,
            fork: false,
            sub_work: false,
            stop_task: false,
            background: false,
            inline_images: false,
            rate_limits: false,
            ..HarnessCapabilities::claude()
        }
    }

    async fn start(&self, spec: SessionSpec) -> Result<Box<dyn HarnessSession>> {
        self.launch(spec, None).await
    }

    async fn resume(&self, spec: SessionSpec, harness_id: &str) -> Result<Box<dyn HarnessSession>> {
        self.launch(spec, Some(harness_id)).await
    }
}

/// `tmux -V`; the error says how to fix a missing install.
pub async fn check_tmux(bin: &Path) -> Result<String> {
    let out = Command::new(bin).arg("-V").output().await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            HarnessError::Other(format!(
                "tmux not found (`{}`): the claude-tmux harness needs tmux installed (e.g. `brew install tmux`) or `tmux_bin` set in the config",
                bin.display()
            ))
        } else {
            HarnessError::Spawn {
                binary: bin.display().to_string(),
                source: e,
            }
        }
    })?;
    if !out.status.success() {
        return Err(HarnessError::Other(format!(
            "`{} -V` failed: {}",
            bin.display(),
            out.status
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Random v4 UUID (claude's `--session-id` requires one).
pub fn new_uuid() -> String {
    let mut b = [0u8; 16];
    rand::fill(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

#[derive(Debug, Clone)]
struct Tmux {
    bin: PathBuf,
    socket: Option<String>,
}

impl Tmux {
    fn new(cfg: &TmuxClaudeConfig) -> Self {
        Self {
            bin: cfg.tmux_bin.clone(),
            socket: cfg.socket.clone(),
        }
    }

    fn command(&self, args: &[String]) -> Command {
        let mut c = Command::new(&self.bin);
        if let Some(s) = &self.socket {
            c.args(["-L", s]);
        }
        c.args(args);
        c.stdin(Stdio::null());
        c
    }

    async fn run(&self, args: &[String]) -> Result<std::process::Output> {
        self.command(args)
            .output()
            .await
            .map_err(|source| HarnessError::Spawn {
                binary: self.bin.display().to_string(),
                source,
            })
    }

    async fn ok(&self, args: &[&str]) -> bool {
        let a: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        self.run(&a)
            .await
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    async fn has_session(&self, name: &str) -> bool {
        self.ok(&["has-session", "-t", name]).await
    }

    /// `Some(true)` = the pane's process is gone (kept by `remain-on-exit failed`), `None` = no
    /// such session.
    async fn pane_dead(&self, name: &str) -> Option<bool> {
        let a: Vec<String> = ["list-panes", "-t", name, "-F", "#{pane_dead}"]
            .map(String::from)
            .to_vec();
        let out = self.run(&a).await.ok()?;
        if !out.status.success() {
            return None;
        }
        Some(
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .any(|l| l.trim() == "1"),
        )
    }

    async fn alive(&self, name: &str) -> bool {
        self.pane_dead(name).await == Some(false)
    }

    /// The pid of the process running in the session's pane (the root of the agent's tree).
    async fn pane_pid(&self, name: &str) -> Option<u32> {
        let a: Vec<String> = ["display-message", "-p", "-t", name, "#{pane_pid}"]
            .map(String::from)
            .to_vec();
        let out = self.run(&a).await.ok()?;
        if !out.status.success() {
            return None;
        }
        parse_pane_pid(&String::from_utf8_lossy(&out.stdout))
    }

    async fn capture(&self, name: &str) -> String {
        let a: Vec<String> = ["capture-pane", "-p", "-t", name]
            .map(String::from)
            .to_vec();
        match self.run(&a).await {
            Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
            _ => String::new(),
        }
    }

    async fn send_keys(&self, name: &str, keys: &[&str]) -> Result<()> {
        let mut a: Vec<String> = vec!["send-keys".into(), "-t".into(), name.into()];
        a.extend(keys.iter().map(|s| s.to_string()));
        self.check(&a).await
    }

    async fn check(&self, args: &[String]) -> Result<()> {
        let out = self.run(args).await?;
        if out.status.success() {
            Ok(())
        } else {
            Err(HarnessError::Other(format!(
                "tmux {} failed: {}",
                args.first().map(String::as_str).unwrap_or(""),
                String::from_utf8_lossy(&out.stderr).trim()
            )))
        }
    }

    async fn paste(&self, name: &str, text: &str) -> Result<()> {
        let buf = format!("{name}-paste");
        let mut child = self
            .command(&["load-buffer".into(), "-b".into(), buf.clone(), "-".into()])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|source| HarnessError::Spawn {
                binary: self.bin.display().to_string(),
                source,
            })?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes()).await?;
        }
        let out = child.wait_with_output().await?;
        if !out.status.success() {
            return Err(HarnessError::Other(format!(
                "tmux load-buffer failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        self.check(&["paste-buffer", "-p", "-d", "-b", &buf, "-t", name].map(String::from))
            .await
    }

    async fn launched_untrusted(&self, name: &str) -> bool {
        let a = ["show-options", "-v", "-t", name, UNTRUSTED_OPTION].map(String::from);
        matches!(self.run(&a).await, Ok(o) if o.status.success() && o.stdout.starts_with(b"1"))
    }

    async fn kill_session(&self, name: &str) {
        let _ = self.ok(&["kill-session", "-t", name]).await;
    }
}

/// The pid in `tmux display-message -p '#{pane_pid}'` output.
fn parse_pane_pid(out: &str) -> Option<u32> {
    out.trim().parse().ok().filter(|p| *p > 0)
}

#[derive(Debug, PartialEq, Eq)]
enum PaneState {
    TrustDialog { yes_selected: bool },
    Prompt,
    Other,
}

/// Is the pane showing the folder-trust dialog / an input prompt?
fn pane_state(text: &str) -> PaneState {
    if text.contains("Yes, I trust this folder") {
        PaneState::TrustDialog {
            yes_selected: text
                .lines()
                .any(|l| l.trim_start().starts_with("❯") && l.contains("Yes, I trust")),
        }
    } else if text.lines().any(|l| l.trim_start().starts_with('❯'))
        && !text.contains("Enter to confirm")
    {
        PaneState::Prompt
    } else {
        PaneState::Other
    }
}

struct TmuxSession {
    tmux: Tmux,
    name: String,
    harness_id: String,
    rx: Option<mpsc::UnboundedReceiver<HarnessEvent>>,
    tail: Option<JoinHandle<()>>,
    shutting_down: Arc<AtomicBool>,
    ready: bool,
    ready_timeout: Duration,
    shutdown_timeout: Duration,
    /// The session's `--append-system-prompt-file`, removed once claude has exited.
    system_prompt: PathBuf,
    /// The pane's process pid, read once the session is up.
    pid: Option<u32>,
}

impl TmuxSession {
    /// Wait for the input prompt, accepting the folder-trust dialog (slots are orochi-managed
    /// worktrees that claude has never seen).
    async fn ensure_ready(&mut self) -> Result<()> {
        if self.ready {
            return Ok(());
        }
        let deadline = tokio::time::Instant::now() + self.ready_timeout;
        while tokio::time::Instant::now() < deadline {
            if !self.tmux.alive(&self.name).await {
                return Err(HarnessError::NotRunning);
            }
            match pane_state(&self.tmux.capture(&self.name).await) {
                PaneState::TrustDialog { yes_selected } => {
                    // Never press Enter while "No, exit" is highlighted: move the cursor, look
                    // again, and only confirm once "Yes" is selected.
                    if yes_selected {
                        tracing::info!(name = %self.name, "accepting claude folder-trust dialog");
                        self.tmux.send_keys(&self.name, &["Enter"]).await?;
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    } else {
                        self.tmux.send_keys(&self.name, &["Down"]).await?;
                        tokio::time::sleep(Duration::from_millis(400)).await;
                    }
                    continue;
                }
                PaneState::Prompt => {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    self.ready = true;
                    return Ok(());
                }
                PaneState::Other => {}
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        tracing::warn!(name = %self.name, "claude prompt not detected; sending anyway");
        self.ready = true;
        Ok(())
    }
}

#[async_trait]
impl HarnessSession for TmuxSession {
    fn harness_id(&self) -> Option<&str> {
        Some(&self.harness_id)
    }

    fn pid(&self) -> Option<u32> {
        self.pid
    }

    async fn send(&mut self, msg: UserMessage) -> Result<()> {
        self.ensure_ready().await?;
        // tmux cannot carry image bytes: the agent gets the file paths and reads them.
        let text = msg.text_with_attachment_paths();
        match plan_send(&text) {
            SendPlan::Literal(t) => {
                self.tmux.send_keys(&self.name, &["-l", "--", &t]).await?;
            }
            SendPlan::Paste(t) => {
                if t.is_empty() {
                    return Ok(());
                }
                self.tmux.paste(&self.name, &t).await?;
            }
        }
        // Let the TUI absorb the text before submitting it.
        tokio::time::sleep(Duration::from_millis(250)).await;
        self.tmux.send_keys(&self.name, &["Enter"]).await
    }

    async fn interrupt(&mut self) -> Result<()> {
        self.tmux.send_keys(&self.name, &["Escape"]).await
    }

    /// Ctrl+B in the pane (`send-keys` bypasses tmux's own prefix). The terminal UI has no
    /// way to pick one call: it backgrounds every foreground task.
    async fn background(&mut self, _tool_use_id: Option<&str>) -> Result<()> {
        self.tmux.send_keys(&self.name, &["C-b"]).await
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
        if self.tmux.alive(&self.name).await {
            let _ = self
                .tmux
                .send_keys(&self.name, &["-l", "--", "/exit"])
                .await;
            tokio::time::sleep(Duration::from_millis(250)).await;
            let _ = self.tmux.send_keys(&self.name, &["Enter"]).await;
            let deadline = tokio::time::Instant::now() + self.shutdown_timeout;
            while tokio::time::Instant::now() < deadline && self.tmux.alive(&self.name).await {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        if self.tmux.has_session(&self.name).await {
            tracing::warn!(name = %self.name, "claude did not exit after /exit; killing tmux session");
            self.tmux.kill_session(&self.name).await;
        }
        crate::claude::remove_system_prompt(&self.system_prompt).await;
        if let Some(h) = self.tail.take() {
            if tokio::time::timeout(Duration::from_secs(5), h)
                .await
                .is_err()
            {
                tracing::warn!(name = %self.name, "transcript tail did not finish");
            }
        }
        Ok(())
    }
}

impl Drop for TmuxSession {
    fn drop(&mut self) {
        // The tmux session deliberately outlives a dropped handle (a daemon restart reattaches);
        // only stop our tailer.
        if let Some(h) = &self.tail {
            h.abort();
        }
    }
}

struct Tail {
    tmux: Tmux,
    name: String,
    path: PathBuf,
    config_dir: PathBuf,
    claude_id: String,
    start_at_end: bool,
    poll: Duration,
}

/// Tail the transcript, emitting events until the tmux pane is gone; then `Exited`.
async fn tail_transcript(
    t: Tail,
    tx: mpsc::UnboundedSender<HarnessEvent>,
    shutting_down: Arc<AtomicBool>,
) {
    let mut parser = TranscriptParser::new();
    let mut file: Option<tokio::fs::File> = None;
    let mut partial: Vec<u8> = Vec::new();
    let mut path = t.path.clone();
    let mut tick: u32 = 0;
    let mut exit_code: Option<i32> = None;
    let every = (1000 / t.poll.as_millis().max(1)) as u32;
    loop {
        if file.is_none() {
            if !path.is_file() {
                if let Some(p) = transcript::find_transcript(&t.config_dir, &t.claude_id) {
                    path = p;
                }
            }
            if let Ok(mut f) = tokio::fs::File::open(&path).await {
                let mut offset = 0;
                if t.start_at_end {
                    if let Ok(text) = tokio::fs::read_to_string(&path).await {
                        parser = TranscriptParser::new()
                            .with_cost_baseline(transcript::last_cost(&text));
                        offset = text.len() as u64;
                    }
                }
                if f.seek(std::io::SeekFrom::Start(offset)).await.is_ok() {
                    file = Some(f);
                }
            }
        }
        if !drain(&mut file, &mut partial, &mut parser, &tx).await {
            for ev in parser.flush() {
                let _ = tx.send(ev);
            }
        }
        tick = tick.wrapping_add(1);
        // `list-panes` is a process spawn: poll ~1/s, every tick while shutting down.
        if shutting_down.load(Ordering::SeqCst) || tick % every.max(1) == 0 {
            match t.tmux.pane_dead(&t.name).await {
                Some(false) => {}
                Some(true) => {
                    // claude exited with an error and tmux kept the pane: report its last words.
                    let screen = t.tmux.capture(&t.name).await;
                    let lines: Vec<&str> =
                        screen.lines().filter(|l| !l.trim().is_empty()).collect();
                    let tail = lines[lines.len().saturating_sub(8)..].join("\n");
                    if !shutting_down.load(Ordering::SeqCst) && !parser.error_seen() {
                        let _ = tx.send(HarnessEvent::Error {
                            message: format!("claude exited unexpectedly in tmux:\n{tail}"),
                        });
                    }
                    exit_code = Some(1);
                    t.tmux.kill_session(&t.name).await;
                    tokio::time::sleep(t.poll).await;
                    drain(&mut file, &mut partial, &mut parser, &tx).await;
                    break;
                }
                None => {
                    // Session gone: read what is left, then stop.
                    tokio::time::sleep(t.poll).await;
                    drain(&mut file, &mut partial, &mut parser, &tx).await;
                    break;
                }
            }
        }
        tokio::time::sleep(t.poll).await;
    }
    for ev in parser.flush() {
        let _ = tx.send(ev);
    }
    let _ = tx.send(HarnessEvent::Exited { code: exit_code });
}

/// Read and parse whatever is new in the file. Returns whether anything was read.
async fn drain(
    file: &mut Option<tokio::fs::File>,
    partial: &mut Vec<u8>,
    parser: &mut TranscriptParser,
    tx: &mpsc::UnboundedSender<HarnessEvent>,
) -> bool {
    let Some(f) = file.as_mut() else { return false };
    let mut buf = Vec::new();
    let n = match f.read_to_end(&mut buf).await {
        Ok(n) => n,
        Err(e) => {
            tracing::warn!(error = %e, "reading transcript failed");
            0
        }
    };
    partial.extend_from_slice(&buf);
    while let Some(i) = partial.iter().position(|b| *b == b'\n') {
        let line: Vec<u8> = partial.drain(..=i).collect();
        for ev in parser.parse_line(&String::from_utf8_lossy(&line)) {
            let _ = tx.send(ev);
        }
    }
    n > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pane_pid_output() {
        assert_eq!(parse_pane_pid("12345\n"), Some(12345));
        assert_eq!(parse_pane_pid(""), None);
        assert_eq!(parse_pane_pid("0\n"), None);
        assert_eq!(parse_pane_pid("can't find pane\n"), None);
    }

    #[test]
    fn pane_detection() {
        let trust = " Quick safety check\n ❯ No, exit\n   Yes, I trust this folder\n Enter to confirm · Esc to cancel";
        assert_eq!(
            pane_state(trust),
            PaneState::TrustDialog {
                yes_selected: false
            }
        );
        assert_eq!(
            pane_state(&trust.replace("❯ No, exit\n   Yes", "  No, exit\n ❯ Yes")),
            PaneState::TrustDialog { yes_selected: true }
        );
        assert_eq!(
            pane_state("──\n❯ Try \"how does <filepath> work?\"\n──\n"),
            PaneState::Prompt
        );
        assert_eq!(pane_state("loading..."), PaneState::Other);
    }

    #[test]
    fn uuid_shape() {
        let u = new_uuid();
        assert_eq!(u.len(), 36);
        assert_eq!(u.as_bytes()[14], b'4');
        assert_ne!(u, new_uuid());
    }
}
