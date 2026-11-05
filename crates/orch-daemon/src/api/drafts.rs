//! M4 endpoints: drafts, rules, task draft shortcuts (docs/api-m4.md).

use super::{parse_body, parse_body_or_empty};
use crate::drafts::{AgentDraftReq, DraftPatch, OpenPrOpts};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use orch_core::{
    Draft, DraftId, DraftKind, DraftSource, DraftStatus, RuleFiring, RuleView, TaskId,
};
use orch_store::DraftFilter;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

fn enum_param<T: DeserializeOwned>(q: &HashMap<String, String>, k: &str) -> ApiResult<Option<T>> {
    match q.get(k).filter(|v| !v.is_empty()) {
        Some(v) => serde_json::from_value(Value::String(v.clone()))
            .map(Some)
            .map_err(|_| ApiError::BadRequest(format!("bad {k} {v:?}"))),
        None => Ok(None),
    }
}

pub async fn list(
    State(s): State<Arc<AppState>>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Vec<Draft>>> {
    let status = match q.get("status").map(String::as_str) {
        None | Some("") => Some(DraftStatus::Pending),
        Some("all") => None,
        Some(_) => enum_param::<DraftStatus>(&q, "status")?,
    };
    let f = DraftFilter {
        status,
        kind: enum_param::<DraftKind>(&q, "kind")?,
        task_id: q
            .get("task_id")
            .filter(|t| !t.is_empty())
            .map(|t| TaskId(t.clone())),
    };
    Ok(Json(s.list_drafts(f).await?))
}

pub async fn get(State(s): State<Arc<AppState>>, Path(id): Path<String>) -> ApiResult<Json<Draft>> {
    Ok(Json(s.store.get_draft(&DraftId(id)).await?))
}

pub async fn patch(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<Draft>> {
    let p: DraftPatch = parse_body(&body)?;
    Ok(Json(s.edit_draft(&DraftId(id), p).await?))
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct ApproveReq {
    rev: Option<u32>,
}

pub async fn approve(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<Draft>> {
    let r: ApproveReq = parse_body_or_empty(&body)?;
    Ok(Json(s.approve_draft(&DraftId(id), r.rev).await?))
}

pub async fn discard(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Draft>> {
    Ok(Json(s.discard_draft(&DraftId(id)).await?))
}

pub async fn task_push(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<(StatusCode, Json<Draft>)> {
    let d = s
        .push_draft_for_task(&TaskId(id), DraftSource::User, None)
        .await?;
    Ok((StatusCode::CREATED, Json(d)))
}

pub async fn task_open_pr(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Draft>)> {
    let o: OpenPrOpts = parse_body_or_empty(&body)?;
    let d = s
        .open_pr_draft_for_task(&TaskId(id), o, DraftSource::User, None)
        .await?;
    Ok((StatusCode::CREATED, Json(d)))
}

/// `POST /internal/drafts`: from the `orch` MCP tools (agent token or user token).
pub async fn internal_create(
    State(s): State<Arc<AppState>>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let req: AgentDraftReq = parse_body(&body)?;
    let d = s.agent_create_draft(req).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "draft_id": d.id,
            "status": d.status,
            "message": "Draft created and waiting for the user's approval. Nothing has been sent or pushed.",
        })),
    ))
}

// ---- rules ----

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
