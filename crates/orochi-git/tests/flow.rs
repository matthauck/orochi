use orochi_git::*;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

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

fn write(p: &Path, s: &str) {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(p, s).unwrap();
}

fn make_remote(base: &Path) -> PathBuf {
    let remote = base.join("origin").join("proj");
    std::fs::create_dir_all(&remote).unwrap();
    git(&remote, &["init", "-q", "-b", "main"]);
    write(&remote.join("README.md"), "# proj\nline two\nline three\n");
    write(&remote.join("src/lib.rs"), "fn a() {}\nfn b() {}\n");
    write(
        &remote.join("old.txt"),
        "this file will be renamed\nwith some content\nto keep similarity\n",
    );
    write(&remote.join(".gitignore"), "target\n");
    git(&remote, &["add", "-A"]);
    git(&remote, &["commit", "-q", "-m", "init"]);
    remote
}

fn file<'a>(d: &'a Diff, path: &str) -> &'a FileDiff {
    d.files.iter().find(|f| f.path == path).unwrap_or_else(|| {
        panic!(
            "{path} not in diff: {:?}",
            d.files.iter().map(|f| &f.path).collect::<Vec<_>>()
        )
    })
}

#[tokio::test]
async fn full_flow() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = make_remote(tmp.path());
    let remote_head = git(&remote, &["rev-parse", "HEAD"]);
    let root = tmp.path().join("repos");

    // add_repo
    let repo = add_repo(remote.to_str().unwrap(), &root, 2).await.unwrap();
    assert_eq!(repo.default_branch, "main");
    assert_eq!(repo.host, "local");
    assert_eq!(repo.owner, "origin");
    assert_eq!(repo.name, "proj");
    assert!(repo.bare_path.is_dir());
    assert_eq!(
        std::fs::read_to_string(repo.root_path.join(".git"))
            .unwrap()
            .trim(),
        "gitdir: ./.bare"
    );
    assert!(repo.root_path.join(".orochi/repo.toml").is_file());
    assert_eq!(repo.slots.len(), 2);
    assert_eq!(repo.slots[0].name, "00");
    assert!(repo.slots[1].path.join("README.md").is_file());
    assert_eq!(
        git(&repo.bare_path, &["config", "remote.origin.fetch"]),
        REFSPEC
    );
    assert!(add_repo(remote.to_str().unwrap(), &root, 2).await.is_err());

    // discover adopts it, ensure_pool grows it
    let found = discover(&root).await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].slots.len(), 2);
    assert_eq!(found[0].default_branch, "main");
    let slots = ensure_pool(&found[0], 3).await.unwrap();
    assert_eq!(slots.len(), 3);

    // prepare slot (with setup hook writing into an ignored dir)
    let mut cfg = repo.config.clone();
    cfg.hooks.setup = Some("mkdir -p target && touch target/setup-ran".into());
    let slot = repo.slot_path("00");
    let branch = branch_name("matt", "Fix the flaky test");
    assert_eq!(branch, "matt/fix-the-flaky-test");
    let prep = prepare_slot(&slot, &branch, "main", &cfg, Checkout::Own)
        .await
        .unwrap();
    assert!(prep.created);
    assert_eq!(prep.base_commit, remote_head);
    assert!(slot.join("target/setup-ran").exists());
    assert_eq!(git(&slot, &["rev-parse", "--abbrev-ref", "HEAD"]), branch);

    // turn 1
    write(
        &slot.join("README.md"),
        "# proj\nline two changed\nline three\nline four\n",
    );
    write(&slot.join("src/new.rs"), "pub fn n() {}\n");
    write(&slot.join("target/junk"), "ignored");
    let head_before = git(&slot, &["rev-parse", "HEAD"]);
    let index_before = std::fs::read(slot_git_dir(&slot).join("index")).unwrap();
    let status_before = git(&slot, &["status", "--porcelain"]);
    let s1 = snapshot(&slot, "task1", 1, &prep.base_commit)
        .await
        .unwrap();
    assert_eq!(s1.ref_name, "refs/orochi/task1/1");
    assert_eq!(git(&slot, &["rev-parse", &s1.ref_name]), s1.commit);
    assert_eq!(
        git(&slot, &["rev-parse", &format!("{}^", s1.commit)]),
        prep.base_commit
    );
    // real state untouched
    assert_eq!(git(&slot, &["rev-parse", "HEAD"]), head_before);
    assert_eq!(git(&slot, &["rev-parse", "--abbrev-ref", "HEAD"]), branch);
    assert_eq!(
        std::fs::read(slot_git_dir(&slot).join("index")).unwrap(),
        index_before
    );
    assert_eq!(git(&slot, &["status", "--porcelain"]), status_before);
    assert_eq!(git(&slot, &["stash", "list"]), "");
    assert!(std::fs::read_dir(slot_git_dir(&slot)).unwrap().all(|e| !e
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with("orochi-snap")));

    // unchanged tree -> no new snapshot
    assert!(snapshot_if_changed(&slot, "task1", 2, &s1.commit)
        .await
        .unwrap()
        .is_none());

    // turn 2: edit, delete, rename
    write(
        &slot.join("src/lib.rs"),
        "fn a() {}\nfn b() { 1; }\nfn c() {}\n",
    );
    std::fs::rename(slot.join("old.txt"), slot.join("renamed.txt")).unwrap();
    let s2 = snapshot(&slot, "task1", 2, &s1.commit).await.unwrap();

    let snaps = list_snapshots(&slot, "task1").await.unwrap();
    assert_eq!(snaps.iter().map(|s| s.n).collect::<Vec<_>>(), vec![1, 2]);
    assert_eq!(snaps[1].commit, s2.commit);

    // base..turn1
    let base = DiffSide::commit(prep.base_commit.clone());
    let d = diff(&slot, &base, &DiffSide::commit(s1.commit.clone()))
        .await
        .unwrap();
    assert_eq!(d.from_commit, prep.base_commit);
    assert_eq!(d.to_commit.as_deref(), Some(s1.commit.as_str()));
    assert_eq!(d.stats.files, 2, "{:?}", d.files);
    let readme = file(&d, "README.md");
    assert_eq!(readme.status, FileStatus::Modified);
    assert_eq!(readme.language.as_deref(), Some("markdown"));
    assert_eq!((readme.additions, readme.deletions), (2, 1));
    let h = &readme.hunks[0];
    assert_eq!((h.old_start, h.new_start), (1, 1));
    let del = h.lines.iter().find(|l| l.kind == LineKind::Del).unwrap();
    assert_eq!(
        (del.old, del.new, del.text.as_str()),
        (Some(2), None, "line two")
    );
    let adds: Vec<_> = h.lines.iter().filter(|l| l.kind == LineKind::Add).collect();
    assert_eq!((adds[0].old, adds[0].new), (None, Some(2)));
    assert_eq!(adds[1].text, "line four");
    let new = file(&d, "src/new.rs");
    assert_eq!(new.status, FileStatus::Added);
    assert_eq!(new.language.as_deref(), Some("rust"));
    assert!(d.files.iter().all(|f| !f.path.starts_with("target")));

    // turn1..turn2: modified, renamed
    let d = diff(
        &slot,
        &DiffSide::commit(s1.commit.clone()),
        &DiffSide::commit(s2.commit.clone()),
    )
    .await
    .unwrap();
    assert_eq!(file(&d, "src/lib.rs").status, FileStatus::Modified);
    let r = file(&d, "renamed.txt");
    assert_eq!(r.status, FileStatus::Renamed);
    assert_eq!(r.old_path.as_deref(), Some("old.txt"));
    assert_eq!(d.stats.files, 2);

    // base..live with an untracked file + binary
    write(&slot.join("live.txt"), "hello\n");
    std::fs::write(slot.join("blob.bin"), [0u8, 159, 146, 150, 0, 1, 2]).unwrap();
    let d = diff(&slot, &base, &DiffSide::Live).await.unwrap();
    assert!(d.to_commit.is_none());
    assert_eq!(file(&d, "live.txt").status, FileStatus::Added);
    let bin = file(&d, "blob.bin");
    assert!(bin.binary && bin.hunks.is_empty());
    assert!(d.files.iter().any(|f| f.path == "renamed.txt"));
    let json = serde_json::to_value(&d).unwrap();
    assert!(json["files"][0]["hunks"].is_array());
    assert_eq!(json["stats"]["files"], d.files.len());
    // live vs live-equal snapshot has no changes
    let s3 = snapshot(&slot, "task1", 3, &s2.commit).await.unwrap();
    let d = diff(&slot, &DiffSide::commit(s3.commit), &DiffSide::Live)
        .await
        .unwrap();
    assert!(d.files.is_empty());

    // release: dirty -> needs confirmation, nothing changed
    let out = release_slot(&slot, "main", &cfg, false).await.unwrap();
    match out {
        ReleaseOutcome::NeedsConfirmation { status } => {
            assert!(!status.uncommitted.is_empty());
            assert!(status.unpushed.is_empty());
        }
        other => panic!("{other:?}"),
    }
    assert!(slot.join("live.txt").exists());

    // commit locally -> unpushed shows up once the tree is clean
    git(&slot, &["add", "-A"]);
    git(&slot, &["commit", "-q", "-m", "wip"]);
    match release_slot(&slot, "main", &cfg, false).await.unwrap() {
        ReleaseOutcome::NeedsConfirmation { status } => {
            assert!(status.uncommitted.is_empty());
            assert_eq!(status.unpushed.len(), 1);
        }
        other => panic!("{other:?}"),
    }

    // forced release resets everything; branch survives in the bare repo
    assert_eq!(
        release_slot(&slot, "main", &cfg, true).await.unwrap(),
        ReleaseOutcome::Released
    );
    assert_eq!(git(&slot, &["status", "--porcelain"]), "");
    assert_eq!(git(&slot, &["rev-parse", "--abbrev-ref", "HEAD"]), "HEAD");
    assert!(!slot.join("live.txt").exists());
    assert!(slot.join("target/setup-ran").exists(), "excluded dir kept");
    assert!(!slot.join("src/new.rs").exists());
    git(
        &repo.bare_path,
        &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
    );

    // reopened task: switch to the existing branch in another slot, base unchanged
    let slot1 = repo.slot_path("01");
    let again = prepare_slot(&slot1, &branch, "main", &repo.config, Checkout::Own)
        .await
        .unwrap();
    assert!(!again.created);
    assert_eq!(again.base_commit, remote_head);
    assert!(slot1.join("live.txt").exists());

    // prune
    assert_eq!(prune_snapshots(&slot, "task1").await.unwrap(), 3);
    assert!(list_snapshots(&slot, "task1").await.unwrap().is_empty());
}

fn slot_git_dir(slot: &Path) -> PathBuf {
    PathBuf::from(git(slot, &["rev-parse", "--absolute-git-dir"]))
}

#[tokio::test]
async fn clean_release_without_force_and_watcher() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = make_remote(tmp.path());
    let root = tmp.path().join("repos");
    let repo = add_repo(&format!("file://{}", remote.display()), &root, 1)
        .await
        .unwrap();
    let slot = repo.slot_path("00");
    prepare_slot(&slot, "me/x", "main", &repo.config, Checkout::Own)
        .await
        .unwrap();
    assert_eq!(
        release_slot(&slot, "main", &repo.config, false)
            .await
            .unwrap(),
        ReleaseOutcome::Released
    );

    let mut w = watch_slot(&slot, &["target".into()], Duration::from_millis(100)).unwrap();
    std::fs::create_dir_all(slot.join("target")).unwrap();
    write(&slot.join("target/x"), "ignored");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(300), w.changed())
            .await
            .is_err(),
        "excluded dir must not tick"
    );
    write(&slot.join("src/touched.rs"), "x");
    write(&slot.join("src/touched.rs"), "xy");
    assert!(tokio::time::timeout(Duration::from_secs(5), w.changed())
        .await
        .unwrap()
        .is_some());
}

/// Directories made after the watch starts are watched too (Linux adds a watch per
/// directory); symlink cycles and excluded `node_modules` are not walked.
#[cfg(unix)]
#[tokio::test]
async fn watcher_follows_new_dirs_not_symlinks() {
    let tmp = tempfile::tempdir().unwrap();
    let slot = tmp.path().join("slot");
    std::fs::create_dir_all(slot.join("node_modules/.pnpm/a/node_modules")).unwrap();
    // pnpm-style links pointing back up the tree.
    std::os::unix::fs::symlink(&slot, slot.join("node_modules/.pnpm/a/node_modules/up")).unwrap();
    std::os::unix::fs::symlink(&slot, slot.join("loop")).unwrap();

    let mut w = watch_slot(&slot, &["node_modules".into()], Duration::from_millis(100)).unwrap();
    std::fs::create_dir_all(slot.join("new/deeper")).unwrap();
    // Let the creation tick settle, then change a file only the new directory's watch sees.
    assert!(tokio::time::timeout(Duration::from_secs(5), w.changed())
        .await
        .unwrap()
        .is_some());
    tokio::time::sleep(Duration::from_millis(300)).await;
    while tokio::time::timeout(Duration::from_millis(300), w.changed())
        .await
        .is_ok()
    {}
    write(&slot.join("new/deeper/f.rs"), "x");
    assert!(
        tokio::time::timeout(Duration::from_secs(5), w.changed())
            .await
            .unwrap()
            .is_some(),
        "a file in a directory made after the watch started must tick"
    );
}

/// Work that landed on the default branch under other commits (squash-merged, rebased,
/// cherry-picked) and whose branch is gone is not unpushed; work that did not land still is.
#[tokio::test]
async fn landed_commits_are_not_unpushed() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = make_remote(tmp.path());
    let root = tmp.path().join("repos");
    let repo = add_repo(remote.to_str().unwrap(), &root, 1).await.unwrap();
    let slot = &repo.slots[0].path;
    prepare_slot(slot, "t/work", "main", &repo.config, Checkout::Own)
        .await
        .unwrap();
    write(&slot.join("a.txt"), "a\n");
    git(slot, &["add", "-A"]);
    git(slot, &["commit", "-q", "-m", "add a"]);
    write(&slot.join("b.txt"), "b\n");
    git(slot, &["add", "-A"]);
    git(slot, &["commit", "-q", "-m", "add b"]);
    assert_eq!(slot_status(slot).await.unwrap().unpushed.len(), 2);

    // Upstream moves on, then cherry-picks only "add a" (a new commit with the same patch).
    write(&remote.join("other.txt"), "upstream\n");
    git(&remote, &["add", "-A"]);
    git(&remote, &["commit", "-q", "-m", "unrelated"]);
    write(&remote.join("a.txt"), "a\n");
    git(&remote, &["add", "-A"]);
    git(&remote, &["commit", "-q", "-m", "add a (picked)"]);
    fetch(slot).await.unwrap();
    let st = slot_status(slot).await.unwrap();
    assert_eq!(st.unpushed.len(), 1, "{:?}", st.unpushed);
    assert!(st.unpushed[0].ends_with("add b"));

    // Then the rest lands as one squashed commit: nothing is at risk any more.
    write(&remote.join("b.txt"), "b\n");
    git(&remote, &["add", "-A"]);
    git(&remote, &["commit", "-q", "-m", "squash of b"]);
    fetch(slot).await.unwrap();
    let st = slot_status(slot).await.unwrap();
    assert!(st.unpushed.is_empty(), "{:?}", st.unpushed);

    // A later local commit is unpushed (and only it: the landed ones match upstream patches).
    write(&slot.join("c.txt"), "c\n");
    git(slot, &["add", "-A"]);
    git(slot, &["commit", "-q", "-m", "add c"]);
    let st = slot_status(slot).await.unwrap();
    assert_eq!(st.unpushed.len(), 1, "{:?}", st.unpushed);
    assert!(st.unpushed[0].ends_with("add c"));
}

#[tokio::test]
async fn prepare_slot_for_pr_checks_out_pull_head() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = make_remote(tmp.path());
    // A "pull request": a commit on a side branch exposed as refs/pull/7/head.
    git(&remote, &["switch", "-q", "-c", "feature"]);
    write(&remote.join("src/new.rs"), "fn pr() {}\n");
    git(&remote, &["add", "-A"]);
    git(&remote, &["commit", "-q", "-m", "pr change"]);
    let pr_sha = git(&remote, &["rev-parse", "HEAD"]);
    git(&remote, &["update-ref", "refs/pull/7/head", &pr_sha]);
    git(&remote, &["switch", "-q", "main"]);
    git(&remote, &["branch", "-q", "-D", "feature"]);

    let root = tmp.path().join("repos");
    let repo = add_repo(remote.to_str().unwrap(), &root, 1).await.unwrap();
    let slot = &repo.slots[0].path;
    let r = prepare_slot_for_pr(slot, "review/pr-7", 7, "main", &repo.config, Checkout::Own)
        .await
        .unwrap();
    assert_eq!(r.branch, "review/pr-7");
    assert!(r.created);
    assert_eq!(git(slot, &["rev-parse", "HEAD"]), pr_sha);
    assert!(slot.join("src/new.rs").is_file());
    assert_eq!(
        r.base_commit,
        git(&remote, &["rev-parse", "main"]),
        "base is the merge-base with the default branch"
    );
    assert_eq!(
        git(slot, &["rev-parse", &pr_head_ref(7)]),
        pr_sha,
        "fetched into refs/orochi/pr/7"
    );
    // The PR's commits are someone's pushes, though its branch is gone from the remote: nothing
    // is unpushed, and the branch may be deleted once it is not checked out.
    let st = slot_status(slot).await.unwrap();
    assert!(st.unpushed.is_empty(), "{:?}", st.unpushed);
    write(&slot.join("src/mine.rs"), "fn mine() {}\n");
    git(slot, &["add", "-A"]);
    git(slot, &["commit", "-q", "-m", "my change"]);
    let st = slot_status(slot).await.unwrap();
    assert_eq!(
        st.unpushed.len(),
        1,
        "only my own commit: {:?}",
        st.unpushed
    );
    assert!(st.unpushed[0].ends_with("my change"));
    git(slot, &["reset", "-q", "--hard", &pr_sha]);
    git(slot, &["switch", "-q", "--detach"]);
    assert!(matches!(
        assess_branch(slot, "review/pr-7", "main").await.unwrap(),
        BranchDisposition::Deletable { .. }
    ));
    // A missing PR ref is an error, not silently the default branch.
    assert!(
        prepare_slot_for_pr(slot, "review/pr-8", 8, "main", &repo.config, Checkout::Own)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn untrusted_pr_slot_runs_no_repo_hooks() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = make_remote(tmp.path());
    git(&remote, &["switch", "-q", "-c", "feature"]);
    write(&remote.join("src/new.rs"), "fn pr() {}\n");
    git(&remote, &["add", "-A"]);
    git(&remote, &["commit", "-q", "-m", "pr change"]);
    let pr_sha = git(&remote, &["rev-parse", "HEAD"]);
    git(&remote, &["update-ref", "refs/pull/7/head", &pr_sha]);
    git(&remote, &["switch", "-q", "main"]);

    let root = tmp.path().join("repos");
    let repo = add_repo(remote.to_str().unwrap(), &root, 1).await.unwrap();
    let slot = &repo.slots[0].path;
    let marks = tmp.path().join("marks");
    std::fs::create_dir_all(&marks).unwrap();
    let mut cfg = repo.config.clone();
    cfg.hooks.setup = Some(format!("touch {}/setup", marks.display()));
    cfg.hooks.teardown = Some(format!("touch {}/teardown", marks.display()));

    assert!(!is_untrusted_checkout(slot).await);
    prepare_slot_for_pr(slot, "review/pr-7", 7, "main", &cfg, Checkout::Untrusted)
        .await
        .unwrap();
    assert_eq!(git(slot, &["rev-parse", "HEAD"]), pr_sha);
    assert!(!marks.join("setup").exists(), "no setup hook on a PR head");
    assert!(is_untrusted_checkout(slot).await);
    assert!(
        is_untrusted_checkout(&slot.join("src")).await,
        "from a subdir"
    );
    assert_eq!(
        git(slot, &["status", "--porcelain"]),
        "",
        "marker is outside"
    );

    // New pushes: the slot moves and stays marked.
    write(&remote.join("src/more.rs"), "fn more() {}\n");
    git(&remote, &["add", "-A"]);
    git(&remote, &["commit", "-q", "-m", "next"]);
    let next = git(&remote, &["rev-parse", "HEAD"]);
    git(&remote, &["update-ref", "refs/pull/7/head", &next]);
    refresh_slot_to_pr_head(slot, "review/pr-7", 7, "main")
        .await
        .unwrap();
    assert_eq!(git(slot, &["rev-parse", "HEAD"]), next);
    assert!(is_untrusted_checkout(slot).await);

    // Release: no teardown, and the mark goes with the code.
    let out = release_slot(slot, "main", &cfg, false).await.unwrap();
    assert_eq!(out, ReleaseOutcome::Released);
    assert!(!marks.join("teardown").exists(), "no teardown on a PR head");
    assert!(!is_untrusted_checkout(slot).await);

    // The user's own branch in the same slot gets both hooks again.
    prepare_slot(slot, "me/x", "main", &cfg, Checkout::Own)
        .await
        .unwrap();
    assert!(marks.join("setup").exists());
    release_slot(slot, "main", &cfg, false).await.unwrap();
    assert!(marks.join("teardown").exists());
}

#[tokio::test]
async fn pr_prepare_fetches_only_default_branch_and_pr_head() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = make_remote(tmp.path());
    let root = tmp.path().join("repos");
    let repo = add_repo(remote.to_str().unwrap(), &root, 1).await.unwrap();
    let slot = &repo.slots[0].path;
    // After the clone, origin moves on: main gets a commit, an unrelated branch appears, and a
    // PR branches off the new main.
    write(&remote.join("src/main2.rs"), "fn m() {}\n");
    git(&remote, &["add", "-A"]);
    git(&remote, &["commit", "-q", "-m", "main moves"]);
    let main_sha = git(&remote, &["rev-parse", "HEAD"]);
    git(&remote, &["branch", "unrelated"]);
    git(&remote, &["switch", "-q", "-c", "feature"]);
    write(&remote.join("src/pr.rs"), "fn pr() {}\n");
    git(&remote, &["add", "-A"]);
    git(&remote, &["commit", "-q", "-m", "pr change"]);
    let pr_sha = git(&remote, &["rev-parse", "HEAD"]);
    git(&remote, &["update-ref", "refs/pull/3/head", &pr_sha]);
    git(&remote, &["switch", "-q", "main"]);

    let r = prepare_slot_for_pr(slot, "review/pr-3", 3, "main", &repo.config, Checkout::Own)
        .await
        .unwrap();
    assert_eq!(git(slot, &["rev-parse", "HEAD"]), pr_sha);
    assert_eq!(
        r.base_commit, main_sha,
        "merge base uses the freshly fetched main"
    );
    // The targeted fetch did not pull in other branches.
    let unrelated = std::process::Command::new("git")
        .current_dir(slot)
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            "refs/remotes/origin/unrelated",
        ])
        .output()
        .unwrap();
    assert!(!unrelated.status.success());
}

#[tokio::test]
async fn trash_then_purge_leaves_worktree_list_clean() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = make_remote(tmp.path());
    let root = tmp.path().join("repos");
    let repo = add_repo(remote.to_str().unwrap(), &root, 1).await.unwrap();
    let wt = repo.slots[0].path.parent().unwrap().to_path_buf();
    let slot = add_slot(&repo.bare_path, &wt, "07", "main").await.unwrap();
    let trashed = trash_slot(&wt, &slot).unwrap();
    assert!(!slot.exists(), "name is free at once");
    assert!(trashed.starts_with(wt.join(TRASH_NAME)));
    purge_trash(&repo.bare_path, &trashed).await.unwrap();
    assert!(!trashed.exists());
    let list = git(&repo.bare_path, &["worktree", "list", "--porcelain"]);
    assert!(!list.contains("/07"), "{list}");
    assert!(!list.contains(TRASH_NAME), "{list}");
    // Leftovers are swept.
    let slot = add_slot(&repo.bare_path, &wt, "07", "main").await.unwrap();
    trash_slot(&wt, &slot).unwrap();
    purge_all_trash(&repo.bare_path, &wt).await.unwrap();
    assert_eq!(std::fs::read_dir(wt.join(TRASH_NAME)).unwrap().count(), 0);
    assert!(!git(&repo.bare_path, &["worktree", "list", "--porcelain"]).contains("/07"));
}

#[tokio::test]
async fn a_symlinked_trash_directory_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = make_remote(tmp.path());
    let root = tmp.path().join("repos");
    let repo = add_repo(remote.to_str().unwrap(), &root, 1).await.unwrap();
    let wt = repo.slots[0].path.parent().unwrap().to_path_buf();
    let slot = add_slot(&repo.bare_path, &wt, "07", "main").await.unwrap();
    let elsewhere = tmp.path().join("elsewhere");
    write(&elsewhere.join("keep/file"), "mine\n");
    std::os::unix::fs::symlink(&elsewhere, wt.join(TRASH_NAME)).unwrap();

    assert!(trash_slot(&wt, &slot).is_err());
    assert!(slot.exists());
    assert!(purge_all_trash(&repo.bare_path, &wt).await.is_err());
    let through = wt.join(TRASH_NAME).join("keep");
    assert!(purge_trash(&repo.bare_path, &through).await.is_err());
    assert!(elsewhere.join("keep/file").exists());
}

#[tokio::test]
async fn unchecked_slot_is_populated_once_by_prepare_for_pr() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = make_remote(tmp.path());
    git(&remote, &["switch", "-q", "-c", "feature"]);
    write(&remote.join("src/new.rs"), "fn pr() {}\n");
    git(&remote, &["add", "-A"]);
    git(&remote, &["commit", "-q", "-m", "pr change"]);
    let pr_sha = git(&remote, &["rev-parse", "HEAD"]);
    git(&remote, &["update-ref", "refs/pull/7/head", &pr_sha]);
    git(&remote, &["switch", "-q", "main"]);
    git(&remote, &["branch", "-q", "-D", "feature"]);

    let root = tmp.path().join("repos");
    let repo = add_repo(remote.to_str().unwrap(), &root, 1).await.unwrap();
    let wt = repo.slots[0].path.parent().unwrap().to_path_buf();
    let slot = add_slot_unchecked(&repo.bare_path, &wt, "05", "main")
        .await
        .unwrap();
    assert!(!slot.join("src/lib.rs").exists(), "nothing checked out yet");
    let r = prepare_slot_for_pr(&slot, "review/pr-7", 7, "main", &repo.config, Checkout::Own)
        .await
        .unwrap();
    assert_eq!(r.branch, "review/pr-7");
    assert_eq!(git(&slot, &["rev-parse", "HEAD"]), pr_sha);
    assert!(slot.join("src/lib.rs").is_file());
    assert!(slot.join("src/new.rs").is_file());
    assert_eq!(git(&slot, &["status", "--porcelain"]), "", "clean tree");

    // The same for a plain task branch.
    let slot2 = add_slot_unchecked(&repo.bare_path, &wt, "06", "main")
        .await
        .unwrap();
    prepare_slot(&slot2, "feat/x", "main", &repo.config, Checkout::Own)
        .await
        .unwrap();
    assert!(slot2.join("src/lib.rs").is_file());
    assert_eq!(git(&slot2, &["status", "--porcelain"]), "", "clean tree");
}

#[tokio::test]
async fn branch_cleanup_assessment() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = make_remote(tmp.path());
    let root = tmp.path().join("repos");
    let repo = add_repo(remote.to_str().unwrap(), &root, 1).await.unwrap();
    let bare = &repo.bare_path;
    let main = git(bare, &["rev-parse", "refs/remotes/origin/main"]);

    assert_eq!(
        assess_branch(bare, "nope", "main").await.unwrap(),
        BranchDisposition::Missing
    );
    // branch at origin/main: merged
    git(bare, &["branch", "merged", &main]);
    assert!(matches!(
        assess_branch(bare, "merged", "main").await.unwrap(),
        BranchDisposition::Deletable { reason } if reason.contains("origin/main")
    ));
    // a commit that only exists locally: kept
    let tree = git(bare, &["rev-parse", &format!("{main}^{{tree}}")]);
    let c = git(bare, &["commit-tree", &tree, "-p", &main, "-m", "local"]);
    git(bare, &["branch", "wip", &c]);
    assert!(matches!(
        assess_branch(bare, "wip", "main").await.unwrap(),
        BranchDisposition::Keep { reason } if reason.contains("unpushed")
    ));
    // once origin/wip has it: deletable
    git(bare, &["update-ref", "refs/remotes/origin/wip", &c]);
    assert!(matches!(
        assess_branch(bare, "wip", "main").await.unwrap(),
        BranchDisposition::Deletable { reason } if reason.contains("pushed")
    ));
    delete_branch(bare, "wip").await.unwrap();
    assert_eq!(
        assess_branch(bare, "wip", "main").await.unwrap(),
        BranchDisposition::Missing
    );
    // default branch and checked-out branches are kept
    assert!(matches!(
        assess_branch(bare, "main", "main").await.unwrap(),
        BranchDisposition::Keep { .. }
    ));
    let slot = &repo.slots[0].path;
    git(slot, &["switch", "-C", "busy", &main]);
    assert!(matches!(
        assess_branch(bare, "busy", "main").await.unwrap(),
        BranchDisposition::Keep { reason } if reason.contains("worktree")
    ));
    assert!(assess_branch(bare, "--bad", "main").await.is_err());
}

#[tokio::test]
async fn merge_state_and_stale_branches() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = make_remote(tmp.path());
    git(&remote, &["branch", "feature-a"]);
    git(&remote, &["branch", "feature-b"]);
    let root = tmp.path().join("repos");
    let repo = add_repo(remote.to_str().unwrap(), &root, 1).await.unwrap();
    let bare = &repo.bare_path;
    // The bare clone's copies of every remote branch are gone; origin/* still has them.
    let heads = git(
        bare,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
    );
    assert_eq!(heads, "main");
    assert!(branch_exists(bare, "main").await.unwrap());
    git(
        bare,
        &["rev-parse", "--verify", "refs/remotes/origin/feature-a"],
    );

    let main = git(bare, &["rev-parse", "refs/remotes/origin/main"]);
    let slot = &repo.slots[0].path;
    // `feat` changes a file; origin/main then gets the same change squashed into one commit.
    git(slot, &["switch", "-q", "-c", "feat", &main]);
    write(
        &slot.join("src/lib.rs"),
        "fn a() {}\nfn b() {}\nfn c() {}\n",
    );
    git(slot, &["commit", "-q", "-am", "add c"]);
    git(slot, &["commit", "-q", "--allow-empty", "-m", "empty"]);
    git(slot, &["switch", "-q", "-c", "wip", &main]);
    write(&slot.join("README.md"), "# proj\nchanged\nline three\n");
    git(slot, &["commit", "-q", "-am", "local only"]);
    assert!(matches!(
        branch_merge_state(bare, "wip", "main", None).await.unwrap(),
        MergeState::Protected { reason } if reason.contains("worktree")
    ));
    assert!(matches!(
        branch_merge_state(bare, "wip", "main", Some(slot))
            .await
            .unwrap(),
        MergeState::Unmerged { pushed: false, .. }
    ));
    git(slot, &["switch", "-q", "--detach", &main]);
    let feat_tree = git(bare, &["rev-parse", "feat^{tree}"]);
    let squash = git(
        bare,
        &["commit-tree", &feat_tree, "-p", &main, "-m", "squash"],
    );
    git(bare, &["update-ref", "refs/remotes/origin/main", &squash]);
    git(bare, &["branch", "empty", &main]);
    git(
        bare,
        &["branch", "feature-a", "refs/remotes/origin/feature-a"],
    );

    assert_eq!(
        branch_merge_state(bare, "nope", "main", None)
            .await
            .unwrap(),
        MergeState::Missing
    );
    assert!(matches!(
        branch_merge_state(bare, "main", "main", None)
            .await
            .unwrap(),
        MergeState::Protected { .. }
    ));
    assert!(matches!(
        branch_merge_state(bare, "empty", "main", None).await.unwrap(),
        MergeState::Merged { reason } if reason.contains("merged into origin/main")
    ));
    assert!(matches!(
        branch_merge_state(bare, "feat", "main", None).await.unwrap(),
        MergeState::Merged { reason } if reason.contains("changes are on")
    ));
    assert!(matches!(
        branch_merge_state(bare, "wip", "main", None).await.unwrap(),
        MergeState::Unmerged { pushed: false, reason } if reason.contains("1 unpushed commit,")
    ));
    let wip = git(bare, &["rev-parse", "wip"]);
    git(bare, &["update-ref", "refs/remotes/origin/wip", &wip]);
    assert!(matches!(
        branch_merge_state(bare, "wip", "main", None).await.unwrap(),
        MergeState::Unmerged { pushed: true, reason } if reason.contains("pushed to origin/wip")
    ));
    // `wip` equals origin/wip now, so it counts as a remote copy; move it past it.
    let tree = git(bare, &["rev-parse", "wip^{tree}"]);
    let c = git(bare, &["commit-tree", &tree, "-p", &wip, "-m", "more"]);
    git(bare, &["update-ref", "refs/heads/wip", &c]);

    let names = |s: &[StaleBranch]| {
        let mut v: Vec<(String, StaleKind)> =
            s.iter().map(|b| (b.name.clone(), b.kind.clone())).collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    };
    let none = std::collections::HashSet::new();
    let merged = |n: &str| (n.to_string(), StaleKind::Merged);
    // Without the deep check the squashed `feat` is not found; `wip` is never stale.
    assert_eq!(
        names(&stale_branches(bare, "main", &none).await.unwrap()),
        vec![merged("empty"), merged("feature-a")]
    );
    let deep = std::collections::HashSet::from(["feat".to_string(), "wip".to_string()]);
    assert_eq!(
        names(&stale_branches(bare, "main", &deep).await.unwrap()),
        vec![merged("empty"), merged("feat"), merged("feature-a")]
    );
    // Unmerged but on origin (as the bare clone leaves every remote branch): pushed.
    let b = git(bare, &["commit-tree", &tree, "-p", &main, "-m", "b"]);
    let b2 = git(bare, &["commit-tree", &tree, "-p", &b, "-m", "b2"]);
    git(bare, &["update-ref", "refs/remotes/origin/feature-b", &b2]);
    git(bare, &["branch", "feature-b", &b2]);
    git(bare, &["branch", "behind-b", &b]);
    let stale = stale_branches(bare, "main", &deep).await.unwrap();
    for n in ["feature-b", "behind-b"] {
        let s = stale.iter().find(|s| s.name == n).unwrap();
        assert_eq!(s.kind, StaleKind::Pushed, "{n}");
    }
    let names: Vec<String> = stale.iter().map(|s| s.name.clone()).collect();
    assert_eq!(delete_branches(bare, &names).await.unwrap(), 5);
    let heads = git(
        bare,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
    );
    assert_eq!(heads, "main\nwip");
}

/// A multi-commit branch squash-merged into main, after which main changed the same lines
/// again (the 3-way merge now conflicts and no single commit matches): still merged. Likewise
/// when the local branch is behind the pushed branch that was merged.
#[tokio::test]
async fn squash_merge_then_main_moves_on() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = make_remote(tmp.path());
    let root = tmp.path().join("repos");
    let repo = add_repo(remote.to_str().unwrap(), &root, 1).await.unwrap();
    let bare = &repo.bare_path;
    let main = git(bare, &["rev-parse", "refs/remotes/origin/main"]);
    let slot = &repo.slots[0].path;

    git(slot, &["switch", "-q", "-c", "feat", &main]);
    write(&slot.join("src/lib.rs"), "fn a() {}\nfn b() { 1 }\n");
    git(slot, &["commit", "-q", "-am", "one"]);
    write(&slot.join("src/lib.rs"), "fn a() {}\nfn b() { 2 }\n");
    git(slot, &["commit", "-q", "-am", "two"]);
    // Pushed with a third commit the local branch never got.
    write(&slot.join("README.md"), "# proj\nline two\nreviewed\n");
    git(slot, &["commit", "-q", "-am", "suggestion"]);
    let pushed = git(slot, &["rev-parse", "HEAD"]);
    git(bare, &["update-ref", "refs/remotes/origin/feat", &pushed]);
    git(slot, &["reset", "-q", "--hard", "HEAD~1"]);

    // origin/main: the squash of all three, then a later edit of the same line.
    let feat_tree = git(bare, &["rev-parse", &format!("{pushed}^{{tree}}")]);
    let squash = git(
        bare,
        &["commit-tree", &feat_tree, "-p", &main, "-m", "squash"],
    );
    git(slot, &["switch", "-q", "--detach", &squash]);
    write(&slot.join("src/lib.rs"), "fn a() {}\nfn b() { 3 }\n");
    git(slot, &["commit", "-q", "-am", "later"]);
    let later = git(slot, &["rev-parse", "HEAD"]);
    git(bare, &["update-ref", "refs/remotes/origin/main", &later]);

    assert!(matches!(
        branch_merge_state(bare, "feat", "main", None).await.unwrap(),
        MergeState::Merged { reason } if reason.contains("pushed changes are on")
    ));
    // The local branch caught up with what was pushed: merged on its own.
    git(bare, &["update-ref", "refs/heads/feat", &pushed]);
    assert!(matches!(
        branch_merge_state(bare, "feat", "main", None).await.unwrap(),
        MergeState::Merged { reason } if reason.contains("its changes are on")
    ));
    // Work not on main is still caught.
    git(slot, &["switch", "-q", "--detach", &pushed]);
    write(&slot.join("new.txt"), "not merged\n");
    git(slot, &["add", "new.txt"]);
    git(slot, &["commit", "-q", "-m", "extra"]);
    let extra = git(slot, &["rev-parse", "HEAD"]);
    git(slot, &["switch", "-q", "--detach", &main]);
    git(bare, &["update-ref", "refs/heads/feat", &extra]);
    assert!(matches!(
        branch_merge_state(bare, "feat", "main", None)
            .await
            .unwrap(),
        MergeState::Unmerged { .. }
    ));
}

#[tokio::test]
async fn upstream_branch_and_worktree_heads() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = make_remote(tmp.path());
    let root = tmp.path().join("repos");
    let repo = add_repo(&format!("file://{}", remote.display()), &root, 1)
        .await
        .unwrap();
    let slot = repo.slot_path("00");
    prepare_slot(&slot, "me/x", "main", &repo.config, Checkout::Own)
        .await
        .unwrap();
    // A fresh local branch tracks nothing.
    assert_eq!(upstream_branch(&slot).await.unwrap(), None);
    write(&slot.join("n.txt"), "n");
    git(&slot, &["add", "-A"]);
    git(&slot, &["commit", "-q", "-m", "n"]);
    git(
        &slot,
        &[
            "push",
            "-q",
            "-u",
            "origin",
            "HEAD:refs/heads/pushed/as-other",
        ],
    );
    assert_eq!(
        upstream_branch(&slot).await.unwrap().as_deref(),
        Some("pushed/as-other")
    );
    let head = git(&slot, &["rev-parse", "HEAD"]);
    let heads = worktree_heads(&repo.bare_path).await.unwrap();
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap();
    assert!(
        heads
            .iter()
            .any(|(p, h)| canon(p) == canon(&slot) && *h == head),
        "{heads:?}"
    );
}

#[tokio::test]
async fn restore_tree_brings_back_a_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = make_remote(tmp.path());
    let wt = tmp.path().join("wt");
    git(
        tmp.path(),
        &[
            "clone",
            "-q",
            remote.to_str().unwrap(),
            wt.to_str().unwrap(),
        ],
    );
    let head = git(&wt, &["rev-parse", "HEAD"]);
    // Turn 1: an edit, a new file, a deleted file, and build output.
    write(&wt.join("src/lib.rs"), "fn a() { 1 }\n");
    write(&wt.join("new.txt"), "new\n");
    std::fs::remove_file(wt.join("old.txt")).unwrap();
    write(&wt.join("target/out"), "build\n");
    let s1 = snapshot(&wt, "t1", 1, &head).await.unwrap();
    // Later: more changes, a commit, more untracked files.
    write(&wt.join("README.md"), "changed\n");
    write(&wt.join("later.txt"), "later\n");
    git(&wt, &["add", "src/lib.rs"]);
    git(&wt, &["commit", "-q", "-m", "later"]);
    let later_head = git(&wt, &["rev-parse", "HEAD"]);
    write(&wt.join("target/out2"), "build2\n");

    restore_tree(&wt, &s1.commit).await.unwrap();
    let read = |p: &str| std::fs::read_to_string(wt.join(p)).ok();
    assert_eq!(read("src/lib.rs").as_deref(), Some("fn a() { 1 }\n"));
    assert_eq!(read("new.txt").as_deref(), Some("new\n"));
    assert_eq!(read("old.txt"), None);
    assert_eq!(read("later.txt"), None);
    assert_eq!(
        read("README.md").as_deref(),
        Some("# proj\nline two\nline three\n")
    );
    // Ignored files stay; HEAD stays; the index is HEAD's.
    assert!(wt.join("target/out").is_file() && wt.join("target/out2").is_file());
    assert_eq!(git(&wt, &["rev-parse", "HEAD"]), later_head);
    assert_eq!(git(&wt, &["diff", "--cached", "--name-only"]), "");
    assert_eq!(snapshot_tree(&wt).await.unwrap(), s1.tree);
}

#[tokio::test]
async fn prepare_slot_for_pr_never_resets_a_branch_with_unpushed_commits() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = make_remote(tmp.path());
    git(&remote, &["switch", "-q", "-c", "feature"]);
    write(&remote.join("src/new.rs"), "fn pr() {}\n");
    git(&remote, &["add", "-A"]);
    git(&remote, &["commit", "-q", "-m", "pr change"]);
    let pr_sha = git(&remote, &["rev-parse", "HEAD"]);
    git(&remote, &["update-ref", "refs/pull/7/head", &pr_sha]);
    git(&remote, &["switch", "-q", "main"]);
    git(&remote, &["branch", "-q", "-D", "feature"]);

    let root = tmp.path().join("repos");
    let repo = add_repo(remote.to_str().unwrap(), &root, 1).await.unwrap();
    let slot = &repo.slots[0].path;
    // An ancestor of the PR head (here: main) is fast-forwarded.
    git(slot, &["branch", "old", "origin/main"]);
    let r = prepare_slot_for_pr(slot, "old", 7, "main", &repo.config, Checkout::Own)
        .await
        .unwrap();
    assert!(!r.created);
    assert_eq!(git(slot, &["rev-parse", "HEAD"]), pr_sha);
    git(slot, &["switch", "-q", "--detach"]);

    // A branch with a commit the PR lacks is refused and left alone.
    let mine = git(
        slot,
        &[
            "commit-tree",
            "origin/main^{tree}",
            "-p",
            "origin/main",
            "-m",
            "mine",
        ],
    );
    git(slot, &["branch", "work", &mine]);
    let err = prepare_slot_for_pr(slot, "work", 7, "main", &repo.config, Checkout::Own)
        .await
        .unwrap_err();
    assert!(matches!(err, GitError::BranchDiverged(_)), "{err}");
    assert_eq!(git(slot, &["rev-parse", "refs/heads/work"]), mine);

    // Names git would read as options or revisions are refused outright.
    assert!(
        prepare_slot_for_pr(slot, "-x", 7, "main", &repo.config, Checkout::Own)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn an_untrusted_mark_is_out_of_the_slots_git_dir_and_missing_git_fails_closed() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = make_remote(tmp.path());
    let root = tmp.path().join("repos");
    let repo = add_repo(remote.to_str().unwrap(), &root, 1).await.unwrap();
    let slot = &repo.slots[0].path;
    let bare = slot.parent().unwrap().parent().unwrap().join(".bare");
    let admin = PathBuf::from(git(slot, &["rev-parse", "--absolute-git-dir"]));
    let name = slot.file_name().unwrap();

    set_untrusted_checkout(slot, true).await.unwrap();
    assert!(bare.join(UNTRUSTED_MARKER).join(name).is_file());
    // Nothing in the slot's own git dir, which a Codex session can write, decides it.
    assert!(!admin.join(UNTRUSTED_MARKER).exists());
    assert!(is_untrusted_checkout(slot).await);
    // Not even moving that dir away, or a repository made inside the slot.
    let moved = admin.with_file_name("moved");
    std::fs::rename(&admin, &moved).unwrap();
    assert!(is_untrusted_checkout(slot).await);
    std::fs::rename(&moved, &admin).unwrap();
    let nested = slot.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    git(&nested, &["init", "-q"]);
    assert!(is_untrusted_checkout(&nested).await);

    set_untrusted_checkout(slot, false).await.unwrap();
    assert!(!is_untrusted_checkout(slot).await);
    assert!(!is_untrusted_checkout(&nested).await);

    // A mark an earlier version left in the slot's git dir still counts, and is removed.
    std::fs::write(admin.join(UNTRUSTED_MARKER), "").unwrap();
    assert!(is_untrusted_checkout(slot).await);
    set_untrusted_checkout(slot, false).await.unwrap();
    assert!(!is_untrusted_checkout(slot).await);

    // A checkout git cannot read is untrusted; a directory that is no checkout is not.
    let broken = tmp.path().join("broken");
    std::fs::create_dir_all(broken.join("sub")).unwrap();
    std::fs::write(broken.join(".git"), "gitdir: /no/such/dir\n").unwrap();
    assert!(is_untrusted_checkout(&broken).await);
    assert!(is_untrusted_checkout(&broken.join("sub")).await);
    let plain = tmp.path().join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    assert!(!is_untrusted_checkout(&plain).await);
}

fn commit_all(dir: &Path, msg: &str) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", msg]);
}

#[tokio::test]
async fn empty_remote_can_be_cloned_worked_in_and_pushed() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("origin").join("proj");
    std::fs::create_dir_all(&remote).unwrap();
    git(&remote, &["init", "-q", "--bare", "-b", "trunk"]);
    let repo = add_repo(remote.to_str().unwrap(), &tmp.path().join("repos"), 1)
        .await
        .unwrap();
    assert_eq!(repo.default_branch, "trunk");
    assert_eq!(repo.slots.len(), 1);
    assert!(awaits_first_push(&repo.bare_path, "trunk").await.unwrap());
    // Cloning published nothing.
    assert_eq!(git(&remote, &["for-each-ref"]), "");

    let main = ensure_main(&repo.bare_path, &repo.wt_dir(), "trunk")
        .await
        .unwrap();
    assert_eq!(
        refresh_main(&main, "trunk").await.unwrap(),
        MainRefresh::UpToDate
    );
    add_slot(&repo.bare_path, &repo.wt_dir(), "01", "trunk")
        .await
        .unwrap();

    let slot = repo.slot_path("00");
    // The seed is not work that could be lost.
    assert!(slot_status(&slot).await.unwrap().is_clean());
    let prep = prepare_slot(&slot, "me/first", "trunk", &repo.config, Checkout::Own)
        .await
        .unwrap();
    assert!(slot_status(&slot).await.unwrap().is_clean());
    assert_eq!(live_base(&slot, "trunk").await.unwrap(), prep.base_commit);
    write(&slot.join("a.txt"), "a\n");
    commit_all(&slot, "first");
    assert_eq!(commits_ahead_of_default(&slot, "trunk").await.unwrap(), 1);
    assert_eq!(slot_status(&slot).await.unwrap().unpushed.len(), 1);
    assert!(matches!(
        release_slot(&slot, "trunk", &repo.config, false)
            .await
            .unwrap(),
        ReleaseOutcome::NeedsConfirmation { .. }
    ));

    // The default branch, then the task's: both share a root, so a PR is possible.
    git(&slot, &["push", "-q", "origin", "trunk"]);
    git(&slot, &["push", "-q", "origin", "me/first"]);
    assert!(!awaits_first_push(&repo.bare_path, "trunk").await.unwrap());
    assert_eq!(live_base(&slot, "trunk").await.unwrap(), prep.base_commit);
    git(&slot, &["push", "-q", "origin", "me/first:trunk"]);
    assert_eq!(
        refresh_main(&main, "trunk").await.unwrap(),
        MainRefresh::Updated
    );
    assert!(main.join("a.txt").is_file());
    assert_eq!(
        release_slot(&slot, "trunk", &repo.config, false)
            .await
            .unwrap(),
        ReleaseOutcome::Released
    );
    assert!(slot.join("a.txt").is_file());
}

#[tokio::test]
async fn empty_clone_follows_history_started_elsewhere() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("origin").join("proj");
    std::fs::create_dir_all(&remote).unwrap();
    git(&remote, &["init", "-q", "-b", "main"]);
    let repo = add_repo(remote.to_str().unwrap(), &tmp.path().join("repos"), 2)
        .await
        .unwrap();
    let main = ensure_main(&repo.bare_path, &repo.wt_dir(), "main")
        .await
        .unwrap();
    let old = repo.slot_path("00");
    let prep = prepare_slot(&old, "me/old", "main", &repo.config, Checkout::Own)
        .await
        .unwrap();
    write(&old.join("a.txt"), "a\n");
    commit_all(&old, "old");

    write(&remote.join("README.md"), "# hi\n");
    commit_all(&remote, "made on the forge");
    let head = git(&remote, &["rev-parse", "HEAD"]);
    assert_eq!(
        refresh_main(&main, "main").await.unwrap(),
        MainRefresh::Updated
    );
    assert_eq!(git(&main, &["rev-parse", "HEAD"]), head);
    assert!(main.join("README.md").is_file());
    let new = prepare_slot(
        &repo.slot_path("01"),
        "me/new",
        "main",
        &repo.config,
        Checkout::Own,
    )
    .await
    .unwrap();
    assert_eq!(new.base_commit, head);
    // Work cut from the seed keeps its base and stays usable.
    let again = prepare_slot(&old, "me/old", "main", &repo.config, Checkout::Own)
        .await
        .unwrap();
    assert_eq!(again.base_commit, prep.base_commit);
    assert_eq!(live_base(&old, "main").await.unwrap(), prep.base_commit);
}

#[tokio::test]
async fn show_file_refuses_a_file_over_the_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = make_remote(tmp.path());
    let big = std::fs::File::create(repo.join("big.bin")).unwrap();
    big.set_len(SHOW_FILE_MAX + 1).unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "big"]);
    let head = git(&repo, &["rev-parse", "HEAD"]);
    assert!(matches!(
        show_file(&repo, &head, "big.bin").await,
        Err(GitError::TooLarge { .. })
    ));
    let small = show_file(&repo, &head, "src/lib.rs").await.unwrap();
    assert_eq!(small.as_deref(), Some("fn a() {}\nfn b() {}\n"));
    assert_eq!(show_file(&repo, &head, "nope").await.unwrap(), None);
    assert!(show_file(&repo, "0123456789", "src/lib.rs").await.is_err());
}
