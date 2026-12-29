//! Error type for orochi-git.

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    /// A `git` invocation exited non-zero.
    #[error("git {args} failed (exit {code:?}): {stderr}")]
    Command {
        args: String,
        code: Option<i32>,
        stderr: String,
    },
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("cannot parse remote url: {0}")]
    InvalidUrl(String),
    #[error("repo already exists at {0}")]
    AlreadyExists(String),
    /// On-disk layout is not what we expect.
    #[error("layout error: {0}")]
    Layout(String),
    /// A local branch holds commits the operation would discard.
    #[error("{0}")]
    BranchDiverged(String),
    /// A setup/teardown hook failed.
    #[error("{name} hook failed (exit {code:?}): {output}")]
    Hook {
        name: String,
        code: Option<i32>,
        output: String,
    },
    /// A file is too large to read into memory.
    #[error("{path} is {size} bytes, over the {limit} byte limit")]
    TooLarge { path: String, size: u64, limit: u64 },
    #[error("parse error: {0}")]
    Parse(String),
    #[error("repo config error: {0}")]
    Config(String),
    #[error("watch error: {0}")]
    Watch(#[from] notify::Error),
}

pub type Result<T> = std::result::Result<T, GitError>;
