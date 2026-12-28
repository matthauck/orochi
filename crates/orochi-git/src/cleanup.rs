//! Safe removal of a finished task's local branch. Purely local: never fetches, never touches
//! the remote. "Pushed" and "merged" are judged by the remote-tracking refs the last fetch left
//! in the bare repo (`refs/remotes/origin/*`).

use crate::cmd::{run, run_env, succeeds};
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
            crate::seed::SEED_GLOB,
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

/// Whether a local branch's work is on `origin/<default>` (judged from the last fetch).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeState {
    /// No such local branch.
    Missing,
    /// Its changes are on `origin/<default>`: deleting it loses nothing.
    Merged { reason: String },
    /// Not merged. `pushed`: every commit on it is on the remote too (`origin/<branch>` or a
    /// fetched PR head), so deleting it only drops the local name.
    Unmerged { reason: String, pushed: bool },
    /// Never deleted: the default branch, or checked out in a worktree.
    Protected { reason: String },
}

/// Classify `branch` for cleanup. Merged means its tip is contained in `origin/<default>`, or
/// its changes landed there another way (rebased, cherry-picked, squashed): see [`landed`].
/// A branch checked out in `own_worktree` (the caller's slot, about to be released) is judged
/// as if it were not checked out.
pub async fn branch_merge_state(
    repo: &Path,
    branch: &str,
    default_branch: &str,
    own_worktree: Option<&Path>,
) -> Result<MergeState> {
    crate::push::check_branch(branch)?;
    let local = format!("refs/heads/{branch}");
    if !ref_exists(repo, &local).await? {
        return Ok(MergeState::Missing);
    }
    if branch == default_branch {
        return Ok(MergeState::Protected {
            reason: "it is the default branch".into(),
        });
    }
    let wt = run(repo, &["for-each-ref", "--format=%(worktreepath)", &local]).await?;
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let own = own_worktree.is_some_and(|o| canon(o) == canon(Path::new(wt.trim())));
    if !wt.trim().is_empty() && !own {
        return Ok(MergeState::Protected {
            reason: format!("checked out in worktree {}", wt.trim()),
        });
    }
    let origin_default = format!("refs/remotes/origin/{default_branch}");
    if ref_exists(repo, &origin_default).await? {
        if is_ancestor(repo, &local, &origin_default).await? {
            return Ok(MergeState::Merged {
                reason: format!("merged into origin/{default_branch}"),
            });
        }
        if landed(repo, &local, &origin_default).await {
            return Ok(MergeState::Merged {
                reason: format!("its changes are on origin/{default_branch}"),
            });
        }
        // The PR may have merged with commits the local branch lacks (pushed from elsewhere,
        // a review suggestion): judge the pushed tip when the local one is behind it.
        let upstream = format!("refs/remotes/origin/{branch}");
        if ref_exists(repo, &upstream).await?
            && is_ancestor(repo, &local, &upstream).await?
            && landed(repo, &upstream, &origin_default).await
        {
            return Ok(MergeState::Merged {
                reason: format!("its pushed changes are on origin/{default_branch}"),
            });
        }
    }
    let ahead = run(
        repo,
        &[
            "rev-list",
            "--count",
            &local,
            "--not",
            "--remotes",
            crate::slot::PR_HEADS_GLOB,
            crate::seed::SEED_GLOB,
        ],
    )
    .await?;
    let ahead: u32 = ahead.trim().parse().unwrap_or(1);
    if ahead > 0 {
        return Ok(MergeState::Unmerged {
            reason: format!(
                "{ahead} unpushed commit{}, not merged into origin/{default_branch}",
                if ahead == 1 { "" } else { "s" }
            ),
            pushed: false,
        });
    }
    let reason = if ref_exists(repo, &format!("refs/remotes/origin/{branch}")).await? {
        format!("pushed to origin/{branch}, not merged into origin/{default_branch}")
    } else {
        format!("not merged into origin/{default_branch}")
    };
    Ok(MergeState::Unmerged {
        reason,
        pushed: true,
    })
}

/// Whether `tip` adds nothing to `onto`: a 3-way merge of the two yields `onto`'s tree (squash
/// merges, cherry-picks), every commit of `tip` has a patch-equivalent on `onto` (rebases), or
/// the whole branch squashed into one commit has one (a squash merge that later commits on
/// `onto` touched again, so the 3-way merge conflicts).
async fn landed(repo: &Path, tip: &str, onto: &str) -> bool {
    if merges_cleanly_or_cherry(repo, tip, onto).await {
        return true;
    }
    squash_landed(repo, tip, onto).await
}

async fn merges_cleanly_or_cherry(repo: &Path, tip: &str, onto: &str) -> bool {
    let tree = run(repo, &["rev-parse", &format!("{onto}^{{tree}}")]).await;
    let merged = run(
        repo,
        &["merge-tree", "--write-tree", "--no-messages", onto, tip],
    )
    .await;
    if let (Ok(t), Ok(m)) = (&tree, &merged) {
        if m.lines().next() == Some(t.as_str()) {
            return true;
        }
    }
    all_cherry_picked(repo, onto, tip).await
}

/// `git cherry onto tip` lists commits and every one has an equivalent on `onto`.
async fn all_cherry_picked(repo: &Path, onto: &str, tip: &str) -> bool {
    match run(repo, &["cherry", onto, tip]).await {
        Ok(out) => !out.trim().is_empty() && out.lines().all(|l| l.starts_with("- ")),
        Err(_) => false,
    }
}

/// Squash `merge-base..tip` into one (dangling, unreferenced) commit and ask whether `onto`
/// has a patch-equivalent of it since the merge base: how a squash merge looks however far
/// `onto` has moved on since.
async fn squash_landed(repo: &Path, tip: &str, onto: &str) -> bool {
    let Ok(base) = run(repo, &["merge-base", onto, tip]).await else {
        return false;
    };
    let id = [
        ("GIT_AUTHOR_NAME", "orochi"),
        ("GIT_AUTHOR_EMAIL", "orochi@localhost"),
        ("GIT_COMMITTER_NAME", "orochi"),
        ("GIT_COMMITTER_EMAIL", "orochi@localhost"),
    ];
    let Ok(squashed) = run_env(
        repo,
        &[
            "commit-tree",
            &format!("{tip}^{{tree}}"),
            "-p",
            &base,
            "-m",
            "orochi squash check",
        ],
        &id,
    )
    .await
    else {
        return false;
    };
    all_cherry_picked(repo, onto, &squashed).await
}

/// Why a local branch can go without losing a commit.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StaleKind {
    /// Its changes are on `origin/<default>`.
    Merged,
    /// Not merged, but every commit on it is on the remote (`origin/*` or a fetched PR head),
    /// e.g. the copy the initial bare clone made of each remote branch: deleting it drops only
    /// the local name.
    Pushed,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct StaleBranch {
    pub name: String,
    pub kind: StaleKind,
    pub reason: String,
}

/// Every local branch that could go without losing a commit: merged into `origin/<default>`,
/// or fully pushed (see [`StaleKind`]). Never the default branch or a branch checked out in a
/// worktree. Ancestors of `origin/<default>` and pushed branches are found with three git runs
/// in all, whatever the branch count; the squash/cherry-pick check ([`landed`], up to six
/// runs per branch) only runs for the branches in `deep`.
pub async fn stale_branches(
    repo: &Path,
    default_branch: &str,
    deep: &std::collections::HashSet<String>,
) -> Result<Vec<StaleBranch>> {
    use std::collections::HashSet;
    let origin_default = format!("refs/remotes/origin/{default_branch}");
    let has_origin_default = ref_exists(repo, &origin_default).await?;
    let all = run(
        repo,
        &[
            "for-each-ref",
            "--format=%(refname:short)%09%(objectname)%09%(worktreepath)",
            "refs/heads",
        ],
    )
    .await?;
    let ancestors = if has_origin_default {
        run(
            repo,
            &[
                "for-each-ref",
                "--format=%(refname:short)",
                "--merged",
                &origin_default,
                "refs/heads",
            ],
        )
        .await?
    } else {
        String::new()
    };
    let ancestors: HashSet<&str> = ancestors.lines().collect();
    // Commits on local branches that no remote ref reaches: a branch whose tip is not among
    // them is fully pushed (a remote ref reaching the tip reaches everything below it).
    let local_only = run(
        repo,
        &[
            "rev-list",
            "--branches",
            "--not",
            "--remotes",
            crate::slot::PR_HEADS_GLOB,
            crate::seed::SEED_GLOB,
        ],
    )
    .await?;
    let local_only: HashSet<&str> = local_only.lines().collect();
    let mut out = Vec::new();
    for line in all.lines() {
        let mut parts = line.splitn(3, '\t');
        let (name, oid, wt) = (
            parts.next().unwrap_or(""),
            parts.next().unwrap_or(""),
            parts.next().unwrap_or(""),
        );
        if name.is_empty()
            || name == default_branch
            || !wt.trim().is_empty()
            || crate::push::check_branch(name).is_err()
        {
            continue;
        }
        let (kind, reason) = if ancestors.contains(name) {
            (
                StaleKind::Merged,
                format!("merged into origin/{default_branch}"),
            )
        } else if has_origin_default
            && deep.contains(name)
            && landed(repo, &format!("refs/heads/{name}"), &origin_default).await
        {
            (
                StaleKind::Merged,
                format!("its changes are on origin/{default_branch}"),
            )
        } else if !oid.is_empty() && !local_only.contains(oid) {
            (StaleKind::Pushed, "all its commits are on origin".into())
        } else {
            continue;
        };
        out.push(StaleBranch {
            name: name.to_string(),
            kind,
            reason,
        });
    }
    Ok(out)
}

/// `git branch -D` many branches (500 per run). Only for branches [`stale_branches`] or
/// [`branch_merge_state`] just cleared. Returns how many were deleted.
pub async fn delete_branches(repo: &Path, branches: &[String]) -> Result<usize> {
    let mut n = 0;
    for chunk in branches.chunks(500) {
        let mut args: Vec<&str> = vec!["branch", "-D"];
        for b in chunk {
            crate::push::check_branch(b)?;
            args.push(b);
        }
        run(repo, &args).await?;
        n += chunk.len();
    }
    Ok(n)
}
