//! Repo layout: bare clone + worktree slot pool.
//!
//! ```text
//! <root>/<host>/<owner>/<repo>/
//!   .bare/  .git (file: "gitdir: ./.bare")  wt/00.. (slots)  .orch/repo.toml
//! ```

use crate::cmd::{run, succeeds};
use crate::error::{GitError, Result};
use crate::url::{parse_remote_url, RemoteSpec};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const REFSPEC: &str = "+refs/heads/*:refs/remotes/origin/*";

/// `.orch/repo.toml`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RepoConfig {
    /// Slots kept warm. More are created on demand and removed again once released clean.
    pub pool_size: u32,
    /// Harness to use by default for tasks in this repo.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_harness: Option<String>,
    /// Paths kept by `git clean -fdx` on release.
    pub clean_exclude: Vec<String>,
    pub hooks: Hooks,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hooks {
    /// Shell command run in the slot after the branch is prepared.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup: Option<String>,
    /// Shell command run in the slot before it is reset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub teardown: Option<String>,
}

impl Default for RepoConfig {
    fn default() -> Self {
        Self {
            pool_size: 3,
            default_harness: None,
            clean_exclude: vec!["target".into(), "node_modules".into()],
            hooks: Hooks::default(),
        }
    }
}

impl RepoConfig {
    pub fn path_for(repo_root: &Path) -> PathBuf {
        repo_root.join(".orch").join("repo.toml")
    }

    /// Load `.orch/repo.toml`; a missing file yields defaults.
    pub fn load(repo_root: &Path) -> Result<Self> {
        match std::fs::read_to_string(Self::path_for(repo_root)) {
            Ok(s) => toml::from_str(&s).map_err(|e| GitError::Config(e.to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, repo_root: &Path) -> Result<()> {
        let p = Self::path_for(repo_root);
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        let s = toml::to_string_pretty(self).map_err(|e| GitError::Config(e.to_string()))?;
        std::fs::write(p, s)?;
        Ok(())
    }
}

/// One worktree in a repo's pool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlotInfo {
    /// Directory name under `wt/` (`00`, `01`, `review-1234`).
    pub name: String,
    pub path: PathBuf,
    /// Checked-out commit, if any.
    pub head: Option<String>,
    /// Checked-out branch (short name); `None` when detached.
    pub branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RepoInfo {
    pub root_path: PathBuf,
    pub bare_path: PathBuf,
    pub host: String,
    pub owner: String,
    pub name: String,
    pub full_name: String,
    pub remote_url: String,
    pub default_branch: String,
    pub config: RepoConfig,
    pub slots: Vec<SlotInfo>,
}

impl RepoInfo {
    pub fn wt_dir(&self) -> PathBuf {
        self.root_path.join("wt")
    }

    pub fn slot_path(&self, name: &str) -> PathBuf {
        self.wt_dir().join(name)
    }

    /// Load an existing layout rooted at `repo_root`. `host/owner/name` come from `spec`.
    pub async fn load(repo_root: &Path, spec: &RemoteSpec) -> Result<Self> {
        let bare = repo_root.join(".bare");
        if !bare.is_dir() {
            return Err(GitError::Layout(format!(
                "{} has no .bare",
                repo_root.display()
            )));
        }
        let remote_url = run(&bare, &["config", "--get", "remote.origin.url"])
            .await
            .unwrap_or_default();
        let default_branch = detect_default_branch(&bare).await?;
        let config = RepoConfig::load(repo_root)?;
        let mut info = RepoInfo {
            root_path: repo_root.to_path_buf(),
            bare_path: bare,
            host: spec.host.clone(),
            owner: spec.owner.clone(),
            name: spec.repo.clone(),
            full_name: spec.full_name(),
            remote_url,
            default_branch,
            config,
            slots: vec![],
        };
        info.slots = list_slots(&info).await?;
        Ok(info)
    }

    /// Re-read the slot list from `git worktree list`.
    pub async fn refresh_slots(&mut self) -> Result<()> {
        self.slots = list_slots(self).await?;
        Ok(())
    }
}

/// Detect the default branch of a bare repo (short name, e.g. `main`).
pub async fn detect_default_branch(bare: &Path) -> Result<String> {
    if let Ok(s) = run(
        bare,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    )
    .await
    {
        if let Some(b) = s.strip_prefix("origin/") {
            return Ok(b.to_string());
        }
    }
    for cand in ["main", "master"] {
        let r = format!("refs/remotes/origin/{cand}");
        if succeeds(bare, &["rev-parse", "--verify", "--quiet", &r]).await? {
            return Ok(cand.to_string());
        }
    }
    let head = run(bare, &["symbolic-ref", "--short", "HEAD"]).await?;
    Ok(head)
}

/// Clone `remote_url` bare under `root`, wire up fetch refspec, create pool slots.
pub async fn add_repo(remote_url: &str, root: &Path, pool_size: u32) -> Result<RepoInfo> {
    let spec = parse_remote_url(remote_url)?;
    let repo_root = root.join(spec.rel_path());
    let bare = repo_root.join(".bare");
    if bare.exists() {
        return Err(GitError::AlreadyExists(repo_root.display().to_string()));
    }
    let existed = repo_root.exists();
    std::fs::create_dir_all(&repo_root)?;
    match add_repo_inner(remote_url, &repo_root, &bare, &spec, pool_size).await {
        Ok(info) => Ok(info),
        Err(e) => {
            // Don't leave a half-cloned repo behind.
            let _ = std::fs::remove_dir_all(&bare);
            let _ = std::fs::remove_dir_all(repo_root.join("wt"));
            let _ = std::fs::remove_dir_all(repo_root.join(".orch"));
            let _ = std::fs::remove_file(repo_root.join(".git"));
            if !existed {
                let _ = std::fs::remove_dir(&repo_root);
            }
            Err(e)
        }
    }
}

async fn add_repo_inner(
    remote_url: &str,
    repo_root: &Path,
    bare: &Path,
    spec: &RemoteSpec,
    pool_size: u32,
) -> Result<RepoInfo> {
    run(repo_root, &["clone", "--bare", remote_url, ".bare"]).await?;
    run(bare, &["config", "remote.origin.fetch", REFSPEC]).await?;
    // HEAD of a fresh bare clone is the remote's default branch.
    let default_branch = run(bare, &["symbolic-ref", "--short", "HEAD"]).await?;
    run(bare, &["fetch", "origin", "--prune"]).await?;
    let origin_default = format!("refs/remotes/origin/{default_branch}");
    run(
        bare,
        &["symbolic-ref", "refs/remotes/origin/HEAD", &origin_default],
    )
    .await?;
    std::fs::write(repo_root.join(".git"), "gitdir: ./.bare\n")?;
    std::fs::create_dir_all(repo_root.join("wt"))?;
    let config = RepoConfig {
        pool_size,
        ..RepoConfig::default()
    };
    config.save(repo_root)?;
    let mut info = RepoInfo::load(repo_root, spec).await?;
    info.slots = ensure_pool(&info, pool_size).await?;
    Ok(info)
}

/// Find existing `.bare` layouts under `root` (depth-limited) and adopt their slots.
pub async fn discover(root: &Path) -> Result<Vec<RepoInfo>> {
    let mut found = Vec::new();
    find_repos(root, 0, &mut found)?;
    found.sort();
    let mut out = Vec::new();
    for dir in found {
        let rel = dir.strip_prefix(root).unwrap_or(&dir);
        let comps: Vec<String> = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        if comps.len() < 3 {
            tracing::warn!(path = %dir.display(), "skipping repo not at <host>/<owner>/<repo>");
            continue;
        }
        let spec = RemoteSpec {
            host: comps[0].clone(),
            owner: comps[1..comps.len() - 1].join("/"),
            repo: comps[comps.len() - 1].clone(),
        };
        match RepoInfo::load(&dir, &spec).await {
            Ok(r) => out.push(r),
            Err(e) => tracing::warn!(path = %dir.display(), error = %e, "skipping unreadable repo"),
        }
    }
    Ok(out)
}

fn find_repos(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) -> Result<()> {
    const MAX_DEPTH: usize = 6;
    if depth > MAX_DEPTH {
        return Ok(());
    }
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if !ent.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let name = ent.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        if p.join(".bare").is_dir() {
            out.push(p);
        } else {
            find_repos(&p, depth + 1, out)?;
        }
    }
    Ok(())
}

#[derive(Debug, Default)]
struct WorktreeEntry {
    path: PathBuf,
    head: Option<String>,
    branch: Option<String>,
    bare: bool,
}

fn parse_worktree_porcelain(s: &str) -> Vec<WorktreeEntry> {
    let mut out = Vec::new();
    let mut cur: Option<WorktreeEntry> = None;
    for line in s.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            if let Some(c) = cur.take() {
                out.push(c);
            }
            cur = Some(WorktreeEntry {
                path: PathBuf::from(p),
                ..Default::default()
            });
        } else if let Some(c) = cur.as_mut() {
            if let Some(h) = line.strip_prefix("HEAD ") {
                c.head = Some(h.to_string());
            } else if let Some(b) = line.strip_prefix("branch ") {
                c.branch = Some(b.strip_prefix("refs/heads/").unwrap_or(b).to_string());
            } else if line == "bare" {
                c.bare = true;
            }
        }
    }
    if let Some(c) = cur {
        out.push(c);
    }
    out
}

/// Every worktree of the repo (from the bare repo or any worktree) that has a branch checked
/// out, as `(path, branch)`. One `worktree list` call.
pub async fn checked_out_branches(dir: &Path) -> Result<Vec<(PathBuf, String)>> {
    let out = run(dir, &["worktree", "list", "--porcelain"]).await?;
    Ok(parse_worktree_porcelain(&out)
        .into_iter()
        .filter(|e| !e.bare)
        .filter_map(|e| e.branch.map(|b| (e.path, b)))
        .collect())
}

/// The branch checked out in `dir` (short name); `None` when HEAD is detached.
pub async fn current_branch(dir: &Path) -> Result<Option<String>> {
    match run(dir, &["symbolic-ref", "--short", "-q", "HEAD"]).await {
        Ok(b) if !b.is_empty() => Ok(Some(b)),
        Ok(_) => Ok(None),
        // `-q` exits 1 with no output when HEAD is detached.
        Err(GitError::Command { code: Some(1), .. }) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Another worktree (not `dir` itself) that has `branch` checked out, if any.
pub async fn branch_in_other_worktree(dir: &Path, branch: &str) -> Result<Option<PathBuf>> {
    let me = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    Ok(checked_out_branches(dir)
        .await?
        .into_iter()
        .find(|(p, b)| b == branch && std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()) != me)
        .map(|(p, _)| p))
}

/// Slots (worktrees directly under `<repo>/wt/`) known to git, sorted by name.
pub async fn list_slots(repo: &RepoInfo) -> Result<Vec<SlotInfo>> {
    let out = run(&repo.bare_path, &["worktree", "list", "--porcelain"]).await?;
    let wt = repo.wt_dir();
    let wt_canon = std::fs::canonicalize(&wt).unwrap_or_else(|_| wt.clone());
    let mut slots = Vec::new();
    for e in parse_worktree_porcelain(&out) {
        if e.bare {
            continue;
        }
        let canon = std::fs::canonicalize(&e.path).unwrap_or_else(|_| e.path.clone());
        if canon.parent() != Some(wt_canon.as_path()) {
            continue;
        }
        let Some(name) = canon.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        if name == crate::pool::MAIN_NAME {
            continue; // the shared main checkout is not a pool slot
        }
        slots.push(SlotInfo {
            path: wt.join(&name),
            name,
            head: e.head,
            branch: e.branch,
        });
    }
    slots.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(slots)
}

/// Create any missing `wt/00..pool_size` slots as detached worktrees at `origin/<default>`.
pub async fn ensure_pool(repo: &RepoInfo, pool_size: u32) -> Result<Vec<SlotInfo>> {
    run(&repo.bare_path, &["worktree", "prune"]).await?;
    let existing = list_slots(repo).await?;
    std::fs::create_dir_all(repo.wt_dir())?;
    let start = format!("refs/remotes/origin/{}", repo.default_branch);
    for i in 0..pool_size {
        let name = format!("{i:02}");
        if existing.iter().any(|s| s.name == name) {
            continue;
        }
        let path = repo.slot_path(&name);
        if path.exists() && std::fs::read_dir(&path)?.next().is_some() {
            return Err(GitError::Layout(format!(
                "{} exists and is not an empty worktree",
                path.display()
            )));
        }
        let p = path.to_string_lossy().into_owned();
        run(
            &repo.bare_path,
            &["worktree", "add", "--detach", &p, &start],
        )
        .await?;
    }
    list_slots(repo).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn porcelain() {
        let s = "worktree /r/.bare\nbare\n\nworktree /r/wt/00\nHEAD abc\ndetached\n\nworktree /r/wt/01\nHEAD def\nbranch refs/heads/me/x\n";
        let v = parse_worktree_porcelain(s);
        assert_eq!(v.len(), 3);
        assert!(v[0].bare);
        assert_eq!(v[1].branch, None);
        assert_eq!(v[2].branch.as_deref(), Some("me/x"));
    }

    #[test]
    fn config_roundtrip() {
        let d = tempfile::tempdir().unwrap();
        let mut c = RepoConfig::default();
        c.hooks.setup = Some("cargo fetch".into());
        c.save(d.path()).unwrap();
        assert_eq!(RepoConfig::load(d.path()).unwrap(), c);
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            RepoConfig::load(empty.path()).unwrap(),
            RepoConfig::default()
        );
    }
}
