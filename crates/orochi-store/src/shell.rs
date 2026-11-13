//! `!` shell command runs (`shell_runs`), each paired with a `shell_run` transcript entry.

use crate::util::*;
use crate::{Result, Store};
use orochi_core::{now, ShellRun, ShellRunId, TaskId, TranscriptEntry, TranscriptKind};
use sqlx::sqlite::SqliteRow;
use sqlx::Row;

fn run_from_row(r: &SqliteRow) -> Result<ShellRun> {
    Ok(ShellRun {
        run_id: ShellRunId(r.try_get("id")?),
        command: r.try_get("command")?,
        cwd: r.try_get("cwd")?,
        status: parse_enum(&r.try_get::<String, _>("status")?)?,
        started_at: parse_ts(&r.try_get::<String, _>("started_at")?)?,
        finished_at: parse_ts_opt(r.try_get("finished_at")?)?,
        exit_code: r.try_get::<Option<i64>, _>("exit_code")?.map(|c| c as i32),
        signal: r.try_get::<Option<i64>, _>("signal")?.map(|c| c as i32),
        output: r.try_get("output")?,
        output_bytes: r.try_get::<i64, _>("output_bytes")? as u64,
        omitted_bytes: r.try_get::<i64, _>("omitted_bytes")? as u64,
    })
}

impl Store {
    /// Append the transcript entry of a new run and its `shell_runs` row (one transaction).
    pub async fn insert_shell_run(
        &self,
        task_id: &TaskId,
        run: &ShellRun,
    ) -> Result<TranscriptEntry> {
        let at = now();
        let kind = TranscriptKind::ShellRun(run.clone());
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(
            "INSERT INTO transcript (task_id, seq, session_id, ts, kind)
             SELECT ?1, COALESCE(MAX(seq),0)+1, NULL, ?2, ?3 FROM transcript WHERE task_id=?1
             RETURNING seq",
        )
        .bind(task_id.as_str())
        .bind(ts(&at))
        .bind(json_str(&kind)?)
        .fetch_one(&mut *tx)
        .await?;
        let seq = row.try_get::<i64, _>("seq")?;
        sqlx::query(
            "INSERT INTO shell_runs (id, task_id, seq, command, cwd, status, started_at, finished_at,
               exit_code, signal, output, output_bytes, omitted_bytes)
             VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?)",
        )
        .bind(run.run_id.as_str())
        .bind(task_id.as_str())
        .bind(seq)
        .bind(&run.command)
        .bind(&run.cwd)
        .bind(enum_str(&run.status))
        .bind(ts(&run.started_at))
        .bind(ts_opt(&run.finished_at))
        .bind(run.exit_code.map(i64::from))
        .bind(run.signal.map(i64::from))
        .bind(&run.output)
        .bind(run.output_bytes as i64)
        .bind(run.omitted_bytes as i64)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(TranscriptEntry {
            seq: seq as u64,
            task_id: task_id.clone(),
            session_id: None,
            ts: at,
            kind,
        })
    }

    /// Store a run's current status and output.
    pub async fn update_shell_run(&self, run: &ShellRun) -> Result<()> {
        sqlx::query(
            "UPDATE shell_runs SET status=?, finished_at=?, exit_code=?, signal=?, output=?,
               output_bytes=?, omitted_bytes=? WHERE id=?",
        )
        .bind(enum_str(&run.status))
        .bind(ts_opt(&run.finished_at))
        .bind(run.exit_code.map(i64::from))
        .bind(run.signal.map(i64::from))
        .bind(&run.output)
        .bind(run.output_bytes as i64)
        .bind(run.omitted_bytes as i64)
        .bind(run.run_id.as_str())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The run's transcript entry (`None` if the task has no such run).
    pub async fn get_shell_run_entry(
        &self,
        task_id: &TaskId,
        run_id: &ShellRunId,
    ) -> Result<Option<TranscriptEntry>> {
        let seq: Option<i64> =
            sqlx::query_scalar("SELECT seq FROM shell_runs WHERE task_id=? AND id=?")
                .bind(task_id.as_str())
                .bind(run_id.as_str())
                .fetch_optional(&self.pool)
                .await?;
        match seq {
            Some(seq) => self.get_transcript_entry(task_id, seq as u64).await,
            None => Ok(None),
        }
    }

    /// Runs still `running` in the store (after a daemon restart: none of them is alive) are
    /// marked `killed`; returns their entries.
    pub async fn finish_stale_shell_runs(&self) -> Result<Vec<TranscriptEntry>> {
        let rows = sqlx::query(
            "UPDATE shell_runs SET status='killed', finished_at=? WHERE status='running'
             RETURNING task_id, seq",
        )
        .bind(ts(&now()))
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::new();
        for r in rows {
            let task = TaskId(r.try_get("task_id")?);
            let seq = r.try_get::<i64, _>("seq")? as u64;
            if let Some(e) = self.get_transcript_entry(&task, seq).await? {
                out.push(e);
            }
        }
        Ok(out)
    }

    /// Fill the `shell_run` entries of `entries` from their `shell_runs` rows (the transcript
    /// row only holds the run as it started).
    pub(crate) async fn hydrate_shell_runs(&self, entries: &mut [TranscriptEntry]) -> Result<()> {
        for e in entries.iter_mut() {
            let TranscriptKind::ShellRun(run) = &e.kind else {
                continue;
            };
            let row = sqlx::query("SELECT * FROM shell_runs WHERE id=?")
                .bind(run.run_id.as_str())
                .fetch_optional(&self.pool)
                .await?;
            if let Some(row) = row {
                e.kind = TranscriptKind::ShellRun(run_from_row(&row)?);
            }
        }
        Ok(())
    }
}
