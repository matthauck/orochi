use crate::util::*;
use crate::{Result, Store, StoreError};
use orochi_core::{now, AgentState, Session, SessionId, TaskId, Usage};
use sqlx::sqlite::SqliteRow;
use sqlx::Row;

fn session_from_row(r: &SqliteRow) -> Result<Session> {
    Ok(Session {
        id: SessionId(r.try_get("id")?),
        task_id: TaskId(r.try_get("task_id")?),
        harness: r.try_get("harness")?,
        harness_session_id: r.try_get("harness_session_id")?,
        state: parse_enum(&r.try_get::<String, _>("state")?)?,
        started_at: parse_ts(&r.try_get::<String, _>("started_at")?)?,
        ended_at: parse_ts_opt(r.try_get("ended_at")?)?,
        usage: usage_from_row(r)?,
    })
}

impl Store {
    /// Create a session in state `idle` (daemon moves it to `running` on first prompt).
    pub async fn create_session(&self, task_id: &TaskId, harness: &str) -> Result<Session> {
        let id = SessionId::new();
        let at = ts(&now());
        sqlx::query(
            "INSERT INTO sessions (id,task_id,harness,state,started_at,state_changed_at) VALUES (?,?,?,?,?,?)",
        )
        .bind(id.as_str())
        .bind(task_id.as_str())
        .bind(harness)
        .bind(enum_str(&AgentState::Idle))
        .bind(&at)
        .bind(&at)
        .execute(&self.pool)
        .await?;
        self.get_session(&id).await
    }

    pub async fn get_session(&self, id: &SessionId) -> Result<Session> {
        let row = sqlx::query("SELECT * FROM sessions WHERE id = ?")
            .bind(id.as_str())
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref()
            .map(session_from_row)
            .transpose()?
            .ok_or_else(|| StoreError::NotFound(format!("session {id}")))
    }

    /// Update state; `stopped` also sets `ended_at`. Bumps the task's `updated_at`.
    pub async fn update_session_state(&self, id: &SessionId, state: AgentState) -> Result<Session> {
        let at = ts(&now());
        let ended = (state == AgentState::Stopped).then(|| at.clone());
        let row = sqlx::query(
            "UPDATE sessions SET state=?1, state_changed_at=?2, ended_at=COALESCE(?3, ended_at)
             WHERE id=?4 RETURNING *",
        )
        .bind(enum_str(&state))
        .bind(&at)
        .bind(ended)
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await?;
        let s = row
            .as_ref()
            .map(session_from_row)
            .transpose()?
            .ok_or_else(|| StoreError::NotFound(format!("session {id}")))?;
        self.touch_task(&s.task_id).await?;
        Ok(s)
    }

    /// Record the harness's own session id (for `--resume`).
    pub async fn set_harness_session_id(
        &self,
        id: &SessionId,
        harness_session_id: &str,
    ) -> Result<()> {
        let n = sqlx::query("UPDATE sessions SET harness_session_id=? WHERE id=?")
            .bind(harness_session_id)
            .bind(id.as_str())
            .execute(&self.pool)
            .await?
            .rows_affected();
        if n == 0 {
            return Err(StoreError::NotFound(format!("session {id}")));
        }
        Ok(())
    }

    /// Most recent session of a task.
    pub async fn latest_session_for_task(&self, task_id: &TaskId) -> Result<Option<Session>> {
        let row = sqlx::query(
            "SELECT * FROM sessions WHERE task_id=? ORDER BY started_at DESC, id DESC LIMIT 1",
        )
        .bind(task_id.as_str())
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(session_from_row).transpose()
    }

    pub async fn list_sessions_for_task(&self, task_id: &TaskId) -> Result<Vec<Session>> {
        let rows = sqlx::query("SELECT * FROM sessions WHERE task_id=? ORDER BY started_at, id")
            .bind(task_id.as_str())
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(session_from_row).collect()
    }

    /// Sessions that should be resumed on daemon restart: not stopped, belonging
    /// to a task that is not done.
    pub async fn list_active_sessions(&self) -> Result<Vec<Session>> {
        let rows = sqlx::query(
            "SELECT s.* FROM sessions s JOIN tasks t ON t.id = s.task_id
             WHERE s.state <> 'stopped' AND s.ended_at IS NULL AND t.done_at IS NULL
             ORDER BY s.started_at, s.id",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(session_from_row).collect()
    }

    /// Add `delta` to the session's accumulated usage and to today's (UTC) totals.
    pub async fn add_session_usage(&self, id: &SessionId, delta: &Usage) -> Result<Session> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            "UPDATE sessions SET
               input_tokens = input_tokens + ?1, output_tokens = output_tokens + ?2,
               cache_read_tokens = cache_read_tokens + ?3,
               cache_creation_tokens = cache_creation_tokens + ?4,
               cost_usd = cost_usd + ?5
             WHERE id = ?6 RETURNING *",
        )
        .bind(delta.input_tokens as i64)
        .bind(delta.output_tokens as i64)
        .bind(delta.cache_read_tokens as i64)
        .bind(delta.cache_creation_tokens as i64)
        .bind(delta.cost_usd)
        .bind(id.as_str())
        .fetch_optional(&mut *tx)
        .await?;
        let s = row
            .as_ref()
            .map(session_from_row)
            .transpose()?
            .ok_or_else(|| StoreError::NotFound(format!("session {id}")))?;
        Self::add_daily_usage(&mut tx, &now().format("%Y-%m-%d").to_string(), id, delta).await?;
        tx.commit().await?;
        Ok(s)
    }

    /// Record the session's current context size and/or window (each only when given). Returns
    /// whether anything changed, so callers can skip a redundant `task_updated`.
    pub async fn set_session_context(
        &self,
        id: &SessionId,
        tokens: Option<u64>,
        window: Option<u64>,
    ) -> Result<bool> {
        if tokens.is_none() && window.is_none() {
            return Ok(false);
        }
        let r = sqlx::query(
            "UPDATE sessions SET
               context_tokens = COALESCE(?1, context_tokens),
               context_window = COALESCE(?2, context_window)
             WHERE id = ?3
               AND (context_tokens IS NOT COALESCE(?1, context_tokens)
                    OR context_window IS NOT COALESCE(?2, context_window))",
        )
        .bind(tokens.map(|n| n as i64))
        .bind(window.map(|n| n as i64))
        .bind(id.as_str())
        .execute(&self.pool)
        .await?;
        Ok(r.rows_affected() > 0)
    }
}
