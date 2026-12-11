use crate::util::*;
use crate::{Result, Store, StoreError};
use orochi_core::{now, Decision, PendingPermission, PermissionId, SessionId, TaskId, Timestamp};
use sqlx::sqlite::SqliteRow;
use sqlx::Row;

/// A permission row including its resolution (if any).
#[derive(Debug, Clone, PartialEq)]
pub struct PermissionRecord {
    pub permission: PendingPermission,
    pub tool_use_id: Option<String>,
    pub decision: Option<Decision>,
    pub message: Option<String>,
    pub resolved_at: Option<Timestamp>,
}

fn record_from_row(r: &SqliteRow) -> Result<PermissionRecord> {
    Ok(PermissionRecord {
        permission: PendingPermission {
            id: PermissionId(r.try_get("id")?),
            task_id: TaskId(r.try_get("task_id")?),
            session_id: SessionId(r.try_get("session_id")?),
            tool: r.try_get("tool")?,
            input: parse_json(&r.try_get::<String, _>("input")?)?,
            requested_at: parse_ts(&r.try_get::<String, _>("requested_at")?)?,
        },
        tool_use_id: r.try_get("tool_use_id")?,
        decision: r
            .try_get::<Option<String>, _>("decision")?
            .map(|s| parse_enum(&s))
            .transpose()?,
        message: r.try_get("message")?,
        resolved_at: parse_ts_opt(r.try_get("resolved_at")?)?,
    })
}

impl Store {
    pub async fn create_permission(
        &self,
        task_id: &TaskId,
        session_id: &SessionId,
        tool: &str,
        tool_use_id: Option<&str>,
        input: &serde_json::Value,
    ) -> Result<PendingPermission> {
        let id = PermissionId::new();
        let at = now();
        sqlx::query(
            "INSERT INTO permissions (id,task_id,session_id,tool,tool_use_id,input,requested_at)
             VALUES (?,?,?,?,?,?,?)",
        )
        .bind(id.as_str())
        .bind(task_id.as_str())
        .bind(session_id.as_str())
        .bind(tool)
        .bind(tool_use_id)
        .bind(json_str(input)?)
        .bind(ts(&at))
        .execute(&self.pool)
        .await?;
        self.touch_task(task_id).await?;
        Ok(PendingPermission {
            id,
            task_id: task_id.clone(),
            session_id: session_id.clone(),
            tool: tool.to_string(),
            input: input.clone(),
            requested_at: at,
        })
    }

    pub async fn get_permission(&self, id: &PermissionId) -> Result<PermissionRecord> {
        let row = sqlx::query("SELECT * FROM permissions WHERE id=?")
            .bind(id.as_str())
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref()
            .map(record_from_row)
            .transpose()?
            .ok_or_else(|| StoreError::NotFound(format!("permission {id}")))
    }

    /// Resolve a pending permission. `NotFound` if unknown, `Conflict` if
    /// already resolved (maps to 404 / 409 in the API).
    pub async fn resolve_permission(
        &self,
        id: &PermissionId,
        decision: Decision,
        message: Option<&str>,
    ) -> Result<PermissionRecord> {
        let row = sqlx::query(
            "UPDATE permissions SET decision=?, message=?, resolved_at=?
             WHERE id=? AND decision IS NULL RETURNING *",
        )
        .bind(enum_str(&decision))
        .bind(message)
        .bind(ts(&now()))
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await?;
        match row {
            Some(r) => {
                let rec = record_from_row(&r)?;
                self.touch_task(&rec.permission.task_id).await?;
                Ok(rec)
            }
            None => {
                // Distinguish unknown vs already resolved.
                self.get_permission(id).await?;
                Err(StoreError::Conflict(format!(
                    "permission {id} already resolved"
                )))
            }
        }
    }

    /// Unresolved permissions, oldest first (`GET /api/permissions`).
    pub async fn list_pending_permissions(&self) -> Result<Vec<PendingPermission>> {
        let rows = sqlx::query(
            "SELECT * FROM permissions WHERE decision IS NULL ORDER BY requested_at, id",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| record_from_row(r).map(|x| x.permission))
            .collect()
    }

    pub async fn list_pending_permissions_for_task(
        &self,
        task_id: &TaskId,
    ) -> Result<Vec<PendingPermission>> {
        let rows = sqlx::query(
            "SELECT * FROM permissions WHERE task_id=? AND decision IS NULL ORDER BY requested_at, id",
        )
        .bind(task_id.as_str())
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| record_from_row(r).map(|x| x.permission))
            .collect()
    }

    /// Deny every pending permission of a session (e.g. the long-poll dropped
    /// or the session died). Returns the resolved records.
    pub async fn deny_pending_for_session(
        &self,
        session_id: &SessionId,
        message: &str,
    ) -> Result<Vec<PermissionRecord>> {
        let rows = sqlx::query(
            "UPDATE permissions SET decision='deny', message=?, resolved_at=?
             WHERE session_id=? AND decision IS NULL RETURNING *",
        )
        .bind(message)
        .bind(ts(&now()))
        .bind(session_id.as_str())
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(record_from_row).collect()
    }
}
