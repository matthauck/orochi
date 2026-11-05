//! M4: drafts (docs/api-m4.md). Status transitions are single conditional UPDATEs so an
//! approval can never run twice.

use crate::util::*;
use crate::{Result, Store, StoreError};
use orch_core::{
    now, Draft, DraftBody, DraftId, DraftKind, DraftSource, DraftStatus, PrKey, TaskId,
};
use sqlx::sqlite::SqliteRow;
use sqlx::Row;

/// Filter for [`Store::list_drafts`].
#[derive(Debug, Clone, Default)]
pub struct DraftFilter {
    pub status: Option<DraftStatus>,
    pub kind: Option<DraftKind>,
    pub task_id: Option<TaskId>,
}

fn payload_of(body: &DraftBody) -> Result<String> {
    let v = serde_json::to_value(body).map_err(|e| StoreError::Corrupt(e.to_string()))?;
    json_str(&v["payload"])
}

fn draft_from_row(r: &SqliteRow) -> Result<Draft> {
    let kind: String = r.try_get("kind")?;
    let payload: serde_json::Value = parse_json(&r.try_get::<String, _>("payload")?)?;
    let body: DraftBody = serde_json::from_value(serde_json::json!({
        "kind": kind, "payload": payload
    }))
    .map_err(|e| StoreError::Corrupt(format!("draft payload: {e}")))?;
    let pr = match (
        r.try_get::<Option<String>, _>("pr_forge")?,
        r.try_get::<Option<String>, _>("pr_owner")?,
        r.try_get::<Option<String>, _>("pr_repo")?,
        r.try_get::<Option<i64>, _>("pr_number")?,
    ) {
        (Some(f), Some(o), Some(rp), Some(n)) => Some(PrKey::new(f, o, rp, n as u64)),
        _ => None,
    };
    let result = r
        .try_get::<Option<String>, _>("result")?
        .map(|s| parse_json(&s))
        .transpose()?;
    Ok(Draft {
        id: DraftId(r.try_get("id")?),
        body,
        status: parse_enum(&r.try_get::<String, _>("status")?)?,
        rev: r.try_get::<i64, _>("rev")? as u32,
        task_id: r.try_get::<Option<String>, _>("task_id")?.map(TaskId),
        pr,
        title: r.try_get("title")?,
        source: parse_enum::<DraftSource>(&r.try_get::<String, _>("source")?)?,
        rule: r.try_get("rule")?,
        created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
        updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
        decided_at: parse_ts_opt(r.try_get("decided_at")?)?,
        error: r.try_get("error")?,
        result,
    })
}

impl Store {
    pub async fn insert_draft(&self, d: &Draft) -> Result<()> {
        sqlx::query(
            "INSERT INTO drafts (id, kind, status, rev, task_id, pr_forge, pr_owner, pr_repo,
               pr_number, title, payload, source, rule, created_at, updated_at, decided_at, error, result)
             VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        )
        .bind(d.id.as_str())
        .bind(enum_str(&d.kind()))
        .bind(enum_str(&d.status))
        .bind(d.rev as i64)
        .bind(d.task_id.as_ref().map(|t| t.as_str().to_string()))
        .bind(d.pr.as_ref().map(|p| p.forge.clone()))
        .bind(d.pr.as_ref().map(|p| p.owner.clone()))
        .bind(d.pr.as_ref().map(|p| p.repo.clone()))
        .bind(d.pr.as_ref().map(|p| p.number as i64))
        .bind(&d.title)
        .bind(payload_of(&d.body)?)
        .bind(enum_str(&d.source))
        .bind(&d.rule)
        .bind(ts(&d.created_at))
        .bind(ts(&d.updated_at))
        .bind(ts_opt(&d.decided_at))
        .bind(&d.error)
        .bind(d.result.as_ref().map(json_str).transpose()?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn find_draft(&self, id: &DraftId) -> Result<Option<Draft>> {
        let row = sqlx::query("SELECT * FROM drafts WHERE id = ?")
            .bind(id.as_str())
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(draft_from_row).transpose()
    }

    pub async fn get_draft(&self, id: &DraftId) -> Result<Draft> {
        self.find_draft(id)
            .await?
            .ok_or_else(|| StoreError::NotFound(format!("draft {id}")))
    }

    /// Newest first.
    pub async fn list_drafts(&self, f: &DraftFilter) -> Result<Vec<Draft>> {
        let rows = sqlx::query(
            "SELECT * FROM drafts
             WHERE (?1 IS NULL OR status = ?1) AND (?2 IS NULL OR kind = ?2) AND (?3 IS NULL OR task_id = ?3)
             ORDER BY created_at DESC, id DESC",
        )
        .bind(f.status.map(|s| enum_str(&s)))
        .bind(f.kind.map(|k| enum_str(&k)))
        .bind(f.task_id.as_ref().map(|t| t.as_str().to_string()))
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(draft_from_row).collect()
    }

    /// The pending draft of `kind` for a task, if any (push / open_pr drafts are unique).
    pub async fn pending_draft_for_task(
        &self,
        task_id: &TaskId,
        kind: DraftKind,
    ) -> Result<Option<Draft>> {
        let row = sqlx::query(
            "SELECT * FROM drafts WHERE task_id = ? AND kind = ? AND status = 'pending'
             ORDER BY created_at DESC LIMIT 1",
        )
        .bind(task_id.as_str())
        .bind(enum_str(&kind))
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(draft_from_row).transpose()
    }

    /// Replace title/content of a PENDING draft (bumps `rev`, clears `error`). With
    /// `expect_rev`, a stale revision is a conflict.
    pub async fn update_draft_content(
        &self,
        id: &DraftId,
        title: &str,
        body: &DraftBody,
        expect_rev: Option<u32>,
    ) -> Result<Draft> {
        let res = sqlx::query(
            "UPDATE drafts SET title = ?, payload = ?, rev = rev + 1, error = NULL, updated_at = ?
             WHERE id = ? AND status = 'pending' AND (?5 IS NULL OR rev = ?5)",
        )
        .bind(title)
        .bind(payload_of(body)?)
        .bind(ts(&now()))
        .bind(id.as_str())
        .bind(expect_rev.map(i64::from))
        .execute(&self.pool)
        .await?;
        if res.rows_affected() == 0 {
            return Err(self.why_not_pending(id, expect_rev).await);
        }
        self.get_draft(id).await
    }

    async fn why_not_pending(&self, id: &DraftId, expect_rev: Option<u32>) -> StoreError {
        match self.find_draft(id).await {
            Ok(None) => StoreError::NotFound(format!("draft {id}")),
            Ok(Some(d)) if d.status != DraftStatus::Pending => StoreError::Conflict(format!(
                "draft {id} is {}",
                crate::util::enum_str(&d.status)
            )),
            Ok(Some(d)) => StoreError::Conflict(format!(
                "draft {id} was edited (revision {} != {:?}); reload it",
                d.rev, expect_rev
            )),
            Err(e) => e,
        }
    }

    /// pending -> approving, exactly once. The caller must then call [`Store::finish_approval`]
    /// or [`Store::fail_approval`].
    pub async fn begin_approval(&self, id: &DraftId, expect_rev: Option<u32>) -> Result<Draft> {
        let res = sqlx::query(
            "UPDATE drafts SET status = 'approving', updated_at = ?
             WHERE id = ? AND status = 'pending' AND (?3 IS NULL OR rev = ?3)",
        )
        .bind(ts(&now()))
        .bind(id.as_str())
        .bind(expect_rev.map(i64::from))
        .execute(&self.pool)
        .await?;
        if res.rows_affected() == 0 {
            return Err(self.why_not_pending(id, expect_rev).await);
        }
        self.get_draft(id).await
    }

    pub async fn finish_approval(&self, id: &DraftId, result: &serde_json::Value) -> Result<Draft> {
        let at = ts(&now());
        sqlx::query(
            "UPDATE drafts SET status = 'approved', result = ?, error = NULL, decided_at = ?, updated_at = ?
             WHERE id = ? AND status = 'approving'",
        )
        .bind(json_str(result)?)
        .bind(&at)
        .bind(&at)
        .bind(id.as_str())
        .execute(&self.pool)
        .await?;
        self.get_draft(id).await
    }

    /// approving -> pending with the error recorded (the user can retry or discard).
    pub async fn fail_approval(&self, id: &DraftId, error: &str) -> Result<Draft> {
        sqlx::query(
            "UPDATE drafts SET status = 'pending', error = ?, updated_at = ?
             WHERE id = ? AND status = 'approving'",
        )
        .bind(error)
        .bind(ts(&now()))
        .bind(id.as_str())
        .execute(&self.pool)
        .await?;
        self.get_draft(id).await
    }

    /// pending -> discarded.
    pub async fn discard_draft(&self, id: &DraftId) -> Result<Draft> {
        let at = ts(&now());
        let res = sqlx::query(
            "UPDATE drafts SET status = 'discarded', decided_at = ?, updated_at = ?
             WHERE id = ? AND status = 'pending'",
        )
        .bind(&at)
        .bind(&at)
        .bind(id.as_str())
        .execute(&self.pool)
        .await?;
        if res.rows_affected() == 0 {
            return Err(self.why_not_pending(id, None).await);
        }
        self.get_draft(id).await
    }

    /// On startup: approvals interrupted by a crash go back to pending with a warning (the
    /// outward action may or may not have happened).
    pub async fn recover_approving_drafts(&self) -> Result<Vec<Draft>> {
        let rows = sqlx::query("SELECT id FROM drafts WHERE status = 'approving'")
            .fetch_all(&self.pool)
            .await?;
        let mut out = Vec::new();
        for r in rows {
            let id = DraftId(r.try_get("id")?);
            out.push(
                self.fail_approval(
                    &id,
                    "approval was interrupted by a daemon restart; check the forge before approving again",
                )
                .await?,
            );
        }
        Ok(out)
    }
}
