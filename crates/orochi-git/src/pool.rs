//! Pool growth and the shared "main" checkout.
//!
//! * [`add_slot`] / [`remove_slot`] grow and shrink the numbered `wt/NN` pool.
//! * [`ensure_main`] / [`refresh_main`] manage `wt/main`, a worktree on the default branch that
//!   tasks share until they ask for a worktree of their own.

use crate::cmd::{run, succeeds};
use crate::error::{GitError, Result};
use crate::seed::{awaits_first_push, start_ref, SEED_REF};
use crate::slot::{fetch, slot_status};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Directory name (under `wt/`) of the shared checkout of the default branch. Never a pool slot.
pub const MAIN_NAME: &str = "main";

/// Smallest slot name (`00`, `01`, ...) not in `taken` and without a directory under `wt_dir`.
pub fn next_slot_name(wt_dir: &Path, taken: &[String]) -> String {
    (0u32..)
        .map(|i| format!("{i:02}"))
        .find(|n| !taken.contains(n) && !wt_dir.join(n).exists())
        .unwrap_or_else(|| "99".into())
}

/// Create the detached worktree `wt_dir/<name>` at `origin/<default_branch>`.
pub async fn add_slot(
    bare: &Path,
    wt_dir: &Path,
    name: &str,
    default_branch: &str,
) -> Result<PathBuf> {
    add_slot_inner(bare, wt_dir, name, default_branch, true).await
}

/// Like [`add_slot`] but nothing is checked out (empty index). For a slot that is about to be
/// switched to a PR head, so a big repo is checked out once, not twice;
/// [`crate::prepare_slot_for_pr`] and [`crate::prepare_slot`] populate such a slot.
pub async fn add_slot_unchecked(
    bare: &Path,
    wt_dir: &Path,
    name: &str,
    default_branch: &str,
) -> Result<PathBuf> {
    add_slot_inner(bare, wt_dir, name, default_branch, false).await
}

async fn add_slot_inner(
    bare: &Path,
    wt_dir: &Path,
    name: &str,
    default_branch: &str,
    checkout: bool,
) -> Result<PathBuf> {
    // A directory deleted behind git's back would block re-adding the path.
    run(bare, &["worktree", "prune"]).await?;
    std::fs::create_dir_all(wt_dir)?;
    let path = wt_dir.join(name);
    if path.exists() && std::fs::read_dir(&path)?.next().is_some() {
        return Err(GitError::Layout(format!(
            "{} exists and is not an empty worktree",
            path.display()
        )));
    }
    let start = start_ref(bare, default_branch).await?;
    let p = path.to_string_lossy().into_owned();
    let mut args = vec!["worktree", "add", "--detach"];
    if !checkout {
        args.push("--no-checkout");
    }
    args.extend([p.as_str(), start.as_str()]);
    run(bare, &args).await?;
    Ok(path)
}

/// Whether `path` is the top of a live git worktree (not a deleted slot, an empty directory
/// left behind, or a folder inside some other checkout).
pub async fn is_worktree_root(path: &Path) -> bool {
    if !path.join(".git").exists() {
        return false;
    }
    let Ok(top) = run(path, &["rev-parse", "--show-toplevel"]).await else {
        return false;
    };
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    canon(Path::new(&top)) == canon(path)
}

/// Whether the bare repo at `bare` is there. When it is not (the whole clone was moved away, its
/// volume is not mounted), a missing worktree says nothing about that worktree.
pub fn bare_present(bare: &Path) -> bool {
    bare.join("HEAD").is_file()
}

/// `git worktree prune` from the bare repo (forget worktrees whose directories are gone).
pub async fn prune_worktrees(bare: &Path) -> Result<()> {
    run(bare, &["worktree", "prune"]).await?;
    Ok(())
}

/// Remove a worktree directory and its git metadata. The caller has checked it is clean.
pub async fn remove_slot(bare: &Path, path: &Path) -> Result<()> {
    let p = path.to_string_lossy().into_owned();
    if let Err(e) = run(bare, &["worktree", "remove", "--force", &p]).await {
        tracing::warn!(error = %e, path = %path.display(), "git worktree remove failed; deleting the directory");
        if path.exists() {
            std::fs::remove_dir_all(path)?;
        }
    }
    run(bare, &["worktree", "prune"]).await?;
    Ok(())
}

/// Directory (under `wt/`) holding slots that were removed but not yet deleted from disk.
pub const TRASH_NAME: &str = ".trash";

/// Whether the trash directory `trash` is there. Anything but a real directory at its path (a
/// symlink, say) is refused: what is in it gets deleted recursively.
fn trash_exists(trash: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(trash) {
        Ok(m) if m.is_dir() => Ok(true),
        Ok(_) => Err(GitError::Layout(format!(
            "{} is not a directory",
            trash.display()
        ))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// The slot directories waiting in `wt/.trash`.
pub fn trashed_dirs(wt_dir: &Path) -> Result<Vec<PathBuf>> {
    let trash = wt_dir.join(TRASH_NAME);
    if !trash_exists(&trash)? {
        return Ok(Vec::new());
    }
    Ok(std::fs::read_dir(&trash)?
        .flatten()
        .map(|e| e.path())
        .collect())
}

/// Move a slot's directory out of the way (an atomic rename, instant even for a huge checkout)
/// so its name is free at once. Returns the trash path; delete it with [`purge_trash`].
pub fn trash_slot(wt_dir: &Path, path: &Path) -> Result<PathBuf> {
    let trash = wt_dir.join(TRASH_NAME);
    if !trash_exists(&trash)? {
        std::fs::create_dir_all(&trash)?;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "slot".into());
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dest = trash.join(format!("{name}-{nanos}"));
    std::fs::rename(path, &dest)?;
    Ok(dest)
}

/// Delete a trashed slot directory (slow on a big checkout; never call under a lock) and forget
/// its git worktree metadata (`git worktree prune` sees the old path is gone).
pub async fn purge_trash(bare: &Path, trashed: &Path) -> Result<()> {
    if let Some(dir) = trashed.parent() {
        if dir.file_name().is_some_and(|n| n == TRASH_NAME) {
            trash_exists(dir)?;
        }
    }
    let t = trashed.to_path_buf();
    tokio::task::spawn_blocking(move || {
        if t.exists() {
            std::fs::remove_dir_all(&t)
        } else {
            Ok(())
        }
    })
    .await
    .map_err(|e| GitError::Layout(e.to_string()))??;
    run(bare, &["worktree", "prune"]).await?;
    Ok(())
}

/// Delete everything left in `wt/.trash` (daemon start; leftovers of an interrupted purge).
pub async fn purge_all_trash(bare: &Path, wt_dir: &Path) -> Result<()> {
    for path in trashed_dirs(wt_dir)? {
        purge_trash(bare, &path).await?;
    }
    Ok(())
}

/// Path of the shared main checkout.
pub fn main_path(wt_dir: &Path) -> PathBuf {
    wt_dir.join(MAIN_NAME)
}

/// Create `wt/main` on the default branch if it does not exist yet; returns its path.
///
/// The worktree is on the local branch `<default>` when that can be checked out (git allows a
/// branch in one worktree only), else detached at `origin/<default>`.
pub async fn ensure_main(bare: &Path, wt_dir: &Path, default_branch: &str) -> Result<PathBuf> {
    let path = main_path(wt_dir);
    if path.join(".git").exists() {
        return Ok(path);
    }
    run(bare, &["worktree", "prune"]).await?;
    std::fs::create_dir_all(wt_dir)?;
    if path.exists() && std::fs::read_dir(&path)?.next().is_some() {
        return Err(GitError::Layout(format!(
            "{} exists and is not a worktree",
            path.display()
        )));
    }
    let origin = start_ref(bare, default_branch).await?;
    let p = path.to_string_lossy().into_owned();
    // `-B` points the local branch at origin; it fails when another worktree has it checked out.
    let on_branch = run(
        bare,
        &["worktree", "add", "-B", default_branch, &p, &origin],
    )
    .await;
    if let Err(e) = on_branch {
        tracing::info!(error = %e, "default branch is busy; main checkout is detached");
        run(bare, &["worktree", "add", "--detach", &p, &origin]).await?;
    }
    Ok(path)
}

/// What [`refresh_main`] did.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum MainRefresh {
    /// Already at `origin/<default>`.
    UpToDate,
    /// Fast-forwarded to `origin/<default>`.
    Updated,
    /// Uncommitted changes or local commits: left alone.
    Dirty { reason: String },
    /// Not on the default branch any more, or history diverged: left alone.
    Skipped { reason: String },
}

/// Fetch, then fast-forward the main checkout to `origin/<default>` when that is safe. A dirty
/// checkout is never touched. Fetch failures (offline) are survivable.
pub async fn refresh_main(path: &Path, default_branch: &str) -> Result<MainRefresh> {
    if let Err(e) = fetch(path).await {
        tracing::warn!(error = %e, "fetch failed; main checkout not updated from origin");
    }
    let origin = format!("refs/remotes/origin/{default_branch}");
    if awaits_first_push(path, default_branch).await? {
        return Ok(MainRefresh::UpToDate);
    }
    if !succeeds(path, &["rev-parse", "--verify", "--quiet", &origin]).await? {
        return Ok(MainRefresh::Skipped {
            reason: format!("origin/{default_branch} is unknown"),
        });
    }
    let status = slot_status(path).await?;
    if !status.uncommitted.is_empty() {
        return Ok(MainRefresh::Dirty {
            reason: format!(
                "{} uncommitted file(s) in the main checkout",
                status.uncommitted.len()
            ),
        });
    }
    if !status.unpushed.is_empty() {
        return Ok(MainRefresh::Dirty {
            reason: format!(
                "{} unpushed commit(s) in the main checkout",
                status.unpushed.len()
            ),
        });
    }
    let head = status.head.clone().unwrap_or_default();
    let target = run(path, &["rev-parse", &origin]).await?;
    if head == target {
        return Ok(MainRefresh::UpToDate);
    }
    // Still on the seed of an empty clone, and the remote's history began elsewhere (a README
    // made on the forge): unrelated, so not a fast-forward, but nothing is lost.
    let on_seed = run(path, &["rev-parse", "--verify", "--quiet", SEED_REF])
        .await
        .is_ok_and(|seed| seed == head);
    match status.branch.as_deref() {
        Some(b) if b == default_branch && on_seed => {
            run(path, &["reset", "--keep", &origin]).await?;
            Ok(MainRefresh::Updated)
        }
        Some(b) if b == default_branch => match run(path, &["merge", "--ff-only", &origin]).await {
            Ok(_) => Ok(MainRefresh::Updated),
            Err(e) => Ok(MainRefresh::Skipped {
                reason: format!("cannot fast-forward: {e}"),
            }),
        },
        Some(b) => Ok(MainRefresh::Skipped {
            reason: format!("the main checkout is on branch {b}, not {default_branch}"),
        }),
        None => {
            run(path, &["switch", "--detach", &origin]).await?;
            Ok(MainRefresh::Updated)
        }
    }
}
