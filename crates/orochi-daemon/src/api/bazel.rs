//! `/api/bazel-pool*`: the shared Bazel pool (see [`crate::bazel_pool`]); `/api/builds`: the
//! memory gate ([`crate::build_gate`]).

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use axum::extract::{Query, State};
use axum::Json;
use orochi_core::{BazelPoolStatus, BuildsStatus};
use serde::Deserialize;
use std::sync::Arc;

#[derive(Deserialize, Default)]
pub struct StatusQuery {
    #[serde(default)]
    refresh: bool,
}

/// `GET /api/bazel-pool[?refresh=true]`; `refresh` also publishes the status as a
/// `bazel_pool` event (used after `orochi install`).
pub async fn status(
    State(s): State<Arc<AppState>>,
    Query(q): Query<StatusQuery>,
) -> Json<BazelPoolStatus> {
    Json(if q.refresh {
        s.refresh_bazel_pool().await
    } else {
        s.bazel_pool_status().await
    })
}

/// `POST /api/bazel-pool/install`: fetch the pinned prebuilt executor (as `orochi install`).
pub async fn install(State(s): State<Arc<AppState>>) -> ApiResult<Json<BazelPoolStatus>> {
    s.install_bazel_executor()
        .await
        .map(Json)
        .map_err(|e| ApiError::Internal(format!("{e:#}")))
}

/// `GET /api/builds`: the memory gate's builds (queued, running, paused) and host memory.
pub async fn builds(State(s): State<Arc<AppState>>) -> Json<BuildsStatus> {
    Json(s.builds_status())
}
