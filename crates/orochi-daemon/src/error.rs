//! API error type and its JSON mapping (`{"error":{"code","message"}}`).

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("{0}")]
    BadRequest(String),
    #[error("{0}")]
    Unauthorized(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Conflict(String),
    /// 409 `branch_unmerged`: archiving would leave (or delete) a branch that is not merged;
    /// the client asks the user and retries with `branch: "delete" | "keep"`.
    #[error("{0}")]
    BranchUnmerged(String),
    /// 409 `terminal_busy`: archiving would kill commands running in the task's terminal; the
    /// client asks the user and retries with `kill_terminal: true`.
    #[error("{0}")]
    TerminalBusy(String),
    /// 409 `open_follow_ups`: the task's report has follow-ups still open; the client asks the
    /// user and retries with `allow_open_follow_ups: true`.
    #[error("{0}")]
    OpenFollowUps(String),
    #[error("{0}")]
    Internal(String),
    /// The forge or git remote rejected an approved action.
    #[error("{0}")]
    Upstream(String),
}

pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    pub fn code(&self) -> &'static str {
        match self {
            ApiError::BadRequest(_) => "bad_request",
            ApiError::Unauthorized(_) => "unauthorized",
            ApiError::Forbidden(_) => "forbidden",
            ApiError::NotFound(_) => "not_found",
            ApiError::Conflict(_) => "conflict",
            ApiError::BranchUnmerged(_) => "branch_unmerged",
            ApiError::TerminalBusy(_) => "terminal_busy",
            ApiError::OpenFollowUps(_) => "open_follow_ups",
            ApiError::Internal(_) => "internal",
            ApiError::Upstream(_) => "upstream",
        }
    }

    pub fn status(&self) -> StatusCode {
        match self {
            ApiError::BadRequest(_) => StatusCode::BAD_REQUEST,
            ApiError::Unauthorized(_) => StatusCode::UNAUTHORIZED,
            ApiError::Forbidden(_) => StatusCode::FORBIDDEN,
            ApiError::NotFound(_) => StatusCode::NOT_FOUND,
            ApiError::Conflict(_)
            | ApiError::BranchUnmerged(_)
            | ApiError::TerminalBusy(_)
            | ApiError::OpenFollowUps(_) => StatusCode::CONFLICT,
            ApiError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
            ApiError::Upstream(_) => StatusCode::BAD_GATEWAY,
        }
    }

    /// 403 for a mobile client: `not allowed for a mobile client (<what>)`.
    pub fn mobile_denied(what: &str) -> Self {
        ApiError::Forbidden(format!("not allowed for a mobile client ({what})"))
    }

    pub fn internal(e: impl std::fmt::Display) -> Self {
        ApiError::Internal(e.to_string())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        if let ApiError::Internal(m) = &self {
            tracing::error!(error = %m, "internal error");
        }
        let body = json!({"error": {"code": self.code(), "message": self.to_string()}});
        (self.status(), Json(body)).into_response()
    }
}

impl From<orochi_store::StoreError> for ApiError {
    fn from(e: orochi_store::StoreError) -> Self {
        match e {
            orochi_store::StoreError::NotFound(m) => ApiError::NotFound(format!("{m} not found")),
            orochi_store::StoreError::Conflict(m) => ApiError::Conflict(m),
            other => ApiError::Internal(other.to_string()),
        }
    }
}

impl From<orochi_git::GitError> for ApiError {
    fn from(e: orochi_git::GitError) -> Self {
        match e {
            orochi_git::GitError::InvalidUrl(m) => {
                ApiError::BadRequest(format!("bad remote url: {m}"))
            }
            orochi_git::GitError::AlreadyExists(m) => ApiError::Conflict(format!(
                "repo already exists on disk at {m} (try POST /api/repos/discover)"
            )),
            orochi_git::GitError::BranchDiverged(m) => ApiError::Conflict(m),
            other => ApiError::Internal(other.to_string()),
        }
    }
}

impl From<orochi_harness::HarnessError> for ApiError {
    fn from(e: orochi_harness::HarnessError) -> Self {
        ApiError::Internal(e.to_string())
    }
}

impl From<std::io::Error> for ApiError {
    fn from(e: std::io::Error) -> Self {
        ApiError::Internal(e.to_string())
    }
}
