//! `/api/codex/auth*`: the daemon host's Codex login (see [`crate::codex_auth`]).

use crate::codex_auth::CodexLoginError;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::Json;
use orochi_core::CodexAuthStatus;
use serde::Deserialize;
use std::sync::Arc;

impl From<CodexLoginError> for ApiError {
    fn from(e: CodexLoginError) -> Self {
        match e {
            CodexLoginError::Unavailable => ApiError::NotFound(e.to_string()),
            CodexLoginError::Start(_) => ApiError::Internal(e.to_string()),
        }
    }
}

#[derive(Deserialize, Default)]
pub struct StatusQuery {
    #[serde(default)]
    refresh: bool,
}

/// `GET /api/codex/auth[?refresh=true]`
pub async fn status(
    State(s): State<Arc<AppState>>,
    Query(q): Query<StatusQuery>,
) -> Json<CodexAuthStatus> {
    Json(s.codex_auth_status(q.refresh).await)
}

#[derive(Deserialize)]
struct StartReq {
    /// `device_code` (default: any browser, a code to enter) or `browser` (a browser on the host).
    #[serde(default)]
    method: Option<String>,
}

/// `POST /api/codex/auth/login {method?}`
pub async fn login_start(
    State(s): State<Arc<AppState>>,
    body: Bytes,
) -> ApiResult<Json<CodexAuthStatus>> {
    let req: StartReq = match super::parse_body_or_empty(&body) {
        Ok(r) => r,
        Err(e) => return Err(e),
    };
    let device_code = match req.method.as_deref() {
        None | Some("device_code") => true,
        Some("browser") => false,
        Some(other) => {
            return Err(ApiError::BadRequest(format!(
                "unknown method {other:?} (expected device_code or browser)"
            )))
        }
    };
    Ok(Json(s.start_codex_login(device_code).await?))
}

/// `DELETE /api/codex/auth/login`
pub async fn login_cancel(State(s): State<Arc<AppState>>) -> Json<CodexAuthStatus> {
    Json(s.cancel_codex_login().await)
}
