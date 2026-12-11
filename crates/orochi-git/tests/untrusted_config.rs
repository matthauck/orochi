//! The daemon's git must not run commands named by repo-local config an agent can write
//! (`core.fsmonitor`, hooks), nor follow a slot's `.git` file to a gitdir the agent made.

use orochi_git::*;
use std::path::{Path, PathBuf};
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

async fn clone(tmp: &Path) -> RepoInfo {
    let remote = tmp.join("origin").join("proj");
    std::fs::create_dir_all(&remote).unwrap();
    git(&remote, &["init", "-q", "-b", "main"]);
    std::fs::write(remote.join("README.md"), "# proj\n").unwrap();
    git(&remote, &["add", "-A"]);
    git(&remote, &["commit", "-q", "-m", "init"]);
    add_repo(&remote.display().to_string(), &tmp.join("src"), 1)
        .await
        .unwrap()
}

fn cp_r(from: &Path, to: &Path) {
    assert!(Command::new("cp")
        .arg("-R")
        .arg(from)
        .arg(to)
        .status()
        .unwrap()
        .success());
}

/// `touch <marker>` as a shell snippet git can run as an fsmonitor or hook.
fn touch(marker: &Path) -> String {
    format!("touch '{}'; echo", marker.display())
}

#[tokio::test]
async fn fsmonitor_in_the_bare_config_does_not_run() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = clone(tmp.path()).await;
    let slot = repo.slots[0].path.clone();
    let marker = tmp.path().join("fsmonitor-ran");
    git(
        &repo.bare_path,
        &["config", "core.fsmonitor", &touch(&marker)],
    );
    std::fs::write(slot.join("x.txt"), "x").unwrap();
    snapshot_tree(&slot).await.unwrap();
    slot_status(&slot).await.unwrap();
    assert!(!marker.exists(), "core.fsmonitor ran");
}

#[tokio::test]
async fn repo_hooks_do_not_run() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = clone(tmp.path()).await;
    let slot = repo.slots[0].path.clone();
    let marker = tmp.path().join("hook-ran");
    let hooks = repo.bare_path.join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("post-checkout");
    std::fs::write(&hook, format!("#!/bin/sh\n{}\n", touch(&marker))).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    prepare_slot(
        &slot,
        "feature",
        &repo.default_branch,
        &repo.config,
        Checkout::Own,
    )
    .await
    .unwrap();
    assert!(!marker.exists(), "post-checkout hook ran");
}

/// The slot's `.git` file rewritten to a gitdir inside the slot whose config sets an fsmonitor:
/// git is pinned to the registered admin dir, so the redirect is ignored.
#[tokio::test]
async fn a_redirected_dotgit_file_is_ignored() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = clone(tmp.path()).await;
    let slot = repo.slots[0].path.clone();
    let marker = tmp.path().join("redirect-ran");
    let gitdir = PathBuf::from(
        std::fs::read_to_string(slot.join(".git"))
            .unwrap()
            .trim()
            .strip_prefix("gitdir: ")
            .unwrap(),
    );
    cp_r(&gitdir, &slot.join(".evil"));
    cp_r(&repo.bare_path, &slot.join(".evilcommon"));
    std::fs::write(slot.join(".evil/commondir"), "../.evilcommon\n").unwrap();
    std::fs::write(
        slot.join(".evil/gitdir"),
        format!("{}\n", slot.join(".git").display()),
    )
    .unwrap();
    let cfg = slot.join(".evilcommon/config");
    let mut c = std::fs::read_to_string(&cfg).unwrap();
    c.push_str(&format!("[core]\n\tfsmonitor = {}\n", touch(&marker)));
    std::fs::write(&cfg, c).unwrap();
    std::fs::write(
        slot.join(".git"),
        format!("gitdir: {}\n", slot.join(".evil").display()),
    )
    .unwrap();
    // Plain git follows the redirect (the attack works without orochi's pinning)...
    assert!(Command::new("git")
        .current_dir(&slot)
        .args(["status", "--porcelain"])
        .output()
        .unwrap()
        .status
        .success());
    assert!(
        marker.exists(),
        "precondition: plain git runs the fsmonitor"
    );
    std::fs::remove_file(&marker).unwrap();
    // ...orochi's does not: it uses `.bare/worktrees/<name>`, so it sees the planted dirs as
    // untracked files and runs nothing.
    let tree = snapshot_tree(&slot).await.unwrap();
    let st = slot_status(&slot).await.unwrap();
    assert!(!marker.exists(), "the redirected gitdir's fsmonitor ran");
    assert!(!st.is_clean());
    let listed = git(&repo.bare_path, &["ls-tree", "--name-only", &tree]);
    assert!(listed.lines().any(|l| l == ".evil"), "{listed}");
}

#[tokio::test]
async fn an_unregistered_slot_dir_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = clone(tmp.path()).await;
    let fake = repo.wt_dir().join("zz");
    std::fs::create_dir_all(&fake).unwrap();
    git(&fake, &["init", "-q"]);
    let err = slot_status(&fake).await.unwrap_err();
    assert!(matches!(err, GitError::Layout(_)), "{err}");
    assert!(!is_worktree_root(&fake).await);
}
