use super::{detached, parse_body, parse_body_or_empty};
use crate::error::ApiResult;
use crate::state::AppState;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use orochi_core::{Repo, RepoId, Slot};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Deserialize)]
struct AgentRulesReq {
    text: String,
    /// The revision the edit started from; a mismatch is `409`. Absent: no check.
    #[serde(default)]
    revision: Option<String>,
}

/// `GET /api/repos/:id/agent-rules`: my extra instructions for agents in this repo.
pub async fn get_agent_rules(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let repo = s.store.get_repo(&RepoId(id)).await?;
    Ok(Json(crate::agent_rules::rules_json(&repo).await?))
}

/// `PUT /api/repos/:id/agent-rules` `{"text", "revision"?}`: replace them (blank removes them).
pub async fn put_agent_rules(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let req: AgentRulesReq = parse_body(&body)?;
    let repo = s.store.get_repo(&RepoId(id)).await?;
    Ok(Json(
        s.set_agent_rules(&repo, &req.text, req.revision.as_deref(), "user")
            .await?,
    ))
}

/// `GET /api/repos/:id/branches`: branches a task's diff can be based on, newest first.
pub async fn base_branches(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let repo = s.store.get_repo(&RepoId(id)).await?;
    let branches = s.base_branch_choices(&repo).await?;
    Ok(Json(
        json!({"default_branch": repo.default_branch, "branches": branches}),
    ))
}

pub async fn list(State(s): State<Arc<AppState>>) -> ApiResult<Json<Vec<Repo>>> {
    Ok(Json(s.list_repos_view().await?))
}

#[derive(Deserialize)]
struct AddReq {
    remote_url: String,
    pool_size: Option<u32>,
}

pub async fn add(
    State(s): State<Arc<AppState>>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let req: AddReq = parse_body(&body)?;
    // The clone runs in the background (see `AppState::add_repo`): no slots yet.
    let (repo, slots) = s.add_repo(&req.remote_url, req.pool_size).await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({"repo": repo, "slots": slots})),
    ))
}

#[derive(Deserialize, Default)]
pub struct RemoveQuery {
    #[serde(default)]
    force: bool,
    #[serde(default)]
    delete_files: bool,
}

pub async fn remove(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<RemoveQuery>,
) -> ApiResult<StatusCode> {
    let opts = crate::repos::RemoveRepo {
        force: q.force,
        delete_files: q.delete_files,
    };
    detached(async move { s.remove_repo(&RepoId(id), opts).await }).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, Default)]
struct DiscoverReq {
    path: Option<PathBuf>,
}

pub async fn discover(State(s): State<Arc<AppState>>, body: Bytes) -> ApiResult<Json<Value>> {
    let req: DiscoverReq = parse_body_or_empty(&body)?;
    let (imported, already) = s.discover_repos(req.path).await?;
    Ok(Json(
        json!({"imported": imported, "already_known": already}),
    ))
}

#[derive(Deserialize, Default)]
struct MoveReq {
    path: Option<PathBuf>,
    #[serde(default)]
    force: bool,
    #[serde(default)]
    dry_run: bool,
}

/// `POST /api/repos/:id/prune-branches[?dry_run=true]`: delete the repo's stale local branches.
pub async fn prune_branches(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> ApiResult<Json<crate::branch_cleanup::BranchPrune>> {
    let repo = s.store.get_repo(&RepoId(id)).await?;
    let dry_run = q.get("dry_run").is_some_and(|v| v == "true" || v == "1");
    Ok(Json(s.prune_repo_branches(&repo, dry_run).await?))
}

/// `POST /api/worktrees/prune[?dry_run=true]`: remove unused worktree slots of every repo.
pub async fn prune_worktrees(
    State(s): State<Arc<AppState>>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> ApiResult<Json<crate::worktrees::WorktreePrune>> {
    let dry_run = q.get("dry_run").is_some_and(|v| v == "true" || v == "1");
    Ok(Json(s.prune_worktrees(dry_run).await?))
}

/// `POST /api/repos/:id/move`.
pub async fn move_repo(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<orochi_core::RepoMove>> {
    let req: MoveReq = parse_body_or_empty(&body)?;
    let opts = crate::repo_move::MoveRepo {
        path: req.path,
        force: req.force,
        dry_run: req.dry_run,
    };
    let moved = detached(async move { s.move_repo(&RepoId(id), opts).await }).await?;
    Ok(Json(moved))
}

#[derive(Deserialize)]
struct RenameReq {
    remote_url: String,
}

/// `POST /api/repos/:id/rename` `{"remote_url"}`: the repo's remote has a new URL.
pub async fn rename_repo(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult<Json<Repo>> {
    let req: RenameReq = parse_body(&body)?;
    let repo = detached(async move { s.rename_repo(&RepoId(id), &req.remote_url).await }).await?;
    Ok(Json(repo))
}

pub async fn slots(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<Vec<Slot>>> {
    let id = RepoId(id);
    s.store.get_repo(&id).await?;
    Ok(Json(s.store.list_slots(&id).await?))
}

/// `GET /api/repos/:id/completions`: skill / slash-command names for a task not created yet.
pub async fn completions(
    State(s): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Json<orochi_core::Completions>> {
    Ok(Json(s.repo_completions(&RepoId(id)).await?))
}

/// `GET /api/completions`: the same with no repo chosen (user config dir only).
pub async fn global_completions(State(s): State<Arc<AppState>>) -> Json<orochi_core::Completions> {
    Json(s.global_completions().await)
}
