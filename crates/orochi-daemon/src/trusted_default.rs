//! The default branch as the daemon fetched it itself, in `<data dir>/trusted-default/<repo>/`:
//! where the hooks it runs for a session without hooks of its own (Codex) come from. Those run
//! outside the session's sandbox, so their source must be out of its reach: `.bare/` and `wt/main`
//! are not (see [`orochi_git::fetch_trusted`]), while this directory is denied to it
//! ([`crate::protected_paths_for`]).
//!
//! `repo.git` is the fetched repository, `<sha>/` a checkout of one commit (made only when its
//! settings have command hooks, the previous one kept for hooks still running) and `current`
//! the commit in use.

use crate::state::{lock, AppState};
use orochi_core::transcript::SystemLevel;
use orochi_core::{Repo, RepoId, SessionId, TaskId};
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(crate) const DIR: &str = "trusted-default";
const SETTINGS: &str = ".claude/settings.json";
/// A copy older than this is updated in the background when next used.
const REFRESH_EVERY: Duration = Duration::from_secs(180);
/// Without a copy, a failed fetch is not tried again for this long.
const RETRY_EVERY: Duration = Duration::from_secs(30);
const FETCH_TIMEOUT: Duration = Duration::from_secs(120);

/// The default branch at one commit.
#[derive(Debug)]
pub(crate) struct Snapshot {
    sha: String,
    /// Its checkout and `.claude/settings.json`; `None`: the branch has no command hooks.
    pub(crate) hooks: Option<(PathBuf, Value)>,
}

#[derive(Default)]
pub(crate) struct Tracked {
    current: Mutex<Option<Arc<Snapshot>>>,
    /// Held while fetching; when it was last tried.
    fetched: Arc<tokio::sync::Mutex<Option<Instant>>>,
    /// Tasks told that there is no copy.
    told: Mutex<HashSet<TaskId>>,
}

/// Does a settings document have a hook the daemon would run?
fn has_command_hooks(settings: &Value) -> bool {
    crate::repo_hooks::events_in(settings).iter().any(|event| {
        settings["hooks"][event]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|g| g["hooks"].as_array().into_iter().flatten())
            .any(|h| h["type"].as_str().unwrap_or("command") == "command")
    })
}

/// The snapshot of commit `sha`, its checkout made if missing.
async fn snapshot(dir: &Path, sha: String) -> orochi_git::Result<Snapshot> {
    let git = dir.join("repo.git");
    let settings = orochi_git::trusted_file(&git, &sha, SETTINGS)
        .await?
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .filter(has_command_hooks);
    let Some(settings) = settings else {
        return Ok(Snapshot { sha, hooks: None });
    };
    let checkout = dir.join(&sha);
    // Written last: a checkout cut short is made again.
    let complete = dir.join(format!("{sha}.complete"));
    if !complete.is_file() || !checkout.is_dir() {
        let _ = std::fs::remove_file(&complete);
        orochi_git::check_out_trusted(&git, &sha, &checkout).await?;
        std::fs::write(&complete, "")?;
    }
    Ok(Snapshot {
        sha,
        hooks: Some((checkout, settings)),
    })
}

/// Remove checkouts other than those of `keep`.
async fn prune(dir: &Path, keep: &[&str]) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_sha = name.len() >= 40 && name.bytes().all(|b| b.is_ascii_hexdigit());
        if is_sha && !keep.contains(&name.as_str()) {
            let _ = std::fs::remove_file(dir.join(format!("{name}.complete")));
            if let Err(e) =
                orochi_git::remove_trusted_checkout(&dir.join("repo.git"), &entry.path()).await
            {
                tracing::warn!(path = %entry.path().display(), error = %e,
                    "removing an old default branch checkout failed");
            }
        }
    }
}

/// Fetch the default branch and move `tracked` to it. A failure keeps what there was.
async fn update(tracked: &Tracked, dir: &Path, repo: &Repo) {
    let fetch = async {
        let git = dir.join("repo.git");
        let fetched =
            orochi_git::fetch_trusted(&git, &repo.remote_url, &repo.default_branch).await?;
        let previous = lock(&tracked.current).clone();
        let Some(sha) = fetched else {
            // A repository without commits has no hooks. One that had the branch keeps what
            // was last fetched.
            if previous.is_none() {
                *lock(&tracked.current) = Some(Arc::new(Snapshot {
                    sha: String::new(),
                    hooks: None,
                }));
            }
            return Ok(());
        };
        if previous.as_ref().is_some_and(|p| p.sha == sha) {
            return Ok(());
        }
        let next = Arc::new(snapshot(dir, sha).await?);
        std::fs::write(dir.join("current"), &next.sha)?;
        let keep = [
            next.sha.as_str(),
            previous.as_ref().map_or("", |p| p.sha.as_str()),
        ];
        prune(dir, &keep).await;
        *lock(&tracked.current) = Some(next);
        Ok::<_, orochi_git::GitError>(())
    };
    match tokio::time::timeout(FETCH_TIMEOUT, fetch).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::warn!(repo = %repo.id, error = %e,
            "fetching the default branch for its hooks failed"),
        Err(_) => tracing::warn!(repo = %repo.id,
            "fetching the default branch for its hooks timed out"),
    }
}

impl AppState {
    /// `<data dir>/trusted-default`.
    pub(crate) fn trusted_defaults_dir(&self) -> PathBuf {
        self.info.data_dir.join(DIR)
    }

    fn tracked_default(&self, repo: &RepoId) -> Arc<Tracked> {
        lock(&self.trusted_defaults)
            .entry(repo.clone())
            .or_default()
            .clone()
    }

    /// Tell a task, once, that the daemon has no copy to run its repo's hooks from.
    pub(crate) async fn note_no_trusted_default(
        &self,
        repo: &RepoId,
        task: &TaskId,
        session: &SessionId,
    ) {
        if !lock(&self.tracked_default(repo).told).insert(task.clone()) {
            return;
        }
        let text = "orochi could not fetch this repository's default branch, so none of its hooks \
                    are running for this session."
            .to_string();
        self.system_note(task, Some(session), SystemLevel::Warning, text)
            .await;
    }

    /// Forget a removed repository's copy.
    pub(crate) fn drop_trusted_default(&self, repo: &RepoId) {
        lock(&self.trusted_defaults).remove(repo);
        let dir = self.trusted_defaults_dir().join(repo.as_str());
        if let Err(e) = std::fs::remove_dir_all(&dir) {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(path = %dir.display(), error = %e,
                    "removing a default branch checkout failed");
            }
        }
    }

    /// The default branch of `repo` as last fetched. Without a copy yet, fetches one first;
    /// with one, it is returned at once and updated in the background when old. `None`: it has
    /// never been fetched and cannot be now.
    pub(crate) async fn trusted_default(&self, repo: &Repo) -> Option<Arc<Snapshot>> {
        let tracked = self.tracked_default(&repo.id);
        let dir = self.trusted_defaults_dir().join(repo.id.as_str());
        let current = lock(&tracked.current).clone();
        if let Some(current) = current {
            if let Ok(mut last) = tracked.fetched.clone().try_lock_owned() {
                if last.is_none_or(|t| t.elapsed() >= REFRESH_EVERY) {
                    *last = Some(Instant::now());
                    let (tracked, repo) = (tracked.clone(), repo.clone());
                    tokio::spawn(async move {
                        update(&tracked, &dir, &repo).await;
                        drop(last);
                    });
                }
            }
            return Some(current);
        }
        let mut last = tracked.fetched.lock().await;
        let empty = lock(&tracked.current).is_none();
        // Left by an earlier run of the daemon; updated when next used.
        if empty {
            if let Ok(sha) = std::fs::read_to_string(dir.join("current")) {
                if let Ok(s) = snapshot(&dir, sha.trim().to_string()).await {
                    *lock(&tracked.current) = Some(Arc::new(s));
                }
            }
        }
        let empty = lock(&tracked.current).is_none();
        if empty && last.is_none_or(|t| t.elapsed() >= RETRY_EVERY) {
            update(&tracked, &dir, repo).await;
            *last = Some(Instant::now());
        }
        let current = lock(&tracked.current).clone();
        current
    }
}
