//! Lease lifecycle: prepare a slot for a task branch, release it afterwards.

use crate::cmd::{run, run_hook, succeeds};
use crate::error::{GitError, Result};
use crate::repo::RepoConfig;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrepareResult {
    pub branch: String,
    /// merge-base(branch, origin/<default>)
    pub base_commit: String,
    /// True when the branch did not exist yet and was created from origin/<default>.
    pub created: bool,
}

/// Fetch, switch the slot to `branch` (creating it from `origin/<default>` if new), run setup.
pub async fn prepare_slot(
    slot_path: &Path,
    branch: &str,
    default_branch: &str,
    config: &RepoConfig,
) -> Result<PrepareResult> {
    if let Err(e) = fetch(slot_path).await {
        // Offline is survivable as long as origin/<default> already exists.
        tracing::warn!(error = %e, "fetch failed; continuing with cached refs");
    }
    let origin_default = format!("refs/remotes/origin/{default_branch}");
    let local = format!("refs/heads/{branch}");
    let exists = succeeds(slot_path, &["rev-parse", "--verify", "--quiet", &local]).await?;
    if exists {
        run(slot_path, &["switch", branch]).await?;
    } else {
        run(
            slot_path,
            &["switch", "--no-track", "-C", branch, &origin_default],
        )
        .await?;
    }
    let base_commit = merge_base(slot_path, branch, default_branch).await?;
    if let Some(setup) = &config.hooks.setup {
        run_hook(
            "setup",
            setup,
            slot_path,
            &[
                ("ORCH_BRANCH", branch),
                ("ORCH_DEFAULT_BRANCH", default_branch),
            ],
        )
        .await?;
    }
    Ok(PrepareResult {
        branch: branch.to_string(),
        base_commit,
        created: !exists,
    })
}

/// Local ref that holds the fetched head of PR `number` (outside `refs/remotes/origin/*` so
/// `fetch --prune` never removes it).
pub fn pr_head_ref(number: u64) -> String {
    format!("refs/orch/pr/{number}")
}

/// Fetch `refs/pull/<number>/head` from `origin` into [`pr_head_ref`]; returns the commit sha.
/// Works from a slot or the bare repo. Unlike the default-branch fetch, failure is an error.
pub async fn fetch_pr_head(dir: &Path, number: u64) -> Result<String> {
    let local = pr_head_ref(number);
    let spec = format!("+refs/pull/{number}/head:{local}");
    run(dir, &["fetch", "origin", &spec]).await?;
    run(
        dir,
        &["rev-parse", "--verify", &format!("{local}^{{commit}}")],
    )
    .await
}

/// Like [`prepare_slot`] but the branch starts at the head of PR `number`
/// (`refs/pull/<n>/head`, fetched fresh). An existing `branch` is reset to the PR head.
pub async fn prepare_slot_for_pr(
    slot_path: &Path,
    branch: &str,
    number: u64,
    default_branch: &str,
    config: &RepoConfig,
) -> Result<PrepareResult> {
    // Cheap, so before the (slow) fetches.
    if let Some(other) = crate::repo::branch_in_other_worktree(slot_path, branch).await? {
        return Err(GitError::Layout(format!(
            "branch {branch} is already checked out in the worktree at {}",
            other.display()
        )));
    }
    if let Err(e) = fetch(slot_path).await {
        tracing::warn!(error = %e, "fetch failed; continuing with cached refs");
    }
    fetch_pr_head(slot_path, number).await?;
    let local = format!("refs/heads/{branch}");
    let exists = succeeds(slot_path, &["rev-parse", "--verify", "--quiet", &local]).await?;
    run(
        slot_path,
        &["switch", "--no-track", "-C", branch, &pr_head_ref(number)],
    )
    .await?;
    let base_commit = merge_base(slot_path, branch, default_branch).await?;
    if let Some(setup) = &config.hooks.setup {
        run_hook(
            "setup",
            setup,
            slot_path,
            &[
                ("ORCH_BRANCH", branch),
                ("ORCH_DEFAULT_BRANCH", default_branch),
            ],
        )
        .await?;
    }
    Ok(PrepareResult {
        branch: branch.to_string(),
        base_commit,
        created: !exists,
    })
}

/// Move a PR slot's branch to the PR's current head (after new pushes), without hooks.
/// Refuses when the worktree has uncommitted changes. Returns the new merge base with
/// `origin/<default_branch>`.
pub async fn refresh_slot_to_pr_head(
    slot_path: &Path,
    branch: &str,
    number: u64,
    default_branch: &str,
) -> Result<String> {
    let status = slot_status(slot_path).await?;
    if !status.uncommitted.is_empty() {
        return Err(GitError::Layout(format!(
            "worktree has uncommitted changes in {} file(s)",
            status.uncommitted.len()
        )));
    }
    if let Err(e) = fetch(slot_path).await {
        tracing::warn!(error = %e, "fetch failed; continuing with cached refs");
    }
    fetch_pr_head(slot_path, number).await?;
    run(
        slot_path,
        &["switch", "--no-track", "-C", branch, &pr_head_ref(number)],
    )
    .await?;
    merge_base(slot_path, branch, default_branch).await
}

/// `git fetch origin --prune` (works from a slot or the bare repo).
pub async fn fetch(dir: &Path) -> Result<()> {
    run(dir, &["fetch", "origin", "--prune"]).await?;
    Ok(())
}

/// merge-base(branch, origin/<default>); call again after a fetch to refresh the base.
pub async fn merge_base(dir: &Path, branch: &str, default_branch: &str) -> Result<String> {
    let origin_default = format!("refs/remotes/origin/{default_branch}");
    let local = format!("refs/heads/{branch}");
    run(dir, &["merge-base", &local, &origin_default]).await
}

/// The live base of a worktree: the newest of merge-base(HEAD, origin/<default>) and
/// merge-base(HEAD, <default>) (whichever refs exist; "newest" = the candidate that descends
/// from the other). Unlike [`merge_base`] this follows whatever is checked out right now (a
/// merge/rebase onto newer main, a branch switch, a branch cut from a newer local main).
/// Errors when HEAD is detached with unrelated history or neither ref exists; callers fall back
/// to the stored base.
pub async fn live_base(dir: &Path, default_branch: &str) -> Result<String> {
    let remote = format!("refs/remotes/origin/{default_branch}");
    let local = format!("refs/heads/{default_branch}");
    let a = run(dir, &["merge-base", "HEAD", &remote]).await;
    let b = run(dir, &["merge-base", "HEAD", &local]).await;
    match (a, b) {
        (Ok(a), Ok(b)) => {
            if a == b
                || succeeds(dir, &["merge-base", "--is-ancestor", &a, &b])
                    .await
                    .unwrap_or(false)
            {
                Ok(b)
            } else {
                Ok(a)
            }
        }
        (Ok(x), Err(_)) | (Err(_), Ok(x)) => Ok(x),
        (Err(e), Err(_)) => Err(e),
    }
}

/// What would be lost by resetting a slot.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SlotStatus {
    pub branch: Option<String>,
    pub head: Option<String>,
    /// `git status --porcelain` lines (modified, staged and untracked-not-ignored files).
    pub uncommitted: Vec<String>,
    /// `git log --oneline` of commits not on any remote-tracking ref.
    pub unpushed: Vec<String>,
}

impl SlotStatus {
    pub fn is_clean(&self) -> bool {
        self.uncommitted.is_empty() && self.unpushed.is_empty()
    }
}

pub async fn slot_status(slot_path: &Path) -> Result<SlotStatus> {
    let branch = run(slot_path, &["symbolic-ref", "--short", "-q", "HEAD"])
        .await
        .ok()
        .filter(|s| !s.is_empty());
    let head = run(slot_path, &["rev-parse", "--verify", "-q", "HEAD"])
        .await
        .ok();
    let status = run(slot_path, &["status", "--porcelain"]).await?;
    let uncommitted = status.lines().map(str::to_string).collect();
    let unpushed = if head.is_some() {
        run(
            slot_path,
            &["log", "--oneline", "HEAD", "--not", "--remotes"],
        )
        .await?
        .lines()
        .map(str::to_string)
        .collect()
    } else {
        vec![]
    };
    Ok(SlotStatus {
        branch,
        head,
        uncommitted,
        unpushed,
    })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ReleaseOutcome {
    /// Slot was reset to a clean detached state.
    Released,
    /// Nothing was changed: unpushed commits or uncommitted changes exist and `force` was false.
    NeedsConfirmation { status: SlotStatus },
}

/// Release a slot: check for unsaved work (unless `force`), run teardown, detach, clean, reset.
pub async fn release_slot(
    slot_path: &Path,
    default_branch: &str,
    config: &RepoConfig,
    force: bool,
) -> Result<ReleaseOutcome> {
    let status = slot_status(slot_path).await?;
    if !force && !status.is_clean() {
        return Ok(ReleaseOutcome::NeedsConfirmation { status });
    }
    if let Some(td) = &config.hooks.teardown {
        if let Err(e) = run_hook("teardown", td, slot_path, &[]).await {
            if !force {
                return Err(e);
            }
            tracing::warn!(error = %e, "teardown failed; continuing (forced)");
        }
    }
    let origin_default = format!("refs/remotes/origin/{default_branch}");
    let have_origin = succeeds(
        slot_path,
        &["rev-parse", "--verify", "--quiet", &origin_default],
    )
    .await?;
    let mut args = vec!["switch", "--detach", "--discard-changes"];
    if have_origin {
        args.push(&origin_default);
    }
    run(slot_path, &args).await?;
    let excludes: Vec<String> = config
        .clean_exclude
        .iter()
        .map(|e| format!("-e{e}"))
        .collect();
    let mut clean = vec!["clean", "-fdx"];
    clean.extend(excludes.iter().map(String::as_str));
    run(slot_path, &clean).await?;
    run(slot_path, &["reset", "--hard"]).await?;
    Ok(ReleaseOutcome::Released)
}
