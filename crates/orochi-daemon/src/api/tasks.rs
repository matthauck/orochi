use super::{parse_body, parse_body_or_empty};
use crate::branch_cleanup::BranchChoice;
use crate::client_sessions::Caller;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use crate::tasks::CreateTask;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Extension;
use axum::Json;
use orochi_core::event::TaskView;
use orochi_core::{Event, RepoId, TaskId, TaskKind, TurnRecord};
use orochi_store::{ArchivedFilter, TaskFilter, TaskPatch};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

fn flag(q: &HashMap<String, String>, k: &str) -> bool {
    q.get(k).is_some_and(|v| v == "true" || v == "1")
}

pub async fn list(
    State(s): State<Arc<AppState>>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Vec<TaskView>>> {
    let turn = match q.get("turn").filter(|t| !t.is_empty()) {
        Some(t) => Some(
            serde_json::from_value(Value::String(t.clone()))
                .map_err(|_| ApiError::BadRequest(format!("bad turn filter {t:?}")))?,
        ),
        None => None,
    };
    let archived = match q.get("archived").map(String::as_str) {
        None | Some("") | Some("false") | Some("0") => ArchivedFilter::Exclude,
        Some("true") | Some("1") | Some("only") => ArchivedFilter::Only,
        Some("all") => ArchivedFilter::All,
        Some(o) => return Err(ApiError::BadRequest(format!("bad archived filter {o:?}"))),
    };
    let filter = TaskFilter {
        include_done: flag(&q, "include_done"),
        archived,
        repo_id: q
            .get("repo_id")
            .filter(|r| !r.is_empty())
            .map(|r| RepoId(r.clone())),
        turn,
    };
    Ok(Json(s.store.list_task_views(&filter).await?))
}

#[derive(Deserialize)]
struct CreateReq {
    repo_id: String,
    title: Option<String>,
    prompt: String,
    /// Ids from `POST /api/attachments`.
    #[serde(default)]
    attachments: Vec<String>,
    kind: Option<TaskKind>,
    harness: Option<String>,
    permission_mode: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    /// Lease a worktree slot up front instead of starting in the shared main checkout.
    #[serde(default)]
    worktree: bool,
}

pub async fn create(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<TaskView>)> {
    let req: CreateReq = parse_body(&body)?;
    let permission_mode = super::sessions::mobile_mode(&caller, req.permission_mode)?;
    super::sessions::check_mobile_text(&caller, &req.prompt)?;
    let view = s
        .create_task(CreateTask {
            repo_id: RepoId(req.repo_id),
            title: req.title,
            prompt: req.prompt,
            attachments: req.attachments,
            kind: req.kind,
            pr_number: None,
            harness: req.harness,
            settings: crate::TaskSettingsInput {
                permission_mode,
                model: req.model,
                effort: req.effort,
            },
            worktree: req.worktree,
        })
        .await?;
    Ok((StatusCode::CREATED, Json(view)))
}

pub async fn get(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<TaskView>> {
    Ok(Json(s.store.get_task_view(&TaskId(id)).await?))
}

/// Distinguish an absent key (`None`) from an explicit `null` (`Some(None)`).
fn double_option<'de, D>(d: D) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(d).map(Some)
}

fn double_option_bool<'de, D>(d: D) -> Result<Option<Option<bool>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<bool>::deserialize(d).map(Some)
}

#[derive(Deserialize)]
struct SettingsReq {
    #[serde(default, deserialize_with = "double_option_bool")]
    auto_resume: Option<Option<bool>>,
    #[serde(default, deserialize_with = "double_option")]
    permission_mode: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    model: Option<Option<String>>,
    #[serde(default, deserialize_with = "double_option")]
    effort: Option<Option<String>>,
    #[serde(default)]
    title: Option<String>,
    /// The branch the diff is against; `null` = the PR's base / the default branch.
    #[serde(default, deserialize_with = "double_option")]
    base_branch: Option<Option<String>>,
    /// The task to group this one under; `null` = top level.
    #[serde(default, deserialize_with = "double_option")]
    parent_id: Option<Option<String>>,
}

/// `PATCH /api/tasks/:id`: change title / permission mode / model / effort / auto_resume /
/// base_branch / parent_id (`null` = back to default).
pub async fn patch_settings(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<TaskView>> {
    let req: SettingsReq = parse_body(&body)?;
    if caller.is_mobile() && req.permission_mode.is_some() {
        return Err(ApiError::mobile_denied("changing the permission mode"));
    }
    if let Some(v) = req.auto_resume {
        s.set_task_auto_resume(&TaskId(id.clone()), v).await?;
    }
    if let Some(b) = req.base_branch {
        s.set_base_branch(&TaskId(id.clone()), b, "user").await?;
    }
    if let Some(p) = req.parent_id {
        let p = p.map(|p| p.trim().to_string()).filter(|p| !p.is_empty());
        s.set_parent(&TaskId(id.clone()), p.map(TaskId), "user")
            .await?;
    }
    let view = s
        .update_task_settings(
            &TaskId(id),
            crate::TaskSettingsChange {
                permission_mode: req.permission_mode,
                model: req.model,
                effort: req.effort,
                title: req.title,
            },
        )
        .await?;
    Ok(Json(view))
}

/// `GET /api/options`: allowed permission modes, efforts, suggested models and defaults.
/// A mobile client sees only `auto`, as the default for every kind.
pub async fn options(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
) -> Json<Value> {
    let mut v = s.options_json();
    if caller.is_mobile() {
        if let Some(m) = v["permission_modes"].as_array_mut() {
            m.retain(|m| m["id"] == "auto");
        }
        if let Some(d) = v["defaults"].as_object_mut() {
            for k in d.values_mut() {
                k["permission_mode"]["value"] = json!("auto");
            }
        }
    }
    Json(v)
}

#[derive(Deserialize)]
struct MessageReq {
    #[serde(default)]
    text: String,
    /// Ids from `POST /api/tasks/:id/attachments`.
    #[serde(default)]
    attachments: Vec<String>,
    /// Write to the agent right away even if a turn is running ("steer now").
    #[serde(default)]
    steer: bool,
    /// Spans of `text` the user pasted as large blocks (display only).
    #[serde(default)]
    pasted: Vec<orochi_core::TextSpan>,
    /// Hold it until the usage window resets ([`crate::deferred`]).
    #[serde(default)]
    at_reset: bool,
}

/// `GET /api/tasks/:id/attach`: tmux target of an interactive (`claude-tmux`) session.
pub async fn attach(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    Ok(Json(s.attach_info(&TaskId(id)).await?))
}

pub async fn message(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let req: MessageReq = parse_body(&body)?;
    super::sessions::check_mobile_text(&caller, &req.text)?;
    super::sessions::check_mobile_prompt(&s, &caller, &TaskId(id.clone())).await?;
    // Run to the end even if the client goes away (a closed tab, a dropped tunnel, a timeout):
    // a send cut off halfway could leave its message recorded but never written to the agent.
    let (queued, entry) = super::detached(async move {
        if req.at_reset {
            s.send_message_at_reset(&TaskId(id), req.text, &req.attachments, req.pasted)
                .await
        } else {
            s.send_user_message(
                &TaskId(id),
                req.text,
                req.steer,
                &req.attachments,
                req.pasted,
            )
            .await
        }
    })
    .await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({"queued": queued, "entry": entry})),
    ))
}

#[derive(Deserialize)]
pub struct UploadQuery {
    /// Original file name (sanitized server side).
    name: Option<String>,
}

/// `POST /api/tasks/:id/attachments?name=<file name>`: raw file bytes with their `Content-Type`.
pub async fn upload_attachment(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    axum::extract::Query(q): axum::extract::Query<UploadQuery>,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> ApiResult<Json<orochi_core::AttachmentRef>> {
    Ok(Json(
        s.save_attachment(
            &TaskId(id),
            content_type(&headers),
            q.name.as_deref(),
            &body,
        )
        .await?,
    ))
}

/// `POST /api/attachments?name=<file name>`: a file for a task that does not exist yet
/// (`attachments` of `POST /api/tasks`).
pub async fn upload_new_attachment(
    State(s): State<Arc<AppState>>,
    axum::extract::Query(q): axum::extract::Query<UploadQuery>,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> ApiResult<Json<orochi_core::AttachmentRef>> {
    Ok(Json(
        s.save_new_attachment(content_type(&headers), q.name.as_deref(), &body)
            .await?,
    ))
}

fn content_type(headers: &axum::http::HeaderMap) -> &str {
    headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
}

/// `GET /api/tasks/:id/attachments/:att_id`: the stored bytes with their content type.
/// Uploads are arbitrary files served from the API origin, so they are sandboxed (CSP) and
/// anything but inline images and PDFs is sent as a download.
pub async fn get_attachment(
    State(s): State<Arc<AppState>>,
    Path((id, att)): Path<(String, String)>,
) -> ApiResult<axum::response::Response> {
    use axum::response::IntoResponse;
    let (r, bytes) = s.read_attachment(&TaskId(id), &att).await?;
    let inline =
        orochi_harness::is_inline_image(&r.media_type) || r.media_type == "application/pdf";
    let file = r
        .name
        .as_deref()
        .unwrap_or("attachment")
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect::<String>();
    let disposition = format!(
        "{}; filename=\"{file}\"",
        if inline { "inline" } else { "attachment" }
    );
    Ok((
        [
            (axum::http::header::CONTENT_TYPE, r.media_type),
            (axum::http::header::CONTENT_DISPOSITION, disposition),
            (
                axum::http::header::CACHE_CONTROL,
                "private, max-age=31536000, immutable".to_string(),
            ),
            (
                axum::http::header::HeaderName::from_static("x-content-type-options"),
                "nosniff".to_string(),
            ),
            (
                axum::http::header::CONTENT_SECURITY_POLICY,
                "sandbox".to_string(),
            ),
        ],
        bytes,
    )
        .into_response())
}

/// `GET /api/tasks/:id/completions`: skill / slash-command names for the message box.
pub async fn completions(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<orochi_core::Completions>> {
    Ok(Json(s.completions(&TaskId(id)).await?))
}

#[derive(Deserialize, Default)]
struct InterruptReq {
    /// Leave queued messages held, so the agent gets them as the next turn ("stop and read
    /// this"), instead of withdrawing them back to the user.
    #[serde(default)]
    keep_queued: bool,
    /// With nothing held to give back, take back the last prompt if the agent has not
    /// answered or acted on it: the conversation is rewound to before it (`snapped`).
    #[serde(default)]
    snap_back: bool,
}

pub async fn interrupt(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: InterruptReq = super::parse_body_or_empty(&body)?;
    let id = TaskId(id);
    let was_running = s.session_handle(&id).is_some_and(|h| h.running());
    let restored = s.interrupt(&id, req.keep_queued).await?;
    let snapped = if req.snap_back && !req.keep_queued && was_running && restored.is_empty() {
        s.snap_back(&id).await
    } else {
        None
    };
    let mut v = json!({"ok": true, "restored": restored});
    if let Some(m) = snapped {
        v["snapped"] = json!(m);
    }
    Ok(Json(v))
}

#[derive(Deserialize)]
struct RewindReq {
    seq: u64,
    #[serde(default)]
    restore: orochi_core::RewindRestore,
}

/// `POST /api/tasks/:id/rewind`: go back to before user message `seq`.
pub async fn rewind(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: RewindReq = parse_body(&body)?;
    if caller.is_mobile() && req.restore.code() {
        return Err(ApiError::mobile_denied("restoring files with a rewind"));
    }
    let r = s.rewind_task(&TaskId(id), req.seq, req.restore).await?;
    Ok(Json(
        serde_json::to_value(r).map_err(|e| ApiError::Internal(e.to_string()))?,
    ))
}

#[derive(Deserialize, Default)]
struct ForkReq {
    seq: Option<u64>,
    title: Option<String>,
}

/// `POST /api/tasks/:id/fork`: a new task continuing from before user message `seq` (or from
/// now).
pub async fn fork(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let req: ForkReq = parse_body_or_empty(&body)?;
    let r = s.fork_task(&TaskId(id), req.seq, req.title).await?;
    Ok((
        StatusCode::CREATED,
        Json(serde_json::to_value(r).map_err(|e| ApiError::Internal(e.to_string()))?),
    ))
}

#[derive(Deserialize)]
struct ShellReq {
    command: String,
}

/// `POST /api/tasks/:id/shell`: run a `!` command in the task's worktree.
pub async fn shell_run(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let req: ShellReq = parse_body(&body)?;
    let entry = s.run_shell(&TaskId(id), &req.command).await?;
    Ok((StatusCode::ACCEPTED, Json(json!({"entry": entry}))))
}

/// `POST /api/tasks/:id/shell/:run_id/kill`.
pub async fn shell_kill(
    State(s): State<Arc<AppState>>,
    Path((id, run_id)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    let entry = s
        .kill_shell(&TaskId(id), &orochi_core::ShellRunId(run_id))
        .await?;
    Ok(Json(json!({"entry": entry})))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct BackgroundReq {
    tool_use_id: Option<String>,
}

/// `POST /api/tasks/:id/background`: move a foreground command / subagent (or all of them) to
/// the background, like Ctrl+B.
pub async fn background(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: BackgroundReq = super::parse_body_or_empty(&body)?;
    s.background(&TaskId(id), req.tool_use_id).await?;
    Ok(Json(json!({"ok": true})))
}

/// `POST /api/tasks/:id/activity/:subwork_id/stop`: stop one running subagent / background job.
pub async fn stop_activity(
    State(s): State<Arc<AppState>>,
    Path((id, subwork_id)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    s.stop_activity(&TaskId(id), &subwork_id).await?;
    Ok(Json(json!({"ok": true})))
}

/// `GET /api/tasks/:id/activity/:subwork_id/output`: the end of a background job's output.
pub async fn background_output(
    State(s): State<Arc<AppState>>,
    Path((id, subwork_id)): Path<(String, String)>,
) -> ApiResult<Json<Value>> {
    Ok(Json(s.background_output(&TaskId(id), &subwork_id).await?))
}

pub async fn withdraw_message(
    State(s): State<Arc<AppState>>,
    Path((id, seq)): Path<(String, u64)>,
) -> ApiResult<Json<Value>> {
    let r = s.withdraw_message(&TaskId(id), seq).await?;
    Ok(Json(json!({"restored": [r]})))
}

pub async fn steer_queued_message(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    Path((id, seq)): Path<(String, u64)>,
) -> ApiResult<(axum::http::StatusCode, Json<Value>)> {
    super::sessions::check_mobile_prompt(&s, &caller, &TaskId(id.clone())).await?;
    let entry = s.steer_queued_message(&TaskId(id), seq).await?;
    Ok((
        axum::http::StatusCode::ACCEPTED,
        Json(json!({"queued": false, "entry": entry})),
    ))
}

#[derive(Deserialize, Default)]
struct DoneReq {
    #[serde(default)]
    force: bool,
    /// Archive every task grouped under this one too.
    #[serde(default)]
    children: bool,
    /// What to do with an unmerged branch: `delete` or `keep` (absent = `409 branch_unmerged`).
    #[serde(default)]
    branch: Option<String>,
    /// Kill what still runs in the task's terminal (absent = `409 terminal_busy`).
    #[serde(default)]
    kill_terminal: bool,
    /// Archive even with follow-ups still open (absent = `409 open_follow_ups`).
    #[serde(default)]
    allow_open_follow_ups: bool,
}

impl DoneReq {
    fn branch_choice(&self, q: &HashMap<String, String>) -> ApiResult<BranchChoice> {
        BranchChoice::parse(
            self.branch
                .as_deref()
                .or(q.get("branch").map(String::as_str))
                .unwrap_or(""),
        )
    }
}

/// A mobile client may not force an archive or delete the branch.
fn check_mobile_archive(caller: &Caller, force: bool, branch: BranchChoice) -> ApiResult<()> {
    if caller.is_mobile() && force {
        return Err(ApiError::mobile_denied("a forced archive"));
    }
    if caller.is_mobile() && branch == BranchChoice::Delete {
        return Err(ApiError::mobile_denied("deleting a branch"));
    }
    Ok(())
}

/// Deprecated alias of `archive` (a task is finished in one step now).
pub async fn done(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> ApiResult<Json<TaskView>> {
    let req: DoneReq = parse_body_or_empty(&body)?;
    let force = req.force || flag(&q, "force");
    let branch = req.branch_choice(&q)?;
    check_mobile_archive(&caller, force, branch)?;
    let kill = req.kill_terminal || flag(&q, "kill_terminal");
    let follow_ups = req.allow_open_follow_ups || flag(&q, "allow_open_follow_ups");
    Ok(Json(
        s.archive_tree(&TaskId(id), force, false, branch, kill, follow_ups)
            .await?,
    ))
}

pub async fn seen(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let id = TaskId(id);
    let view = s.store.get_task_view(&id).await?;
    let n = view.turn_count;
    s.store
        .update_task(
            &id,
            &TaskPatch {
                seen_turn: Some(Some(n)),
                ..Default::default()
            },
        )
        .await?;
    let task = s.store.get_task_view(&id).await?;
    s.publish(Event::TaskUpdated { task });
    Ok(Json(json!({"seen_turn": n})))
}

pub async fn transcript(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let id = TaskId(id);
    s.store.get_task(&id).await?;
    let num = |k: &str| -> ApiResult<Option<u64>> {
        q.get(k)
            .filter(|v| !v.is_empty())
            .map(|v| {
                v.parse::<u64>()
                    .map_err(|_| ApiError::BadRequest(format!("bad {k}")))
            })
            .transpose()
    };
    let after = num("after")?.unwrap_or(0);
    let limit = num("limit")?.unwrap_or(500).clamp(1, 5000) as u32;
    let entries = s.store.list_transcript(&id, after, Some(limit)).await?;
    let last_seq = entries.last().map(|e| e.seq).unwrap_or(after);
    Ok(Json(json!({"entries": entries, "last_seq": last_seq})))
}

pub async fn turns(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<TurnRecord>>> {
    let id = TaskId(id);
    s.store.get_task(&id).await?;
    Ok(Json(s.store.list_turns(&id).await?))
}

/// Branches the task's worktree has had checked out, and their PRs (related branches / PRs).
pub async fn branches(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<crate::branches::TaskBranchView>>> {
    Ok(Json(s.task_branch_views(&TaskId(id)).await?))
}

pub async fn snooze(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<TaskView>> {
    let id = TaskId(id);
    let req: super::prs::SnoozeReq = parse_body(&body)?;
    let (until, until_activity) = super::prs::check_snooze(&req)?;
    s.task_not_done(&id).await?;
    s.store
        .update_task(
            &id,
            &TaskPatch {
                snoozed_until: Some(until),
                snooze_until_activity: Some(until_activity),
                ..Default::default()
            },
        )
        .await?;
    s.emit_task_updated_quiet(&id).await;
    s.publish(Event::InboxChanged);
    Ok(Json(s.store.get_task_view(&id).await?))
}

pub async fn unsnooze(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<TaskView>> {
    let id = TaskId(id);
    s.store
        .update_task(
            &id,
            &TaskPatch {
                snoozed_until: Some(None),
                snooze_until_activity: Some(false),
                ..Default::default()
            },
        )
        .await?;
    s.emit_task_updated_quiet(&id).await;
    s.publish(Event::InboxChanged);
    Ok(Json(s.store.get_task_view(&id).await?))
}

pub async fn archive(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    body: Bytes,
) -> ApiResult<Json<TaskView>> {
    let req: DoneReq = parse_body_or_empty(&body)?;
    let force = req.force || flag(&q, "force");
    let children = req.children || flag(&q, "children");
    let branch = req.branch_choice(&q)?;
    check_mobile_archive(&caller, force, branch)?;
    let kill = req.kill_terminal || flag(&q, "kill_terminal");
    let follow_ups = req.allow_open_follow_ups || flag(&q, "allow_open_follow_ups");
    Ok(Json(
        s.archive_tree(&TaskId(id), force, children, branch, kill, follow_ups)
            .await?,
    ))
}

pub async fn unarchive(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<TaskView>> {
    Ok(Json(s.unarchive_task(&TaskId(id)).await?))
}

#[derive(Deserialize, Default)]
struct ArchiveDoneReq {
    repo_id: Option<String>,
}

/// `POST /api/tasks/archive_done`: archive every done task (optionally of one repo).
pub async fn archive_done(State(s): State<Arc<AppState>>, body: Bytes) -> ApiResult<Json<Value>> {
    let req: ArchiveDoneReq = parse_body_or_empty(&body)?;
    let repo = req.repo_id.filter(|r| !r.is_empty()).map(RepoId);
    let ids = s.archive_done_tasks(repo.as_ref(), None).await?;
    Ok(Json(json!({"archived": ids.len(), "task_ids": ids})))
}

/// `DELETE /api/tasks/:id[?dry_run=true]`.
pub async fn delete(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<orochi_core::TaskDeleteSummary>> {
    // A dry run only reports what would go.
    if caller.is_mobile() && !flag(&q, "dry_run") {
        return Err(ApiError::mobile_denied("deleting a task"));
    }
    Ok(Json(s.delete_task(&TaskId(id), flag(&q, "dry_run")).await?))
}
