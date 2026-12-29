//! Repo registration, background cloning and discovery.
//!
//! `POST /api/repos` registers the repo at once (`Repo.clone = cloning`) and clones it in a
//! detached task, so a client disconnect cannot cancel the clone. Live progress is kept in
//! memory (`AppState.clones`); the database only records `cloning` / `failed` (+ error), which
//! is what a restart sees: repos still `cloning` get their clone restarted ([`resume_clones`]).

use crate::error::{ApiError, ApiResult};
use crate::state::{lock, AppState};
use orochi_core::config::{ReposLayout, MAX_POOL_SIZE};
use orochi_core::{
    now, redact_url_userinfo, CloneState, Event, Repo, RepoClone, RepoId, Slot, SlotId, SlotState,
    StartPhase,
};
use orochi_git::{CloneProgress, CloneStep, RepoInfo};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// Options of [`AppState::remove_repo`].
#[derive(Debug, Clone, Copy, Default)]
pub struct RemoveRepo {
    /// Also delete the repo's archived tasks (refused otherwise).
    pub force: bool,
    /// Also delete the clone directory (only inside `repos_root`).
    pub delete_files: bool,
}

/// Most `repo_clone_progress` events per repo are published at this interval (phase changes
/// are always published).
const PROGRESS_INTERVAL: Duration = Duration::from_millis(500);

/// How long a new remote may take to answer before a rename is refused.
const REMOTE_CHECK_TIMEOUT: Duration = Duration::from_secs(30);

/// Placeholder `default_branch` while a repo is cloning: empty until git reports the real one.
pub const PENDING_DEFAULT_BRANCH: &str = "";

/// Expand a leading `~/` using $HOME.
pub fn expand_home(p: &Path) -> PathBuf {
    if let Ok(rest) = p.strip_prefix("~") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    p.to_path_buf()
}

/// A repo being cloned: its live progress and the signal tasks wait on.
pub(crate) struct CloneEntry {
    pub clone: RepoClone,
    /// `None` while running; `Some(Ok)` when the repo is ready, `Some(Err(text))` on failure.
    pub done: watch::Sender<Option<Result<(), String>>>,
}

fn slots_of(repo_id: &RepoId, info: &RepoInfo) -> Vec<Slot> {
    info.slots
        .iter()
        .map(|s| Slot {
            id: SlotId::new(),
            repo_id: repo_id.clone(),
            name: s.name.clone(),
            path: s.path.clone(),
            state: SlotState::Free,
            leased_task: None,
            last_reset: None,
        })
        .collect()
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
        clone: None,
    };
    let slots = slots_of(&repo.id, info);
    (repo, slots)
}

fn phase_of(step: CloneStep) -> orochi_core::ClonePhase {
    match step {
        CloneStep::Clone => orochi_core::ClonePhase::Clone,
        CloneStep::Fetch => orochi_core::ClonePhase::Fetch,
        CloneStep::Worktrees => orochi_core::ClonePhase::Worktrees,
    }
}

impl AppState {
    pub(crate) fn repos_root(&self) -> PathBuf {
        expand_home(&self.config().repos_root)
    }

    /// The repo as clients see it: the stored row plus live clone progress.
    pub(crate) fn overlay_clone(&self, mut repo: Repo) -> Repo {
        if let Some(e) = lock(&self.clones).get(&repo.id) {
            repo.clone = Some(e.clone.clone());
        }
        repo
    }

    /// `GET /api/repos`.
    pub async fn list_repos_view(&self) -> ApiResult<Vec<Repo>> {
        Ok(self
            .store
            .list_repos()
            .await?
            .into_iter()
            .map(|r| self.overlay_clone(r))
            .collect())
    }

    async fn persist_repo(&self, info: &RepoInfo, pool_size: u32) -> ApiResult<(Repo, Vec<Slot>)> {
        let (repo, slots) = to_model(info, pool_size);
        self.store.insert_repo(&repo).await?;
        for s in &slots {
            self.store.insert_slot(s).await?;
        }
        self.install_repo_hooks(&repo, &slots);
        self.publish(Event::RepoUpdated { repo: repo.clone() });
        Ok((repo, slots))
    }

    /// WorktreeCreate/Remove hooks right away, so a plain `claude` run there uses the pool.
    fn install_repo_hooks(&self, repo: &Repo, slots: &[Slot]) {
        self.install_clone_hooks(repo, &repo.root_path);
        for s in slots.iter().filter(|s| s.path.exists()) {
            self.install_clone_hooks(repo, &s.path);
        }
    }

    /// Refuse a remote whose host is a configured forge and whose owner is on its exclude list.
    fn check_remote_not_excluded(&self, remote_url: &str) -> ApiResult<()> {
        let Ok(spec) = orochi_git::parse_remote_url(remote_url) else {
            return Ok(());
        };
        let top = spec.owner.split('/').next().unwrap_or("");
        for f in &self.config().forges {
            if f.host.eq_ignore_ascii_case(&spec.host)
                && (f.is_excluded(&spec.owner) || f.is_excluded(top))
            {
                return Err(ApiError::BadRequest(format!(
                    "owner {:?} is excluded for forge {:?} (exclude_owners in config); refusing to add {}",
                    spec.owner,
                    f.id,
                    redact_url_userinfo(remote_url)
                )));
            }
        }
        Ok(())
    }

    /// Where a new clone of `remote_url` goes, per `repos_layout`. The flat layout skips a
    /// directory that another registered repo owns or that holds anything but a clone of this
    /// very remote (an interrupted or complete clone of it is handled by the caller as before).
    async fn plan_layout(&self, remote_url: &str) -> ApiResult<orochi_git::RepoLayout> {
        let root = self.repos_root();
        match self.config().repos_layout {
            ReposLayout::Host => Ok(orochi_git::plan_repo(remote_url, &root)?),
            ReposLayout::Flat => {
                let known = self.store.list_repos().await?;
                let taken = |p: &Path| {
                    let other_row = known
                        .iter()
                        .any(|r| r.root_path == p && r.remote_url != remote_url);
                    let other_dir = p.exists()
                        && orochi_git::bare_origin_url(&p.join(".bare")).as_deref()
                            != Some(remote_url);
                    other_row || other_dir
                };
                Ok(orochi_git::plan_repo_flat(remote_url, &root, taken)?)
            }
        }
    }

    /// Register `remote_url` and start cloning it in the background; returns at once with the
    /// repo (`clone.state = cloning`) and no slots. A URL whose earlier clone failed is retried.
    pub async fn add_repo(
        self: &Arc<Self>,
        remote_url: &str,
        pool_size: Option<u32>,
    ) -> ApiResult<(Repo, Vec<Slot>)> {
        let remote_url = remote_url.trim();
        if remote_url.is_empty() {
            return Err(ApiError::BadRequest("remote_url must not be empty".into()));
        }
        self.check_remote_not_excluded(remote_url)?;
        if let Some(p) = pool_size.filter(|p| *p > MAX_POOL_SIZE) {
            return Err(ApiError::BadRequest(format!(
                "pool_size {p} is too large; at most {MAX_POOL_SIZE}"
            )));
        }
        let layout = self.plan_layout(remote_url).await?;
        let existing = match self.store.find_repo_by_remote(remote_url).await? {
            Some(r) => Some(r),
            // Clients see stored URLs without credentials and send that form back to retry.
            None => self
                .store
                .list_repos()
                .await?
                .into_iter()
                .find(|r| redact_url_userinfo(&r.remote_url) == remote_url),
        };
        if let Some(existing) = existing {
            let failed = existing.clone.as_ref().map(|c| c.state) == Some(CloneState::Failed);
            if !failed || lock(&self.clones).contains_key(&existing.id) {
                return Err(ApiError::Conflict(format!(
                    "repo {} already registered",
                    redact_url_userinfo(remote_url)
                )));
            }
            // Retry: reset to cloning and clone again (leftovers are cleaned by the clone).
            if let Some(p) = pool_size {
                self.store
                    .set_repo_pool_size(&existing.id, p.max(1))
                    .await?;
            }
            let c = fresh_clone();
            self.store.set_repo_clone(&existing.id, Some(&c)).await?;
            let repo = self.store.get_repo(&existing.id).await?;
            self.publish(Event::RepoUpdated {
                repo: Repo {
                    clone: Some(c),
                    ..repo.clone()
                },
            });
            self.begin_clone(&repo);
            return Ok((self.overlay_clone(repo), vec![]));
        }
        let known = self.store.list_repos().await?;
        if let Some(r) = known.iter().find(|r| r.root_path == layout.root_path) {
            return Err(ApiError::Conflict(format!(
                "{} is already registered as {}",
                layout.root_path.display(),
                redact_url_userinfo(&r.remote_url)
            )));
        }
        // A leftover of an interrupted orochi clone (no `.orochi/repo.toml`) is cleaned by the clone
        // itself; a complete layout without a row belongs to `discover`.
        if layout.bare_path.exists() && orochi_git::is_complete_layout(&layout.root_path) {
            return Err(ApiError::Conflict(format!(
                "{} already exists on disk; use repo discover to import it",
                layout.root_path.display()
            )));
        }
        let pool = pool_size
            .unwrap_or(self.config().pool_size)
            .clamp(1, MAX_POOL_SIZE);
        let repo = Repo {
            id: RepoId::new(),
            name: layout.name.clone(),
            full_name: Some(layout.full_name.clone()),
            root_path: layout.root_path.clone(),
            bare_path: layout.bare_path.clone(),
            // The URL the user typed is the identity (git may normalise it).
            remote_url: remote_url.to_string(),
            default_branch: PENDING_DEFAULT_BRANCH.to_string(),
            forge_id: None,
            pool_size: pool,
            created_at: now(),
            clone: Some(fresh_clone()),
        };
        self.store.insert_repo(&repo).await?;
        self.begin_clone(&repo);
        let repo = self.overlay_clone(repo);
        self.publish(Event::RepoUpdated { repo: repo.clone() });
        Ok((repo, vec![]))
    }

    /// Register the clone's in-memory state and run it in a detached task.
    fn begin_clone(self: &Arc<Self>, repo: &Repo) {
        let (tx, _rx) = watch::channel(None);
        lock(&self.clones).insert(
            repo.id.clone(),
            CloneEntry {
                clone: fresh_clone(),
                done: tx,
            },
        );
        let this = self.clone();
        let repo = repo.clone();
        tokio::spawn(async move { this.run_clone(repo).await });
    }

    /// Daemon start: restart the clone of every repo still marked `cloning`.
    pub async fn resume_clones(self: &Arc<Self>) {
        let repos = match self.store.list_repos().await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(error = %e, "list repos failed");
                return;
            }
        };
        for repo in repos {
            let cloning = repo.clone.as_ref().map(|c| c.state) == Some(CloneState::Cloning);
            if cloning && !lock(&self.clones).contains_key(&repo.id) {
                tracing::info!(repo = %repo.name, "restarting interrupted clone");
                self.begin_clone(&repo);
            }
        }
    }

    async fn run_clone(self: Arc<Self>, repo: Repo) {
        match self.do_clone(&repo).await {
            Ok(info) => self.finish_clone_ok(&repo, &info).await,
            Err(msg) => self.finish_clone_failed(&repo, msg).await,
        }
    }

    /// The git work: clean a partial directory, then clone with progress (or adopt a layout
    /// that was completed just before a crash).
    async fn do_clone(self: &Arc<Self>, repo: &Repo) -> Result<RepoInfo, String> {
        let gate = lock(&self.clone_gate).clone();
        if let Some(g) = gate {
            if let Ok(p) = g.acquire().await {
                p.forget();
            }
        }
        let root = self.repos_root();
        // The path was chosen when the repo was added (per `repos_layout`); it only has to
        // still be under `repos_root`.
        if !repo.root_path.starts_with(&root) {
            return Err(format!(
                "repos_root changed since the repo was added ({} is not under {})",
                repo.root_path.display(),
                root.display()
            ));
        }
        let root_path = &repo.root_path;
        let pool = repo.pool_size.clamp(1, MAX_POOL_SIZE);
        if orochi_git::is_complete_layout(root_path) && root_path.join(".bare").is_dir() {
            let spec = orochi_git::parse_remote_url(&repo.remote_url).map_err(|e| e.to_string())?;
            let mut info = RepoInfo::load(root_path, &spec)
                .await
                .map_err(|e| e.to_string())?;
            info.slots = orochi_git::ensure_pool(&info, pool)
                .await
                .map_err(|e| e.to_string())?;
            return Ok(info);
        }
        orochi_git::cleanup_partial(root_path);
        let this = self.clone();
        let id = repo.id.clone();
        let last: std::sync::Mutex<(Option<Instant>, Option<orochi_core::ClonePhase>)> =
            std::sync::Mutex::new((None, None));
        orochi_git::add_repo_at(&repo.remote_url, root_path, pool, move |p| {
            this.on_clone_progress(&id, p, &last)
        })
        .await
        .map_err(|e| e.to_string())
    }

    fn on_clone_progress(
        &self,
        id: &RepoId,
        p: CloneProgress,
        last: &std::sync::Mutex<(Option<Instant>, Option<orochi_core::ClonePhase>)>,
    ) {
        let phase = phase_of(p.step);
        let snapshot = {
            let mut m = lock(&self.clones);
            let Some(e) = m.get_mut(id) else { return };
            e.clone.phase = Some(phase);
            e.clone.message = p.message;
            e.clone.percent = p.percent;
            e.clone.clone()
        };
        let mut l = lock(last);
        let phase_changed = l.1 != Some(phase);
        if phase_changed
            || l.0
                .map(|t| t.elapsed() >= PROGRESS_INTERVAL)
                .unwrap_or(true)
        {
            *l = (Some(Instant::now()), Some(phase));
            drop(l);
            self.publish(Event::RepoCloneProgress {
                repo_id: id.clone(),
                clone: snapshot,
            });
        }
    }

    async fn finish_clone_ok(&self, repo: &Repo, info: &RepoInfo) {
        let slots = slots_of(&repo.id, info);
        let res: ApiResult<Repo> = async {
            // A restart may find slots a previous attempt already registered.
            let have = self.store.list_slots(&repo.id).await?;
            for s in slots
                .iter()
                .filter(|s| !have.iter().any(|h| h.name == s.name))
            {
                self.store.insert_slot(s).await?;
            }
            self.store
                .finish_repo_clone(&repo.id, &info.default_branch)
                .await?;
            Ok(self.store.get_repo(&repo.id).await?)
        }
        .await;
        let ready = match res {
            Ok(r) => r,
            Err(e) => {
                self.finish_clone_failed(repo, format!("registering the clone failed: {e}"))
                    .await;
                return;
            }
        };
        self.install_repo_hooks(&ready, &slots);
        let done = lock(&self.clones).remove(&repo.id).map(|e| e.done);
        self.publish(Event::RepoUpdated {
            repo: ready.clone(),
        });
        self.audit(
            "repo_added",
            Some(repo.id.as_str()),
            serde_json::json!({"remote_url": redact_url_userinfo(&repo.remote_url)}),
        )
        .await;
        let name = ready.full_name.clone().unwrap_or(ready.name.clone());
        self.publish(Event::Notification {
            kind: "repo_ready".into(),
            title: format!("Repo ready: {name}"),
            body: format!("{name} is cloned; start a task there."),
            route: "#/inbox".into(),
            priority: 3,
        });
        if let Some(d) = done {
            d.send_replace(Some(Ok(())));
        }
    }

    async fn finish_clone_failed(&self, repo: &Repo, msg: String) {
        tracing::warn!(repo = %repo.name, error = %msg, "clone failed");
        let (started_at, done) = match lock(&self.clones).remove(&repo.id) {
            Some(e) => (e.clone.started_at, Some(e.done)),
            None => (now(), None),
        };
        let failed = RepoClone {
            state: CloneState::Failed,
            phase: None,
            message: None,
            percent: None,
            error: Some(msg.clone()),
            started_at,
        };
        if let Err(e) = self.store.set_repo_clone(&repo.id, Some(&failed)).await {
            tracing::warn!(error = %e, "recording the clone failure failed");
        }
        self.publish(Event::RepoUpdated {
            repo: Repo {
                clone: Some(failed),
                ..repo.clone()
            },
        });
        let name = repo.full_name.clone().unwrap_or(repo.name.clone());
        self.publish(Event::Notification {
            kind: "repo_clone_failed".into(),
            title: format!("Repo clone failed: {name}"),
            body: msg.clone(),
            route: "#/inbox".into(),
            priority: 4,
        });
        if let Some(d) = done {
            d.send_replace(Some(Err(msg)));
        }
    }

    /// `POST /api/repos/:id/rename`: the repo's remote moved (renamed, transferred, another host).
    /// Points `origin` at `remote_url` and takes the names from it; tasks, worktrees and the
    /// clone's directory stay as they are. Refused unless the new remote answers.
    pub async fn rename_repo(&self, id: &RepoId, remote_url: &str) -> ApiResult<Repo> {
        let repo = self.store.get_repo(id).await?;
        let remote_url = remote_url.trim();
        if remote_url.is_empty() {
            return Err(ApiError::BadRequest("remote_url must not be empty".into()));
        }
        if lock(&self.clones).contains_key(id) || repo.clone.is_some() {
            return Err(ApiError::Conflict(
                "the repo is cloning (or its clone failed); it can only be renamed once ready"
                    .into(),
            ));
        }
        // Clients see the URL without credentials: sending that back changes nothing.
        let shown = redact_url_userinfo(remote_url);
        if remote_url == repo.remote_url || remote_url == redact_url_userinfo(&repo.remote_url) {
            return Ok(repo);
        }
        let spec = orochi_git::parse_remote_url(remote_url)?;
        self.check_remote_not_excluded(remote_url)?;
        let taken = |r: &Repo| r.id != *id && redact_url_userinfo(&r.remote_url) == shown;
        if self.store.list_repos().await?.iter().any(taken) {
            return Err(ApiError::Conflict(format!(
                "repo {shown} already registered"
            )));
        }
        if !repo.bare_path.is_dir() {
            return Err(ApiError::Conflict(format!(
                "the repo folder {} is missing",
                repo.root_path.display()
            )));
        }
        let check = orochi_git::check_remote(&repo.bare_path, remote_url);
        match tokio::time::timeout(REMOTE_CHECK_TIMEOUT, check).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                return Err(ApiError::BadRequest(format!("cannot read {shown}: {e}")));
            }
            Err(_) => {
                return Err(ApiError::BadRequest(format!(
                    "cannot read {shown}: no answer in time"
                )));
            }
        }
        orochi_git::set_origin_url(&repo.bare_path, remote_url).await?;
        if let Err(e) = self
            .store
            .rename_repo(id, remote_url, &spec.repo, &spec.full_name())
            .await
        {
            if let Err(e) = orochi_git::set_origin_url(&repo.bare_path, &repo.remote_url).await {
                tracing::warn!(repo = %id, error = %e, "restoring the old origin URL failed");
            }
            return Err(e.into());
        }
        let renamed = self.store.get_repo(id).await?;
        self.publish(Event::RepoUpdated {
            repo: renamed.clone(),
        });
        // Their PR links follow the repo's name.
        let tasks = self
            .store
            .list_tasks(&orochi_store::TaskFilter {
                include_done: true,
                archived: orochi_store::ArchivedFilter::All,
                repo_id: Some(id.clone()),
                ..Default::default()
            })
            .await?;
        for t in &tasks {
            self.emit_task_updated_quiet(&t.id).await;
        }
        self.publish(Event::InboxChanged);
        self.audit(
            "repo_renamed",
            Some(id.as_str()),
            serde_json::json!({"from": redact_url_userinfo(&repo.remote_url), "to": shown}),
        )
        .await;
        Ok(renamed)
    }

    /// `DELETE /api/repos/:id`: unregister a repo. Refused (409) while it clones or has tasks
    /// that are not archived; archived tasks are deleted with it only with `force`. The clone
    /// on disk is kept unless `delete_files` (only inside `repos_root`); a failed clone's
    /// partial directory is always cleaned.
    pub async fn remove_repo(&self, id: &RepoId, opts: RemoveRepo) -> ApiResult<()> {
        let repo = self.store.get_repo(id).await?;
        let failed = repo.clone.as_ref().map(|c| c.state) == Some(CloneState::Failed);
        if lock(&self.clones).contains_key(id) || (repo.clone.is_some() && !failed) {
            return Err(ApiError::Conflict(
                "the repo is still cloning; wait for it to finish".into(),
            ));
        }
        let tasks = self
            .store
            .list_tasks(&orochi_store::TaskFilter {
                archived: orochi_store::ArchivedFilter::All,
                repo_id: Some(id.clone()),
                ..Default::default()
            })
            .await?;
        let active = tasks.iter().filter(|t| t.archived_at.is_none()).count();
        if active > 0 {
            return Err(ApiError::Conflict(format!(
                "the repo has {active} task{} that {} not archived; archive or delete {} first",
                if active == 1 { "" } else { "s" },
                if active == 1 { "is" } else { "are" },
                if active == 1 { "it" } else { "them" },
            )));
        }
        if !tasks.is_empty() && !opts.force {
            let n = tasks.len();
            return Err(ApiError::Conflict(format!(
                "the repo has {n} archived task{}; removing it deletes {} (pass force)",
                if n == 1 { "" } else { "s" },
                if n == 1 { "it" } else { "them" },
            )));
        }
        let root = self.repos_root();
        let inside_root = |p: &Path| {
            let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
            let (p, r) = (canon(p), canon(&root));
            p != r && p.starts_with(&r)
        };
        if opts.delete_files && repo.root_path.exists() && !inside_root(&repo.root_path) {
            return Err(ApiError::BadRequest(format!(
                "{} is outside repos_root; not deleting it",
                repo.root_path.display()
            )));
        }
        self.store.delete_repo(id).await?;
        self.drop_trusted_default(id);
        // Its (archived) tasks went with the row (ON DELETE CASCADE).
        for t in &tasks {
            self.delete_task_attachments(&t.id).await;
            self.publish(Event::TaskRemoved {
                task_id: t.id.clone(),
            });
        }
        // Before the files go: deleting a large clone takes minutes, and the repo is gone already.
        self.publish(Event::RepoRemoved {
            repo_id: id.clone(),
        });
        self.publish(Event::InboxChanged);
        let mut deleted_files = false;
        if opts.delete_files && repo.root_path.exists() {
            // Checked again here: the check above was made before the awaits since.
            let (root, path) = (root.clone(), repo.root_path.clone());
            let removed = tokio::task::spawn_blocking(move || match within_root(&root, &path) {
                Some(p) => std::fs::remove_dir_all(p),
                None => Err(std::io::Error::other("it is no longer inside repos_root")),
            })
            .await
            .map_err(ApiError::internal)?;
            match removed {
                Ok(()) => deleted_files = true,
                Err(e) => tracing::warn!(path = %repo.root_path.display(), error = %e,
                    "deleting the repo's files failed"),
            }
        } else if failed && !orochi_git::is_complete_layout(&repo.root_path) {
            // Only a partial layout is ever deleted by default, and only inside its own root.
            orochi_git::cleanup_partial(&repo.root_path);
        }
        self.audit(
            "repo_removed",
            Some(id.as_str()),
            serde_json::json!({"remote_url": redact_url_userinfo(&repo.remote_url),
                "tasks_deleted": tasks.len(), "files_deleted": deleted_files}),
        )
        .await;
        Ok(())
    }

    /// The `starting` phase of a task created now on `repo_id`: `clone` while the repo clones,
    /// else `worktree` for a task that leases a slot up front, else `agent` (a plain task starts
    /// at the clone root; there is no worktree to prepare).
    pub(crate) async fn initial_start_phase(
        &self,
        repo_id: &RepoId,
        want_slot: bool,
    ) -> StartPhase {
        match self.store.find_repo(repo_id).await {
            Ok(Some(r)) if r.clone.is_some() => StartPhase::Clone,
            _ => Self::ready_start_phase(want_slot),
        }
    }

    /// The phase after the repo is ready (see [`Self::initial_start_phase`]).
    pub(crate) fn ready_start_phase(want_slot: bool) -> StartPhase {
        if want_slot {
            StartPhase::Worktree
        } else {
            StartPhase::Agent
        }
    }

    /// Wait until the task's repo has finished cloning. False (after recording the start
    /// failure) when the clone failed or the repo is gone.
    pub(crate) async fn await_repo_ready(
        self: &Arc<Self>,
        task: &orochi_core::Task,
        want_slot: bool,
    ) -> bool {
        loop {
            let repo = match self.store.find_repo(&task.repo_id).await {
                Ok(Some(r)) => r,
                Ok(None) => {
                    self.set_start_phase(&task.id, None).await;
                    self.fail_start(task, "the repo was removed".into()).await;
                    return false;
                }
                Err(e) => {
                    self.set_start_phase(&task.id, None).await;
                    self.fail_start(task, e.to_string()).await;
                    return false;
                }
            };
            let Some(clone) = repo.clone else {
                self.set_start_phase(&task.id, Some(Self::ready_start_phase(want_slot)))
                    .await;
                return true;
            };
            if clone.state == CloneState::Failed {
                self.set_start_phase(&task.id, None).await;
                let why = clone.error.unwrap_or_else(|| "unknown error".into());
                self.fail_start(task, format!("cloning the repo failed: {why}"))
                    .await;
                return false;
            }
            self.set_start_phase(&task.id, Some(StartPhase::Clone))
                .await;
            let rx = lock(&self.clones).get(&repo.id).map(|e| e.done.subscribe());
            match rx {
                Some(mut rx) => {
                    let outcome = loop {
                        if let Some(o) = rx.borrow_and_update().clone() {
                            break Some(o);
                        }
                        if rx.changed().await.is_err() {
                            break None;
                        }
                    };
                    if let Some(Err(msg)) = outcome {
                        self.set_start_phase(&task.id, None).await;
                        self.fail_start(task, format!("cloning the repo failed: {msg}"))
                            .await;
                        return false;
                    }
                    // Ready (or the sender vanished): re-read the row.
                }
                // Marked cloning but not running (yet): look again shortly.
                None => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    }

    /// Import bare layouts found under `path` (default: repos_root).
    pub async fn discover_repos(&self, path: Option<PathBuf>) -> ApiResult<(Vec<Repo>, usize)> {
        let root = path
            .map(|p| expand_home(&p))
            .unwrap_or_else(|| self.repos_root());
        let found = orochi_git::discover(&root).await?;
        let known = self.store.list_repos().await?;
        let mut imported = Vec::new();
        let mut already = 0;
        for info in found {
            // Roots of repos still cloning (or failed) are theirs, whatever is on disk yet.
            let dup = known
                .iter()
                .chain(imported.iter())
                .any(|r| r.root_path == info.root_path || r.remote_url == info.remote_url);
            if dup {
                already += 1;
                continue;
            }
            // Slots already on disk count as they are; no more than the limit are created.
            let pool = info
                .config
                .pool_size
                .min(MAX_POOL_SIZE)
                .max(info.slots.len() as u32);
            let (repo, _) = self.persist_repo(&info, pool).await?;
            imported.push(repo);
        }
        Ok((imported, already))
    }
}

fn fresh_clone() -> RepoClone {
    RepoClone {
        state: CloneState::Cloning,
        phase: None,
        message: None,
        percent: None,
        error: None,
        started_at: now(),
    }
}

/// `p` with its parent directory resolved, if that is `root` or inside it and `p` is not `root`
/// itself. Act on the result at once, with no await in between: an earlier check says nothing
/// about what a path component points at now. A symlink at `p` is not followed.
pub(crate) fn within_root(root: &Path, p: &Path) -> Option<PathBuf> {
    let root = std::fs::canonicalize(root).ok()?;
    let parent = std::fs::canonicalize(p.parent()?).ok()?;
    let out = parent.join(p.file_name()?);
    (parent.starts_with(&root) && out != root).then_some(out)
}

#[cfg(test)]
mod within_tests {
    use super::*;

    #[test]
    fn within_root_resolves_symlinked_parents() {
        let tmp = tempfile::tempdir().unwrap();
        let (root, outside) = (tmp.path().join("root"), tmp.path().join("outside"));
        std::fs::create_dir_all(root.join("a/repo")).unwrap();
        std::fs::create_dir_all(outside.join("repo")).unwrap();
        let real = std::fs::canonicalize(&root).unwrap();
        assert_eq!(
            within_root(&root, &root.join("a/repo")),
            Some(real.join("a/repo"))
        );
        assert_eq!(within_root(&root, &root), None);
        assert_eq!(within_root(&root, &outside.join("repo")), None);
        // A parent swapped for a link leading out.
        std::fs::rename(root.join("a"), root.join("old-a")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("a")).unwrap();
        assert_eq!(within_root(&root, &root.join("a/repo")), None);
        // A link at the path itself is named, not followed.
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        assert_eq!(
            within_root(&root, &root.join("link")),
            Some(real.join("link"))
        );
    }
}
