use super::{parse_body, parse_body_or_empty};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use crate::tasks::CreateTask;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use orch_core::event::TaskView;
use orch_core::{Event, RepoId, TaskId, TaskKind, TurnRecord};
use orch_store::{TaskFilter, TaskPatch};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

fn flag(q: &HashMap<String, String>, k: &str) -> bool {
    q.get(k).is_some_and(|v| v == "true" || v == "1")
}

pub async fn list(
    State(s): State<Arc<AppState>>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Vec<TaskView>>> {
    let turn = match q.get("turn").filter(|t| !t.is_empty()) {
        Some(t) => Some(
            serde_json::from_value(Value::String(t.clone()))
                .map_err(|_| ApiError::BadRequest(format!("bad turn filter {t:?}")))?,
        ),
        None => None,
    };
    let filter = TaskFilter {
        include_done: flag(&q, "include_done"),
        repo_id: q
            .get("repo_id")
            .filter(|r| !r.is_empty())
            .map(|r| RepoId(r.clone())),
        turn,
    };
    Ok(Json(s.store.list_task_views(&filter).await?))
}

#[derive(Deserialize)]
struct CreateReq {
    repo_id: String,
    title: Option<String>,
    prompt: String,
    kind: Option<TaskKind>,
    harness: Option<String>,
}

pub async fn create(
    State(s): State<Arc<AppState>>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<TaskView>)> {
    let req: CreateReq = parse_body(&body)?;
    let view = s
        .create_task(CreateTask {
            repo_id: RepoId(req.repo_id),
            title: req.title,
            prompt: req.prompt,
            kind: req.kind,
            pr_number: None,
            harness: req.harness,
        })
        .await?;
    Ok((StatusCode::CREATED, Json(view)))
}

pub async fn get(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<TaskView>> {
    Ok(Json(s.store.get_task_view(&TaskId(id)).await?))
}

#[derive(Deserialize)]
struct MessageReq {
    text: String,
}

/// `GET /api/tasks/:id/attach`: tmux target of an interactive (`claude-tmux`) session.
pub async fn attach(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    Ok(Json(s.attach_info(&TaskId(id)).await?))
}

pub async fn message(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let req: MessageReq = parse_body(&body)?;
    let (queued, entry) = s.send_message(&TaskId(id), req.text).await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({"queued": queued, "entry": entry})),
    ))
}

pub async fn interrupt(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    s.interrupt(&TaskId(id)).await?;
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize, Default)]
struct DoneReq {
    #[serde(default)]
    force: bool,
}

pub async fn done(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> ApiResult<Json<TaskView>> {
    let req: DoneReq = parse_body_or_empty(&body)?;
    let force = req.force || flag(&q, "force");
    Ok(Json(s.finish_task(&TaskId(id), force).await?))
}

pub async fn seen(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let id = TaskId(id);
    let view = s.store.get_task_view(&id).await?;
    let n = view.turn_count;
    s.store
        .update_task(
            &id,
            &TaskPatch {
                seen_turn: Some(Some(n)),
                ..Default::default()
            },
        )
        .await?;
    let task = s.store.get_task_view(&id).await?;
    s.publish(Event::TaskUpdated { task });
    Ok(Json(json!({"seen_turn": n})))
}

pub async fn transcript(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let id = TaskId(id);
    s.store.get_task(&id).await?;
    let num = |k: &str| -> ApiResult<Option<u64>> {
        q.get(k)
            .filter(|v| !v.is_empty())
            .map(|v| {
                v.parse::<u64>()
                    .map_err(|_| ApiError::BadRequest(format!("bad {k}")))
            })
            .transpose()
    };
    let after = num("after")?.unwrap_or(0);
    let limit = num("limit")?.unwrap_or(500).clamp(1, 5000) as u32;
    let entries = s.store.list_transcript(&id, after, Some(limit)).await?;
    let last_seq = entries.last().map(|e| e.seq).unwrap_or(after);
    Ok(Json(json!({"entries": entries, "last_seq": last_seq})))
}

pub async fn turns(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<TurnRecord>>> {
    let id = TaskId(id);
    s.store.get_task(&id).await?;
    Ok(Json(s.store.list_turns(&id).await?))
}

pub async fn snooze(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<TaskView>> {
    let id = TaskId(id);
    let req: super::prs::SnoozeReq = parse_body(&body)?;
    let (until, until_activity) = super::prs::check_snooze(&req)?;
    s.task_not_done(&id).await?;
    s.store
        .update_task(
            &id,
            &TaskPatch {
                snoozed_until: Some(until),
                snooze_until_activity: Some(until_activity),
                ..Default::default()
            },
        )
        .await?;
    s.emit_task_updated_quiet(&id).await;
    s.publish(Event::InboxChanged);
    Ok(Json(s.store.get_task_view(&id).await?))
}

pub async fn unsnooze(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<TaskView>> {
    let id = TaskId(id);
    s.store
        .update_task(
            &id,
            &TaskPatch {
                snoozed_until: Some(None),
                snooze_until_activity: Some(false),
                ..Default::default()
            },
        )
        .await?;
    s.emit_task_updated_quiet(&id).await;
    s.publish(Event::InboxChanged);
    Ok(Json(s.store.get_task_view(&id).await?))
}
