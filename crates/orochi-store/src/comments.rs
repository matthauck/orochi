use crate::util::*;
use crate::{Result, Store, StoreError};
use orochi_core::{Comment, CommentAnchor, CommentId, CommentStatus, ReportItemId, TaskId};
use sqlx::sqlite::SqliteRow;
use sqlx::Row;

fn comment_from_row(r: &SqliteRow) -> Result<Comment> {
    let opt_u32 =
        |k: &str| -> Result<Option<u32>> { Ok(r.try_get::<Option<i64>, _>(k)?.map(|n| n as u32)) };
    Ok(Comment {
        id: CommentId(r.try_get("id")?),
        task_id: TaskId(r.try_get("task_id")?),
        anchor: CommentAnchor {
            snapshot: r.try_get("snapshot")?,
            turn: opt_u32("turn")?,
            path: r.try_get("path")?,
            start_line: r.try_get::<i64, _>("start_line")? as u32,
            end_line: r.try_get::<i64, _>("end_line")? as u32,
            side: parse_enum(&r.try_get::<String, _>("side")?)?,
        },
        quote: parse_json(&r.try_get::<String, _>("quote")?)?,
        body: r.try_get("body")?,
        status: parse_enum(&r.try_get::<String, _>("status")?)?,
        reply_to: r.try_get::<Option<String>, _>("reply_to")?.map(CommentId),
        author: parse_enum(&r.try_get::<String, _>("author")?)?,
        created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
        sent_at: parse_ts_opt(r.try_get("sent_at")?)?,
        sent_in_turn: opt_u32("sent_in_turn")?,
        outdated: r.try_get::<i64, _>("outdated")? != 0,
        lines_changed_since_sent: r.try_get::<i64, _>("lines_changed_since_sent")? != 0,
        current_start_line: opt_u32("current_start_line")?,
        current_end_line: opt_u32("current_end_line")?,
        report_item: r
            .try_get::<Option<String>, _>("report_item")?
            .map(ReportItemId),
        reactions: parse_json(&r.try_get::<String, _>("reactions")?)?,
    })
}

impl Store {
    pub async fn insert_comment(&self, c: &Comment) -> Result<()> {
        sqlx::query(
            "INSERT INTO comments
             (id,task_id,snapshot,turn,path,start_line,end_line,side,quote,body,status,reply_to,author,
              created_at,sent_at,sent_in_turn,outdated,lines_changed_since_sent,
              current_start_line,current_end_line,report_item,reactions)
             VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        )
        .bind(c.id.as_str())
        .bind(c.task_id.as_str())
        .bind(&c.anchor.snapshot)
        .bind(c.anchor.turn.map(i64::from))
        .bind(&c.anchor.path)
        .bind(i64::from(c.anchor.start_line))
        .bind(i64::from(c.anchor.end_line))
        .bind(enum_str(&c.anchor.side))
        .bind(json_str(&c.quote)?)
        .bind(&c.body)
        .bind(enum_str(&c.status))
        .bind(c.reply_to.as_ref().map(|r| r.as_str().to_string()))
        .bind(enum_str(&c.author))
        .bind(ts(&c.created_at))
        .bind(ts_opt(&c.sent_at))
        .bind(c.sent_in_turn.map(i64::from))
        .bind(c.outdated)
        .bind(c.lines_changed_since_sent)
        .bind(c.current_start_line.map(i64::from))
        .bind(c.current_end_line.map(i64::from))
        .bind(c.report_item.as_ref().map(|r| r.as_str().to_string()))
        .bind(json_str(&c.reactions)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Comment of this task. `NotFound` when it does not exist or belongs to another task.
    pub async fn get_comment(&self, task_id: &TaskId, id: &CommentId) -> Result<Comment> {
        let row = sqlx::query("SELECT * FROM comments WHERE id=? AND task_id=?")
            .bind(id.as_str())
            .bind(task_id.as_str())
            .fetch_optional(&self.pool)
            .await?;
        match row {
            Some(r) => comment_from_row(&r),
            None => Err(StoreError::NotFound(format!("comment {id}"))),
        }
    }

    /// Ascending by `created_at` (then id).
    pub async fn list_comments(
        &self,
        task_id: &TaskId,
        status: Option<CommentStatus>,
    ) -> Result<Vec<Comment>> {
        let rows =
            match status {
                Some(s) => sqlx::query(
                    "SELECT * FROM comments WHERE task_id=? AND status=? ORDER BY created_at, id",
                )
                .bind(task_id.as_str())
                .bind(enum_str(&s))
                .fetch_all(&self.pool)
                .await?,
                None => {
                    sqlx::query("SELECT * FROM comments WHERE task_id=? ORDER BY created_at, id")
                        .bind(task_id.as_str())
                        .fetch_all(&self.pool)
                        .await?
                }
            };
        rows.iter().map(comment_from_row).collect()
    }

    /// Write the mutable fields (body, status, sent_*, computed fields, reactions) of an existing comment.
    pub async fn save_comment(&self, c: &Comment) -> Result<()> {
        let res = sqlx::query(
            "UPDATE comments SET body=?, status=?, sent_at=?, sent_in_turn=?, outdated=?,
             lines_changed_since_sent=?, current_start_line=?, current_end_line=?, reactions=?
             WHERE id=? AND task_id=?",
        )
        .bind(&c.body)
        .bind(enum_str(&c.status))
        .bind(ts_opt(&c.sent_at))
        .bind(c.sent_in_turn.map(i64::from))
        .bind(c.outdated)
        .bind(c.lines_changed_since_sent)
        .bind(c.current_start_line.map(i64::from))
        .bind(c.current_end_line.map(i64::from))
        .bind(json_str(&c.reactions)?)
        .bind(c.id.as_str())
        .bind(c.task_id.as_str())
        .execute(&self.pool)
        .await?;
        if res.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("comment {}", c.id)));
        }
        Ok(())
    }

    pub async fn delete_comment(&self, task_id: &TaskId, id: &CommentId) -> Result<()> {
        let res = sqlx::query("DELETE FROM comments WHERE id=? AND task_id=?")
            .bind(id.as_str())
            .bind(task_id.as_str())
            .execute(&self.pool)
            .await?;
        if res.rows_affected() == 0 {
            return Err(StoreError::NotFound(format!("comment {id}")));
        }
        Ok(())
    }
}
