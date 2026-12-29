//! `orochi` command-line entry point. Thin: logic lives in `orochi-daemon` / `orochi-core`.

mod doctor;
mod install;
mod open;
mod output;
mod service;
mod session;
mod stop;
mod tunnel;

use anyhow::{bail, Context};
use clap::{Parser, Subcommand};
use orochi_core::Config;
use orochi_daemon::client::DaemonClient;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

#[derive(Parser)]
#[command(name = "orochi", version, about = "Agent workflow orchestrator")]
struct Cli {
    /// Config file (default: $OROCHI_CONFIG or ~/.config/orochi/config.toml).
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// Daemon to talk to: a profile from profiles.toml (`local` = this machine's daemon). SSH
    /// profiles bring their tunnel up first. See docs/remote.md.
    #[arg(long, global = true, env = "OROCHI_PROFILE")]
    profile: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum ConfigCommand {
    /// Re-read config.toml in the running daemon (no restart).
    Reload,
    /// Print the path of config.toml (writes the starter config if it is missing).
    Path,
}

#[derive(Subcommand)]
enum Command {
    /// Run the daemon (detached unless --foreground).
    Daemon {
        /// Bind address, overriding the config (e.g. 127.0.0.1:7878).
        #[arg(long)]
        bind: Option<String>,
        /// Stay in the foreground (what launchd/systemd want).
        #[arg(long)]
        foreground: bool,
        /// Open the web UI in your browser once the daemon is listening (implies nothing about
        /// --foreground; with a detached start it opens right after spawning).
        #[arg(long)]
        open: bool,
        /// Stop the running daemon instead (same as `orochi stop`).
        #[arg(long, conflicts_with_all = ["foreground", "open", "bind"])]
        stop: bool,
        /// With --stop: do not wait for running subagents / background jobs first.
        #[arg(long, requires = "stop")]
        now: bool,
    },
    /// Gracefully stop the running daemon (detached, foreground or the launchd/systemd
    /// service) and wait for it to exit. Waits first (up to 10 minutes) for running subagents
    /// and background jobs, since a restart kills them; `--now` skips the wait. Sessions of the
    /// claude-tmux backend survive a restart anyway and are not waited on. A daemon installed
    /// with `orochi service install` is stopped through launchd/systemd so it is not restarted;
    /// `orochi start` starts it again.
    Stop {
        /// Stop immediately instead of waiting for running subagents / background jobs.
        #[arg(long)]
        now: bool,
        /// Skip the wait for sub-work, send SIGTERM and, if the daemon is still running after
        /// the timeout (default 5s), SIGKILL.
        #[arg(long)]
        force: bool,
        /// Seconds to wait for the daemon to exit before escalating (default 20, 5 with
        /// --force).
        #[arg(long)]
        timeout: Option<u64>,
    },
    /// Start the daemon: through its launchd/systemd service when one is installed (`orochi
    /// service install`), else detached like `orochi daemon`.
    Start,
    /// Wait until no subagent or background job is running (a daemon restart would kill them).
    /// Exits 0 when drained, after the cap, or when the daemon is not running; 130 on Ctrl-C.
    /// Sessions of the claude-tmux backend survive restarts and are not waited on.
    ///
    /// Also puts the daemon in a "draining" state: running agents are asked to wrap up, new
    /// subagents / background jobs are refused, and rules do not start new turns. On success or
    /// after the cap the daemon is left draining (the restart comes next; a restart clears
    /// it). Ctrl-C and `--cancel` turn it off again.
    Drain {
        /// Turn draining off and exit (for a drain that was left on, e.g. after the cap).
        #[arg(long)]
        cancel: bool,
        /// Give up waiting after this many seconds (the exit code is still 0).
        #[arg(long, default_value_t = DEFAULT_DRAIN_SECS)]
        max_wait: u64,
    },
    /// Config file operations on the running daemon.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Open the web UI (with the token) in your browser. The daemon must already be running.
    Open {
        /// Print the full UI URL (with the token) instead of opening it; used by the Mac app.
        #[arg(long)]
        print_url: bool,
    },
    /// Write a commented starter config (never overwrites an existing file).
    Init,
    /// Check git, claude, tmux, GitHub auth, web assets, config, the Bazel pool and the daemon.
    Doctor,
    /// Install the external tools orochi manages on this host: the shared Bazel pool's
    /// executor (NativeLink), into `<data_dir>/bin` (docs/build-resources.md).
    Install {
        /// Build it with `cargo install` instead of downloading the prebuilt release binary.
        #[arg(long)]
        from_source: bool,
        /// Release to install (default: the version orochi is tested with).
        #[arg(long)]
        version: Option<String>,
        /// Do not ask before installing a Rust toolchain for `--from-source`.
        #[arg(long, short)]
        yes: bool,
    },
    /// Run a build through the daemon's memory gate (what orochi's cargo, make, ninja and bazel
    /// shims in task sessions call): wait while memory is short, then run it and exit with its
    /// status. Without a reachable daemon it just runs the command.
    #[command(hide = true)]
    Gate {
        /// The tool, for the daemon's estimates and messages.
        #[arg(long)]
        tool: String,
        /// The command and its arguments.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        cmd: Vec<std::ffi::OsString>,
    },
    /// Client sessions: per-client, revocable tokens for remote machines and phones.
    Session {
        #[command(subcommand)]
        command: SessionCommand,
    },
    /// Repo commands.
    Repo {
        #[command(subcommand)]
        command: RepoCommand,
    },
    /// Task commands.
    Task {
        #[command(subcommand)]
        command: TaskCommand,
    },
    /// Record a turn snapshot for a task (called from claude hooks; never fails).
    Snapshot {
        #[arg(long)]
        task: String,
        #[arg(long, default_value = "stop")]
        reason: String,
        /// Token file (the agent token); else `OROCHI_TOKEN` / `OROCHI_TOKEN_FILE`.
        #[arg(long)]
        token_file: Option<PathBuf>,
    },
    /// Stdio MCP server exposing the `approve` permission tool (spawned by claude).
    McpApprove {
        #[arg(long)]
        session: String,
        #[arg(
            long,
            env = "OROCHI_DAEMON_URL",
            default_value = "http://127.0.0.1:7878"
        )]
        daemon: String,
        #[arg(long)]
        token_file: PathBuf,
        /// Also offer `enter_worktree` / `exit_worktree` (Codex sessions; Claude has its own
        /// `EnterWorktree`).
        #[arg(long)]
        worktree_tools: bool,
    },
    /// `PermissionRequest` hook for interactive (`claude-tmux`) sessions: asks the daemon and
    /// prints the hook decision (spawned by claude).
    HookPermission {
        #[arg(long)]
        session: String,
        #[arg(
            long,
            env = "OROCHI_DAEMON_URL",
            default_value = "http://127.0.0.1:7878"
        )]
        daemon: String,
        #[arg(long)]
        token_file: PathBuf,
    },
    /// `PreToolUse` hook for stream-json sessions: while the daemon is draining for a restart,
    /// refuses to start new subagents / background jobs. Fails open (spawned by claude).
    HookPreToolUse {
        #[arg(long)]
        session: String,
        #[arg(
            long,
            env = "OROCHI_DAEMON_URL",
            default_value = "http://127.0.0.1:7878"
        )]
        daemon: String,
        #[arg(long)]
        token_file: PathBuf,
    },
    /// `Stop` hook (installed in each clone's `.claude/settings.local.json`): asks the agent to
    /// report its end-of-turn status (the `set_status` tool, or a trailing `orochi-status:` line)
    /// when it forgot. No-op outside orochi sessions.
    HookStopStatus,
    /// Runs a worktree's own `.claude/settings.json` hooks for a session that started at the
    /// clone root and entered the worktree (installed in the clone root's
    /// `.claude/settings.local.json`). No-op elsewhere.
    HookRepo {
        /// Hook event name (`PreToolUse`, `Stop`, ...).
        event: String,
    },
    /// `WorktreeCreate` / `WorktreeRemove` hook (installed in each clone's
    /// `.claude/settings.local.json`): `create` prints the path of a pooled worktree for the
    /// session; `remove` releases it unless it holds work.
    HookWorktree {
        /// `create` or `remove`.
        action: String,
        /// orochi session id; unset for a plain `claude` run in a clone.
        #[arg(long, env = "OROCHI_SESSION_ID")]
        session: Option<String>,
        #[arg(
            long,
            env = "OROCHI_DAEMON_URL",
            default_value = "http://127.0.0.1:7878"
        )]
        daemon: String,
        /// The daemon's Unix socket: a plain `claude` run calls over it without a token.
        #[arg(long, env = "OROCHI_SOCKET")]
        socket: Option<PathBuf>,
        /// The daemon's per-session dir, holding `<session>.token` (the session's agent token).
        #[arg(long)]
        run_dir: Option<PathBuf>,
        /// Hooks written by older versions name the shared agent token, which no longer
        /// exists: its directory locates `run/`.
        #[arg(long, hide = true)]
        token_file: Option<PathBuf>,
    },
    /// Attach to a task's interactive session (`claude-tmux` harness): `tmux attach`, or
    /// `switch-client` when already inside tmux.
    Attach {
        /// Task id, or a unique part of its id or title.
        task: String,
    },
    /// Terminal UI (ratatui): inbox, board, tree, task transcripts, approvals, diffs.
    Tui {
        /// Render one frame as plain text to stdout and exit (connects to the live daemon; for
        /// debugging and scripting).
        #[arg(long, visible_alias = "once")]
        dump: bool,
        /// With --dump: frame width.
        #[arg(long, default_value_t = 120)]
        width: u16,
        /// With --dump: frame height.
        #[arg(long, default_value_t = 40)]
        height: u16,
        /// With --dump: list view to show (inbox, board, tree, tasks).
        #[arg(long)]
        view: Option<String>,
        /// With --dump: open this task (id or title substring).
        #[arg(long)]
        task: Option<String>,
        /// With --dump: key tokens to feed before rendering, e.g. "space b" or "j enter 2".
        #[arg(long)]
        keys: Option<String>,
        /// Colour theme: auto (default; follows COLORFGBG and NO_COLOR), dark, light or mono.
        /// Overrides `OROCHI_TUI_THEME` and the config's `tui_theme`.
        #[arg(long)]
        theme: Option<String>,
        /// Do not capture the mouse (keeps the terminal's native text selection).
        #[arg(long)]
        no_mouse: bool,
    },
    /// Install the daemon as a user service (does not load it).
    Service {
        #[command(subcommand)]
        command: ServiceCommand,
    },
    /// Daemons this machine can connect to (profiles.toml; docs/remote.md).
    Profile {
        #[command(subcommand)]
        command: ProfileCommand,
    },
}

#[derive(Subcommand)]
enum ProfileCommand {
    /// List profiles and their state.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Print the path of profiles.toml (writes a commented template if it is missing).
    Path,
    /// Make a profile reachable (tunnel up, health check, token) and print its URL.
    Connect {
        /// Profile name (default: --profile, OROCHI_PROFILE, or the file's `default`).
        name: Option<String>,
        /// Print `{"name", "url", "token"}`.
        #[arg(long)]
        json: bool,
        /// No effect: tokens are never cached, every connect mints a fresh session.
        #[arg(long)]
        refresh: bool,
    },
    /// Stop a profile's SSH tunnel.
    Disconnect {
        /// Profile name (default: --profile, OROCHI_PROFILE, or the file's `default`).
        name: Option<String>,
        /// Stop every profile's tunnel.
        #[arg(long, conflicts_with = "name")]
        all: bool,
    },
    /// Run a profile's SSH tunnel in the foreground (what `connect` starts in the background).
    #[command(hide = true)]
    Tunnel { name: String },
}

#[derive(Subcommand)]
enum SessionCommand {
    /// Mint a client session token (printed as the last line of stdout). Sessions live in the
    /// daemon's memory only: they end when it restarts, and clients sign in again.
    New {
        /// Client name: 1-64 characters from A-Z a-z 0-9 . _ @ -
        #[arg(long)]
        client: String,
        /// `full` (everything) or `mobile` (no shell, attach or approvals; agents run in auto mode).
        #[arg(long, default_value = "full", value_parser = ["full", "mobile"])]
        scope: String,
        /// Print the daemon's JSON answer (id, client, scope, created_at, token).
        #[arg(long)]
        json: bool,
    },
    /// List the client sessions (no tokens).
    List {
        #[arg(long)]
        json: bool,
    },
    /// Revoke the sessions of a client, or one by id. Their open connections close at once.
    Revoke {
        /// Client name (revokes all of its sessions).
        #[arg(required_unless_present = "id", conflicts_with = "id")]
        client: Option<String>,
        /// Revoke this one session id instead.
        #[arg(long)]
        id: Option<String>,
    },
}

#[derive(Subcommand)]
enum RepoCommand {
    /// Clone a repo (bare + worktree pool) and register it.
    Add {
        url: String,
        #[arg(long)]
        pool_size: Option<u32>,
    },
    /// List registered repos.
    List,
    /// Unregister a repo. Refused while it has tasks that are not archived. Its clone stays on
    /// disk unless --delete-files.
    Remove {
        /// Repo name, owner/name or id.
        repo: String,
        /// Also delete the repo's archived tasks (otherwise refused when it has any).
        #[arg(long)]
        force: bool,
        /// Also delete the clone directory under repos_root.
        #[arg(long)]
        delete_files: bool,
    },
    /// Delete local branches that lose nothing by going: merged into the default branch, or
    /// with every commit on origin (such as the copies an initial clone made of every remote
    /// branch). Branches of tasks still being worked on and checked-out branches stay. The
    /// daemon also does this hourly (`prune_stale_branches`).
    PruneBranches {
        /// Repo name, owner/name or id.
        repo: String,
        /// Only list what would be deleted.
        #[arg(long)]
        dry_run: bool,
    },
    /// Follow a repo whose remote was renamed or moved: point it at the new git URL. Its tasks,
    /// worktrees and directory stay (`repo move` then renames the directory to match).
    Rename {
        /// Repo name, owner/name or id.
        repo: String,
        /// The new git URL.
        url: String,
    },
    /// Move a repo's clone (bare repo + worktrees) to another directory under repos_root.
    /// Without a path: where the current `repos_layout` puts it (e.g. to switch to "flat").
    /// Refused while one of its sessions is at work; idle ones are stopped and resume there.
    Move {
        /// Repo name, owner/name or id.
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        repo: Option<String>,
        /// New directory (absolute, or relative to the current directory; `~/` is expanded by
        /// the daemon).
        #[arg(conflicts_with = "all")]
        path: Option<String>,
        /// Move every repo that is not where `repos_layout` puts it.
        #[arg(long)]
        all: bool,
        /// Only show where it would go.
        #[arg(long)]
        dry_run: bool,
        /// Move even when slots are leased by plain `claude` sessions.
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand)]
enum TaskCommand {
    /// Create a new task.
    New {
        /// Repo name or id.
        #[arg(long)]
        repo: String,
        #[arg(long)]
        title: Option<String>,
        /// work | review | triage | scratch
        #[arg(long)]
        kind: Option<String>,
        /// Harness: claude | claude-tmux (default: repo.toml / config `default_harness`).
        #[arg(long)]
        harness: Option<String>,
        /// Permission mode: manual | acceptEdits | plan | auto | dontAsk | bypassPermissions
        /// (default: config; bypassPermissions needs `allow_bypass_permissions`).
        #[arg(long)]
        mode: Option<String>,
        /// Model alias (fable, opus, sonnet, haiku) or a full model name; an OpenAI `gpt-…` model runs under Codex (default: config).
        #[arg(long)]
        model: Option<String>,
        /// Effort: low | medium | high | xhigh | max (default: config / claude's).
        #[arg(long)]
        effort: Option<String>,
        /// Lease a worktree (own branch) up front instead of starting in the repo's shared
        /// main checkout; the agent can also enter one itself with EnterWorktree.
        #[arg(long)]
        worktree: bool,
        /// Initial prompt.
        prompt: String,
    },
    /// Change a task's permission mode / model / effort. Applies from the next turn (the idle
    /// session restarts with `--resume`; a running turn finishes first).
    Set {
        /// Task id, or a unique part of its id or title.
        task: String,
        #[arg(long)]
        mode: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
        /// Go back to the configured default for `mode`, `model` or `effort` (repeatable).
        #[arg(long, value_name = "FIELD")]
        clear: Vec<String>,
    },
    /// List tasks.
    List {
        /// Include done tasks.
        #[arg(long)]
        all: bool,
        /// List archived tasks instead.
        #[arg(long, conflicts_with = "all")]
        archived: bool,
    },
    /// Archive a task: stop its session, release its worktree slot and hide it from lists, board
    /// and inbox (reversible with `unarchive`). `done` is an alias.
    #[command(alias = "done")]
    Archive {
        /// Task id, or a unique part of its id or title.
        #[arg(required_unless_present = "done", conflicts_with = "done")]
        task: Option<String>,
        /// Discard unsaved work in the worktree.
        #[arg(long)]
        force: bool,
        /// What to do with the task's branch when it is not merged (a merged one is always
        /// deleted). Without it, an unmerged branch makes the archive fail with the reason.
        #[arg(long, value_parser = ["delete", "keep"], conflicts_with = "done")]
        branch: Option<String>,
        /// Kill what still runs in the task's terminal. Without it, a command running there
        /// makes the archive fail and names it (an idle shell is closed either way).
        #[arg(long, conflicts_with = "done")]
        kill_terminal: bool,
        /// Archive even though the task's report has follow-ups still open. Without it, open
        /// follow-ups make the archive fail and name them.
        #[arg(long, conflicts_with = "done")]
        allow_open_follow_ups: bool,
        /// Archive every already-finished task instead (those with open follow-ups stay).
        #[arg(long)]
        done: bool,
        /// With --done: only tasks of this repo (name or id).
        #[arg(long, requires = "done")]
        repo: Option<String>,
    },
    /// Restore an archived task.
    Unarchive {
        /// Task id, or a unique part of its id or title.
        task: String,
    },
    /// Delete a done or archived task and everything it owns (irreversible). Shows what will be
    /// removed first and asks; the local branch is only deleted when it is fully pushed or
    /// merged. Never touches the remote.
    Rm {
        /// Task id, or a unique part of its id or title.
        task: String,
        /// Do not ask for confirmation (required when stdin is not a terminal).
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Rename a task. Only the title changes; the branch name and slot stay as they are.
    Rename {
        /// Task id, or a unique part of its id or title.
        task: String,
        /// The new title (several words are joined with spaces).
        #[arg(required = true, num_args = 1..)]
        title: Vec<String>,
    },
}

#[derive(Subcommand)]
enum ServiceCommand {
    /// Write a launchd plist (macOS) or systemd user unit (Linux).
    Install {
        /// Print the file instead of writing it.
        #[arg(long)]
        print: bool,
    },
}

struct Ctx {
    config: Config,
}

impl Ctx {
    fn load(path: Option<PathBuf>) -> anyhow::Result<Self> {
        let path = path.unwrap_or_else(Config::default_path);
        let config = Config::load(&path).with_context(|| format!("loading {}", path.display()))?;
        Ok(Self { config })
    }

    fn url(&self) -> String {
        if let Ok(u) = std::env::var("OROCHI_DAEMON_URL") {
            return u;
        }
        let b = &self.config.bind;
        let b = b.replace("0.0.0.0", "127.0.0.1");
        format!("http://{b}")
    }

    fn socket(&self) -> PathBuf {
        std::env::var_os("OROCHI_SOCKET")
            .map(PathBuf::from)
            .unwrap_or_else(|| self.config.socket_path())
    }

    /// A session token for HTTP/TCP: `OROCHI_TOKEN`, else the file in `OROCHI_TOKEN_FILE`
    /// (both from `orochi session new` on the daemon's host). None for the local daemon, which
    /// is reached over its Unix socket without a token.
    fn token(&self) -> anyhow::Result<Option<String>> {
        if let Ok(t) = std::env::var("OROCHI_TOKEN") {
            return Ok(Some(t));
        }
        match std::env::var_os("OROCHI_TOKEN_FILE").map(PathBuf::from) {
            Some(path) => orochi_daemon::auth::read_token(&path)
                .map(Some)
                .with_context(|| format!("reading token {}", path.display())),
            None => Ok(None),
        }
    }

    /// The local Unix socket, unless this process talks to another profile's daemon (the
    /// socket here belongs to this machine's daemon).
    fn socket_opt(&self) -> Option<PathBuf> {
        (!is_remote()).then(|| self.socket())
    }

    fn client(&self) -> anyhow::Result<DaemonClient> {
        Ok(DaemonClient::new(
            self.url(),
            self.token()?.unwrap_or_default(),
            self.socket_opt(),
        ))
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // Hooks must be silent and never fail.
    let quiet = matches!(
        cli.command,
        Command::Snapshot { .. }
            | Command::McpApprove { .. }
            | Command::HookPermission { .. }
            | Command::HookWorktree { .. }
            | Command::HookStopStatus
            | Command::HookRepo { .. }
            | Command::Tui { .. }
            | Command::Gate { .. }
    );
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        tracing_subscriber::EnvFilter::new(if matches!(cli.command, Command::Tui { .. }) {
            "off" // stderr would corrupt the screen
                  // ssh-agent-lib logs every refused agent request as an error; orochi's own
                  // warning says why.
        } else if quiet {
            "warn,ssh_agent_lib=off"
        } else {
            "info,ssh_agent_lib=off"
        })
    });
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
    // Before the runtime starts (single-threaded, so exporting env vars is safe): point client
    // commands at the chosen profile's daemon.
    if uses_profile(&cli.command) {
        if let Err(e) = apply_profile(&cli) {
            eprintln!("orochi: {}", output::block(&format!("{e:#}")));
            return ExitCode::from(1);
        }
    }
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("orochi: cannot start runtime: {e}");
            return ExitCode::from(1);
        }
    };
    if let Command::Gate { tool, cmd } = cli.command {
        let socket = std::env::var_os("OROCHI_GATE_SOCKET").map(PathBuf::from);
        let code = rt.block_on(orochi_daemon::build_gate::run_client(socket, tool, cmd));
        return ExitCode::from(u8::try_from(code).unwrap_or(1));
    }
    match rt.block_on(run(cli)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.is::<Cancelled>() => {
            eprintln!("{e}");
            ExitCode::from(130)
        }
        Err(e) => {
            eprintln!("orochi: {}", output::block(&format!("{e:#}")));
            ExitCode::from(1)
        }
    }
}

/// Commands that talk to a daemon as a client and so follow `--profile`. The daemon itself,
/// hooks (they run beside the daemon, with its env), local setup and the profile/tunnel
/// management commands do not.
fn uses_profile(c: &Command) -> bool {
    !matches!(
        c,
        Command::Daemon { .. }
            | Command::Snapshot { .. }
            | Command::McpApprove { .. }
            | Command::HookPermission { .. }
            | Command::HookPreToolUse { .. }
            | Command::HookWorktree { .. }
            | Command::HookStopStatus
            | Command::HookRepo { .. }
            | Command::Init
            | Command::Doctor
            | Command::Install { .. }
            | Command::Gate { .. }
            | Command::Service { .. }
            | Command::Profile { .. }
    )
}

/// Env var naming the profile this process was pointed at (read by `Ctx` and the TUI).
const ACTIVE_PROFILE: &str = "OROCHI_ACTIVE_PROFILE";

fn chosen_profile(
    cli_profile: Option<&str>,
    profiles: &orochi_core::profiles::Profiles,
) -> anyhow::Result<orochi_core::profiles::Profile> {
    let name = cli_profile
        .filter(|s| !s.is_empty())
        .unwrap_or(&profiles.default);
    profiles.get(name).cloned().ok_or_else(|| {
        anyhow::anyhow!(
            "unknown profile {name:?} (known: {}); see `orochi profile path`",
            profiles.names().join(", ")
        )
    })
}

/// File naming the profile `orochi tui` last ran against: without `--profile` / OROCHI_PROFILE the
/// TUI reopens it (switching profiles from the palette re-runs with `--profile`, which records it).
fn last_tui_profile_path(ctx: &Ctx) -> std::path::PathBuf {
    ctx.config.data_dir().join("tui-last-profile")
}

/// The remembered profile, if it still exists.
fn remembered_profile(
    raw: Option<&str>,
    profiles: &orochi_core::profiles::Profiles,
) -> Option<String> {
    let name = raw?.trim();
    profiles.get(name).map(|p| p.name.clone())
}

fn apply_profile(cli: &Cli) -> anyhow::Result<()> {
    let ctx = Ctx::load(cli.config.clone())?;
    let profiles = tunnel::load(&ctx.config.config_dir())?;
    let tui = matches!(cli.command, Command::Tui { dump: false, .. });
    let last_path = last_tui_profile_path(&ctx);
    let remembered = if tui && cli.profile.as_deref().is_none_or(str::is_empty) {
        let raw = std::fs::read_to_string(&last_path).ok();
        remembered_profile(raw.as_deref(), &profiles)
    } else {
        None
    };
    let p = chosen_profile(cli.profile.as_deref().or(remembered.as_deref()), &profiles)?;
    if tui {
        // Best effort: a read-only data dir only loses the memory.
        if let Some(dir) = last_path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&last_path, &p.name);
    }
    std::env::set_var(ACTIVE_PROFILE, &p.name);
    if p.target == orochi_core::profiles::Target::Local {
        return Ok(());
    }
    let c = tunnel::connect(
        cli.config.as_deref(),
        &ctx.config.data_dir(),
        &p,
        &tunnel::client_label(if tui { "tui" } else { "cli" }),
        &mut |pr| eprintln!("orochi: {}…", pr.text),
    )?;
    std::env::set_var("OROCHI_DAEMON_URL", &c.url);
    std::env::set_var("OROCHI_TOKEN", &c.token);
    Ok(())
}

/// The profile this process talks to (`local` unless `--profile` picked another).
fn active_profile() -> String {
    std::env::var(ACTIVE_PROFILE)
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| orochi_core::profiles::LOCAL.into())
}

fn is_remote() -> bool {
    active_profile() != orochi_core::profiles::LOCAL
}

async fn run(cli: Cli) -> anyhow::Result<()> {
    match cli.command {
        Command::Profile { command } => profile_cmd(cli.config, cli.profile, command).await,
        Command::Snapshot {
            task,
            reason,
            token_file,
        } => {
            // Runs inside claude's Stop hook: be quick, quiet, and always exit 0.
            let _ = snapshot(cli.config, &task, &reason, token_file).await;
            Ok(())
        }
        Command::McpApprove {
            session,
            daemon,
            token_file,
            worktree_tools,
        } => orochi_daemon::mcp_approve(session, daemon, &token_file, worktree_tools).await,
        Command::HookStopStatus => {
            orochi_daemon::hook_stop_status();
            Ok(())
        }
        Command::HookRepo { event } => {
            let code = orochi_daemon::hook_repo(&event).await;
            if code != 0 {
                std::process::exit(code);
            }
            Ok(())
        }
        Command::HookPermission {
            session,
            daemon,
            token_file,
        } => orochi_daemon::hook_permission(session, daemon, &token_file).await,
        Command::HookPreToolUse {
            session,
            daemon,
            token_file,
        } => {
            orochi_daemon::hook_pre_tool_use(session, daemon, &token_file).await;
            Ok(())
        }
        Command::HookWorktree {
            action,
            session,
            daemon,
            socket,
            run_dir,
            token_file,
        } => {
            let ctx = Ctx::load(cli.config.clone())
                .or_else(|_| Ctx::load(Some(PathBuf::from("/nonexistent"))))?;
            let run_dir = run_dir
                .or_else(|| token_file.and_then(|f| Some(f.parent()?.join("run"))))
                .unwrap_or_else(|| ctx.config.data_dir().join("run"));
            let socket = socket.unwrap_or_else(|| ctx.config.socket_path());
            match orochi_daemon::hook_worktree(&action, session, daemon, &run_dir, &socket).await {
                Ok(out) => {
                    if !out.is_empty() {
                        println!("{out}");
                    }
                    Ok(())
                }
                Err(e) => bail!("{e}"),
            }
        }
        Command::Attach { task } => attach(Ctx::load(cli.config)?, &task).await,
        Command::Daemon {
            bind,
            foreground,
            open,
            stop,
            now,
        } => {
            if stop {
                let opts = StopOpts {
                    now,
                    force: false,
                    timeout: None,
                };
                return stop_daemon(Ctx::load(cli.config)?, opts).await;
            }
            let mut ctx = Ctx::load(cli.config.clone())?;
            if let Some(b) = bind {
                ctx.config.bind = b;
            }
            if foreground {
                if daemon_running(&ctx).await {
                    println!(
                        "orochi is already running at {} (stop it with `orochi stop` or `make stop`, or Ctrl-C in the terminal that started it).",
                        ctx.url()
                    );
                    if open {
                        open_ui(&ctx).await?;
                    }
                    return Ok(());
                }
                if open {
                    let wait = Ctx {
                        config: ctx.config.clone(),
                    };
                    tokio::spawn(async move {
                        for _ in 0..150 {
                            if daemon_running(&wait).await {
                                let _ = open_ui(&wait).await;
                                return;
                            }
                            tokio::time::sleep(Duration::from_millis(200)).await;
                        }
                    });
                }
                orochi_daemon::run(ctx.config).await
            } else {
                spawn_detached(&ctx, cli.config).await?;
                if open {
                    for _ in 0..150 {
                        if daemon_running(&ctx).await {
                            return open_ui(&ctx).await;
                        }
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                    bail!(
                        "daemon did not start listening; see {}",
                        ctx.config.data_dir().join("daemon.log").display()
                    );
                }
                Ok(())
            }
        }
        Command::Stop {
            now,
            force,
            timeout,
        } => {
            let opts = StopOpts {
                now,
                force,
                timeout,
            };
            stop_daemon(Ctx::load(cli.config)?, opts).await
        }
        Command::Start => start_daemon(Ctx::load(cli.config.clone())?, cli.config).await,
        Command::Drain { max_wait, cancel } => {
            let ctx = Ctx::load(cli.config)?;
            if cancel {
                drain_cancel(&ctx).await
            } else {
                drain(&ctx, max_wait, "orochi drain").await
            }
        }
        Command::Config {
            command: ConfigCommand::Reload,
        } => {
            let ctx = Ctx::load(cli.config)?;
            let (status, v) = ctx
                .client()?
                .request("POST", "/api/config/reload", Some(json!({})), None)
                .await?;
            if !(200..300).contains(&status) {
                bail!(
                    "reload failed (HTTP {status}): {}",
                    v.pointer("/error/message")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown error")
                );
            }
            let restart = v["restart_required"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            if restart.is_empty() {
                println!("config reloaded");
            } else {
                let names: Vec<&str> = restart.iter().filter_map(Value::as_str).collect();
                println!(
                    "config reloaded; restart needed for: {}",
                    output::line(&names.join(", "))
                );
            }
            Ok(())
        }
        Command::Config {
            command: ConfigCommand::Path,
        } => {
            let path = cli.config.unwrap_or_else(Config::default_path);
            write_starter_config(&path)?;
            println!("{}", path.display());
            Ok(())
        }
        Command::Open { print_url } => {
            let ctx = Ctx::load(cli.config)?;
            if !daemon_running(&ctx).await {
                bail!(
                    "the daemon is not running at {}. Start it with `orochi start` (detached or the installed service) or `make run` (from the repo), then retry",
                    ctx.url()
                );
            }
            if print_url {
                println!("{}", output::line(&login_url(&ctx).await?));
                return Ok(());
            }
            open_ui(&ctx).await
        }
        Command::Init => init(cli.config),
        Command::Doctor => doctor(cli.config).await,
        // Handled in `main`, which needs its exit code.
        Command::Gate { .. } => Ok(()),
        Command::Install {
            from_source,
            version,
            yes,
        } => {
            let ctx = Ctx::load(cli.config)?;
            install::run(
                &ctx.config.data_dir(),
                install::Opts {
                    from_source,
                    version,
                    yes,
                },
            )
            .await?;
            // Let a running daemon (and its clients) see the executor at once.
            if let Ok(client) = ctx.client() {
                let _ = client
                    .request(
                        "GET",
                        "/api/bazel-pool?refresh=true",
                        None,
                        Some(Duration::from_secs(3)),
                    )
                    .await;
            }
            Ok(())
        }
        Command::Session { command } => {
            let client = Ctx::load(cli.config)?.client()?;
            match command {
                SessionCommand::New {
                    client: name,
                    scope,
                    json,
                } => session::new(&client, &name, &scope, json).await,
                SessionCommand::List { json } => session::list(&client, json).await,
                SessionCommand::Revoke { client: name, id } => {
                    session::revoke(&client, name.as_deref(), id.as_deref()).await
                }
            }
        }
        Command::Repo { command } => repo(Ctx::load(cli.config)?, command).await,
        Command::Task { command } => task(Ctx::load(cli.config)?, command).await,
        Command::Tui {
            dump,
            width,
            height,
            view,
            task,
            keys,
            theme,
            no_mouse,
        } => {
            let ctx = Ctx::load(cli.config)?;
            let theme = {
                let raw = theme
                    .or_else(|| std::env::var("OROCHI_TUI_THEME").ok())
                    .or_else(|| ctx.config.tui_theme.clone());
                match raw {
                    None => orochi_tui::theme::Pref::Auto,
                    Some(t) => orochi_tui::theme::Pref::parse(&t).ok_or_else(|| {
                        anyhow::anyhow!("unknown theme {t:?} (auto, dark, light, mono)")
                    })?,
                }
            };
            let profiles = tunnel::load(&ctx.config.config_dir())
                .map(|p| p.names())
                .unwrap_or_else(|_| vec![orochi_core::profiles::LOCAL.into()]);
            let conn = orochi_tui::Connection {
                base: ctx.url(),
                token: ctx.token()?.unwrap_or_default(),
                socket: ctx.socket_opt(),
                profile: active_profile(),
                profiles,
                web_base: ctx
                    .config
                    .notifications
                    .web_base_url
                    .clone()
                    .unwrap_or_else(|| ctx.url()),
            };
            if dump {
                let opts = orochi_tui::DumpOpts {
                    width,
                    height,
                    view,
                    task,
                    keys,
                    theme,
                };
                print!("{}", orochi_tui::dump(conn, opts).await?);
                Ok(())
            } else {
                // A remote profile's session ends when its daemon restarts: on a 401 the TUI
                // exits and the same profile is re-run (minting a new session), at most once
                // per REAUTH_MIN_SECS so a daemon that keeps refusing cannot loop.
                let now = unix_now();
                let recent = std::env::var(REAUTH_STAMP)
                    .ok()
                    .and_then(|v| v.parse::<u64>().ok())
                    .is_some_and(|t| now.saturating_sub(t) < REAUTH_MIN_SECS);
                let next = orochi_tui::run(
                    conn,
                    orochi_tui::RunOpts {
                        theme,
                        mouse: !no_mouse && std::env::var_os("OROCHI_TUI_NO_MOUSE").is_none(),
                        reauth: is_remote() && !recent,
                    },
                )
                .await?;
                match next {
                    orochi_tui::Exit::Switch(profile) => rerun_with_profile(&profile, None),
                    orochi_tui::Exit::Reauth => rerun_with_profile(&active_profile(), Some(now)),
                    orochi_tui::Exit::Quit => Ok(()),
                }
            }
        }
        Command::Service { command } => {
            let ctx = Ctx::load(cli.config)?;
            match command {
                ServiceCommand::Install { print } => service_install(&ctx, print),
            }
        }
    }
}

async fn snapshot(
    config: Option<PathBuf>,
    task: &str,
    reason: &str,
    token_file: Option<PathBuf>,
) -> anyhow::Result<()> {
    let ctx = Ctx::load(config).or_else(|_| Ctx::load(Some(PathBuf::from("/nonexistent"))))?;
    let client = match token_file {
        Some(f) => DaemonClient::new(
            ctx.url(),
            orochi_daemon::auth::read_token(&f)?,
            Some(ctx.socket()),
        ),
        None => ctx.client()?,
    };
    let body = json!({"task_id": task, "reason": reason});
    client
        .request(
            "POST",
            "/internal/snapshot",
            Some(body),
            Some(Duration::from_secs(10)),
        )
        .await?;
    Ok(())
}

/// Mint a `full` session named `<prefix>@<host>` over the socket and return its token.
async fn mint_local(client: &DaemonClient, prefix: &str) -> anyhow::Result<String> {
    let v = client
        .mint_session(&tunnel::client_label(prefix), "full")
        .await
        .context("minting a session over the daemon's Unix socket (is the daemon running?)")?;
    v.get("token")
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .context("the daemon returned no token")
}

async fn daemon_running(ctx: &Ctx) -> bool {
    let Ok(client) = ctx.client() else {
        return false;
    };
    matches!(
        client
            .request("GET", "/api/health", None, Some(Duration::from_secs(1)))
            .await,
        Ok((200, _))
    )
}

/// `<url>/?code=<one-time login code>`: the page trades the code for a `browser@<host>` session
/// (`POST /api/login`). The code works once and for 60 s, so the URL is worthless in browser
/// history, `ps` or scrollback; a session token never appears in it.
async fn login_url(ctx: &Ctx) -> anyhow::Result<String> {
    let client = ctx.client()?;
    let v = client
        .call(
            "POST",
            "/api/login-codes",
            Some(serde_json::json!({"client": tunnel::client_label("browser")})),
        )
        .await
        .context("minting a login code (is the daemon running?)")?;
    let code = v
        .get("code")
        .and_then(Value::as_str)
        .filter(|c| !c.is_empty())
        .context("the daemon returned no login code")?;
    Ok(format!("{}/?code={code}", ctx.url()))
}

/// Open the web UI with a one-time login code (see [`login_url`]); when no browser can be
/// launched (or `OROCHI_NO_OPEN` is set) print the URL instead.
async fn open_ui(ctx: &Ctx) -> anyhow::Result<()> {
    let url = login_url(ctx).await?;
    if open::open_url(&url) {
        println!("opened {} in your browser", ctx.url());
    } else {
        println!("open this URL in a browser: {}", output::line(&url));
    }
    Ok(())
}

/// `orochi init`: write the starter config unless a file already exists.
fn init(config: Option<PathBuf>) -> anyhow::Result<()> {
    let path = config.unwrap_or_else(Config::default_path);
    if write_starter_config(&path)? {
        println!("wrote {}", path.display());
        println!("everything in it is commented out; edit it to enable the PR inbox etc.");
    } else {
        println!("{} already exists; left untouched", path.display());
    }
    Ok(())
}

/// Write the starter config to `path` unless a file is already there; true when written.
fn write_starter_config(path: &Path) -> anyhow::Result<bool> {
    use std::io::Write;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut f) => {
            f.write_all(orochi_core::config::STARTER_CONFIG.as_bytes())
                .with_context(|| format!("writing {}", path.display()))?;
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e).with_context(|| format!("writing {}", path.display())),
    }
}

async fn doctor(config: Option<PathBuf>) -> anyhow::Result<()> {
    let path = config.unwrap_or_else(Config::default_path);
    let loaded = Config::load(&path);
    let parse = loaded.as_ref().map(|_| ()).map_err(|e| e.to_string());
    let cfg = loaded.unwrap_or_default();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let ctx = Ctx {
        config: cfg.clone(),
    };
    let running = daemon_running(&ctx).await;
    let checks = vec![
        doctor::check_git(),
        doctor::check_claude(&cfg.claude_bin),
        doctor::check_codex(&doctor::probe_codex(
            orochi_harness::codex::resolve_codex_bin(&cfg.codex_bin),
        )),
        doctor::check_tmux(&cfg.tmux_bin),
        doctor::check_github(home.as_deref()),
        doctor::check_web(orochi_daemon::resolve_web_dir(&cfg).as_deref()),
        doctor::check_config(&path, parse),
        doctor::check_bazel_pool(
            &cfg.bazel,
            &cfg.data_dir(),
            std::env::var("PATH").ok().as_deref(),
        ),
        doctor::check_session_scopes(
            &cfg.limits,
            cfg!(target_os = "linux"),
            doctor::which("systemd-run").as_deref(),
            std::fs::read_to_string("/proc/meminfo").ok().and_then(|m| {
                m.lines()
                    .find_map(|l| l.strip_prefix("SwapTotal:"))
                    .and_then(|v| v.split_whitespace().next()?.parse().ok())
            }),
        ),
        doctor::check_daemon(&ctx.url(), running),
    ];
    if doctor::report(&checks) {
        Ok(())
    } else {
        bail!("some checks failed (see fix hints above)")
    }
}

async fn spawn_detached(ctx: &Ctx, config: Option<PathBuf>) -> anyhow::Result<()> {
    let client = ctx.client()?;
    if let Ok((200, _)) = client
        .request("GET", "/api/health", None, Some(Duration::from_secs(1)))
        .await
    {
        println!("daemon already running at {}", ctx.url());
        return Ok(());
    }
    let data_dir = ctx.config.data_dir();
    orochi_daemon::auth::ensure_private_dir(&data_dir)?;
    let log_path = data_dir.join("daemon.log");
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)?;
    let mut cmd = std::process::Command::new(std::env::current_exe()?);
    cmd.arg("daemon")
        .arg("--foreground")
        .arg("--bind")
        .arg(&ctx.config.bind);
    if let Some(c) = config {
        cmd.arg("--config").arg(c);
    }
    use std::os::unix::process::CommandExt;
    let child = cmd
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .process_group(0)
        .spawn()
        .context("spawning daemon")?;
    println!(
        "daemon started (pid {}), logging to {}",
        child.id(),
        log_path.display()
    );
    Ok(())
}

async fn repo(ctx: Ctx, cmd: RepoCommand) -> anyhow::Result<()> {
    let client = ctx.client()?;
    match cmd {
        RepoCommand::Add { url, pool_size } => {
            let mut body = json!({"remote_url": url});
            if let Some(p) = pool_size {
                body["pool_size"] = json!(p);
            }
            let v = client.call("POST", "/api/repos", Some(body)).await?;
            println!(
                "added {} ({}), cloning in the background to {} (see `orochi repo list`)",
                output::field(&v["repo"]["name"], "?"),
                output::field(&v["repo"]["id"], "?"),
                output::field(&v["repo"]["root_path"], "?"),
            );
        }
        RepoCommand::Remove {
            repo,
            force,
            delete_files,
        } => {
            let id = resolve_repo(&client, &repo).await?;
            let path = format!("/api/repos/{id}?force={force}&delete_files={delete_files}");
            client.call("DELETE", &path, None).await?;
            if delete_files {
                println!("removed {repo} ({id}) and deleted its files");
            } else {
                println!("removed {repo} ({id}); its clone is still on disk");
            }
        }
        RepoCommand::PruneBranches { repo, dry_run } => {
            let id = resolve_repo(&client, &repo).await?;
            let v = client
                .call(
                    "POST",
                    &format!("/api/repos/{id}/prune-branches?dry_run={dry_run}"),
                    None,
                )
                .await?;
            let list = v["branches"].as_array().cloned().unwrap_or_default();
            for b in &list {
                println!(
                    "{}  ({})",
                    output::field(&b["name"], ""),
                    output::field(&b["reason"], "")
                );
            }
            let verb = if dry_run { "would delete" } else { "deleted" };
            println!("{verb} {} branch(es) in {repo}", list.len());
        }
        RepoCommand::Rename { repo, url } => {
            let id = resolve_repo(&client, &repo).await?;
            let v = client
                .call(
                    "POST",
                    &format!("/api/repos/{id}/rename"),
                    Some(json!({"remote_url": url})),
                )
                .await?;
            println!(
                "{} is now {} ({}); its clone stays at {}",
                output::line(&repo),
                output::line(&move_label(&v)),
                output::field(&v["remote_url"], "?"),
                output::field(&v["root_path"], "?"),
            );
        }
        RepoCommand::Move {
            repo,
            path,
            all,
            dry_run,
            force,
        } => {
            if all {
                return move_all_repos(&client, dry_run, force).await;
            }
            let Some(repo) = repo else {
                bail!("name a repo, or pass --all");
            };
            let id = resolve_repo(&client, &repo).await?;
            let mut body = json!({"force": force, "dry_run": dry_run});
            if let Some(p) = path {
                let p = if !p.starts_with('~') && !std::path::Path::new(&p).is_absolute() {
                    std::env::current_dir()?
                        .join(p)
                        .to_string_lossy()
                        .into_owned()
                } else {
                    p
                };
                body["path"] = json!(p);
            }
            let v = client
                .call("POST", &format!("/api/repos/{id}/move"), Some(body))
                .await?;
            print_move(&v, &move_label(&v["repo"]));
        }
        RepoCommand::List => {
            let v = client.call("GET", "/api/repos", None).await?;
            for r in v.as_array().into_iter().flatten() {
                let status = match r["clone"]["state"].as_str() {
                    Some("cloning") => format!(
                        " [cloning {}]",
                        r["clone"]["percent"]
                            .as_u64()
                            .map_or(String::new(), |p| format!("{p}%"))
                    ),
                    Some(_) => " [clone failed]".to_string(),
                    None => String::new(),
                };
                println!(
                    "{}  {:<20} {:<12} {}{status}",
                    output::field(&r["id"], ""),
                    output::field(&r["name"], ""),
                    output::field(&r["default_branch"], ""),
                    output::field(&r["remote_url"], ""),
                );
            }
        }
    }
    Ok(())
}

fn move_label(r: &Value) -> String {
    r["full_name"]
        .as_str()
        .or(r["name"].as_str())
        .unwrap_or("?")
        .to_string()
}

/// One `RepoMove` answer: moved, would move (dry run) or already in place; plus its warnings.
fn print_move(v: &Value, name: &str) {
    let name = output::line(name);
    let (from, to) = (output::field(&v["from"], "?"), output::field(&v["to"], "?"));
    if v["moved"].as_bool() == Some(true) {
        println!("moved {name}: {from} -> {to}");
    } else if from != to {
        println!("would move {name}: {from} -> {to}");
    } else {
        println!("{name} is already at {from}");
    }
    for w in v["warnings"].as_array().into_iter().flatten() {
        eprintln!("  warning: {}", output::field(w, ""));
    }
}

/// `orochi repo move --all`: plan every repo with a dry run (repos that cannot move, e.g. busy
/// or cross-device, are skipped with the reason), then move the planned ones one at a time,
/// stopping at the first failure.
async fn move_all_repos(client: &DaemonClient, dry_run: bool, force: bool) -> anyhow::Result<()> {
    let repos = client.call("GET", "/api/repos", None).await?;
    let mut plan: Vec<(String, String)> = Vec::new();
    let mut skipped: Vec<(String, String)> = Vec::new();
    let mut in_place = 0;
    for r in repos.as_array().into_iter().flatten() {
        let name = move_label(r);
        let Some(id) = r["id"].as_str() else { continue };
        if let Some(state) = r["clone"]["state"].as_str() {
            skipped.push((name, format!("clone {state}")));
            continue;
        }
        let body = json!({"dry_run": true, "force": force});
        match client
            .call("POST", &format!("/api/repos/{id}/move"), Some(body))
            .await
        {
            Ok(v) if v["from"] == v["to"] => in_place += 1,
            Ok(v) => {
                print_move(&v, &name);
                plan.push((id.to_string(), name));
            }
            Err(e) => skipped.push((name, format!("{e:#}"))),
        }
    }
    for (name, why) in &skipped {
        println!("skip {}: {}", output::line(name), output::line(why));
    }
    if in_place > 0 {
        println!(
            "{in_place} repo{} already in place",
            if in_place == 1 { "" } else { "s" }
        );
    }
    if dry_run || plan.is_empty() {
        if plan.is_empty() {
            println!("nothing to move");
        }
        return Ok(());
    }
    for (i, (id, name)) in plan.iter().enumerate() {
        let body = json!({"force": force});
        match client
            .call("POST", &format!("/api/repos/{id}/move"), Some(body))
            .await
        {
            Ok(v) => print_move(&v, name),
            Err(e) => {
                let rest: Vec<&str> = plan[i + 1..].iter().map(|(_, n)| n.as_str()).collect();
                if !rest.is_empty() {
                    println!("not attempted: {}", output::line(&rest.join(", ")));
                }
                bail!("moving {name} failed: {e:#}");
            }
        }
    }
    Ok(())
}

async fn resolve_repo(client: &DaemonClient, name_or_id: &str) -> anyhow::Result<String> {
    let v = client.call("GET", "/api/repos", None).await?;
    let repos = v.as_array().cloned().unwrap_or_default();
    let s = |r: &Value, k: &str| r[k].as_str().unwrap_or("").to_string();
    if let Some(r) = repos.iter().find(|r| s(r, "id") == name_or_id) {
        return Ok(s(r, "id"));
    }
    let matches: Vec<_> = repos
        .iter()
        .filter(|r| s(r, "name") == name_or_id || s(r, "full_name") == name_or_id)
        .collect();
    match matches.as_slice() {
        [one] => Ok(s(one, "id")),
        [] => bail!("no repo named {name_or_id:?} (see `orochi repo list`)"),
        many => bail!(
            "repo name {name_or_id:?} is ambiguous; use one of: {}",
            many.iter()
                .map(|r| s(r, "id"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Resolve a task by id or a unique substring of its id/title among open tasks.
async fn resolve_task(client: &DaemonClient, needle: &str) -> anyhow::Result<String> {
    resolve_task_in(client, needle, "/api/tasks", "open").await
}

/// Resolve against the task list at `path` (`what` names the list in the error message).
async fn resolve_task_in(
    client: &DaemonClient,
    needle: &str,
    path: &str,
    what: &str,
) -> anyhow::Result<String> {
    let v = client.call("GET", path, None).await?;
    let tasks = v.as_array().cloned().unwrap_or_default();
    let s = |t: &Value, k: &str| t[k].as_str().unwrap_or("").to_string();
    if let Some(t) = tasks.iter().find(|t| s(t, "id") == needle) {
        return Ok(s(t, "id"));
    }
    let lower = needle.to_lowercase();
    let hits: Vec<_> = tasks
        .iter()
        .filter(|t| {
            s(t, "id").to_lowercase().contains(&lower)
                || s(t, "title").to_lowercase().contains(&lower)
        })
        .collect();
    match hits.as_slice() {
        [one] => Ok(s(one, "id")),
        [] => bail!("no {what} task matches {needle:?} (see `orochi task list`)"),
        many => bail!(
            "{needle:?} matches {} tasks; use an id: {}",
            many.len(),
            many.iter()
                .map(|t| s(t, "id"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// `orochi attach <task>`: exec `tmux attach`, or `switch-client` inside tmux.
async fn attach(ctx: Ctx, needle: &str) -> anyhow::Result<()> {
    use std::os::unix::process::CommandExt;
    let client = ctx.client()?;
    let id = resolve_task(&client, needle).await?;
    let v = client
        .call("GET", &format!("/api/tasks/{id}/attach"), None)
        .await?;
    if v["kind"] != "tmux" {
        bail!("unsupported attach kind {}", v["kind"]);
    }
    let target = orochi_harness::tmux::AttachTarget {
        target: v["target"].as_str().unwrap_or_default().to_string(),
        socket: v["socket"].as_str().map(str::to_string),
    };
    // The program run here is this machine's own `tmux_bin`, never one the daemon names: the
    // daemon may be on another host, and only says which session to show.
    let tmux = ctx.config.tmux_bin.as_str();
    // Inside tmux on the same server, switch instead of nesting a client. (A different server,
    // `-L`, cannot be switched to, so nesting is unavoidable there.)
    let argv = if std::env::var_os("TMUX").is_some() && target.socket.is_none() {
        target.switch_argv(tmux)
    } else {
        target.attach_argv(tmux)
    };
    let err = std::process::Command::new(&argv[0]).args(&argv[1..]).exec();
    bail!("cannot run {}: {err}", argv.join(" "))
}

/// One line: the effective mode / model / effort of a task view and where each came from.
fn describe_settings(v: &serde_json::Value) -> String {
    let part = |name: &str, key: &str| {
        let e = &v["effective"][key];
        format!(
            "{name} {} ({})",
            output::field(&e["value"], "claude default"),
            output::field(&e["source"], "?")
        )
    };
    format!(
        "{}  {}, {}, {}",
        output::field(&v["id"], "?"),
        part("mode", "permission_mode"),
        part("model", "model"),
        part("effort", "effort")
    )
}

async fn task(ctx: Ctx, cmd: TaskCommand) -> anyhow::Result<()> {
    let client = ctx.client()?;
    match cmd {
        TaskCommand::New {
            repo,
            title,
            kind,
            harness,
            mode,
            model,
            effort,
            worktree,
            prompt,
        } => {
            let repo_id = resolve_repo(&client, &repo).await?;
            let mut body = json!({"repo_id": repo_id, "prompt": prompt});
            for (k, v) in [
                ("permission_mode", mode),
                ("model", model),
                ("effort", effort),
            ] {
                if let Some(v) = v {
                    body[k] = json!(v);
                }
            }
            if let Some(t) = title {
                body["title"] = json!(t);
            }
            if let Some(k) = kind {
                body["kind"] = json!(k);
            }
            if worktree {
                body["worktree"] = json!(true);
            }
            if let Some(h) = harness {
                body["harness"] = json!(h);
            }
            let v = client.call("POST", "/api/tasks", Some(body)).await?;
            println!(
                "{}  {}  [{}]",
                output::field(&v["id"], "?"),
                output::field(&v["title"], ""),
                if let Some(s) = v["slot_name"].as_str() {
                    format!("worktree {}", output::line(s))
                } else {
                    "at clone root; takes a worktree when it edits".to_string()
                }
            );
        }
        TaskCommand::Set {
            task,
            mode,
            model,
            effort,
            clear,
        } => {
            let id = resolve_task(&client, &task).await?;
            let mut body = json!({});
            for (k, v) in [
                ("permission_mode", mode),
                ("model", model),
                ("effort", effort),
            ] {
                if let Some(v) = v {
                    body[k] = json!(v);
                }
            }
            for c in clear {
                let key = match c.as_str() {
                    "mode" | "permission_mode" => "permission_mode",
                    "model" => "model",
                    "effort" => "effort",
                    other => bail!("--clear takes mode, model or effort (got {other:?})"),
                };
                body[key] = serde_json::Value::Null;
            }
            if body.as_object().is_none_or(|o| o.is_empty()) {
                bail!("nothing to change: pass --mode, --model, --effort or --clear");
            }
            let v = client
                .call("PATCH", &format!("/api/tasks/{id}"), Some(body))
                .await?;
            println!("{}", describe_settings(&v));
        }
        TaskCommand::Rename { task, title } => {
            let id = resolve_task(&client, &task).await?;
            let title = orochi_core::settings::clean_title(&title.join(" "))
                .map_err(|e| anyhow::anyhow!(e))?;
            let v = client
                .call(
                    "PATCH",
                    &format!("/api/tasks/{id}"),
                    Some(json!({ "title": title })),
                )
                .await?;
            println!(
                "renamed {}: {}",
                output::line(&id),
                output::field(&v["title"], &title)
            );
        }
        TaskCommand::Archive {
            task,
            force,
            branch,
            kill_terminal,
            allow_open_follow_ups,
            done,
            repo,
        } => {
            if done {
                let mut body = json!({});
                if let Some(r) = repo {
                    body["repo_id"] = json!(resolve_repo(&client, &r).await?);
                }
                let v = client
                    .call("POST", "/api/tasks/archive_done", Some(body))
                    .await?;
                println!(
                    "archived {} done task(s)",
                    v["archived"].as_u64().unwrap_or(0)
                );
            } else {
                let needle = task.unwrap_or_default();
                let id = resolve_task_in(
                    &client,
                    &needle,
                    "/api/tasks?include_done=true",
                    "unarchived",
                )
                .await?;
                let mut body = json!({
                    "force": force,
                    "kill_terminal": kill_terminal,
                    "allow_open_follow_ups": allow_open_follow_ups,
                });
                if let Some(b) = &branch {
                    body["branch"] = json!(b);
                }
                let v = client
                    .call("POST", &format!("/api/tasks/{id}/archive"), Some(body))
                    .await
                    .map_err(|e| {
                        if branch.is_none() && e.to_string().contains("Delete it") {
                            e.context("pass --branch delete or --branch keep")
                        } else if !kill_terminal && e.to_string().contains("task's terminal") {
                            e.context("pass --kill-terminal to stop it")
                        } else if !allow_open_follow_ups
                            && e.to_string().contains("open follow-ups")
                        {
                            e.context("pass --allow-open-follow-ups to archive it anyway")
                        } else {
                            e
                        }
                    })?;
                println!(
                    "archived  {}  {}",
                    output::line(&id),
                    output::field(&v["title"], "")
                );
            }
        }
        TaskCommand::Unarchive { task } => {
            let id =
                resolve_task_in(&client, &task, "/api/tasks?archived=true", "archived").await?;
            let v = client
                .call("POST", &format!("/api/tasks/{id}/unarchive"), None)
                .await?;
            println!(
                "unarchived  {}  {}",
                output::line(&id),
                output::field(&v["title"], "")
            );
        }
        TaskCommand::Rm { task, yes } => {
            let id = resolve_task_in(&client, &task, "/api/tasks?archived=all", "known").await?;
            let dry = client
                .call("DELETE", &format!("/api/tasks/{id}?dry_run=true"), None)
                .await?;
            print!("{}", format_delete_summary(&dry));
            if !yes {
                use std::io::{IsTerminal, Write};
                if !std::io::stdin().is_terminal() {
                    bail!("refusing to delete without confirmation: stdin is not a terminal (pass --yes)");
                }
                print!("Delete this task permanently? [y/N] ");
                std::io::stdout().flush().ok();
                let mut line = String::new();
                std::io::stdin().read_line(&mut line)?;
                if !matches!(line.trim().to_lowercase().as_str(), "y" | "yes") {
                    println!("aborted; nothing deleted");
                    return Ok(());
                }
            }
            let done = client
                .call("DELETE", &format!("/api/tasks/{id}"), None)
                .await?;
            println!("deleted. {}", branch_line(&done["branch"]));
        }
        TaskCommand::List { all, archived } => {
            let path = if archived {
                "/api/tasks?archived=true"
            } else if all {
                "/api/tasks?include_done=true"
            } else {
                "/api/tasks"
            };
            let v = client.call("GET", path, None).await?;
            for t in v.as_array().into_iter().flatten() {
                println!(
                    "{}  {:<7} {:<18} {:<12} {}",
                    output::field(&t["id"], ""),
                    output::field(&t["turn"], ""),
                    output::field(&t["agent_state"], "-"),
                    output::field(&t["repo_name"], ""),
                    output::field(&t["title"], ""),
                );
            }
        }
    }
    Ok(())
}

fn branch_line(b: &Value) -> String {
    let name = output::field(&b["name"], "-");
    let why = b["reason"]
        .as_str()
        .map(|r| format!(" ({})", output::line(r)))
        .unwrap_or_default();
    match b["action"].as_str() {
        Some("deleted") => format!("branch {name} deleted{why}"),
        Some("kept") => format!("kept branch {name}{why}"),
        _ => "no local branch to delete".to_string(),
    }
}

/// Human summary of a `DELETE /api/tasks/:id` (dry-run or real) response.
fn format_delete_summary(v: &Value) -> String {
    let n = |k: &str| v[k].as_u64().unwrap_or(0);
    let verb = if v["dry_run"] == true {
        "Will delete"
    } else {
        "Deleted"
    };
    format!(
        "{verb} task {} ({})\n  sessions {}, turns {}, transcript entries {}, comments {}, permissions {}\n  snapshot refs {}\n  {}\n  audit log entries are kept (history)\n",
        output::field(&v["task_id"], "?"),
        output::field(&v["title"], ""),
        n("sessions"),
        n("turns"),
        n("transcript_entries"),
        n("comments"),
        n("permissions"),
        n("snapshot_refs"),
        match v["branch"]["action"].as_str() {
            Some("deleted") if v["dry_run"] == true => format!(
                "will delete branch {}{}",
                output::field(&v["branch"]["name"], "-"),
                v["branch"]["reason"]
                    .as_str()
                    .map(|r| format!(" ({})", output::line(r)))
                    .unwrap_or_default()
            ),
            _ => branch_line(&v["branch"]),
        },
    )
}

fn pid_path(ctx: &Ctx) -> PathBuf {
    ctx.config.data_dir().join(orochi_daemon::PID_FILE)
}

const DEFAULT_DRAIN_SECS: u64 = 600;

/// Ctrl-C while draining: the daemon was left running. `main` exits 130 for it.
#[derive(Debug)]
struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("cancelled; the daemon keeps running")
    }
}

impl std::error::Error for Cancelled {}

/// `2 subagents and 1 background job` for `GET /api/subwork/running` items.
fn drain_counts(items: &[Value]) -> String {
    let n = |k: &str| items.iter().filter(|i| i["kind"] == k).count();
    let plural = |n: usize, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });
    let mut parts = Vec::new();
    if n("subagent") > 0 {
        parts.push(plural(n("subagent"), "subagent"));
    }
    let other = items.len() - n("subagent");
    if other > 0 {
        parts.push(plural(other, "background job"));
    }
    parts.join(" and ")
}

/// The "waiting for ..." block printed by `orochi drain`.
fn drain_message(items: &[Value]) -> String {
    let mut out = format!(
        "waiting for {} to finish (Ctrl-C to cancel):",
        drain_counts(items)
    );
    for i in items {
        out.push_str(&format!(
            "\n  - {}: {}",
            output::field(&i["task_title"], "?"),
            output::field(&i["label"], "?")
        ));
    }
    out
}

fn fmt_wait(secs: u64) -> String {
    if secs >= 60 && secs % 60 == 0 {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    }
}

/// `orochi drain --cancel`: turn the daemon's draining state off.
async fn drain_cancel(ctx: &Ctx) -> anyhow::Result<()> {
    if !daemon_running(ctx).await {
        println!("orochi is not running.");
        return Ok(());
    }
    let (status, _) = ctx
        .client()?
        .request("DELETE", "/api/drain", None, Some(Duration::from_secs(5)))
        .await?;
    match status {
        200..=299 => println!("draining turned off."),
        404 => println!("note: this daemon predates `orochi drain`; nothing to cancel."),
        s => bail!("DELETE /api/drain failed (HTTP {s})"),
    }
    Ok(())
}

/// `orochi drain` (and the first half of `orochi stop`): put the daemon in its draining state,
/// then poll `GET /api/subwork/running` until nothing runs or `max_wait` passes. Draining is
/// left on when it returns `Ok` (a restart follows); Ctrl-C turns it off again. Returns `Ok`
/// when drained, when the cap passes, when the daemon is not running or is too old to know
/// the endpoint; `Err(Cancelled)` on Ctrl-C.
async fn drain(ctx: &Ctx, max_wait: u64, reason: &str) -> anyhow::Result<()> {
    let client = match ctx.client() {
        Ok(c) if daemon_running(ctx).await => c,
        _ => return Ok(()),
    };
    // A 404 is an older daemon without the draining state: poll as before.
    let (status, _) = client
        .request(
            "POST",
            "/api/drain",
            Some(json!({"reason": reason})),
            Some(Duration::from_secs(5)),
        )
        .await?;
    if !(200..300).contains(&status) && status != 404 {
        bail!("POST /api/drain failed (HTTP {status})");
    }
    let drain_on = status != 404;
    let cancelled = || async {
        if drain_on {
            let _ = client
                .request("DELETE", "/api/drain", None, Some(Duration::from_secs(5)))
                .await;
        }
        anyhow::Error::from(Cancelled)
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(max_wait);
    let mut shown: Option<Vec<(String, String)>> = None;
    loop {
        let (status, v) = client
            .request(
                "GET",
                "/api/subwork/running",
                None,
                Some(Duration::from_secs(5)),
            )
            .await?;
        if status == 404 {
            println!("note: this daemon predates `orochi drain`; not waiting for sub-work.");
            return Ok(());
        }
        if !(200..300).contains(&status) {
            bail!("GET /api/subwork/running failed (HTTP {status})");
        }
        let items = v["items"].as_array().cloned().unwrap_or_default();
        if items.is_empty() {
            if shown.is_some() {
                println!("all sub-work finished.");
            }
            return Ok(());
        }
        let key: Vec<(String, String)> = items
            .iter()
            .map(|i| {
                (
                    i["task_id"].as_str().unwrap_or("").to_string(),
                    i["id"].as_str().unwrap_or("").to_string(),
                )
            })
            .collect();
        if shown.as_ref() != Some(&key) {
            println!("{}", drain_message(&items));
            shown = Some(key);
        }
        if tokio::time::Instant::now() >= deadline {
            println!(
                "gave up waiting after {}; {} still running (the daemon stays draining; `orochi drain --cancel` undoes it)",
                fmt_wait(max_wait),
                items.len()
            );
            return Ok(());
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(2)) => {}
            _ = tokio::signal::ctrl_c() => return Err(cancelled().await),
        }
    }
}

/// `orochi stop` flags.
struct StopOpts {
    now: bool,
    force: bool,
    timeout: Option<u64>,
}

/// `None` when nothing answers `/api/health`; else `Some(the pid it reports)` (`Some(None)`
/// for a daemon too old to report one).
async fn health_pid(ctx: &Ctx) -> Option<Option<u32>> {
    let client = ctx.client().ok()?;
    match client
        .request("GET", "/api/health", None, Some(Duration::from_secs(1)))
        .await
    {
        Ok((200, v)) => Some(v["pid"].as_u64().and_then(|p| u32::try_from(p).ok())),
        _ => None,
    }
}

/// Poll until the stop settles (gone, or restarted by a supervisor) or `secs` pass.
async fn wait_stopped(
    ctx: &Ctx,
    proc_: Option<&stop::ProcInfo>,
    old_pid: Option<u32>,
    secs: u64,
) -> stop::StopState {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        let alive = proc_.map(stop::still_running);
        let state = stop::classify(old_pid, alive, health_pid(ctx).await);
        if state != stop::StopState::Running || tokio::time::Instant::now() >= deadline {
            return state;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Remove `<data_dir>/daemon.pid` when the process it names is no longer an orochi daemon
/// (left behind by a SIGKILL).
fn remove_stale_pid_file(ctx: &Ctx) {
    let path = pid_path(ctx);
    let live = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| t.trim().parse().ok())
        .and_then(stop::ps)
        .is_some_and(|p| stop::is_orochi_daemon(&p.command));
    if !live {
        let _ = std::fs::remove_file(&path);
    }
}

fn start_hint(service: &stop::Service) -> String {
    format!(
        "start it again with `orochi start` (the {} also starts at your next login)",
        service.describe()
    )
}

/// `orochi stop`. Stops through launchd/systemd when the daemon is installed as a service
/// (else the service manager would just start a new one), otherwise asks the daemon over the
/// authenticated API (`--force`: SIGTERM). Waits for the process to exit; escalates only to
/// the very process it saw at the start (same pid and start time, see [`stop`]), and reports a
/// daemon that a supervisor restarted instead of signalling a pid that is already gone.
async fn stop_daemon(ctx: Ctx, opts: StopOpts) -> anyhow::Result<()> {
    let remote = is_remote();
    let timeout = opts.timeout.unwrap_or(if opts.force { 5 } else { 20 });
    let api = health_pid(&ctx).await;
    let service = if remote { None } else { stop::detect() };
    // The daemon process: the pid the API reports, else the pid file's.
    let proc_ = if remote {
        None
    } else {
        let pid_file = std::fs::read_to_string(pid_path(&ctx))
            .ok()
            .and_then(|t| t.trim().parse::<u32>().ok());
        [api.flatten(), pid_file]
            .into_iter()
            .flatten()
            .find_map(|p| stop::ps(p).filter(|i| stop::is_orochi_daemon(&i.command)))
    };
    // Stop through the service only when it runs this very daemon (not another config's).
    let managed = service.as_ref().filter(|s| {
        s.managing() && stop::service_owns(stop::service_pid(s), proc_.as_ref().map(|p| p.pid))
    });
    if api.is_none() && proc_.is_none() {
        if !remote {
            let _ = std::fs::remove_file(pid_path(&ctx));
        }
        println!(
            "orochi is not running (nothing listening at {}).",
            ctx.url()
        );
        return Ok(());
    }
    if api.is_some() && !opts.now && !opts.force {
        drain(&ctx, DEFAULT_DRAIN_SECS, "orochi stop").await?;
    }
    let shown = |p: Option<u32>| p.map_or(String::new(), |p| format!(" (pid {p})"));

    if let Some(s) = managed {
        let old_pid = proc_.as_ref().map(|p| p.pid);
        println!("stopping the {}{}", s.describe(), shown(old_pid));
        // A failure (e.g. launchd already unloading it) is judged by the wait below.
        if let Err(e) = stop::service_stop(s) {
            eprintln!("warning: {e}");
        }
        let mut state = wait_stopped(&ctx, proc_.as_ref(), old_pid, timeout).await;
        if state == stop::StopState::Running && opts.force {
            if let Some(p) = &proc_ {
                eprintln!(
                    "still running after {timeout}s; sending SIGKILL to pid {}",
                    p.pid
                );
                stop::signal_verified(p, "KILL");
                state = wait_stopped(&ctx, proc_.as_ref(), old_pid, 5).await;
            }
        }
        return match state {
            stop::StopState::Gone => {
                remove_stale_pid_file(&ctx);
                println!("orochi stopped{}; {}.", shown(old_pid), start_hint(s));
                Ok(())
            }
            stop::StopState::Restarted { new_pid } => {
                bail!("{}", stop::restarted_message(new_pid, Some(s)))
            }
            stop::StopState::Running => bail!(
                "the daemon is still running {timeout}s after stopping the {} (`orochi stop --force` kills it); see {}",
                s.describe(),
                ctx.config.data_dir().join("daemon.log").display()
            ),
        };
    }

    // Not under a service manager: ask over the API (or SIGTERM with --force / no API).
    let mut old_pid = proc_.as_ref().map(|p| p.pid);
    let mut termed = false;
    if api.is_some() && !(opts.force && proc_.is_some()) {
        let (status, v) = ctx
            .client()?
            .request("POST", "/api/shutdown", None, Some(Duration::from_secs(5)))
            .await?;
        if !(200..300).contains(&status) {
            bail!(
                "the daemon at {} refused to stop: {} (HTTP {status})",
                ctx.url(),
                v.pointer("/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error")
            );
        }
        old_pid = old_pid.or_else(|| v["pid"].as_u64().and_then(|p| u32::try_from(p).ok()));
    } else if let Some(p) = &proc_ {
        if api.is_none() {
            eprintln!(
                "daemon (pid {}) is not answering at {}; sending SIGTERM",
                p.pid,
                ctx.url()
            );
        }
        termed = stop::signal_verified(p, "TERM");
    }
    let mut state = wait_stopped(&ctx, proc_.as_ref(), old_pid, timeout).await;
    if state == stop::StopState::Running {
        if let Some(p) = &proc_ {
            if opts.force {
                eprintln!(
                    "still running after {timeout}s; sending SIGKILL to pid {}",
                    p.pid
                );
                stop::signal_verified(p, "KILL");
                state = wait_stopped(&ctx, proc_.as_ref(), old_pid, 5).await;
            } else if !termed {
                eprintln!(
                    "still running after {timeout}s; sending SIGTERM to pid {}",
                    p.pid
                );
                stop::signal_verified(p, "TERM");
                state = wait_stopped(&ctx, proc_.as_ref(), old_pid, 10).await;
            }
        }
    }
    if state == stop::StopState::Gone {
        // A supervisor (KeepAlive, Restart=, a shell loop) may start a new daemon a moment
        // later; watch briefly so that is reported instead of "stopped".
        for _ in 0..15 {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if let Some(new_pid) = health_pid(&ctx).await {
                state = stop::StopState::Restarted { new_pid };
                break;
            }
        }
    }
    match state {
        stop::StopState::Gone => {
            if !remote {
                remove_stale_pid_file(&ctx);
            }
            println!("orochi stopped{}.", shown(old_pid));
            Ok(())
        }
        stop::StopState::Restarted { new_pid } => {
            // Blame the installed service only when it is what runs the new daemon.
            let by = service
                .as_ref()
                .filter(|s| stop::service_owns(stop::service_pid(s), new_pid));
            bail!("{}", stop::restarted_message(new_pid, by))
        }
        stop::StopState::Running if remote => bail!(
            "the daemon at {} is still answering {timeout}s after the shutdown request",
            ctx.url()
        ),
        stop::StopState::Running => bail!(
            "the daemon did not exit (`orochi stop --force` kills it); see {}",
            ctx.config.data_dir().join("daemon.log").display()
        ),
    }
}

/// `orochi start`: start this machine's daemon through its launchd/systemd service when one is
/// installed, else detached.
async fn start_daemon(ctx: Ctx, config: Option<PathBuf>) -> anyhow::Result<()> {
    if is_remote() {
        bail!(
            "`orochi start` starts this machine's daemon; start the daemon of profile {} on its host",
            active_profile()
        );
    }
    if daemon_running(&ctx).await {
        println!("orochi is already running at {}.", ctx.url());
        return Ok(());
    }
    // The service runs with the environment it was installed with; use it only when that is
    // the config / data dir this command was pointed at.
    let config_env = config
        .as_ref()
        .map(|c| c.display().to_string())
        .or_else(|| std::env::var("OROCHI_CONFIG").ok());
    let data_env = std::env::var("OROCHI_DATA_DIR").ok();
    let service = stop::detect().filter(|s| {
        stop::service_matches_env(&s.unit_text(), config_env.as_deref(), data_env.as_deref())
    });
    let Some(s) = service else {
        return spawn_detached(&ctx, config).await;
    };
    stop::service_start(&s)?;
    for _ in 0..150 {
        if daemon_running(&ctx).await {
            println!(
                "started the {}; orochi is listening at {}.",
                s.describe(),
                ctx.url()
            );
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    bail!(
        "started the {} but nothing answers at {} yet; see {}",
        s.describe(),
        ctx.url(),
        ctx.config.data_dir().join("daemon.log").display()
    )
}

fn service_install(ctx: &Ctx, print: bool) -> anyhow::Result<()> {
    let exe = std::env::current_exe()?;
    let plan = service::plan(&exe, &ctx.config.data_dir())?;
    if print {
        println!("# {}\n{}", plan.path.display(), plan.contents);
        return Ok(());
    }
    if let Some(parent) = plan.path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&plan.path, &plan.contents)?;
    println!("wrote {}", plan.path.display());
    println!("load it with:\n  {}", plan.load_cmd);
    if let Some(hint) = service::linger_hint() {
        println!("{hint}");
    }
    Ok(())
}

/// Unix time of the last automatic TUI re-authentication (inherited across the re-exec).
const REAUTH_STAMP: &str = "OROCHI_TUI_REAUTH_AT";
/// Minimum seconds between two automatic re-authentications.
const REAUTH_MIN_SECS: u64 = 30;

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Re-run this command line against another profile (the TUI's `profile.open:<name>`). Drops
/// the connection this process exported and replaces the process.
/// `reauth_at` (unix seconds) is passed on as the loop guard of an automatic re-run.
fn rerun_with_profile(profile: &str, reauth_at: Option<u64>) -> anyhow::Result<()> {
    use std::os::unix::process::CommandExt;
    let mut args: Vec<String> = Vec::new();
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        if a == "--profile" {
            it.next();
        } else if !a.starts_with("--profile=") {
            args.push(a);
        }
    }
    let mut cmd = std::process::Command::new(std::env::current_exe()?);
    cmd.arg("--profile")
        .arg(profile)
        .args(args)
        .env_remove("OROCHI_DAEMON_URL")
        .env_remove("OROCHI_TOKEN")
        .env_remove(ACTIVE_PROFILE)
        .env_remove(REAUTH_STAMP);
    if let Some(t) = reauth_at {
        cmd.env(REAUTH_STAMP, t.to_string());
    }
    let err = cmd.exec();
    Err(anyhow::anyhow!(
        "re-running orochi with --profile {profile}: {err}"
    ))
}

/// URL of a profile for listings (no connecting).
fn profile_url(ctx: &Ctx, p: &orochi_core::profiles::Profile) -> String {
    use orochi_core::profiles::Target;
    match &p.target {
        Target::Local => {
            let b = ctx.config.bind.replace("0.0.0.0", "127.0.0.1");
            format!("http://{b}")
        }
        Target::Ssh { local_port, .. } => format!("http://127.0.0.1:{local_port}"),
        Target::Url { url, .. } => url.clone(),
    }
}

async fn profile_cmd(
    config: Option<PathBuf>,
    cli_profile: Option<String>,
    command: ProfileCommand,
) -> anyhow::Result<()> {
    use orochi_core::profiles::Target;
    let ctx = Ctx::load(config.clone())?;
    let config_dir = ctx.config.config_dir();
    let data_dir = ctx.config.data_dir();
    match command {
        ProfileCommand::Tunnel { name } => {
            let profiles = tunnel::load(&config_dir)?;
            let p = chosen_profile(Some(&name), &profiles)?;
            tunnel::run_supervisor(&data_dir, &p)
        }
        ProfileCommand::Disconnect { name, all } => {
            let profiles = tunnel::load(&config_dir)?;
            let names: Vec<String> = if all {
                profiles
                    .list
                    .iter()
                    .filter(|p| matches!(p.target, Target::Ssh { .. }))
                    .map(|p| p.name.clone())
                    .collect()
            } else {
                vec![chosen_profile(name.as_deref().or(cli_profile.as_deref()), &profiles)?.name]
            };
            for n in names {
                if tunnel::down(&data_dir, &n) {
                    println!("stopped the tunnel of {n}");
                } else if !all {
                    println!("no tunnel running for {n}");
                }
            }
            Ok(())
        }
        ProfileCommand::Path => {
            let path = tunnel::profiles_path(&config_dir);
            tunnel::ensure_template(&path)
                .with_context(|| format!("writing {}", path.display()))?;
            println!("{}", path.display());
            Ok(())
        }
        ProfileCommand::List { json } => {
            let profiles = tunnel::load(&config_dir)?;
            let rows: Vec<Value> = profiles
                .list
                .iter()
                .map(|p| {
                    let mut v = json!({
                        "name": p.name,
                        "kind": p.kind(),
                        "url": profile_url(&ctx, p),
                        "default": p.name == profiles.default,
                        "tunnel": tunnel::tunnel_state(&data_dir, p),
                    });
                    if let Target::Ssh { dest, .. } = &p.target {
                        v["ssh"] = json!(dest);
                        v["pid"] =
                            json!(tunnel::running_pid(&tunnel::state_dir(&data_dir, &p.name)));
                    }
                    v
                })
                .collect();
            if json {
                println!("{}", Value::Array(rows));
            } else {
                for r in rows {
                    println!(
                        "{}{:<16} {:<6} {}{}{}",
                        if r["default"] == true { "* " } else { "  " },
                        r["name"].as_str().unwrap_or(""),
                        r["kind"].as_str().unwrap_or(""),
                        r["url"].as_str().unwrap_or(""),
                        r["ssh"]
                            .as_str()
                            .map(|d| format!(" via ssh {d}"))
                            .unwrap_or_default(),
                        r["tunnel"]
                            .as_str()
                            .map(|t| format!(" (tunnel {t})"))
                            .unwrap_or_default(),
                    );
                }
            }
            Ok(())
        }
        ProfileCommand::Connect {
            name,
            json,
            refresh: _,
        } => {
            let profiles = tunnel::load(&config_dir)?;
            let p = chosen_profile(name.as_deref().or(cli_profile.as_deref()), &profiles)?;
            let (url, token) = if p.target == Target::Local {
                let url = profile_url(&ctx, &p);
                if !tunnel::healthy(&url) {
                    let e = tunnel::ConnectError {
                        title: format!("The local daemon is not running at {url}"),
                        hint: "Start it with `orochi start` (or `orochi service install`).".into(),
                        detail: String::new(),
                        log: None,
                    };
                    if json {
                        println!("{}", json!({ "error": e }));
                    }
                    eprintln!("{e}");
                    std::process::exit(1);
                }
                // Minting over the socket is free, so a fresh session every time: no token is
                // kept on disk (`--refresh` changes nothing). Remove the cache older builds wrote.
                let _ = std::fs::remove_file(tunnel::state_dir(&data_dir, &p.name).join("token"));
                let token = mint_local(&ctx.client()?, "mac").await?;
                (url, token)
            } else {
                // With --json: one `{"progress": {...}}` line per step, then the result, or
                // `{"error": {...}}` and a non-zero exit (docs/remote.md).
                let mut report = |pr: tunnel::Progress| {
                    if json {
                        println!("{}", json!({ "progress": pr }));
                        let _ = std::io::Write::flush(&mut std::io::stdout());
                    } else {
                        eprintln!("orochi: {}…", pr.text);
                    }
                };
                match tunnel::connect(
                    config.as_deref(),
                    &ctx.config.data_dir(),
                    &p,
                    &tunnel::client_label("mac"),
                    &mut report,
                ) {
                    Ok(c) => (c.url, c.token),
                    Err(e) if json => {
                        println!("{}", json!({ "error": e }));
                        eprintln!("{}", output::block(&e.to_string()));
                        std::process::exit(1);
                    }
                    Err(e) => return Err(e.into()),
                }
            };
            if json {
                println!("{}", json!({"name": p.name, "url": url, "token": token}));
            } else {
                println!("{url}");
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembered_profile_must_still_exist() {
        let h = std::path::Path::new("/home/me");
        let ps = orochi_core::profiles::Profiles::parse(
            "[[profile]]\nname = \"devbox\"\nssh = \"devbox\"\n",
            h,
        )
        .unwrap();
        assert_eq!(
            remembered_profile(Some("devbox\n"), &ps).as_deref(),
            Some("devbox")
        );
        assert_eq!(
            remembered_profile(Some("local"), &ps).as_deref(),
            Some("local")
        );
        assert_eq!(remembered_profile(Some("gone"), &ps), None);
        assert_eq!(remembered_profile(None, &ps), None);
        // An unknown remembered name falls back to the file's default instead of failing.
        let p = chosen_profile(remembered_profile(Some("gone"), &ps).as_deref(), &ps).unwrap();
        assert_eq!(p.name, ps.default);
    }

    #[test]
    fn drain_message_counts_and_lists() {
        let items = vec![
            json!({"kind": "subagent", "task_title": "T1", "label": "audit"}),
            json!({"kind": "subagent", "task_title": "T2", "label": "scan"}),
            json!({"kind": "background", "task_title": "T1", "label": "make all"}),
        ];
        assert_eq!(
            drain_message(&items),
            "waiting for 2 subagents and 1 background job to finish (Ctrl-C to cancel):\n  - T1: audit\n  - T2: scan\n  - T1: make all"
        );
        assert_eq!(fmt_wait(600), "10m");
        assert_eq!(fmt_wait(90), "90s");
    }

    #[test]
    fn delete_summary_mentions_kept_branch() {
        let v = json!({"task_id": "T1", "title": "fix it", "dry_run": true, "sessions": 2,
            "turns": 3, "snapshot_refs": 3,
            "branch": {"name": "me/fix-it", "action": "kept", "reason": "has unpushed commits"}});
        let s = format_delete_summary(&v);
        assert!(s.starts_with("Will delete task T1 (fix it)"));
        assert!(s.contains("kept branch me/fix-it (has unpushed commits)"));
        assert!(s.contains("snapshot refs 3"));
        let v = json!({"dry_run": false, "branch": {"name": "b", "action": "deleted", "reason": "merged"}});
        assert!(format_delete_summary(&v).contains("Deleted task"));
        let v = json!({"dry_run": true, "branch": {"name": "b", "action": "deleted", "reason": "merged"}});
        assert!(format_delete_summary(&v).contains("will delete branch b (merged)"));
        assert_eq!(
            branch_line(&json!({"action": "none"})),
            "no local branch to delete"
        );
    }
}
