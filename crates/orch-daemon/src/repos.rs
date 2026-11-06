//! Repo registration and discovery.

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use orch_core::{now, Event, Repo, RepoId, Slot, SlotId, SlotState};
use orch_git::RepoInfo;
use std::path::{Path, PathBuf};

/// Expand a leading `~/` using $HOME.
pub fn expand_home(p: &Path) -> PathBuf {
    if let Ok(rest) = p.strip_prefix("~") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    p.to_path_buf()
}

fn to_model(info: &RepoInfo, pool_size: u32) -> (Repo, Vec<Slot>) {
    let repo = Repo {
        id: RepoId::new(),
        name: info.name.clone(),
        full_name: Some(info.full_name.clone()),
        root_path: info.root_path.clone(),
        bare_path: info.bare_path.clone(),
        remote_url: info.remote_url.clone(),
        default_branch: info.default_branch.clone(),
        forge_id: None,
        pool_size,
        created_at: now(),
    };
    let slots = info
        .slots
        .iter()
        .map(|s| Slot {
            id: SlotId::new(),
            repo_id: repo.id.clone(),
            name: s.name.clone(),
            path: s.path.clone(),
            state: SlotState::Free,
            leased_task: None,
            last_reset: None,
        })
        .collect();
    (repo, slots)
}

impl AppState {
    fn repos_root(&self) -> PathBuf {
        expand_home(&self.config().repos_root)
    }

    async fn persist_repo(&self, info: &RepoInfo, pool_size: u32) -> ApiResult<(Repo, Vec<Slot>)> {
        let (repo, slots) = to_model(info, pool_size);
        self.store.insert_repo(&repo).await?;
        for s in &slots {
            self.store.insert_slot(s).await?;
        }
        // WorktreeCreate/Remove hooks right away, so a plain `claude` run there uses the pool.
        self.install_clone_hooks(&repo, &repo.root_path);
        for s in slots.iter().filter(|s| s.path.exists()) {
            self.install_clone_hooks(&repo, &s.path);
        }
        self.publish(Event::RepoUpdated { repo: repo.clone() });
        Ok((repo, slots))
    }

    /// Refuse a remote whose host is a configured forge and whose owner is on its exclude list.
    fn check_remote_not_excluded(&self, remote_url: &str) -> ApiResult<()> {
        let Ok(spec) = orch_git::parse_remote_url(remote_url) else {
            return Ok(());
        };
        let top = spec.owner.split('/').next().unwrap_or("");
        for f in &self.config().forges {
            if f.host.eq_ignore_ascii_case(&spec.host)
                && (f.is_excluded(&spec.owner) || f.is_excluded(top))
            {
                return Err(ApiError::BadRequest(format!(
                    "owner {:?} is excluded for forge {:?} (exclude_owners in config); refusing to add {remote_url}",
                    spec.owner, f.id
                )));
            }
        }
        Ok(())
    }

    /// Bare-clone `remote_url`, create the slot pool and register it.
    pub async fn add_repo(
        &self,
        remote_url: &str,
        pool_size: Option<u32>,
    ) -> ApiResult<(Repo, Vec<Slot>)> {
        let remote_url = remote_url.trim();
        if remote_url.is_empty() {
            return Err(ApiError::BadRequest("remote_url must not be empty".into()));
        }
        if self.store.find_repo_by_remote(remote_url).await?.is_some() {
            return Err(ApiError::Conflict(format!(
                "repo {remote_url} already registered"
            )));
        }
        self.check_remote_not_excluded(remote_url)?;
        let pool = pool_size.unwrap_or(self.config().pool_size).max(1);
        let mut info = orch_git::add_repo(remote_url, &self.repos_root(), pool).await?;
        // Keep the URL the user typed as the identity (git may normalise it).
        info.remote_url = remote_url.to_string();
        let out = self.persist_repo(&info, pool).await?;
        self.audit(
            "repo_added",
            Some(out.0.id.as_str()),
            serde_json::json!({"remote_url": remote_url}),
        )
        .await;
        Ok(out)
    }

    /// Import bare layouts found under `path` (default: repos_root).
    pub async fn discover_repos(&self, path: Option<PathBuf>) -> ApiResult<(Vec<Repo>, usize)> {
        let root = path
            .map(|p| expand_home(&p))
            .unwrap_or_else(|| self.repos_root());
        let found = orch_git::discover(&root).await?;
        let known = self.store.list_repos().await?;
        let mut imported = Vec::new();
        let mut already = 0;
        for info in found {
            let dup = known
                .iter()
                .chain(imported.iter())
                .any(|r| r.root_path == info.root_path || r.remote_url == info.remote_url);
            if dup {
                already += 1;
                continue;
            }
            let pool = info.config.pool_size.max(info.slots.len() as u32);
            let (repo, _) = self.persist_repo(&info, pool).await?;
            imported.push(repo);
        }
        Ok((imported, already))
    }
}
