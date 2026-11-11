use crate::util::*;
use crate::{Result, Store, StoreError};
use orochi_core::{Slot, SlotId, SlotState, TaskId};
use sqlx::sqlite::SqliteRow;
use sqlx::Row;
use std::path::PathBuf;

fn slot_from_row(r: &SqliteRow) -> Result<Slot> {
    Ok(Slot {
        id: SlotId(r.try_get("id")?),
        repo_id: r.try_get::<String, _>("repo_id")?.into(),
        name: r.try_get("name")?,
        path: PathBuf::from(r.try_get::<String, _>("path")?),
        state: parse_enum(&r.try_get::<String, _>("state")?)?,
        leased_task: r.try_get::<Option<String>, _>("leased_task")?.map(TaskId),
        last_reset: parse_ts_opt(r.try_get("last_reset")?)?,
    })
}

impl Store {
    /// Insert a slot (any state). `Conflict` if (repo, name) already exists.
    pub async fn insert_slot(&self, slot: &Slot) -> Result<()> {
        let res = sqlx::query(
            "INSERT INTO slots (id,repo_id,name,path,state,leased_task,last_reset) VALUES (?,?,?,?,?,?,?)",
        )
        .bind(slot.id.as_str())
        .bind(slot.repo_id.as_str())
        .bind(&slot.name)
        .bind(slot.path.to_string_lossy().as_ref())
        .bind(enum_str(&slot.state))
        .bind(slot.leased_task.as_ref().map(|t| t.as_str().to_string()))
        .bind(ts_opt(&slot.last_reset))
        .execute(&self.pool)
        .await;
        match res {
            Ok(_) => Ok(()),
            Err(sqlx::Error::Database(e)) if e.is_unique_violation() => Err(StoreError::Conflict(
                format!("slot {} already exists for repo", slot.name),
            )),
            Err(e) => Err(e.into()),
        }
    }

    pub async fn get_slot(&self, id: &SlotId) -> Result<Slot> {
        let row = sqlx::query("SELECT * FROM slots WHERE id = ?")
            .bind(id.as_str())
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref()
            .map(slot_from_row)
            .transpose()?
            .ok_or_else(|| StoreError::NotFound(format!("slot {id}")))
    }

    /// Slots of a repo ordered by name.
    pub async fn list_slots(&self, repo_id: &orochi_core::RepoId) -> Result<Vec<Slot>> {
        let rows = sqlx::query("SELECT * FROM slots WHERE repo_id = ? ORDER BY name")
            .bind(repo_id.as_str())
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(slot_from_row).collect()
    }

    /// Atomically lease the first free slot (by name) of `repo_id` to `task_id`.
    /// `None` if no slot is free. Two concurrent callers never get the same slot.
    pub async fn lease_free_slot(
        &self,
        repo_id: &orochi_core::RepoId,
        task_id: &TaskId,
    ) -> Result<Option<Slot>> {
        let row = sqlx::query(
            "UPDATE slots SET state='leased', leased_task=?1, leased_external=NULL
             WHERE id = (SELECT id FROM slots WHERE repo_id=?2 AND state='free' ORDER BY name LIMIT 1)
               AND state='free'
             RETURNING *",
        )
        .bind(task_id.as_str())
        .bind(repo_id.as_str())
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(slot_from_row).transpose()
    }

    /// Atomically lease the dirty slot that was reset longest ago (never-reset
    /// first). The caller is expected to have the user's approval to reset it.
    pub async fn lease_oldest_dirty_slot(
        &self,
        repo_id: &orochi_core::RepoId,
        task_id: &TaskId,
    ) -> Result<Option<Slot>> {
        let row = sqlx::query(
            "UPDATE slots SET state='leased', leased_task=?1
             WHERE id = (SELECT id FROM slots WHERE repo_id=?2 AND state='dirty'
                         ORDER BY last_reset IS NOT NULL, last_reset, name LIMIT 1)
               AND state='dirty'
             RETURNING *",
        )
        .bind(task_id.as_str())
        .bind(repo_id.as_str())
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(slot_from_row).transpose()
    }

    /// The dirty, unleased slot that was reset longest ago (never-reset first).
    pub async fn oldest_dirty_slot(&self, repo_id: &orochi_core::RepoId) -> Result<Option<Slot>> {
        let row = sqlx::query(
            "SELECT * FROM slots WHERE repo_id=? AND state='dirty' AND leased_task IS NULL
             ORDER BY last_reset IS NOT NULL, last_reset, name LIMIT 1",
        )
        .bind(repo_id.as_str())
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(slot_from_row).transpose()
    }

    /// Lease a specific slot that was just reset (`dirty` or `free`) to `task_id`.
    pub async fn lease_reset_slot(&self, id: &SlotId, task_id: &TaskId) -> Result<Option<Slot>> {
        let row = sqlx::query(
            "UPDATE slots SET state='leased', leased_task=?1, last_reset=?2
             WHERE id=?3 AND state IN ('dirty','free') AND leased_task IS NULL RETURNING *",
        )
        .bind(task_id.as_str())
        .bind(ts(&orochi_core::now()))
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(slot_from_row).transpose()
    }

    /// Release a slot back to the pool. `reset_ok` = the worktree was reset
    /// clean (state `free`, `last_reset = now`); otherwise it is marked `dirty`.
    pub async fn release_slot(&self, id: &SlotId, reset_ok: bool) -> Result<Slot> {
        let (state, last_reset) = if reset_ok {
            (SlotState::Free, Some(ts(&orochi_core::now())))
        } else {
            (SlotState::Dirty, None)
        };
        let row = sqlx::query(
            "UPDATE slots SET state=?, leased_task=NULL, leased_external=NULL, last_reset=COALESCE(?, last_reset)
             WHERE id=? RETURNING *",
        )
        .bind(enum_str(&state))
        .bind(last_reset)
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref()
            .map(slot_from_row)
            .transpose()?
            .ok_or_else(|| StoreError::NotFound(format!("slot {id}")))
    }

    /// Delete a slot row, but only while it is `free` and unleased (atomic, so a concurrent
    /// lease wins). Returns whether a row was deleted.
    pub async fn delete_slot_if_free(&self, id: &SlotId) -> Result<bool> {
        let n = sqlx::query(
            "DELETE FROM slots WHERE id=? AND state='free' AND leased_task IS NULL AND leased_external IS NULL
             AND NOT EXISTS (SELECT 1 FROM tasks WHERE slot_id = slots.id)",
        )
        .bind(id.as_str())
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(n > 0)
    }

    /// Mark a slot dirty (e.g. unexpected contents) keeping any lease.
    pub async fn mark_slot_dirty(&self, id: &SlotId) -> Result<()> {
        let n = sqlx::query("UPDATE slots SET state='dirty' WHERE id=?")
            .bind(id.as_str())
            .execute(&self.pool)
            .await?
            .rows_affected();
        if n == 0 {
            return Err(StoreError::NotFound(format!("slot {id}")));
        }
        Ok(())
    }

    /// Slot currently leased to a task, if any.
    pub async fn slot_for_task(&self, task_id: &TaskId) -> Result<Option<Slot>> {
        let row = sqlx::query("SELECT * FROM slots WHERE leased_task = ?")
            .bind(task_id.as_str())
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(slot_from_row).transpose()
    }

    /// Atomically lease the first free slot of `repo_id` to a plain `claude` session (`owner` is
    /// Claude's session id), not an orochi task. `None` if no slot is free.
    pub async fn lease_free_slot_external(
        &self,
        repo_id: &orochi_core::RepoId,
        owner: &str,
    ) -> Result<Option<Slot>> {
        let row = sqlx::query(
            "UPDATE slots SET state='leased', leased_task=NULL, leased_external=?1
             WHERE id = (SELECT id FROM slots WHERE repo_id=?2 AND state='free' ORDER BY name LIMIT 1)
               AND state='free'
             RETURNING *",
        )
        .bind(owner)
        .bind(repo_id.as_str())
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(slot_from_row).transpose()
    }

    /// Record a plain `claude` session as the holder of a (just created, leased) slot.
    pub async fn set_slot_external(&self, id: &SlotId, owner: &str) -> Result<()> {
        let n = sqlx::query("UPDATE slots SET leased_external=? WHERE id=?")
            .bind(owner)
            .bind(id.as_str())
            .execute(&self.pool)
            .await?
            .rows_affected();
        if n == 0 {
            return Err(StoreError::NotFound(format!("slot {id}")));
        }
        Ok(())
    }

    /// Slot leased to a plain `claude` session, if any.
    pub async fn slot_for_external(&self, owner: &str) -> Result<Option<Slot>> {
        let row = sqlx::query("SELECT * FROM slots WHERE leased_external = ?")
            .bind(owner)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(slot_from_row).transpose()
    }
}
