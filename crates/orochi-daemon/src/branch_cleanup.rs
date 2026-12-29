//! Local branch cleanup: a task's branch when it is archived, and the stale-branch prune
//! (hourly, and `POST /api/repos/:id/prune-branches`). Purely local: nothing is fetched and the
//! remote is never touched; "merged" and "pushed" are judged from the last fetch.

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use orochi_core::{BranchAction, BranchOutcome, PrKey, Repo, RepoId, Task};
use orochi_git::{MergeState, StaleBranch};
use orochi_store::{ArchivedFilter, TaskFilter};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// What to do with an unmerged branch when its task is archived (`branch` in the request).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchChoice {
    /// Refuse with `409 branch_unmerged` so the client can ask.
    #[default]
    Ask,
    Delete,
    Keep,
}

impl BranchChoice {
    /// `?branch=` / body value; anything else is `400`.
    pub fn parse(s: &str) -> ApiResult<Self> {
        match s {
            "" | "ask" => Ok(Self::Ask),
            "delete" => Ok(Self::Delete),
            "keep" => Ok(Self::Keep),
            other => Err(ApiError::BadRequest(format!(
                "branch must be delete or keep, not {other:?}"
            ))),
        }
    }
}

/// Result of a stale-branch prune of one repo.
#[derive(Debug, Clone, Serialize)]
pub struct BranchPrune {
    pub repo_id: RepoId,
    pub dry_run: bool,
    /// Deleted (or, with `dry_run`, would be).
    pub branches: Vec<StaleBranch>,
}

impl AppState {
    /// The task's branch and what may happen to it. A branch another task that is not archived
    /// uses counts as protected. `own_slot`: judge it as if the task's own worktree (about to be
    /// released) did not have it checked out.
    async fn task_branch_state(
        &self,
        task: &Task,
        own_slot: bool,
    ) -> ApiResult<Option<(String, MergeState)>> {
        let Some(branch) = task.branch.clone().filter(|b| !b.is_empty()) else {
            return Ok(None);
        };
        let others = self
            .store
            .list_tasks(&TaskFilter {
                include_done: true,
                repo_id: Some(task.repo_id.clone()),
                ..Default::default()
            })
            .await?;
        if let Some(o) = others
            .iter()
            .find(|o| o.id != task.id && o.archived_at.is_none() && o.branch == task.branch)
        {
            let reason = format!("also used by task {:?}", o.title);
            return Ok(Some((branch, MergeState::Protected { reason })));
        }
        let repo = self.store.get_repo(&task.repo_id).await?;
        let slot = if own_slot {
            self.store.slot_for_task(&task.id).await?.map(|s| s.path)
        } else {
            None
        };
        let state = orochi_git::branch_merge_state(
            &repo.bare_path,
            &branch,
            &repo.default_branch,
            slot.as_deref(),
        )
        .await
        .unwrap_or_else(|e| MergeState::Protected {
            reason: format!("could not inspect it: {e}"),
        });
        Ok(Some((branch, state)))
    }

    /// Whether the forge says the task's PR is merged (a squash merge on a host whose result
    /// git cannot match, e.g. after later commits touched the same lines).
    pub(crate) async fn task_pr_merged(&self, task: &Task) -> bool {
        let Some(pr) = task.pr() else {
            return false;
        };
        let Ok(repo) = self.store.get_repo(&task.repo_id).await else {
            return false;
        };
        let Some(pr) = crate::branches::pr_ref(&repo, &pr) else {
            return false;
        };
        let Ok(forge) = self.ci_forge(&repo, &pr.owner) else {
            return false;
        };
        let key = PrKey::new(&forge, &pr.owner, &pr.repo, pr.number);
        matches!(
            self.mirrored_pr(&key).await,
            Ok(Some(d)) if d.state == orochi_forge::PrState::Merged
        )
    }

    /// Why archiving `task` needs a decision about its branch (it is not merged), if it does.
    async fn unmerged_branch(&self, task: &Task) -> ApiResult<Option<String>> {
        if task.archived_at.is_some() {
            return Ok(None);
        }
        Ok(match self.task_branch_state(task, true).await? {
            Some((name, MergeState::Unmerged { reason, pushed })) => {
                (!(pushed && self.task_pr_merged(task).await)).then(|| format!("{name}: {reason}"))
            }
            _ => None,
        })
    }

    /// `409 branch_unmerged` naming every task in `tasks` whose branch is not merged.
    pub(crate) async fn check_branches_merged(&self, tasks: &[&Task]) -> ApiResult<()> {
        let mut found = Vec::new();
        for t in tasks {
            if let Some(why) = self.unmerged_branch(t).await? {
                found.push((t.title.clone(), why));
            }
        }
        match found.as_slice() {
            [] => Ok(()),
            [(_, why)] => Err(ApiError::BranchUnmerged(format!(
                "branch {why}. Delete it or keep it?"
            ))),
            many => Err(ApiError::BranchUnmerged(format!(
                "unmerged branches: {}. Delete them or keep them?",
                many.iter()
                    .map(|(title, why)| format!("{title:?} ({why})"))
                    .collect::<Vec<_>>()
                    .join("; ")
            ))),
        }
    }

    /// After `task` was archived (its slot released): delete its branch when merged, when the
    /// forge says its PR is merged and nothing on it is unpushed, or when the user chose
    /// `delete`. Never fails the archive; the outcome says what happened.
    pub(crate) async fn clean_up_task_branch(
        &self,
        task: &Task,
        choice: BranchChoice,
    ) -> BranchOutcome {
        let state = match self.task_branch_state(task, false).await {
            Ok(Some(s)) => s,
            Ok(None) => return BranchOutcome::default(),
            Err(e) => {
                return BranchOutcome {
                    name: task.branch.clone(),
                    action: BranchAction::Kept,
                    reason: Some(format!("could not inspect it: {e}")),
                }
            }
        };
        let (name, state) = state;
        let kept = |reason: String| BranchOutcome {
            name: Some(name.clone()),
            action: BranchAction::Kept,
            reason: Some(reason),
        };
        let reason = match state {
            MergeState::Missing => {
                return BranchOutcome {
                    name: Some(name.clone()),
                    action: BranchAction::None,
                    reason: Some("already gone".into()),
                }
            }
            MergeState::Protected { reason } => return kept(reason),
            MergeState::Merged { reason } => reason,
            MergeState::Unmerged { reason, pushed } => {
                if choice == BranchChoice::Delete {
                    format!("deleted as asked ({reason})")
                } else if pushed && self.task_pr_merged(task).await {
                    match task.pr() {
                        Some(pr) => format!("PR {pr} is merged"),
                        None => reason,
                    }
                } else {
                    return kept(reason);
                }
            }
        };
        let repo = match self.store.get_repo(&task.repo_id).await {
            Ok(r) => r,
            Err(e) => return kept(format!("could not delete it: {e}")),
        };
        match orochi_git::delete_branch(&repo.bare_path, &name).await {
            Ok(()) => BranchOutcome {
                name: Some(name.clone()),
                action: BranchAction::Deleted,
                reason: Some(reason),
            },
            Err(e) => kept(format!("could not delete it: {e}")),
        }
    }

    /// Delete the local branches of `repo` that lose nothing by going (see
    /// [`orochi_git::stale_branches`]), except branches a not-archived task uses. A pushed but
    /// unmerged branch of an archived task stays too (it was kept when the task was archived);
    /// archived tasks' branches also get the squash/cherry-pick merge check.
    pub async fn prune_repo_branches(&self, repo: &Repo, dry_run: bool) -> ApiResult<BranchPrune> {
        if repo.clone.is_some() {
            return Err(ApiError::Conflict(format!(
                "repo {} is still cloning",
                repo.name
            )));
        }
        let tasks = self
            .store
            .list_tasks(&TaskFilter {
                archived: ArchivedFilter::All,
                repo_id: Some(repo.id.clone()),
                ..Default::default()
            })
            .await?;
        let mut live = HashSet::new();
        let mut archived = HashSet::new();
        for t in &tasks {
            if let Some(b) = t.branch.clone() {
                if t.archived_at.is_none() {
                    live.insert(b);
                } else {
                    archived.insert(b);
                }
            }
        }
        let deep: HashSet<String> = archived.difference(&live).cloned().collect();
        let stale = orochi_git::stale_branches(&repo.bare_path, &repo.default_branch, &deep)
            .await
            .map_err(ApiError::internal)?;
        let branches: Vec<StaleBranch> = stale
            .into_iter()
            .filter(|b| !live.contains(&b.name))
            .filter(|b| b.kind == orochi_git::StaleKind::Merged || !archived.contains(&b.name))
            .collect();
        if !dry_run && !branches.is_empty() {
            let names: Vec<String> = branches.iter().map(|b| b.name.clone()).collect();
            orochi_git::delete_branches(&repo.bare_path, &names)
                .await
                .map_err(ApiError::internal)?;
            self.audit(
                "branches_pruned",
                None,
                serde_json::json!({"repo_id": repo.id, "count": names.len()}),
            )
            .await;
        }
        Ok(BranchPrune {
            repo_id: repo.id.clone(),
            dry_run,
            branches,
        })
    }

    /// Hourly (`prune_stale_branches`, on by default): prune every ready repo. Returns how many
    /// branches went.
    pub async fn prune_stale_branches(&self) -> usize {
        if !self.config().prune_stale_branches {
            return 0;
        }
        let repos = match self.store.list_repos().await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(error = %e, "list repos for branch prune failed");
                return 0;
            }
        };
        let mut n = 0;
        for repo in repos.iter().filter(|r| r.clone.is_none()) {
            match self.prune_repo_branches(repo, false).await {
                Ok(p) => n += p.branches.len(),
                Err(e) => tracing::warn!(repo = %repo.name, error = %e, "branch prune failed"),
            }
        }
        n
    }
}
