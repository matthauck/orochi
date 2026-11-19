//! `/api/claude/auth*`: the daemon host's Claude login (see [`crate::claude_auth`]).

use crate::claude_auth::LoginError;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::Json;
use orochi_core::ClaudeAuthStatus;
use serde::Deserialize;
use std::sync::Arc;

impl From<LoginError> for ApiError {
    fn from(e: LoginError) -> Self {
        match e {
            LoginError::NoFlow => ApiError::NotFound(e.to_string()),
            LoginError::Stale | LoginError::NotAwaitingCode(_) => ApiError::Conflict(e.to_string()),
            LoginError::BadCode(_) => ApiError::BadRequest(e.to_string()),
            LoginError::Spawn { .. } => ApiError::Internal(e.to_string()),
        }
    }
}

#[derive(Deserialize, Default)]
pub struct StatusQuery {
    #[serde(default)]
    refresh: bool,
}

/// `GET /api/claude/auth[?refresh=true]`
pub async fn status(
    State(s): State<Arc<AppState>>,
    Query(q): Query<StatusQuery>,
) -> Json<ClaudeAuthStatus> {
    Json(s.claude_auth_status(q.refresh).await)
}

#[derive(Deserialize, Default)]
struct StartReq {
    #[serde(default)]
    console: bool,
}

/// `POST /api/claude/auth/login {console?}`
pub async fn login_start(
    State(s): State<Arc<AppState>>,
    body: Bytes,
) -> ApiResult<Json<ClaudeAuthStatus>> {
    let req: StartReq = super::parse_body_or_empty(&body)?;
    Ok(Json(s.start_claude_login(req.console).await?))
}

#[derive(Deserialize)]
struct CodeReq {
    code: String,
    id: Option<String>,
}

/// `POST /api/claude/auth/login/code {code, id?}`
pub async fn login_code(
    State(s): State<Arc<AppState>>,
    body: Bytes,
) -> ApiResult<Json<ClaudeAuthStatus>> {
    let req: CodeReq = super::parse_body(&body)?;
    Ok(Json(
        s.submit_claude_login_code(req.id.as_deref(), &req.code)
            .await?,
    ))
}

/// `DELETE /api/claude/auth/login`
pub async fn login_cancel(State(s): State<Arc<AppState>>) -> Json<ClaudeAuthStatus> {
    Json(s.cancel_claude_login().await)
}
