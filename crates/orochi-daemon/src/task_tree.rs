//! Task groups: a task may sit under a parent (`Task::parent_id`). A task an agent starts with
//! `spawn_task` is its spawner's child unless the agent says otherwise; I can move a task under
//! another or back to the top (`PATCH /api/tasks/:id` `parent_id`), and so can an agent for
//! tasks of its repo (`set_parent` MCP tool, `POST /internal/set-parent`). Archiving a parent
//! may archive everything under it too (`POST /api/tasks/:id/archive` `children`).

use crate::branch_cleanup::BranchChoice;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use orochi_core::event::TaskView;
use orochi_core::{Task, TaskId};
use orochi_store::{StoreError, TaskPatch};
use serde_json::json;
use std::sync::Arc;

impl AppState {
    /// Group `id` under `parent` (`None` = top level). Refuses a parent that is the task
    /// itself or grouped under it, which would make a cycle. Only a grouping `by` the user
    /// makes the parent's messages the user's direction (`Store::task_delegator`).
    pub(crate) async fn set_parent(
        &self,
        id: &TaskId,
        parent: Option<TaskId>,
        by: &str,
    ) -> ApiResult<TaskView> {
        let task = self.store.get_task(id).await?;
        if let Some(p) = &parent {
            if p == id {
                return Err(ApiError::BadRequest(
                    "a task cannot be its own parent".into(),
                ));
            }
            let pt = match self.store.get_task(p).await {
                Ok(t) => t,
                Err(StoreError::NotFound(_)) => {
                    return Err(ApiError::NotFound(format!("no task {}", p.as_str())))
                }
                Err(e) => return Err(e.into()),
            };
            if self
                .store
                .task_descendants(id)
                .await?
                .iter()
                .any(|d| d.id == *p)
            {
                return Err(ApiError::BadRequest(format!(
                    "{:?} is grouped under {:?}, so it cannot be its parent",
                    pt.title, task.title
                )));
            }
        }
        if by == "user" {
            self.store.set_task_delegator(id, parent.as_ref()).await?;
        }
        if task.parent_id != parent {
            let patch = TaskPatch {
                parent_id: Some(parent.clone()),
                ..Default::default()
            };
            self.store.update_task(id, &patch).await?;
            self.audit(
                "task_parent_changed",
                Some(id.as_str()),
                json!({"parent_id": parent, "by": by}),
            )
            .await;
            self.emit_task_updated(id).await?;
        }
        Ok(self.store.get_task_view(id).await?)
    }

    /// The not-yet-archived tasks under `id`, at any depth, parents first.
    pub(crate) async fn live_descendants(&self, id: &TaskId) -> ApiResult<Vec<Task>> {
        Ok(self
            .store
            .task_descendants(id)
            .await?
            .into_iter()
            .filter(|t| t.archived_at.is_none())
            .collect())
    }

    /// Archive `id` and, with `children`, every task under it. Without `force`, nothing is
    /// archived when any of them has unsaved work: the error names each such task. Likewise
    /// `409 terminal_busy` when a command runs in any of their terminals, unless `kill_terminal`,
    /// and `409 open_follow_ups` when any of their reports has open follow-ups, unless
    /// `allow_open_follow_ups`.
    pub(crate) async fn archive_tree(
        self: &Arc<Self>,
        id: &TaskId,
        force: bool,
        children: bool,
        branch: BranchChoice,
        kill_terminal: bool,
        allow_open_follow_ups: bool,
    ) -> ApiResult<TaskView> {
        let kids = if children {
            self.live_descendants(id).await?
        } else {
            Vec::new()
        };
        let root = self.store.get_task(id).await?;
        let all: Vec<&Task> = std::iter::once(&root).chain(kids.iter()).collect();
        self.check_follow_ups(&all, allow_open_follow_ups).await?;
        if !children {
            return self.archive_task(id, force, branch, kill_terminal).await;
        }
        if branch == BranchChoice::Ask {
            self.check_branches_merged(&all).await?;
        }
        if !force {
            self.check_tree_saved(&root, &kids).await?;
        }
        self.check_terminals(&all, kill_terminal).await?;
        // Checked above for all of them at once; each archive only applies the answer. With
        // `ask`, a branch that turned unmerged meanwhile is kept.
        let each = match branch {
            BranchChoice::Ask => BranchChoice::Keep,
            b => b,
        };
        // Deepest first, so a parent is never archived with a live child still under it.
        for t in kids.iter().rev() {
            self.archive_task(&t.id, force, each, kill_terminal).await?;
        }
        self.archive_task(id, force, each, kill_terminal).await
    }

    /// `409` naming each of `root` and `kids` whose worktree has unsaved work.
    pub(crate) async fn check_tree_saved(&self, root: &Task, kids: &[Task]) -> ApiResult<()> {
        let mut unsaved = Vec::new();
        for t in std::iter::once(root).chain(kids.iter()) {
            if t.done_at.is_some() || t.archived_at.is_some() {
                continue;
            }
            if let Some(slot) = self.store.slot_for_task(&t.id).await? {
                let status = crate::tasks::fresh_slot_status(&slot.path).await?;
                if !status.is_clean() {
                    unsaved.push(format!(
                        "{:?}: {}",
                        t.title,
                        crate::tasks::describe_unsafe(&status)
                    ));
                }
            }
        }
        if unsaved.is_empty() {
            Ok(())
        } else {
            Err(ApiError::Conflict(format!(
                "nothing archived; unsaved work in {}",
                unsaved.join("; ")
            )))
        }
    }
}
