//! Empty remotes. A repo with no commits has nothing to base a worktree, a branch or a diff on,
//! so its clone gets a local empty root commit (the *seed*) that stands in for
//! `origin/<default>` until that branch exists. Nothing is pushed on its own: the seed is the
//! local default branch too, so pushing that branch is what starts the remote's history.

use crate::cmd::{run, run_env, succeeds};
use crate::error::Result;
use std::path::Path;

/// Ref holding the seed commit (outside `refs/remotes/origin/*`, so `fetch --prune` keeps it).
pub(crate) const SEED_REF: &str = "refs/orochi/seed/root";

/// Excludes the seed from "unpushed commits" listings: losing it loses no work.
pub(crate) const SEED_GLOB: &str = "--glob=refs/orochi/seed/*";

async fn ref_exists(dir: &Path, r: &str) -> Result<bool> {
    succeeds(dir, &["rev-parse", "--verify", "--quiet", r]).await
}

/// The ref new work starts from: `origin/<default_branch>`, or the seed while the remote has no
/// such branch. Without either it is the `origin` ref, so git's error names what is missing.
pub(crate) async fn start_ref(dir: &Path, default_branch: &str) -> Result<String> {
    let origin = format!("refs/remotes/origin/{default_branch}");
    if !ref_exists(dir, &origin).await? && ref_exists(dir, SEED_REF).await? {
        return Ok(SEED_REF.to_string());
    }
    Ok(origin)
}

/// Whether the repo was cloned empty and `origin/<default_branch>` still does not exist (as of
/// the last fetch or push).
pub async fn awaits_first_push(dir: &Path, default_branch: &str) -> Result<bool> {
    Ok(start_ref(dir, default_branch).await? == SEED_REF)
}

/// After the first fetch of a fresh clone: when the remote has no branches at all, create the
/// seed and point the local default branch at it.
pub(crate) async fn seed_if_empty(bare: &Path, default_branch: &str) -> Result<()> {
    let branches = run(
        bare,
        &["for-each-ref", "--count=1", "refs/heads", "refs/remotes"],
    )
    .await?;
    if !branches.is_empty() {
        return Ok(());
    }
    // stdin is empty, so this writes the empty tree (in the repo's own hash format).
    let tree = run(bare, &["mktree"]).await?;
    let args = [
        "-c",
        "user.useConfigOnly=true",
        "commit-tree",
        &tree,
        "-m",
        "Initial commit",
    ];
    // The user's identity: this commit becomes the root of their history.
    let commit = match run(bare, &args).await {
        Ok(c) => c,
        Err(e) => {
            tracing::info!(error = %e, "no git identity; the initial commit is orochi's");
            let id = [
                ("GIT_AUTHOR_NAME", "orochi"),
                ("GIT_AUTHOR_EMAIL", "orochi@localhost"),
                ("GIT_COMMITTER_NAME", "orochi"),
                ("GIT_COMMITTER_EMAIL", "orochi@localhost"),
            ];
            run_env(bare, &args, &id).await?
        }
    };
    run(bare, &["update-ref", SEED_REF, &commit]).await?;
    let local = format!("refs/heads/{default_branch}");
    run(bare, &["update-ref", &local, &commit]).await?;
    tracing::info!(%default_branch, "the remote is empty; seeded the clone with an empty commit");
    Ok(())
}
