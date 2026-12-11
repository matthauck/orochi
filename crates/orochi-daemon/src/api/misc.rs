use super::parse_body;
use crate::client_sessions::Caller;
use crate::error::{ApiError, ApiResult};
use crate::permissions::ASK_USER_QUESTION;
use crate::state::AppState;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::{Extension, Json};
use orochi_core::{Decision, InboxItem, PendingPermission, PermissionId};
use orochi_store::UsageReport;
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
    /// Removed: accepted only so that `true` can be refused with a clear message.
    #[serde(default)]
    remember: Option<bool>,
    /// `AskUserQuestion` only: answers keyed by question text (implies allow).
    answers: Option<serde_json::Map<String, Value>>,
}

pub async fn decide(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: DecideReq = parse_body(&body)?;
    if req.remember == Some(true) {
        return Err(ApiError::BadRequest(
            "remember is no longer supported: every permission is a one-off decision; \
             put standing allows in Claude Code's permission settings"
                .into(),
        ));
    }
    if caller.is_mobile() {
        // A mobile client may answer or skip a question, never decide a tool permission.
        let rec = s
            .store
            .get_permission(&PermissionId(id.clone()))
            .await
            .map_err(|e| match e {
                orochi_store::StoreError::NotFound(_) => {
                    ApiError::NotFound(format!("permission {id} not found"))
                }
                other => other.into(),
            })?;
        if rec.permission.tool != ASK_USER_QUESTION {
            return Err(ApiError::mobile_denied("deciding permissions"));
        }
        if req.answers.is_none() && req.decision == Decision::Allow {
            return Err(ApiError::mobile_denied(
                "allowing a question without answers",
            ));
        }
    }
    if let Some(answers) = req.answers {
        if req.decision != Decision::Allow {
            return Err(ApiError::BadRequest(
                "answers need decision \"allow\"".into(),
            ));
        }
        s.answer_question(&PermissionId(id), answers).await?;
        return Ok(Json(json!({"ok": true})));
    }
    s.resolve_permission(&PermissionId(id), req.decision, req.message, "user")
        .await?;
    Ok(Json(json!({"ok": true})))
}

pub async fn inbox(State(s): State<Arc<AppState>>) -> ApiResult<Json<Vec<InboxItem>>> {
    Ok(Json(s.store.inbox().await?))
}

pub async fn usage(State(s): State<Arc<AppState>>) -> ApiResult<Json<UsageReport>> {
    Ok(Json(s.store.usage_report(30).await?))
}

/// `GET /api/subwork/running`: every running subagent / background job across tasks whose
/// latest session is not tmux (a tmux session outlives a daemon restart, so its sub-work is
/// not at risk). `orochi drain` / `orochi stop` wait on this.
pub async fn subwork_running(State(s): State<Arc<AppState>>) -> ApiResult<Json<serde_json::Value>> {
    Ok(Json(
        serde_json::json!({ "items": s.running_subwork().await }),
    ))
}

#[derive(serde::Deserialize, Default)]
struct DrainReq {
    reason: Option<String>,
}

/// `GET /api/drain`: `{draining, since, reason?, running}`.
pub async fn drain_get(State(s): State<Arc<AppState>>) -> Json<orochi_core::DrainStatus> {
    Json(s.drain_status().await)
}

/// `POST /api/drain` `{reason?}`: start draining (idempotent); same body as GET.
pub async fn drain_start(
    State(s): State<Arc<AppState>>,
    body: axum::body::Bytes,
) -> ApiResult<Json<orochi_core::DrainStatus>> {
    let req: DrainReq = super::parse_body_or_empty(&body)?;
    Ok(Json(s.start_drain(req.reason).await))
}

/// `DELETE /api/drain`: stop draining; same body as GET.
pub async fn drain_stop(State(s): State<Arc<AppState>>) -> Json<orochi_core::DrainStatus> {
    Json(s.stop_drain().await)
}
