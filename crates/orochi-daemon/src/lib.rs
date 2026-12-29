//! orochi-daemon: supervisor, event bus, HTTP/WS + Unix-socket API (docs/api.md) and the
//! `orochi mcp-approve` MCP server implementation.

pub mod agent_rules;
mod agent_tasks;
mod agent_tmp;
pub mod api;
mod archive;
mod attachments;
pub mod auth;
mod auto_title;
mod base_branch;
pub mod bazel_install;
mod bazel_pool;
mod bg_output;
mod branch_cleanup;
mod branches;
pub mod build_gate;
pub mod bus;
pub mod cgroups;
mod ci_status;
pub mod claude_auth;
mod claude_update;
pub mod client;
pub mod client_sessions;
pub mod codex_auth;
mod comments;
mod completions;
mod config_reload;
pub mod config_write;
mod deferred;
mod drain;
pub mod drain_hook;
pub mod error;
pub mod forge;
mod host_guard;
mod jobserver;
pub mod keyring;
mod leftovers;
mod limit_resume;
pub mod mcp;
pub mod memory;
pub mod notify;
pub mod octobot;
mod parent_hint;
mod peer;
mod permissions;
pub mod pr_signals;
pub mod refresh;
pub mod repo_hooks;
mod repo_move;
mod repo_skills;
mod report;
mod repos;
pub mod review_context;
mod rewind;
pub mod rule_engine;
pub mod rules;
mod shell;
mod snapshots;
pub mod ssh_agent;
pub mod state;
pub mod stop_hook;
mod supervisor;
mod task_settings;
mod task_tree;
mod tasks;
mod terminal;
mod trust;
mod trusted_default;
pub mod turn_end;
pub mod userenv;
pub mod webhook;
mod worktrees;

pub use api::router;
pub use drain_hook::hook_pre_tool_use;
pub use mcp::{hook_permission, hook_worktree, mcp_approve};
pub use peer::UnixPeer;
pub use repo_hooks::hook_repo;
pub use state::{AppState, DaemonInfo, Resolution};
pub use stop_hook::hook_stop_status;
pub use supervisor::{ExitMode, Recovery, SessionHandle};
pub use task_settings::{TaskSettingsChange, TaskSettingsInput};
pub use tasks::CreateTask;

use anyhow::Context;
use orochi_core::Config;
use orochi_harness::claude::{ClaudeAdapter, ClaudeConfig};
use orochi_harness::codex::{CodexAdapter, CodexConfig};
use orochi_harness::tmux::{TmuxClaudeAdapter, TmuxClaudeConfig};
use orochi_harness::Harness;
use orochi_store::Store;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Candidate web-client directories, in search order after `OROCHI_WEB_DIR` / config `web_dir`:
/// 1. `<exe dir>/../share/orochi/web` (what `make install` creates next to `bin/orochi`),
/// 2. `web/dist` in an ancestor of the executable (a repo checkout running `target/debug/orochi`),
/// 3. `web/dist` under the current directory,
/// 4. `~/.local/share/orochi/web` and `<data dir>/web` (manual installs).
pub fn web_dir_candidates(
    exe: Option<&Path>,
    cwd: Option<&Path>,
    home: Option<&Path>,
    data_dir: &Path,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(bin_dir) = exe.and_then(Path::parent) {
        out.push(bin_dir.join("../share/orochi/web"));
    }
    if let Some(exe) = exe {
        out.extend(exe.ancestors().skip(1).take(5).map(|a| a.join("web/dist")));
    }
    if let Some(cwd) = cwd {
        out.push(cwd.join("web/dist"));
    }
    if let Some(home) = home {
        out.push(home.join(".local/share/orochi/web"));
    }
    out.push(data_dir.join("web"));
    out
}

/// Resolve the web client dir: `OROCHI_WEB_DIR`, config `web_dir`, then [`web_dir_candidates`].
/// Returns the first that has an `index.html`, else the configured one (so it can appear
/// later), else `None`.
pub fn resolve_web_dir(config: &Config) -> Option<PathBuf> {
    let configured = std::env::var_os("OROCHI_WEB_DIR")
        .map(PathBuf::from)
        .or_else(|| config.web_dir.clone())
        .map(|p| repos::expand_home(&p));
    if let Some(p) = &configured {
        if p.join("index.html").is_file() {
            return configured;
        }
    }
    let exe = std::env::current_exe().ok();
    let cwd = std::env::current_dir().ok();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    web_dir_candidates(
        exe.as_deref(),
        cwd.as_deref(),
        home.as_deref(),
        &config.data_dir(),
    )
    .into_iter()
    .find(|c| c.join("index.html").is_file())
    .or(configured)
}

/// URL that child processes (hooks, MCP server) use to reach a daemon bound at `addr`.
pub fn client_url(addr: &std::net::SocketAddr) -> String {
    let ip = match addr.ip() {
        ip if ip.is_unspecified() && ip.is_ipv6() => "[::1]".to_string(),
        ip if ip.is_unspecified() => "127.0.0.1".to_string(),
        ip if ip.is_ipv6() => format!("[{ip}]"),
        ip => ip.to_string(),
    };
    format!("http://{ip}:{}", addr.port())
}

/// Serve the router on a TCP listener until the state's shutdown flag flips.
pub async fn serve_tcp(
    state: Arc<AppState>,
    listener: tokio::net::TcpListener,
) -> std::io::Result<()> {
    let mut stop = state.shutdown.subscribe();
    // The Host allowlist is for TCP only; the Unix socket is not reachable from a web page.
    let app = router(state.clone()).layer(axum::middleware::from_fn_with_state(
        state,
        host_guard::require_host,
    ));
    axum::serve(listener, app.into_make_service())
        .with_graceful_shutdown(async move {
            let _ = stop.wait_for(|v| *v).await;
        })
        .await
}

/// Serve the same router on a Unix socket. Each connection carries its peer's credentials
/// ([`UnixPeer`]), which is how `require_token` grants the `Local` credential.
pub async fn serve_unix(
    state: Arc<AppState>,
    listener: tokio::net::UnixListener,
) -> std::io::Result<()> {
    let mut stop = state.shutdown.subscribe();
    axum::serve(
        listener,
        router(state).into_make_service_with_connect_info::<UnixPeer>(),
    )
    .with_graceful_shutdown(async move {
        let _ = stop.wait_for(|v| *v).await;
    })
    .await
}

/// Make sure a socket directory (`<data dir>/ssh-agent`) exists, is a real directory (not a symlink) owned by us and private
/// (0700). Refuses it otherwise: someone else could have planted it.
pub(crate) fn prepare_socket_dir(dir: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    // SAFETY: geteuid has no preconditions and cannot fail.
    let me = unsafe { libc::geteuid() };
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e).with_context(|| format!("creating {}", dir.display())),
    }
    let m = std::fs::symlink_metadata(dir).with_context(|| dir.display().to_string())?;
    if !m.file_type().is_dir() {
        anyhow::bail!("{} is not a directory; refusing to use it", dir.display());
    }
    if m.uid() != me {
        anyhow::bail!(
            "{} is owned by uid {}, not {me}; refusing to use it",
            dir.display(),
            m.uid()
        );
    }
    if m.permissions().mode() & 0o777 != 0o700 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .with_context(|| format!("restricting {}", dir.display()))?;
    }
    Ok(())
}

/// Bind the daemon's Unix socket at `path` (`<data dir>/orochi.sock`, see
/// `Config::socket_path`). A path too long for a socket address is an error, not a reason to
/// bind somewhere else.
fn bind_unix(path: &Path) -> anyhow::Result<tokio::net::UnixListener> {
    let len = path.as_os_str().len();
    if len > orochi_core::config::MAX_SOCKET_PATH {
        anyhow::bail!(
            "{} is {len} bytes, too long for a Unix socket (at most {}); use a shorter data dir \
             (`data_dir` in the config, or OROCHI_DATA_DIR)",
            path.display(),
            orochi_core::config::MAX_SOCKET_PATH
        );
    }
    let _ = std::fs::remove_file(path);
    let l = tokio::net::UnixListener::bind(path)
        .with_context(|| format!("binding unix socket {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(l)
}

/// Background maintenance: idle reaping and snapshot retention.
fn spawn_maintenance(state: Arc<AppState>) {
    tokio::spawn({
        let state = state.clone();
        async move {
            let mut t = tokio::time::interval(Duration::from_secs(30));
            loop {
                t.tick().await;
                let mins = u64::from(state.config().idle_reap_minutes);
                if mins > 0 {
                    state.reap_idle(Duration::from_secs(mins * 60)).await;
                }
            }
        }
    });
    tokio::spawn(async {
        // Where the forge API requests went, for diagnosing heavy use: totals per reason and
        // endpoint template (no repo names) every API_LOG_EVERY, in daemon.log. Per-request
        // lines: RUST_LOG=info,orochi_forge::api=debug.
        let mut t = tokio::time::interval(API_LOG_EVERY);
        t.tick().await;
        loop {
            t.tick().await;
            log_api_usage(&orochi_forge::api_log::take());
        }
    });
    tokio::spawn(async move {
        // The first tick fires immediately, so a sweep also runs at startup.
        let mut t = tokio::time::interval(Duration::from_secs(3600));
        loop {
            t.tick().await;
            let (refs, events) = state.run_retention_sweep().await;
            let archived = state.auto_archive_done().await;
            let branches = state.prune_stale_branches().await;
            if branches > 0 {
                tracing::info!(branches, "retention sweep deleted stale local branches");
            }
            state.prune_new_attachments().await;
            let att = state.prune_archived_attachments().await;
            if att > 0 {
                tracing::info!(
                    tasks = att,
                    "retention sweep removed attachments of archived tasks"
                );
            }
            state.prune_agent_tmp(orochi_core::now()).await;
            let warn = u64::from(state.config().agent_tmp_warn_gb) * agent_tmp::GB;
            state.nudge_large_agent_tmp(warn).await;
            if archived > 0 {
                tracing::info!(archived, "retention sweep archived done tasks");
            }
            if refs > 0 || events > 0 {
                tracing::info!(
                    refs,
                    events,
                    "retention sweep pruned snapshot refs / forge events"
                );
            }
        }
    });
}

/// How often the forge API usage summary is logged.
const API_LOG_EVERY: Duration = Duration::from_secs(600);

/// Log one summary line plus one per (reason, endpoint), busiest first; nothing when idle.
fn log_api_usage(rows: &[orochi_forge::api_log::TallyRow]) {
    let total: u64 = rows.iter().map(|r| r.tally.calls).sum();
    if total == 0 {
        return;
    }
    let not_modified: u64 = rows.iter().map(|r| r.tally.not_modified).sum();
    let mins = API_LOG_EVERY.as_secs() / 60;
    tracing::info!(
        target: "orochi_daemon::forge_api",
        total,
        not_modified,
        "forge API requests in the last {mins} min"
    );
    for r in rows.iter().take(40) {
        tracing::info!(
            target: "orochi_daemon::forge_api",
            calls = r.tally.calls,
            not_modified = r.tally.not_modified,
            why = %r.why,
            endpoint = %r.endpoint,
            "forge API usage"
        );
    }
}

/// Name of the pid file in the data dir (written while the daemon runs; used by `orochi stop`).
pub const PID_FILE: &str = "daemon.pid";

async fn shutdown_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    let mut term = signal(SignalKind::terminate()).ok();
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = async {
            match term.as_mut() {
                Some(t) => { t.recv().await; }
                None => std::future::pending::<()>().await,
            }
        } => {}
    }
}

/// What sessions' Read/Edit tools may not touch: the main token, the database and log (transcripts
/// of every task) and the config dir (rules, forge settings, `allow_bypass_permissions`). The
/// agent token and attachments stay readable; they live beside these in the data dir.
fn protected_paths(config: &Config) -> Vec<String> {
    protected_paths_for(config, None)
}

/// [`protected_paths`] for a session in the clone at `clone_root`. Codex's sandbox denies reads
/// too, so a directory that holds the clone (`OROCHI_CONFIG=/x/config.toml` with
/// `repos_root=/x/repos`) cannot be denied whole: git then fails on `/x` itself. In that case
/// the sensitive files of the directory are denied one by one instead.
pub(crate) fn protected_paths_for(config: &Config, clone_root: Option<&Path>) -> Vec<String> {
    let abs = |p: &Path| {
        std::path::absolute(p)
            .unwrap_or_else(|_| p.to_path_buf())
            .display()
            .to_string()
    };
    let holds_clone = |dir: &Path| {
        let Some(root) = clone_root else {
            return false;
        };
        let mut roots = vec![std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf())];
        if let Ok(c) = std::fs::canonicalize(root) {
            roots.push(c);
        }
        let mut dirs = vec![std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf())];
        if let Ok(c) = std::fs::canonicalize(dir) {
            dirs.push(c);
        }
        roots.iter().any(|r| dirs.iter().any(|d| r.starts_with(d)))
    };
    let data_dir = config.data_dir();
    let data = abs(&data_dir);
    let mut out = vec![
        format!("{data}/orochi.db*"),
        format!("{data}/daemon.log"),
        // Session token files (and MCP configs naming them), and the shared token of old
        // versions.
        format!("{data}/run/**"),
        format!("{data}/agent-token"),
        // What the daemon runs a repo's hooks from ([`trusted_default`]).
        format!("{data}/{}/**", trusted_default::DIR),
    ];
    let config_dir = config.config_dir();
    let cfg = abs(&config_dir);
    if holds_clone(&config_dir) {
        static WARNED: std::sync::Once = std::sync::Once::new();
        WARNED.call_once(|| {
            tracing::warn!(
                "the config dir {cfg} contains a repository clone: Codex sessions are denied \
                 its sensitive files (config, rules, profiles, prompts, keys), not the whole \
                 directory; keep the config dir apart from repos_root to protect all of it"
            );
        });
        out.extend([
            format!("{cfg}/config.toml"),
            format!("{cfg}/profiles.toml"),
            format!("{cfg}/prompts/**"),
            format!("{cfg}/*key*"),
            format!("{cfg}/*_ed25519*"),
            format!("{cfg}/*_rsa*"),
            format!("{cfg}/*_ecdsa*"),
        ]);
        out.push(abs(&config.rules_path()));
    } else {
        out.push(format!("{cfg}/**"));
    }
    // orochi's ssh key: sessions use it through the agent, and never read it.
    out.extend(ssh_key_paths(config));
    out
}

/// `[ssh_agent] key_file` as the keyring opens it (see `keyring::expand`), and where that
/// really is when it goes through a symlink.
fn ssh_key_paths(config: &Config) -> Vec<String> {
    let Some(configured) = config.ssh_agent.as_ref().map(|a| a.key_file.trim()) else {
        return Vec::new();
    };
    if configured.is_empty() {
        return Vec::new();
    }
    let path = orochi_octobot::expand_tilde(configured);
    let path = std::path::absolute(&path).unwrap_or(path);
    let real = std::fs::canonicalize(&path).ok();
    let mut paths = vec![path];
    paths.extend(real.filter(|r| *r != paths[0]));
    // A directory is no key, and denying one could take the clone with it.
    paths
        .iter()
        .filter(|p| !p.is_dir())
        .map(|p| p.display().to_string())
        .collect()
}

/// What a session's file tools may read but not write in its repo's clone at `root`: files the
/// daemon or git act on outside the agent's permission prompts. `.orochi/` (`repo.toml` hooks run
/// via `sh -c`, `AGENTS.md` goes into every later session's prompt), `.bare/` (its `config` names
/// commands git runs: fsmonitor, filters, hooks), the `.git` pointer files of the root and of
/// each worktree, and the root's `.claude/settings*.json` (the daemon's worktree hooks).
/// Per session, from that repo's root: clones can live outside `repos_root`. The canonical path
/// is listed too when it differs (a symlinked root).
pub(crate) fn clone_edit_protected_paths(root: &Path) -> Vec<String> {
    let mut roots = vec![std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf())];
    if let Ok(c) = std::fs::canonicalize(root) {
        if !roots.contains(&c) {
            roots.push(c);
        }
    }
    roots
        .iter()
        .flat_map(|r| {
            let r = r.display().to_string();
            let r = r.trim_end_matches('/');
            [
                format!("{r}/.orochi/**"),
                format!("{r}/.bare/**"),
                format!("{r}/.git"),
                format!("{r}/wt/*/.git"),
                format!("{r}/.claude/settings*.json"),
            ]
        })
        .collect()
}

/// [`clone_edit_protected_paths`] for a Codex session. Codex's shell can commit, so `.bare/` is
/// writable (see [`clone_write_dirs`]) except the files that run code or redirect git: its
/// `config` (hooksPath, sshCommand, aliases, filters), `hooks/`, `info/attributes` and each
/// worktree's `config.worktree`, plus the slot metadata only `git worktree` writes (`gitdir`,
/// `commondir`, `locked`), and the marks of slots holding untrusted code (see
/// [`orochi_git::UNTRUSTED_MARKER`]). Unlike claude's file-tool rules, these also bind
/// commands. Creates what the list names and may be missing
/// ([`create_codex_protected_placeholders`]).
pub(crate) fn clone_codex_protected_paths(root: &Path) -> Vec<String> {
    create_codex_protected_placeholders(root);
    let mark = orochi_git::UNTRUSTED_MARKER;
    clone_edit_protected_paths(root)
        .into_iter()
        .filter(|p| !p.ends_with("/.bare/**"))
        .chain(clone_roots(root).into_iter().flat_map(|r| {
            [
                format!("{r}/.bare/config"),
                format!("{r}/.bare/hooks/**"),
                format!("{r}/.bare/info/attributes"),
                format!("{r}/.bare/worktrees/*/config.worktree"),
                // `git worktree add/move/repair/remove` write these, and orochi runs those
                // outside the sandbox; commit, push, fetch, rebase, merge and branch never
                // do. `gitdir` points a slot's admin dir at its checkout (and is how git
                // finds the slot), `commondir` at the shared repo, `locked` is the lock
                // reason. Rewriting them would redirect git or break other slots.
                format!("{r}/.bare/worktrees/*/gitdir"),
                format!("{r}/.bare/worktrees/*/commondir"),
                format!("{r}/.bare/worktrees/*/locked"),
                format!("{r}/.bare/{mark}/**"),
                // Where earlier versions put a slot's mark.
                format!("{r}/.bare/worktrees/*/{mark}"),
                // Claude's project settings and hook scripts at the clone root and in the
                // shared checkout, whether or not they exist yet: the hooks of the Claude
                // sessions there run outside any sandbox.
                format!("{r}/.claude/**"),
                format!("{r}/wt/main/.claude/**"),
            ]
        }))
        .collect()
}

/// On Linux the Codex sandbox lists only paths that exist, so a protected path that is missing
/// could be created from inside it. Make the ones that run code or decide trust exist, empty,
/// before a session starts. Each is one git and orochi read as if absent. (Not `locked`: its
/// presence locks the worktree.) Best effort, and only in a clone (`<root>/.bare`).
fn create_codex_protected_placeholders(root: &Path) {
    let bare = root.join(".bare");
    if !bare.is_dir() {
        return;
    }
    let warn = |path: &Path, error: std::io::Error| {
        tracing::warn!(path = %path.display(), %error,
            "could not create a protected path of the Codex sandbox");
    };
    let main = orochi_git::main_path(&root.join("wt"));
    let main_claude = main.join(".git").exists().then(|| main.join(".claude"));
    for dir in main_claude.into_iter().chain([
        root.join(".claude"),
        root.join(".orochi"),
        bare.join("hooks"),
        bare.join("info"),
        bare.join(orochi_git::UNTRUSTED_MARKER),
    ]) {
        if let Err(e) = std::fs::create_dir_all(&dir) {
            warn(&dir, e);
        }
    }
    let slots = std::fs::read_dir(bare.join("worktrees"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .map(|p| p.join("config.worktree"));
    for file in std::iter::once(bare.join("info/attributes")).chain(slots) {
        match std::fs::File::create_new(&file) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => warn(&file, e),
        }
    }
}

/// What a Codex session's commands may write beyond its cwd: the clone's `.bare/` (objects,
/// refs, logs, each worktree's index), so `git add` / `git commit` need no approval.
pub(crate) fn clone_write_dirs(root: &Path) -> Vec<PathBuf> {
    clone_roots(root)
        .into_iter()
        .flat_map(|r| {
            let bare = PathBuf::from(r).join(".bare");
            // Each linked worktree's git dir (index, HEAD, logs): Codex makes it read-only
            // otherwise. A pattern; the adapter expands it (also for slots made later).
            [bare.join("worktrees").join("*"), bare]
        })
        .collect()
}

/// The clone root as given and canonical, without a trailing slash.
fn clone_roots(root: &Path) -> Vec<String> {
    let mut roots = vec![std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf())];
    if let Ok(c) = std::fs::canonicalize(root) {
        if !roots.contains(&c) {
            roots.push(c);
        }
    }
    roots
        .iter()
        .map(|r| r.display().to_string().trim_end_matches('/').to_string())
        .collect()
}

/// Raise the soft open-file limit toward the hard one. launchd starts processes with a soft
/// limit of 256, which a daemon holding sockets, pipes and the database for many sessions can
/// reach; accepts on its sockets (the API's, the ssh agent's) then fail with `EMFILE`.
fn raise_fd_limit() {
    const WANT: libc::rlim_t = 65536;
    // macOS refuses a soft limit above OPEN_MAX (10240) for some processes.
    const FALLBACK: libc::rlim_t = 10240;
    let mut rl = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: getrlimit/setrlimit only read and write the struct passed.
    unsafe {
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut rl) != 0 {
            return;
        }
        let before = rl.rlim_cur;
        for want in [WANT, FALLBACK] {
            let target = want.min(rl.rlim_max);
            if target <= before {
                return;
            }
            let new = libc::rlimit {
                rlim_cur: target,
                rlim_max: rl.rlim_max,
            };
            if libc::setrlimit(libc::RLIMIT_NOFILE, &new) == 0 {
                tracing::debug!(from = before, to = target, "raised the open-file limit");
                return;
            }
        }
    }
}

/// The Codex adapter's config: `None` when there is no `codex` binary (`codex_bin`, else
/// `PATH`, else the ChatGPT app), so OpenAI-model tasks fail with "not available".
pub(crate) fn codex_config(
    config: &Config,
    orochi_bin: PathBuf,
    url: &str,
    data_dir: &Path,
) -> Option<CodexConfig> {
    let Some(bin) = orochi_harness::codex::resolve_codex_bin(&config.codex_bin) else {
        if config.codex_bin.trim().is_empty() {
            tracing::info!(
                "no codex binary found; OpenAI models are unavailable (set `codex_bin`)"
            );
        } else {
            tracing::warn!(
                codex_bin = %config.codex_bin,
                "codex_bin is not an executable file; OpenAI models are unavailable"
            );
        }
        return None;
    };
    let mut cc = CodexConfig::new(bin);
    cc.orochi_binary = Some(orochi_bin);
    cc.daemon_url = url.to_string();
    cc.runtime_dir = data_dir.join("run");
    cc.protected_paths = protected_paths(config);
    cc.network = config.codex_network;
    Some(cc)
}

/// Register the Codex harness and, in the background, fetch the models it offers.
fn register_codex(state: &Arc<AppState>, cfg: Option<CodexConfig>) {
    let Some(cfg) = cfg else { return };
    tracing::info!(bin = %cfg.codex_bin.display(), "codex found");
    let bin = cfg.codex_bin.clone();
    state.register_harness(
        orochi_harness::CODEX_HARNESS_NAME,
        Arc::new(CodexAdapter::new(cfg)),
    );
    let state = state.clone();
    tokio::spawn(async move { refresh_codex_models(&state, &bin).await });
}

/// [`refresh_codex_models`] with the binary the config names (after a sign-in).
pub(crate) async fn refresh_codex_models_now(state: &AppState) {
    if let Some(bin) = orochi_harness::codex::resolve_codex_bin(&state.config().codex_bin) {
        refresh_codex_models(state, &bin).await;
    }
}

/// Fill the OpenAI part of the model catalog from `codex`'s `model/list`. Best effort: a
/// timeout, a missing login or a codex that is too old leaves the built-in suggestions.
async fn refresh_codex_models(state: &AppState, bin: &Path) {
    match orochi_harness::codex::list_models(bin, Duration::from_secs(30)).await {
        Ok(models) => {
            let list = catalog_models(&models);
            tracing::info!(count = list.len(), "codex models listed");
            state.models.set_dynamic(orochi_core::Vendor::OpenAi, list);
        }
        Err(e) => tracing::warn!(error = %e, "listing codex models failed; keeping the built-ins"),
    }
}

/// Codex's picker models as catalog entries: hidden ones (internal, such as the auto-review
/// model) stay out, the default comes first.
fn catalog_models(models: &[orochi_harness::codex::CodexModel]) -> Vec<orochi_core::ModelInfo> {
    let mut shown: Vec<_> = models.iter().filter(|m| !m.hidden).collect();
    shown.sort_by_key(|m| !m.is_default);
    shown
        .into_iter()
        .map(|m| {
            let label = if m.display_name.is_empty() {
                &m.id
            } else {
                &m.display_name
            };
            let info = orochi_core::ModelInfo::new(&m.id, label, orochi_core::Vendor::OpenAi)
                .with_description(&m.description)
                .with_default(m.is_default)
                .with_default_effort(&m.default_effort);
            if m.efforts.is_empty() {
                info
            } else {
                info.with_efforts(&m.efforts)
            }
        })
        .collect()
}

/// Everything that starts agent sessions or runs git over ssh, after the API is up and
/// [`AppState::recover_state`] is done: wait for the ssh key
/// ([`AppState::session_start_gate`]), then resume the sessions, resume clones, start tasks
/// that never started, the rule engine, the forges and the webhook listener.
pub async fn start_agents(state: Arc<AppState>, recovery: supervisor::Recovery) {
    state.session_start_gate().await;
    if *state.shutdown.borrow() {
        return;
    }
    state.resume_recovered(recovery).await;
    // Before tasks start, so tasks of a repo still cloning find its clone and wait for it.
    state.resume_clones().await;
    state.start_unstarted_tasks().await;
    state.start_rule_engine();
    state.start_forges();
    state.purge_unconfigured_forges().await;
    if state.config().webhook.enabled {
        match state.config().webhook.resolved_secret() {
            None => tracing::error!(
                "[webhook] is enabled but has no secret (set `secret` or OROCHI_WEBHOOK_SECRET); listener not started"
            ),
            Some(secret) => match tokio::net::TcpListener::bind(&state.config().webhook.bind).await {
                Ok(l) => {
                    tracing::info!("webhook listener on {:?}", l.local_addr().ok());
                    tokio::spawn(webhook::serve_webhook(state.clone(), l, secret));
                }
                Err(e) => tracing::error!(
                    "binding webhook listener {}: {e}",
                    state.config().webhook.bind
                ),
            },
        }
    }
    tracing::info!("agent sessions started");
}

/// The servers and the startup task [`start`] spawned.
pub struct Started {
    pub http: tokio::task::JoinHandle<std::io::Result<()>>,
    pub sock: tokio::task::JoinHandle<std::io::Result<()>>,
    /// [`start_agents`]: waits for the ssh key, then starts sessions.
    pub startup: tokio::task::JoinHandle<()>,
}

/// Bring a configured daemon up, in this order: the ssh agent's key; the API on both
/// listeners; [`AppState::recover_state`] (no agent process yet; a message that arrives
/// first waits for it); the background jobs; then, in the background, [`start_agents`],
/// which waits for a locked ssh key before anything starts an agent session.
pub async fn start(
    state: Arc<AppState>,
    listener: tokio::net::TcpListener,
    unix: tokio::net::UnixListener,
) -> anyhow::Result<Started> {
    // Before sessions resume: they get the agent socket.
    state.start_ssh_agent().await;
    // The API first: a client can load the UI (and unlock the ssh key) while sessions come
    // back. Messages it sends wait for `recover_state` (`AppState::wait_recovered`).
    state.recovering.send_replace(true);
    let addr = listener.local_addr()?;
    let http = tokio::spawn(serve_tcp(state.clone(), listener));
    let sock = tokio::spawn(serve_unix(state.clone(), unix));
    tracing::info!(
        "orochi daemon listening on {addr} and {}",
        state.info.socket_path.display()
    );
    let recovery = state.recover_state().await.context("recovering sessions")?;
    state.install_all_clone_hooks().await;
    spawn_maintenance(state.clone());
    config_reload::spawn_sighup(state.clone());
    let hub = notify::hub_from_config(
        &state.config().notifications,
        &state.info.data_dir,
        state.bus.clone(),
    );
    state.set_notifier(hub.clone());
    notify::spawn_task_watcher(
        state.clone(),
        hub,
        Duration::from_secs(state.config().notifications.long_run_secs),
    );
    let rules = state.reload_rules().await;
    tracing::info!(path = %rules.path.display(), rules = rules.rules.len(), "rules loaded");
    state.purge_excluded().await;

    let startup = tokio::spawn(start_agents(state.clone(), recovery));
    Ok(Started {
        http,
        sock,
        startup,
    })
}

/// Run the daemon until SIGINT/SIGTERM.
pub async fn run(config: Config) -> anyhow::Result<()> {
    raise_fd_limit();
    let data_dir = config.data_dir();
    auth::ensure_private_dir(&data_dir)
        .with_context(|| format!("data dir {}", data_dir.display()))?;
    // There is no master token any more; a leftover file from an older version is deleted.
    let old_token = data_dir.join("token");
    if old_token.exists() && std::fs::remove_file(&old_token).is_ok() {
        tracing::info!(
            "removed {}: the API token is gone, local clients use the Unix socket",
            old_token.display()
        );
    }
    let store = Store::open(&config.db_path())
        .await
        .context("opening database")?;

    let listener = tokio::net::TcpListener::bind(&config.bind)
        .await
        .with_context(|| format!("binding {}", config.bind))?;
    let addr = listener.local_addr()?;
    // The socket is how local clients authenticate (peer credentials), so it must exist.
    let socket_path = config.socket_path();
    let unix = bind_unix(&socket_path)
        .context("the daemon needs its Unix socket (local clients have no other credential)")?;
    let url = client_url(&addr);

    let orochi_bin = std::env::var_os("OROCHI_BIN")
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_else(|| PathBuf::from("orochi"));
    // One shared agent token was replaced by per-session ones (`AgentTokens`).
    let legacy_agent_token = data_dir.join("agent-token");
    if legacy_agent_token.exists() && std::fs::remove_file(&legacy_agent_token).is_ok() {
        tracing::info!(
            "removed {}: sessions get their own agent tokens now (claude-tmux sessions started \
             by an older orochi need a restart)",
            legacy_agent_token.display()
        );
    }
    let codex_orochi_bin = orochi_bin.clone();
    let gate_orochi_bin = orochi_bin.clone();
    let mut cc = ClaudeConfig::new(orochi_bin, url.clone());
    cc.binary = config.claude_bin.clone().into();
    cc.runtime_dir = data_dir.join("run");
    cc.protected_paths = protected_paths(&config);
    cc.trust_workspaces = true;
    let claude_cfg = cc.clone();
    let adapter = ClaudeAdapter::new(cc);
    match adapter.check_version().await {
        Ok((a, b, c)) => tracing::info!("claude {a}.{b}.{c} found"),
        Err(e) => tracing::warn!("claude version check failed: {e} (sessions may not start)"),
    }
    let harness: Arc<dyn Harness> = Arc::new(adapter);

    let info = DaemonInfo {
        data_dir: data_dir.clone(),
        socket_path: socket_path.clone(),
        url: url.clone(),
        web_dir: resolve_web_dir(&config),
    };
    match &info.web_dir {
        Some(d) => tracing::info!("serving web client from {}", d.display()),
        None => tracing::warn!(
            "no web client found (run `make web`, or `make install`; see `orochi doctor`)"
        ),
    }
    let state = AppState::new(config, store, harness, info);
    state.enable_claude_side_jobs();
    state.init_session_scopes().await;
    state.enable_bazel_pool();
    if let Err(e) = state.start_build_gate(gate_orochi_bin).await {
        tracing::warn!(error = %e, "memory gate unavailable: builds start without it");
    }
    state.maybe_update_claude("daemon start");
    {
        let mut tc = TmuxClaudeConfig::new(claude_cfg);
        tc.tmux_bin = state.config().tmux_bin.clone().into();
        tc.socket = state.config().tmux_socket.clone();
        state.register_harness(
            orochi_harness::tmux::HARNESS_NAME,
            Arc::new(TmuxClaudeAdapter::new(tc)),
        );
    }
    let codex_cfg = codex_config(&state.config(), codex_orochi_bin, &url, &data_dir);
    register_codex(&state, codex_cfg);
    // Resolve the login-shell environment in the background; the first spawn waits for it.
    state.user_env.activate(state.config().env.login_shell);
    let Started {
        http,
        sock,
        startup,
    } = start(state.clone(), listener, unix).await?;

    let pid_path = data_dir.join(PID_FILE);
    if let Err(e) = std::fs::write(&pid_path, std::process::id().to_string()) {
        tracing::warn!("writing {}: {e}", pid_path.display());
    }
    tokio::select! {
        _ = shutdown_signal() => {}
        _ = state.stop_requested.notified() => {}
    }
    tracing::info!("shutting down");
    // Still waiting for the ssh key, or starting sessions: stop there.
    startup.abort();
    let _ = startup.await;
    state.shutdown_all().await;
    let _ = state.shutdown.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(5), async {
        let _ = http.await;
        let _ = sock.await;
    })
    .await;
    let _ = std::fs::remove_file(&socket_path);
    let _ = std::fs::remove_file(&pid_path);
    Ok(())
}

#[cfg(test)]
mod web_dir_tests {
    use super::*;

    #[test]
    fn candidates_cover_installed_and_repo_layouts() {
        let c = web_dir_candidates(
            Some(Path::new("/r/target/debug/orochi")),
            Some(Path::new("/cwd")),
            Some(Path::new("/home/u")),
            Path::new("/data"),
        );
        assert_eq!(c[0], Path::new("/r/target/debug/../share/orochi/web"));
        assert!(c.contains(&PathBuf::from("/r/web/dist")));
        assert!(c.contains(&PathBuf::from("/cwd/web/dist")));
        assert!(c.contains(&PathBuf::from("/home/u/.local/share/orochi/web")));
        assert_eq!(c.last().map(PathBuf::as_path), Some(Path::new("/data/web")));
    }
}

#[cfg(test)]
mod socket_tests {
    use super::*;

    #[test]
    fn a_socket_path_too_long_is_refused_not_moved() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("d".repeat(120)).join("orochi.sock");
        let e = bind_unix(&path).unwrap_err().to_string();
        assert!(e.contains("too long"), "{e}");
        assert!(!path.parent().unwrap().exists());
    }
}

#[cfg(test)]
mod codex_tests {
    use super::*;
    use orochi_harness::codex::CodexModel;

    fn model(id: &str, name: &str, hidden: bool, is_default: bool) -> CodexModel {
        CodexModel {
            id: id.into(),
            display_name: name.into(),
            description: format!("{name} model"),
            hidden,
            is_default,
            efforts: vec![],
            default_effort: if is_default {
                "medium".into()
            } else {
                String::new()
            },
        }
    }

    #[test]
    fn the_catalog_skips_hidden_models_and_puts_the_default_first() {
        let list = catalog_models(&[
            model("a", "A", false, false),
            model("internal", "Internal", true, false),
            model("d", "", false, true),
        ]);
        let ids: Vec<_> = list.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["d", "a"]);
        assert_eq!(list[0].label, "d");
        assert_eq!(list[1].label, "A");
        assert_eq!(list[1].description.as_deref(), Some("A model"));
        assert!(list[0].is_default && !list[1].is_default);
        assert_eq!(list[0].default_effort.as_deref(), Some("medium"));
        assert!(list[1].default_effort.is_none());
        assert!(list.iter().all(|m| m.vendor == orochi_core::Vendor::OpenAi));
    }

    #[test]
    fn no_binary_means_no_codex_config() {
        let cfg = Config {
            codex_bin: "/no/such/codex".into(),
            ..Config::default()
        };
        assert!(codex_config(&cfg, "orochi".into(), "http://x", Path::new("/d")).is_none());
    }

    #[test]
    fn a_codex_clone_may_commit_but_not_redirect_git() {
        let p = clone_codex_protected_paths(Path::new("/r"));
        assert!(!p.iter().any(|x| x == "/r/.bare/**"));
        for want in [
            "/r/.bare/config",
            "/r/.bare/hooks/**",
            "/r/.bare/info/attributes",
            "/r/.bare/worktrees/*/config.worktree",
            "/r/.bare/worktrees/*/gitdir",
            "/r/.bare/worktrees/*/commondir",
            "/r/.bare/worktrees/*/locked",
            "/r/.bare/orochi-untrusted/**",
            "/r/.bare/worktrees/*/orochi-untrusted",
            "/r/.orochi/**",
            "/r/wt/*/.git",
            // Settings and hook scripts not there yet.
            "/r/.claude/**",
            "/r/wt/main/.claude/**",
        ] {
            assert!(p.iter().any(|x| x == want), "{want}");
        }
        // Where the daemon's own hooks come from: neither read nor written.
        let cfg = Config {
            data_dir: Some("/d".into()),
            ..Config::default()
        };
        assert!(protected_paths_for(&cfg, Some(Path::new("/r")))
            .contains(&"/d/trusted-default/**".to_string()));
        assert_eq!(
            clone_write_dirs(Path::new("/r")),
            [
                PathBuf::from("/r/.bare/worktrees/*"),
                PathBuf::from("/r/.bare")
            ]
        );
        // Claude's file-tool rules keep all of `.bare/`.
        assert!(clone_edit_protected_paths(Path::new("/r")).contains(&"/r/.bare/**".to_string()));
    }

    #[test]
    fn what_a_linux_sandbox_must_protect_exists_before_launch() {
        use orochi_harness::codex::protect::{permission_profile_config, ProfileSpec};
        let t = tempfile::tempdir().unwrap();
        let r = std::fs::canonicalize(t.path()).unwrap();
        std::fs::create_dir_all(r.join(".bare/worktrees/00")).unwrap();
        std::fs::create_dir_all(r.join(".bare/info")).unwrap();
        std::fs::write(r.join(".bare/info/attributes"), "*.a binary\n").unwrap();
        std::fs::create_dir_all(r.join("wt/main/.git")).unwrap();
        let read_only = clone_codex_protected_paths(&r);
        let cfg = permission_profile_config(&ProfileSpec {
            read_only: &read_only,
            deny: &[],
            readable: &[],
            writable: &clone_write_dirs(&r),
            network: false,
            full_access: false,
            existing_only: true,
        });
        let fs = &cfg["permissions"]["orochi"]["filesystem"];
        for p in [
            ".claude",
            "wt/main/.claude",
            ".orochi",
            ".bare/hooks",
            ".bare/info/attributes",
            ".bare/orochi-untrusted",
            ".bare/worktrees/00/config.worktree",
        ] {
            assert_eq!(fs[r.join(p).display().to_string()], "read", "{p}");
        }
        assert!(!r.join(".bare/worktrees/00/locked").exists());
        // What was there is left as it was.
        let kept = std::fs::read_to_string(r.join(".bare/info/attributes")).unwrap();
        assert_eq!(kept, "*.a binary\n");
    }

    #[test]
    fn a_config_dir_apart_from_the_clone_is_denied_whole() {
        let cfg = Config {
            source_dir: Some("/c/orochi".into()),
            data_dir: Some("/d".into()),
            ..Config::default()
        };
        let p = protected_paths_for(&cfg, Some(Path::new("/code/r")));
        assert!(p.iter().any(|x| x == "/c/orochi/**"));
        assert_eq!(p, protected_paths(&cfg));
    }

    #[test]
    fn a_config_dir_holding_the_clone_denies_its_files_not_itself() {
        let t = tempfile::tempdir().unwrap();
        let x = std::fs::canonicalize(t.path()).unwrap();
        let root = x.join("repos/proj");
        std::fs::create_dir_all(&root).unwrap();
        let cfg = Config {
            source_dir: Some(x.clone()),
            data_dir: Some("/d".into()),
            ..Config::default()
        };
        let p = protected_paths_for(&cfg, Some(&root));
        let x = x.display().to_string();
        assert!(!p.iter().any(|e| e == &format!("{x}/**") || e == &x));
        for f in [
            "config.toml",
            "rules.toml",
            "profiles.toml",
            "prompts/**",
            "*_ed25519*",
        ] {
            assert!(p.contains(&format!("{x}/{f}")), "{f}: {p:?}");
        }
        assert!(p.iter().any(|e| e == "/d/run/**"));
        // The clone itself is no ancestor of anything denied.
        assert!(!p
            .iter()
            .any(|e| root.display().to_string().starts_with(e.as_str())));
    }

    #[test]
    fn the_ssh_agent_key_is_denied() {
        let t = tempfile::tempdir().unwrap();
        let x = std::fs::canonicalize(t.path()).unwrap();
        let root = x.join("repos/proj");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(x.join("real_key"), "").unwrap();
        std::os::unix::fs::symlink(x.join("real_key"), x.join("orochi_key")).unwrap();
        let with_key = |key_file: &str, source_dir: PathBuf| Config {
            source_dir: Some(source_dir),
            data_dir: Some("/d".into()),
            ssh_agent: Some(orochi_core::config::SshAgentConfig {
                key_file: key_file.into(),
                ..Default::default()
            }),
            ..Config::default()
        };
        let link = x.join("orochi_key").display().to_string();
        let real = x.join("real_key").display().to_string();
        // Both where the config dir is apart from the clone and where it holds it.
        for dir in [PathBuf::from("/c/orochi"), x.clone()] {
            let p = protected_paths_for(&with_key(&link, dir), Some(&root));
            assert!(p.contains(&link) && p.contains(&real), "{p:?}");
        }
        let home = std::env::var("HOME").unwrap();
        let p = protected_paths_for(&with_key("~/.ssh/some_key", "/c".into()), None);
        assert!(p.contains(&format!("{home}/.ssh/some_key")), "{p:?}");
        let p = protected_paths_for(&with_key("", "/c".into()), None);
        assert_eq!(p.len(), 6, "{p:?}");
    }

    #[test]
    fn the_codex_config_carries_the_mcp_wiring_and_protected_paths() {
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("codex");
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&bin, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let cfg = Config {
            codex_bin: bin.display().to_string(),
            data_dir: Some("/d".into()),
            ..Config::default()
        };
        let c = codex_config(
            &cfg,
            "/bin/orochi".into(),
            "http://127.0.0.1:1",
            Path::new("/d"),
        )
        .unwrap();
        assert_eq!(c.codex_bin, bin);
        assert_eq!(c.orochi_binary.as_deref(), Some(Path::new("/bin/orochi")));
        assert_eq!(c.daemon_url, "http://127.0.0.1:1");
        assert_eq!(c.runtime_dir, Path::new("/d/run"));
        assert!(c.protected_paths.iter().any(|p| p == "/d/run/**"));
    }
}
