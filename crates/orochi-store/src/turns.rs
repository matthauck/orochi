use crate::util::*;
use crate::{Result, Store};
use orochi_core::{DiffStats, SessionId, TaskId, TurnRecord};
use sqlx::sqlite::SqliteRow;
use sqlx::Row;

fn turn_from_row(r: &SqliteRow) -> Result<TurnRecord> {
    let stat = |c: &str| r.try_get::<Option<i64>, _>(c);
    let stats = match (
        stat("stat_files")?,
        stat("stat_additions")?,
        stat("stat_deletions")?,
    ) {
        (Some(f), Some(a), Some(d)) => Some(DiffStats {
            files: f as u32,
            additions: a as u32,
            deletions: d as u32,
        }),
        _ => None,
    };
    Ok(TurnRecord {
        n: r.try_get::<i64, _>("n")? as u32,
        task_id: TaskId(r.try_get("task_id")?),
        session_id: r.try_get::<Option<String>, _>("session_id")?.map(SessionId),
        snapshot_ref: r.try_get("snapshot_ref")?,
        summary: r.try_get("summary")?,
        files_touched: parse_json(&r.try_get::<String, _>("files_touched")?)?,
        usage: usage_from_row(r)?,
        created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
        prompt: r.try_get("prompt")?,
        stats,
        rewound: r.try_get::<i64, _>("rewound")? != 0,
    })
}

impl Store {
    /// The number the next turn of this task should get (1-based).
    /// Use it to name the snapshot ref before calling `record_turn`.
    pub async fn next_turn_number(&self, task_id: &TaskId) -> Result<u32> {
        let n: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(n),0)+1 FROM turns WHERE task_id=?")
            .bind(task_id.as_str())
            .fetch_one(&self.pool)
            .await?;
        Ok(n as u32)
    }

    /// Insert (or replace, keyed by (task, n)) a turn record. Bumps task `updated_at`.
    pub async fn record_turn(&self, t: &TurnRecord) -> Result<()> {
        sqlx::query(
            "INSERT OR REPLACE INTO turns
             (task_id,n,session_id,snapshot_ref,summary,files_touched,
              input_tokens,output_tokens,cache_read_tokens,cache_creation_tokens,cost_usd,created_at,
              prompt,stat_files,stat_additions,stat_deletions,rewound)
             VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        )
        .bind(t.task_id.as_str())
        .bind(t.n as i64)
        .bind(t.session_id.as_ref().map(|s| s.as_str().to_string()))
        .bind(&t.snapshot_ref)
        .bind(&t.summary)
        .bind(json_str(&t.files_touched)?)
        .bind(t.usage.input_tokens as i64)
        .bind(t.usage.output_tokens as i64)
        .bind(t.usage.cache_read_tokens as i64)
        .bind(t.usage.cache_creation_tokens as i64)
        .bind(t.usage.cost_usd)
        .bind(ts(&t.created_at))
        .bind(&t.prompt)
        .bind(t.stats.as_ref().map(|s| i64::from(s.files)))
        .bind(t.stats.as_ref().map(|s| i64::from(s.additions)))
        .bind(t.stats.as_ref().map(|s| i64::from(s.deletions)))
        .bind(i64::from(t.rewound))
        .execute(&self.pool)
        .await?;
        self.touch_task(&t.task_id).await
    }

    /// Turns of a task ascending by `n`.
    pub async fn list_turns(&self, task_id: &TaskId) -> Result<Vec<TurnRecord>> {
        let rows = sqlx::query("SELECT * FROM turns WHERE task_id=? ORDER BY n")
            .bind(task_id.as_str())
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(turn_from_row).collect()
    }

    pub async fn get_turn(&self, task_id: &TaskId, n: u32) -> Result<Option<TurnRecord>> {
        let row = sqlx::query("SELECT * FROM turns WHERE task_id=? AND n=?")
            .bind(task_id.as_str())
            .bind(n as i64)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(turn_from_row).transpose()
    }

    /// The newest turn the conversation was not rewound past.
    pub async fn latest_turn(&self, task_id: &TaskId) -> Result<Option<TurnRecord>> {
        let row = sqlx::query(
            "SELECT * FROM turns WHERE task_id=? AND rewound=0 ORDER BY n DESC LIMIT 1",
        )
        .bind(task_id.as_str())
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(turn_from_row).transpose()
    }
}
