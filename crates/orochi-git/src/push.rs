//! Outward git operations for approved push drafts: what would be pushed, and the push itself.
//! Never forces.

use crate::cmd::{run, succeeds};
use crate::error::{GitError, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitInfo {
    pub sha: String,
    pub subject: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStat {
    pub path: String,
    pub additions: u32,
    pub deletions: u32,
}

/// Commits a branch has beyond what `origin` already has, plus a diff summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushSummary {
    pub branch: String,
    pub head_sha: String,
    /// Short name of the ref the commits are counted against, e.g. `origin/main`.
    pub base: String,
    pub ahead: u32,
    /// Newest first, at most 50.
    pub commits: Vec<CommitInfo>,
    pub files: Vec<FileStat>,
    pub additions: u32,
    pub deletions: u32,
}

fn bad_branch(branch: &str) -> GitError {
    GitError::Parse(format!("invalid branch name {branch:?}"))
}

/// Whether `branch` is acceptable as a local branch name to pass to git (no option-like or
/// revision-syntax names).
pub fn valid_branch_name(branch: &str) -> bool {
    check_branch(branch).is_ok()
}

pub(crate) fn check_branch(branch: &str) -> Result<()> {
    let ok = !branch.is_empty()
        && !branch.starts_with('-')
        && !branch.contains("..")
        && !branch.contains(char::is_whitespace)
        && !branch.contains(['~', '^', ':', '?', '*', '[', '\\']);
    if ok {
        Ok(())
    } else {
        Err(bad_branch(branch))
    }
}

/// Current commit of local branch `branch` in the slot.
pub async fn branch_head(slot: &Path, branch: &str) -> Result<String> {
    check_branch(branch)?;
    run(
        slot,
        &[
            "rev-parse",
            "--verify",
            &format!("refs/heads/{branch}^{{commit}}"),
        ],
    )
    .await
}

/// Number of commits on `HEAD` not on `origin/<default_branch>` (local refs only, no fetch).
/// Counts from the seed while an empty remote has no such branch; errors when neither exists.
pub async fn commits_ahead_of_default(slot: &Path, default_branch: &str) -> Result<u32> {
    check_branch(default_branch)?;
    let base = crate::seed::start_ref(slot, default_branch).await?;
    let range = format!("{base}..HEAD");
    Ok(run(slot, &["rev-list", "--count", &range])
        .await?
        .trim()
        .parse()
        .unwrap_or(0))
}

/// What pushing `branch` to `origin` would publish: commits not yet on `origin/<branch>` (or,
/// for a new branch, not on `origin/<default_branch>`) and the net diff of those commits.
pub async fn push_summary(slot: &Path, branch: &str, default_branch: &str) -> Result<PushSummary> {
    check_branch(branch)?;
    let head_sha = branch_head(slot, branch).await?;
    let remote_branch = format!("refs/remotes/origin/{branch}");
    let base_ref = if succeeds(slot, &["rev-parse", "--verify", "--quiet", &remote_branch]).await? {
        remote_branch
    } else {
        crate::seed::start_ref(slot, default_branch).await?
    };
    let base = base_ref.trim_start_matches("refs/remotes/").to_string();
    let range = format!("{base_ref}..{head_sha}");
    let ahead: u32 = run(slot, &["rev-list", "--count", &range])
        .await?
        .trim()
        .parse()
        .unwrap_or(0);
    let log = run(
        slot,
        &["log", "--format=%H%x1f%s", "--max-count=50", &range],
    )
    .await?;
    let commits = log
        .lines()
        .filter_map(|l| l.split_once('\u{1f}'))
        .map(|(sha, subject)| CommitInfo {
            sha: sha.to_string(),
            subject: subject.to_string(),
        })
        .collect();
    let numstat = run(
        slot,
        &[
            "diff",
            "--numstat",
            "--no-renames",
            &format!("{base_ref}...{head_sha}"),
        ],
    )
    .await?;
    let mut files = Vec::new();
    let (mut additions, mut deletions) = (0u32, 0u32);
    for l in numstat.lines() {
        let mut it = l.splitn(3, '\t');
        let (Some(a), Some(d), Some(path)) = (it.next(), it.next(), it.next()) else {
            continue;
        };
        // Binary files report "-".
        let (a, d) = (a.parse().unwrap_or(0u32), d.parse().unwrap_or(0u32));
        additions += a;
        deletions += d;
        files.push(FileStat {
            path: path.to_string(),
            additions: a,
            deletions: d,
        });
    }
    Ok(PushSummary {
        branch: branch.to_string(),
        head_sha,
        base,
        ahead,
        commits,
        files,
        additions,
        deletions,
    })
}

/// `git push origin <sha>:refs/heads/<branch>`: publishes exactly the commit that was approved,
/// never with force (a non-fast-forward is rejected by git and returned as an error).
pub async fn push_commit(slot: &Path, remote: &str, sha: &str, branch: &str) -> Result<String> {
    check_branch(branch)?;
    if remote.starts_with('-') || sha.starts_with('-') {
        return Err(GitError::Parse("invalid push arguments".into()));
    }
    run(
        slot,
        &["push", remote, &format!("{sha}:refs/heads/{branch}")],
    )
    .await
}
