//! A checkout of a remote's default branch that no agent can write, for what the daemon runs
//! from it outside an agent's sandbox. It is fetched from the remote URL into a bare repository
//! of its own: a clone's `.bare/` and `wt/main` cannot serve, since a Codex session writes the
//! refs and objects they are made from.

use crate::cmd::{run, succeeds};
use crate::{GitError, Result};
use std::path::Path;

const FETCHED: &str = "refs/heads/trusted";
/// The repository is named explicitly: `safe.bareRepository` may forbid finding it by directory.
const HERE: &str = "--git-dir=.";

/// Fetch the tip of `branch` of `url` into the bare repository `git_dir` (made on first use);
/// returns its commit, or `None` when the remote has no such branch (a repository without commits
/// yet). Blobs are fetched when read.
pub async fn fetch_trusted(git_dir: &Path, url: &str, branch: &str) -> Result<Option<String>> {
    if url.starts_with('-') || branch.starts_with('-') {
        return Err(GitError::Layout(
            "a remote or branch starting with '-'".into(),
        ));
    }
    std::fs::create_dir_all(git_dir)?;
    if !git_dir.join("HEAD").is_file() {
        // Named, so an inherited `GIT_DIR` cannot redirect it.
        run(git_dir, &[HERE, "init", "-q", "--bare"]).await?;
    }
    // The URL follows the repo's, which can move.
    let verb = if succeeds(git_dir, &[HERE, "remote", "get-url", "origin"]).await? {
        "set-url"
    } else {
        "add"
    };
    run(git_dir, &[HERE, "remote", verb, "origin", url]).await?;
    let spec = format!("+refs/heads/{branch}:{FETCHED}");
    let fetch = [
        HERE,
        "fetch",
        "-q",
        "--depth=1",
        "--no-tags",
        "--filter=blob:none",
        "origin",
        &spec,
    ];
    if let Err(e) = run(git_dir, &fetch).await {
        let head = format!("refs/heads/{branch}");
        return match run(git_dir, &[HERE, "ls-remote", "origin", &head]).await {
            Ok(listed) if listed.is_empty() => Ok(None),
            _ => Err(e),
        };
    }
    let rev = format!("{FETCHED}^{{commit}}");
    run(git_dir, &[HERE, "rev-parse", "--verify", "--quiet", &rev])
        .await
        .map(Some)
}

/// The text of the file `path` in commit `sha`; `None` when the commit has no such file.
pub async fn trusted_file(git_dir: &Path, sha: &str, path: &str) -> Result<Option<String>> {
    if run(git_dir, &[HERE, "ls-tree", sha, "--", path])
        .await?
        .is_empty()
    {
        return Ok(None);
    }
    let object = format!("{sha}:{path}");
    run(git_dir, &[HERE, "cat-file", "blob", &object])
        .await
        .map(Some)
}

/// Check commit `sha` out into `dest`, replacing what is there.
pub async fn check_out_trusted(git_dir: &Path, sha: &str, dest: &Path) -> Result<()> {
    remove_trusted_checkout(git_dir, dest).await?;
    let dest = dest.display().to_string();
    let add = [HERE, "worktree", "add", "-q", "-f", "--detach", &dest, sha];
    run(git_dir, &add).await?;
    Ok(())
}

/// Delete a [`check_out_trusted`] directory.
pub async fn remove_trusted_checkout(git_dir: &Path, dest: &Path) -> Result<()> {
    match std::fs::remove_dir_all(dest) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    run(git_dir, &[HERE, "worktree", "prune"]).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn commit(remote: &Path, text: &str) {
        std::fs::write(remote.join("f"), text).unwrap();
        run(remote, &["add", "-A"]).await.unwrap();
        let id = ["-c", "user.name=t", "-c", "user.email=t@t"];
        let mut args = id.to_vec();
        args.extend(["commit", "-q", "-m", text]);
        run(remote, &args).await.unwrap();
    }

    #[tokio::test]
    async fn follows_the_remote_branch_and_checks_commits_out_apart() {
        let tmp = tempfile::tempdir().unwrap();
        let remote = tmp.path().join("remote");
        std::fs::create_dir_all(&remote).unwrap();
        run(&remote, &["init", "-q", "-b", "main"]).await.unwrap();
        commit(&remote, "one").await;
        let git = tmp.path().join("copy/repo.git");
        let url = remote.display().to_string();

        let first = fetch_trusted(&git, &url, "main").await.unwrap().unwrap();
        let text = trusted_file(&git, &first, "f").await.unwrap();
        assert_eq!(text.as_deref(), Some("one"));
        assert_eq!(trusted_file(&git, &first, "nope").await.unwrap(), None);
        let one = tmp.path().join("copy/one");
        check_out_trusted(&git, &first, &one).await.unwrap();

        commit(&remote, "two").await;
        let second = fetch_trusted(&git, &url, "main").await.unwrap().unwrap();
        assert_ne!(first, second);
        let two = tmp.path().join("copy/two");
        check_out_trusted(&git, &second, &two).await.unwrap();
        // The earlier checkout is as it was, for whatever still runs from it.
        assert_eq!(std::fs::read_to_string(one.join("f")).unwrap(), "one");
        assert_eq!(std::fs::read_to_string(two.join("f")).unwrap(), "two");
        remove_trusted_checkout(&git, &one).await.unwrap();
        assert!(!one.exists());

        assert!(fetch_trusted(&git, "-x", "main").await.is_err());
        // No such branch is not a failure; no such remote is.
        assert_eq!(fetch_trusted(&git, &url, "nope").await.unwrap(), None);
        let gone = tmp.path().join("gone").display().to_string();
        assert!(fetch_trusted(&git, &gone, "main").await.is_err());
    }
}
