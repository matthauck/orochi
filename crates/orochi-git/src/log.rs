//! Commit lookup and `base..HEAD` listings for the diff view's commit picker.

use crate::cmd::{run, succeeds};
use crate::error::{GitError, Result};
use orochi_core::DiffStats;
use std::path::Path;

/// One commit of a `base..head` listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogCommit {
    pub sha: String,
    /// First parent, if any.
    pub parent: Option<String>,
    pub subject: String,
    pub author: String,
    /// Committer date, unix seconds.
    pub committed_at: i64,
    /// Diff against the first parent (empty stats for a root commit).
    pub stats: DiffStats,
}

/// Resolve a `commit:<sha>` payload (7-40 hex chars) to a full commit sha.
/// `Ok(None)` when the sha does not name a commit in this repo; `Parse` when malformed.
pub async fn resolve_commit_sha(dir: &Path, sha: &str) -> Result<Option<String>> {
    if !(7..=40).contains(&sha.len()) || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(GitError::Parse(format!(
            "bad commit {sha:?}: expected 7-40 hex chars"
        )));
    }
    let spec = format!("{sha}^{{commit}}");
    let args = ["rev-parse", "--verify", "--quiet", spec.as_str()];
    if !succeeds(dir, &args).await? {
        return Ok(None);
    }
    Ok(Some(run(dir, &args).await?))
}

/// The commit `refname` points at in `dir`, `None` when there is no such ref.
pub async fn ref_commit(dir: &Path, refname: &str) -> Result<Option<String>> {
    let spec = format!("{refname}^{{commit}}");
    let args = ["rev-parse", "--verify", "--quiet", spec.as_str()];
    if !succeeds(dir, &args).await? {
        return Ok(None);
    }
    Ok(Some(run(dir, &args).await?))
}

/// The commit `HEAD` points at in `dir`.
pub async fn head_commit(dir: &Path) -> Result<String> {
    run(dir, &["rev-parse", "--verify", "HEAD^{commit}"]).await
}

/// Stats of `parent..sha` via numstat.
async fn commit_stats(dir: &Path, parent: Option<&str>, sha: &str) -> Result<DiffStats> {
    let out = match parent {
        Some(p) => run(dir, &["diff", "--numstat", "-M", p, sha]).await?,
        None => {
            run(
                dir,
                &[
                    "diff-tree",
                    "--root",
                    "-r",
                    "--numstat",
                    "--no-commit-id",
                    sha,
                ],
            )
            .await?
        }
    };
    let mut st = DiffStats::default();
    for l in out.lines() {
        let mut it = l.splitn(3, '\t');
        let (Some(a), Some(d), Some(_)) = (it.next(), it.next(), it.next()) else {
            continue;
        };
        st.files += 1;
        st.additions += a.parse::<u32>().unwrap_or(0);
        st.deletions += d.parse::<u32>().unwrap_or(0);
    }
    Ok(st)
}

/// Commits in `base..head` (first-parent order), OLDEST first, at most the newest `cap`.
pub async fn log_range(dir: &Path, base: &str, head: &str, cap: usize) -> Result<Vec<LogCommit>> {
    let range = format!("{base}..{head}");
    let max = format!("--max-count={cap}");
    let out = run(
        dir,
        &[
            "log",
            "--first-parent",
            &max,
            "--format=%H%x1f%P%x1f%an%x1f%ct%x1f%s%x1e",
            &range,
        ],
    )
    .await?;
    let mut commits = Vec::new();
    for rec in out.split('\u{1e}') {
        let rec = rec.trim_matches(['\n', '\r']);
        if rec.is_empty() {
            continue;
        }
        let mut f = rec.splitn(5, '\u{1f}');
        let (Some(sha), Some(parents), Some(author), Some(ct), Some(subject)) =
            (f.next(), f.next(), f.next(), f.next(), f.next())
        else {
            return Err(GitError::Parse(format!("bad git log record {rec:?}")));
        };
        let parent = parents.split_whitespace().next().map(str::to_string);
        let stats = commit_stats(dir, parent.as_deref(), sha).await?;
        commits.push(LogCommit {
            sha: sha.to_string(),
            parent,
            subject: subject.to_string(),
            author: author.to_string(),
            committed_at: ct.trim().parse().unwrap_or(0),
            stats,
        });
    }
    commits.reverse();
    Ok(commits)
}
