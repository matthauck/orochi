//! The branch a task's diff is against. By default the PR's base branch, else the repo's
//! default branch; a task may name its own (`Task::base_branch`): a branch it is stacked on
//! before any PR exists, or the default branch again after a rebase. Set by me
//! (`PATCH /api/tasks/:id` `base_branch`, the diff view's base picker) or by the agent
//! (`set_base_branch` MCP tool, `POST /internal/base-branch`).

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use orochi_core::event::TaskView;
use orochi_core::{Repo, Task, TaskId};
use serde::Serialize;

/// How many branches the picker lists.
pub const LIST_LIMIT: usize = 200;

/// Where the effective base branch came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BaseSource {
    /// Picked for the task.
    Task,
    /// The PR's base branch.
    Pr,
    /// The repo's default branch.
    Default,
}

impl AppState {
    /// The branch `task`'s diff is against, and why.
    pub(crate) async fn effective_base_branch(
        &self,
        task: &Task,
        repo: &Repo,
    ) -> (String, BaseSource) {
        if let Some(b) = task.base_branch.as_deref().filter(|b| !b.is_empty()) {
            return (b.to_string(), BaseSource::Task);
        }
        if let Some(pr) = task.pr() {
            let base = self
                .repo_pr(repo, &pr)
                .await
                .map(|p| p.base_ref)
                .filter(|b| !b.is_empty());
            // An upstream PR's base is a branch there; the diff needs one this clone has.
            let base = match base {
                Some(b)
                    if pr.repo.is_some()
                        && !orochi_git::base_branch_exists(&repo.bare_path, &b).await =>
                {
                    None
                }
                b => b,
            };
            if let Some(b) = base {
                let src = if b == repo.default_branch {
                    BaseSource::Default
                } else {
                    BaseSource::Pr
                };
                return (b, src);
            }
        }
        (repo.default_branch.clone(), BaseSource::Default)
    }

    /// Pick `branch` as the task's base (`None` = back to the PR's / the default). It must be a
    /// branch of `origin` or a local one. Recomputes the base commit from the live worktree.
    pub(crate) async fn set_base_branch(
        &self,
        id: &TaskId,
        branch: Option<String>,
        by: &str,
    ) -> ApiResult<TaskView> {
        let task = self.store.get_task(id).await?;
        let repo = self.store.get_repo(&task.repo_id).await?;
        let branch = branch
            .map(|b| {
                let b = b.trim();
                b.strip_prefix("origin/")
                    .or_else(|| b.strip_prefix("refs/heads/"))
                    .unwrap_or(b)
                    .to_string()
            })
            .filter(|b| !b.is_empty());
        if let Some(b) = &branch {
            if b.starts_with('-') || b.contains("..") || b.chars().any(char::is_whitespace) {
                return Err(ApiError::BadRequest(format!("bad branch name {b:?}")));
            }
            if !orochi_git::base_branch_exists(&repo.bare_path, b).await {
                return Err(ApiError::BadRequest(format!(
                    "no branch {b:?} in {} (push it, or fetch the repo first)",
                    repo.name
                )));
            }
        }
        let patch = orochi_store::TaskPatch {
            base_branch: Some(branch.clone()),
            ..Default::default()
        };
        let task = self.store.update_task(id, &patch).await?;
        self.audit(
            "base_branch_changed",
            Some(id.as_str()),
            serde_json::json!({"base_branch": branch, "by": by}),
        )
        .await;
        if let Ok(Some(slot)) = self.store.slot_for_task(id).await {
            self.refresh_base(&task, &slot.path).await;
        }
        self.emit_task_updated(id).await?;
        Ok(self.store.get_task_view(id).await?)
    }

    /// Branches a task of `repo` can be based on, most recent first.
    pub(crate) async fn base_branch_choices(&self, repo: &Repo) -> ApiResult<Vec<String>> {
        orochi_git::base_branches(&repo.bare_path, LIST_LIMIT)
            .await
            .map_err(ApiError::internal)
    }
}
