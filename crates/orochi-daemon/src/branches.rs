//! A task's linked PR follows the branch checked out in its worktree. The agent may switch
//! branches inside its slot and open several PRs; at each turn end the branch is recorded
//! (`task_branches`) and the task relinked to that branch's PR. `GET /api/tasks/:id/branches`
//! lists them all ("related branches / PRs").

use crate::error::ApiResult;
use crate::state::AppState;
use orochi_core::{now, PrState, PullRequest, Repo, Task, TaskId, TaskKind, Timestamp};
use serde::Serialize;

/// One row of `GET /api/tasks/:id/branches`.
#[derive(Debug, Clone, Serialize)]
pub struct TaskBranchView {
    pub branch: String,
    pub pr_number: Option<u64>,
    /// Checked out in the task's worktree now (or, without a worktree, the task's branch).
    pub current: bool,
    pub first_seen: Timestamp,
    pub last_seen: Timestamp,
    /// The mirrored PR, when the forge has synced it.
    pub pr: Option<BranchPr>,
}

/// The few PR fields the related list shows.
#[derive(Debug, Clone, Serialize)]
pub struct BranchPr {
    pub forge: String,
    pub owner: String,
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub state: PrState,
    pub draft: bool,
    pub html_url: String,
}

impl From<&PullRequest> for BranchPr {
    fn from(p: &PullRequest) -> Self {
        BranchPr {
            forge: p.forge.clone(),
            owner: p.owner.clone(),
            repo: p.repo.clone(),
            number: p.number,
            title: p.title.clone(),
            state: p.state,
            draft: p.draft,
            html_url: p.html_url.clone(),
        }
    }
}

/// Whether a task's PR follows its worktree's branch (review/triage tasks keep their PR).
fn follows_branch(t: &Task) -> bool {
    !matches!(t.kind, TaskKind::Review | TaskKind::Triage)
}

impl AppState {
    /// Synced PRs of `repo` whose head is `branch`: open before merged, newest first. Closed
    /// (unmerged) PRs do not count.
    pub(crate) async fn synced_prs_for_branch(
        &self,
        repo: &Repo,
        branch: &str,
    ) -> Vec<PullRequest> {
        let Some(full) = repo.full_name.as_deref().map(str::to_ascii_lowercase) else {
            return vec![];
        };
        let mut prs: Vec<PullRequest> = self
            .store
            .list_prs(&orochi_store::PrFilter {
                forge: repo.forge_id.clone(),
                state: None,
            })
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|p| {
                p.key().full_repo().to_ascii_lowercase() == full
                    && p.head_ref == branch
                    && p.state != PrState::Closed
            })
            .collect();
        prs.sort_by_key(|p| (p.state != PrState::Open, std::cmp::Reverse(p.last_activity)));
        prs
    }

    /// The mirrored PR `number` of `repo`, if synced.
    pub(crate) async fn repo_pr(&self, repo: &Repo, number: u64) -> Option<PullRequest> {
        // Owner/repo compare case-insensitively (the registered name may differ in case).
        let full = repo.full_name.as_deref()?.to_ascii_lowercase();
        self.store
            .list_prs(&orochi_store::PrFilter {
                forge: repo.forge_id.clone(),
                state: None,
            })
            .await
            .ok()?
            .into_iter()
            .find(|p| p.number == number && p.key().full_repo().to_ascii_lowercase() == full)
    }

    /// Turn end: record the branch the task's worktree has checked out, and relink the task to
    /// that branch's PR (open, else merged). When the agent moved to another branch that has
    /// no PR yet, the old link is dropped (it stays in the related list). Review/triage tasks
    /// and tasks without a worktree are left alone; detached HEAD changes nothing.
    pub(crate) async fn follow_branch(&self, tid: &TaskId) -> ApiResult<()> {
        let store = &self.store;
        let task = store.get_task(tid).await?;
        if !follows_branch(&task) || task.done_at.is_some() {
            return Ok(());
        }
        let Some(slot) = store.slot_for_task(tid).await? else {
            return Ok(());
        };
        let Ok(Some(branch)) = orochi_git::current_branch(&slot.path).await else {
            return Ok(());
        };
        let repo = store.get_repo(&task.repo_id).await?;
        let at = now();
        // The branch the task had before (and its PR), if it was never recorded.
        if let Some(old) = task.branch.as_deref().filter(|b| *b != branch) {
            store
                .record_task_branch(tid, old, task.pr_number, &task.created_at)
                .await?;
        }
        let found = self
            .synced_prs_for_branch(&repo, &branch)
            .await
            .into_iter()
            .next();
        let on_default = branch == repo.default_branch;
        let mut patch = orochi_store::TaskPatch::default();
        let mut relinked = None;
        if !on_default && task.branch.as_deref() != Some(branch.as_str()) {
            patch.branch = Some(Some(branch.clone()));
        }
        match &found {
            Some(p) if task.pr_number != Some(p.number) => {
                patch.pr_number = Some(Some(p.number));
                relinked = Some(Some(p.number));
            }
            Some(_) => {}
            None if !on_default => {
                // Linked to a PR of another branch: the agent moved on; unlink. Only when the
                // linked PR is known to have another head (an unsynced PR keeps its link).
                if let Some(n) = task.pr_number {
                    let moved = self
                        .repo_pr(&repo, n)
                        .await
                        .is_some_and(|p| !p.head_ref.is_empty() && p.head_ref != branch);
                    if moved {
                        patch.pr_number = Some(None);
                        relinked = Some(None);
                    }
                }
            }
            None => {}
        }
        store
            .record_task_branch(tid, &branch, found.as_ref().map(|p| p.number), &at)
            .await?;
        if patch.branch.is_none() && patch.pr_number.is_none() {
            return Ok(());
        }
        store.update_task(tid, &patch).await?;
        if let Some(new) = relinked {
            tracing::info!(task = %tid, %branch, old = ?task.pr_number, new = ?new, "task PR follows its branch");
            // Both PRs' `task_ids` changed.
            for n in [task.pr_number, new].into_iter().flatten() {
                if let Some(p) = self.repo_pr(&repo, n).await {
                    if let Ok(view) = self.pr_view(p).await {
                        self.publish(orochi_core::Event::PrUpdated { pr: view });
                    }
                }
            }
        }
        self.emit_task_updated_quiet(tid).await;
        Ok(())
    }

    /// `GET /api/tasks/:id/branches`.
    pub async fn task_branch_views(&self, tid: &TaskId) -> ApiResult<Vec<TaskBranchView>> {
        let task = self.store.get_task(tid).await?;
        let repo = self.store.get_repo(&task.repo_id).await?;
        let current = match self.store.slot_for_task(tid).await? {
            Some(slot) => orochi_git::current_branch(&slot.path)
                .await
                .ok()
                .flatten()
                .or(task.branch.clone()),
            None => task.branch.clone(),
        };
        let mut rows = self.store.task_branches(tid).await?;
        // A task that has not finished a turn since branches were recorded still has one.
        if let Some(b) = task.branch.as_deref() {
            if !rows.iter().any(|r| r.branch == b) {
                rows.push(orochi_core::TaskBranch {
                    branch: b.to_string(),
                    pr_number: task.pr_number,
                    first_seen: task.created_at,
                    last_seen: task.updated_at,
                });
            }
        }
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let is_current = current.as_deref() == Some(r.branch.as_str());
            // The current branch shows the task's own link (it may be newer than the row).
            let pr_number = if is_current {
                task.pr_number.or(r.pr_number)
            } else {
                r.pr_number
            };
            let pr = match pr_number {
                Some(n) => self.repo_pr(&repo, n).await.as_ref().map(BranchPr::from),
                None => None,
            };
            out.push(TaskBranchView {
                branch: r.branch,
                pr_number,
                current: is_current,
                first_seen: r.first_seen,
                last_seen: r.last_seen,
                pr,
            });
        }
        out.sort_by_key(|v| (!v.current, std::cmp::Reverse(v.last_seen)));
        Ok(out)
    }
}
