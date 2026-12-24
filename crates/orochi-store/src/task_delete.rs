//! Counting and removing everything a task owns (`DELETE /api/tasks/:id`).
//!
//! Sessions, turns, transcript, comments, permissions and allow rules go with the task row
//! (`ON DELETE CASCADE`). The audit log, rule firings and usage rollups are history and are
//! never touched. (The legacy `drafts` table is unused and left alone.)

use crate::util::ts;
use crate::{Result, Store};
use orochi_core::{now, TaskId};
use sqlx::Row;

/// Row counts for one task.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskRowCounts {
    pub sessions: u32,
    pub turns: u32,
    pub transcript_entries: u32,
    pub comments: u32,
    pub permissions: u32,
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
               (SELECT COUNT(*) FROM permissions WHERE task_id = ?1) AS permissions",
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
        })
    }

    /// Delete the task and everything it owns in one transaction; returns what was removed.
    pub async fn delete_task_rows(&self, id: &TaskId) -> Result<TaskRowCounts> {
        let counts = self.count_task_rows(id).await?;
        let mut tx = self.pool.begin().await?;
        remember_sessions(&mut tx, id).await?;
        sqlx::query("DELETE FROM tasks WHERE id = ?")
            .bind(id.as_str())
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(counts)
    }
}

/// Keep the harness session ids of a task about to be deleted: the sweep of session temp
/// directories still needs to know whose they were.
pub(crate) async fn remember_sessions(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    task: &TaskId,
) -> Result<()> {
    sqlx::query(
        "INSERT OR IGNORE INTO deleted_task_sessions (harness_session_id, task_id, deleted_at)
         SELECT u.hid, ?1, ?2
         FROM (SELECT harness_session_id AS hid FROM sessions WHERE task_id = ?1
               UNION SELECT chain_hid FROM sessions WHERE task_id = ?1
               UNION SELECT fork_hid FROM sessions WHERE task_id = ?1
               UNION SELECT chain_hid FROM checkpoints WHERE task_id = ?1) u
         WHERE u.hid IS NOT NULL",
    )
    .bind(task.as_str())
    .bind(ts(&now()))
    .execute(&mut **tx)
    .await?;
    Ok(())
}
