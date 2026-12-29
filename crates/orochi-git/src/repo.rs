//! Repo layout: bare clone + worktree slot pool.
//!
//! ```text
//! <root>/<host>/<owner>/<repo>/
//!   .bare/  .git (file: "gitdir: ./.bare")  wt/00.. (slots)  .orochi/repo.toml
//! ```

use crate::cmd::{run, succeeds};
use crate::error::{GitError, Result};
use crate::url::{parse_remote_url, RemoteSpec};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const REFSPEC: &str = "+refs/heads/*:refs/remotes/origin/*";

/// `.orochi/repo.toml`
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
    /// `[bazel]`: whether this repo's tasks use the shared Bazel pool.
    #[serde(skip_serializing_if = "RepoBazel::is_default")]
    pub bazel: RepoBazel,
    /// `[jobserver]`: whether this repo's tasks join the shared jobserver.
    #[serde(skip_serializing_if = "RepoJobserver::is_default")]
    pub jobserver: RepoJobserver,
}

/// `.orochi/repo.toml` `[bazel]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RepoBazel {
    /// Route this repo's Bazel builds through the shared pool (`[bazel]` in config.toml). On
    /// unless set to false.
    pub pool: bool,
}

impl Default for RepoBazel {
    fn default() -> Self {
        Self { pool: true }
    }
}

impl RepoBazel {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// `.orochi/repo.toml` `[jobserver]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RepoJobserver {
    /// Join the shared jobserver (`[jobserver]` in config.toml). On unless set to false.
    pub enabled: bool,
}

impl Default for RepoJobserver {
    fn default() -> Self {
        Self { enabled: true }
    }
}

impl RepoJobserver {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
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
            bazel: RepoBazel::default(),
            jobserver: RepoJobserver::default(),
        }
    }
}

impl RepoConfig {
    pub fn path_for(repo_root: &Path) -> PathBuf {
        repo_root.join(".orochi").join("repo.toml")
    }

    /// Load `.orochi/repo.toml`; a missing file yields defaults.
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

/// Which step of [`add_repo_with_progress`] is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloneStep {
    Clone,
    Fetch,
    Worktrees,
}

/// One progress update from [`add_repo_with_progress`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloneProgress {
    pub step: CloneStep,
    /// git's label (`Receiving objects`) or `worktree 01`; `None` at the start of a step.
    pub message: Option<String>,
    /// 0..=100 within the step, when known.
    pub percent: Option<u8>,
}

/// Where a remote's repo lives under a repos root, computed without touching the disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoLayout {
    pub root_path: PathBuf,
    pub bare_path: PathBuf,
    pub host: String,
    pub owner: String,
    pub name: String,
    pub full_name: String,
}

/// The layout [`add_repo`] would create for `remote_url` under `root`.
pub fn plan_repo(remote_url: &str, root: &Path) -> Result<RepoLayout> {
    let spec = parse_remote_url(remote_url)?;
    let root_path = root.join(spec.rel_path());
    Ok(RepoLayout {
        bare_path: root_path.join(".bare"),
        root_path,
        full_name: spec.full_name(),
        host: spec.host,
        owner: spec.owner,
        name: spec.repo,
    })
}

/// The flat layout (`repos_layout = "flat"`): `<root>/<repo>`, or `<root>/<repo>-<owner>` when
/// that is `taken` (a directory of another repo already sits there), or
/// `<root>/<repo>-<owner>-<host>` when that is taken too. When all three are taken the last one
/// is returned (adding it then reports the conflict).
pub fn plan_repo_flat(
    remote_url: &str,
    root: &Path,
    taken: impl Fn(&Path) -> bool,
) -> Result<RepoLayout> {
    let spec = parse_remote_url(remote_url)?;
    let owner = spec.owner.replace('/', "-");
    let candidates = [
        spec.repo.clone(),
        format!("{}-{owner}", spec.repo),
        format!("{}-{owner}-{}", spec.repo, spec.host),
    ];
    let root_path = candidates
        .iter()
        .map(|c| root.join(c))
        .find(|p| !taken(p))
        .unwrap_or_else(|| root.join(&candidates[2]));
    Ok(RepoLayout {
        bare_path: root_path.join(".bare"),
        root_path,
        full_name: spec.full_name(),
        host: spec.host,
        owner: spec.owner,
        name: spec.repo,
    })
}

/// `remote.origin.url` of a bare repo, read from its `config` file (no git process).
pub fn bare_origin_url(bare: &Path) -> Option<String> {
    let text = std::fs::read_to_string(bare.join("config")).ok()?;
    let mut in_origin = false;
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_origin = l == "[remote \"origin\"]";
            continue;
        }
        if in_origin {
            if let Some((k, v)) = l.split_once('=') {
                if k.trim() == "url" {
                    return Some(v.trim().to_string());
                }
            }
        }
    }
    None
}

/// Ask the remote at `url` for its branches, as a check that it exists and can be read. Run in
/// `bare`, so the repo's own git config (credentials, ssh command) applies.
pub async fn check_remote(bare: &Path, url: &str) -> Result<()> {
    if url.starts_with('-') {
        return Err(GitError::InvalidUrl(url.to_string()));
    }
    run(bare, &["ls-remote", "--heads", "--", url]).await?;
    Ok(())
}

/// Point `origin` of the bare repo (and so of all its worktrees) at `url`.
pub async fn set_origin_url(bare: &Path, url: &str) -> Result<()> {
    run(bare, &["config", "remote.origin.url", url]).await?;
    Ok(())
}

/// True when `repo_root` holds a complete orochi layout (`add_repo` writes `.orochi/repo.toml`
/// last, so a clone interrupted before that has none).
pub fn is_complete_layout(repo_root: &Path) -> bool {
    RepoConfig::path_for(repo_root).is_file()
}

/// Remove the leftovers of an interrupted [`add_repo`] (`.bare`, `wt`, `.orochi`, `.git`) and the
/// directory itself when that leaves it empty. Only ever touches those names inside `repo_root`.
pub fn cleanup_partial(repo_root: &Path) {
    let _ = std::fs::remove_dir_all(repo_root.join(".bare"));
    let _ = std::fs::remove_dir_all(repo_root.join("wt"));
    let _ = std::fs::remove_dir_all(repo_root.join(".orochi"));
    let _ = std::fs::remove_file(repo_root.join(".git"));
    let _ = std::fs::remove_dir(repo_root);
}

/// Parse one git progress segment such as `remote: Counting objects:  50% (1/2)` or
/// `Receiving objects:  43% (123/456), 1.2 MiB | 3 MiB/s` into `(label, percent)`. Returns
/// `None` for anything else (`Cloning into ...`, `fatal: ...`).
pub fn parse_progress_line(line: &str) -> Option<(String, Option<u8>)> {
    let line = line.trim();
    let line = line.strip_prefix("remote:").unwrap_or(line).trim();
    let (label, rest) = line.split_once(':')?;
    let label = label.trim();
    if label.is_empty() || label.len() > 40 || !label.chars().all(|c| c.is_alphabetic() || c == ' ')
    {
        return None;
    }
    let rest = rest.trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    let percent = if rest[digits.len()..].starts_with('%') {
        digits.parse::<u32>().ok().map(|p| p.min(100) as u8)
    } else {
        None
    };
    Some((label.to_string(), percent))
}

/// Clone `remote_url` bare under `root`, wire up fetch refspec, create pool slots. An empty
/// remote works too (see [`crate::seed`]).
pub async fn add_repo(remote_url: &str, root: &Path, pool_size: u32) -> Result<RepoInfo> {
    add_repo_with_progress(remote_url, root, pool_size, |_| {}).await
}

/// [`add_repo`], reporting progress of the clone, the fetch and each pool worktree to `on`.
pub async fn add_repo_with_progress(
    remote_url: &str,
    root: &Path,
    pool_size: u32,
    on: impl Fn(CloneProgress) + Send + Sync,
) -> Result<RepoInfo> {
    let spec = parse_remote_url(remote_url)?;
    add_repo_at(remote_url, &root.join(spec.rel_path()), pool_size, on).await
}

/// [`add_repo_with_progress`] into an explicit repo directory (any layout, e.g. the flat one
/// from [`plan_repo_flat`]).
pub async fn add_repo_at(
    remote_url: &str,
    repo_root: &Path,
    pool_size: u32,
    on: impl Fn(CloneProgress) + Send + Sync,
) -> Result<RepoInfo> {
    let spec = parse_remote_url(remote_url)?;
    let repo_root = repo_root.to_path_buf();
    let bare = repo_root.join(".bare");
    if bare.exists() {
        return Err(GitError::AlreadyExists(repo_root.display().to_string()));
    }
    let existed = repo_root.exists();
    std::fs::create_dir_all(&repo_root)?;
    match add_repo_inner(remote_url, &repo_root, &bare, &spec, pool_size, &on).await {
        Ok(info) => Ok(info),
        Err(e) => {
            // Don't leave a half-cloned repo behind.
            let _ = std::fs::remove_dir_all(&bare);
            let _ = std::fs::remove_dir_all(repo_root.join("wt"));
            let _ = std::fs::remove_dir_all(repo_root.join(".orochi"));
            let _ = std::fs::remove_file(repo_root.join(".git"));
            if !existed {
                let _ = std::fs::remove_dir(&repo_root);
            }
            Err(e)
        }
    }
}

/// `git <args>` in `dir`, reporting its progress lines as `step` updates.
async fn run_with_progress(
    dir: &Path,
    args: &[&str],
    step: CloneStep,
    on: &(dyn Fn(CloneProgress) + Send + Sync),
) -> Result<()> {
    on(CloneProgress {
        step,
        message: None,
        percent: None,
    });
    let mut last: Option<(String, Option<u8>)> = None;
    crate::cmd::run_streaming(dir, args, &mut |line| {
        if let Some((label, percent)) = parse_progress_line(line) {
            if last.as_ref() != Some(&(label.clone(), percent)) {
                last = Some((label.clone(), percent));
                on(CloneProgress {
                    step,
                    message: Some(label),
                    percent,
                });
            }
        }
    })
    .await
}

async fn add_repo_inner(
    remote_url: &str,
    repo_root: &Path,
    bare: &Path,
    spec: &RemoteSpec,
    pool_size: u32,
    on: &(dyn Fn(CloneProgress) + Send + Sync),
) -> Result<RepoInfo> {
    run_with_progress(
        repo_root,
        // `--`: a URL starting with `-` must not be read as an option (`--upload-pack=...`).
        &["clone", "--bare", "--progress", "--", remote_url, ".bare"],
        CloneStep::Clone,
        on,
    )
    .await?;
    run(bare, &["config", "remote.origin.fetch", REFSPEC]).await?;
    // HEAD of a fresh bare clone is the remote's default branch.
    let default_branch = run(bare, &["symbolic-ref", "--short", "HEAD"]).await?;
    run_with_progress(
        bare,
        &["fetch", "--progress", "origin", "--prune"],
        CloneStep::Fetch,
        on,
    )
    .await?;
    let origin_default = format!("refs/remotes/origin/{default_branch}");
    run(
        bare,
        &["symbolic-ref", "refs/remotes/origin/HEAD", &origin_default],
    )
    .await?;
    drop_clone_copies(bare, &default_branch).await?;
    crate::seed::seed_if_empty(bare, &default_branch).await?;
    std::fs::write(repo_root.join(".git"), "gitdir: ./.bare\n")?;
    std::fs::create_dir_all(repo_root.join("wt"))?;
    let mut info = RepoInfo::load(repo_root, spec).await?;
    info.slots = ensure_pool_with_progress(&info, pool_size, &|name, percent| {
        on(CloneProgress {
            step: CloneStep::Worktrees,
            message: Some(format!("worktree {name}")),
            percent: Some(percent),
        })
    })
    .await?;
    // Written last: its presence marks the layout as complete (see `is_complete_layout`).
    let config = RepoConfig {
        pool_size,
        ..RepoConfig::default()
    };
    config.save(repo_root)?;
    info.config = config;
    Ok(info)
}

/// `git clone --bare` maps every remote branch to a local `refs/heads/*` (thousands on a busy
/// remote). After the first fetch they all live under `refs/remotes/origin/*` too, so drop the
/// local copies, keeping only the default branch.
async fn drop_clone_copies(bare: &Path, default_branch: &str) -> Result<()> {
    let heads = run(
        bare,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads"],
    )
    .await?;
    let copies: Vec<String> = heads
        .lines()
        .filter(|b| *b != default_branch && crate::push::check_branch(b).is_ok())
        .map(str::to_string)
        .collect();
    // Leftovers are harmless (the branch prune clears them later): don't fail the clone.
    if let Err(e) = crate::cleanup::delete_branches(bare, &copies).await {
        tracing::warn!(error = %e, "could not drop the clone's local branch copies");
    }
    Ok(())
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
        let spec = if comps.len() >= 3 {
            // `<host>/<owner>/<repo>` (the default layout).
            RemoteSpec {
                host: comps[0].clone(),
                owner: comps[1..comps.len() - 1].join("/"),
                repo: comps[comps.len() - 1].clone(),
            }
        } else {
            // Flat layout (`<repo>`, `<repo>-<owner>`, ...): the name comes from the remote.
            match bare_origin_url(&dir.join(".bare")).map(|u| parse_remote_url(&u)) {
                Some(Ok(spec)) => spec,
                _ => {
                    tracing::warn!(path = %dir.display(), "skipping repo without a parseable origin remote");
                    continue;
                }
            }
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

/// Every worktree of the repo (from the bare repo or any worktree) with a commit checked out,
/// as `(path, HEAD sha)`. One `worktree list` call.
pub async fn worktree_heads(dir: &Path) -> Result<Vec<(PathBuf, String)>> {
    let out = run(dir, &["worktree", "list", "--porcelain"]).await?;
    Ok(parse_worktree_porcelain(&out)
        .into_iter()
        .filter(|e| !e.bare)
        .filter_map(|e| e.head.map(|h| (e.path, h)))
        .collect())
}

/// The remote branch the checked-out branch of `dir` tracks (`git push -u origin HEAD:other`
/// makes it `other`), without the remote's name; `None` when there is no upstream.
pub async fn upstream_branch(dir: &Path) -> Result<Option<String>> {
    let full = match run(
        dir,
        &[
            "rev-parse",
            "--symbolic-full-name",
            "--verify",
            "-q",
            "@{upstream}",
        ],
    )
    .await
    {
        Ok(s) => s,
        // No upstream (or detached HEAD).
        Err(GitError::Command { .. }) => return Ok(None),
        Err(e) => return Err(e),
    };
    // refs/remotes/<remote>/<branch>; the remote name has no slash.
    Ok(full
        .trim()
        .strip_prefix("refs/remotes/")
        .and_then(|r| r.split_once('/'))
        .map(|(_, b)| b.to_string())
        .filter(|b| !b.is_empty()))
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
    ensure_pool_with_progress(repo, pool_size, &|_, _| {}).await
}

/// [`ensure_pool`], calling `on(slot_name, percent)` before each slot it creates.
pub async fn ensure_pool_with_progress(
    repo: &RepoInfo,
    pool_size: u32,
    on: &(dyn Fn(&str, u8) + Send + Sync),
) -> Result<Vec<SlotInfo>> {
    run(&repo.bare_path, &["worktree", "prune"]).await?;
    let existing = list_slots(repo).await?;
    std::fs::create_dir_all(repo.wt_dir())?;
    let start = crate::seed::start_ref(&repo.bare_path, &repo.default_branch).await?;
    for i in 0..pool_size {
        let name = format!("{i:02}");
        if existing.iter().any(|s| s.name == name) {
            continue;
        }
        on(&name, (i * 100 / pool_size.max(1)) as u8);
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
    fn flat_layout_avoids_clashes() {
        let root = Path::new("/r");
        let url = "git@github.com:acme/tools.git";
        let l = plan_repo_flat(url, root, |_| false).unwrap();
        assert_eq!(l.root_path, Path::new("/r/tools"));
        assert_eq!(l.bare_path, Path::new("/r/tools/.bare"));
        assert_eq!(l.full_name, "acme/tools");
        let l = plan_repo_flat(url, root, |p| p == Path::new("/r/tools")).unwrap();
        assert_eq!(l.root_path, Path::new("/r/tools-acme"));
        let l = plan_repo_flat(url, root, |p| p != Path::new("/r/tools-acme-github.com")).unwrap();
        assert_eq!(l.root_path, Path::new("/r/tools-acme-github.com"));
        let l = plan_repo_flat("https://gitlab.com/a/b/tools", root, |p| {
            p == Path::new("/r/tools")
        })
        .unwrap();
        assert_eq!(l.root_path, Path::new("/r/tools-a-b"));
    }

    #[test]
    fn reads_origin_url_from_bare_config() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("config"),
            "[core]\n\tbare = true\n[remote \"upstream\"]\n\turl = x\n[remote \"origin\"]\n\turl = git@github.com:a/b.git\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n",
        )
        .unwrap();
        assert_eq!(
            bare_origin_url(d.path()).as_deref(),
            Some("git@github.com:a/b.git")
        );
        assert_eq!(bare_origin_url(&d.path().join("nope")), None);
    }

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
    fn progress_lines() {
        assert_eq!(
            parse_progress_line("Receiving objects:  43% (123/456), 1.2 MiB | 3 MiB/s"),
            Some(("Receiving objects".into(), Some(43)))
        );
        assert_eq!(
            parse_progress_line("remote: Counting objects: 100% (5/5), done."),
            Some(("Counting objects".into(), Some(100)))
        );
        assert_eq!(
            parse_progress_line("Resolving deltas:   7% (1/14)"),
            Some(("Resolving deltas".into(), Some(7)))
        );
        assert_eq!(
            parse_progress_line("remote: Enumerating objects: 321, done."),
            Some(("Enumerating objects".into(), None))
        );
        assert_eq!(
            parse_progress_line("Cloning into bare repository '.bare'..."),
            None
        );
        assert_eq!(parse_progress_line("fatal: repository 'x' not found"), None);
        assert_eq!(parse_progress_line(""), None);
    }

    #[test]
    fn plan_and_cleanup() {
        let d = tempfile::tempdir().unwrap();
        let l = plan_repo("git@github.com:o/r.git", d.path()).unwrap();
        assert_eq!(l.root_path, d.path().join("github.com/o/r"));
        assert_eq!(l.full_name, "o/r");
        std::fs::create_dir_all(l.root_path.join(".bare")).unwrap();
        std::fs::create_dir_all(l.root_path.join("wt/00")).unwrap();
        assert!(!is_complete_layout(&l.root_path));
        cleanup_partial(&l.root_path);
        assert!(!l.root_path.exists());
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
