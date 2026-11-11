use crate::util::*;
use crate::{Result, Store};
use orochi_core::{now, Timestamp};
use sqlx::Row;

/// One append-only audit record.
#[derive(Debug, Clone, PartialEq)]
pub struct AuditEntry {
    pub id: i64,
    pub kind: String,
    pub subject: Option<String>,
    pub detail: serde_json::Value,
    pub at: Timestamp,
}

impl Store {
    /// Append to the audit log (never updated or deleted). Returns the row id.
    pub async fn append_audit(
        &self,
        kind: &str,
        subject: Option<&str>,
        detail: &serde_json::Value,
    ) -> Result<i64> {
        let row = sqlx::query(
            "INSERT INTO audit_log (kind,subject,detail,at) VALUES (?,?,?,?) RETURNING id",
        )
        .bind(kind)
        .bind(subject)
        .bind(json_str(detail)?)
        .bind(ts(&now()))
        .fetch_one(&self.pool)
        .await?;
        Ok(row.try_get("id")?)
    }

    /// Newest first; optional kind filter.
    pub async fn list_audit(&self, kind: Option<&str>, limit: u32) -> Result<Vec<AuditEntry>> {
        let rows = sqlx::query(
            "SELECT * FROM audit_log WHERE (?1 IS NULL OR kind = ?1) ORDER BY id DESC LIMIT ?2",
        )
        .bind(kind)
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| {
                Ok(AuditEntry {
                    id: r.try_get("id")?,
                    kind: r.try_get("kind")?,
                    subject: r.try_get("subject")?,
                    detail: parse_json(&r.try_get::<String, _>("detail")?)?,
                    at: parse_ts(&r.try_get::<String, _>("at")?)?,
                })
            })
            .collect()
    }
}
