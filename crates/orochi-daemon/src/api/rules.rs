//! Rules endpoints (docs/api-m4.md).

use super::parse_body;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::Json;
use orochi_core::{RuleFiring, RuleView};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

pub async fn rules_list(State(s): State<Arc<AppState>>) -> ApiResult<Json<Vec<RuleView>>> {
    Ok(Json(s.rule_views().await?))
}

fn status_json(s: &AppState) -> Value {
    let set = s.rule_set();
    json!({
        "path": set.path.display().to_string(),
        "loaded_at": set.loaded_at,
        "rule_count": set.rules.len(),
        "error": set.file_error,
    })
}

pub async fn rules_status(State(s): State<Arc<AppState>>) -> Json<Value> {
    Json(status_json(&s))
}

pub async fn rules_reload(State(s): State<Arc<AppState>>) -> ApiResult<Json<Value>> {
    s.reload_rules().await;
    let mut v = status_json(&s);
    v["rules"] = serde_json::to_value(s.rule_views().await?).map_err(ApiError::internal)?;
    Ok(Json(v))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToggleReq {
    enabled: bool,
}

pub async fn rules_patch(
    State(s): State<Arc<AppState>>,
    Path(name): Path<String>,
    body: Bytes,
) -> ApiResult<Json<RuleView>> {
    let r: ToggleReq = parse_body(&body)?;
    Ok(Json(s.set_rule_enabled(&name, r.enabled).await?))
}

pub async fn rules_firings(
    State(s): State<Arc<AppState>>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Vec<RuleFiring>>> {
    let limit = q
        .get("limit")
        .and_then(|l| l.parse::<u32>().ok())
        .unwrap_or(50)
        .min(500);
    let rule = q.get("rule").filter(|r| !r.is_empty());
    Ok(Json(
        s.store
            .list_firings(rule.map(String::as_str), limit)
            .await?,
    ))
}

/// `GET /api/config/pr_commands` (docs/api.md).
pub async fn pr_commands_get(
    State(s): State<Arc<AppState>>,
) -> ApiResult<Json<crate::config_write::PrCommandsView>> {
    Ok(Json(s.pr_commands_view()))
}

/// `PUT /api/config/pr_commands`: edit those keys in `config.toml` and reload (docs/api.md).
pub async fn pr_commands_put(
    State(s): State<Arc<AppState>>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let patch: crate::config_write::PrCommandsPatch = parse_body(&body)?;
    let (view, restart) = s.set_pr_commands(patch).await?;
    let mut v = serde_json::to_value(view).map_err(|e| ApiError::Internal(e.to_string()))?;
    v["restart_required"] = json!(restart);
    Ok(Json(v))
}

/// `POST /api/config/reload`: re-read `config.toml` (docs/api.md).
pub async fn config_reload(State(s): State<Arc<AppState>>) -> ApiResult<Json<Value>> {
    let restart = s.reload_config().await?;
    Ok(Json(
        json!({ "applied": true, "restart_required": restart }),
    ))
}
