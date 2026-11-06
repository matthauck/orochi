use super::parse_body;
use crate::error::ApiResult;
use crate::state::AppState;
use axum::body::Bytes;
use axum::extract::State;
use axum::Json;
use orch_core::{Decision, SessionId, TaskId};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Deserialize)]
struct PermReq {
    session_id: String,
    tool_name: String,
    #[serde(default)]
    input: Value,
    tool_use_id: Option<String>,
}

/// Long-poll: held open until the user decides.
pub async fn permissions(State(s): State<Arc<AppState>>, body: Bytes) -> ApiResult<Json<Value>> {
    let req: PermReq = parse_body(&body)?;
    let res = s
        .request_permission(
            &SessionId(req.session_id),
            &req.tool_name,
            req.tool_use_id.as_deref(),
            req.input.clone(),
        )
        .await?;
    Ok(Json(match res.decision {
        Decision::Allow => json!({
            "behavior": "allow",
            "updatedInput": res.updated_input.unwrap_or(req.input),
        }),
        Decision::Deny => json!({
            "behavior": "deny",
            "message": res.message.unwrap_or_else(|| "User denied".into()),
        }),
    }))
}

#[derive(Deserialize)]
struct SnapReq {
    task_id: String,
    reason: Option<String>,
}

pub async fn snapshot(State(s): State<Arc<AppState>>, body: Bytes) -> ApiResult<Json<Value>> {
    let req: SnapReq = parse_body(&body)?;
    let reason = req.reason.unwrap_or_else(|| "manual".into());
    let turn = s.hook_snapshot(&TaskId(req.task_id), &reason).await?;
    Ok(Json(json!({"created": turn.is_some(), "turn": turn})))
}

/// `POST /internal/enter-worktree` (`WorktreeCreate` hook): lease or create a slot for the
/// orch session's task, or for a plain `claude` run in a clone, and return its path.
/// Idempotent per session.
pub async fn enter_worktree(State(s): State<Arc<AppState>>, body: Bytes) -> ApiResult<Json<Value>> {
    let req: crate::worktrees::EnterWorktreeReq = parse_body(&body)?;
    let out = s.enter_worktree(&req).await?;
    Ok(Json(json!(out)))
}

/// `POST /internal/exit-worktree` (`WorktreeRemove` hook): release the session's slot unless it
/// holds unsaved work.
pub async fn exit_worktree(State(s): State<Arc<AppState>>, body: Bytes) -> ApiResult<Json<Value>> {
    let req: crate::worktrees::ExitWorktreeReq = parse_body(&body)?;
    let out = s.exit_worktree(&req).await?;
    Ok(Json(json!(out)))
}
