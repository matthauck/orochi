//! Turn snapshots, hook snapshots and the fs watcher feeding `diff_changed`.

use crate::error::ApiResult;
use crate::state::{lock, AppState};
use orochi_core::{now, Event, SessionId, Slot, Task, TaskId, TranscriptKind, TurnRecord, Usage};
use orochi_git::DiffSide;
use std::sync::Arc;
use std::time::Duration;

impl AppState {
    /// Snapshot the slot as the next turn. `only_if_changed` skips (returns `None`) when the
    /// working tree equals the previous snapshot (hook path); the TurnEnd path always records.
    pub(crate) async fn record_snapshot(
        &self,
        task_id: &TaskId,
        session_id: Option<SessionId>,
        usage: Usage,
        summary: Option<String>,
        only_if_changed: bool,
    ) -> ApiResult<Option<TurnRecord>> {
        let lock_arc = self.snapshot_lock(task_id);
        let _g = lock_arc.lock().await;
        let task = self.store.get_task(task_id).await?;
        let slot = self.store.slot_for_task(task_id).await?;
        let (Some(slot), Some(_)) = (slot, task.base_commit.clone()) else {
            // The task is working in the shared main checkout (no worktree yet): nothing to
            // snapshot, but a finished turn is still recorded (without a snapshot ref) so turn
            // counts, summaries and usage keep working. Hooks never create such turns.
            if only_if_changed {
                return Ok(None);
            }
            let n = self.store.next_turn_number(task_id).await?;
            let prompt = self.turn_prompt(task_id).await;
            let rec = TurnRecord {
                n,
                task_id: task_id.clone(),
                session_id,
                snapshot_ref: None,
                summary,
                files_touched: vec![],
                usage,
                created_at: now(),
                prompt,
                stats: None,
                rewound: false,
            };
            self.store.record_turn(&rec).await?;
            self.publish(Event::TurnSnapshotted {
                task_id: task_id.clone(),
                turn: rec.clone(),
            });
            self.emit_task_updated_quiet(task_id).await;
            self.publish(Event::InboxChanged);
            return Ok(Some(rec));
        };
        self.sync_task_branch(&task, &slot.path).await;
        let base = self.refresh_base(&task, &slot.path).await;
        let parent = match self.store.latest_turn(task_id).await? {
            Some(t) => t.snapshot_ref.unwrap_or_else(|| base.clone()),
            None => base,
        };
        let n = self.store.next_turn_number(task_id).await?;
        let snap = if only_if_changed {
            match orochi_git::snapshot_if_changed(&slot.path, task_id.as_str(), n, &parent).await? {
                Some(s) => s,
                None => return Ok(None),
            }
        } else {
            orochi_git::snapshot(&slot.path, task_id.as_str(), n, &parent).await?
        };
        let mut stats = None;
        let files_touched = match orochi_git::diff(
            &slot.path,
            &DiffSide::commit(parent.clone()),
            &DiffSide::commit(snap.commit.clone()),
        )
        .await
        {
            Ok(d) => {
                stats = Some(d.stats.clone());
                d.files.into_iter().map(|f| f.path).collect()
            }
            Err(e) => {
                tracing::warn!(error = %e, "diff for files_touched failed");
                vec![]
            }
        };
        let prompt = self.turn_prompt(task_id).await;
        let rec = TurnRecord {
            n,
            task_id: task_id.clone(),
            session_id,
            snapshot_ref: Some(snap.commit),
            summary,
            files_touched,
            usage,
            created_at: now(),
            prompt,
            stats,
            rewound: false,
        };
        // Re-anchor comments first so they are consistent as soon as the turn is visible.
        self.reevaluate_comments(
            task_id,
            &slot.path,
            rec.snapshot_ref.as_deref().unwrap_or_default(),
            n,
        )
        .await;
        self.store.record_turn(&rec).await?;
        // Where the branch stood: a fork from this turn branches there.
        match orochi_git::head_commit(&slot.path).await {
            Ok(head) => {
                if let Err(e) = self.store.set_turn_head(task_id, n, &head).await {
                    tracing::warn!(error = %e, "recording the turn's HEAD failed");
                }
            }
            Err(e) => tracing::debug!(error = %e, "no HEAD for the turn"),
        }
        self.publish(Event::TurnSnapshotted {
            task_id: task_id.clone(),
            turn: rec.clone(),
        });
        self.emit_task_updated_quiet(task_id).await;
        self.publish(Event::InboxChanged);
        Ok(Some(rec))
    }

    /// First line of the first non-withdrawn user message sent since the previous turn.
    async fn turn_prompt(&self, task_id: &TaskId) -> Option<String> {
        let after = match self.store.latest_turn(task_id).await {
            Ok(t) => t.map(|t| t.created_at),
            Err(e) => {
                tracing::warn!(task = %task_id, error = %e, "turn prompt lookup failed");
                return None;
            }
        };
        let msgs = match self
            .store
            .user_messages_after(task_id, after.as_ref())
            .await
        {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!(task = %task_id, error = %e, "turn prompt lookup failed");
                return None;
            }
        };
        msgs.into_iter().find_map(|e| match e.kind {
            TranscriptKind::UserMessage {
                text,
                withdrawn: false,
                ..
            } => prompt_label(&text),
            _ => None,
        })
    }

    /// The agent may have switched branches in the slot: make `task.branch` follow what is
    /// checked out (detached HEAD keeps the stored value).
    pub(crate) async fn sync_task_branch(&self, task: &Task, slot_path: &std::path::Path) {
        let Ok(Some(cur)) = orochi_git::current_branch(slot_path).await else {
            return;
        };
        if task.branch.as_deref() == Some(cur.as_str()) {
            return;
        }
        let patch = orochi_store::TaskPatch {
            branch: Some(Some(cur)),
            ..Default::default()
        };
        match self.store.update_task(&task.id, &patch).await {
            Ok(_) => self.emit_task_updated_quiet(&task.id).await,
            Err(e) => tracing::warn!(task = %task.id, error = %e, "updating task branch failed"),
        }
    }

    /// After a harness `TurnEnd`: always record a turn.
    pub async fn take_turn_snapshot(
        &self,
        task_id: &TaskId,
        session_id: Option<SessionId>,
        usage: Usage,
        summary: Option<String>,
    ) -> ApiResult<Option<TurnRecord>> {
        self.record_snapshot(task_id, session_id, usage, summary, false)
            .await
    }

    /// `POST /internal/snapshot` (Stop / PostToolUse hook, or manual).
    ///
    /// While a turn is in flight, or a subagent is still running, the harness `TurnEnd` will
    /// snapshot, so hook calls are skipped; otherwise a snapshot is taken only if the tree changed since the last one, which keeps
    /// the hook idempotent with the TurnEnd snapshot.
    pub async fn hook_snapshot(
        &self,
        task_id: &TaskId,
        reason: &str,
    ) -> ApiResult<Option<TurnRecord>> {
        let task = self.store.get_task(task_id).await?;
        if task.done_at.is_some() {
            return Ok(None);
        }
        if reason != "manual" && self.session_handle(task_id).is_some_and(|h| h.running()) {
            return Ok(None);
        }
        // A backgrounded subagent keeps editing after the main turn ended, and each of its tool
        // calls fires the hook: without this every edit became a one-file "turn". Its result
        // starts a new turn whose TurnEnd snapshots all of it at once.
        if reason != "manual" && self.store.with_subwork(task_id, |t| t.subagent_running()) {
            return Ok(None);
        }
        let session_id = self
            .store
            .latest_session_for_task(task_id)
            .await?
            .map(|s| s.id);
        self.record_snapshot(
            task_id,
            session_id,
            Usage::default(),
            Some(format!("snapshot ({reason})")),
            true,
        )
        .await
    }

    /// Watch the slot and emit debounced `diff_changed` events.
    pub(crate) async fn start_watcher(self: &Arc<Self>, task: &Task, slot: &Slot) {
        let repo = match self.store.get_repo(&task.repo_id).await {
            Ok(r) => r,
            Err(_) => return,
        };
        let excludes = orochi_git::RepoConfig::load(&repo.root_path)
            .map(|c| c.clean_exclude)
            .unwrap_or_default();
        let mut watcher =
            match orochi_git::watch_slot(&slot.path, &excludes, Duration::from_millis(500)) {
                Ok(w) => w,
                Err(e) => {
                    tracing::warn!(task = %task.id, error = %e, "watch_slot failed");
                    return;
                }
            };
        let bus = self.bus.clone();
        let tid = task.id.clone();
        let handle = tokio::spawn(async move {
            while watcher.changed().await.is_some() {
                bus.publish(Event::DiffChanged {
                    task_id: tid.clone(),
                });
            }
        });
        if let Some(old) = lock(&self.watchers).insert(task.id.clone(), handle) {
            old.abort();
        }
    }

    pub(crate) fn stop_watcher(&self, task_id: &TaskId) {
        if let Some(h) = lock(&self.watchers).remove(task_id) {
            h.abort();
        }
    }
}

/// First non-empty line of `text`, trimmed, at most 200 chars (`…` appended when cut).
pub(crate) fn prompt_label(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    if line.chars().count() <= 200 {
        return Some(line.to_string());
    }
    let mut out: String = line.chars().take(200).collect();
    out.push('…');
    Some(out)
}

#[cfg(test)]
mod label_tests {
    use super::prompt_label;

    #[test]
    fn first_line_trimmed_and_cut() {
        assert_eq!(
            prompt_label("  hi there \nmore").as_deref(),
            Some("hi there")
        );
        assert_eq!(prompt_label("\n\n  x"), Some("x".into()));
        assert_eq!(prompt_label("  \n "), None);
        let long = "é".repeat(250);
        let l = prompt_label(&long).unwrap();
        assert_eq!(l.chars().count(), 201);
        assert!(l.ends_with('…'));
    }
}
