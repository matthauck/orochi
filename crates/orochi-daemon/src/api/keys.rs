//! `/api/keys*`: ssh keys the daemon holds, and unlocking an encrypted one (see
//! [`crate::keyring`]).

use crate::error::{ApiError, ApiResult};
use crate::keyring::UnlockError;
use crate::state::AppState;
use axum::body::Bytes;
use axum::extract::State;
use axum::Json;
use orochi_core::KeyStatus;
use serde::Deserialize;
use std::sync::Arc;

impl From<UnlockError> for ApiError {
    fn from(e: UnlockError) -> Self {
        match e {
            UnlockError::NoKey(_) => ApiError::NotFound(e.to_string()),
            UnlockError::NotLocked(_) => ApiError::Conflict(e.to_string()),
            UnlockError::Empty | UnlockError::Wrong | UnlockError::Unusable(_) => {
                ApiError::BadRequest(e.to_string())
            }
        }
    }
}

/// `GET /api/keys`
pub async fn list(State(s): State<Arc<AppState>>) -> Json<Vec<KeyStatus>> {
    Json(s.keys.statuses())
}

#[derive(Deserialize)]
struct UnlockReq {
    key_file: String,
    passphrase: String,
}

/// `POST /api/keys/unlock {key_file, passphrase}`. The passphrase is never logged or stored.
pub async fn unlock(State(s): State<Arc<AppState>>, body: Bytes) -> ApiResult<Json<KeyStatus>> {
    let req: UnlockReq = super::parse_body(&body)?;
    Ok(Json(s.unlock_key(&req.key_file, req.passphrase).await?))
}
