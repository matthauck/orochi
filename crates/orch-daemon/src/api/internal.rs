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
        Decision::Allow => json!({"behavior": "allow", "updatedInput": req.input}),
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
