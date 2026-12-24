//! Rewind and fork bookkeeping: message-chain points of sessions, per-message checkpoints,
//! rewound turns and the worktree HEAD of each turn.

use crate::util::*;
use crate::{Result, Store};
use orochi_core::{
    ChainPoint, Checkpoint, SessionId, TaskId, Timestamp, TranscriptEntry, TranscriptKind,
};
use sqlx::Row;

fn point(hid: Option<String>, uuid: Option<String>) -> Option<ChainPoint> {
    match (hid, uuid) {
        (Some(h), Some(u)) => Some(ChainPoint {
            harness_session_id: h,
            message_uuid: u,
        }),
        _ => None,
    }
}

/// A task whose conversation is, or came from, a harness session.
#[derive(Debug, Clone)]
pub struct HarnessSessionOwner {
    pub harness_session_id: String,
    pub task: TaskId,
    pub parent: Option<TaskId>,
    /// When the task was archived or deleted.
    pub gone_at: Option<Timestamp>,
}

impl Store {
    /// Remember the newest point of a session's message chain.
    pub async fn set_session_chain(&self, id: &SessionId, p: &ChainPoint) -> Result<()> {
        sqlx::query("UPDATE sessions SET chain_hid=?, chain_uuid=? WHERE id=?")
            .bind(&p.harness_session_id)
            .bind(&p.message_uuid)
            .bind(id.as_str())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The newest point of a session's message chain, if any was seen.
    pub async fn session_chain(&self, id: &SessionId) -> Result<Option<ChainPoint>> {
        let row = sqlx::query("SELECT chain_hid, chain_uuid FROM sessions WHERE id=?")
            .bind(id.as_str())
            .fetch_optional(&self.pool)
            .await?;
        Ok(match row {
            Some(r) => point(r.try_get("chain_hid")?, r.try_get("chain_uuid")?),
            None => None,
        })
    }

    /// Mark a session (not started yet) to begin as a fork of `p`.
    pub async fn set_session_fork(&self, id: &SessionId, p: &ChainPoint) -> Result<()> {
        sqlx::query(
            "UPDATE sessions SET fork_hid=?1, fork_uuid=?2, chain_hid=?1, chain_uuid=?2 WHERE id=?3",
        )
        .bind(&p.harness_session_id)
        .bind(&p.message_uuid)
        .bind(id.as_str())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The point a session begins as a fork of (set by a rewind or fork).
    pub async fn session_fork(&self, id: &SessionId) -> Result<Option<ChainPoint>> {
        let row = sqlx::query("SELECT fork_hid, fork_uuid FROM sessions WHERE id=?")
            .bind(id.as_str())
            .fetch_optional(&self.pool)
            .await?;
        Ok(match row {
            Some(r) => point(r.try_get("fork_hid")?, r.try_get("fork_uuid")?),
            None => None,
        })
    }

    /// Every harness session id a task's sessions ran as or were forked from. A forked id appears
    /// once per task using it.
    pub async fn harness_session_owners(&self) -> Result<Vec<HarnessSessionOwner>> {
        let rows = sqlx::query(
            "SELECT u.hid AS hid, t.id AS task_id, t.parent_id AS parent_id,
                    t.archived_at AS gone_at
             FROM (SELECT harness_session_id AS hid, task_id FROM sessions
                   UNION SELECT chain_hid, task_id FROM sessions
                   UNION SELECT fork_hid, task_id FROM sessions
                   UNION SELECT chain_hid, task_id FROM checkpoints) u
             JOIN tasks t ON t.id = u.task_id
             WHERE u.hid IS NOT NULL
             UNION ALL
             SELECT harness_session_id, task_id, NULL, deleted_at FROM deleted_task_sessions",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| {
                Ok(HarnessSessionOwner {
                    harness_session_id: r.try_get("hid")?,
                    task: TaskId(r.try_get("task_id")?),
                    parent: r.try_get::<Option<String>, _>("parent_id")?.map(TaskId),
                    gone_at: parse_ts_opt(r.try_get("gone_at")?)?,
                })
            })
            .collect()
    }

    /// Record where conversation and code stood before the user message `seq` (kept if one
    /// exists: a message is delivered once).
    pub async fn record_checkpoint(&self, task_id: &TaskId, c: &Checkpoint) -> Result<()> {
        sqlx::query(
            "INSERT OR IGNORE INTO checkpoints (task_id, seq, chain_hid, chain_uuid, turn_n)
             VALUES (?,?,?,?,?)",
        )
        .bind(task_id.as_str())
        .bind(c.seq as i64)
        .bind(c.chain.as_ref().map(|p| p.harness_session_id.clone()))
        .bind(c.chain.as_ref().map(|p| p.message_uuid.clone()))
        .bind(i64::from(c.turn))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_checkpoint(&self, task_id: &TaskId, seq: u64) -> Result<Option<Checkpoint>> {
        let row = sqlx::query("SELECT * FROM checkpoints WHERE task_id=? AND seq=?")
            .bind(task_id.as_str())
            .bind(seq as i64)
            .fetch_optional(&self.pool)
            .await?;
        row.map(|r| {
            Ok(Checkpoint {
                seq,
                chain: point(r.try_get("chain_hid")?, r.try_get("chain_uuid")?),
                turn: r.try_get::<i64, _>("turn_n")? as u32,
            })
        })
        .transpose()
    }

    /// Transcript `seq`s of the task's user messages that have a checkpoint, ascending.
    pub async fn checkpoint_seqs(&self, task_id: &TaskId) -> Result<Vec<u64>> {
        let rows: Vec<i64> =
            sqlx::query_scalar("SELECT seq FROM checkpoints WHERE task_id=? ORDER BY seq")
                .bind(task_id.as_str())
                .fetch_all(&self.pool)
                .await?;
        Ok(rows.into_iter().map(|s| s as u64).collect())
    }

    /// Mark turns after `n` that are not rewound yet as rewound; returns their numbers.
    pub async fn rewind_turns_after(&self, task_id: &TaskId, n: u32) -> Result<Vec<u32>> {
        let rows: Vec<i64> = sqlx::query_scalar(
            "UPDATE turns SET rewound=1 WHERE task_id=? AND n>? AND rewound=0 RETURNING n",
        )
        .bind(task_id.as_str())
        .bind(i64::from(n))
        .fetch_all(&self.pool)
        .await?;
        let mut v: Vec<u32> = rows.into_iter().map(|n| n as u32).collect();
        v.sort_unstable();
        Ok(v)
    }

    /// Record the worktree's HEAD when turn `n` was snapshotted.
    pub async fn set_turn_head(&self, task_id: &TaskId, n: u32, head: &str) -> Result<()> {
        sqlx::query("UPDATE turns SET head=? WHERE task_id=? AND n=?")
            .bind(head)
            .bind(task_id.as_str())
            .bind(i64::from(n))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn turn_head(&self, task_id: &TaskId, n: u32) -> Result<Option<String>> {
        let h: Option<Option<String>> =
            sqlx::query_scalar("SELECT head FROM turns WHERE task_id=? AND n=?")
                .bind(task_id.as_str())
                .bind(i64::from(n))
                .fetch_optional(&self.pool)
                .await?;
        Ok(h.flatten())
    }

    /// The task's `rewind` transcript entries, ascending.
    pub async fn list_rewinds(&self, task_id: &TaskId) -> Result<Vec<TranscriptEntry>> {
        let rows = sqlx::query(
            "SELECT * FROM transcript WHERE task_id=? AND json_extract(kind,'$.type')='rewind'
             ORDER BY seq",
        )
        .bind(task_id.as_str())
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(crate::transcript::entry_from_row).collect()
    }

    /// Append an entry with a given timestamp (copying history into a forked task).
    pub async fn append_transcript_at(
        &self,
        task_id: &TaskId,
        session_id: Option<&SessionId>,
        at: &Timestamp,
        kind: &TranscriptKind,
    ) -> Result<u64> {
        let row = sqlx::query(
            "INSERT INTO transcript (task_id, seq, session_id, ts, kind)
             SELECT ?1, COALESCE(MAX(seq),0)+1, ?2, ?3, ?4 FROM transcript WHERE task_id=?1
             RETURNING seq",
        )
        .bind(task_id.as_str())
        .bind(session_id.map(|s| s.as_str().to_string()))
        .bind(ts(at))
        .bind(json_str(kind)?)
        .fetch_one(&self.pool)
        .await?;
        Ok(row.try_get::<i64, _>("seq")? as u64)
    }
}
