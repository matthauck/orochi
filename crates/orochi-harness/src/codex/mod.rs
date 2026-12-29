//! OpenAI Codex adapter: drives `codex app-server` (JSON-RPC over stdio, protocol v2).
//! See `CODEX_PROTOCOL.md`.

pub mod auth;
pub mod cmdpolicy;
mod models;
mod parse;
mod perm;
pub mod pricing;
pub mod protect;
pub mod readonly;
pub mod readpaths;

pub use models::{list_models, CodexModel};
pub use parse::{rate_limits, tool_result, tool_use, ApprovalKind, Out, Translator, TurnState};
pub use perm::{permission_profile, PermissionProfile};

use crate::types::*;
use async_trait::async_trait;
use futures::stream::BoxStream;
use futures::StreamExt;
use orochi_core::Decision;
use protect::{permission_profile_config, project_trust_config, ProfileSpec, Protected};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

/// Where the ChatGPT desktop app keeps its bundled `codex` (it does not put it on `PATH`).
pub const APP_BUNDLE_CODEX: &str =
    "/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex";
const APP_BUNDLE_SUFFIX: &str = "Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex";

/// Find `codex`: on `PATH`, else the ChatGPT app bundle (`/Applications`, then
/// `~/Applications`).
pub fn discover_codex_bin() -> Option<PathBuf> {
    discover_codex_bin_in(
        std::env::var_os("PATH"),
        std::env::var_os("HOME").map(PathBuf::from),
        Path::new(APP_BUNDLE_CODEX),
    )
}

/// [`discover_codex_bin`] with its inputs explicit (for tests).
pub fn discover_codex_bin_in(
    path: Option<OsString>,
    home: Option<PathBuf>,
    system_bundle: &Path,
) -> Option<PathBuf> {
    let on_path = path
        .iter()
        .flat_map(std::env::split_paths)
        .map(|d| d.join("codex"));
    let user_bundle = home.map(|h| h.join(APP_BUNDLE_SUFFIX));
    on_path
        .chain(std::iter::once(system_bundle.to_path_buf()))
        .chain(user_bundle)
        .find(|p| is_executable(p))
}

/// The `codex` binary a config's `codex_bin` names: empty = [`discover_codex_bin`]; a path
/// (it has a `/`) as given; a bare name looked up on `PATH`. `None` when it is not an
/// executable file.
pub fn resolve_codex_bin(configured: &str) -> Option<PathBuf> {
    let configured = configured.trim();
    if configured.is_empty() {
        return discover_codex_bin();
    }
    if configured.contains('/') {
        let p = PathBuf::from(configured);
        return is_executable(&p).then_some(p);
    }
    std::env::var_os("PATH")
        .iter()
        .flat_map(std::env::split_paths)
        .map(|d| d.join(configured))
        .find(|p| is_executable(p))
}

fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Per-session extra thread `config` (the `config` object of `thread/start`).
#[derive(Clone)]
pub struct ConfigFn(pub Arc<ThreadConfigFn>);

/// Computes extra thread config for a session.
pub type ThreadConfigFn = dyn Fn(&SessionSpec) -> Map<String, Value> + Send + Sync;

impl std::fmt::Debug for ConfigFn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ConfigFn(..)")
    }
}

#[derive(Debug, Clone)]
pub struct CodexConfig {
    /// Path of the `codex` binary (see [`discover_codex_bin`]).
    pub codex_bin: PathBuf,
    /// Extra thread `config` for every session, e.g. `mcp_servers` (top-level keys).
    pub thread_config: Map<String, Value>,
    /// Extra thread `config` computed per session; its keys override `thread_config`'s.
    pub thread_config_fn: Option<ConfigFn>,
    /// The `orochi` binary: with it set every session gets orochi's MCP server
    /// (`mcp_servers.orochi`, see [`protect::orochi_mcp_server`]) in its thread config.
    pub orochi_binary: Option<PathBuf>,
    /// Daemon base URL handed to `orochi mcp-approve --daemon`.
    pub daemon_url: String,
    /// Directory of the per-session token files (default token path `<id>.token`).
    pub runtime_dir: PathBuf,
    /// Absolute paths (gitignore-style) a session may neither read nor write: session token
    /// files, the database, the config. Enforced by the permission profile (the sandbox), so
    /// unlike claude's tool rules it also holds for shell commands.
    pub protected_paths: Vec<String>,
    /// Claude's config dir whose `settings.json` `Bash` rules auto-approve commands (default
    /// `$CLAUDE_CONFIG_DIR`, else `~/.claude`). Tests inject a temp dir.
    pub claude_config_dir: Option<PathBuf>,
    /// Commands may use the network (except in an untrusted checkout).
    pub network: bool,
    /// Extra arguments after `app-server`.
    pub extra_args: Vec<String>,
    /// How long `shutdown` waits for a clean exit before killing the process group.
    pub shutdown_timeout: Duration,
    /// How long a request to the app-server may take before it fails.
    pub request_timeout: Duration,
    /// The permission profile lists only paths that exist (see
    /// [`ProfileSpec::existing_only`]). On by default on Linux, where Codex's bubblewrap
    /// sandbox fails to start over a missing protected path.
    pub existing_paths_only: bool,
}

impl CodexConfig {
    pub fn new(codex_bin: impl Into<PathBuf>) -> Self {
        Self {
            codex_bin: codex_bin.into(),
            thread_config: Map::new(),
            thread_config_fn: None,
            orochi_binary: None,
            daemon_url: String::new(),
            runtime_dir: std::env::temp_dir().join("orochi-harness"),
            protected_paths: Vec::new(),
            network: false,
            claude_config_dir: None,
            extra_args: Vec::new(),
            shutdown_timeout: Duration::from_secs(5),
            request_timeout: Duration::from_secs(60),
            existing_paths_only: cfg!(target_os = "linux"),
        }
    }

    /// The session's agent token file: `spec.token_file`, else `<runtime_dir>/<id>.token`.
    pub fn token_file(&self, spec: &SessionSpec) -> PathBuf {
        spec.token_file.clone().unwrap_or_else(|| {
            self.runtime_dir
                .join(format!("{}.token", spec.session_id.as_str()))
        })
    }

    /// The `config` object for a session's thread: [`Self::thread_config`] plus orochi's MCP
    /// server (when [`Self::orochi_binary`] is set), overlaid with
    /// [`Self::thread_config_fn`]'s result (shallow, by top-level key).
    pub fn thread_config(&self, spec: &SessionSpec) -> Value {
        let mut m = self.thread_config.clone();
        if let Some(bin) = &self.orochi_binary {
            let server =
                protect::orochi_mcp_server(bin, &self.daemon_url, &self.token_file(spec), spec);
            merge_into(
                &mut m,
                "mcp_servers",
                json!({ protect::MCP_SERVER_NAME: server }),
            );
        }
        if let Some(f) = &self.thread_config_fn {
            m.extend((f.0)(spec));
        }
        Value::Object(m)
    }
}

/// Where `spec`'s read-only commands may read without asking: its checkout, clone and
/// attachments, plus the fixed tool directories of [`readpaths::ReadScope::new`], found
/// through the environment the session runs in.
fn read_scope(spec: &SessionSpec) -> readpaths::ReadScope {
    let dirs: Vec<PathBuf> = std::iter::once(&spec.cwd)
        .chain(&spec.read_dirs)
        .chain(&spec.add_dirs)
        .cloned()
        .collect();
    readpaths::ReadScope::new(&dirs, |key| {
        let set = spec.env.iter().rev().find(|(k, _)| k == key);
        match (set, &spec.base_env) {
            (Some((_, v)), _) => Some(v.clone()),
            (None, Some(base)) => base.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()),
            (None, None) => std::env::var(key).ok(),
        }
    })
}

#[derive(Debug, Clone)]
pub struct CodexAdapter {
    cfg: CodexConfig,
}

impl CodexAdapter {
    pub fn new(cfg: CodexConfig) -> Self {
        Self { cfg }
    }

    pub fn config(&self) -> &CodexConfig {
        &self.cfg
    }

    /// `codex --version`, trimmed (`codex-cli 0.177.1`).
    pub async fn version(&self) -> Result<String> {
        let out = Command::new(&self.cfg.codex_bin)
            .arg("--version")
            .output()
            .await
            .map_err(|source| HarnessError::Spawn {
                binary: self.cfg.codex_bin.display().to_string(),
                source,
            })?;
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    /// Paths the session may neither read nor write: its own list, else the adapter's.
    fn deny_paths<'a>(&'a self, spec: &'a SessionSpec) -> &'a [String] {
        spec.deny_paths
            .as_deref()
            .unwrap_or(&self.cfg.protected_paths)
    }

    /// The files the sandbox keeps the session out of (see [`Protected`]).
    fn protected(&self, spec: &SessionSpec) -> Protected {
        Protected::new(
            self.deny_paths(spec)
                .iter()
                .chain(&spec.edit_protected_paths),
        )
    }

    /// Params shared by `thread/start`, `thread/resume` and `thread/fork`.
    ///
    /// With protected paths the sandbox comes from a permission profile in the thread
    /// `config` and the `sandbox` field is left out: Codex ignores profiles when it is set.
    /// An untrusted workspace is marked untrusted so Codex loads none of its own config.
    /// The event translator for a session, with its protected paths and, in `manual` /
    /// `acceptEdits`, the command auto-approval policy.
    fn translator(
        &self,
        spec: &SessionSpec,
        profile: &PermissionProfile,
        turns: Arc<Mutex<TurnState>>,
    ) -> Translator {
        let mut tr = Translator::new(spec.cwd.clone(), profile.auto_accept_edits, turns)
            .with_protected(self.protected(spec));
        if profile.auto_commands {
            tr = tr.with_command_policy(cmdpolicy::CommandPolicy {
                user_dir: self
                    .cfg
                    .claude_config_dir
                    .clone()
                    .unwrap_or_else(|| crate::tmux::transcript::claude_config_dir(&spec.env)),
                trusted: !spec.untrusted_workspace,
                scope: read_scope(spec),
            });
        }
        tr
    }

    pub fn thread_params(&self, spec: &SessionSpec, profile: &PermissionProfile) -> Value {
        let mut config = match self.cfg.thread_config(spec) {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        let has_rules = !self.protected(spec).is_empty();
        let full_access = profile.sandbox == "danger-full-access";
        // A PR under review is someone else's code: its commands get no network, which for a
        // full-access session takes a profile too. A trusted full-access session has it
        // whatever the config says.
        let profiled = profile.sandbox != "read-only"
            && (has_rules || (full_access && spec.untrusted_workspace));
        let network = (self.cfg.network || full_access) && !spec.untrusted_workspace;
        if profiled {
            config.extend(permission_profile_config(&ProfileSpec {
                read_only: &spec.edit_protected_paths,
                deny: self.deny_paths(spec),
                readable: &spec.add_dirs,
                writable: &spec.write_dirs,
                network,
                full_access,
                existing_only: self.cfg.existing_paths_only,
            }));
        } else if network && profile.sandbox == "workspace-write" {
            merge_into(
                &mut config,
                "sandbox_workspace_write",
                json!({"network_access": true}),
            );
        }
        // Always say how the project is trusted: left unsaid, Codex marks every writable
        // workspace trusted in the user's own `~/.codex/config.toml`.
        let trust = if spec.untrusted_workspace {
            "untrusted"
        } else {
            "trusted"
        };
        // Codex reads `AGENTS.md` only; where a directory has none, `CLAUDE.md` stands in (a
        // checkout of someone else's code is left to AGENTS.md alone).
        if !spec.untrusted_workspace {
            merge_into(
                &mut config,
                "project_doc_fallback_filenames",
                json!(["CLAUDE.md"]),
            );
        }
        if spec.untrusted_workspace {
            no_ssh_agent_config(&mut config);
        }
        for (k, v) in project_trust_config(&spec.cwd, trust) {
            merge_into(&mut config, &k, v);
        }
        let mut p = json!({
            "cwd": spec.cwd,
            "approvalPolicy": profile.approval_policy,
            "approvalsReviewer": profile.reviewer,
            "config": config,
        });
        if !profiled {
            p["sandbox"] = json!(profile.sandbox);
        }
        if let Some(m) = &spec.model {
            p["model"] = json!(m);
        }
        if let Some(t) = &spec.append_system_prompt {
            p["developerInstructions"] = json!(t);
        }
        p
    }

    async fn launch(
        &self,
        spec: SessionSpec,
        resume: Option<&str>,
    ) -> Result<Box<dyn HarnessSession>> {
        let profile = permission_profile(&spec.permission_mode)?;
        let (tx, rx) = mpsc::unbounded_channel();
        let turns = Arc::new(Mutex::new(TurnState::default()));
        let p = self.spawn(&spec, &profile, turns.clone(), tx.clone())?;
        let mut session = CodexSession {
            pid: p.pid,
            thread_id: None,
            rx: Some(rx),
            tx,
            wtx: p.wtx,
            pending: p.pending,
            next_id: AtomicU64::new(1),
            turns,
            monitor: Some(p.monitor),
            shutting_down: p.shutting_down,
            replaced: p.replaced,
            shutdown_timeout: self.cfg.shutdown_timeout,
            request_timeout: self.cfg.request_timeout,
            model: spec.model.clone(),
            effort: spec.effort.clone(),
            skills: Vec::new(),
            permissions: None,
            write_paths: Vec::new(),
            relaunch: Relaunch {
                adapter: self.clone(),
                spec: spec.clone(),
                profile,
            },
        };
        if let Err(e) = self
            .handshake(&mut session, &spec, &profile, resume, true)
            .await
        {
            session.shutdown().await.ok();
            return Err(e);
        }
        if let Some(p) = spec.initial_prompt {
            session
                .send(UserMessage::text(p).with_attachments(spec.initial_attachments))
                .await?;
        }
        Ok(Box::new(session))
    }

    /// Start one `codex app-server` process for `spec`, its events going to `tx`.
    fn spawn(
        &self,
        spec: &SessionSpec,
        profile: &PermissionProfile,
        turns: Arc<Mutex<TurnState>>,
        tx: mpsc::UnboundedSender<HarnessEvent>,
    ) -> Result<Proc> {
        let mut cmd = crate::types::prefixed_command(&spec.launch_prefix, &self.cfg.codex_bin);
        let remove = match &spec.base_env {
            Some(base) => {
                cmd.env_clear();
                cmd.envs(base.iter().map(|(k, v)| (k, v)));
                crate::hostenv::host_vars_to_remove(base.iter().cloned())
            }
            None => crate::hostenv::current_host_vars_to_remove(),
        };
        for k in remove {
            cmd.env_remove(k);
        }
        cmd.arg("app-server")
            .args(&self.cfg.extra_args)
            .current_dir(&spec.cwd)
            .envs(spec.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .process_group(0);
        let mut child = cmd.spawn().map_err(|source| HarnessError::Spawn {
            binary: self.cfg.codex_bin.display().to_string(),
            source,
        })?;
        let pid = child.id();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        tracing::info!(?pid, cwd = %spec.cwd.display(), "spawned codex app-server");

        let stderr_tail = Arc::new(Mutex::new(VecDeque::<String>::new()));
        if let Some(err) = stderr {
            let tail = stderr_tail.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(err).lines();
                while let Ok(Some(l)) = lines.next_line().await {
                    tracing::debug!(target: "codex_stderr", "{l}");
                    if let Ok(mut t) = tail.lock() {
                        if t.len() >= 20 {
                            t.pop_front();
                        }
                        t.push_back(l);
                    }
                }
            });
        }

        let (wtx, wrx) = mpsc::unbounded_channel();
        if let Some(stdin) = stdin {
            tokio::spawn(writer(stdin, wrx));
        }
        let pending = Arc::new(Mutex::new(HashMap::new()));
        let shutting_down = Arc::new(AtomicBool::new(false));
        let replaced = Arc::new(AtomicBool::new(false));
        let monitor = tokio::spawn(monitor(
            child,
            stdout,
            self.translator(spec, profile, turns),
            tx,
            wtx.clone(),
            pending.clone(),
            stderr_tail,
            shutting_down.clone(),
            replaced.clone(),
        ));
        Ok(Proc {
            pid,
            wtx,
            pending,
            monitor,
            shutting_down,
            replaced,
        })
    }

    async fn handshake(
        &self,
        s: &mut CodexSession,
        spec: &SessionSpec,
        profile: &PermissionProfile,
        resume: Option<&str>,
        announce: bool,
    ) -> Result<()> {
        s.request(
            "initialize",
            json!({
                "clientInfo": {"name": "orochi", "title": null, "version": env!("CARGO_PKG_VERSION")},
                "capabilities": {"experimentalApi": true, "requestAttestation": false},
            }),
        )
        .await?;
        s.notify("initialized")?;

        let mut params = self.thread_params(spec, profile);
        let method = match resume {
            None => "thread/start",
            Some(id) => {
                params["threadId"] = json!(id);
                params["excludeTurns"] = json!(true);
                if spec.fork_session {
                    if let Some(at) = &spec.resume_at {
                        params["lastTurnId"] = json!(at);
                    }
                    "thread/fork"
                } else {
                    "thread/resume"
                }
            }
        };
        s.permissions = params["config"]["default_permissions"]
            .as_str()
            .map(String::from);
        s.write_paths = s
            .permissions
            .as_deref()
            .and_then(|n| params["config"]["permissions"][n]["filesystem"].as_object())
            .map(|fs| {
                fs.iter()
                    .filter(|(_, v)| *v == "write")
                    .map(|(k, _)| k.clone())
                    .collect()
            })
            .unwrap_or_default();
        let resp = s.request(method, params).await?;
        let id = resp["thread"]["id"]
            .as_str()
            .ok_or_else(|| HarnessError::Other(format!("{method}: no thread id in response")))?
            .to_string();
        s.thread_id = Some(id.clone());
        if let Ok(mut t) = s.turns.lock() {
            t.model = resp["model"].as_str().map(String::from).or(t.model.take());
        }

        // Skills are best effort: a failure only means no `/skill` shortcuts.
        if let Ok(r) = s.request("skills/list", json!({"cwds": [spec.cwd]})).await {
            s.skills = skills_of(&r);
        }
        // A relaunch (see `CodexSession::relaunch`) continues the same session: no second
        // "session started".
        if !announce {
            return Ok(());
        }
        let names: Vec<String> = s.skills.iter().map(|(n, _)| n.clone()).collect();
        let mut slash_commands = vec!["compact".to_string()];
        slash_commands.extend(names.iter().filter(|n| *n != "compact").cloned());
        let _ = s.tx.send(HarnessEvent::Init {
            harness_id: id,
            model: resp["model"].as_str().map(String::from),
            tools: Vec::new(),
            slash_commands,
            skills: names,
        });
        // Best effort too, after `Init`: the usage windows, so the display is not empty until Codex's first
        // `account/rateLimits/updated` (which only follows a turn).
        if let Ok(r) = s.request("account/rateLimits/read", json!({})).await {
            if let Some(l) = rate_limits(&r["rateLimits"]) {
                let _ = s.tx.send(HarnessEvent::RateLimits(l));
            }
        }
        Ok(())
    }
}

#[async_trait]
impl Harness for CodexAdapter {
    fn capabilities(&self) -> HarnessCapabilities {
        let strs = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
        HarnessCapabilities {
            rewind: true,
            fork: true,
            slash_commands: true,
            sub_work: true,
            stop_task: true,
            background: false,
            plan_mode: false,
            // Codex's ReasoningEffort, limited to the levels orochi names (no `max`).
            efforts: strs(&["low", "medium", "high", "xhigh"]),
            rate_limits: true,
            inline_images: true,
            permission_modes: strs(&[
                "manual",
                "acceptEdits",
                "auto",
                "dontAsk",
                "bypassPermissions",
            ]),
            // Hooks need trust in the user's own config; the daemon does the checks instead.
            stop_hook: false,
        }
    }

    async fn start(&self, spec: SessionSpec) -> Result<Box<dyn HarnessSession>> {
        self.launch(spec, None).await
    }

    async fn resume(&self, spec: SessionSpec, harness_id: &str) -> Result<Box<dyn HarnessSession>> {
        self.launch(spec, Some(harness_id)).await
    }
}

/// `base[key]` extended with the entries of `add` (both objects); `base[key] = add` when
/// `base` has no object there.
/// Codex's `ReasoningEffort` for an orochi effort name. Orochi's own levels (`low` ..
/// `max`) and the extra ones Codex models list (`none`, `minimal`, `ultra`) are the same
/// strings on the wire; anything else is not a level Codex knows (`None`: leave unset).
pub fn codex_effort(effort: &str) -> Option<&'static str> {
    [
        "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
    ]
    .into_iter()
    .find(|k| k.eq_ignore_ascii_case(effort.trim()))
}

/// The commands of an untrusted checkout get no SSH agent ([`NO_SSH_AGENT_ENV`]). The process
/// environment says so already; this keeps a login shell or the shell snapshot from loading the
/// user's setup back over it.
fn no_ssh_agent_config(config: &mut Map<String, Value>) {
    config.insert("allow_login_shell".into(), json!(false));
    merge_into(config, "features", json!({"shell_snapshot": false}));
    let mut set = config
        .get("shell_environment_policy")
        .and_then(|p| p["set"].as_object())
        .cloned()
        .unwrap_or_default();
    for (k, v) in NO_SSH_AGENT_ENV {
        set.insert(k.into(), json!(v));
    }
    merge_into(
        config,
        "shell_environment_policy",
        json!({"experimental_use_profile": false, "set": set}),
    );
}

fn merge_into(base: &mut Map<String, Value>, key: &str, add: Value) {
    match (base.get_mut(key), add) {
        (Some(Value::Object(have)), Value::Object(add)) => have.extend(add),
        (_, add) => {
            base.insert(key.to_string(), add);
        }
    }
}

/// `(name, path)` of each enabled skill in a `skills/list` response.
fn skills_of(r: &Value) -> Vec<(String, String)> {
    r["data"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|e| e["skills"].as_array().into_iter().flatten())
        .filter(|s| s["enabled"].as_bool().unwrap_or(true))
        .filter_map(|s| {
            Some((
                s["name"].as_str()?.to_string(),
                s["path"].as_str()?.to_string(),
            ))
        })
        .collect()
}

enum WriterMsg {
    Line(String),
    Close,
}

async fn writer(mut stdin: ChildStdin, mut rx: mpsc::UnboundedReceiver<WriterMsg>) {
    while let Some(m) = rx.recv().await {
        match m {
            WriterMsg::Line(mut l) => {
                l.push('\n');
                if stdin.write_all(l.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                    break;
                }
            }
            WriterMsg::Close => break,
        }
    }
    // Dropping stdin closes it: the app-server exits on EOF.
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<std::result::Result<Value, String>>>>>;

#[allow(clippy::too_many_arguments)]
async fn monitor(
    mut child: Child,
    stdout: Option<tokio::process::ChildStdout>,
    mut tr: Translator,
    tx: mpsc::UnboundedSender<HarnessEvent>,
    wtx: mpsc::UnboundedSender<WriterMsg>,
    pending: Pending,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    shutting_down: Arc<AtomicBool>,
    replaced: Arc<AtomicBool>,
) {
    if let Some(out) = stdout {
        let mut lines = BufReader::new(out).lines();
        loop {
            match lines.next_line().await {
                Ok(Some(line)) => {
                    let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                        tracing::warn!(line, "non-JSON line from codex app-server");
                        continue;
                    };
                    if msg.get("method").is_none() {
                        resolve(&pending, &msg);
                        continue;
                    }
                    for o in tr.handle(&msg) {
                        dispatch(o, &tx, &wtx);
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    tracing::warn!(error = %e, "reading codex stdout failed");
                    break;
                }
            }
        }
    }
    // Questions still open will never be answered.
    tr.cancel_approvals();
    let status = child.wait().await.ok();
    // Fail whatever request was still waiting.
    if let Ok(mut p) = pending.lock() {
        p.clear();
    }
    // A process the session replaced with a new one (a relaunch): the session goes on.
    if replaced.load(Ordering::SeqCst) {
        return;
    }
    let code = status.and_then(|s| s.code());
    let ok = status.is_some_and(|s| s.success());
    if !ok && !shutting_down.load(Ordering::SeqCst) {
        let tail = stderr_tail
            .lock()
            .map(|t| t.iter().cloned().collect::<Vec<_>>().join("\n"))
            .unwrap_or_default();
        let _ = tx.send(HarnessEvent::Error {
            message: crate::exit_message("codex", status, &tail),
        });
    }
    let _ = tx.send(HarnessEvent::Exited { code });
}

fn resolve(pending: &Pending, msg: &Value) {
    let Some(id) = msg["id"].as_u64() else { return };
    let tx = pending.lock().ok().and_then(|mut p| p.remove(&id));
    if let Some(tx) = tx {
        let r = match msg.get("error") {
            Some(e) => Err(e["message"]
                .as_str()
                .unwrap_or("request failed")
                .to_string()),
            None => Ok(msg["result"].clone()),
        };
        let _ = tx.send(r);
    }
}

fn dispatch(
    o: Out,
    tx: &mpsc::UnboundedSender<HarnessEvent>,
    wtx: &mpsc::UnboundedSender<WriterMsg>,
) {
    let line = |v: Value| WriterMsg::Line(v.to_string());
    match o {
        Out::Event(e) => {
            let _ = tx.send(e);
        }
        Out::Respond { id, result } => {
            let _ = wtx.send(line(json!({"id": id, "result": result})));
        }
        Out::Reject { id, code, message } => {
            let _ = wtx.send(line(
                json!({"id": id, "error": {"code": code, "message": message}}),
            ));
        }
        Out::Await {
            id,
            kind,
            rx,
            reply,
        } => {
            let wtx = wtx.clone();
            tokio::spawn(async move {
                tokio::select! {
                    // A dropped reply handle counts as a refusal.
                    d = rx => {
                        let d = d.unwrap_or(Decision::Deny);
                        let _ = wtx.send(line(json!({"id": id, "result": kind.response(d)})));
                    }
                    // Codex stopped waiting (interrupt, exit): nothing to answer.
                    () = reply.cancelled() => {}
                }
            });
        }
    }
}

struct CodexSession {
    pid: Option<u32>,
    thread_id: Option<String>,
    rx: Option<mpsc::UnboundedReceiver<HarnessEvent>>,
    tx: mpsc::UnboundedSender<HarnessEvent>,
    wtx: mpsc::UnboundedSender<WriterMsg>,
    pending: Pending,
    next_id: AtomicU64,
    turns: Arc<Mutex<TurnState>>,
    monitor: Option<JoinHandle<()>>,
    shutting_down: Arc<AtomicBool>,
    /// Set before the process is stopped for a relaunch: its exit is not the session's.
    replaced: Arc<AtomicBool>,
    shutdown_timeout: Duration,
    request_timeout: Duration,
    model: Option<String>,
    effort: Option<String>,
    /// `(name, path)` of the skills `/name` can invoke.
    skills: Vec<(String, String)>,
    /// The named permission profile the thread runs under (set when it has protected paths).
    permissions: Option<String>,
    /// The paths that profile makes writable (`:root` for full access).
    write_paths: Vec<String>,
    /// What a relaunch needs to start the thread again.
    relaunch: Relaunch,
}

/// One `codex app-server` process of a session (see [`CodexAdapter::spawn`]).
struct Proc {
    pid: Option<u32>,
    wtx: mpsc::UnboundedSender<WriterMsg>,
    pending: Pending,
    monitor: JoinHandle<()>,
    shutting_down: Arc<AtomicBool>,
    replaced: Arc<AtomicBool>,
}

/// The adapter and spec a session was launched with, for [`CodexSession::relaunch`].
struct Relaunch {
    adapter: CodexAdapter,
    spec: SessionSpec,
    profile: PermissionProfile,
}

/// The git dir of the linked worktree at `dir` (`.bare/worktrees/<id>`), from its `.git`
/// file; `None` for a directory that is not a linked worktree's root.
fn worktree_git_dir(dir: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(dir.join(".git")).ok()?;
    let gitdir = text.lines().next()?.strip_prefix("gitdir:")?.trim();
    (!gitdir.is_empty()).then(|| dir.join(gitdir))
}

impl CodexSession {
    fn notify(&self, method: &str) -> Result<()> {
        self.wtx
            .send(WriterMsg::Line(json!({"method": method}).to_string()))
            .map_err(|_| HarnessError::NotRunning)
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        if let Ok(mut p) = self.pending.lock() {
            p.insert(id, tx);
        }
        let line = json!({"id": id, "method": method, "params": params}).to_string();
        if self.wtx.send(WriterMsg::Line(line)).is_err() {
            return Err(HarnessError::NotRunning);
        }
        match tokio::time::timeout(self.request_timeout, rx).await {
            Ok(Ok(Ok(v))) => Ok(v),
            Ok(Ok(Err(e))) => Err(HarnessError::Other(format!("{method}: {e}"))),
            Ok(Err(_)) => Err(HarnessError::NotRunning),
            Err(_) => {
                if let Ok(mut p) = self.pending.lock() {
                    p.remove(&id);
                }
                Err(HarnessError::Other(format!("{method}: timed out")))
            }
        }
    }

    fn thread(&self) -> Result<&str> {
        self.thread_id.as_deref().ok_or(HarnessError::NotRunning)
    }

    fn active_turn(&self) -> Option<String> {
        self.turns.lock().ok().and_then(|t| t.active.clone())
    }

    /// The `input` items for a user message: text (with a leading `/skill` turned into a skill
    /// item, other attachments as path lines) and local images.
    fn input_items(&self, msg: &UserMessage) -> Vec<Value> {
        let text = msg.text_with_paths_of(
            msg.attachments
                .iter()
                .filter(|a| !is_inline_image(&a.media_type)),
        );
        let mut items = Vec::new();
        let mut body = text.as_str();
        if let Some(rest) = text.strip_prefix('/') {
            let (name, tail) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            if let Some((n, path)) = self.skills.iter().find(|(n, _)| n == name) {
                items.push(json!({"type": "skill", "name": n, "path": path}));
                body = tail.trim_start();
            }
        }
        if !body.trim().is_empty() || msg.attachments.is_empty() {
            items.push(json!({"type": "text", "text": body, "text_elements": []}));
        }
        for a in msg
            .attachments
            .iter()
            .filter(|a| is_inline_image(&a.media_type))
        {
            items.push(json!({"type": "localImage", "path": a.path}));
        }
        items
    }

    /// Whether moving to `cwd` needs a new permission profile: Codex keeps the git dir of the
    /// cwd's worktree read-only unless the profile lists it as writable, and a profile cannot
    /// change on a running thread. Slots that existed at launch are listed (on macOS also
    /// those the daemon may make later, see `protect::expand`); a newer one is not.
    fn needs_relaunch(&self, cwd: &Path) -> bool {
        if self.permissions.is_none() || self.write_paths.iter().any(|p| p == ":root") {
            return false;
        }
        let Some(git_dir) = worktree_git_dir(cwd) else {
            return false;
        };
        let mut names = vec![git_dir.clone()];
        if let Ok(real) = std::fs::canonicalize(&git_dir) {
            names.push(real);
        }
        !names
            .iter()
            .any(|n| self.write_paths.iter().any(|w| Path::new(w) == n))
    }

    /// Restart the app-server in `cwd` and resume the thread there, with a permission profile
    /// built for it. Only between turns: `send` calls it before a `turn/start`.
    async fn relaunch(&mut self, cwd: PathBuf) -> Result<()> {
        let thread = self.thread()?.to_string();
        tracing::info!(cwd = %cwd.display(), "restarting codex for the new worktree's sandbox");
        self.replaced.store(true, Ordering::SeqCst);
        self.stop_process().await;
        let mut spec = self.relaunch.spec.clone();
        spec.cwd = cwd;
        spec.initial_prompt = None;
        spec.fork_session = false;
        spec.resume_at = None;
        let adapter = self.relaunch.adapter.clone();
        let profile = self.relaunch.profile;
        let p = match adapter.spawn(&spec, &profile, self.turns.clone(), self.tx.clone()) {
            Ok(p) => p,
            Err(e) => {
                let _ = self.tx.send(HarnessEvent::Exited { code: None });
                return Err(e);
            }
        };
        self.pid = p.pid;
        self.wtx = p.wtx;
        self.pending = p.pending;
        self.monitor = Some(p.monitor);
        self.shutting_down = p.shutting_down;
        self.replaced = p.replaced;
        if let Err(e) = adapter
            .handshake(self, &spec, &profile, Some(&thread), false)
            .await
        {
            let _ = self.tx.send(HarnessEvent::Error {
                message: format!("restarting codex in the new worktree failed: {e}"),
            });
            // The new process's monitor reports the exit.
            self.shutdown().await.ok();
            return Err(e);
        }
        self.relaunch.spec = spec;
        Ok(())
    }

    /// Close the app-server's stdin and wait for it to exit, killing its process group when
    /// it does not in time.
    async fn stop_process(&mut self) {
        let _ = self.wtx.send(WriterMsg::Close);
        if let Some(mut h) = self.monitor.take() {
            if tokio::time::timeout(self.shutdown_timeout, &mut h)
                .await
                .is_err()
            {
                tracing::warn!("codex did not exit after stdin close; killing process group");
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
    }

    async fn signal_group(&self, sig: &str) {
        if let Some(pid) = self.pid {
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
impl HarnessSession for CodexSession {
    fn harness_id(&self) -> Option<&str> {
        self.thread_id.as_deref()
    }

    fn pid(&self) -> Option<u32> {
        self.pid
    }

    async fn send(&mut self, msg: UserMessage) -> Result<()> {
        let thread = self.thread()?.to_string();
        // `/compact` is Codex's own request, not text for the model.
        if msg.text.trim() == "/compact" && msg.attachments.is_empty() {
            self.request("thread/compact/start", json!({"threadId": thread}))
                .await?;
            return Ok(());
        }
        let input = self.input_items(&msg);
        if let Some(turn) = self.active_turn() {
            let r = self
                .request(
                    "turn/steer",
                    json!({"threadId": thread, "expectedTurnId": turn, "input": input}),
                )
                .await;
            match r {
                Ok(_) => return Ok(()),
                // The turn may have ended just now: start a new one below.
                Err(e) => tracing::info!(error = %e, "turn/steer failed; starting a turn"),
            }
        }
        // A worktree made after launch needs a profile that lets git write its git dir.
        let moved = self.turns.lock().ok().and_then(|t| t.cwd.clone());
        if let Some(cwd) = moved.filter(|c| *c != self.relaunch.spec.cwd) {
            if self.needs_relaunch(&cwd) {
                self.relaunch(cwd).await?;
            }
        }
        let mut params = json!({"threadId": thread, "input": input});
        if let Some(m) = &self.model {
            params["model"] = json!(m);
        }
        if let Some(e) = self.effort.as_deref() {
            match codex_effort(e) {
                Some(e) => params["effort"] = json!(e),
                None => tracing::warn!(effort = e, "unknown effort for codex; leaving it unset"),
            }
        }
        // After `enter_worktree` / `exit_worktree` the thread moves to the new directory.
        if let Some(cwd) = self.turns.lock().ok().and_then(|t| t.cwd.clone()) {
            params["cwd"] = json!(cwd);
            // A new cwd rebuilds the sandbox from the thread's legacy settings unless the
            // profile is named again: the carve-outs and the writable `.bare/` would be lost.
            if let Some(name) = &self.permissions {
                params["permissions"] = json!(name);
            }
        }
        let r = self.request("turn/start", params).await?;
        if let Some(id) = r["turn"]["id"].as_str() {
            if let Ok(mut t) = self.turns.lock() {
                // `turn/started` normally set it already; a turn that already finished must not
                // come back to life.
                if t.active.is_none() && t.last_done.as_deref() != Some(id) {
                    t.active = Some(id.to_string());
                }
            }
        }
        Ok(())
    }

    async fn interrupt(&mut self) -> Result<()> {
        let (thread, Some(turn)) = (self.thread()?.to_string(), self.active_turn()) else {
            return Ok(());
        };
        self.request(
            "turn/interrupt",
            json!({"threadId": thread, "turnId": turn}),
        )
        .await
        .map(|_| ())
    }

    /// `task_id` is a subagent's thread id (`SubWorkEvent::TaskRef`): interrupt the turn running
    /// on it. The thread's `turn/completed` (`interrupted`) then ends the sub-work.
    async fn stop_task(&mut self, task_id: &str) -> Result<()> {
        let turn = self
            .turns
            .lock()
            .ok()
            .and_then(|t| t.child_turns.get(task_id).cloned());
        let Some(turn) = turn else {
            return Ok(()); // already finished
        };
        self.request(
            "turn/interrupt",
            json!({"threadId": task_id, "turnId": turn}),
        )
        .await
        .map(|_| ())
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
        self.stop_process().await;
        Ok(())
    }
}

impl Drop for CodexSession {
    fn drop(&mut self) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn exe(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn efforts_map_to_codex_levels() {
        assert_eq!(codex_effort("xhigh"), Some("xhigh"));
        assert_eq!(codex_effort(" Max "), Some("max"));
        assert_eq!(codex_effort("ultra"), Some("ultra"));
        assert_eq!(codex_effort("turbo"), None);
    }

    #[test]
    fn discovery_prefers_path_then_system_bundle_then_user_bundle() {
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("bin");
        let sys = t.path().join("sys/codex");
        let home = t.path().join("home");
        let user = home.join(APP_BUNDLE_SUFFIX);
        let find =
            || discover_codex_bin_in(Some(bin.clone().into_os_string()), Some(home.clone()), &sys);
        assert_eq!(find(), None);
        exe(&user);
        assert_eq!(find(), Some(user.clone()));
        exe(&sys);
        assert_eq!(find(), Some(sys.clone()));
        exe(&bin.join("codex"));
        assert_eq!(find(), Some(bin.join("codex")));
        // A non-executable file is skipped.
        std::fs::set_permissions(bin.join("codex"), std::fs::Permissions::from_mode(0o644))
            .unwrap();
        assert_eq!(find(), Some(sys));
    }

    #[test]
    fn a_configured_codex_bin_is_a_path_or_a_name_on_path() {
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("mycodex");
        assert_eq!(resolve_codex_bin(bin.to_str().unwrap()), None);
        exe(&bin);
        assert_eq!(resolve_codex_bin(bin.to_str().unwrap()), Some(bin.clone()));
        // A bare name is looked up on PATH, never in the working directory.
        assert_eq!(resolve_codex_bin("no-such-codex-binary-xyz"), None);
    }

    #[test]
    fn thread_config_overlays_the_per_session_hook() {
        let mut cfg = CodexConfig::new("codex");
        cfg.thread_config
            .insert("mcp_servers".into(), json!({"a": 1}));
        cfg.thread_config.insert("x".into(), json!(1));
        let spec = SessionSpec::new(
            "/w",
            orochi_core::SessionId::new(),
            orochi_core::TaskId::new(),
        );
        assert_eq!(
            cfg.thread_config(&spec),
            json!({"mcp_servers": {"a": 1}, "x": 1})
        );
        cfg.thread_config_fn = Some(ConfigFn(Arc::new(|s: &SessionSpec| {
            let mut m = Map::new();
            m.insert("x".into(), json!(s.session_id.as_str()));
            m
        })));
        let c = cfg.thread_config(&spec);
        assert_eq!(c["x"], json!(spec.session_id.as_str()));
        assert_eq!(c["mcp_servers"], json!({"a": 1}));
    }

    #[test]
    fn an_untrusted_workspace_keeps_its_commands_from_any_ssh_agent() {
        let mut cfg = CodexConfig::new("codex");
        cfg.thread_config.insert(
            "shell_environment_policy".into(),
            json!({"inherit": "all", "set": {"KEEP": "1"}}),
        );
        let adapter = CodexAdapter::new(cfg);
        let prof = permission_profile("auto").unwrap();
        let p = adapter.thread_params(&spec_with(|s| s.untrusted_workspace = true), &prof);
        let c = &p["config"];
        assert_eq!(c["allow_login_shell"], false);
        assert_eq!(c["features"]["shell_snapshot"], false);
        assert_eq!(
            c["shell_environment_policy"],
            json!({
                "inherit": "all",
                "experimental_use_profile": false,
                "set": {
                    "KEEP": "1",
                    "SSH_AUTH_SOCK": "",
                    "GIT_SSH_COMMAND": "ssh -o IdentityAgent=none",
                },
            })
        );
        let own = adapter.thread_params(&spec_with(|_| {}), &prof);
        assert!(own["config"].get("allow_login_shell").is_none());
        assert!(own["config"].get("features").is_none());
    }

    #[test]
    fn thread_params_carry_the_permission_profile() {
        let adapter = CodexAdapter::new(CodexConfig::new("codex"));
        let mut spec = SessionSpec::new(
            "/w",
            orochi_core::SessionId::new(),
            orochi_core::TaskId::new(),
        );
        spec.model = Some("m".into());
        spec.append_system_prompt = Some("be brief".into());
        let p = adapter.thread_params(&spec, &permission_profile("auto").unwrap());
        assert_eq!(p["approvalsReviewer"], "auto_review");
        assert_eq!(p["approvalPolicy"], "on-request");
        assert_eq!(p["sandbox"], "workspace-write");
        assert_eq!(p["developerInstructions"], "be brief");
        assert_eq!(p["model"], "m");
        assert_eq!(p["cwd"], "/w");
    }

    fn spec_with(f: impl FnOnce(&mut SessionSpec)) -> SessionSpec {
        let mut spec = SessionSpec::new(
            "/r/wt/01",
            orochi_core::SessionId::new(),
            orochi_core::TaskId::new(),
        );
        f(&mut spec);
        spec
    }

    #[test]
    fn thread_params_without_protected_paths_use_the_sandbox_field() {
        let adapter = CodexAdapter::new(CodexConfig::new("codex"));
        let p = adapter.thread_params(&spec_with(|_| {}), &permission_profile("manual").unwrap());
        assert_eq!(p["sandbox"], "workspace-write");
        assert!(p["config"].get("default_permissions").is_none());
        assert_eq!(
            p["config"]["projects"]["/r/wt/01"]["trust_level"],
            "trusted"
        );
    }

    #[test]
    fn protected_paths_move_the_sandbox_into_a_profile() {
        let mut cfg = CodexConfig::new("codex");
        cfg.protected_paths = vec!["/data/run/**".into()];
        // Paths that do not exist (macOS); Linux lists only existing ones.
        cfg.existing_paths_only = false;
        let adapter = CodexAdapter::new(cfg);
        let spec = spec_with(|s| {
            s.edit_protected_paths = vec!["/r/.orochi/**".into(), "/r/.bare/**".into()];
            s.add_dirs = vec!["/att".into()];
        });
        let p = adapter.thread_params(&spec, &permission_profile("auto").unwrap());
        // Codex ignores a profile when `sandbox` is set.
        assert!(p.get("sandbox").is_none());
        assert_eq!(p["config"]["default_permissions"], "orochi");
        let fs = &p["config"]["permissions"]["orochi"]["filesystem"];
        assert_eq!(fs["/r/.orochi"], "read");
        assert_eq!(fs["/r/.bare"], "read");
        assert_eq!(fs["/data/run"], "deny");
        assert_eq!(fs["/att"], "read");
        assert_eq!(
            p["config"]["permissions"]["orochi"]["extends"],
            ":workspace"
        );
        // bypass keeps full access, minus the protected paths.
        let b = adapter.thread_params(&spec, &permission_profile("bypassPermissions").unwrap());
        assert!(b.get("sandbox").is_none());
        assert_eq!(
            b["config"]["permissions"]["orochi"]["filesystem"][":root"],
            "write"
        );
        assert_eq!(
            b["config"]["permissions"]["orochi"]["filesystem"]["/r/.orochi"],
            "read"
        );
    }

    #[test]
    fn untrusted_workspace_marks_the_project_untrusted() {
        let adapter = CodexAdapter::new(CodexConfig::new("codex"));
        let spec = spec_with(|s| s.untrusted_workspace = true);
        let p = adapter.thread_params(&spec, &permission_profile("manual").unwrap());
        assert_eq!(
            p["config"]["projects"]["/r/wt/01"]["trust_level"],
            "untrusted"
        );
        // A trusted task is marked trusted explicitly, so Codex does not write the trust
        // entry into the user's config itself.
        let own = adapter.thread_params(&spec_with(|_| {}), &permission_profile("manual").unwrap());
        assert_eq!(
            own["config"]["projects"]["/r/wt/01"]["trust_level"],
            "trusted"
        );
        // Network follows the config, except in someone else's checkout.
        let mut net = CodexConfig::new("codex");
        net.network = true;
        net.protected_paths = vec!["/d/run/**".into()];
        let adapter = CodexAdapter::new(net);
        let prof = permission_profile("manual").unwrap();
        let own = adapter.thread_params(&spec_with(|_| {}), &prof);
        assert_eq!(
            own["config"]["permissions"]["orochi"]["network"]["enabled"],
            true
        );
        let pr = adapter.thread_params(&spec_with(|s| s.untrusted_workspace = true), &prof);
        assert_eq!(
            pr["config"]["permissions"]["orochi"]["network"]["enabled"],
            false
        );
        let own =
            CodexAdapter::new(CodexConfig::new("codex")).thread_params(&spec_with(|_| {}), &prof);
        assert_eq!(
            own["config"]["sandbox_workspace_write"],
            serde_json::Value::Null
        );
        // CLAUDE.md stands in for a missing AGENTS.md, except in someone else's checkout.
        assert_eq!(
            own["config"]["project_doc_fallback_filenames"],
            json!(["CLAUDE.md"])
        );
        assert!(p["config"].get("project_doc_fallback_filenames").is_none());
    }

    #[test]
    fn full_access_has_the_network_only_in_a_trusted_checkout() {
        let bypass = permission_profile("bypassPermissions").unwrap();
        for (configured, protected) in [(false, true), (true, true), (false, false)] {
            let mut cfg = CodexConfig::new("codex");
            cfg.network = configured;
            if protected {
                cfg.protected_paths = vec!["/d/run/**".into()];
            }
            let adapter = CodexAdapter::new(cfg);
            let pr = adapter.thread_params(&spec_with(|s| s.untrusted_workspace = true), &bypass);
            // Through a profile: `danger-full-access` itself cannot turn the network off.
            assert!(pr.get("sandbox").is_none(), "{configured} {protected}");
            assert_eq!(
                pr["config"]["permissions"]["orochi"]["network"]["enabled"],
                false
            );
            if protected {
                let own = adapter.thread_params(&spec_with(|_| {}), &bypass);
                assert_eq!(
                    own["config"]["permissions"]["orochi"]["network"]["enabled"],
                    true
                );
            }
        }
    }

    #[test]
    fn the_orochi_mcp_server_joins_the_thread_config() {
        let mut cfg = CodexConfig::new("codex");
        cfg.orochi_binary = Some("/bin/orochi".into());
        cfg.daemon_url = "http://127.0.0.1:7878".into();
        cfg.thread_config
            .insert("mcp_servers".into(), json!({"mine": {"command": "x"}}));
        let spec = spec_with(|s| s.token_file = Some("/run/s.token".into()));
        let c = cfg.thread_config(&spec);
        assert_eq!(c["mcp_servers"]["mine"]["command"], "x");
        let o = &c["mcp_servers"]["orochi"];
        assert_eq!(o["command"], "/bin/orochi");
        assert_eq!(o["args"][4], "http://127.0.0.1:7878");
        assert_eq!(o["args"][6], "/run/s.token");
        assert_eq!(o["tools"]["todo_write"]["approval_mode"], "approve");
        // Without a binary there is no server.
        cfg.orochi_binary = None;
        assert!(cfg.thread_config(&spec)["mcp_servers"]
            .get("orochi")
            .is_none());
    }
}
