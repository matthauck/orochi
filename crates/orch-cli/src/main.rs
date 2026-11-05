//! `orch` command-line entry point.

use clap::{Parser, Subcommand};
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "orch", version, about = "Agent workflow orchestrator")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the daemon in the foreground.
    Daemon {
        /// Config file (default: $ORCH_CONFIG or ~/.config/orch/config.toml).
        #[arg(long)]
        config: Option<std::path::PathBuf>,
    },
    /// Task commands.
    Task {
        #[command(subcommand)]
        command: TaskCommand,
    },
    /// Record a turn snapshot for a task (called from hooks).
    Snapshot {
        task: String,
        #[arg(long, env = "ORCH_DAEMON_URL", default_value = "http://127.0.0.1:7878")]
        daemon: String,
    },
    /// Stdio MCP server exposing the `approve` permission tool (spawned by claude).
    McpApprove {
        #[arg(long)]
        session: String,
        #[arg(long, env = "ORCH_DAEMON_URL", default_value = "http://127.0.0.1:7878")]
        daemon: String,
    },
    /// Print the daemon bearer token.
    Token,
}

#[derive(Subcommand)]
enum TaskCommand {
    /// Create a new task.
    New {
        #[arg(long)]
        repo: String,
        #[arg(long)]
        title: Option<String>,
        /// Initial prompt.
        prompt: String,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let what = match &cli.command {
        Command::Daemon { .. } => "daemon",
        Command::Task { .. } => "task new",
        Command::Snapshot { .. } => "snapshot",
        Command::McpApprove { .. } => "mcp-approve",
        Command::Token => "token",
    };
    eprintln!("orch {what}: not implemented");
    ExitCode::from(1)
}
