use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::Json;
use orch_core::{Task, TaskId};
use orch_git::DiffSide;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

async fn resolve(
    s: &AppState,
    task: &Task,
    base: &str,
    r: &str,
    is_from: bool,
) -> ApiResult<DiffSide> {
    match r {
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
    /// Recompute the task's base from the live worktree (merge-base of HEAD with the default
    /// branch) and persist it when it moved. Falls back to the stored base on any git error
    /// (detached HEAD, unrelated history, missing refs).
    pub(crate) async fn refresh_base(&self, task: &Task, slot_path: &std::path::Path) -> String {
        let stored = task.base_commit.clone().unwrap_or_default();
        let Ok(repo) = self.store.get_repo(&task.repo_id).await else {
            return stored;
        };
        match orch_git::live_base(slot_path, &repo.default_branch).await {
            Ok(b) if !b.is_empty() && b != stored => {
                let patch = orch_store::TaskPatch {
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
    Query(q): Query<HashMap<String, String>>,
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
    let from = q
        .get("from")
        .map(String::as_str)
        .filter(|v| !v.is_empty())
        .unwrap_or("base");
    let to = q
        .get("to")
        .map(String::as_str)
        .filter(|v| !v.is_empty())
        .unwrap_or("live");
    let from_side = resolve(&s, &task, &base, from, true).await?;
    let (dir, to_side) = match &slot {
        Some(slot) => (
            slot.path.clone(),
            resolve(&s, &task, &base, to, false).await?,
        ),
        None => {
            // No slot (done, or the agent left its worktree): snapshots in the shared repo.
            let repo = s.store.get_repo(&task.repo_id).await?;
            let to_side = if to == "live" {
                match s.store.latest_turn(&id).await? {
                    Some(t) if t.snapshot_ref.is_some() => {
                        DiffSide::commit(t.snapshot_ref.unwrap_or_default())
                    }
                    _ => DiffSide::commit(base.clone()),
                }
            } else {
                resolve(&s, &task, &base, to, false).await?
            };
            (repo.root_path.clone(), to_side)
        }
    };
    let d = orch_git::diff(&dir, &from_side, &to_side).await?;
    let mut v = serde_json::to_value(&d).map_err(ApiError::internal)?;
    if let Some(o) = v.as_object_mut() {
        o.insert("task_id".into(), json!(id));
        o.insert("from".into(), json!(from));
        o.insert("to".into(), json!(to));
    }
    Ok(Json(v))
}

/// `GET /api/tasks/:id/file?path=&rev=&start=&end=`: lines of one file on a diff side, for the
/// "expand context" rows. `rev` is `live` (default), `base`, `seen` or `turn:N`.
pub async fn file(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let id = TaskId(id);
    let task = s.store.get_task(&id).await?;
    let path = q
        .get("path")
        .filter(|p| !p.is_empty())
        .ok_or_else(|| ApiError::BadRequest("path is required".into()))?;
    let num = |k: &str, d: u32| -> ApiResult<u32> {
        match q.get(k).filter(|v| !v.is_empty()) {
            None => Ok(d),
            Some(v) => v
                .parse::<u32>()
                .map_err(|_| ApiError::BadRequest(format!("bad {k} {v:?}"))),
        }
    };
    let start = num("start", 1)?;
    let end = num("end", u32::MAX)?;
    let rev = q
        .get("rev")
        .map(String::as_str)
        .filter(|v| !v.is_empty())
        .unwrap_or("live");
    let Some(base) = task.base_commit.clone() else {
        return Err(ApiError::NotFound("task has no worktree yet".into()));
    };
    let slot = s.store.slot_for_task(&id).await?;
    let (dir, side) = match (&slot, rev) {
        (_, "base") => {
            let dir = match &slot {
                Some(sl) => sl.path.clone(),
                None => s.store.get_repo(&task.repo_id).await?.root_path.clone(),
            };
            (dir, DiffSide::commit(base))
        }
        (Some(sl), _) => (
            sl.path.clone(),
            resolve(&s, &task, &base, rev, false).await?,
        ),
        (None, _) => {
            let repo = s.store.get_repo(&task.repo_id).await?;
            let side = if rev == "live" {
                match s.store.latest_turn(&id).await? {
                    Some(t) if t.snapshot_ref.is_some() => {
                        DiffSide::commit(t.snapshot_ref.unwrap_or_default())
                    }
                    _ => DiffSide::commit(base),
                }
            } else {
                resolve(&s, &task, &base, rev, false).await?
            };
            (repo.root_path.clone(), side)
        }
    };
    let (lines, total) = orch_git::file_lines(&dir, &side, path, start, end)
        .await
        .map_err(|e| match e {
            orch_git::GitError::Parse(m) => ApiError::BadRequest(m),
            e => e.into(),
        })?;
    Ok(Json(json!({ "lines": lines, "total": total })))
}
