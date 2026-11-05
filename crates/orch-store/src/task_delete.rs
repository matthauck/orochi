//! Counting and removing everything a task owns (`DELETE /api/tasks/:id`).
//!
//! Sessions, turns, transcript, comments, permissions and allow rules go with the task row
//! (`ON DELETE CASCADE`). Drafts have no FK: pending and discarded ones are removed, approved
//! ones are kept as history. The audit log, rule firings and usage rollups are history too and
//! are never touched.

use crate::{Result, Store};
use orch_core::TaskId;
use sqlx::Row;

/// Row counts for one task.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskRowCounts {
    pub sessions: u32,
    pub turns: u32,
    pub transcript_entries: u32,
    pub comments: u32,
    pub permissions: u32,
    pub drafts_removed: u32,
    pub drafts_kept: u32,
    /// Drafts whose approval is executing right now; deletion must wait for them.
    pub drafts_approving: u32,
}

impl Store {
    /// What deleting `id` would remove.
    pub async fn count_task_rows(&self, id: &TaskId) -> Result<TaskRowCounts> {
        let row = sqlx::query(
            "SELECT
               (SELECT COUNT(*) FROM sessions   WHERE task_id = ?1) AS sessions,
               (SELECT COUNT(*) FROM turns      WHERE task_id = ?1) AS turns,
               (SELECT COUNT(*) FROM transcript WHERE task_id = ?1) AS transcript,
               (SELECT COUNT(*) FROM comments   WHERE task_id = ?1) AS comments,
               (SELECT COUNT(*) FROM permissions WHERE task_id = ?1) AS permissions,
               (SELECT COUNT(*) FROM drafts WHERE task_id = ?1 AND status IN ('pending','discarded')) AS removed,
               (SELECT COUNT(*) FROM drafts WHERE task_id = ?1 AND status = 'approved') AS kept,
               (SELECT COUNT(*) FROM drafts WHERE task_id = ?1 AND status = 'approving') AS approving",
        )
        .bind(id.as_str())
        .fetch_one(&self.pool)
        .await?;
        let n = |k: &str| -> Result<u32> { Ok(row.try_get::<i64, _>(k)? as u32) };
        Ok(TaskRowCounts {
            sessions: n("sessions")?,
            turns: n("turns")?,
            transcript_entries: n("transcript")?,
            comments: n("comments")?,
            permissions: n("permissions")?,
            drafts_removed: n("removed")?,
            drafts_kept: n("kept")?,
            drafts_approving: n("approving")?,
        })
    }

    /// Delete the task and everything it owns in one transaction; returns what was removed.
    pub async fn delete_task_rows(&self, id: &TaskId) -> Result<TaskRowCounts> {
        let counts = self.count_task_rows(id).await?;
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM drafts WHERE task_id = ? AND status IN ('pending','discarded')")
            .bind(id.as_str())
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM tasks WHERE id = ?")
            .bind(id.as_str())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(counts)
    }
}
