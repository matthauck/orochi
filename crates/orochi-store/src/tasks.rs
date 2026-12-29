use crate::util::*;
use crate::{Result, Store, StoreError};
use orochi_core::event::{TaskUsage, TaskView};
use orochi_core::{
    now, AgentState, AgentStatus, PrFacts, PrState, RepoId, ReviewDecision, Shipped, SlotId,
    StatusInputs, Task, TaskId, TaskKind, TaskPr, TaskStatus, Timestamp, Turn, Usage,
};
use sqlx::sqlite::SqliteRow;
use sqlx::{AssertSqlSafe, Row};

/// Fields for a new task.
#[derive(Debug, Clone)]
pub struct NewTask {
    pub title: String,
    pub repo_id: RepoId,
    pub kind: TaskKind,
    pub slot_id: Option<SlotId>,
    pub branch: Option<String>,
    pub base_commit: Option<String>,
    pub pr_number: Option<u64>,
    pub harness: Option<String>,
    pub permission_mode: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Record the task as untrusted from the start (see [`TaskTrust::untrusted`]).
    pub untrusted: bool,
}

impl NewTask {
    pub fn new(repo_id: RepoId, title: impl Into<String>, kind: TaskKind) -> Self {
        Self {
            title: title.into(),
            repo_id,
            kind,
            slot_id: None,
            branch: None,
            base_commit: None,
            pr_number: None,
            harness: None,
            permission_mode: None,
            model: None,
            effort: None,
            untrusted: false,
        }
    }
}

/// See [`Store::task_trust`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TaskTrust {
    /// The PR whose head the checkout was made from.
    pub checkout_pr: Option<u64>,
    /// Known to hold code from someone else's fork, or started by a task that was untrusted.
    pub untrusted: bool,
}

/// Partial update. Outer `None` = leave unchanged; `Some(None)` = set NULL.
#[derive(Debug, Clone, Default)]
pub struct TaskPatch {
    pub title: Option<String>,
    pub slot_id: Option<Option<SlotId>>,
    pub branch: Option<Option<String>>,
    pub base_commit: Option<Option<String>>,
    pub base_branch: Option<Option<String>>,
    /// The task this one is grouped under (`Some(None)` = top level).
    pub parent_id: Option<Option<TaskId>>,
    pub pr: Option<Option<TaskPr>>,
    pub done_at: Option<Option<Timestamp>>,
    pub archived_at: Option<Option<Timestamp>>,
    /// "Last seen" snapshot turn number.
    pub seen_turn: Option<Option<u32>>,
    pub snoozed_until: Option<Option<Timestamp>>,
    pub snooze_until_activity: Option<bool>,
    pub permission_mode: Option<Option<String>>,
    pub model: Option<Option<String>>,
    pub effort: Option<Option<String>>,
    /// Per-task `auto_resume_on_limit` override (`Some(None)` = back to the default).
    pub auto_resume: Option<Option<bool>>,
}

impl Store {
    /// Persist (or clear, with `None`) the task's pending usage-limit auto-resume check, so a
    /// daemon restart can schedule it again. The in-memory copy ([`Store::set_limit_resume`])
    /// is what views serve.
    pub async fn save_limit_resume(&self, id: &TaskId, at: Option<Timestamp>) -> Result<()> {
        sqlx::query("UPDATE tasks SET limit_resume_at = ?1 WHERE id = ?2")
            .bind(ts_opt(&at))
            .bind(id.as_str())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The persisted pending auto-resumes of tasks that are neither done nor archived.
    pub async fn saved_limit_resumes(&self) -> Result<Vec<(TaskId, Timestamp)>> {
        let rows = sqlx::query(
            "SELECT id, limit_resume_at FROM tasks
             WHERE limit_resume_at IS NOT NULL AND done_at IS NULL AND archived_at IS NULL",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| {
                let at: String = r.try_get("limit_resume_at")?;
                Ok((TaskId(r.try_get("id")?), parse_ts(&at)?))
            })
            .collect()
    }

    /// Set (or clear, with `None`) the agent's end-of-turn status (and with it the recorded
    /// [`Shipped`]). Returns whether it changed.
    pub async fn set_agent_status(
        &self,
        id: &TaskId,
        status: Option<(orochi_core::AgentStatus, Option<&str>)>,
    ) -> Result<bool> {
        let (st, reason) = match status {
            Some((s, r)) => (Some(s.as_str()), r),
            None => (None, None),
        };
        let n = sqlx::query(
            "UPDATE tasks SET agent_status = ?1, agent_status_reason = ?2, ship_state = NULL
             WHERE id = ?3 AND (agent_status IS NOT ?1 OR agent_status_reason IS NOT ?2
                                OR ship_state IS NOT NULL)",
        )
        .bind(st)
        .bind(reason)
        .bind(id.as_str())
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(n > 0)
    }

    /// Record where a `done` work task's commits stand (`None` clears it): an input of
    /// [`TaskStatus::derive`]. Always cleared by [`Store::set_agent_status`], so call this after it.
    pub async fn set_shipped(&self, id: &TaskId, ship: Option<Shipped>) -> Result<bool> {
        let n =
            sqlx::query("UPDATE tasks SET ship_state = ?1 WHERE id = ?2 AND ship_state IS NOT ?1")
                .bind(ship.map(|s| s.as_str()))
                .bind(id.as_str())
                .execute(&self.pool)
                .await?
                .rows_affected();
        Ok(n > 0)
    }

    /// Clear an "until activity" snooze (the agent did something). Returns true if one was cleared.
    pub async fn wake_task_snooze(&self, id: &TaskId) -> Result<bool> {
        let n = sqlx::query(
            "UPDATE tasks SET snooze_until_activity = 0, snoozed_until = NULL
             WHERE id = ? AND snooze_until_activity = 1",
        )
        .bind(id.as_str())
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(n > 0)
    }
}

/// Which archived state a task listing includes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ArchivedFilter {
    /// Hide archived tasks (default).
    #[default]
    Exclude,
    /// Only archived tasks (they are done, so `include_done` is irrelevant).
    Only,
    /// Archived and not archived; implies `include_done`.
    All,
}

/// Filter for `list_task_views` (mirrors `GET /api/tasks`).
#[derive(Debug, Clone, Default)]
pub struct TaskFilter {
    pub include_done: bool,
    pub archived: ArchivedFilter,
    pub repo_id: Option<RepoId>,
    pub turn: Option<Turn>,
}

pub(crate) fn task_from_row(r: &SqliteRow) -> Result<Task> {
    Ok(Task {
        id: TaskId(r.try_get("id")?),
        title: r.try_get("title")?,
        repo_id: RepoId(r.try_get("repo_id")?),
        slot_id: r.try_get::<Option<String>, _>("slot_id")?.map(SlotId),
        branch: r.try_get("branch")?,
        kind: parse_enum(&r.try_get::<String, _>("kind")?)?,
        base_commit: r.try_get("base_commit")?,
        base_branch: r.try_get("base_branch")?,
        parent_id: r.try_get::<Option<String>, _>("parent_id")?.map(TaskId),
        pr_number: r.try_get::<Option<i64>, _>("pr_number")?.map(|n| n as u64),
        pr_repo: r.try_get("pr_repo")?,
        harness: r.try_get("harness")?,
        permission_mode: r.try_get("permission_mode")?,
        model: r.try_get("model")?,
        effort: r.try_get("effort")?,
        auto_resume: r.try_get::<Option<i64>, _>("auto_resume")?.map(|v| v != 0),
        created_at: parse_ts(&r.try_get::<String, _>("created_at")?)?,
        updated_at: parse_ts(&r.try_get::<String, _>("updated_at")?)?,
        done_at: parse_ts_opt(r.try_get("done_at")?)?,
        archived_at: parse_ts_opt(r.try_get("archived_at")?)?,
        seen_turn: r.try_get::<Option<i64>, _>("seen_turn")?.map(|n| n as u32),
    })
}

/// A task view plus fields only the store needs (snooze, oldest pending perm).
pub(crate) struct ViewRow {
    pub view: TaskView,
    pub snoozed_until: Option<Timestamp>,
    pub snooze_until_activity: bool,
}

const VIEW_SQL: &str = "
SELECT t.*, r.name AS repo_name, s.name AS slot_name,
  (SELECT x.state FROM sessions x WHERE x.task_id=t.id ORDER BY x.started_at DESC, x.id DESC LIMIT 1) AS agent_state,
  (SELECT x.harness FROM sessions x WHERE x.task_id=t.id ORDER BY x.started_at DESC, x.id DESC LIMIT 1) AS session_harness,
  (SELECT x.state_changed_at FROM sessions x WHERE x.task_id=t.id ORDER BY x.started_at DESC, x.id DESC LIMIT 1) AS state_changed_at,
  (SELECT COUNT(*) FROM permissions p WHERE p.task_id=t.id AND p.decision IS NULL) AS pending,
  (SELECT MIN(p.requested_at) FROM permissions p WHERE p.task_id=t.id AND p.decision IS NULL) AS oldest_pending,
  (SELECT COUNT(*) FROM turns u WHERE u.task_id=t.id) AS turn_count,
  (SELECT COALESCE(SUM(x.input_tokens),0) FROM sessions x WHERE x.task_id=t.id) AS u_input,
  (SELECT COALESCE(SUM(x.output_tokens),0) FROM sessions x WHERE x.task_id=t.id) AS u_output,
  (SELECT COALESCE(SUM(x.cache_read_tokens),0) FROM sessions x WHERE x.task_id=t.id) AS u_cache_read,
  (SELECT COALESCE(SUM(x.cache_creation_tokens),0) FROM sessions x WHERE x.task_id=t.id) AS u_cache_creation,
  (SELECT CAST(COALESCE(SUM(x.cost_usd),0) AS REAL) FROM sessions x WHERE x.task_id=t.id) AS u_cost,
  (SELECT x.context_tokens FROM sessions x WHERE x.task_id=t.id ORDER BY x.started_at DESC, x.id DESC LIMIT 1) AS ctx_tokens,
  COALESCE(
    (SELECT x.context_window FROM sessions x WHERE x.task_id=t.id ORDER BY x.started_at DESC, x.id DESC LIMIT 1),
    (SELECT x.context_window FROM sessions x WHERE x.task_id=t.id AND x.context_window IS NOT NULL ORDER BY x.started_at DESC, x.id DESC LIMIT 1)
  ) AS ctx_window,
  -- CROSS JOIN keeps sessions outer: walk `sessions_window` newest first, stop at the first match.
  (SELECT x.context_window FROM sessions x CROSS JOIN tasks y ON y.id = x.task_id
     WHERE t.model IS NOT NULL AND y.model = t.model AND x.context_window IS NOT NULL
     ORDER BY x.started_at DESC, x.id DESC LIMIT 1) AS ctx_window_model,
  (SELECT p.review_state FROM prs p
     WHERE t.pr_number IS NOT NULL AND p.number = t.pr_number AND p.state = 'open'
       AND (r.forge_id IS NULL OR p.forge = r.forge_id) AND (p.owner || '/' || p.repo) = COALESCE(t.pr_repo, r.full_name) COLLATE NOCASE
     LIMIT 1) AS pr_review,
  (SELECT json_extract(p.detail, '$.mergeable') FROM prs p
     WHERE t.pr_number IS NOT NULL AND p.number = t.pr_number AND p.state = 'open'
       AND (r.forge_id IS NULL OR p.forge = r.forge_id) AND (p.owner || '/' || p.repo) = COALESCE(t.pr_repo, r.full_name) COLLATE NOCASE
     LIMIT 1) AS pr_mergeable,
  (SELECT json_extract(p.detail, '$.mergeable_state') FROM prs p
     WHERE t.pr_number IS NOT NULL AND p.number = t.pr_number AND p.state = 'open'
       AND (r.forge_id IS NULL OR p.forge = r.forge_id) AND (p.owner || '/' || p.repo) = COALESCE(t.pr_repo, r.full_name) COLLATE NOCASE
     LIMIT 1) AS pr_mergeable_state,
  (SELECT p.state FROM prs p
     WHERE t.pr_number IS NOT NULL AND p.number = t.pr_number
       AND (r.forge_id IS NULL OR p.forge = r.forge_id) AND (p.owner || '/' || p.repo) = COALESCE(t.pr_repo, r.full_name) COLLATE NOCASE
     LIMIT 1) AS pr_state,
  (SELECT p.ci_state FROM prs p
     WHERE t.pr_number IS NOT NULL AND p.number = t.pr_number AND p.state = 'open'
       AND (r.forge_id IS NULL OR p.forge = r.forge_id) AND (p.owner || '/' || p.repo) = COALESCE(t.pr_repo, r.full_name) COLLATE NOCASE
     LIMIT 1) AS pr_ci,
  (SELECT json_extract(p.detail, '$.merge_queued') FROM prs p
     WHERE t.pr_number IS NOT NULL AND p.number = t.pr_number AND p.state = 'open'
       AND (r.forge_id IS NULL OR p.forge = r.forge_id) AND (p.owner || '/' || p.repo) = COALESCE(t.pr_repo, r.full_name) COLLATE NOCASE
     LIMIT 1) AS pr_queued,
  -- Did I submit a review of the linked PR's head commit: approve, request changes, or comment
  -- (an agent posting the review for me usually comments)? Drafts and dismissals are not verdicts.
  (SELECT COUNT(*) > 0 FROM prs p
     JOIN forge_state f ON f.forge = p.forge, json_each(p.detail, '$.reviews') j
     WHERE t.pr_number IS NOT NULL AND p.number = t.pr_number
       AND (r.forge_id IS NULL OR p.forge = r.forge_id) AND (p.owner || '/' || p.repo) = COALESCE(t.pr_repo, r.full_name) COLLATE NOCASE
       AND f.me IS NOT NULL AND lower(json_extract(j.value, '$.author')) = lower(f.me)
       AND json_extract(j.value, '$.state') IN ('approved', 'changes_requested', 'commented')
       AND json_extract(j.value, '$.commit_id') = json_extract(p.detail, '$.head_sha')) AS pr_reviewed_head,
  (SELECT p.my_role FROM prs p
     WHERE t.pr_number IS NOT NULL AND p.number = t.pr_number
       AND (r.forge_id IS NULL OR p.forge = r.forge_id) AND (p.owner || '/' || p.repo) = COALESCE(t.pr_repo, r.full_name) COLLATE NOCASE
     LIMIT 1) AS pr_my_role
FROM tasks t
LEFT JOIN repos r ON r.id = t.repo_id
LEFT JOIN slots s ON s.id = t.slot_id";

/// The linked PR's facts from the view row, when the mirror has the PR.
fn pr_facts(r: &SqliteRow) -> Result<Option<PrFacts>> {
    let Some(state) = r.try_get::<Option<String>, _>("pr_state")? else {
        return Ok(None);
    };
    let review = match r.try_get::<Option<String>, _>("pr_review")?.as_deref() {
        Some("approved") => ReviewDecision::Approved,
        Some("changes_requested") => ReviewDecision::ChangesRequested,
        _ => ReviewDecision::None,
    };
    Ok(Some(PrFacts {
        state: match state.as_str() {
            "merged" => PrState::Merged,
            "closed" => PrState::Closed,
            _ => PrState::Open,
        },
        conflicts: orochi_core::pr::pr_has_conflicts(
            r.try_get::<Option<i64>, _>("pr_mergeable")?.map(|v| v != 0),
            r.try_get::<Option<String>, _>("pr_mergeable_state")?
                .as_deref(),
        ),
        ci_failed: r.try_get::<Option<String>, _>("pr_ci")?.as_deref() == Some("failure"),
        ci_passed: r.try_get::<Option<String>, _>("pr_ci")?.as_deref() == Some("success"),
        queued: r.try_get::<Option<i64>, _>("pr_queued")?.unwrap_or(0) != 0,
        review,
        mine: r.try_get::<Option<String>, _>("pr_my_role")?.as_deref() == Some("author"),
        i_reviewed_head: r
            .try_get::<Option<i64>, _>("pr_reviewed_head")?
            .unwrap_or(0)
            != 0,
    }))
}

fn view_from_row(
    r: &SqliteRow,
    cfg: Option<&orochi_core::Config>,
    starting: Option<orochi_core::StartPhase>,
    waiting_on: Option<String>,
) -> Result<ViewRow> {
    let task = task_from_row(r)?;
    let agent_state: Option<AgentState> = r
        .try_get::<Option<String>, _>("agent_state")?
        .map(|s| parse_enum(&s))
        .transpose()?;
    let pending = r.try_get::<i64, _>("pending")? as u32;
    let agent_status = r
        .try_get::<Option<String>, _>("agent_status")?
        .and_then(|s| AgentStatus::parse(&s));
    let status = TaskStatus::derive(&StatusInputs {
        kind: task.kind,
        archived: task.archived_at.is_some(),
        done: task.done_at.is_some(),
        starting: starting.is_some(),
        pending_permissions: pending,
        agent_state,
        waiting_on_ci: waiting_on.as_deref() == Some("ci"),
        verdict: agent_status,
        shipped: r
            .try_get::<Option<String>, _>("ship_state")?
            .and_then(|s| Shipped::parse(&s)),
        has_pr: task.pr_number.is_some(),
        pr: pr_facts(r)?,
    });
    let turn = status.turn();
    let waiting_since = if turn == Turn::Me {
        let oldest = parse_ts_opt(r.try_get("oldest_pending")?)?;
        let changed = parse_ts_opt(r.try_get("state_changed_at")?)?;
        Some(oldest.or(changed).unwrap_or(task.updated_at))
    } else {
        None
    };
    let snoozed_until = parse_ts_opt(r.try_get("snoozed_until")?)?;
    let snooze_until_activity = r.try_get::<i64, _>("snooze_until_activity")? != 0;
    Ok(ViewRow {
        snoozed_until,
        snooze_until_activity,
        view: TaskView {
            snoozed_until,
            snooze_until_activity,
            turn,
            status,
            agent_state,
            agent_status,
            agent_status_reason: r.try_get("agent_status_reason")?,
            pending_permissions: pending,
            turn_count: r.try_get::<i64, _>("turn_count")? as u32,
            repo_name: r.try_get("repo_name")?,
            slot_name: r.try_get("slot_name")?,
            waiting_since,
            effective: cfg.map(|c| {
                c.effective_settings(
                    task.kind,
                    task.permission_mode.as_deref(),
                    task.model.as_deref(),
                    task.effort.as_deref(),
                )
            }),
            harness: r.try_get("session_harness")?,
            capabilities: None,
            activity: Default::default(),
            starting,
            waiting_on,
            limit_resume_at: None,
            auto_resume_on_limit: task
                .auto_resume
                .unwrap_or_else(|| cfg.is_none_or(|c| c.auto_resume_on_limit)),
            usage: TaskUsage::new(
                &Usage {
                    input_tokens: r.try_get::<i64, _>("u_input")? as u64,
                    output_tokens: r.try_get::<i64, _>("u_output")? as u64,
                    cache_read_tokens: r.try_get::<i64, _>("u_cache_read")? as u64,
                    cache_creation_tokens: r.try_get::<i64, _>("u_cache_creation")? as u64,
                    cost_usd: r.try_get::<f64, _>("u_cost")?,
                },
                r.try_get::<Option<i64>, _>("ctx_tokens")?.map(|n| n as u64),
                // Before this session reports its window (end of its first turn): the window
                // the model name implies (`[1m]`), else the last one any task on the same model
                // reported.
                r.try_get::<Option<i64>, _>("ctx_window")?
                    .map(|n| n as u64)
                    .or_else(|| {
                        task.model
                            .as_deref()
                            .and_then(orochi_core::event::window_hint)
                    })
                    .or(r
                        .try_get::<Option<i64>, _>("ctx_window_model")?
                        .map(|n| n as u64)),
            ),
            task,
        },
    })
}

impl Store {
    pub async fn create_task(&self, new: &NewTask) -> Result<Task> {
        let id = TaskId::new();
        let at = ts(&now());
        sqlx::query(
            "INSERT INTO tasks (id,title,repo_id,slot_id,branch,kind,base_commit,pr_number,harness,permission_mode,model,effort,created_at,updated_at,checkout_pr,untrusted)
             VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
        )
        .bind(id.as_str())
        .bind(&new.title)
        .bind(new.repo_id.as_str())
        .bind(new.slot_id.as_ref().map(|s| s.as_str().to_string()))
        .bind(&new.branch)
        .bind(enum_str(&new.kind))
        .bind(&new.base_commit)
        .bind(new.pr_number.map(|n| n as i64))
        .bind(&new.harness)
        .bind(&new.permission_mode)
        .bind(&new.model)
        .bind(&new.effort)
        .bind(&at)
        .bind(&at)
        // A task made for a PR checks out its head; a PR linked later does not set this.
        .bind(new.pr_number.map(|n| n as i64))
        .bind(new.untrusted)
        .execute(&self.pool)
        .await?;
        self.get_task(&id).await
    }

    /// What is recorded about whose code the task's checkout holds.
    pub async fn task_trust(&self, id: &TaskId) -> Result<TaskTrust> {
        let row = sqlx::query("SELECT checkout_pr, untrusted FROM tasks WHERE id = ?")
            .bind(id.as_str())
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound(format!("task {id}")))?;
        Ok(TaskTrust {
            checkout_pr: row
                .try_get::<Option<i64>, _>("checkout_pr")?
                .map(|n| n as u64),
            untrusted: row.try_get::<i64, _>("untrusted")? != 0,
        })
    }

    /// The task whose direction reaches `id` as the user's, if it is also its parent.
    pub async fn task_delegator(&self, id: &TaskId) -> Result<Option<TaskId>> {
        let row = sqlx::query("SELECT delegated_by FROM tasks WHERE id = ?")
            .bind(id.as_str())
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound(format!("task {id}")))?;
        Ok(row
            .try_get::<Option<String>, _>("delegated_by")?
            .map(TaskId))
    }

    /// See [`Self::task_delegator`].
    pub async fn set_task_delegator(&self, id: &TaskId, by: Option<&TaskId>) -> Result<()> {
        sqlx::query("UPDATE tasks SET delegated_by = ?1 WHERE id = ?2")
            .bind(by.map(TaskId::as_str))
            .bind(id.as_str())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Record that the task's checkout was made from the head of PR `number`. The first PR
    /// stays: a later one does not change what was checked out before.
    pub async fn set_checkout_pr(&self, id: &TaskId, number: u64) -> Result<()> {
        sqlx::query("UPDATE tasks SET checkout_pr = COALESCE(checkout_pr, ?1) WHERE id = ?2")
            .bind(number as i64)
            .bind(id.as_str())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Record for good that the task's checkout holds someone else's code.
    pub async fn set_task_untrusted(&self, id: &TaskId) -> Result<()> {
        sqlx::query("UPDATE tasks SET untrusted = 1 WHERE id = ?")
            .bind(id.as_str())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// True once per task: whoever gets it tells the task that it runs untrusted.
    pub async fn claim_untrusted_note(&self, id: &TaskId) -> Result<bool> {
        let r = sqlx::query(
            "UPDATE tasks SET untrusted_noted = 1 WHERE id = ? AND untrusted_noted = 0",
        )
        .bind(id.as_str())
        .execute(&self.pool)
        .await?;
        Ok(r.rows_affected() > 0)
    }

    /// Whether some task of the repo checked out PR `number`.
    pub async fn pr_is_a_checkout(&self, repo_id: &RepoId, number: u64) -> Result<bool> {
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM tasks WHERE repo_id = ?1 AND checkout_pr = ?2",
        )
        .bind(repo_id.as_str())
        .bind(number as i64)
        .fetch_one(&self.pool)
        .await?;
        Ok(n > 0)
    }

    pub async fn get_task(&self, id: &TaskId) -> Result<Task> {
        self.find_task(id)
            .await?
            .ok_or_else(|| StoreError::NotFound(format!("task {id}")))
    }

    pub async fn find_task(&self, id: &TaskId) -> Result<Option<Task>> {
        let row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
            .bind(id.as_str())
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(task_from_row).transpose()
    }

    /// Apply a partial update atomically (single statement) and bump `updated_at`.
    pub async fn update_task(&self, id: &TaskId, p: &TaskPatch) -> Result<Task> {
        let row = sqlx::query(
            "UPDATE tasks SET
               title         = COALESCE(?1, title),
               slot_id       = CASE WHEN ?2  THEN ?3  ELSE slot_id END,
               branch        = CASE WHEN ?4  THEN ?5  ELSE branch END,
               base_commit   = CASE WHEN ?6  THEN ?7  ELSE base_commit END,
               pr_number     = CASE WHEN ?8  THEN ?9  ELSE pr_number END,
               pr_repo       = CASE WHEN ?8  THEN ?33 ELSE pr_repo END,
               done_at       = CASE WHEN ?10 THEN ?11 ELSE done_at END,
               agent_status  = CASE WHEN ?10 AND ?11 IS NOT NULL THEN NULL ELSE agent_status END,
               agent_status_reason = CASE WHEN ?10 AND ?11 IS NOT NULL THEN NULL ELSE agent_status_reason END,
               ship_state    = CASE WHEN ?10 AND ?11 IS NOT NULL THEN NULL ELSE ship_state END,
               archived_at   = CASE WHEN ?25 THEN ?26 ELSE archived_at END,
               seen_turn     = CASE WHEN ?12 THEN ?13 ELSE seen_turn END,
               snoozed_until = CASE WHEN ?14 THEN ?15 ELSE snoozed_until END,
               snooze_until_activity = COALESCE(?16, snooze_until_activity),
               permission_mode = CASE WHEN ?17 THEN ?18 ELSE permission_mode END,
               model         = CASE WHEN ?19 THEN ?20 ELSE model END,
               effort        = CASE WHEN ?21 THEN ?22 ELSE effort END,
               auto_resume   = CASE WHEN ?27 THEN ?28 ELSE auto_resume END,
               base_branch   = CASE WHEN ?29 THEN ?30 ELSE base_branch END,
               parent_id     = CASE WHEN ?31 THEN ?32 ELSE parent_id END,
               updated_at    = ?23
             WHERE id = ?24 RETURNING *",
        )
        .bind(&p.title)
        .bind(p.slot_id.is_some())
        .bind(p.slot_id.clone().flatten().map(|s| s.0))
        .bind(p.branch.is_some())
        .bind(p.branch.clone().flatten())
        .bind(p.base_commit.is_some())
        .bind(p.base_commit.clone().flatten())
        .bind(p.pr.is_some())
        .bind(p.pr.as_ref().and_then(Option::as_ref).map(|l| l.number as i64))
        .bind(p.done_at.is_some())
        .bind(p.done_at.flatten().map(|t| ts(&t)))
        .bind(p.seen_turn.is_some())
        .bind(p.seen_turn.flatten().map(|n| n as i64))
        .bind(p.snoozed_until.is_some())
        .bind(p.snoozed_until.flatten().map(|t| ts(&t)))
        .bind(p.snooze_until_activity)
        .bind(p.permission_mode.is_some())
        .bind(p.permission_mode.clone().flatten())
        .bind(p.model.is_some())
        .bind(p.model.clone().flatten())
        .bind(p.effort.is_some())
        .bind(p.effort.clone().flatten())
        .bind(ts(&now()))
        .bind(id.as_str())
        .bind(p.archived_at.is_some())
        .bind(p.archived_at.flatten().map(|t| ts(&t)))
        .bind(p.auto_resume.is_some())
        .bind(p.auto_resume.flatten().map(i64::from))
        .bind(p.base_branch.is_some())
        .bind(p.base_branch.clone().flatten())
        .bind(p.parent_id.is_some())
        .bind(p.parent_id.clone().flatten().map(|t| t.0))
        .bind(p.pr.clone().flatten().and_then(|l| l.repo))
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref()
            .map(task_from_row)
            .transpose()?
            .ok_or_else(|| StoreError::NotFound(format!("task {id}")))
    }

    /// Every task grouped under `id`, at any depth, parents before their children. Archived
    /// ones too; a cycle (which `set_parent` refuses) cannot loop.
    pub async fn task_descendants(&self, id: &TaskId) -> Result<Vec<Task>> {
        let rows = sqlx::query(
            "WITH RECURSIVE sub(id, depth) AS (
               SELECT id, 1 FROM tasks WHERE parent_id = ?1
               UNION
               SELECT t.id, sub.depth + 1 FROM tasks t JOIN sub ON t.parent_id = sub.id
               WHERE sub.depth < 64
             )
             SELECT tasks.* FROM tasks JOIN (SELECT id, MIN(depth) AS depth FROM sub GROUP BY id) s
               ON tasks.id = s.id
             WHERE tasks.id != ?1
             ORDER BY s.depth, tasks.created_at",
        )
        .bind(id.as_str())
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(task_from_row).collect()
    }

    /// Bump `updated_at` without changing anything else.
    pub async fn touch_task(&self, id: &TaskId) -> Result<()> {
        sqlx::query("UPDATE tasks SET updated_at = ? WHERE id = ?")
            .bind(ts(&now()))
            .bind(id.as_str())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Tasks, newest-updated first. Default hides done tasks.
    pub async fn list_tasks(&self, filter: &TaskFilter) -> Result<Vec<Task>> {
        Ok(self
            .list_task_views(filter)
            .await?
            .into_iter()
            .map(|v| v.task)
            .collect())
    }

    /// Tasks with derived status (`GET /api/tasks`), sorted by `updated_at` desc.
    pub async fn list_task_views(&self, filter: &TaskFilter) -> Result<Vec<TaskView>> {
        Ok(self
            .view_rows(filter)
            .await?
            .into_iter()
            .map(|r| r.view)
            .collect())
    }

    pub async fn get_task_view(&self, id: &TaskId) -> Result<TaskView> {
        let sql = format!("{VIEW_SQL} WHERE t.id = ?");
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(id.as_str())
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref()
            .map(|r| {
                let id = TaskId(r.try_get::<String, _>("id")?);
                let (starting, waiting_on) = (self.starting_phase(&id), self.waiting_on(&id));
                view_from_row(r, self.settings_config().as_deref(), starting, waiting_on)
            })
            .transpose()?
            .map(|mut r| {
                r.view.activity = self.subwork_activity(&r.view.task.id);
                self.fill_capabilities(&mut r.view);
                r.view.limit_resume_at = self.limit_resume(&r.view.task.id).map(|(_, at)| at);
                r.view
            })
            .ok_or_else(|| StoreError::NotFound(format!("task {id}")))
    }

    pub(crate) async fn view_rows(&self, filter: &TaskFilter) -> Result<Vec<ViewRow>> {
        let sql = format!(
            "{VIEW_SQL} WHERE (?1 OR t.done_at IS NULL) AND (?2 IS NULL OR t.repo_id = ?2)
               AND (?3 = 'all' OR (?3 = 'only') = (t.archived_at IS NOT NULL))
             ORDER BY t.updated_at DESC, t.id DESC"
        );
        let (include_done, archived) = match filter.archived {
            ArchivedFilter::Exclude => (filter.include_done, "exclude"),
            ArchivedFilter::Only => (true, "only"),
            ArchivedFilter::All => (true, "all"),
        };
        let rows = sqlx::query(AssertSqlSafe(sql))
            .bind(include_done)
            .bind(filter.repo_id.as_ref().map(|r| r.as_str().to_string()))
            .bind(archived)
            .fetch_all(&self.pool)
            .await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            let id = TaskId(r.try_get::<String, _>("id")?);
            let (starting, waiting_on) = (self.starting_phase(&id), self.waiting_on(&id));
            let mut v = view_from_row(r, self.settings_config().as_deref(), starting, waiting_on)?;
            v.view.activity = self.subwork_activity(&v.view.task.id);
            self.fill_capabilities(&mut v.view);
            v.view.limit_resume_at = self.limit_resume(&v.view.task.id).map(|(_, at)| at);
            if filter.turn.is_none_or(|t| t == v.view.turn) {
                out.push(v);
            }
        }
        Ok(out)
    }
}
