//! `POST /api/repos/:id/move`: move a registered repo's clone (`.bare/`, `wt/*`, `.orochi/`) to
//! another directory under `repos_root`, e.g. to adopt `repos_layout = "flat"`.
//!
//! The directory is renamed (never copied), git's worktree links are repaired, the repo and slot
//! paths are updated in one transaction, and Claude Code's per-directory session history
//! (`<claude config>/projects/<cwd slug>`) is renamed along, so sessions in the moved checkouts
//! still `--resume`. Refused while a session of the repo is busy; idle session processes are
//! reaped first (they resume in the new place on the next message).

use crate::error::{ApiError, ApiResult};
use crate::repos::expand_home;
use crate::state::{lock, AppState};
use crate::supervisor::ExitMode;
use orochi_core::config::ReposLayout;
use orochi_core::{Event, Repo, RepoId, RepoMove, SlotId, Task, TaskId};
use orochi_harness::tmux::transcript::project_slug;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// Options of [`AppState::move_repo`].
#[derive(Debug, Clone, Default)]
pub struct MoveRepo {
    /// Target directory; `None` = where the current `repos_layout` would put the repo.
    pub path: Option<PathBuf>,
    /// Move even when slots are leased by plain `claude` sessions (they keep the old path).
    pub force: bool,
    /// Only validate and report the target.
    pub dry_run: bool,
}

/// `p` with symlinks resolved as far as it exists (the missing tail appended as is), so paths
/// can be compared whatever spelling they were stored with (macOS `/var` vs `/private/var`).
fn resolved(p: &Path) -> PathBuf {
    let mut base = p.to_path_buf();
    let mut tail = Vec::new();
    while !base.exists() {
        match (base.file_name().map(|n| n.to_os_string()), base.parent()) {
            (Some(n), Some(parent)) => {
                tail.push(n);
                base = parent.to_path_buf();
            }
            _ => return p.to_path_buf(),
        }
    }
    let mut out = std::fs::canonicalize(&base).unwrap_or(base);
    for n in tail.into_iter().rev() {
        out.push(n);
    }
    out
}

/// `p` itself or its nearest ancestor that exists.
fn nearest_existing(p: &Path) -> Option<&Path> {
    p.ancestors().find(|a| a.exists())
}

/// Whether `src` and the place `dst` would be created in are on different filesystems
/// (`st_dev` differs), so a rename cannot work. `false` when either cannot be inspected.
#[cfg(unix)]
fn crosses_devices(src: &Path, dst: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let dev = |p: &Path| std::fs::metadata(p).map(|m| m.dev()).ok();
    match (dev(src), nearest_existing(dst).and_then(dev)) {
        (Some(a), Some(b)) => a != b,
        _ => false,
    }
}

#[cfg(not(unix))]
fn crosses_devices(_src: &Path, _dst: &Path) -> bool {
    false
}

/// The topmost missing ancestor of `dir` (what `create_dir_all(dir)` creates), if any.
fn first_missing(dir: &Path) -> Option<PathBuf> {
    let mut top = None;
    let mut cur = Some(dir);
    while let Some(d) = cur {
        if d.exists() {
            break;
        }
        top = Some(d.to_path_buf());
        cur = d.parent();
    }
    top
}

/// Remove the empty directories `create_dir_all` made: `dir` and its parents up to `top`.
fn remove_created(dir: &Path, top: &Option<PathBuf>) {
    let Some(top) = top else { return };
    let mut cur = Some(dir);
    while let Some(d) = cur {
        if std::fs::remove_dir(d).is_err() || d == top {
            break;
        }
        cur = d.parent();
    }
}

/// Move what is in directory `src` into the existing directory `dst`: directories on both sides
/// are merged (every project dir has a `memory/`, often empty), and a file already there with the
/// same content is dropped. Files that differ stay in `src` and are added to `kept`; emptied
/// directories are removed. Symlinks are moved as they are, never followed.
fn merge_dir(src: &Path, dst: &Path, kept: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(src) else {
        kept.push(src.to_path_buf());
        return;
    };
    for e in rd.flatten() {
        let (from, to) = (e.path(), dst.join(e.file_name()));
        let Ok(there) = std::fs::symlink_metadata(&to) else {
            if std::fs::rename(&from, &to).is_err() {
                kept.push(from);
            }
            continue;
        };
        let here = e.file_type();
        if there.is_dir() && here.as_ref().is_ok_and(|t| t.is_dir()) {
            merge_dir(&from, &to, kept);
            continue;
        }
        let same = there.is_file()
            && here.is_ok_and(|t| t.is_file())
            && matches!((std::fs::read(&from), std::fs::read(&to)), (Ok(a), Ok(b)) if a == b);
        if !same || std::fs::remove_file(&from).is_err() {
            kept.push(from);
        }
    }
    // Fails, as it should, while something was kept.
    let _ = std::fs::remove_dir(src);
}

/// Rename `<config>/projects/<old>` to `<new>` for each slug pair; when `<new>` exists already
/// the two are merged ([`merge_dir`]). Best effort: problems become warnings. Returns how many
/// project dirs were moved.
pub(crate) fn migrate_claude_projects(
    config_dir: &Path,
    pairs: &[(String, String)],
    warnings: &mut Vec<String>,
) -> u32 {
    let projects = config_dir.join("projects");
    let mut n = 0;
    for (old, new) in pairs {
        if old == new {
            continue;
        }
        let src = projects.join(old);
        if !src.is_dir() {
            continue;
        }
        let dst = projects.join(new);
        if !dst.exists() {
            match std::fs::rename(&src, &dst) {
                Ok(()) => n += 1,
                Err(e) => warnings.push(format!(
                    "could not rename Claude project dir {} to {}: {e}",
                    src.display(),
                    dst.display()
                )),
            }
            continue;
        }
        let mut kept = Vec::new();
        merge_dir(&src, &dst, &mut kept);
        if !kept.is_empty() {
            let names: Vec<String> = kept.iter().map(|p| p.display().to_string()).collect();
            warnings.push(format!(
                "Claude's files of both directories were merged into {}, except these, which differ there and were left in place: {}",
                dst.display(),
                names.join(", ")
            ));
        }
        n += 1;
    }
    n
}

fn task_list(tasks: &[&Task]) -> String {
    tasks
        .iter()
        .map(|t| format!("{} ({})", t.title, t.id))
        .collect::<Vec<_>>()
        .join(", ")
}

fn busy() -> ApiError {
    ApiError::Conflict(
        "another worktree or session operation is in progress; try again in a moment".into(),
    )
}

impl AppState {
    /// Where the current `repos_layout` would put `repo` (its own path counts as free, so a repo
    /// already in place maps to itself).
    pub(crate) async fn default_move_target(&self, repo: &Repo) -> ApiResult<PathBuf> {
        let root = self.repos_root();
        Ok(match self.config().repos_layout {
            ReposLayout::Host => orochi_git::plan_repo(&repo.remote_url, &root)?.root_path,
            ReposLayout::Flat => {
                let known = self.store.list_repos().await?;
                let own = resolved(&repo.root_path);
                let taken = |p: &Path| {
                    if resolved(p) == own {
                        return false;
                    }
                    p.exists() || known.iter().any(|r| r.id != repo.id && r.root_path == p)
                };
                orochi_git::plan_repo_flat(&repo.remote_url, &root, taken)?.root_path
            }
        })
    }

    /// Validate `target` for `repo`: absolute, no `..`, strictly under `repos_root`, not inside
    /// the repo itself, not overlapping another repo, and empty or missing.
    async fn check_move_target(&self, repo: &Repo, target: &Path) -> ApiResult<()> {
        if !target.is_absolute() {
            return Err(ApiError::BadRequest(format!(
                "{} is not an absolute path",
                target.display()
            )));
        }
        if target
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        {
            return Err(ApiError::BadRequest(format!(
                "{} must not contain `..`",
                target.display()
            )));
        }
        let root = resolved(&self.repos_root());
        let t = resolved(target);
        if t == root || !t.starts_with(&root) {
            return Err(ApiError::BadRequest(format!(
                "{} is outside repos_root ({}); repos can only be moved within it",
                target.display(),
                root.display()
            )));
        }
        let own = resolved(&repo.root_path);
        if t != own && t.starts_with(&own) {
            return Err(ApiError::BadRequest(format!(
                "{} is inside the repo itself",
                target.display()
            )));
        }
        for r in self.store.list_repos().await? {
            if r.id == repo.id {
                continue;
            }
            let o = resolved(&r.root_path);
            if t == o || t.starts_with(&o) || o.starts_with(&t) {
                return Err(ApiError::Conflict(format!(
                    "{} overlaps the directory of repo {} ({})",
                    target.display(),
                    r.full_name.as_deref().unwrap_or(&r.name),
                    r.root_path.display()
                )));
            }
        }
        if repo.root_path.exists() && crosses_devices(&repo.root_path, target) {
            return Err(ApiError::BadRequest(format!(
                "{} is on another filesystem than {} (cross-device); orochi only renames, it does not copy a repo across devices. Pick a target on the same filesystem",
                target.display(),
                repo.root_path.display()
            )));
        }
        if t != own {
            if let Ok(meta) = std::fs::symlink_metadata(target) {
                let empty_dir = meta.is_dir()
                    && std::fs::read_dir(target)
                        .map(|mut rd| rd.next().is_none())
                        .unwrap_or(false);
                if !empty_dir {
                    return Err(ApiError::Conflict(format!(
                        "{} already exists",
                        target.display()
                    )));
                }
            }
        }
        Ok(())
    }

    /// The repo's tasks whose session is busy (mid-turn, holding queued input, running
    /// sub-work, waiting on a permission) or still starting; and those with an idle process.
    async fn sessions_of(&self, tasks: &[Task]) -> (Vec<TaskId>, Vec<TaskId>) {
        let (mut busy, mut idle) = (Vec::new(), Vec::new());
        for t in tasks {
            if lock(&self.activating).contains_key(&t.id) {
                busy.push(t.id.clone());
                continue;
            }
            let Some(h) = self.session_handle(&t.id) else {
                continue;
            };
            let pending = self
                .store
                .list_pending_permissions_for_task(&t.id)
                .await
                .map(|p| !p.is_empty())
                .unwrap_or(true);
            if h.running()
                || h.has_held()
                || pending
                || self.store.with_subwork(&t.id, |s| s.any_running())
            {
                busy.push(t.id.clone());
            } else {
                idle.push(t.id.clone());
            }
        }
        (busy, idle)
    }

    /// `POST /api/repos/:id/move`.
    pub async fn move_repo(self: &Arc<Self>, id: &RepoId, opts: MoveRepo) -> ApiResult<RepoMove> {
        let repo = self.store.get_repo(id).await?;
        if lock(&self.clones).contains_key(id) || repo.clone.is_some() {
            return Err(ApiError::Conflict(
                "the repo is cloning (or its clone failed); it can only be moved once ready".into(),
            ));
        }
        let target = match &opts.path {
            Some(p) => expand_home(p),
            None => self.default_move_target(&repo).await?,
        };
        let result = |repo: Repo, moved: bool| RepoMove {
            from: repo.root_path.clone(),
            to: target.clone(),
            repo,
            moved,
            dry_run: opts.dry_run,
            claude_projects_moved: 0,
            warnings: Vec::new(),
        };
        if resolved(&target) == resolved(&repo.root_path) {
            // Already there (whatever the spelling): `to` is the stored path.
            return Ok(RepoMove {
                to: repo.root_path.clone(),
                ..result(repo, false)
            });
        }
        self.check_move_target(&repo, &target).await?;
        if !repo.root_path.is_dir() {
            return Err(ApiError::Conflict(format!(
                "{} does not exist; nothing to move",
                repo.root_path.display()
            )));
        }
        let tasks = self
            .store
            .list_tasks(&orochi_store::TaskFilter {
                include_done: true,
                archived: orochi_store::ArchivedFilter::All,
                repo_id: Some(id.clone()),
                ..Default::default()
            })
            .await?;
        let check_busy = |busy: &[TaskId]| -> ApiResult<()> {
            if busy.is_empty() {
                return Ok(());
            }
            let list: Vec<&Task> = tasks.iter().filter(|t| busy.contains(&t.id)).collect();
            Err(ApiError::Conflict(format!(
                "{} task{} of this repo {} a session at work: {}; wait until {} idle",
                list.len(),
                if list.len() == 1 { "" } else { "s" },
                if list.len() == 1 { "has" } else { "have" },
                task_list(&list),
                if list.len() == 1 { "it is" } else { "they are" },
            )))
        };
        let external = self.store.external_slot_leases(id).await?;
        if !external.is_empty() && !opts.force {
            let names: Vec<String> = external
                .iter()
                .map(|(slot, sess)| format!("wt/{slot} (claude session {sess})"))
                .collect();
            return Err(ApiError::Conflict(format!(
                "slots leased by plain claude sessions: {}; pass force to move anyway (those sessions keep working in the old path until restarted)",
                names.join(", ")
            )));
        }
        let (busy_now, _) = self.sessions_of(&tasks).await;
        check_busy(&busy_now)?;
        if opts.dry_run {
            return Ok(result(repo, false));
        }

        // Nothing may lease, trim, refresh `wt/main` or spawn in this repo meanwhile. try_lock:
        // waiting while holding the others could deadlock with an operation taking them in
        // another order.
        let _enter = self.enter_lock.try_lock().map_err(|_| busy())?;
        let _queue = self.queue_lock.try_lock().map_err(|_| busy())?;
        let _main = self.main_lock.try_lock().map_err(|_| busy())?;
        if lock(&self.acquiring).get(id).is_some_and(|n| *n > 0) {
            return Err(busy());
        }
        let (busy_now, idle) = self.sessions_of(&tasks).await;
        check_busy(&busy_now)?;
        // Idle processes go away as on the idle reap; they resume in the new place.
        for t in &idle {
            if let Some(h) = self.session_handle(t) {
                tracing::info!(task = %t, "repo move: reaping idle session");
                self.shutdown_session(&h, ExitMode::Reap).await;
            }
        }
        let _spawn = self.spawn_lock.try_lock().map_err(|_| busy())?;
        if let Some(t) = tasks.iter().find(|t| self.session_handle(&t.id).is_some()) {
            return Err(ApiError::Conflict(format!(
                "task {} ({}) started a session meanwhile; try again",
                t.title, t.id
            )));
        }
        self.relocate(&repo, &target, &tasks).await
    }

    /// The move itself, under the locks of [`Self::move_repo`]; rolls the directory back when a
    /// step before the database update fails.
    async fn relocate(
        self: &Arc<Self>,
        repo: &Repo,
        target: &Path,
        tasks: &[Task],
    ) -> ApiResult<RepoMove> {
        let old_root = repo.root_path.clone();
        let old_bare = repo.bare_path.clone();
        let new_bare = orochi_git::rebase_path(&old_bare, &old_root, target)
            .unwrap_or_else(|| target.join(".bare"));
        let slots = self.store.list_slots(&repo.id).await?;
        let worktrees = orochi_git::registered_worktrees(&old_bare);
        let new_worktrees: Vec<PathBuf> = worktrees
            .iter()
            .filter_map(|w| orochi_git::rebase_path(w, &old_root, target))
            .collect();
        let old_worktrees: Vec<PathBuf> = worktrees
            .iter()
            .filter(|w| orochi_git::rebase_path(w, &old_root, target).is_some())
            .cloned()
            .collect();
        let slot_paths: Vec<(SlotId, PathBuf)> = slots
            .iter()
            .filter_map(|s| {
                orochi_git::rebase_path(&s.path, &old_root, target).map(|p| (s.id.clone(), p))
            })
            .collect();
        // Claude names its per-cwd history after the resolved directory; take the old names
        // while the directories still exist.
        let mut dirs: Vec<(PathBuf, PathBuf)> = vec![(old_root.clone(), target.to_path_buf())];
        dirs.extend(
            old_worktrees
                .iter()
                .cloned()
                .zip(new_worktrees.iter().cloned()),
        );
        dirs.extend(slots.iter().filter_map(|s| {
            orochi_git::rebase_path(&s.path, &old_root, target).map(|p| (s.path.clone(), p))
        }));
        dirs.sort();
        dirs.dedup();
        let old_slugs: Vec<(String, PathBuf)> = dirs
            .iter()
            .filter(|(old, _)| old.is_dir())
            .map(|(old, new)| (project_slug(old), new.clone()))
            .collect();

        let watched: Vec<TaskId> = tasks
            .iter()
            .filter(|t| lock(&self.watchers).contains_key(&t.id))
            .map(|t| t.id.clone())
            .collect();
        for t in &watched {
            self.stop_watcher(t);
        }

        let parent = target
            .parent()
            .ok_or_else(|| ApiError::BadRequest(format!("{} has no parent", target.display())))?;
        let repos_root = self.repos_root();
        let created = first_missing(parent);
        let target_was_empty_dir = target.is_dir();
        let undo_dirs = || {
            remove_created(parent, &created);
            if target_was_empty_dir {
                let _ = std::fs::create_dir(target);
            }
        };
        let step: ApiResult<()> = async {
            std::fs::create_dir_all(parent).map_err(|e| {
                ApiError::BadRequest(format!("cannot create {}: {e}", parent.display()))
            })?;
            if target_was_empty_dir {
                std::fs::remove_dir(target).map_err(|e| {
                    ApiError::BadRequest(format!("cannot replace {}: {e}", target.display()))
                })?;
            }
            // Checked again here: `check_move_target` ran before the awaits since.
            let dst = crate::repos::within_root(&repos_root, target).ok_or_else(|| {
                ApiError::BadRequest(format!(
                    "{} is no longer inside repos_root",
                    target.display()
                ))
            })?;
            std::fs::rename(&old_root, &dst).map_err(|e| {
                if e.kind() == std::io::ErrorKind::CrossesDevices {
                    ApiError::BadRequest(format!(
                        "{} is on another filesystem than {}; orochi only renames, it does not copy a repo across devices",
                        target.display(),
                        old_root.display()
                    ))
                } else {
                    ApiError::BadRequest(format!(
                        "moving {} to {} failed: {e}",
                        old_root.display(),
                        target.display()
                    ))
                }
            })
        }
        .await;
        if let Err(e) = step {
            undo_dirs();
            self.restart_watchers(&watched).await;
            return Err(e);
        }

        let (old_root_ref, watched_ref, old_wt_ref) = (&old_root, &watched, &old_worktrees);
        let roll_back = |why: String| async move {
            let back = std::fs::rename(target, old_root_ref);
            let repaired = match &back {
                Ok(()) => orochi_git::repair_worktrees(&old_bare, old_wt_ref)
                    .await
                    .err(),
                Err(_) => None,
            };
            undo_dirs();
            self.restart_watchers(watched_ref).await;
            match (back, repaired) {
                (Ok(()), None) => ApiError::Internal(format!("{why}; the move was rolled back")),
                (Ok(()), Some(e)) => ApiError::Internal(format!(
                    "{why}; the directory was moved back but `git worktree repair` failed there too: {e}"
                )),
                (Err(e), _) => ApiError::Internal(format!(
                    "{why}; moving it back failed too ({e}): the repo is now at {} while orochi still records {}",
                    target.display(),
                    old_root_ref.display()
                )),
            }
        };
        if !new_worktrees.is_empty() {
            if let Err(e) = orochi_git::repair_worktrees(&new_bare, &new_worktrees).await {
                return Err(roll_back(format!("git worktree repair failed: {e}")).await);
            }
        }
        if let Err(e) = self
            .store
            .relocate_repo(&repo.id, target, &new_bare, &slot_paths)
            .await
        {
            return Err(roll_back(format!("updating the database failed: {e}")).await);
        }

        // Done; the rest is best effort.
        let mut warnings = Vec::new();
        let pairs: Vec<(String, String)> = old_slugs
            .into_iter()
            .map(|(old, new)| (old, project_slug(&new)))
            .collect();
        let claude_projects_moved = match self.user_claude_dir() {
            Some(dir) => migrate_claude_projects(&dir, &pairs, &mut warnings),
            None => {
                warnings.push(
                    "no Claude config dir found; sessions in the moved checkouts may not resume"
                        .into(),
                );
                0
            }
        };
        let moved = self.store.get_repo(&repo.id).await?;
        let new_slots = self.store.list_slots(&repo.id).await?;
        for (s, _) in &slot_paths {
            if let Some(slot) = new_slots.iter().find(|n| n.id == *s) {
                if slot.path.exists() && !orochi_git::is_worktree_root(&slot.path).await {
                    warnings.push(format!(
                        "{} is not a working git worktree after the move",
                        slot.path.display()
                    ));
                }
            }
        }
        // The hooks do not embed repo paths; reinstalling just keeps them current.
        self.install_clone_hooks(&moved, &moved.root_path);
        for s in new_slots.iter().filter(|s| s.path.exists()) {
            self.install_clone_hooks(&moved, &s.path);
        }
        self.restart_watchers(&watched).await;
        for w in &warnings {
            tracing::warn!(repo = %moved.name, "repo move: {w}");
        }
        self.publish(Event::RepoUpdated {
            repo: moved.clone(),
        });
        for t in tasks {
            self.emit_task_updated_quiet(&t.id).await;
        }
        self.audit(
            "repo_moved",
            Some(repo.id.as_str()),
            serde_json::json!({"from": old_root, "to": target,
                "claude_projects_moved": claude_projects_moved}),
        )
        .await;
        Ok(RepoMove {
            repo: moved,
            from: old_root,
            to: target.to_path_buf(),
            moved: true,
            dry_run: false,
            claude_projects_moved,
            warnings,
        })
    }

    async fn restart_watchers(self: &Arc<Self>, tasks: &[TaskId]) {
        for t in tasks {
            let (Ok(task), Ok(Some(slot))) = (
                self.store.get_task(t).await,
                self.store.slot_for_task(t).await,
            ) else {
                continue;
            };
            self.start_watcher(&task, &slot).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrate_renames_or_merges_project_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("projects");
        std::fs::create_dir_all(p.join("-old-a")).unwrap();
        std::fs::write(p.join("-old-a/s1.jsonl"), "x").unwrap();
        std::fs::create_dir_all(p.join("-old-b")).unwrap();
        std::fs::write(p.join("-old-b/s2.jsonl"), "x").unwrap();
        std::fs::write(p.join("-old-b/same.jsonl"), "old").unwrap();
        std::fs::create_dir_all(p.join("-new-b")).unwrap();
        std::fs::write(p.join("-new-b/same.jsonl"), "new").unwrap();
        let mut w = Vec::new();
        let pairs = vec![
            ("-old-a".to_string(), "-new-a".to_string()),
            ("-old-b".to_string(), "-new-b".to_string()),
            ("-missing".to_string(), "-new-c".to_string()),
        ];
        assert_eq!(migrate_claude_projects(tmp.path(), &pairs, &mut w), 2);
        assert!(p.join("-new-a/s1.jsonl").is_file());
        assert!(!p.join("-old-a").exists());
        assert!(p.join("-new-b/s2.jsonl").is_file());
        assert_eq!(
            std::fs::read_to_string(p.join("-new-b/same.jsonl")).unwrap(),
            "new"
        );
        assert!(p.join("-old-b/same.jsonl").is_file());
        assert_eq!(w.len(), 1, "{w:?}");
    }

    /// Every project dir has a `memory/`: two of them merge, and only real clashes are reported.
    #[test]
    fn migrate_merges_memory_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("projects");
        for d in ["-old/memory", "-new/memory", "-old2/memory", "-new2/memory"] {
            std::fs::create_dir_all(p.join(d)).unwrap();
        }
        std::fs::write(p.join("-old/memory/note.md"), "mine").unwrap();
        std::fs::write(p.join("-old/memory/same.md"), "same").unwrap();
        std::fs::write(p.join("-new/memory/same.md"), "same").unwrap();
        std::fs::write(p.join("-old2/memory/MEMORY.md"), "one").unwrap();
        std::fs::write(p.join("-new2/memory/MEMORY.md"), "two").unwrap();
        let pair = |a: &str, b: &str| vec![(a.to_string(), b.to_string())];
        let mut w = Vec::new();
        migrate_claude_projects(tmp.path(), &pair("-old", "-new"), &mut w);
        assert!(w.is_empty(), "{w:?}");
        assert!(!p.join("-old").exists());
        let note = std::fs::read_to_string(p.join("-new/memory/note.md")).unwrap();
        assert_eq!(note, "mine");

        migrate_claude_projects(tmp.path(), &pair("-old2", "-new2"), &mut w);
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("-old2/memory/MEMORY.md"), "{w:?}");
        let read = |f: &str| std::fs::read_to_string(p.join(f)).unwrap();
        assert_eq!(read("-old2/memory/MEMORY.md"), "one");
        assert_eq!(read("-new2/memory/MEMORY.md"), "two");
    }

    #[test]
    fn crosses_devices_looks_at_the_nearest_existing_ancestor() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(!crosses_devices(tmp.path(), &tmp.path().join("a/b/c")));
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let dev = |p: &Path| std::fs::metadata(p).unwrap().dev();
            let other = Path::new("/dev");
            assert_eq!(
                crosses_devices(tmp.path(), &other.join("orochi-missing/x")),
                dev(tmp.path()) != dev(other)
            );
        }
    }

    #[test]
    fn resolved_keeps_missing_tail() {
        let tmp = tempfile::tempdir().unwrap();
        let canon = std::fs::canonicalize(tmp.path()).unwrap();
        assert_eq!(resolved(&tmp.path().join("a/b")), canon.join("a/b"));
    }

    #[test]
    fn remove_created_stops_at_the_top_it_made() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("x/y/z");
        let top = first_missing(&dir);
        assert_eq!(top.as_deref(), Some(tmp.path().join("x").as_path()));
        std::fs::create_dir_all(&dir).unwrap();
        remove_created(&dir, &top);
        assert!(!tmp.path().join("x").exists());
        assert!(tmp.path().exists());
    }
}
