use crate::util::*;
use crate::{Result, Store};
use orochi_core::{PlanLimits, SessionId, Usage};
use serde::{Deserialize, Serialize};
use sqlx::{Row, Sqlite, Transaction};

/// One UTC day of usage (`GET /api/usage` `days[]`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DailyUsage {
    /// `YYYY-MM-DD` (UTC).
    pub date: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
    pub cost_usd: f64,
    /// Distinct sessions that recorded usage that day.
    pub sessions: u32,
}

/// `GET /api/usage` body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageReport {
    pub days: Vec<DailyUsage>,
    pub total: Usage,
    /// The subscription limit windows claude last reported; absent until it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<PlanLimits>,
}

impl Store {
    pub(crate) async fn add_daily_usage(
        tx: &mut Transaction<'_, Sqlite>,
        date: &str,
        session: &SessionId,
        d: &Usage,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO usage_daily (date,input_tokens,output_tokens,cache_read_tokens,cache_creation_tokens,cost_usd)
             VALUES (?1,?2,?3,?4,?5,?6)
             ON CONFLICT(date) DO UPDATE SET
               input_tokens = input_tokens + excluded.input_tokens,
               output_tokens = output_tokens + excluded.output_tokens,
               cache_read_tokens = cache_read_tokens + excluded.cache_read_tokens,
               cache_creation_tokens = cache_creation_tokens + excluded.cache_creation_tokens,
               cost_usd = cost_usd + excluded.cost_usd",
        )
        .bind(date)
        .bind(d.input_tokens as i64)
        .bind(d.output_tokens as i64)
        .bind(d.cache_read_tokens as i64)
        .bind(d.cache_creation_tokens as i64)
        .bind(d.cost_usd)
        .execute(&mut **tx)
        .await?;
        sqlx::query("INSERT OR IGNORE INTO usage_daily_sessions (date, session_id) VALUES (?,?)")
            .bind(date)
            .bind(session.as_str())
            .execute(&mut **tx)
            .await?;
        Ok(())
    }

    /// The persisted limits snapshot, if claude ever reported one.
    pub async fn plan_limits(&self) -> Result<Option<PlanLimits>> {
        let row = sqlx::query("SELECT json FROM plan_limits WHERE id = 1")
            .fetch_optional(&self.pool)
            .await?;
        row.map(|r| parse_json(&r.try_get::<String, _>("json")?))
            .transpose()
    }

    pub async fn set_plan_limits(&self, l: &PlanLimits) -> Result<()> {
        sqlx::query(
            "INSERT INTO plan_limits (id, json) VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE SET json = excluded.json",
        )
        .bind(serde_json::to_string(l).map_err(|e| crate::StoreError::Corrupt(e.to_string()))?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Last `days` days with usage (newest first) plus all-time totals.
    pub async fn usage_report(&self, days: u32) -> Result<UsageReport> {
        let rows = sqlx::query(
            "SELECT d.*, (SELECT COUNT(*) FROM usage_daily_sessions s WHERE s.date = d.date) AS sessions
             FROM usage_daily d ORDER BY d.date DESC LIMIT ?",
        )
        .bind(days as i64)
        .fetch_all(&self.pool)
        .await?;
        let days = rows
            .iter()
            .map(|r| {
                let u = usage_from_row(r)?;
                Ok(DailyUsage {
                    date: r.try_get("date")?,
                    input_tokens: u.input_tokens,
                    output_tokens: u.output_tokens,
                    cache_read_tokens: u.cache_read_tokens,
                    cache_creation_tokens: u.cache_creation_tokens,
                    cost_usd: u.cost_usd,
                    sessions: r.try_get::<i64, _>("sessions")? as u32,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let t = sqlx::query(
            "SELECT COALESCE(SUM(input_tokens),0) AS input_tokens, COALESCE(SUM(output_tokens),0) AS output_tokens,
                    COALESCE(SUM(cache_read_tokens),0) AS cache_read_tokens,
                    COALESCE(SUM(cache_creation_tokens),0) AS cache_creation_tokens,
                    CAST(COALESCE(SUM(cost_usd),0) AS REAL) AS cost_usd
             FROM usage_daily",
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(UsageReport {
            days,
            total: usage_from_row(&t)?,
            limits: self.plan_limits().await?,
        })
    }
}
