//! Thin async wrapper around the `git` CLI (and `sh -c` for hooks).

use crate::error::{GitError, Result};
use std::path::Path;
use std::process::Stdio;
use tokio::process::Command;

fn git_cmd(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Command {
    let mut c = Command::new("git");
    c.current_dir(dir)
        .args(args)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C");
    for (k, v) in envs {
        c.env(k, v);
    }
    c
}

/// Run git, returning raw stdout. Non-zero exit becomes `GitError::Command`.
pub(crate) async fn run_bytes(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Result<Vec<u8>> {
    let out = git_cmd(dir, args, envs).output().await?;
    if !out.status.success() {
        return Err(GitError::Command {
            args: args.join(" "),
            code: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
        });
    }
    Ok(out.stdout)
}

/// Run git, returning stdout as a string with trailing whitespace trimmed.
pub(crate) async fn run(dir: &Path, args: &[&str]) -> Result<String> {
    run_env(dir, args, &[]).await
}

pub(crate) async fn run_env(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Result<String> {
    let b = run_bytes(dir, args, envs).await?;
    Ok(String::from_utf8_lossy(&b).trim_end().to_string())
}

/// Run git and report only whether it exited zero (for `rev-parse --verify` style checks).
pub(crate) async fn succeeds(dir: &Path, args: &[&str]) -> Result<bool> {
    let out = git_cmd(dir, args, &[]).output().await?;
    Ok(out.status.success())
}

/// Run a shell hook in `dir`.
pub(crate) async fn run_hook(
    name: &str,
    script: &str,
    dir: &Path,
    envs: &[(&str, &str)],
) -> Result<()> {
    let mut c = Command::new("sh");
    c.arg("-c")
        .arg(script)
        .current_dir(dir)
        .stdin(Stdio::null())
        .kill_on_drop(true);
    for (k, v) in envs {
        c.env(k, v);
    }
    let out = c.output().await?;
    if !out.status.success() {
        let mut output = String::from_utf8_lossy(&out.stdout).to_string();
        output.push_str(&String::from_utf8_lossy(&out.stderr));
        return Err(GitError::Hook {
            name: name.to_string(),
            code: out.status.code(),
            output: output.trim().to_string(),
        });
    }
    Ok(())
}
