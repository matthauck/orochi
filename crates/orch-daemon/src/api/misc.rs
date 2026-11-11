use super::parse_body;
use crate::error::ApiResult;
use crate::state::AppState;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::Json;
use orch_core::{Decision, InboxItem, PendingPermission, PermissionId};
use orch_store::UsageReport;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

pub async fn pending_permissions(
    State(s): State<Arc<AppState>>,
) -> ApiResult<Json<Vec<PendingPermission>>> {
    Ok(Json(s.store.list_pending_permissions().await?))
}

#[derive(Deserialize)]
struct DecideReq {
    decision: Decision,
    message: Option<String>,
    #[serde(default)]
    remember: bool,
    /// `AskUserQuestion` only: answers keyed by question text (implies allow).
    answers: Option<serde_json::Map<String, Value>>,
}

pub async fn decide(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: DecideReq = parse_body(&body)?;
    if let Some(answers) = req.answers {
        if req.decision != Decision::Allow {
            return Err(crate::error::ApiError::BadRequest(
                "answers need decision \"allow\"".into(),
            ));
        }
        s.answer_question(&PermissionId(id), answers).await?;
        return Ok(Json(json!({"ok": true})));
    }
    s.resolve_permission(
        &PermissionId(id),
        req.decision,
        req.message,
        req.remember,
        "user",
    )
    .await?;
    Ok(Json(json!({"ok": true})))
}

pub async fn inbox(State(s): State<Arc<AppState>>) -> ApiResult<Json<Vec<InboxItem>>> {
    Ok(Json(s.store.inbox().await?))
}

pub async fn usage(State(s): State<Arc<AppState>>) -> ApiResult<Json<UsageReport>> {
    Ok(Json(s.store.usage_report(30).await?))
}

/// `GET /api/subwork/running`: every running subagent / background job across tasks whose
/// latest session is not tmux (a tmux session outlives a daemon restart, so its sub-work is
/// not at risk). `orch drain` / `orch stop` wait on this.
pub async fn subwork_running(State(s): State<Arc<AppState>>) -> ApiResult<Json<serde_json::Value>> {
    let mut items = Vec::new();
    for id in s.store.subwork_task_ids() {
        let act = s.store.subwork_activity(&id);
        if !act.any_running() {
            continue;
        }
        if let Some(sess) = s.store.latest_session_for_task(&id).await? {
            if sess.harness == orch_harness::tmux::HARNESS_NAME {
                continue;
            }
        }
        let title = match s.store.get_task(&id).await {
            Ok(t) => t.title,
            Err(_) => continue,
        };
        let groups = [
            ("subagent", &act.subagents),
            ("background", &act.background),
        ];
        for (kind, list) in groups {
            for w in list.iter().filter(|w| w.is_running()) {
                items.push(serde_json::json!({
                    "task_id": id, "task_title": title, "kind": kind, "id": w.id,
                    "label": w.label, "detail": w.detail, "started_at": w.started_at,
                }));
            }
        }
    }
    items.sort_by(|a, b| {
        (a["started_at"].to_string(), a["id"].to_string())
            .cmp(&(b["started_at"].to_string(), b["id"].to_string()))
    });
    Ok(Json(serde_json::json!({ "items": items })))
}
