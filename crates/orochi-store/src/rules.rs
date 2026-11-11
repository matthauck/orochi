//! M4: rule firings (limits, dedupe, history) and UI enable overrides (docs/api-m4.md).

use crate::util::*;
use crate::{Result, Store};
use orochi_core::{now, FiringOutcome, PrKey, RuleFiring, TaskId, Timestamp};
use sqlx::sqlite::SqliteRow;
use sqlx::Row;
use std::collections::HashMap;

/// A firing to record.
#[derive(Debug, Clone)]
pub struct NewFiring {
    pub rule: String,
    pub event: String,
    pub pr: Option<PrKey>,
    pub head_sha: Option<String>,
    /// `None` = never deduplicated.
    pub dedupe_key: Option<String>,
    pub outcome: FiringOutcome,
    pub action: String,
    pub task_id: Option<TaskId>,
    pub detail: String,
}

fn firing_from_row(r: &SqliteRow) -> Result<RuleFiring> {
    let pr = match (
        r.try_get::<Option<String>, _>("pr_forge")?,
        r.try_get::<Option<String>, _>("pr_owner")?,
        r.try_get::<Option<String>, _>("pr_repo")?,
        r.try_get::<Option<i64>, _>("pr_number")?,
    ) {
        (Some(f), Some(o), Some(rp), Some(n)) => Some(PrKey::new(f, o, rp, n as u64)),
        _ => None,
    };
    Ok(RuleFiring {
        id: r.try_get("id")?,
        rule: r.try_get("rule")?,
        event: r.try_get("event")?,
        pr,
        head_sha: r.try_get("head_sha")?,
        outcome: parse_enum(&r.try_get::<String, _>("outcome")?)?,
        action: r.try_get("action")?,
        task_id: r.try_get::<Option<String>, _>("task_id")?.map(TaskId),
        detail: r.try_get("detail")?,
        at: parse_ts(&r.try_get::<String, _>("at")?)?,
    })
}

impl Store {
    /// Record a firing. For `Fired` with a dedupe key this is the claim: returns `None` when
    /// the same `(rule, dedupe_key)` already fired (nothing is inserted).
    pub async fn record_firing(&self, f: &NewFiring) -> Result<Option<RuleFiring>> {
        let res = sqlx::query(
            "INSERT OR IGNORE INTO rule_firings (rule, event, pr_forge, pr_owner, pr_repo, pr_number,
               head_sha, dedupe_key, outcome, action, task_id, detail, at)
             VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?)",
        )
        .bind(&f.rule)
        .bind(&f.event)
        .bind(f.pr.as_ref().map(|p| p.forge.clone()))
        .bind(f.pr.as_ref().map(|p| p.owner.clone()))
        .bind(f.pr.as_ref().map(|p| p.repo.clone()))
        .bind(f.pr.as_ref().map(|p| p.number as i64))
        .bind(&f.head_sha)
        .bind(&f.dedupe_key)
        .bind(enum_str(&f.outcome))
        .bind(&f.action)
        .bind(f.task_id.as_ref().map(|t| t.as_str().to_string()))
        .bind(&f.detail)
        .bind(ts(&now()))
        .execute(&self.pool)
        .await?;
        if res.rows_affected() == 0 {
            return Ok(None);
        }
        let row = sqlx::query("SELECT * FROM rule_firings WHERE id = ?")
            .bind(res.last_insert_rowid())
            .fetch_one(&self.pool)
            .await?;
        Ok(Some(firing_from_row(&row)?))
    }

    /// Resolve a claimed firing: set its final outcome, task and detail.
    pub async fn finish_firing(
        &self,
        id: i64,
        outcome: FiringOutcome,
        task_id: Option<&TaskId>,
        detail: &str,
    ) -> Result<RuleFiring> {
        sqlx::query("UPDATE rule_firings SET outcome = ?, task_id = ?, detail = ? WHERE id = ?")
            .bind(enum_str(&outcome))
            .bind(task_id.map(|t| t.as_str().to_string()))
            .bind(detail)
            .bind(id)
            .execute(&self.pool)
            .await?;
        let row = sqlx::query("SELECT * FROM rule_firings WHERE id = ?")
            .bind(id)
            .fetch_one(&self.pool)
            .await?;
        firing_from_row(&row)
    }

    /// Fired (not skipped, not failed) firings of `rule` since `since`.
    pub async fn count_fired_since(&self, rule: &str, since: Timestamp) -> Result<u32> {
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM rule_firings WHERE rule = ? AND outcome = 'fired' AND at >= ?",
        )
        .bind(rule)
        .bind(ts(&since))
        .fetch_one(&self.pool)
        .await?;
        Ok(n as u32)
    }

    pub async fn last_fired_at(&self, rule: &str) -> Result<Option<Timestamp>> {
        let s: Option<String> = sqlx::query_scalar(
            "SELECT MAX(at) FROM rule_firings WHERE rule = ? AND outcome = 'fired'",
        )
        .bind(rule)
        .fetch_one(&self.pool)
        .await?;
        s.as_deref().map(parse_ts).transpose()
    }

    /// Newest first.
    pub async fn list_firings(&self, rule: Option<&str>, limit: u32) -> Result<Vec<RuleFiring>> {
        let rows = sqlx::query(
            "SELECT * FROM rule_firings WHERE (?1 IS NULL OR rule = ?1) ORDER BY id DESC LIMIT ?2",
        )
        .bind(rule)
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(firing_from_row).collect()
    }

    pub async fn rule_overrides(&self) -> Result<HashMap<String, bool>> {
        let rows = sqlx::query("SELECT name, enabled FROM rule_overrides")
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(|r| Ok((r.try_get("name")?, r.try_get::<i64, _>("enabled")? != 0)))
            .collect()
    }

    pub async fn set_rule_override(&self, name: &str, enabled: bool) -> Result<()> {
        sqlx::query(
            "INSERT INTO rule_overrides (name, enabled) VALUES (?, ?)
             ON CONFLICT (name) DO UPDATE SET enabled = excluded.enabled",
        )
        .bind(name)
        .bind(enabled)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}
