//! `spawn_task` (MCP tool, `POST /internal/spawn-task`): an agent starts another orochi task in
//! its own repo. The new task is independent once started (no parent link, no messaging back):
//! it shows up in the task list like one the user made, with a transcript note naming the task
//! that started it. It runs with the caller's permission mode, so an agent cannot start a task
//! more permissive than itself; the tool is not pre-allowed, so each call asks the user.
//!
//! `archive_task` (MCP tool, `POST /internal/archive-task`): an agent archives another task of
//! its repo (for instance one it spawned and is finished with). The daemon asks the user before
//! every archive ([`ARCHIVE_PERMISSION`]), so no permission mode (not even `auto`'s classifier)
//! can skip it; the MCP tool is pre-allowed in Claude so that this is the only prompt. A plain
//! archive refuses a task with unsaved work up front; `force` discards that work and asks under
//! a name of its own ([`FORCE_ARCHIVE_PERMISSION`]).

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use crate::tasks::CreateTask;
use crate::TaskSettingsInput;
use orochi_core::transcript::SystemLevel;
use orochi_core::{Decision, SessionId, TaskId, TaskKind};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Debug, Deserialize)]
pub struct SpawnTaskReq {
    pub session_id: String,
    pub prompt: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

impl AppState {
    /// Start a task in the caller's repo with the caller's permission mode.
    pub(crate) async fn spawn_task(self: &Arc<Self>, req: SpawnTaskReq) -> ApiResult<Value> {
        if req.prompt.trim().is_empty() {
            return Err(ApiError::BadRequest("prompt must not be empty".into()));
        }
        let session = self.store.get_session(&SessionId(req.session_id)).await?;
        let caller = self.store.get_task(&session.task_id).await?;
        if caller.done_at.is_some() {
            return Err(ApiError::Conflict(
                "this task is done; it cannot start others".into(),
            ));
        }
        // The caller's effective mode (its own, its kind's or the global default), pinned on
        // the new task so a later config change cannot loosen it either.
        let (mode, _, _) = self.session_settings(&caller)?;
        let settings = TaskSettingsInput {
            permission_mode: Some(mode.clone()),
            model: req.model,
            effort: req.effort,
        };
        let view = self
            .create_task(CreateTask {
                repo_id: caller.repo_id.clone(),
                title: req.title,
                prompt: req.prompt,
                kind: Some(TaskKind::Work),
                pr_number: None,
                harness: None,
                settings,
                // Like a task the user starts: the session enters a worktree itself when it
                // needs one.
                worktree: false,
            })
            .await?;
        let id = view.task.id.clone();
        let note = format!("started by task {} ({})", caller.title, caller.id.as_str());
        self.system_note(&id, None, SystemLevel::Info, note).await;
        self.audit(
            "task_spawned",
            Some(id.as_str()),
            json!({"by_task": caller.id, "permission_mode": mode}),
        )
        .await;
        Ok(json!({
            "task_id": id,
            "title": view.task.title,
            "permission_mode": mode,
            "message": format!(
                "Started task {:?} ({}). It runs on its own and reports to the user, not to you; \
                 you cannot message it or read its results.",
                view.task.title,
                id.as_str()
            ),
        }))
    }
}

/// The tool name the daemon asks permission under for an `archive_task` call. It differs from
/// the MCP tool's own (pre-allowed) name `mcp__orochi__archive_task`, so the pre-allow never
/// answers it.
pub const ARCHIVE_PERMISSION: &str = "archive_task";

/// The same for a forced archive: a name of its own, so "always allow" given for plain
/// archives never covers discarding work.
pub const FORCE_ARCHIVE_PERMISSION: &str = "archive_task (force: discard unsaved work)";

#[derive(Debug, Deserialize)]
pub struct ArchiveTaskReq {
    pub session_id: String,
    pub task_id: String,
    /// Discard unsaved work (uncommitted or unpushed changes in the task's worktree). Asks the
    /// user first.
    #[serde(default)]
    pub force: bool,
}

impl AppState {
    /// Archive a task of the caller's repo (not the caller's own). With `force`, the user is
    /// asked first; a denial is `403`.
    pub(crate) async fn agent_archive_task(
        self: &Arc<Self>,
        req: ArchiveTaskReq,
    ) -> ApiResult<Value> {
        let session_id = SessionId(req.session_id);
        let session = self.store.get_session(&session_id).await?;
        let caller = self.store.get_task(&session.task_id).await?;
        let id = TaskId(req.task_id.trim().to_string());
        // Tasks of other repos are reported as missing, not as forbidden.
        let missing = || ApiError::NotFound(format!("no task {} in this repo", id.as_str()));
        let target = match self.store.get_task(&id).await {
            Ok(t) if t.repo_id == caller.repo_id => t,
            Ok(_) | Err(orochi_store::StoreError::NotFound(_)) => return Err(missing()),
            Err(e) => return Err(e.into()),
        };
        if target.id == caller.id {
            return Err(ApiError::BadRequest(
                "a task cannot archive itself; end your turn and let the user archive it".into(),
            ));
        }
        if target.archived_at.is_some() {
            return Ok(json!({
                "task_id": id,
                "title": target.title,
                "archived": true,
                "message": format!("task {:?} was already archived", target.title),
            }));
        }
        // Refuse a plain archive that would fail anyway before asking the user about it
        // (`finish_task` checks again after the approval).
        if !req.force && target.done_at.is_none() {
            if let Some(slot) = self.store.slot_for_task(&id).await? {
                let status = crate::tasks::fresh_slot_status(&slot.path).await?;
                if !status.is_clean() {
                    return Err(ApiError::Conflict(crate::tasks::describe_unsafe(&status)));
                }
            }
        }
        // Always the user's call, whatever the permission mode (the MCP tool is pre-allowed in
        // Claude so that this is the one prompt, and `auto`'s classifier cannot skip it).
        let (tool, what) = if req.force {
            (
                FORCE_ARCHIVE_PERMISSION,
                "discarding the task's unsaved work",
            )
        } else {
            (ARCHIVE_PERMISSION, "archiving the task")
        };
        let res = self
            .request_permission(
                &session_id,
                tool,
                None,
                json!({"task_id": id, "title": target.title, "force": req.force}),
            )
            .await?;
        if res.decision != Decision::Allow {
            return Err(ApiError::Forbidden(format!(
                "the user did not allow {what}{}",
                res.message.map(|m| format!(": {m}")).unwrap_or_default()
            )));
        }
        self.archive_task(&id, req.force).await?;
        self.system_note(
            &id,
            None,
            SystemLevel::Info,
            format!(
                "archived{} by task {} ({})",
                if req.force {
                    " (unsaved work discarded)"
                } else {
                    ""
                },
                caller.title,
                caller.id.as_str()
            ),
        )
        .await;
        self.audit(
            "task_archived_by_agent",
            Some(id.as_str()),
            json!({"by_task": caller.id, "force": req.force}),
        )
        .await;
        Ok(json!({
            "task_id": id,
            "title": target.title,
            "archived": true,
            "message": format!("Archived task {:?}. The user can unarchive it.", target.title),
        }))
    }
}
