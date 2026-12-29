//! `/internal/*`: hooks and MCP tools of agent sessions. Every call acts as the session whose
//! agent token it carries ([`acting_session`]); a `session_id` in the body is only checked.

use super::parse_body;
use crate::client_sessions::Caller;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::Extension;
use axum::Json;
use orochi_core::{AgentStatus, CommentId, Decision, SessionId, TaskId};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

/// The session a request acts as: the one its agent token was minted for. A `session_id` the
/// body names must be that one (`403` otherwise), so a token read off disk never speaks for
/// another session. Token-free `Local` callers have no session here.
pub(crate) fn acting_session(caller: &Caller, claimed: Option<&str>) -> ApiResult<SessionId> {
    let Some(own) = caller.agent_session() else {
        return Err(ApiError::Forbidden(
            "this call needs an agent session's token".into(),
        ));
    };
    match claimed.filter(|c| !c.is_empty()) {
        Some(c) if c != own.as_str() => Err(ApiError::Forbidden(format!(
            "this agent token belongs to session {own}, not {c}"
        ))),
        _ => Ok(own.clone()),
    }
}

#[derive(Deserialize)]
struct PermReq {
    #[serde(default)]
    session_id: String,
    tool_name: String,
    #[serde(default)]
    input: Value,
    tool_use_id: Option<String>,
}

/// Long-poll: held open until the user decides. Only the session's own inbox.
pub async fn permissions(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: PermReq = parse_body(&body)?;
    let res = s
        .request_permission(
            &acting_session(&caller, Some(&req.session_id))?,
            &req.tool_name,
            req.tool_use_id.as_deref(),
            req.input.clone(),
        )
        .await?;
    Ok(Json(match res.decision {
        Decision::Allow => json!({
            "behavior": "allow",
            "updatedInput": res.updated_input.unwrap_or(req.input),
        }),
        Decision::Deny => json!({
            "behavior": "deny",
            "message": res.message.unwrap_or_else(|| "User denied".into()),
        }),
    }))
}

#[derive(Deserialize)]
struct CommentReplyReq {
    #[serde(default)]
    session_id: String,
    comment_id: String,
    body: String,
    #[serde(default)]
    resolve: bool,
}

/// `POST /internal/comment-reply` (`comment_reply` MCP tool): the agent
/// answers a diff line comment of its own task. `404` for a comment of another task.
pub async fn comment_reply(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let req: CommentReplyReq = parse_body(&body)?;
    let (c, resolved) = s
        .agent_comment_reply(
            &acting_session(&caller, Some(&req.session_id))?,
            &CommentId(req.comment_id),
            req.body,
            req.resolve,
        )
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "comment_id": c.id,
            "reply_to": c.reply_to,
            "resolved": resolved,
            "message": "Reply added to the comment thread.",
        })),
    ))
}

#[derive(Deserialize)]
struct StatusReq {
    #[serde(default)]
    session_id: String,
    status: String,
    #[serde(default)]
    reason: String,
}

/// `POST /internal/status` (`set_status` MCP tool): the agent reports the end-of-turn verdict.
/// `400` for an unknown status or a blank reason, `404` for a session that is not live.
pub async fn status(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: StatusReq = parse_body(&body)?;
    let status = AgentStatus::parse(req.status.trim()).ok_or_else(|| {
        ApiError::BadRequest(format!(
            "unknown status {:?} (needs_input, done, idle, blocked or waiting)",
            req.status
        ))
    })?;
    let reason: String = req.reason.trim().chars().take(200).collect();
    if reason.is_empty() {
        return Err(ApiError::BadRequest("reason must not be blank".into()));
    }
    s.record_tool_status(
        &acting_session(&caller, Some(&req.session_id))?,
        status,
        reason,
    )
    .await?;
    Ok(Json(json!({
        "status": status,
        "message": format!("status recorded: {}", status.as_str()),
    })))
}

#[derive(Deserialize)]
struct CiStatusReq {
    #[serde(default)]
    session_id: String,
    #[serde(default)]
    wait_secs: u64,
    sha: Option<String>,
    #[serde(default)]
    expect_checks: Vec<String>,
    /// URL or `owner/repo#n`; absent = the task's linked PR.
    pr: Option<String>,
}

/// `POST /internal/ci-status` (`ci_status` MCP tool): the CI state of the session's own PR
/// (or the one `pr` names, e.g. in the upstream of a fork), optionally held open until the checks
/// settle (at most `MAX_WAIT`). `409` when the task has no PR or `pr` is not from its repo, `404` when orochi has not mirrored it yet.
pub async fn ci_status(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: CiStatusReq = parse_body(&body)?;
    let out = s
        .ci_status(
            &acting_session(&caller, Some(&req.session_id))?,
            std::time::Duration::from_secs(req.wait_secs),
            req.sha.as_deref(),
            &req.expect_checks,
            req.pr.as_deref(),
        )
        .await?;
    Ok(Json(out))
}

#[derive(Deserialize)]
struct BaseBranchReq {
    #[serde(default)]
    session_id: String,
    /// `null` / absent = back to the PR's base / the default branch.
    branch: Option<String>,
}

/// `POST /internal/base-branch` (`set_base_branch` MCP tool): the agent picks the branch its
/// task's diff is against (stacked work, or the default branch again after a rebase).
pub async fn base_branch(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: BaseBranchReq = parse_body(&body)?;
    let session = s
        .store
        .get_session(&acting_session(&caller, Some(&req.session_id))?)
        .await?;
    let view = s
        .set_base_branch(&session.task_id, req.branch, "agent")
        .await?;
    let repo = s.store.get_repo(&view.task.repo_id).await?;
    let (branch, source) = s.effective_base_branch(&view.task, &repo).await;
    Ok(Json(json!({
        "base_branch": branch,
        "source": source,
        "message": format!("the task's diff is now against {branch}"),
    })))
}

#[derive(Deserialize)]
struct RepoRulesReq {
    #[serde(default)]
    session_id: String,
    /// Set for a write; absent for a read.
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    revision: Option<String>,
}

/// `POST /internal/repo-rules` (`get_repo_rules` / `set_repo_rules` MCP tools): the user's rules
/// for the session's repo. Without `text` it reads them; with `text` it replaces them, and then
/// `revision` (from a read) is required and must still be current (`409` otherwise).
pub async fn repo_rules(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: RepoRulesReq = parse_body(&body)?;
    let session = s
        .store
        .get_session(&acting_session(&caller, Some(&req.session_id))?)
        .await?;
    let task = s.store.get_task(&session.task_id).await?;
    let repo = s.store.get_repo(&task.repo_id).await?;
    let Some(text) = req.text else {
        return Ok(Json(crate::agent_rules::rules_json(&repo).await?));
    };
    // The rules reach every later session of the repo as the user's.
    if s.untrusted_source(&task).await {
        return Err(ApiError::Forbidden(
            "this task is untrusted, so it cannot change the rules every session of the repo \
             follows; ask the user to make the change"
                .into(),
        ));
    }
    let Some(rev) = req.revision.filter(|r| !r.trim().is_empty()) else {
        return Err(ApiError::BadRequest(
            "`revision` is required: read the rules with get_repo_rules first and pass the \
             revision it returned"
                .into(),
        ));
    };
    let mut out = s.set_agent_rules(&repo, &text, Some(&rev), "agent").await?;
    out["message"] = json!(
        "rules saved; they reach sessions that start (or resume) from now on, not ones already running"
    );
    Ok(Json(out))
}

/// `POST /internal/spawn-task` (`spawn_task` MCP tool): start another task in the session's repo
/// with the session's permission mode. `201` with `{task_id, title, permission_mode, message}`.
pub async fn spawn_task(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let mut req: crate::agent_tasks::SpawnTaskReq = parse_body(&body)?;
    req.session_id = acting_session(&caller, Some(&req.session_id))?.0;
    Ok((StatusCode::CREATED, Json(s.spawn_task(req).await?)))
}

/// `POST /internal/models` (read by the `orochi` MCP server for `spawn_task`'s schema): the
/// models a spawned task can use and the model and effort it gets when the call names none.
pub async fn models(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
) -> ApiResult<Json<Value>> {
    acting_session(&caller, None)?;
    let defaults = s
        .config()
        .effective_settings(orochi_core::TaskKind::Work, None, None, None);
    Ok(Json(json!({
        "models": s.available_models(),
        "default_model": defaults.model.value,
        "default_effort": defaults.effort.value,
    })))
}

/// `POST /internal/archive-task` (`archive_task` MCP tool): archive another task of the
/// session's repo. With `force` the request is held until the user decides (`403` if denied).
pub async fn archive_task(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let mut req: crate::agent_tasks::ArchiveTaskReq = parse_body(&body)?;
    req.session_id = acting_session(&caller, Some(&req.session_id))?.0;
    Ok(Json(s.agent_archive_task(req).await?))
}

/// `POST /internal/set-parent` (`set_parent` MCP tool): group a task of the session's repo
/// under another, or back at the top level.
pub async fn set_parent(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let mut req: crate::agent_tasks::SetParentReq = parse_body(&body)?;
    req.session_id = acting_session(&caller, Some(&req.session_id))?.0;
    Ok(Json(s.agent_set_parent(req).await?))
}

/// `POST /internal/list-tasks` (`list_tasks` MCP tool): the tasks related to the session's
/// (or all of them), with how to reach each.
pub async fn list_tasks(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let mut req: crate::agent_tasks::ListTasksReq = parse_body(&body)?;
    req.session_id = acting_session(&caller, Some(&req.session_id))?.0;
    Ok(Json(s.agent_list_tasks(req).await?))
}

/// `POST /internal/message-task` (`message_task` MCP tool): deliver a message to another
/// task's agent.
pub async fn message_task(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let mut req: crate::agent_tasks::MessageTaskReq = parse_body(&body)?;
    req.session_id = acting_session(&caller, Some(&req.session_id))?.0;
    // Delivered even if the calling MCP server gives up waiting (see `super::detached`).
    Ok(Json(
        super::detached(async move { s.agent_message_task(req).await }).await?,
    ))
}

#[derive(Deserialize)]
struct SnapReq {
    task_id: String,
    reason: Option<String>,
}

pub async fn snapshot(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: SnapReq = parse_body(&body)?;
    // Only the session's own task.
    let own = acting_session(&caller, None)?;
    let session = s.store.get_session(&own).await?;
    if session.task_id.as_str() != req.task_id {
        return Err(ApiError::Forbidden(
            "an agent token snapshots its own task only".into(),
        ));
    }
    let reason = req.reason.unwrap_or_else(|| "manual".into());
    let turn = s.hook_snapshot(&TaskId(req.task_id), &reason).await?;
    Ok(Json(json!({"created": turn.is_some(), "turn": turn})))
}

/// The orochi session a worktree hook acts for: the agent token's, or none for a plain
/// `claude` run (token-free `Local` on the socket), which may not name one.
fn hook_session(caller: &Caller, claimed: Option<SessionId>) -> ApiResult<Option<SessionId>> {
    match caller.agent_session() {
        Some(_) => acting_session(caller, claimed.as_ref().map(|c| c.as_str())).map(Some),
        None if claimed.is_some() => Err(ApiError::Forbidden(
            "an orochi session's worktree hook needs its agent token".into(),
        )),
        None => Ok(None),
    }
}

/// `POST /internal/enter-worktree` (`WorktreeCreate` hook): lease or create a slot for the
/// orochi session's task, or for a plain `claude` run in a clone, and return its path.
/// Idempotent per session.
pub async fn enter_worktree(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let mut req: crate::worktrees::EnterWorktreeReq = parse_body(&body)?;
    req.session_id = hook_session(&caller, req.session_id.take())?;
    let out = s.enter_worktree(&req).await?;
    Ok(Json(json!(out)))
}

/// `POST /internal/exit-worktree` (`WorktreeRemove` hook): release the session's slot unless it
/// holds unsaved work.
pub async fn exit_worktree(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let mut req: crate::worktrees::ExitWorktreeReq = parse_body(&body)?;
    req.session_id = hook_session(&caller, req.session_id.take())?;
    let out = s.exit_worktree(&req).await?;
    Ok(Json(json!(out)))
}

#[derive(Deserialize)]
struct WorktreeToolReq {
    #[serde(default)]
    session_id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    action: Option<String>,
}

/// `POST /internal/worktree-tool/enter` (`enter_worktree` MCP tool of a Codex session). `403`
/// for a session of another harness.
pub async fn tool_enter_worktree(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: WorktreeToolReq = parse_body(&body)?;
    let session = acting_session(&caller, Some(&req.session_id))?;
    Ok(Json(s.codex_enter_worktree(&session, req.name).await?))
}

/// `POST /internal/worktree-tool/exit` (`exit_worktree` MCP tool of a Codex session).
pub async fn tool_exit_worktree(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: WorktreeToolReq = parse_body(&body)?;
    let session = acting_session(&caller, Some(&req.session_id))?;
    Ok(Json(
        s.codex_exit_worktree(&session, req.action.as_deref())
            .await?,
    ))
}

/// `GET /internal/drain` (agent token): whether the daemon is draining, for the
/// `PreToolUse` hook. Cheap: no sub-work count.
pub async fn drain(State(s): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({"draining": s.is_draining()}))
}

#[derive(Deserialize)]
struct ReportReq {
    #[serde(default)]
    session_id: String,
    #[serde(default)]
    items: Vec<crate::report::ItemInput>,
}

/// `POST /internal/report` (`report` MCP tool): add to or update the session's task report
/// (docs/report.md). `400` names the first invalid item; nothing is written then.
pub async fn report(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: ReportReq = parse_body(&body)?;
    let out = s
        .agent_report(&acting_session(&caller, Some(&req.session_id))?, req.items)
        .await?;
    Ok(Json(out))
}
