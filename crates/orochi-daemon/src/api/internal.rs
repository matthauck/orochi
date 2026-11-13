use super::parse_body;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use orochi_core::{AgentStatus, CommentId, Decision, SessionId, TaskId};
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
struct CommentReplyReq {
    session_id: String,
    comment_id: String,
    body: String,
    #[serde(default)]
    resolve: bool,
}

/// `POST /internal/comment-reply` (`comment_reply` MCP tool, agent or user token): the agent
/// answers a diff line comment of its own task. `404` for a comment of another task.
pub async fn comment_reply(
    State(s): State<Arc<AppState>>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let req: CommentReplyReq = parse_body(&body)?;
    let (c, resolved) = s
        .agent_comment_reply(
            &SessionId(req.session_id),
            &CommentId(req.comment_id),
            req.body,
            req.resolve,
        )
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "comment_id": c.id,
            "reply_to": c.reply_to,
            "resolved": resolved,
            "message": "Reply added to the comment thread.",
        })),
    ))
}

#[derive(Deserialize)]
struct StatusReq {
    session_id: String,
    status: String,
    #[serde(default)]
    reason: String,
    /// Review tasks: how many problems the agent reported (0 = ready to approve).
    /// Lenient: a number or a numeric string; anything else counts as not given.
    #[serde(default)]
    findings: Option<Value>,
}

/// `POST /internal/status` (`set_status` MCP tool): the agent reports the end-of-turn verdict.
/// `400` for an unknown status or a blank reason, `404` for a session that is not live.
pub async fn status(State(s): State<Arc<AppState>>, body: Bytes) -> ApiResult<Json<Value>> {
    let req: StatusReq = parse_body(&body)?;
    let status = AgentStatus::parse(req.status.trim()).ok_or_else(|| {
        ApiError::BadRequest(format!(
            "unknown status {:?} (needs_input, done, blocked or waiting)",
            req.status
        ))
    })?;
    let reason: String = req.reason.trim().chars().take(200).collect();
    if reason.is_empty() {
        return Err(ApiError::BadRequest("reason must not be blank".into()));
    }
    let findings = req.findings.as_ref().and_then(|v| {
        v.as_u64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
    });
    s.record_tool_status(&SessionId(req.session_id), status, reason, findings)
        .await?;
    Ok(Json(json!({
        "status": status,
        "message": format!("status recorded: {}", status.as_str()),
    })))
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
/// orochi session's task, or for a plain `claude` run in a clone, and return its path.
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

/// `GET /internal/drain` (agent or user token): whether the daemon is draining, for the
/// `PreToolUse` hook. Cheap: no sub-work count.
pub async fn drain(State(s): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({"draining": s.is_draining()}))
}
