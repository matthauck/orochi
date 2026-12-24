//! Hints kept for an idle parent task that a subtask stopped (orochi-daemon `parent_hint`):
//! added when the parent is not at work, taken in order by its next message.

use crate::{util, Result, Store};
use orochi_core::TaskId;
use sqlx::Row;

impl Store {
    /// Keep `text` for `task`'s next message.
    pub async fn add_parent_hint(&self, task: &TaskId, text: &str) -> Result<()> {
        sqlx::query("INSERT INTO parent_hints (task_id, text, created_at) VALUES (?1, ?2, ?3)")
            .bind(task.as_str())
            .bind(text)
            .bind(util::ts(&orochi_core::now()))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Keep `text` for `task`'s next message in place of any kept hint starting with `prefix`.
    pub async fn replace_parent_hint(&self, task: &TaskId, prefix: &str, text: &str) -> Result<()> {
        sqlx::query(
            "DELETE FROM parent_hints WHERE task_id = ?1 AND substr(text, 1, length(?2)) = ?2",
        )
        .bind(task.as_str())
        .bind(prefix)
        .execute(&self.pool)
        .await?;
        self.add_parent_hint(task, text).await
    }

    /// Remove and return the hints kept for `task`, oldest first.
    pub async fn take_parent_hints(&self, task: &TaskId) -> Result<Vec<String>> {
        let rows = sqlx::query("DELETE FROM parent_hints WHERE task_id = ?1 RETURNING id, text")
            .bind(task.as_str())
            .fetch_all(&self.pool)
            .await?;
        let mut hints = rows
            .into_iter()
            .map(|r| Ok((r.try_get::<i64, _>("id")?, r.try_get::<String, _>("text")?)))
            .collect::<Result<Vec<_>>>()?;
        hints.sort_by_key(|(id, _)| *id);
        Ok(hints.into_iter().map(|(_, t)| t).collect())
    }

    /// How many hints are kept for `task`.
    pub async fn count_parent_hints(&self, task: &TaskId) -> Result<u32> {
        let n: i64 = sqlx::query("SELECT COUNT(*) AS n FROM parent_hints WHERE task_id = ?1")
            .bind(task.as_str())
            .fetch_one(&self.pool)
            .await?
            .try_get("n")?;
        Ok(n as u32)
    }
}
