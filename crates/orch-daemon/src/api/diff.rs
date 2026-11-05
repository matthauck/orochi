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

pub async fn diff(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let id = TaskId(id);
    let task = s.store.get_task(&id).await?;
    let slot =
        s.store.slot_for_task(&id).await?.ok_or_else(|| {
            ApiError::Conflict("task has no worktree slot (queued or done)".into())
        })?;
    let base = task
        .base_commit
        .clone()
        .ok_or_else(|| ApiError::Conflict("task worktree is still being prepared".into()))?;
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
    let to_side = resolve(&s, &task, &base, to, false).await?;
    let d = orch_git::diff(&slot.path, &from_side, &to_side).await?;
    let mut v = serde_json::to_value(&d).map_err(ApiError::internal)?;
    if let Some(o) = v.as_object_mut() {
        o.insert("task_id".into(), json!(id));
        o.insert("from".into(), json!(from));
        o.insert("to".into(), json!(to));
    }
    Ok(Json(v))
}
