use super::{parse_body, parse_body_or_empty};
use crate::client_sessions::Caller;
use crate::comments::{CommentPatch, NewComment};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Extension;
use axum::Json;
use orochi_core::{Comment, CommentAnchor, CommentId, CommentStatus, TaskId};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

pub async fn list(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Vec<Comment>>> {
    let id = TaskId(id);
    s.store.get_task(&id).await?;
    let status = match q.get("status").filter(|v| !v.is_empty()) {
        Some(v) => Some(
            serde_json::from_value::<CommentStatus>(Value::String(v.clone()))
                .map_err(|_| ApiError::BadRequest(format!("bad status filter {v:?}")))?,
        ),
        None => None,
    };
    Ok(Json(s.store.list_comments(&id, status).await?))
}

#[derive(Deserialize)]
struct CreateReq {
    anchor: CommentAnchor,
    quote: Vec<String>,
    body: String,
    #[serde(default)]
    reply_to: Option<CommentId>,
}

pub async fn create(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Comment>)> {
    let req: CreateReq = parse_body(&body)?;
    let c = s
        .create_comment(
            &TaskId(id),
            NewComment {
                anchor: req.anchor,
                quote: req.quote,
                body: req.body,
                reply_to: req.reply_to,
            },
        )
        .await?;
    Ok((StatusCode::CREATED, Json(c)))
}

#[derive(Deserialize, Default)]
struct PatchReq {
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    status: Option<CommentStatus>,
}

pub async fn patch(
    State(s): State<Arc<AppState>>,
    Path((id, cid)): Path<(String, String)>,
    body: Bytes,
) -> ApiResult<Json<Comment>> {
    let req: PatchReq = parse_body_or_empty(&body)?;
    let c = s
        .patch_comment(
            &TaskId(id),
            &CommentId(cid),
            CommentPatch {
                body: req.body,
                status: req.status,
            },
        )
        .await?;
    Ok(Json(c))
}

pub async fn delete(
    State(s): State<Arc<AppState>>,
    Path((id, cid)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    s.delete_comment(&TaskId(id), &CommentId(cid)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, Default)]
struct SendReq {
    #[serde(default)]
    comment_ids: Option<Vec<CommentId>>,
    #[serde(default)]
    note: Option<String>,
}

pub async fn send(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: SendReq = parse_body_or_empty(&body)?;
    super::sessions::check_mobile_prompt(&s, &caller, &TaskId(id.clone())).await?;
    let out = s
        .send_comments(&TaskId(id), req.comment_ids, req.note)
        .await?;
    Ok(Json(json!({
        "message_text": out.message_text,
        "comment_ids": out.comment_ids,
        "queued": out.queued,
        "entry": out.entry,
    })))
}
