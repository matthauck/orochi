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

/// Leading `-c` options for every git the daemon runs: never start the repo's fsmonitor or run
/// its hooks. Both are commands named by repo-local config (`.bare/config`, a worktree's
/// `config.worktree`, `core.hooksPath`) that an agent can write, and the daemon's git runs
/// outside the agent's permission prompts. The user's global config still applies (LFS filters
/// and the like are legitimate).
pub const SAFE_GIT_ARGS: [&str; 4] = [
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.hooksPath=/dev/null",
];

/// Which repository git must use for `dir`, decided from orochi's layout instead of the `.git`
/// pointer files inside it (an agent can rewrite those to a gitdir of its own making).
#[derive(Debug, PartialEq)]
enum Pin {
    /// Not an orochi path: plain git discovery.
    None,
    /// A bare repo (`<root>/.bare`, or the clone root whose `.git` points at it).
    Bare(PathBuf),
    /// A linked worktree `<root>/wt/<name>` and its admin dir under `.bare/worktrees/`.
    Worktree {
        git_dir: PathBuf,
        work_tree: PathBuf,
    },
}

fn pin_for(dir: &Path) -> Result<Pin> {
    if dir.file_name().is_some_and(|n| n == ".bare") && dir.join("HEAD").is_file() {
        return Ok(Pin::Bare(dir.to_path_buf()));
    }
    let own_bare = dir.join(".bare");
    if own_bare.join("HEAD").is_file() {
        return Ok(Pin::Bare(own_bare));
    }
    let Some(wt) = dir
        .parent()
        .filter(|p| p.file_name().is_some_and(|n| n == "wt"))
    else {
        return Ok(Pin::None);
    };
    let Some(bare) = wt
        .parent()
        .map(|root| root.join(".bare"))
        .filter(|b| b.join("HEAD").is_file())
    else {
        return Ok(Pin::None);
    };
    match registered_admin_dir(&bare, dir) {
        Some(git_dir) => Ok(Pin::Worktree {
            git_dir,
            work_tree: dir.to_path_buf(),
        }),
        None => Err(GitError::Layout(format!(
            "{} is not a worktree registered in {}",
            dir.display(),
            bare.display()
        ))),
    }
}

/// The admin dir `<bare>/worktrees/<id>` whose `gitdir` file names `<slot>/.git`. Read only from
/// the bare repo's side, so whatever the slot's own `.git` file says does not matter.
fn registered_admin_dir(bare: &Path, slot: &Path) -> Option<PathBuf> {
    let want = std::fs::canonicalize(slot).ok()?;
    for entry in std::fs::read_dir(bare.join("worktrees")).ok()?.flatten() {
        let admin = entry.path();
        let Ok(text) = std::fs::read_to_string(admin.join("gitdir")) else {
            continue;
        };
        // `worktree.useRelativePaths` writes it relative to the admin dir.
        let dotgit = admin.join(text.trim());
        if dotgit.file_name().is_some_and(|n| n == ".git")
            && dotgit
                .parent()
                .and_then(|p| std::fs::canonicalize(p).ok())
                .is_some_and(|p| p == want)
        {
            return Some(admin);
        }
    }
    None
}

fn git_cmd(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Result<Command> {
    let pin = pin_for(dir)?;
    let mut c = Command::new("git");
    c.current_dir(dir)
        .args(SAFE_GIT_ARGS)
        .args(args)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C");
    match pin {
        Pin::None => {}
        Pin::Bare(git_dir) => {
            c.env("GIT_DIR", git_dir);
        }
        Pin::Worktree { git_dir, work_tree } => {
            c.env("GIT_DIR", git_dir).env("GIT_WORK_TREE", work_tree);
        }
    }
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
    Ok(c)
}

/// [`git_cmd`] for callers that drive the child themselves (stdin pipes).
pub(crate) fn command(dir: &Path, args: &[&str]) -> Result<Command> {
    git_cmd(dir, args, &[])
}

/// A failed invocation. Its arguments and stderr may quote a remote URL, and the error reaches
/// clients and logs: credentials are removed here.
fn command_error(args: &[&str], code: Option<i32>, stderr: &str) -> GitError {
    GitError::Command {
        args: orochi_core::redact_url_userinfo(&args.join(" ")),
        code,
        stderr: orochi_core::redact_url_userinfo(stderr),
    }
}

/// Run git, returning raw stdout. Non-zero exit becomes `GitError::Command`.
pub(crate) async fn run_bytes(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Result<Vec<u8>> {
    let out = git_cmd(dir, args, envs)?.output().await?;
    if !out.status.success() {
        return Err(command_error(
            args,
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).trim(),
        ));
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
    let out = git_cmd(dir, args, &[])?.output().await?;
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
    let mut c = git_cmd(dir, args, &[])?;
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
        return Err(command_error(
            args,
            status.code(),
            &tail.into_iter().collect::<Vec<_>>().join("\n"),
        ));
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
