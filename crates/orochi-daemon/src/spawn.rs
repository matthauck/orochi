//! `spawn_task` (MCP tool, `POST /internal/spawn-task`): an agent starts another orochi task in
//! its own repo. The new task is independent once started (no parent link, no messaging back):
//! it shows up in the task list like one the user made, with a transcript note naming the task
//! that started it. It runs with the caller's permission mode, so an agent cannot start a task
//! more permissive than itself; the tool is not pre-allowed, so each call asks the user.

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use crate::tasks::CreateTask;
use crate::TaskSettingsInput;
use orochi_core::transcript::SystemLevel;
use orochi_core::{SessionId, TaskKind, TranscriptKind};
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
        if let Ok(entry) = self
            .store
            .append_transcript(
                &id,
                None,
                TranscriptKind::System {
                    level: SystemLevel::Info,
                    text: note,
                },
            )
            .await
        {
            self.publish(orochi_core::Event::TranscriptAppended { entry });
        }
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
