use super::parse_body;
use crate::error::ApiResult;
use crate::state::AppState;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::Json;
use orch_core::{Decision, InboxItem, PendingPermission, PermissionId};
use orch_store::UsageReport;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

pub async fn pending_permissions(
    State(s): State<Arc<AppState>>,
) -> ApiResult<Json<Vec<PendingPermission>>> {
    Ok(Json(s.store.list_pending_permissions().await?))
}

#[derive(Deserialize)]
struct DecideReq {
    decision: Decision,
    message: Option<String>,
    #[serde(default)]
    remember: bool,
    /// `AskUserQuestion` only: answers keyed by question text (implies allow).
    answers: Option<serde_json::Map<String, Value>>,
}

pub async fn decide(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: DecideReq = parse_body(&body)?;
    if let Some(answers) = req.answers {
        if req.decision != Decision::Allow {
            return Err(crate::error::ApiError::BadRequest(
                "answers need decision \"allow\"".into(),
            ));
        }
        s.answer_question(&PermissionId(id), answers).await?;
        return Ok(Json(json!({"ok": true})));
    }
    s.resolve_permission(
        &PermissionId(id),
        req.decision,
        req.message,
        req.remember,
        "user",
    )
    .await?;
    Ok(Json(json!({"ok": true})))
}

pub async fn inbox(State(s): State<Arc<AppState>>) -> ApiResult<Json<Vec<InboxItem>>> {
    Ok(Json(s.store.inbox().await?))
}

pub async fn usage(State(s): State<Arc<AppState>>) -> ApiResult<Json<UsageReport>> {
    Ok(Json(s.store.usage_report(30).await?))
}
