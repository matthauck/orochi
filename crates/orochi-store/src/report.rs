//! The task report (docs/report.md): items an agent records and the user answers.

use crate::util::*;
use crate::{Result, Store, StoreError};
use orochi_core::{ReportItem, ReportItemId, ReportResponse, ReportSource, TaskId};
use sqlx::sqlite::SqliteRow;
use sqlx::Row;

fn item_from_row(r: &SqliteRow) -> Result<ReportItem> {
    let opt = |k: &str| -> Result<Option<String>> { Ok(r.try_get::<Option<String>, _>(k)?) };
    let source = match (
        opt("source_task_id")?,
        opt("source_item_id")?,
        opt("source_title")?,
    ) {
        (Some(task_id), Some(item_id), title) => Some(ReportSource {
            task_id: TaskId(task_id),
            item_id: ReportItemId(item_id),
            title: title.unwrap_or_default(),
        }),
        _ => None,
    };
    let response = match (opt("response_choice")?, opt("response_at")?) {
        (Some(choice), Some(at)) => Some(ReportResponse {
            choice: parse_enum(&choice)?,
            note: opt("response_note")?,
            at: parse_ts(&at)?,
            sent_at: parse_ts_opt(opt("response_sent_at")?)?,
        }),
        _ => None,
    };
    Ok(ReportItem {
        id: ReportItemId(r.try_get("id")?),
        task_id: TaskId(r.try_get("task_id")?),
        kind: parse_enum(&r.try_get::<String, _>("kind")?)?,
        status: parse_enum(&r.try_get::<String, _>("status")?)?,
        title: r.try_get("title")?,
        detail: opt("detail")?,
        severity: opt("severity")?.as_deref().map(parse_enum).transpose()?,
        refs: parse_json(&r.try_get::<String, _>("refs")?)?,
        superseded_by: opt("superseded_by")?.map(ReportItemId),
        source,
        response,
        created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
        updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
    })
}

impl Store {
    pub async fn insert_report_item(&self, it: &ReportItem) -> Result<()> {
        sqlx::query(
            "INSERT INTO report_items
             (id, task_id, kind, status, title, detail, severity, refs, superseded_by,
              source_task_id, source_item_id, source_title,
              response_choice, response_note, response_at, response_sent_at,
              created_at, updated_at)
             VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        )
        .bind(it.id.as_str())
        .bind(it.task_id.as_str())
        .bind(enum_str(&it.kind))
        .bind(enum_str(&it.status))
        .bind(&it.title)
        .bind(&it.detail)
        .bind(it.severity.as_ref().map(enum_str))
        .bind(json_str(&it.refs)?)
        .bind(it.superseded_by.as_ref().map(|i| i.as_str().to_string()))
        .bind(it.source.as_ref().map(|s| s.task_id.as_str().to_string()))
        .bind(it.source.as_ref().map(|s| s.item_id.as_str().to_string()))
        .bind(it.source.as_ref().map(|s| s.title.clone()))
        .bind(it.response.as_ref().map(|r| enum_str(&r.choice)))
        .bind(it.response.as_ref().and_then(|r| r.note.clone()))
        .bind(it.response.as_ref().map(|r| ts(&r.at)))
        .bind(it.response.as_ref().and_then(|r| ts_opt(&r.sent_at)))
        .bind(ts(&it.created_at))
        .bind(ts(&it.updated_at))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Write every field but the id, task, kind, source and creation time of an existing item.
    pub async fn save_report_item(&self, it: &ReportItem) -> Result<()> {
        let res = sqlx::query(
            "UPDATE report_items SET status=?, title=?, detail=?, severity=?, refs=?,
             superseded_by=?, source_title=?, response_choice=?, response_note=?, response_at=?,
             response_sent_at=?, updated_at=?
             WHERE id=? AND task_id=?",
        )
        .bind(enum_str(&it.status))
        .bind(&it.title)
        .bind(&it.detail)
        .bind(it.severity.as_ref().map(enum_str))
        .bind(json_str(&it.refs)?)
        .bind(it.superseded_by.as_ref().map(|i| i.as_str().to_string()))
        .bind(it.source.as_ref().map(|s| s.title.clone()))
        .bind(it.response.as_ref().map(|r| enum_str(&r.choice)))
        .bind(it.response.as_ref().and_then(|r| r.note.clone()))
        .bind(it.response.as_ref().map(|r| ts(&r.at)))
        .bind(it.response.as_ref().and_then(|r| ts_opt(&r.sent_at)))
        .bind(ts(&it.updated_at))
        .bind(it.id.as_str())
        .bind(it.task_id.as_str())
        .execute(&self.pool)
        .await?;
        if res.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("report item {}", it.id)));
        }
        Ok(())
    }

    /// Item of this task's report. `NotFound` when it does not exist or belongs to another task.
    pub async fn get_report_item(&self, task_id: &TaskId, id: &ReportItemId) -> Result<ReportItem> {
        let row = sqlx::query("SELECT * FROM report_items WHERE id=? AND task_id=?")
            .bind(id.as_str())
            .bind(task_id.as_str())
            .fetch_optional(&self.pool)
            .await?;
        match row {
            Some(r) => item_from_row(&r),
            None => Err(StoreError::NotFound(format!("report item {id}"))),
        }
    }

    /// A task's report, oldest first.
    pub async fn list_report(&self, task_id: &TaskId) -> Result<Vec<ReportItem>> {
        let rows =
            sqlx::query("SELECT * FROM report_items WHERE task_id=? ORDER BY created_at, id")
                .bind(task_id.as_str())
                .fetch_all(&self.pool)
                .await?;
        rows.iter().map(item_from_row).collect()
    }

    /// The linked rows copied from item `source` (in parents' reports).
    pub async fn linked_report_items(&self, source: &ReportItemId) -> Result<Vec<ReportItem>> {
        let rows = sqlx::query("SELECT * FROM report_items WHERE source_item_id=? ORDER BY id")
            .bind(source.as_str())
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(item_from_row).collect()
    }
}
