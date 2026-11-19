//! Thin async wrapper around the `git` CLI (and `sh -c` for hooks).

use crate::error::{GitError, Result};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::RwLock;
use tokio::process::Command;

/// `SSH_AUTH_SOCK` for every git command (fetch, clone, push over ssh); `None` leaves the
/// process environment's.
static SSH_AUTH_SOCK: RwLock<Option<PathBuf>> = RwLock::new(None);

/// Make git's ssh use the agent at `sock` (the daemon's own socket of orochi's ssh agent), or
/// the inherited `SSH_AUTH_SOCK` again with `None`.
pub fn set_ssh_auth_sock(sock: Option<PathBuf>) {
    *SSH_AUTH_SOCK.write().unwrap_or_else(|e| e.into_inner()) = sock;
}

fn git_cmd(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Command {
    let mut c = Command::new("git");
    c.current_dir(dir)
        .args(args)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C");
    if let Some(sock) = SSH_AUTH_SOCK
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
    {
        c.env("SSH_AUTH_SOCK", sock);
    }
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

/// Run git, feeding each stderr update to `on_line` as it arrives. git separates progress
/// updates with `\r` and ordinary lines with `\n`; both end a segment. Non-zero exit becomes
/// `GitError::Command` whose `stderr` is the tail of the segments that were not progress.
pub(crate) async fn run_streaming(
    dir: &Path,
    args: &[&str],
    on_line: &mut (dyn FnMut(&str) + Send),
) -> Result<()> {
    use tokio::io::AsyncReadExt;
    let mut c = git_cmd(dir, args, &[]);
    c.stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child = c.spawn()?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| std::io::Error::other("git stderr not captured"))?;
    let mut tail: std::collections::VecDeque<String> = std::collections::VecDeque::new();
    let mut seg: Vec<u8> = Vec::new();
    let mut buf = [0u8; 4096];
    let mut flush = |seg: &mut Vec<u8>, on_line: &mut (dyn FnMut(&str) + Send)| {
        if seg.is_empty() {
            return;
        }
        let s = String::from_utf8_lossy(seg).trim().to_string();
        seg.clear();
        if s.is_empty() {
            return;
        }
        on_line(&s);
        if crate::repo::parse_progress_line(&s).is_none() {
            tail.push_back(s);
            if tail.len() > 20 {
                tail.pop_front();
            }
        }
    };
    loop {
        let n = stderr.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        for &b in &buf[..n] {
            if b == b'\r' || b == b'\n' {
                flush(&mut seg, on_line);
            } else {
                seg.push(b);
            }
        }
    }
    flush(&mut seg, on_line);
    let status = child.wait().await?;
    if !status.success() {
        return Err(GitError::Command {
            args: args.join(" "),
            code: status.code(),
            stderr: tail.into_iter().collect::<Vec<_>>().join("\n"),
        });
    }
    Ok(())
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
