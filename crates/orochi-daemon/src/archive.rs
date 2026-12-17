//! Archive (reversible; finishes the task if needed and hides it) and delete (irreversible cleanup of done tasks).
//!
//! Deleting never reaches outward: the local branch is only removed when everything on it is
//! already contained in the remote-tracking refs from the last fetch (pushed) or in
//! `origin/<default>` (merged); nothing is fetched or pushed.

use crate::branch_cleanup::BranchChoice;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use orochi_core::event::TaskView;
use orochi_core::report::{ReportKind, ReportStatus};
use orochi_core::{
    now, BranchAction, BranchOutcome, Event, RepoId, Task, TaskDeleteSummary, TaskId,
};
use orochi_git::BranchDisposition;
use orochi_store::{ArchivedFilter, TaskFilter, TaskPatch};
use serde_json::json;
use std::sync::Arc;

impl AppState {
    /// Archive a task: finish it first if it is not done yet (stop the agent, release the slot;
    /// 409 on unsaved work unless `force`), then hide it and clean up its local branch: a
    /// merged branch is deleted; an unmerged one is `409 branch_unmerged` (nothing changes)
    /// unless `branch` says to delete or keep it. Its terminal is closed; while anything but
    /// the shell runs on it, `409 terminal_busy` (nothing changes) unless `kill_terminal`.
    pub async fn archive_task(
        self: &Arc<Self>,
        id: &TaskId,
        force: bool,
        branch: BranchChoice,
        kill_terminal: bool,
    ) -> ApiResult<TaskView> {
        let task = self.store.get_task(id).await?;
        if branch == BranchChoice::Ask {
            self.check_branches_merged(&[&task]).await?;
        }
        self.check_terminals(&[&task], kill_terminal).await?;
        if task.done_at.is_none() {
            self.finish_task(id, force).await?;
        }
        self.close_terminal(id).await;
        if task.archived_at.is_none() {
            self.store
                .update_task(
                    id,
                    &TaskPatch {
                        archived_at: Some(Some(now())),
                        ..Default::default()
                    },
                )
                .await?;
            let outcome = self.clean_up_task_branch(&task, branch).await;
            if outcome.action == BranchAction::Deleted {
                self.system_note(
                    id,
                    None,
                    orochi_core::transcript::SystemLevel::Info,
                    format!("archived; {}", outcome.describe()),
                )
                .await;
            }
            self.audit(
                "task_archived",
                Some(id.as_str()),
                json!({"title": task.title, "branch": outcome}),
            )
            .await;
            self.publish(Event::InboxChanged);
        }
        self.close_ssh_agent(id);
        self.close_jobserver(id);
        let view = self.store.get_task_view(id).await?;
        self.publish(Event::TaskUpdated { task: view.clone() });
        Ok(view)
    }

    /// `409 open_follow_ups` naming each of `tasks` (not yet archived) whose report has follow-ups
    /// still open, unless `allow`. A follow-up shared with a parent that stays (not in `tasks`, not
    /// archived) is not counted: its linked row there still shows it.
    pub(crate) async fn check_follow_ups(&self, tasks: &[&Task], allow: bool) -> ApiResult<()> {
        if allow {
            return Ok(());
        }
        let mut open = Vec::new();
        for t in tasks.iter().filter(|t| t.archived_at.is_none()) {
            let mut titles = Vec::new();
            for it in self.store.list_report(&t.id).await? {
                if it.kind != ReportKind::FollowUp
                    || it.status != ReportStatus::Open
                    || it.source.is_some()
                {
                    continue;
                }
                let mut kept_up = false;
                for l in self.store.linked_report_items(&it.id).await? {
                    if tasks.iter().any(|o| o.id == l.task_id) {
                        continue;
                    }
                    if let Ok(p) = self.store.get_task(&l.task_id).await {
                        if p.archived_at.is_none() {
                            kept_up = true;
                            break;
                        }
                    }
                }
                if !kept_up {
                    titles.push(format!("{:?}", it.title));
                }
            }
            if !titles.is_empty() {
                open.push(format!("{:?}: {}", t.title, titles.join(", ")));
            }
        }
        if open.is_empty() {
            Ok(())
        } else {
            Err(ApiError::OpenFollowUps(format!(
                "open follow-ups in {}",
                open.join("; ")
            )))
        }
    }

    /// Bring a task back: clears `archived_at` and `done_at`. It has no slot and no live
    /// session; the next message re-leases a worktree on its branch and starts the agent again.
    pub async fn unarchive_task(self: &Arc<Self>, id: &TaskId) -> ApiResult<TaskView> {
        let task = self.store.get_task(id).await?;
        if task.archived_at.is_some() {
            // A task that had a branch gets a fresh, idle session now: the next message sees it
            // has no Claude session id yet and sets the worktree up before starting the agent.
            if task.done_at.is_some() && task.branch.is_some() {
                let harness = self.harness_name_for(&task).await;
                let session = self.store.create_session(id, &harness).await?;
                self.system_note(
                    id,
                    Some(&session.id),
                    orochi_core::transcript::SystemLevel::Info,
                    format!(
                        "unarchived; a worktree on branch {} is set up when you send a message",
                        task.branch.as_deref().unwrap_or_default()
                    ),
                )
                .await;
            }
            self.store
                .update_task(
                    id,
                    &TaskPatch {
                        archived_at: Some(None),
                        done_at: Some(None),
                        ..Default::default()
                    },
                )
                .await?;
            self.audit(
                "task_unarchived",
                Some(id.as_str()),
                json!({"title": task.title}),
            )
            .await;
            self.publish(Event::InboxChanged);
        }
        let view = self.store.get_task_view(id).await?;
        self.publish(Event::TaskUpdated { task: view.clone() });
        Ok(view)
    }

    /// Archive every done, not yet archived task (optionally of one repo); `done_before`
    /// restricts to tasks done at or before that time (retention). Tasks with open follow-ups
    /// are left alone. Returns the archived ids.
    pub async fn archive_done_tasks(
        self: &Arc<Self>,
        repo_id: Option<&RepoId>,
        done_before: Option<orochi_core::Timestamp>,
    ) -> ApiResult<Vec<TaskId>> {
        if let Some(r) = repo_id {
            self.store.get_repo(r).await?;
        }
        let tasks = self
            .store
            .list_tasks(&TaskFilter {
                include_done: true,
                repo_id: repo_id.cloned(),
                ..Default::default()
            })
            .await?;
        let mut out = Vec::new();
        for t in tasks {
            let Some(done) = t.done_at else { continue };
            if done_before.is_some_and(|c| done > c) {
                continue;
            }
            // Open follow-ups wait for the user: archiving would bury them.
            if self.check_follow_ups(&[&t], false).await.is_err() {
                continue;
            }
            // A done task has no terminal (finishing closed it), so nothing is killed here.
            self.archive_task(&t.id, false, BranchChoice::Keep, false)
                .await?;
            out.push(t.id);
        }
        Ok(out)
    }

    /// Hourly: archive tasks done longer ago than `archive_done_after_days` (0 = off).
    pub async fn auto_archive_done(self: &Arc<Self>) -> usize {
        let days = self.config().archive_done_after_days;
        if days == 0 {
            return 0;
        }
        let cutoff = now() - chrono::Duration::days(i64::from(days));
        match self.archive_done_tasks(None, Some(cutoff)).await {
            Ok(ids) => ids.len(),
            Err(e) => {
                tracing::warn!(error = %e, "auto-archive failed");
                0
            }
        }
    }

    async fn branch_outcome(&self, task: &Task) -> ApiResult<(BranchOutcome, bool)> {
        let Some(branch) = task.branch.clone() else {
            return Ok((BranchOutcome::default(), false));
        };
        let repo = self.store.get_repo(&task.repo_id).await?;
        let kept = |reason: String| BranchOutcome {
            name: Some(branch.clone()),
            action: BranchAction::Kept,
            reason: Some(reason),
        };
        // A PR's head branch can be shared with other tasks.
        let others = self
            .store
            .list_tasks(&TaskFilter {
                archived: ArchivedFilter::All,
                ..Default::default()
            })
            .await?;
        if let Some(o) = others
            .iter()
            .find(|o| o.id != task.id && o.repo_id == task.repo_id && o.branch == task.branch)
        {
            return Ok((kept(format!("also used by task \"{}\"", o.title)), false));
        }
        Ok(
            match orochi_git::assess_branch(&repo.bare_path, &branch, &repo.default_branch).await {
                Ok(BranchDisposition::Missing) => (
                    BranchOutcome {
                        name: Some(branch),
                        action: BranchAction::None,
                        reason: Some("already gone".into()),
                    },
                    false,
                ),
                Ok(BranchDisposition::Deletable { reason }) => (
                    BranchOutcome {
                        name: Some(branch),
                        action: BranchAction::Deleted,
                        reason: Some(reason),
                    },
                    true,
                ),
                Ok(BranchDisposition::Keep { reason }) => (kept(reason), false),
                Err(e) => (kept(format!("could not inspect it: {e}")), false),
            },
        )
    }

    /// Delete a done (or archived) task and everything it owns. With `dry_run` only report
    /// what would happen. See [`TaskDeleteSummary`].
    pub async fn delete_task(
        self: &Arc<Self>,
        id: &TaskId,
        dry_run: bool,
    ) -> ApiResult<TaskDeleteSummary> {
        let task = self.store.get_task(id).await?;
        if task.done_at.is_none() {
            return Err(ApiError::Conflict(format!(
                "task {id} is not done; archive it first, then delete it"
            )));
        }
        let counts = self.store.count_task_rows(id).await?;
        let repo = self.store.get_repo(&task.repo_id).await?;
        let snaps = orochi_git::list_snapshots(&repo.bare_path, id.as_str()).await?;
        let (mut branch, deletable) = self.branch_outcome(&task).await?;
        let mut summary = TaskDeleteSummary {
            task_id: id.clone(),
            title: task.title.clone(),
            dry_run,
            sessions: counts.sessions,
            turns: counts.turns,
            transcript_entries: counts.transcript_entries,
            comments: counts.comments,
            permissions: counts.permissions,
            snapshot_refs: snaps.len() as u32,
            branch: branch.clone(),
            audit_kept: true,
        };
        if dry_run {
            return Ok(summary);
        }
        // Git first: if it fails the task still exists and the delete can be retried.
        orochi_git::prune_snapshots(&repo.bare_path, id.as_str()).await?;
        if deletable {
            if let Some(name) = branch.name.clone() {
                if let Err(e) = orochi_git::delete_branch(&repo.bare_path, &name).await {
                    branch = BranchOutcome {
                        name: Some(name),
                        action: BranchAction::Kept,
                        reason: Some(format!("could not delete it: {e}")),
                    };
                }
            }
        }
        summary.branch = branch;
        self.store.delete_task_rows(id).await?;
        self.delete_task_attachments(id).await;
        self.close_ssh_agent(id);
        self.close_jobserver(id);
        self.audit(
            "task_deleted",
            Some(id.as_str()),
            json!({"title": task.title, "repo_id": task.repo_id, "summary": summary}),
        )
        .await;
        self.publish(Event::TaskRemoved {
            task_id: id.clone(),
        });
        self.publish(Event::InboxChanged);
        Ok(summary)
    }
}
