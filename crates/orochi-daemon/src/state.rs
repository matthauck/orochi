//! Shared daemon state.

use crate::bus::EventBus;
use crate::error::{ApiError, ApiResult};
use crate::notify::NotifyHub;
use crate::supervisor::SessionHandle;
use orochi_core::{Config, Decision, Event, PermissionId, TaskId};
use orochi_harness::Harness;
use orochi_store::Store;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

/// Lock a std mutex, ignoring poisoning (we never hold it across awaits or panics).
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a user (or the system) decided for a permission request.
#[derive(Debug, Clone)]
pub struct Resolution {
    pub decision: Decision,
    pub message: Option<String>,
    /// Tool input to run with instead of the requested one (`AskUserQuestion` answers).
    pub updated_input: Option<serde_json::Value>,
}

/// Paths and URLs the daemon advertises (to child processes and clients).
#[derive(Debug, Clone)]
pub struct DaemonInfo {
    pub data_dir: PathBuf,
    pub socket_path: PathBuf,
    /// Base URL children use to reach the daemon, e.g. `http://127.0.0.1:7878`.
    pub url: String,
    pub web_dir: Option<PathBuf>,
}

impl DaemonInfo {
    /// Per-session generated files: MCP config, system prompt, agent token.
    pub fn run_dir(&self) -> PathBuf {
        self.data_dir.join("run")
    }

    /// The file holding a running session's agent token (`<data_dir>/run/<session>.token`,
    /// 0600), which its MCP server and hooks read. Written at each launch, removed at the end.
    pub fn session_token_path(&self, session: &orochi_core::SessionId) -> PathBuf {
        self.run_dir().join(format!("{session}.token"))
    }
}

/// Root pids of the agent sessions this daemon is running. A socket peer descending from one
/// of them is an agent, not the user (see `require_token`).
#[derive(Default)]
pub struct AgentPids(Mutex<std::collections::HashSet<u32>>);

impl AgentPids {
    /// Register a session root. The daemon's own pid is never registered (that would lock the
    /// daemon out of its own API).
    pub fn insert(&self, pid: u32) -> bool {
        if pid == std::process::id() {
            return false;
        }
        lock(&self.0).insert(pid);
        true
    }

    /// Register without the own-pid guard (tests run the daemon inside the test process).
    fn insert_unchecked(&self, pid: u32) {
        lock(&self.0).insert(pid);
    }

    pub fn remove(&self, pid: u32) {
        lock(&self.0).remove(&pid);
    }

    /// The first of `chain` (a peer's pid and its parents) that is a live agent root.
    pub fn find_in(&self, chain: &[u32]) -> Option<u32> {
        let set = lock(&self.0);
        chain.iter().copied().find(|p| set.contains(p))
    }
}

pub struct AppState {
    /// Live agent session root pids; see [`AgentPids`].
    pub(crate) agent_pids: AgentPids,
    /// Current config; swap with [`AppState::set_config`], read with [`AppState::config`].
    config: std::sync::RwLock<Arc<Config>>,
    pub store: Store,
    pub bus: EventBus,
    pub harness: Arc<dyn Harness>,
    /// Additional harnesses by name (`claude-tmux`); `harness` serves `claude`.
    pub(crate) extra_harnesses: Mutex<HashMap<String, Arc<dyn Harness>>>,
    /// Model suggestions (built-ins plus what a backend reported at runtime).
    pub models: orochi_core::ModelCatalog,
    pub info: DaemonInfo,
    pub(crate) sessions: Mutex<HashMap<TaskId, Arc<SessionHandle>>>,
    pub(crate) waiters: Mutex<HashMap<PermissionId, oneshot::Sender<Resolution>>>,
    /// `AskUserQuestion` input with the user's answers, staged until the permission resolves.
    pub(crate) perm_answers: Mutex<HashMap<PermissionId, serde_json::Value>>,
    pub(crate) watchers: Mutex<HashMap<TaskId, JoinHandle<()>>>,
    pub(crate) snapshot_locks: Mutex<HashMap<TaskId, Arc<tokio::sync::Mutex<()>>>>,
    /// Serializes slot leasing / queue dispatch.
    pub(crate) queue_lock: tokio::sync::Mutex<()>,
    /// Serializes creating / updating the shared main checkouts.
    pub(crate) main_lock: tokio::sync::Mutex<()>,
    /// When each repo's shared main checkout was last refreshed from origin (throttles the
    /// refresh a turn at the clone root starts).
    pub(crate) main_refreshed: Mutex<HashMap<orochi_core::RepoId, std::time::Instant>>,
    /// The default branches the daemon fetched for itself ([`crate::trusted_default`]).
    pub(crate) trusted_defaults:
        Mutex<HashMap<orochi_core::RepoId, Arc<crate::trusted_default::Tracked>>>,
    /// One `PUT /api/config/pr_commands` edits config.toml at a time.
    pub(crate) config_write_lock: tokio::sync::Mutex<()>,
    /// Serializes enter/exit-worktree calls (idempotent per task).
    pub(crate) enter_lock: tokio::sync::Mutex<()>,
    /// Serializes session process spawning.
    pub(crate) spawn_lock: tokio::sync::Mutex<()>,
    /// Tasks whose first session is still being prepared (slot, PR fetch, spawn with the first
    /// prompt). A message sent meanwhile waits for it instead of starting a rival session.
    pub(crate) activating: Mutex<HashMap<TaskId, watch::Receiver<()>>>,
    /// Messages sent while their task was still activating, `(transcript seq, text)` in send
    /// order: recorded as `queued` at once and handed to the session's held queue when it exists.
    pub(crate) pre_held: Mutex<HashMap<TaskId, Vec<(u64, String)>>>,
    /// Messages sent to go out when the usage window resets, by task: `(seq, text)` until
    /// their time comes ([`crate::deferred`]).
    pub(crate) deferred: Mutex<HashMap<TaskId, Vec<(u64, String)>>>,
    /// Test hook: when set, a task's start waits for a permit of this semaphore before it begins
    /// (so tests can observe the `starting` phase deterministically). Never set in production.
    pub start_gate: Mutex<Option<Arc<tokio::sync::Semaphore>>>,
    /// Test hook: when set, a background clone waits for a permit of this semaphore before it
    /// does any git work (so tests can observe the `cloning` state). Never set in production.
    pub clone_gate: Mutex<Option<Arc<tokio::sync::Semaphore>>>,
    /// Test hook: when set, deleting a trimmed slot's directory waits for a permit of this
    /// semaphore. Never set in production.
    pub purge_gate: Mutex<Option<Arc<tokio::sync::Semaphore>>>,
    /// Repos with a slot acquisition in progress (count); trimming skips them so it never
    /// removes a slot a starting task is about to take.
    pub(crate) acquiring: Mutex<HashMap<orochi_core::RepoId, usize>>,
    /// Repos being cloned in the background: live progress and a completion signal.
    pub(crate) clones: Mutex<HashMap<orochi_core::RepoId, crate::repos::CloneEntry>>,
    /// Serializes `POST /comments/send` so a comment is never sent twice.
    pub(crate) comment_send_lock: tokio::sync::Mutex<()>,
    /// Enabled forges (M3).
    pub(crate) forges: Mutex<Vec<Arc<crate::forge::ForgeRuntime>>>,
    /// Push notification hub (M3), if started.
    pub(crate) notify: Mutex<Option<NotifyHub>>,
    /// Loaded `rules.toml` (M4); empty until [`AppState::reload_rules`].
    pub(crate) rules: Mutex<Arc<crate::rule_engine::RuleSet>>,
    /// Feed of forge events to the rule engine, once started.
    /// Debounced rule firings waiting for a quiet period: key `rule|PR` -> (latest event, due,
    /// latest allowed due: the cap from the first event).
    pub(crate) rule_pending: Mutex<
        std::collections::HashMap<
            String,
            (
                crate::rule_engine::ForgeNote,
                tokio::time::Instant,
                tokio::time::Instant,
            ),
        >,
    >,
    pub(crate) rule_tx:
        Mutex<Option<tokio::sync::mpsc::UnboundedSender<crate::rule_engine::ForgeNote>>>,
    /// Hint bursts (octobot, webhooks) waiting to go quiet before their PR refresh, keyed
    /// (forge id, case-folded PR). See [`crate::refresh`].
    pub(crate) webhook_pending:
        Mutex<std::collections::HashMap<(String, orochi_forge::PrRef), crate::refresh::Pending>>,
    /// The running check-run follow-up of each PR (see [`crate::refresh`]).
    pub(crate) check_watches:
        Mutex<std::collections::HashMap<(String, orochi_forge::PrRef), tokio::task::AbortHandle>>,
    /// Skill / slash-command names from the latest `init`, per task and per repo (for tasks that
    /// have no session yet). In memory; a restart falls back to a scan of `.claude` dirs.
    pub(crate) task_commands: Mutex<HashMap<TaskId, orochi_core::InitCommands>>,
    pub(crate) repo_commands: Mutex<HashMap<orochi_core::RepoId, orochi_core::InitCommands>>,
    /// Claude config dir override for the completions scan (default `$CLAUDE_CONFIG_DIR` / `~/.claude`).
    pub(crate) claude_config_dir: Mutex<Option<std::path::PathBuf>>,
    /// Per-session agent tokens (see [`crate::auth::AgentTokens`]): accepted on `/internal/*`
    /// only, so an agent cannot call `/api/*` (approve its own permissions, ...), and only as
    /// their own session.
    pub(crate) agent_tokens: crate::auth::AgentTokens,
    /// Running `!` shell commands.
    pub(crate) shell_runs: Mutex<HashMap<orochi_core::ShellRunId, crate::shell::ShellHandle>>,
    /// Each task's terminal (the Terminal tab), started on first open.
    pub(crate) terminals: Mutex<HashMap<TaskId, Arc<crate::terminal::Term>>>,
    /// Held while a terminal starts, so two clients opening one at once share it.
    pub(crate) terminal_start: tokio::sync::Mutex<()>,
    /// Most terminals open at once ([`crate::terminal::MAX_TERMINALS`]; tests lower it).
    pub terminal_limit: std::sync::atomic::AtomicUsize,
    /// The user's login-shell environment, the base for agent sessions and `!` commands.
    /// Inactive until [`crate::run`] activates it, so tests stay hermetic.
    pub user_env: Arc<crate::userenv::UserEnv>,
    /// Draining: a restart is pending (`POST /api/drain`). In memory only.
    pub(crate) drain: Mutex<Option<crate::drain::DrainInfo>>,
    /// The host's Claude login status cache and remote login flow ([`crate::claude_auth`]).
    pub(crate) claude_auth: crate::claude_auth::ClaudeAuthState,
    /// The host's Codex login status cache and sign-in flow ([`crate::codex_auth`]).
    pub(crate) codex_auth: crate::codex_auth::CodexAuthState,
    /// ssh keys the daemon holds (octobot, `[ssh_agent]`), see [`crate::keyring`].
    pub keys: crate::keyring::Keyring,
    /// Per-task ssh agent sockets (`[ssh_agent]`), see [`crate::ssh_agent`].
    pub(crate) ssh_agent: crate::ssh_agent::AgentSockets,
    /// The shared Bazel pool's executor and status ([`crate::bazel_pool`]).
    pub(crate) bazel_pool: crate::bazel_pool::PoolState,
    /// The jobserver broker shared by all tasks' builds ([`crate::jobserver`]).
    pub(crate) jobserver: crate::jobserver::JobserverState,
    /// Per-session cgroup scopes on Linux ([`crate::cgroups`]).
    pub(crate) scopes: crate::cgroups::ScopeState,
    /// The memory gate for builds ([`crate::build_gate`]).
    pub(crate) gate: crate::build_gate::GateState,
    /// Tasks whose agent is held in a `ci_status` wait; a user message releases the wait
    /// ([`crate::ci_status`]).
    pub(crate) ci_waits: Mutex<HashMap<orochi_core::TaskId, Arc<tokio::sync::Notify>>>,
    /// Tasks whose `ci_status` wait a message released, until the agent shows it moved on (a
    /// tool other than `ci_status`, or the turn ends). Claude hands the agent a steered message
    /// only at a tool boundary, so it may call `ci_status` again before reading it: such a
    /// call returns at once instead of holding the message back ([`crate::ci_status`]).
    pub(crate) ci_released: Mutex<std::collections::HashSet<orochi_core::TaskId>>,
    /// Per task, the PR head whose settled CI result `ci_status` last gave the agent: a turn
    /// that ends `waiting` after it knew the result is not woken for it ([`crate::ci_status`]).
    pub(crate) ci_reported: Mutex<HashMap<orochi_core::TaskId, String>>,
    /// Accepted messages (task, transcript seq) typed while the plan's extra-usage credits
    /// were already in use: the turn that carries one may spend them (`pause_on_overage`).
    /// Taken when it goes to the agent, dropped when it is withdrawn.
    pub(crate) overage_consent: Mutex<std::collections::HashSet<(orochi_core::TaskId, u64)>>,
    /// `true` from [`crate::run`] serving the API until `recover_state` has cleaned up what the
    /// last daemon left (stale turns, permissions, queued messages): a message that arrives in
    /// between waits for it before it spawns a session ([`AppState::wait_recovered`]).
    pub(crate) recovering: watch::Sender<bool>,
    /// When each task's agent process was last restarted after failing to start
    /// ([`crate::supervisor`], `START_RETRY_EVERY`).
    pub(crate) start_retries: Mutex<HashMap<orochi_core::TaskId, std::time::Instant>>,
    /// Where session temp directories are, in place of Claude Code's own root (tests;
    /// [`crate::agent_tmp`]).
    pub agent_tmp_root: Mutex<Option<PathBuf>>,
    /// Size of a task's session temp directory when its agent was last asked to tidy it.
    pub(crate) agent_tmp_asked: Mutex<HashMap<orochi_core::TaskId, u64>>,
    /// `claude update` bookkeeping ([`crate::claude_update`]).
    pub(crate) claude_update: crate::claude_update::UpdateState,
    /// Side jobs may run the real `claude` CLI (updates, auto titles): only the real daemon
    /// turns this on, so tests never run the binary.
    pub(crate) claude_side_jobs: AtomicBool,
    pub shutting_down: AtomicBool,
    /// Flips to `true` when the servers should stop (closes WebSockets).
    pub shutdown: watch::Sender<bool>,
    /// `POST /api/shutdown` (`orochi stop`) asks [`crate::run`] to shut down like SIGTERM.
    pub stop_requested: tokio::sync::Notify,
    /// Client session tokens (in memory only; see [`crate::client_sessions`]).
    pub client_sessions: crate::client_sessions::ClientSessions,
}

impl AppState {
    pub fn new(
        config: Config,
        store: Store,
        harness: Arc<dyn Harness>,
        info: DaemonInfo,
    ) -> Arc<Self> {
        store.set_settings_config(config.clone());
        let resolver_store = store.clone();
        Arc::new_cyclic(|weak: &std::sync::Weak<Self>| {
            let w = weak.clone();
            resolver_store.set_capability_resolver(Arc::new(move |task, session_harness| {
                let s = w.upgrade()?;
                let name = match session_harness {
                    Some(h) => h.to_string(),
                    None => s.harness_name_quick(task),
                };
                let caps = s.harness_capabilities(&name)?;
                Some((name, caps))
            }));
            Self {
                config: std::sync::RwLock::new(Arc::new(config)),
                store,
                bus: EventBus::default(),
                harness,
                extra_harnesses: Mutex::new(HashMap::new()),
                models: Default::default(),
                agent_pids: AgentPids::default(),
                info,
                sessions: Mutex::new(HashMap::new()),
                waiters: Mutex::new(HashMap::new()),
                perm_answers: Mutex::new(HashMap::new()),
                watchers: Mutex::new(HashMap::new()),
                snapshot_locks: Mutex::new(HashMap::new()),
                queue_lock: tokio::sync::Mutex::new(()),
                main_lock: tokio::sync::Mutex::new(()),
                main_refreshed: Mutex::new(HashMap::new()),
                trusted_defaults: Mutex::new(HashMap::new()),
                config_write_lock: tokio::sync::Mutex::new(()),
                enter_lock: tokio::sync::Mutex::new(()),
                spawn_lock: tokio::sync::Mutex::new(()),
                activating: Mutex::new(HashMap::new()),
                pre_held: Mutex::new(HashMap::new()),
                deferred: Mutex::new(HashMap::new()),
                start_gate: Mutex::new(None),
                clone_gate: Mutex::new(None),
                purge_gate: Mutex::new(None),
                acquiring: Mutex::new(HashMap::new()),
                clones: Mutex::new(HashMap::new()),
                comment_send_lock: tokio::sync::Mutex::new(()),
                forges: Mutex::new(Vec::new()),
                notify: Mutex::new(None),
                rules: Mutex::new(Arc::new(Default::default())),
                rule_tx: Mutex::new(None),
                rule_pending: Mutex::new(Default::default()),
                webhook_pending: Mutex::new(Default::default()),
                check_watches: Mutex::new(Default::default()),
                ci_waits: Mutex::new(Default::default()),
                ci_released: Mutex::new(Default::default()),
                ci_reported: Mutex::new(Default::default()),
                overage_consent: Mutex::new(Default::default()),
                recovering: watch::channel(false).0,
                agent_tmp_root: Mutex::new(None),
                agent_tmp_asked: Mutex::new(HashMap::new()),
                start_retries: Mutex::new(HashMap::new()),
                claude_update: Default::default(),
                claude_side_jobs: AtomicBool::new(false),
                task_commands: Mutex::new(HashMap::new()),
                claude_config_dir: Mutex::new(None),
                repo_commands: Mutex::new(HashMap::new()),
                agent_tokens: Default::default(),
                shell_runs: Mutex::new(HashMap::new()),
                terminals: Mutex::new(HashMap::new()),
                terminal_start: tokio::sync::Mutex::new(()),
                terminal_limit: std::sync::atomic::AtomicUsize::new(crate::terminal::MAX_TERMINALS),
                user_env: Arc::new(crate::userenv::UserEnv::new()),
                drain: Mutex::new(None),
                claude_auth: Default::default(),
                codex_auth: Default::default(),
                keys: Default::default(),
                ssh_agent: Default::default(),
                bazel_pool: Default::default(),
                jobserver: Default::default(),
                scopes: Default::default(),
                gate: Default::default(),
                shutting_down: AtomicBool::new(false),
                shutdown: watch::channel(false).0,
                stop_requested: tokio::sync::Notify::new(),
                client_sessions: crate::client_sessions::ClientSessions::new(),
            }
        })
    }

    /// [`AppState::new`] plus a `full` client session with a caller-chosen `token`, so tests
    /// can talk to the router with a fixed bearer token. Not for production: real tokens are
    /// random and minted over `POST /api/client-sessions`.
    #[doc(hidden)]
    pub fn with_session(
        config: Config,
        store: Store,
        harness: Arc<dyn Harness>,
        token: String,
        info: DaemonInfo,
    ) -> Arc<Self> {
        let s = Self::new(config, store, harness, info);
        s.client_sessions
            .mint(&token, "test", crate::client_sessions::Scope::Full);
        s
    }

    /// Test hook: treat `pid` (e.g. the test process's own) as the root of an agent session.
    #[doc(hidden)]
    pub fn register_agent_pid_for_test(&self, pid: u32) {
        self.agent_pids.insert_unchecked(pid);
    }

    /// Test hook: undo [`AppState::register_agent_pid_for_test`].
    #[doc(hidden)]
    pub fn unregister_agent_pid_for_test(&self, pid: u32) {
        self.agent_pids.remove(pid);
    }

    /// Test hook: how many hints that a subtask stopped are kept for `task`
    /// ([`crate::parent_hint`]).
    #[doc(hidden)]
    pub async fn parent_hints_for_test(&self, task: &orochi_core::TaskId) -> usize {
        self.store.count_parent_hints(task).await.unwrap_or(0) as usize
    }

    /// Test hook: the agent token of `session`'s current launch (read from its token file), or
    /// a fresh one when it is not running.
    #[doc(hidden)]
    pub fn session_token_for_test(&self, session: &orochi_core::SessionId) -> String {
        crate::auth::read_token(&self.info.session_token_path(session))
            .ok()
            .filter(|t| self.agent_tokens.resolve(t).is_some())
            .unwrap_or_else(|| self.agent_tokens.mint(session))
    }

    /// Test hook: the agent token an `/internal/*` request with `body` would carry: that of its
    /// `session_id`, else of its `task_id`'s latest session, else one for a made-up session.
    #[doc(hidden)]
    pub async fn agent_token_for_body_for_test(&self, body: Option<&serde_json::Value>) -> String {
        let field = |k: &str| body.and_then(|b| b.get(k)).and_then(|v| v.as_str());
        let session = match (field("session_id"), field("task_id")) {
            (Some(s), _) => Some(orochi_core::SessionId(s.to_string())),
            (None, Some(t)) => self
                .store
                .latest_session_for_task(&TaskId(t.to_string()))
                .await
                .ok()
                .flatten()
                .map(|s| s.id),
            _ => None,
        };
        let session = session.unwrap_or_else(|| orochi_core::SessionId("test-session".into()));
        self.session_token_for_test(&session)
    }

    /// Test hook: mint an agent token for `session` without launching it.
    #[doc(hidden)]
    pub fn mint_agent_token_for_test(&self, session: &orochi_core::SessionId) -> String {
        self.agent_tokens.mint(session)
    }

    /// Snapshot of the current config (cheap; never hold across a reload expectation).
    pub fn config(&self) -> Arc<Config> {
        self.config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Replace the config (and the copy the store uses to resolve task settings).
    pub fn set_config(&self, config: Config) {
        self.store.set_settings_config(config.clone());
        *self.config.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(config);
    }

    /// Register an additional harness under `name` (e.g. `claude-tmux`).
    pub fn register_harness(&self, name: &str, h: Arc<dyn Harness>) {
        lock(&self.extra_harnesses).insert(name.to_string(), h);
    }

    /// The harness for a session's `harness` name; `claude` is the default one.
    pub fn harness_for(&self, name: &str) -> ApiResult<Arc<dyn Harness>> {
        if let Some(h) = lock(&self.extra_harnesses).get(name) {
            return Ok(h.clone());
        }
        if name == "claude" {
            return Ok(self.harness.clone());
        }
        if name == orochi_harness::CODEX_HARNESS_NAME {
            return Err(ApiError::BadRequest(
                "the codex harness is not available in this daemon".into(),
            ));
        }
        Err(ApiError::BadRequest(format!(
            "harness {name:?} is not available"
        )))
    }

    /// What the named harness supports; `None` when it is not registered.
    pub fn harness_capabilities(&self, name: &str) -> Option<orochi_core::HarnessCapabilities> {
        self.harness_for(name).ok().map(|h| h.capabilities())
    }

    /// The catalog's models whose backend this daemon has: no `codex` registered means no
    /// OpenAI models, so clients never offer one that would fail to start. Computed per
    /// call, so it follows registration.
    pub fn available_models(&self) -> Vec<orochi_core::ModelInfo> {
        let codex = self
            .harness_capabilities(orochi_harness::CODEX_HARNESS_NAME)
            .is_some();
        self.models
            .list()
            .into_iter()
            .filter(|m| codex || m.vendor != orochi_core::Vendor::OpenAi)
            .collect()
    }

    /// Capabilities of every registered harness, by name (`GET /api/options`).
    pub fn all_harness_capabilities(&self) -> serde_json::Value {
        let mut m = serde_json::Map::new();
        m.insert(
            "claude".into(),
            serde_json::to_value(self.harness.capabilities()).unwrap_or_default(),
        );
        for (k, h) in lock(&self.extra_harnesses).iter() {
            m.insert(
                k.clone(),
                serde_json::to_value(h.capabilities()).unwrap_or_default(),
            );
        }
        serde_json::Value::Object(m)
    }

    /// Install the notification hub (producers find it via [`AppState::notifier`]).
    pub fn set_notifier(&self, hub: NotifyHub) {
        *lock(&self.notify) = Some(hub);
    }

    pub fn notifier(&self) -> Option<NotifyHub> {
        lock(&self.notify).clone()
    }

    pub fn publish(&self, ev: Event) {
        self.bus.publish(ev);
    }

    /// Publish `task_updated` with the current derived view.
    pub async fn emit_task_updated(&self, task_id: &TaskId) -> ApiResult<()> {
        let task = self.store.get_task_view(task_id).await?;
        self.publish(Event::TaskUpdated { task });
        Ok(())
    }

    /// Set (or with `None` clear) the task's start phase and publish `task_updated`.
    pub(crate) async fn set_start_phase(
        &self,
        task_id: &TaskId,
        phase: Option<orochi_core::StartPhase>,
    ) {
        if self.store.starting_phase(task_id) == phase {
            return;
        }
        self.store.set_starting(task_id, phase);
        self.emit_task_updated_quiet(task_id).await;
    }

    /// The task's sub-work tracker changed: persist it (so a restart can report what it killed)
    /// and publish `task_updated`.
    pub async fn subwork_changed(&self, task_id: &TaskId) {
        if let Err(e) = self.store.save_subwork(task_id).await {
            tracing::warn!(%task_id, error = %e, "persist sub-work failed");
        }
        self.emit_task_updated_quiet(task_id).await;
    }

    /// Best-effort variant for background paths.
    pub async fn emit_task_updated_quiet(&self, task_id: &TaskId) {
        if let Err(e) = self.emit_task_updated(task_id).await {
            tracing::warn!(%task_id, error = %e, "emit task_updated failed");
        }
    }

    pub async fn audit(&self, kind: &str, subject: Option<&str>, detail: serde_json::Value) {
        if let Err(e) = self.store.append_audit(kind, subject, &detail).await {
            tracing::warn!(kind, error = %e, "audit append failed");
        }
    }

    pub(crate) fn snapshot_lock(&self, task_id: &TaskId) -> Arc<tokio::sync::Mutex<()>> {
        lock(&self.snapshot_locks)
            .entry(task_id.clone())
            .or_default()
            .clone()
    }

    pub fn session_handle(&self, task_id: &TaskId) -> Option<Arc<SessionHandle>> {
        lock(&self.sessions).get(task_id).cloned()
    }

    /// Append a system transcript entry and broadcast it.
    pub async fn system_note(
        &self,
        task_id: &TaskId,
        session_id: Option<&orochi_core::SessionId>,
        level: orochi_core::transcript::SystemLevel,
        text: impl Into<String>,
    ) {
        match self
            .store
            .append_transcript(
                task_id,
                session_id,
                orochi_core::TranscriptKind::System {
                    level,
                    text: text.into(),
                },
            )
            .await
        {
            Ok(entry) => self.publish(Event::TranscriptAppended { entry }),
            Err(e) => tracing::warn!(error = %e, "system note failed"),
        }
    }

    pub async fn task_not_done(&self, task_id: &TaskId) -> ApiResult<orochi_core::Task> {
        let task = self.store.get_task(task_id).await?;
        if task.done_at.is_some() {
            return Err(ApiError::Conflict(format!("task {task_id} is done")));
        }
        Ok(task)
    }
}

/// Marks a task as activating; dropping it (activation done or failed) wakes the waiters.
pub(crate) struct ActivationGuard {
    state: Arc<AppState>,
    task: TaskId,
    _tx: watch::Sender<()>,
}

impl Drop for ActivationGuard {
    fn drop(&mut self) {
        lock(&self.state.activating).remove(&self.task);
        // Safety net: explicit paths clear the phase (and tell clients) earlier.
        self.state.store.set_starting(&self.task, None);
    }
}

impl AppState {
    pub(crate) fn begin_activation(self: &Arc<Self>, task: &TaskId) -> ActivationGuard {
        let (tx, rx) = watch::channel(());
        lock(&self.activating).insert(task.clone(), rx);
        ActivationGuard {
            state: self.clone(),
            task: task.clone(),
            _tx: tx,
        }
    }

    /// Is `task`'s first session still being prepared?
    pub(crate) fn is_activating(&self, task: &TaskId) -> bool {
        lock(&self.activating).contains_key(task)
    }

    /// Returns once startup recovery has cleaned up (immediately outside of startup).
    pub(crate) async fn wait_recovered(&self) {
        let mut rx = self.recovering.subscribe();
        let _ = rx.wait_for(|r| !*r).await;
    }

    /// Returns once `task` is no longer being activated (immediately if it is not).
    pub(crate) async fn wait_activation(&self, task: &TaskId) {
        let rx = lock(&self.activating).get(task).cloned();
        if let Some(mut rx) = rx {
            while rx.changed().await.is_ok() {}
        }
    }
}

#[cfg(test)]
mod agent_pid_tests {
    use super::AgentPids;

    #[test]
    fn peer_chain_is_matched_against_live_agent_roots() {
        let a = AgentPids::default();
        assert_eq!(a.find_in(&[30, 20, 1]), None);
        assert!(a.insert(20));
        assert_eq!(a.find_in(&[30, 20, 1]), Some(20));
        assert_eq!(a.find_in(&[30, 25, 1]), None);
        assert_eq!(a.find_in(&[]), None);
        a.remove(20);
        assert_eq!(a.find_in(&[30, 20, 1]), None);
    }

    #[test]
    fn the_daemons_own_pid_is_never_registered() {
        let a = AgentPids::default();
        assert!(!a.insert(std::process::id()));
        assert_eq!(a.find_in(&[std::process::id()]), None);
    }
}
