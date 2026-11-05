//! `orch` command-line entry point. Thin: logic lives in `orch-daemon` / `orch-core`.

mod doctor;
mod open;
mod service;

use anyhow::{bail, Context};
use clap::{Parser, Subcommand};
use orch_core::Config;
use orch_daemon::client::DaemonClient;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

#[derive(Parser)]
#[command(name = "orch", version, about = "Agent workflow orchestrator")]
struct Cli {
    /// Config file (default: $ORCH_CONFIG or ~/.config/orch/config.toml).
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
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
    },
    /// Open the web UI (with the token) in your browser. The daemon must already be running.
    Open,
    /// Write a commented starter config (never overwrites an existing file).
    Init,
    /// Check git, claude, tmux, GitHub auth, web assets, config and the daemon.
    Doctor,
    /// Print the bearer token (or the web URL with it).
    Token {
        /// Print `http://<bind>/?token=<token>` instead of the bare token.
        #[arg(long)]
        url: bool,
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
    },
    /// Stdio MCP server exposing the `approve` permission tool (spawned by claude).
    McpApprove {
        #[arg(long)]
        session: String,
        #[arg(long, env = "ORCH_DAEMON_URL", default_value = "http://127.0.0.1:7878")]
        daemon: String,
        #[arg(long)]
        token_file: PathBuf,
    },
    /// `PermissionRequest` hook for interactive (`claude-tmux`) sessions: asks the daemon and
    /// prints the hook decision (spawned by claude).
    HookPermission {
        #[arg(long)]
        session: String,
        #[arg(long, env = "ORCH_DAEMON_URL", default_value = "http://127.0.0.1:7878")]
        daemon: String,
        #[arg(long)]
        token_file: PathBuf,
    },
    /// Attach to a task's interactive session (`claude-tmux` harness): `tmux attach`, or
    /// `switch-client` when already inside tmux.
    Attach {
        /// Task id, or a unique part of its id or title.
        task: String,
    },
    /// Terminal UI (ratatui): inbox, board, tree, task transcripts, approvals, drafts, diffs.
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
        /// With --dump: list view to show (inbox, board, tree, tasks, drafts).
        #[arg(long)]
        view: Option<String>,
        /// With --dump: open this task (id or title substring).
        #[arg(long)]
        task: Option<String>,
        /// With --dump: key tokens to feed before rendering, e.g. "space b" or "j enter 2".
        #[arg(long)]
        keys: Option<String>,
    },
    /// Install the daemon as a user service (does not load it).
    Service {
        #[command(subcommand)]
        command: ServiceCommand,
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
        /// Initial prompt.
        prompt: String,
    },
    /// List tasks.
    List {
        /// Include done tasks.
        #[arg(long)]
        all: bool,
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
        if let Ok(u) = std::env::var("ORCH_DAEMON_URL") {
            return u;
        }
        let b = &self.config.bind;
        let b = b.replace("0.0.0.0", "127.0.0.1");
        format!("http://{b}")
    }

    fn token_path(&self) -> PathBuf {
        std::env::var_os("ORCH_TOKEN_FILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| self.config.token_path())
    }

    fn socket(&self) -> PathBuf {
        std::env::var_os("ORCH_SOCKET")
            .map(PathBuf::from)
            .unwrap_or_else(|| self.config.data_dir().join("orch.sock"))
    }

    fn token(&self) -> anyhow::Result<String> {
        if let Ok(t) = std::env::var("ORCH_TOKEN") {
            return Ok(t);
        }
        orch_daemon::auth::load_or_create_token(&self.token_path()).context("reading token")
    }

    fn client(&self) -> anyhow::Result<DaemonClient> {
        Ok(DaemonClient::new(
            self.url(),
            self.token()?,
            Some(self.socket()),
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
            | Command::Tui { .. }
    );
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        tracing_subscriber::EnvFilter::new(if matches!(cli.command, Command::Tui { .. }) {
            "off" // stderr would corrupt the screen
        } else if quiet {
            "warn"
        } else {
            "info"
        })
    });
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("orch: cannot start runtime: {e}");
            return ExitCode::from(1);
        }
    };
    match rt.block_on(run(cli)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("orch: {e:#}");
            ExitCode::from(1)
        }
    }
}

async fn run(cli: Cli) -> anyhow::Result<()> {
    match cli.command {
        Command::Snapshot { task, reason } => {
            // Runs inside claude's Stop hook: be quick, quiet, and always exit 0.
            let _ = snapshot(cli.config, &task, &reason).await;
            Ok(())
        }
        Command::McpApprove {
            session,
            daemon,
            token_file,
        } => orch_daemon::mcp_approve(session, daemon, &token_file).await,
        Command::HookPermission {
            session,
            daemon,
            token_file,
        } => orch_daemon::hook_permission(session, daemon, &token_file).await,
        Command::Attach { task } => attach(Ctx::load(cli.config)?, &task).await,
        Command::Daemon {
            bind,
            foreground,
            open,
        } => {
            let mut ctx = Ctx::load(cli.config.clone())?;
            if let Some(b) = bind {
                ctx.config.bind = b;
            }
            if foreground {
                if daemon_running(&ctx).await {
                    println!(
                        "orch is already running at {} (stop it with Ctrl-C in the terminal that started it).",
                        ctx.url()
                    );
                    if open {
                        open_ui(&ctx)?;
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
                                let _ = open_ui(&wait);
                                return;
                            }
                            tokio::time::sleep(Duration::from_millis(200)).await;
                        }
                    });
                }
                orch_daemon::run(ctx.config).await
            } else {
                spawn_detached(&ctx, cli.config).await?;
                if open {
                    for _ in 0..150 {
                        if daemon_running(&ctx).await {
                            return open_ui(&ctx);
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
        Command::Open => {
            let ctx = Ctx::load(cli.config)?;
            if !daemon_running(&ctx).await {
                bail!(
                    "the daemon is not running at {}. Start it with `orch daemon` (detached) or `make run` (from the repo), then retry",
                    ctx.url()
                );
            }
            open_ui(&ctx)
        }
        Command::Init => init(cli.config),
        Command::Doctor => doctor(cli.config).await,
        Command::Token { url } => {
            let ctx = Ctx::load(cli.config)?;
            let token = ctx.token()?;
            if url {
                println!("{}/?token={token}", ctx.url());
            } else {
                println!("{token}");
            }
            Ok(())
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
        } => {
            let ctx = Ctx::load(cli.config)?;
            let conn = orch_tui::Connection {
                base: ctx.url(),
                token: ctx.token()?,
                socket: Some(ctx.socket()),
                web_base: ctx
                    .config
                    .notifications
                    .web_base_url
                    .clone()
                    .unwrap_or_else(|| ctx.url()),
            };
            if dump {
                let opts = orch_tui::DumpOpts {
                    width,
                    height,
                    view,
                    task,
                    keys,
                };
                print!("{}", orch_tui::dump(conn, opts).await?);
                Ok(())
            } else {
                orch_tui::run(conn).await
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

async fn snapshot(config: Option<PathBuf>, task: &str, reason: &str) -> anyhow::Result<()> {
    let ctx = Ctx::load(config).or_else(|_| Ctx::load(Some(PathBuf::from("/nonexistent"))))?;
    let client = ctx.client()?;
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

/// Open `<url>/?token=<token>`; when no browser can be launched (or `ORCH_NO_OPEN` is set) print
/// the URL instead.
fn open_ui(ctx: &Ctx) -> anyhow::Result<()> {
    let url = format!("{}/?token={}", ctx.url(), ctx.token()?);
    if open::open_url(&url) {
        println!("opened {} in your browser", ctx.url());
    } else {
        println!("open this URL in a browser: {url}");
    }
    Ok(())
}

/// `orch init`: write the starter config unless a file already exists.
fn init(config: Option<PathBuf>) -> anyhow::Result<()> {
    use std::io::Write;
    let path = config.unwrap_or_else(Config::default_path);
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(mut f) => {
            f.write_all(orch_core::config::STARTER_CONFIG.as_bytes())?;
            println!("wrote {}", path.display());
            println!("everything in it is commented out; edit it to enable the PR inbox etc.");
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            println!("{} already exists; left untouched", path.display());
            Ok(())
        }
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
        doctor::check_tmux(&cfg.tmux_bin),
        doctor::check_github(home.as_deref()),
        doctor::check_web(orch_daemon::resolve_web_dir(&cfg).as_deref()),
        doctor::check_config(&path, parse),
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
    std::fs::create_dir_all(&data_dir)?;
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
                "added {} ({}) with {} slots at {}",
                v["repo"]["name"].as_str().unwrap_or("?"),
                v["repo"]["id"].as_str().unwrap_or("?"),
                v["slots"].as_array().map_or(0, Vec::len),
                v["repo"]["root_path"].as_str().unwrap_or("?"),
            );
        }
        RepoCommand::List => {
            let v = client.call("GET", "/api/repos", None).await?;
            for r in v.as_array().into_iter().flatten() {
                println!(
                    "{}  {:<20} {:<12} {}",
                    r["id"].as_str().unwrap_or(""),
                    r["name"].as_str().unwrap_or(""),
                    r["default_branch"].as_str().unwrap_or(""),
                    r["remote_url"].as_str().unwrap_or(""),
                );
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
        [] => bail!("no repo named {name_or_id:?} (see `orch repo list`)"),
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
    let v = client.call("GET", "/api/tasks", None).await?;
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
        [] => bail!("no open task matches {needle:?} (see `orch task list`)"),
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

/// `orch attach <task>`: exec `tmux attach`, or `switch-client` inside tmux.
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
    let target = orch_harness::tmux::AttachTarget {
        target: v["target"].as_str().unwrap_or_default().to_string(),
        socket: v["socket"].as_str().map(str::to_string),
    };
    let tmux = v["tmux_bin"].as_str().unwrap_or("tmux");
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

async fn task(ctx: Ctx, cmd: TaskCommand) -> anyhow::Result<()> {
    let client = ctx.client()?;
    match cmd {
        TaskCommand::New {
            repo,
            title,
            kind,
            harness,
            prompt,
        } => {
            let repo_id = resolve_repo(&client, &repo).await?;
            let mut body = json!({"repo_id": repo_id, "prompt": prompt});
            if let Some(t) = title {
                body["title"] = json!(t);
            }
            if let Some(k) = kind {
                body["kind"] = json!(k);
            }
            if let Some(h) = harness {
                body["harness"] = json!(h);
            }
            let v = client.call("POST", "/api/tasks", Some(body)).await?;
            println!(
                "{}  {}  [{}]",
                v["id"].as_str().unwrap_or("?"),
                v["title"].as_str().unwrap_or(""),
                if v["slot_id"].is_null() {
                    "queued"
                } else {
                    "started"
                }
            );
        }
        TaskCommand::List { all } => {
            let path = if all {
                "/api/tasks?include_done=true"
            } else {
                "/api/tasks"
            };
            let v = client.call("GET", path, None).await?;
            for t in v.as_array().into_iter().flatten() {
                println!(
                    "{}  {:<7} {:<18} {:<12} {}",
                    t["id"].as_str().unwrap_or(""),
                    t["turn"].as_str().unwrap_or(""),
                    t["agent_state"].as_str().unwrap_or("-"),
                    t["repo_name"].as_str().unwrap_or(""),
                    t["title"].as_str().unwrap_or(""),
                );
            }
        }
    }
    Ok(())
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
    Ok(())
}
