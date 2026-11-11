use orochi_git::live_base;
use std::path::Path;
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

fn commit(dir: &Path, file: &str) -> String {
    std::fs::write(dir.join(file), file).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", file]);
    git(dir, &["rev-parse", "HEAD"])
}

#[tokio::test]
async fn live_base_follows_head() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    git(d, &["init", "-q", "-b", "main"]);
    let c0 = commit(d, "a");
    git(d, &["update-ref", "refs/remotes/origin/main", &c0]);
    git(d, &["switch", "-q", "-c", "feat"]);
    commit(d, "own");
    assert_eq!(live_base(d, "main").await.unwrap(), c0);

    // main advances; merging it into feat moves the base
    git(d, &["switch", "-q", "main"]);
    let c1 = commit(d, "m1");
    git(d, &["update-ref", "refs/remotes/origin/main", &c1]);
    git(d, &["switch", "-q", "feat"]);
    git(d, &["merge", "-q", "--no-edit", "origin/main"]);
    assert_eq!(live_base(d, "main").await.unwrap(), c1);

    // a branch on older main reports the older base
    git(d, &["switch", "-q", "-c", "old", &c0]);
    commit(d, "x");
    assert_eq!(live_base(d, "main").await.unwrap(), c0);
}

#[tokio::test]
async fn live_base_prefers_newer_local_main_and_handles_missing_refs() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    git(d, &["init", "-q", "-b", "main"]);
    let c0 = commit(d, "a");
    git(d, &["update-ref", "refs/remotes/origin/main", &c0]);
    let c1 = commit(d, "m1"); // local main ahead of origin/main
    git(d, &["switch", "-q", "-c", "feat"]);
    commit(d, "own");
    assert_eq!(live_base(d, "main").await.unwrap(), c1);

    // origin ref missing -> local main
    git(d, &["update-ref", "-d", "refs/remotes/origin/main"]);
    assert_eq!(live_base(d, "main").await.unwrap(), c1);

    // unrelated history -> error
    git(d, &["switch", "-q", "--orphan", "orphan"]);
    commit(d, "o");
    assert!(live_base(d, "main").await.is_err());
}
