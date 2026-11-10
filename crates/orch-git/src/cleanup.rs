//! Safe removal of a finished task's local branch. Purely local: never fetches, never touches
//! the remote. "Pushed" and "merged" are judged by the remote-tracking refs the last fetch left
//! in the bare repo (`refs/remotes/origin/*`).

use crate::cmd::{run, succeeds};
use crate::error::Result;
use std::path::Path;

/// What may be done with a task's local branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchDisposition {
    /// No such local branch (never created, or already deleted).
    Missing,
    /// Everything on it is reachable from the remote; `reason` says how.
    Deletable { reason: String },
    /// Deleting could lose work (or is not allowed); `reason` says why.
    Keep { reason: String },
}

async fn ref_exists(repo: &Path, r: &str) -> Result<bool> {
    succeeds(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{r}^{{commit}}"),
        ],
    )
    .await
}

async fn is_ancestor(repo: &Path, a: &str, b: &str) -> Result<bool> {
    succeeds(repo, &["merge-base", "--is-ancestor", a, b]).await
}

/// Decide whether `branch` can be deleted without losing commits: its tip must be contained in
/// `origin/<branch>` (pushed) or in `origin/<default_branch>` (merged). Branches that are the
/// default branch or checked out in a worktree are kept.
pub async fn assess_branch(
    repo: &Path,
    branch: &str,
    default_branch: &str,
) -> Result<BranchDisposition> {
    crate::push::check_branch(branch)?;
    let local = format!("refs/heads/{branch}");
    if !ref_exists(repo, &local).await? {
        return Ok(BranchDisposition::Missing);
    }
    let keep = |r: &str| Ok(BranchDisposition::Keep { reason: r.into() });
    if branch == default_branch {
        return keep("it is the default branch");
    }
    let wt = run(repo, &["for-each-ref", "--format=%(worktreepath)", &local]).await?;
    if !wt.trim().is_empty() {
        return Ok(BranchDisposition::Keep {
            reason: format!("checked out in worktree {}", wt.trim()),
        });
    }
    let upstream = format!("refs/remotes/origin/{branch}");
    if ref_exists(repo, &upstream).await? && is_ancestor(repo, &local, &upstream).await? {
        return Ok(BranchDisposition::Deletable {
            reason: format!("fully pushed to origin/{branch}"),
        });
    }
    let origin_default = format!("refs/remotes/origin/{default_branch}");
    if ref_exists(repo, &origin_default).await?
        && is_ancestor(repo, &local, &origin_default).await?
    {
        return Ok(BranchDisposition::Deletable {
            reason: format!("merged into origin/{default_branch}"),
        });
    }
    // Every commit is on some remote ref, or came from a fetched PR head (someone else's PR,
    // whose branch may be gone after the merge).
    let extra = run(
        repo,
        &[
            "rev-list",
            "-1",
            &local,
            "--not",
            "--remotes",
            crate::slot::PR_HEADS_GLOB,
        ],
    )
    .await?;
    if extra.trim().is_empty() {
        return Ok(BranchDisposition::Deletable {
            reason: "all its commits came from origin".into(),
        });
    }
    keep("has unpushed commits")
}

/// `git branch -D` (safe only after [`assess_branch`] said `Deletable`).
pub async fn delete_branch(repo: &Path, branch: &str) -> Result<()> {
    crate::push::check_branch(branch)?;
    run(repo, &["branch", "-D", branch]).await?;
    Ok(())
}

/// Whether `refs/heads/<branch>` exists in `repo` (a slot or the bare repo).
pub async fn branch_exists(repo: &Path, branch: &str) -> Result<bool> {
    crate::push::check_branch(branch)?;
    succeeds(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )
    .await
}

/// Create `branch` at `commit` (e.g. a snapshot ref's commit). Fails if it already exists.
pub async fn create_branch_at(repo: &Path, branch: &str, commit: &str) -> Result<()> {
    crate::push::check_branch(branch)?;
    run(repo, &["branch", "--no-track", branch, commit]).await?;
    Ok(())
}
