//! orch-git: bare repos, worktree slot pool, snapshots and structured diffs.
//! Shells out to the `git` CLI. Stub: the git agent fills this in.

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("git command failed: {0}")]
    Command(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}
