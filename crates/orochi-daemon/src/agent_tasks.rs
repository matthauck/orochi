//! `spawn_task` (MCP tool, `POST /internal/spawn-task`): an agent starts another orochi task in
//! its own repo, or in another repo orochi manages (`repo`: an id, `owner/name` or name). The new task is independent once started (no messaging back): it shows up in
//! the task list grouped under the task that started it (unless `child: false`), with a
//! transcript note naming that task. `set_parent` regroups tasks ([`crate::task_tree`]). It runs with the caller's permission mode, so an agent cannot start a task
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
use orochi_core::{Decision, Repo, SessionId, TaskId, TaskKind};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Debug, Deserialize)]
pub struct SpawnTaskReq {
    pub session_id: String,
    pub prompt: String,
    /// The repo to start it in: a repo id, `owner/name` or a name (default: the caller's).
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    /// Group the new task under the caller's (the default); `false` = top level.
    #[serde(default = "yes")]
    pub child: bool,
}

fn yes() -> bool {
    true
}

impl AppState {
    /// Start a task in the caller's repo (or the one `req.repo` names) with the caller's
    /// permission mode.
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
        let repo = match req.repo.as_deref().map(str::trim).filter(|r| !r.is_empty()) {
            Some(r) => self.resolve_repo(r).await?,
            None => self.store.get_repo(&caller.repo_id).await?,
        };
        let settings = TaskSettingsInput {
            permission_mode: Some(mode.clone()),
            model: req.model,
            effort: req.effort,
        };
        let view = self
            .create_task(CreateTask {
                repo_id: repo.id.clone(),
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
        if req.child {
            self.set_parent(&id, Some(caller.id.clone()), "agent")
                .await?;
        }
        let note = format!("started by task {} ({})", caller.title, caller.id.as_str());
        self.system_note(&id, None, SystemLevel::Info, note).await;
        self.audit(
            "task_spawned",
            Some(id.as_str()),
            json!({"by_task": caller.id, "permission_mode": mode, "child": req.child,
                   "repo_id": repo.id}),
        )
        .await;
        let repo_name = repo_label(&repo);
        let elsewhere = if repo.id == caller.repo_id {
            String::new()
        } else {
            format!(" in repo {repo_name}")
        };
        Ok(json!({
            "task_id": id,
            "title": view.task.title,
            "repo_id": repo.id,
            "repo": repo_name,
            "permission_mode": mode,
            "parent_id": req.child.then_some(&caller.id),
            "message": format!(
                "Started task {:?} ({}){}{}. It runs on its own and reports to the user, not to \
                 you; you cannot message it or read its results.",
                view.task.title,
                id.as_str(),
                elsewhere,
                if req.child { ", grouped under your task" } else { "" }
            ),
        }))
    }

    /// The repo an agent names: its id, `owner/name` or short name (case-insensitive, in that
    /// order). An unknown one is `404` listing the repos there are; a short name several repos
    /// share is `400`.
    async fn resolve_repo(&self, name: &str) -> ApiResult<Repo> {
        let repos = self.store.list_repos().await?;
        if let Some(r) = repos.iter().find(|r| r.id.as_str() == name) {
            return Ok(r.clone());
        }
        let by_full: Vec<&Repo> = repos
            .iter()
            .filter(|r| {
                r.full_name
                    .as_deref()
                    .is_some_and(|f| f.eq_ignore_ascii_case(name))
            })
            .collect();
        let hits = if by_full.is_empty() {
            repos
                .iter()
                .filter(|r| r.name.eq_ignore_ascii_case(name))
                .collect()
        } else {
            by_full
        };
        let list = |rs: &mut dyn Iterator<Item = &Repo>| {
            rs.map(|r| format!("{} ({})", repo_label(r), r.id.as_str()))
                .collect::<Vec<_>>()
                .join(", ")
        };
        match hits.as_slice() {
            [r] => Ok((*r).clone()),
            [] => Err(ApiError::NotFound(format!(
                "no repo {name:?}; orochi has: {}",
                list(&mut repos.iter())
            ))),
            many => Err(ApiError::BadRequest(format!(
                "several repos are named {name:?}; pass its owner/name or id: {}",
                list(&mut many.iter().copied())
            ))),
        }
    }
}

/// `owner/name` when known, else the short name.
fn repo_label(r: &Repo) -> String {
    r.full_name.clone().unwrap_or_else(|| r.name.clone())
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
    /// Archive every task grouped under it too.
    #[serde(default)]
    pub children: bool,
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
        let kids = if req.children {
            self.live_descendants(&id).await?
        } else {
            Vec::new()
        };
        if kids.iter().any(|t| t.id == caller.id) {
            return Err(ApiError::BadRequest(
                "your own task is grouped under that one; a task cannot archive itself".into(),
            ));
        }
        // Refuse a plain archive that would fail anyway before asking the user about it
        // (`finish_task` checks again after the approval).
        if !req.force && req.children {
            self.check_tree_saved(&target, &kids).await?;
        } else if !req.force && target.done_at.is_none() {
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
                json!({
                    "task_id": id,
                    "title": target.title,
                    "force": req.force,
                    "children": kids.iter().map(|t| &t.title).collect::<Vec<_>>(),
                }),
            )
            .await?;
        if res.decision != Decision::Allow {
            return Err(ApiError::Forbidden(format!(
                "the user did not allow {what}{}",
                res.message.map(|m| format!(": {m}")).unwrap_or_default()
            )));
        }
        // A merged branch goes; an unmerged one is kept (the user archives it themselves to
        // decide otherwise).
        self.archive_tree(
            &id,
            req.force,
            req.children,
            crate::branch_cleanup::BranchChoice::Keep,
        )
        .await?;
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
            json!({"by_task": caller.id, "force": req.force, "children": kids.len()}),
        )
        .await;
        let and_kids = match kids.len() {
            0 => String::new(),
            1 => " and the 1 task under it".into(),
            n => format!(" and the {n} tasks under it"),
        };
        Ok(json!({
            "task_id": id,
            "title": target.title,
            "archived": true,
            "children_archived": kids.iter().map(|t| &t.id).collect::<Vec<_>>(),
            "message": format!("Archived task {:?}{and_kids}. The user can unarchive them.", target.title),
        }))
    }
}

#[derive(Debug, Deserialize)]
pub struct SetParentReq {
    pub session_id: String,
    /// The task to move; absent = the caller's own.
    #[serde(default)]
    pub task_id: Option<String>,
    /// The task to group it under: an id, `"me"` for the caller's task, or null / absent for
    /// top level.
    #[serde(default)]
    pub parent: Option<String>,
}

impl AppState {
    /// Regroup a task of the caller's repo (`set_parent` MCP tool). Only orochi's own list
    /// changes, so it does not ask the user.
    pub(crate) async fn agent_set_parent(&self, req: SetParentReq) -> ApiResult<Value> {
        let session = self.store.get_session(&SessionId(req.session_id)).await?;
        let caller = self.store.get_task(&session.task_id).await?;
        let resolve = |raw: &str| match raw.trim() {
            "me" | "self" => caller.id.clone(),
            s => TaskId(s.to_string()),
        };
        let id = req
            .task_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(resolve)
            .unwrap_or_else(|| caller.id.clone());
        let parent = req
            .parent
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(resolve);
        // Tasks of other repos are reported as missing, not as forbidden.
        for t in std::iter::once(&id).chain(parent.iter()) {
            match self.store.get_task(t).await {
                Ok(task) if task.repo_id == caller.repo_id => {}
                Ok(_) | Err(orochi_store::StoreError::NotFound(_)) => {
                    return Err(ApiError::NotFound(format!(
                        "no task {} in this repo",
                        t.as_str()
                    )))
                }
                Err(e) => return Err(e.into()),
            }
        }
        let view = self.set_parent(&id, parent.clone(), "agent").await?;
        let message = match &parent {
            Some(p) => format!(
                "{:?} is now grouped under task {}",
                view.task.title,
                p.as_str()
            ),
            None => format!("{:?} is now a top-level task", view.task.title),
        };
        Ok(json!({"task_id": id, "parent_id": parent, "message": message}))
    }
}
