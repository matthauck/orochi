use orochi_git::*;
use std::path::{Path, PathBuf};
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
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
}

fn make_remote(base: &Path) -> PathBuf {
    let remote = base.join("origin").join("proj");
    std::fs::create_dir_all(&remote).unwrap();
    git(&remote, &["init", "-q", "-b", "main"]);
    std::fs::write(remote.join("README.md"), "# proj\n").unwrap();
    git(&remote, &["add", "-A"]);
    git(&remote, &["commit", "-q", "-m", "init"]);
    remote
}

#[tokio::test]
async fn add_repo_reports_progress_in_order() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = make_remote(tmp.path());
    let root = tmp.path().join("repos");
    let seen = std::sync::Mutex::new(Vec::new());
    let repo = add_repo_with_progress(remote.to_str().unwrap(), &root, 2, |p| {
        seen.lock().unwrap().push(p);
    })
    .await
    .unwrap();
    assert_eq!(repo.slots.len(), 2);
    assert!(is_complete_layout(&repo.root_path));
    let seen = seen.into_inner().unwrap();
    let steps: Vec<CloneStep> = seen.iter().map(|p| p.step).collect();
    let mut sorted = steps.clone();
    sorted.sort_by_key(|s| *s as u8);
    assert_eq!(steps, sorted, "steps out of order: {seen:?}");
    assert_eq!(steps.first(), Some(&CloneStep::Clone));
    assert!(steps.contains(&CloneStep::Fetch));
    let wt: Vec<_> = seen
        .iter()
        .filter(|p| p.step == CloneStep::Worktrees)
        .collect();
    assert_eq!(wt.len(), 2);
    assert_eq!(wt[0].message.as_deref(), Some("worktree 00"));
    assert_eq!(wt[1].message.as_deref(), Some("worktree 01"));
    assert_eq!(wt[1].percent, Some(50));

    // a bad remote fails and leaves nothing behind
    let bad = tmp.path().join("nope").join("missing");
    let err = add_repo_with_progress(bad.to_str().unwrap(), &root, 2, |_| {}).await;
    assert!(err.is_err());
    assert!(!root.join("local/nope/missing").exists());
}
