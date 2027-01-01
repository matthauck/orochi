use crate::util::*;
use crate::{Result, Store};
use orochi_core::{
    now, PermissionId, SessionId, TaskId, Timestamp, TranscriptEntry, TranscriptKind,
};
use sqlx::sqlite::SqliteRow;
use sqlx::{AssertSqlSafe, Row};

pub(crate) fn entry_from_row(r: &SqliteRow) -> Result<TranscriptEntry> {
    Ok(TranscriptEntry {
        seq: r.try_get::<i64, _>("seq")? as u64,
        task_id: TaskId(r.try_get("task_id")?),
        session_id: r.try_get::<Option<String>, _>("session_id")?.map(SessionId),
        ts: parse_ts(&r.try_get::<String, _>("ts")?)?,
        kind: parse_json(&r.try_get::<String, _>("kind")?)?,
    })
}

impl Store {
    /// Append an entry, atomically assigning the next per-task `seq` (starts at 1).
    pub async fn append_transcript(
        &self,
        task_id: &TaskId,
        session_id: Option<&SessionId>,
        kind: TranscriptKind,
    ) -> Result<TranscriptEntry> {
        let at = now();
        let row = sqlx::query(
            "INSERT INTO transcript (task_id, seq, session_id, ts, kind)
             SELECT ?1, COALESCE(MAX(seq),0)+1, ?2, ?3, ?4 FROM transcript WHERE task_id=?1
             RETURNING seq",
        )
        .bind(task_id.as_str())
        .bind(session_id.map(|s| s.as_str().to_string()))
        .bind(ts(&at))
        .bind(json_str(&kind)?)
        .fetch_one(&self.pool)
        .await?;
        Ok(TranscriptEntry {
            seq: row.try_get::<i64, _>("seq")? as u64,
            task_id: task_id.clone(),
            session_id: session_id.cloned(),
            ts: at,
            kind,
        })
    }

    /// Insert or replace the entry at `(task_id, seq)`; used for streaming
    /// partials (same seq re-sent with growing text) and resolved permission prompts.
    pub async fn upsert_transcript(&self, e: &TranscriptEntry) -> Result<()> {
        sqlx::query(
            "INSERT INTO transcript (task_id, seq, session_id, ts, kind) VALUES (?,?,?,?,?)
             ON CONFLICT(task_id, seq) DO UPDATE SET
               session_id = excluded.session_id, ts = excluded.ts, kind = excluded.kind",
        )
        .bind(e.task_id.as_str())
        .bind(e.seq as i64)
        .bind(e.session_id.as_ref().map(|s| s.as_str().to_string()))
        .bind(ts(&e.ts))
        .bind(json_str(&e.kind)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Entries with `seq > after`, ascending, at most `limit` (None = all).
    /// User messages still waiting for their `deliver_at` (queued, not withdrawn), every task,
    /// oldest first.
    pub async fn scheduled_messages(&self) -> Result<Vec<TranscriptEntry>> {
        let rows = sqlx::query(
            "SELECT * FROM transcript WHERE json_extract(kind, '$.type') = 'user_message' \
             AND json_extract(kind, '$.queued') = 1 \
             AND json_extract(kind, '$.deliver_at') IS NOT NULL ORDER BY ts, seq",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(entry_from_row).collect()
    }

    pub async fn list_transcript(
        &self,
        task_id: &TaskId,
        after: u64,
        limit: Option<u32>,
    ) -> Result<Vec<TranscriptEntry>> {
        let rows =
            sqlx::query("SELECT * FROM transcript WHERE task_id=? AND seq>? ORDER BY seq LIMIT ?")
                .bind(task_id.as_str())
                .bind(after as i64)
                .bind(limit.map_or(-1, i64::from))
                .fetch_all(&self.pool)
                .await?;
        let mut entries = rows
            .iter()
            .map(entry_from_row)
            .collect::<Result<Vec<_>>>()?;
        self.hydrate_shell_runs(&mut entries).await?;
        Ok(entries)
    }

    /// Messages (user and assistant prose) whose text contains every one of `words`
    /// (case-insensitive, ASCII), newest first, at most `limit` rows. Each row is
    /// `(task, seq, text)`. A plain scan: fine for one user's transcripts.
    pub async fn search_transcripts(
        &self,
        words: &[String],
        limit: u32,
    ) -> Result<Vec<(TaskId, u64, String)>> {
        if words.is_empty() {
            return Ok(Vec::new());
        }
        let mut sql = String::from(
            "SELECT task_id, seq, json_extract(kind, '$.text') AS text FROM transcript \
             WHERE json_extract(kind, '$.type') IN ('user_message', 'assistant_text')",
        );
        for _ in words {
            sql.push_str(" AND lower(json_extract(kind, '$.text')) LIKE ? ESCAPE '\\'");
        }
        sql.push_str(" ORDER BY ts DESC, seq DESC LIMIT ?");
        let mut q = sqlx::query(AssertSqlSafe(sql));
        for w in words {
            let esc = w
                .to_lowercase()
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            q = q.bind(format!("%{esc}%"));
        }
        let rows = q.bind(i64::from(limit)).fetch_all(&self.pool).await?;
        rows.iter()
            .map(|r| {
                Ok((
                    TaskId(r.try_get::<String, _>("task_id")?),
                    r.try_get::<i64, _>("seq")? as u64,
                    r.try_get::<Option<String>, _>("text")?.unwrap_or_default(),
                ))
            })
            .collect()
    }

    /// User messages with `ts > after` (RFC3339 text compare), ascending by seq.
    pub async fn user_messages_after(
        &self,
        task_id: &TaskId,
        after: Option<&Timestamp>,
    ) -> Result<Vec<TranscriptEntry>> {
        let after = after.map(ts).unwrap_or_default();
        let rows = sqlx::query(
            "SELECT * FROM transcript WHERE task_id=? AND ts>? AND kind LIKE '%\"user_message\"%' ORDER BY seq",
        )
        .bind(task_id.as_str())
        .bind(after)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(entry_from_row).collect()
    }

    pub async fn get_transcript_entry(
        &self,
        task_id: &TaskId,
        seq: u64,
    ) -> Result<Option<TranscriptEntry>> {
        let row = sqlx::query("SELECT * FROM transcript WHERE task_id=? AND seq=?")
            .bind(task_id.as_str())
            .bind(seq as i64)
            .fetch_optional(&self.pool)
            .await?;
        let Some(e) = row.as_ref().map(entry_from_row).transpose()? else {
            return Ok(None);
        };
        let mut v = [e];
        self.hydrate_shell_runs(&mut v).await?;
        let [e] = v;
        Ok(Some(e))
    }

    /// Highest seq for the task (0 if empty).
    pub async fn last_transcript_seq(&self, task_id: &TaskId) -> Result<u64> {
        let n: i64 =
            sqlx::query_scalar("SELECT COALESCE(MAX(seq),0) FROM transcript WHERE task_id=?")
                .bind(task_id.as_str())
                .fetch_one(&self.pool)
                .await?;
        Ok(n as u64)
    }

    /// Close every entry still marked `partial` (after a daemon restart: nothing streams into
    /// them any more); returns them.
    pub async fn close_partial_entries(&self) -> Result<Vec<TranscriptEntry>> {
        let rows = sqlx::query(
            "UPDATE transcript SET kind=json_set(kind,'$.partial',json('false'))
             WHERE json_extract(kind,'$.type') IN ('assistant_text','thinking')
             AND json_extract(kind,'$.partial')=1 RETURNING *",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(entry_from_row).collect()
    }

    /// The assistant_text entry for `message_id` (to continue streaming a partial).
    pub async fn find_assistant_entry(
        &self,
        task_id: &TaskId,
        message_id: &str,
    ) -> Result<Option<TranscriptEntry>> {
        let row = sqlx::query(
            "SELECT * FROM transcript WHERE task_id=? AND json_extract(kind,'$.type')='assistant_text'
             AND json_extract(kind,'$.message_id')=? ORDER BY seq DESC LIMIT 1",
        )
        .bind(task_id.as_str())
        .bind(message_id)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(entry_from_row).transpose()
    }

    /// The permission_prompt entry for a permission (to fill in its decision).
    pub async fn find_permission_prompt_entry(
        &self,
        task_id: &TaskId,
        permission_id: &PermissionId,
    ) -> Result<Option<TranscriptEntry>> {
        let row = sqlx::query(
            "SELECT * FROM transcript WHERE task_id=? AND json_extract(kind,'$.type')='permission_prompt'
             AND json_extract(kind,'$.permission_id')=? ORDER BY seq DESC LIMIT 1",
        )
        .bind(task_id.as_str())
        .bind(permission_id.as_str())
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(entry_from_row).transpose()
    }
}
