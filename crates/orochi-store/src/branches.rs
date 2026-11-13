//! Branches a task's worktree has had checked out, and their PRs (`task_branches`).

use crate::util::{parse_ts, ts};
use crate::{Result, Store};
use orochi_core::{RepoId, TaskBranch, TaskId, Timestamp};
use sqlx::Row;

impl Store {
    /// Note that `task` had `branch` checked out at `at` (first/last seen widen to include it).
    /// `pr_number` (when known) replaces the stored one; `None` keeps what was recorded before.
    pub async fn record_task_branch(
        &self,
        task: &TaskId,
        branch: &str,
        pr_number: Option<u64>,
        at: &Timestamp,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO task_branches (task_id, branch, pr_number, first_seen, last_seen)
             VALUES (?1, ?2, ?3, ?4, ?4)
             ON CONFLICT (task_id, branch) DO UPDATE SET
               pr_number = COALESCE(excluded.pr_number, task_branches.pr_number),
               first_seen = MIN(task_branches.first_seen, excluded.first_seen),
               last_seen = MAX(task_branches.last_seen, excluded.last_seen)",
        )
        .bind(task.as_str())
        .bind(branch)
        .bind(pr_number.map(|n| n as i64))
        .bind(ts(at))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The task's branches, most recently seen first.
    pub async fn task_branches(&self, task: &TaskId) -> Result<Vec<TaskBranch>> {
        let rows = sqlx::query(
            "SELECT branch, pr_number, first_seen, last_seen FROM task_branches
             WHERE task_id = ? ORDER BY last_seen DESC, branch",
        )
        .bind(task.as_str())
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| {
                Ok(TaskBranch {
                    branch: r.try_get("branch")?,
                    pr_number: r.try_get::<Option<i64>, _>("pr_number")?.map(|n| n as u64),
                    first_seen: parse_ts(&r.try_get::<String, _>("first_seen")?)?,
                    last_seen: parse_ts(&r.try_get::<String, _>("last_seen")?)?,
                })
            })
            .collect()
    }

    /// Whether some task of `repo` recorded PR `number` for one of its branches (a PR the task
    /// worked on before switching branches).
    pub async fn pr_touched_by_task(&self, repo: &RepoId, number: u64) -> Result<bool> {
        let row = sqlx::query(
            "SELECT 1 FROM task_branches b JOIN tasks t ON t.id = b.task_id
             WHERE t.repo_id = ? AND b.pr_number = ? LIMIT 1",
        )
        .bind(repo.as_str())
        .bind(number as i64)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.is_some())
    }
}
