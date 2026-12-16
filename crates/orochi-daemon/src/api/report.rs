//! `/api/tasks/:id/report*`: the task report (docs/report.md).

use super::parse_body_or_empty;
use crate::client_sessions::Caller;
use crate::error::{ApiError, ApiResult};
use crate::report::ItemPatch;
use crate::state::AppState;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::Extension;
use axum::Json;
use orochi_core::{ReportChoice, ReportItem, ReportItemId, ReportStatus, TaskId};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

pub async fn list(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<ReportItem>>> {
    let id = TaskId(id);
    s.store.get_task(&id).await?;
    Ok(Json(s.store.list_report(&id).await?))
}

#[derive(Deserialize)]
struct ResponseReq {
    choice: ReportChoice,
    #[serde(default)]
    note: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct PatchReq {
    /// Absent: unchanged; `null`: clear a pending response.
    #[serde(default, deserialize_with = "present")]
    response: Option<Option<ResponseReq>>,
    #[serde(default)]
    status: Option<ReportStatus>,
}

/// A field that is present, `null` included (`Some(None)`), as opposed to absent (`None`).
fn present<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

/// `{response: {choice, note?} | null}` and/or `{status}` (a follow-up's).
pub async fn patch(
    State(s): State<Arc<AppState>>,
    Path((id, item)): Path<(String, String)>,
    body: Bytes,
) -> ApiResult<Json<ReportItem>> {
    let req: PatchReq = parse_body_or_empty(&body)?;
    if req.response.is_none() && req.status.is_none() {
        return Err(ApiError::BadRequest(
            "nothing to change: give response or status".into(),
        ));
    }
    let patch = ItemPatch {
        response: req.response.map(|r| r.map(|r| (r.choice, r.note))),
        status: req.status,
    };
    Ok(Json(
        s.patch_report_item(&TaskId(id), &ReportItemId(item), patch)
            .await?,
    ))
}

pub async fn send(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    super::sessions::check_mobile_prompt(&s, &caller, &TaskId(id.clone())).await?;
    let out = s.send_report(&TaskId(id)).await?;
    Ok(Json(json!({
        "message_text": out.message_text,
        "item_ids": out.item_ids,
        "queued": out.queued,
    })))
}
