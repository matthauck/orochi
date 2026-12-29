//! Turn snapshots: full working-tree commits stored under `refs/orochi/<task>/<N>`.
//!
//! Never touches the real index, the checked-out branch, or the stash.

use crate::cmd::{run, run_bytes, run_env, succeeds};
use crate::error::{GitError, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

const IDENT: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "orochi"),
    ("GIT_AUTHOR_EMAIL", "orochi@localhost"),
    ("GIT_COMMITTER_NAME", "orochi"),
    ("GIT_COMMITTER_EMAIL", "orochi@localhost"),
];

static COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub n: u32,
    pub commit: String,
    pub tree: String,
    pub ref_name: String,
}

fn check_task_id(task_id: &str) -> Result<()> {
    if task_id.is_empty()
        || !task_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(GitError::Parse(format!("invalid task id {task_id:?}")));
    }
    Ok(())
}

pub fn snapshot_ref(task_id: &str, n: u32) -> String {
    format!("refs/orochi/{task_id}/{n}")
}

/// Write the slot's full working tree (tracked + untracked, honoring .gitignore) as a tree
/// object using a throwaway index. No ref is updated.
pub async fn snapshot_tree(slot: &Path) -> Result<String> {
    let gitdir = run(slot, &["rev-parse", "--absolute-git-dir"]).await?;
    let gitdir = Path::new(&gitdir);
    let tmp = gitdir.join(format!(
        "orochi-snap-index-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    // Seed from the real index so git can reuse its stat cache (fast); it is only a copy.
    let real = gitdir.join("index");
    if real.exists() {
        std::fs::copy(&real, &tmp)?;
    }
    let tmp_s = tmp.to_string_lossy().into_owned();
    let envs = [("GIT_INDEX_FILE", tmp_s.as_str())];
    let res = async {
        run_env(slot, &["add", "-A"], &envs).await?;
        run_env(slot, &["write-tree"], &envs).await
    }
    .await;
    let _ = std::fs::remove_file(&tmp);
    let _ = std::fs::remove_file(format!("{tmp_s}.lock"));
    res
}

/// Tree id of a commit-ish.
pub async fn tree_of(dir: &Path, commit: &str) -> Result<String> {
    run(
        dir,
        &["rev-parse", "--verify", &format!("{commit}^{{tree}}")],
    )
    .await
}

/// Record the slot's working tree as turn `n` with the given parent (previous snapshot or base).
pub async fn snapshot(slot: &Path, task_id: &str, n: u32, parent: &str) -> Result<Snapshot> {
    check_task_id(task_id)?;
    let tree = snapshot_tree(slot).await?;
    commit_snapshot(slot, task_id, n, parent, tree).await
}

/// Like [`snapshot`], but returns `None` (and writes no ref) if the tree equals the parent's.
pub async fn snapshot_if_changed(
    slot: &Path,
    task_id: &str,
    n: u32,
    parent: &str,
) -> Result<Option<Snapshot>> {
    check_task_id(task_id)?;
    let tree = snapshot_tree(slot).await?;
    if tree == tree_of(slot, parent).await? {
        return Ok(None);
    }
    commit_snapshot(slot, task_id, n, parent, tree)
        .await
        .map(Some)
}

async fn commit_snapshot(
    slot: &Path,
    task_id: &str,
    n: u32,
    parent: &str,
    tree: String,
) -> Result<Snapshot> {
    let msg = format!("turn {n}");
    let commit = run_env(
        slot,
        &[
            "-c",
            "commit.gpgsign=false",
            "commit-tree",
            &tree,
            "-p",
            parent,
            "-m",
            &msg,
        ],
        &IDENT,
    )
    .await?;
    let ref_name = snapshot_ref(task_id, n);
    run(slot, &["update-ref", &ref_name, &commit]).await?;
    Ok(Snapshot {
        n,
        commit,
        tree,
        ref_name,
    })
}

/// Make the slot's files match the tree of `commit` (a snapshot): files in it are written,
/// tracked and untracked files that are not in it are removed. Ignored files (build output)
/// are left alone, and so are HEAD and the branch; the index ends up equal to HEAD, so the
/// restored state shows as uncommitted changes against it.
pub async fn restore_tree(slot: &Path, commit: &str) -> Result<()> {
    let tree = tree_of(slot, commit).await?;
    // Index := tree, files updated to match (overwriting untracked ones in the way).
    run(slot, &["read-tree", "--reset", "-u", &tree]).await?;
    // Untracked (not ignored) files the tree does not have.
    run(slot, &["clean", "-fdq"]).await?;
    run(slot, &["reset", "-q"]).await?;
    Ok(())
}

/// All snapshots for a task, ascending by `n`. `repo` may be a slot or the bare repo.
pub async fn list_snapshots(repo: &Path, task_id: &str) -> Result<Vec<Snapshot>> {
    check_task_id(task_id)?;
    let prefix = format!("refs/orochi/{task_id}/");
    let out = run(
        repo,
        &[
            "for-each-ref",
            "--format=%(objectname) %(tree) %(refname)",
            &prefix,
        ],
    )
    .await?;
    let mut v: Vec<Snapshot> = out
        .lines()
        .filter_map(|l| {
            let mut it = l.splitn(3, ' ');
            let (commit, tree, name) = (it.next()?, it.next()?, it.next()?);
            let n = name.strip_prefix(&prefix)?.parse().ok()?;
            Some(Snapshot {
                n,
                commit: commit.into(),
                tree: tree.into(),
                ref_name: name.into(),
            })
        })
        .collect();
    v.sort_by_key(|s| s.n);
    Ok(v)
}

/// Delete all snapshot refs for a task; returns how many were removed.
pub async fn prune_snapshots(repo: &Path, task_id: &str) -> Result<usize> {
    let snaps = list_snapshots(repo, task_id).await?;
    if snaps.is_empty() {
        return Ok(0);
    }
    let mut input = String::new();
    for s in &snaps {
        input.push_str(&format!("delete {}\n", s.ref_name));
    }
    // `update-ref --stdin` reads from stdin; feed it via a tiny child process.
    use tokio::io::AsyncWriteExt;
    let mut child = crate::cmd::command(repo, &["update-ref", "--stdin"])?
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    if let Some(mut si) = child.stdin.take() {
        si.write_all(input.as_bytes()).await?;
    }
    let out = child.wait_with_output().await?;
    if !out.status.success() {
        return Err(GitError::Command {
            args: "update-ref --stdin".into(),
            code: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
        });
    }
    Ok(snaps.len())
}

/// Largest file [`show_file`] reads.
pub const SHOW_FILE_MAX: u64 = 16 * 1024 * 1024;

/// Contents of `path` at `commit` (`git show <commit>:<path>`, lossy UTF-8).
/// `Ok(None)` when the commit exists but has no such file; [`GitError::TooLarge`] for one over
/// [`SHOW_FILE_MAX`] bytes; `Err` for any other git failure.
pub async fn show_file(dir: &Path, commit: &str, path: &str) -> Result<Option<String>> {
    let object = format!("{commit}:{path}");
    // A missing file fails here too; `git show` below then tells it from a bad commit.
    if let Ok(size) = run(dir, &["cat-file", "-s", &object]).await {
        let size: u64 = size
            .parse()
            .map_err(|_| GitError::Parse(format!("size of {path}: {size:?}")))?;
        if size > SHOW_FILE_MAX {
            return Err(GitError::TooLarge {
                path: path.to_string(),
                size,
                limit: SHOW_FILE_MAX,
            });
        }
    }
    match run_bytes(dir, &["show", &object], &[]).await {
        Ok(b) => Ok(Some(String::from_utf8_lossy(&b).into_owned())),
        Err(e @ crate::error::GitError::Command { .. }) => {
            if succeeds(
                dir,
                &[
                    "rev-parse",
                    "--verify",
                    "-q",
                    &format!("{commit}^{{commit}}"),
                ],
            )
            .await?
            {
                Ok(None)
            } else {
                Err(e)
            }
        }
        Err(e) => Err(e),
    }
}
