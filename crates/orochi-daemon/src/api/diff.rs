use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::Json;
use orochi_core::{Task, TaskId};
use orochi_git::DiffSide;
use serde_json::{json, Value};
use std::path::Path as FsPath;
use std::sync::Arc;

/// First value of query param `k` (empty values count as absent).
fn qget<'a>(q: &'a [(String, String)], k: &str) -> Option<&'a str> {
    q.iter()
        .find(|(n, v)| n == k && !v.is_empty())
        .map(|(_, v)| v.as_str())
}

/// Where git lookups for `head` / `commit:<sha>` run.
#[derive(Clone, Copy)]
struct Dirs<'a> {
    /// The task's worktree, if it still has one.
    slot: Option<&'a FsPath>,
    /// The shared repo (bare clone) that holds every commit and snapshot ref.
    repo: &'a FsPath,
}

async fn resolve(
    s: &AppState,
    task: &Task,
    base: &str,
    r: &str,
    is_from: bool,
    dirs: Dirs<'_>,
) -> ApiResult<DiffSide> {
    match r {
        "head" => {
            let slot = dirs
                .slot
                .ok_or_else(|| ApiError::NotFound("task has no worktree, so no HEAD".into()))?;
            Ok(DiffSide::commit(orochi_git::head_commit(slot).await?))
        }
        _ if r.starts_with("commit:") => {
            let sha = &r["commit:".len()..];
            let dir = dirs.slot.unwrap_or(dirs.repo);
            match orochi_git::resolve_commit_sha(dir, sha).await {
                Ok(Some(full)) => Ok(DiffSide::commit(full)),
                Ok(None) => Err(ApiError::NotFound(format!("commit {sha} not found"))),
                Err(orochi_git::GitError::Parse(m)) => Err(ApiError::BadRequest(m)),
                Err(e) => Err(e.into()),
            }
        }
        "base" if is_from => Ok(DiffSide::commit(base)),
        "live" if !is_from => Ok(DiffSide::Live),
        "seen" if is_from => match task.seen_turn {
            Some(n) if n > 0 => turn_side(s, task, n).await,
            _ => Ok(DiffSide::commit(base)),
        },
        _ => {
            let n = r
                .strip_prefix("turn:")
                .and_then(|n| n.parse::<u32>().ok())
                .ok_or_else(|| {
                    ApiError::BadRequest(format!(
                        "bad {} ref {r:?}",
                        if is_from { "from" } else { "to" }
                    ))
                })?;
            if n == 0 {
                Ok(DiffSide::commit(base))
            } else {
                turn_side(s, task, n).await
            }
        }
    }
}

async fn turn_side(s: &AppState, task: &Task, n: u32) -> ApiResult<DiffSide> {
    let rec = s
        .store
        .get_turn(&task.id, n)
        .await?
        .and_then(|t| t.snapshot_ref)
        .ok_or_else(|| ApiError::NotFound(format!("snapshot turn:{n} does not exist")))?;
    Ok(DiffSide::commit(rec))
}

impl AppState {
    /// Recompute the task's base from the live worktree (merge-base of HEAD with the branch it
    /// targets: the one picked for it, else its PR's base branch, else the default branch) and
    /// persist it when it moved. Falls back to the default branch when that one is not fetched, and to the stored
    /// base on any other git error (detached HEAD, unrelated history, missing refs).
    pub(crate) async fn refresh_base(&self, task: &Task, slot_path: &std::path::Path) -> String {
        let stored = task.base_commit.clone().unwrap_or_default();
        let Ok(repo) = self.store.get_repo(&task.repo_id).await else {
            return stored;
        };
        // The task's own pick, else its PR's base (see `crate::base_branch`).
        let (branch, _) = self.effective_base_branch(task, &repo).await;
        let pr_base = (branch != repo.default_branch).then_some(branch);
        let live = match pr_base {
            Some(b) => match orochi_git::live_base(slot_path, &b).await {
                Ok(x) => Ok(x),
                Err(_) => orochi_git::live_base(slot_path, &repo.default_branch).await,
            },
            None => orochi_git::live_base(slot_path, &repo.default_branch).await,
        };
        match live {
            Ok(b) if !b.is_empty() && b != stored => {
                let patch = orochi_store::TaskPatch {
                    base_commit: Some(Some(b.clone())),
                    ..Default::default()
                };
                if let Err(e) = self.store.update_task(&task.id, &patch).await {
                    tracing::warn!(error = %e, "persisting refreshed base_commit failed");
                } else {
                    self.emit_task_updated_quiet(&task.id).await;
                }
                b
            }
            _ => stored,
        }
    }
}

pub async fn diff(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<Vec<(String, String)>>,
) -> ApiResult<Json<Value>> {
    let id = TaskId(id);
    let task = s.store.get_task(&id).await?;
    // A finished task has no slot, but its snapshot refs live in the shared repo, so snapshot-to-snapshot
    // diffs still work; `to=live` then means "the latest snapshot".
    let slot = s.store.slot_for_task(&id).await?;
    // A task that has not entered a worktree works in the shared main checkout: nothing to diff.
    // Not an error; clients show "No worktree yet".
    let Some(mut base) = task.base_commit.clone() else {
        return Ok(Json(json!({
            "task_id": id,
            "from": "base",
            "to": "live",
            "no_worktree": true,
            "from_commit": "",
            "to_commit": null,
            "stats": {"files": 0, "additions": 0, "deletions": 0},
            "files": [],
        })));
    };
    if let Some(slot) = &slot {
        base = s.refresh_base(&task, &slot.path).await;
    }
    let from = qget(&q, "from").unwrap_or("base");
    let to = qget(&q, "to").unwrap_or("live");
    let paths: Vec<&str> = q
        .iter()
        .filter(|(n, v)| n == "path" && !v.is_empty())
        .map(|(_, v)| v.as_str())
        .collect();
    let repo = s.store.get_repo(&task.repo_id).await?;
    let dirs = Dirs {
        slot: slot.as_ref().map(|sl| sl.path.as_path()),
        repo: &repo.root_path,
    };
    let from_side = resolve(&s, &task, &base, from, true, dirs).await?;
    let (dir, to_side) = match &slot {
        Some(slot) => (
            slot.path.clone(),
            resolve(&s, &task, &base, to, false, dirs).await?,
        ),
        None => {
            // No slot (done, or the agent left its worktree): snapshots in the shared repo.
            let to_side = if to == "live" {
                match s.store.latest_turn(&id).await? {
                    Some(t) if t.snapshot_ref.is_some() => {
                        DiffSide::commit(t.snapshot_ref.unwrap_or_default())
                    }
                    _ => DiffSide::commit(base.clone()),
                }
            } else {
                resolve(&s, &task, &base, to, false, dirs).await?
            };
            (repo.root_path.clone(), to_side)
        }
    };
    let mut d = orochi_git::diff(&dir, &from_side, &to_side).await?;
    if !paths.is_empty() {
        d.files.retain(|f| paths.contains(&f.path.as_str()));
        d.stats = orochi_git::DiffStats {
            files: d.files.len() as u32,
            additions: d.files.iter().map(|f| f.additions).sum(),
            deletions: d.files.iter().map(|f| f.deletions).sum(),
        };
    }
    let mut v = serde_json::to_value(&d).map_err(ApiError::internal)?;
    let (base_branch, base_source) = s.effective_base_branch(&task, &repo).await;
    if let Some(o) = v.as_object_mut() {
        o.insert("task_id".into(), json!(id));
        o.insert("from".into(), json!(from));
        o.insert("to".into(), json!(to));
        o.insert("base_branch".into(), json!(base_branch));
        o.insert("base_source".into(), json!(base_source));
    }
    Ok(Json(v))
}

/// `GET /api/tasks/:id/file?path=&rev=&start=&end=`: lines of one file on a diff side, for the
/// "expand context" rows. `rev` is `live` (default), `base`, `seen`, `turn:N`, `head` or
/// `commit:<sha>`.
pub async fn file(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<Vec<(String, String)>>,
) -> ApiResult<Json<Value>> {
    let id = TaskId(id);
    let task = s.store.get_task(&id).await?;
    let path = qget(&q, "path").ok_or_else(|| ApiError::BadRequest("path is required".into()))?;
    let num = |k: &str, d: u32| -> ApiResult<u32> {
        match qget(&q, k) {
            None => Ok(d),
            Some(v) => v
                .parse::<u32>()
                .map_err(|_| ApiError::BadRequest(format!("bad {k} {v:?}"))),
        }
    };
    let start = num("start", 1)?;
    let end = num("end", u32::MAX)?;
    let rev = qget(&q, "rev").unwrap_or("live");
    let Some(base) = task.base_commit.clone() else {
        return Err(ApiError::NotFound("task has no worktree yet".into()));
    };
    let slot = s.store.slot_for_task(&id).await?;
    let repo = s.store.get_repo(&task.repo_id).await?;
    let dirs = Dirs {
        slot: slot.as_ref().map(|sl| sl.path.as_path()),
        repo: &repo.root_path,
    };
    let (dir, side) = match (&slot, rev) {
        (_, "base") => {
            let dir = match &slot {
                Some(sl) => sl.path.clone(),
                None => repo.root_path.clone(),
            };
            (dir, DiffSide::commit(base))
        }
        (Some(sl), _) => (
            sl.path.clone(),
            resolve(&s, &task, &base, rev, false, dirs).await?,
        ),
        (None, _) => {
            let side = if rev == "live" {
                match s.store.latest_turn(&id).await? {
                    Some(t) if t.snapshot_ref.is_some() => {
                        DiffSide::commit(t.snapshot_ref.unwrap_or_default())
                    }
                    _ => DiffSide::commit(base),
                }
            } else {
                resolve(&s, &task, &base, rev, false, dirs).await?
            };
            (repo.root_path.clone(), side)
        }
    };
    let (lines, total) = orochi_git::file_lines(&dir, &side, path, start, end)
        .await
        .map_err(|e| match e {
            orochi_git::GitError::Parse(m) => ApiError::BadRequest(m),
            e => e.into(),
        })?;
    Ok(Json(json!({ "lines": lines, "total": total })))
}

/// Most commits `GET /api/tasks/:id/commits` returns (the newest ones).
const MAX_COMMITS: usize = 200;

/// `GET /api/tasks/:id/commits`: commits of `base..HEAD` (oldest first) with per-commit stats,
/// plus the stats of the uncommitted working tree.
pub async fn commits(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let id = TaskId(id);
    let task = s.store.get_task(&id).await?;
    let slot = s.store.slot_for_task(&id).await?;
    let repo = s.store.get_repo(&task.repo_id).await?;
    let empty = |base: String| {
        Json(json!({
            "base_commit": base,
            "head_commit": null,
            "commits": [],
            "uncommitted": null,
        }))
    };
    let Some(mut base) = task.base_commit.clone() else {
        return Ok(empty(String::new()));
    };
    let (dir, head, uncommitted) = match &slot {
        Some(sl) => {
            base = s.refresh_base(&task, &sl.path).await;
            let head = orochi_git::head_commit(&sl.path).await?;
            let d = orochi_git::diff(&sl.path, &DiffSide::commit(head.clone()), &DiffSide::Live)
                .await?;
            let unc = (d.stats.files > 0).then_some(d.stats);
            (sl.path.clone(), head, unc)
        }
        None => {
            let tip = match task.branch.as_deref() {
                Some(b) => match orochi_git::branch_exists(&repo.root_path, b).await {
                    Ok(true) => orochi_git::branch_head(&repo.root_path, b).await.ok(),
                    _ => None,
                },
                None => None,
            };
            match tip {
                Some(t) => (repo.root_path.clone(), t, None),
                None => return Ok(empty(base)),
            }
        }
    };
    let log = orochi_git::log_range(&dir, &base, &head, MAX_COMMITS).await?;
    let commits: Vec<Value> = log
        .into_iter()
        .map(|c| {
            let at = chrono::DateTime::from_timestamp(c.committed_at, 0)
                .unwrap_or_default()
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
            json!({
                "short": c.sha.chars().take(7).collect::<String>(),
                "sha": c.sha,
                "parent": c.parent,
                "subject": c.subject,
                "author": c.author,
                "committed_at": at,
                "stats": c.stats,
            })
        })
        .collect();
    Ok(Json(json!({
        "base_commit": base,
        "head_commit": head,
        "commits": commits,
        "uncommitted": uncommitted,
    })))
}
