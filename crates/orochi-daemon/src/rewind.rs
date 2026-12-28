//! Rewind a task to before one of its messages, or fork it into a new task from there.
//!
//! Each user message that starts a turn gets a [`Checkpoint`] as it goes out: the point of the
//! harness session's message chain before it, and the latest turn (whose snapshot is the code
//! before it). A rewind resumes a fresh session as a fork of that chain point (`--resume <id>
//! --fork-session --resume-session-at <uuid>`, so claude's own session files are never cut)
//! and can restore the turn's snapshot into the worktree. The rewound transcript entries and
//! turns are kept (clients show them collapsed) and can be forked from later.

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use crate::supervisor::ExitMode;
use crate::worktrees::SlotOwner;
use orochi_core::event::TaskView;
use orochi_core::transcript::SystemLevel;
use orochi_core::{
    ChainPoint, Checkpoint, Event, RestoredMessage, RewindRestore, Task, TaskId, TranscriptEntry,
    TranscriptKind, Usage,
};
use orochi_store::{NewTask, TaskPatch};
use serde::Serialize;
use std::path::Path;
use std::sync::Arc;

/// The last prompt the agent received, when it is still unanswered: no reply, no tool call and
/// no rewind since. Queued, withdrawn, steered and orochi's own messages never count (a steered
/// message is no rewind point; the others were not the user's prompt).
pub(crate) fn unanswered_prompt(entries: &[TranscriptEntry]) -> Option<u64> {
    let last = entries.iter().rposition(|e| {
        matches!(&e.kind, TranscriptKind::UserMessage { queued, withdrawn, .. } if !queued && !withdrawn)
    })?;
    let TranscriptKind::UserMessage {
        steered, notice, ..
    } = &entries[last].kind
    else {
        return None;
    };
    if *steered || notice.is_some() {
        return None;
    }
    let acted = entries[last + 1..].iter().any(|e| match &e.kind {
        TranscriptKind::AssistantText { text, .. } => !text.trim().is_empty(),
        TranscriptKind::ToolUse { .. } | TranscriptKind::Rewind { .. } => true,
        _ => false,
    });
    (!acted).then_some(entries[last].seq)
}

/// How long the snap back waits for the interrupted turn to end.
const SNAP_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
/// How many trailing transcript entries are searched for the last prompt.
const SNAP_ENTRIES: u64 = 500;

impl AppState {
    /// Esc's "snap back", after an interrupt that took nothing held back: when the last prompt
    /// is still unanswered, rewind the conversation to before it (files untouched: no tool
    /// ran) so the agent no longer has it, and return it for the message box. `None` when it
    /// cannot be taken back that way (answered or acted on, steered, claude-tmux, no
    /// checkpoint); the prompt then stays sent.
    pub async fn snap_back(self: &Arc<Self>, task_id: &TaskId) -> Option<RestoredMessage> {
        let start = std::time::Instant::now();
        while self.session_handle(task_id).is_some_and(|h| h.running()) {
            if start.elapsed() > SNAP_WAIT {
                return None;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let last = self.store.last_transcript_seq(task_id).await.ok()?;
        let entries = self
            .store
            .list_transcript(task_id, last.saturating_sub(SNAP_ENTRIES), None)
            .await
            .ok()?;
        let seq = unanswered_prompt(&entries)?;
        match self
            .rewind_task(task_id, seq, RewindRestore::Conversation)
            .await
        {
            Ok(r) => r.restored,
            Err(e) => {
                tracing::debug!(task = %task_id, seq, error = %e, "snap back: no rewind");
                None
            }
        }
    }
}

/// Result of `POST /api/tasks/:id/rewind`.
#[derive(Debug, Clone, Serialize)]
pub struct Rewound {
    /// The `rewind` entry (conversation rewinds) or the note (code only).
    pub entry: TranscriptEntry,
    /// The message rewound to, for the client to put back into the message box (conversation
    /// rewinds only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restored: Option<RestoredMessage>,
    /// The turn the task went back to (0 = the base).
    pub turn: u32,
    /// The worktree's files were restored.
    pub code: bool,
}

/// Result of `POST /api/tasks/:id/fork`.
#[derive(Debug, Clone, Serialize)]
pub struct Forked {
    pub task: TaskView,
    /// The message forked before, for the new task's message box (`None` for a fork at the end).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restored: Option<RestoredMessage>,
}

fn restored_of(e: &TranscriptEntry) -> Option<RestoredMessage> {
    match &e.kind {
        TranscriptKind::UserMessage {
            text, attachments, ..
        } => Some(RestoredMessage {
            seq: e.seq,
            text: text.clone(),
            attachments: attachments.clone(),
        }),
        _ => None,
    }
}

/// The entries on the conversation path that leads to `before` (exclusive): everything earlier,
/// minus ranges that were rewound before `before` was sent (a rewind that came later still had
/// them on its path). `rewind` markers are dropped; shell runs (stored apart) too.
pub(crate) fn path_before(entries: &[TranscriptEntry], before: u64) -> Vec<&TranscriptEntry> {
    let dead: Vec<(u64, u64)> = entries
        .iter()
        .filter(|e| e.seq < before)
        .filter_map(|e| match e.kind {
            TranscriptKind::Rewind {
                from_seq, to_seq, ..
            } => Some((from_seq, to_seq)),
            _ => None,
        })
        .collect();
    entries
        .iter()
        .filter(|e| e.seq < before)
        .filter(|e| !dead.iter().any(|(a, b)| (*a..=*b).contains(&e.seq)))
        .filter(|e| match &e.kind {
            TranscriptKind::Rewind { .. } | TranscriptKind::ShellRun(_) => false,
            TranscriptKind::UserMessage { queued, .. } => !queued,
            _ => true,
        })
        .collect()
}

impl AppState {
    /// Record where conversation and code stand before the user message `seq` goes out.
    pub(crate) async fn record_checkpoint(
        &self,
        task_id: &TaskId,
        seq: u64,
        chain: Option<ChainPoint>,
    ) {
        let turn = match self.store.latest_turn(task_id).await {
            Ok(t) => t.map_or(0, |t| t.n),
            Err(e) => {
                tracing::warn!(%task_id, error = %e, "checkpoint: turn lookup failed");
                return;
            }
        };
        let c = Checkpoint { seq, chain, turn };
        if let Err(e) = self.store.record_checkpoint(task_id, &c).await {
            tracing::warn!(%task_id, seq, error = %e, "recording a checkpoint failed");
        }
    }

    /// Claude keeps sessions per working directory: make sure `hid`'s transcript is where a
    /// session started in `cwd` looks for it (copying it from the directory it was written in).
    /// Best effort; the resume reports it if the session is not found.
    pub(crate) async fn place_claude_session(&self, cwd: &Path, hid: &str) {
        use orochi_harness::tmux::transcript::{find_transcript, transcript_path};
        let Some(config) = self.user_claude_dir() else {
            return;
        };
        let (cwd, hid) = (cwd.to_path_buf(), hid.to_string());
        let res = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            let target = transcript_path(&config, &cwd, &hid);
            if target.is_file() {
                return Ok(());
            }
            let Some(src) = find_transcript(&config, &hid) else {
                return Ok(());
            };
            if let Some(dir) = target.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::copy(&src, &target)?;
            tracing::info!(from = %src.display(), to = %target.display(), "copied the claude session for a fork");
            Ok(())
        })
        .await;
        match res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::warn!(error = %e, "placing the claude session failed"),
            Err(e) => tracing::warn!(error = %e, "placing the claude session panicked"),
        }
    }

    /// The checkpoint before user message `seq` of `task`, after checking it is a message that
    /// can be gone back to.
    async fn checkpoint_before(
        &self,
        task: &Task,
        seq: u64,
        rewinds: &[TranscriptEntry],
    ) -> ApiResult<(TranscriptEntry, Checkpoint)> {
        let entry = self
            .store
            .get_transcript_entry(&task.id, seq)
            .await?
            .ok_or_else(|| ApiError::NotFound(format!("no transcript entry {seq}")))?;
        match &entry.kind {
            TranscriptKind::UserMessage {
                queued: false,
                withdrawn: false,
                steered: false,
                ..
            } => {}
            TranscriptKind::UserMessage { steered: true, .. } => {
                return Err(ApiError::BadRequest(
                    "a message steered into a running turn is not a point to go back to; pick the message that started the turn".into(),
                ))
            }
            TranscriptKind::UserMessage { .. } => {
                return Err(ApiError::BadRequest(
                    "the agent never saw this message".into(),
                ))
            }
            _ => {
                return Err(ApiError::BadRequest(format!(
                    "transcript entry {seq} is not a user message"
                )))
            }
        }
        if let Some(c) = self.store.get_checkpoint(&task.id, seq).await? {
            return Ok((entry, c));
        }
        // The first message started the conversation: nothing before it.
        let first = self
            .store
            .list_transcript(&task.id, 0, Some(1))
            .await?
            .first()
            .map(|e| e.seq);
        if first == Some(seq) && !orochi_core::rewound(seq, rewinds) {
            return Ok((
                entry,
                Checkpoint {
                    seq,
                    chain: None,
                    turn: 0,
                },
            ));
        }
        Err(ApiError::BadRequest(
            "there is no record of where the conversation stood before this message (it was sent before rewind support, or into a running turn)".into(),
        ))
    }

    /// `POST /api/tasks/:id/rewind`: go back to before user message `seq`.
    pub async fn rewind_task(
        self: &Arc<Self>,
        task_id: &TaskId,
        seq: u64,
        restore: RewindRestore,
    ) -> ApiResult<Rewound> {
        let task = self.task_not_done(task_id).await?;
        if self.is_activating(task_id) {
            return Err(ApiError::Conflict("the task is still starting".into()));
        }
        if let Some(h) = self.session_handle(task_id) {
            if h.running() || h.has_held() {
                return Err(ApiError::Conflict(
                    "the agent is working: interrupt it first".into(),
                ));
            }
        }
        let rewinds = self.store.list_rewinds(task_id).await?;
        if orochi_core::rewound(seq, &rewinds) {
            return Err(ApiError::BadRequest(
                "this message was already rewound; fork from it instead".into(),
            ));
        }
        let (entry, cp) = self.checkpoint_before(&task, seq, &rewinds).await?;
        let session = self.store.latest_session_for_task(task_id).await?;
        let harness = match &session {
            Some(s) => s.harness.clone(),
            None => self.harness_name_for(&task).await,
        };
        if restore.conversation() && harness == orochi_harness::tmux::HARNESS_NAME {
            return Err(ApiError::BadRequest(
                "claude-tmux sessions cannot be rewound (only the files can)".into(),
            ));
        }
        // Code first: a failure leaves the conversation as it was.
        let code = if restore.code() {
            self.restore_turn_files(&task, cp.turn, restore == RewindRestore::Code)
                .await?
        } else {
            false
        };
        let sid = session.as_ref().map(|s| s.id.clone());
        if !restore.conversation() {
            let text = format!(
                "restored the files to {} (before message {seq}); the conversation goes on",
                turn_label(cp.turn)
            );
            let note = self
                .store
                .append_transcript(
                    task_id,
                    sid.as_ref(),
                    TranscriptKind::System {
                        level: SystemLevel::Info,
                        text,
                    },
                )
                .await?;
            self.publish(Event::TranscriptAppended {
                entry: note.clone(),
            });
            self.audit(
                "task_rewound",
                Some(task_id.as_str()),
                serde_json::json!({"seq": seq, "turn": cp.turn, "restore": restore}),
            )
            .await;
            return Ok(Rewound {
                entry: note,
                restored: None,
                turn: cp.turn,
                code,
            });
        }
        // The old process goes; a new session begins as a fork of the chain point (or fresh).
        if let Some(h) = self.session_handle(task_id) {
            self.shutdown_session(&h, ExitMode::Reap).await;
        }
        if let Some(old) = &session {
            self.store
                .update_session_state(&old.id, orochi_core::AgentState::Stopped)
                .await?;
        }
        let new = self.store.create_session(task_id, &harness).await?;
        if let Some(p) = &cp.chain {
            self.store.set_session_fork(&new.id, p).await?;
        }
        let rewound_turns = self.store.rewind_turns_after(task_id, cp.turn).await?;
        let to_seq = self.store.last_transcript_seq(task_id).await?;
        let marker = self
            .store
            .append_transcript(
                task_id,
                Some(&new.id),
                TranscriptKind::Rewind {
                    from_seq: seq,
                    to_seq,
                    turn: cp.turn,
                    code,
                },
            )
            .await?;
        self.audit(
            "task_rewound",
            Some(task_id.as_str()),
            serde_json::json!({"seq": seq, "turn": cp.turn, "restore": restore, "code": code,
                "rewound_turns": rewound_turns}),
        )
        .await;
        self.publish(Event::TranscriptAppended {
            entry: marker.clone(),
        });
        self.emit_task_updated_quiet(task_id).await;
        self.publish(Event::InboxChanged);
        Ok(Rewound {
            entry: marker,
            restored: restored_of(&entry),
            turn: cp.turn,
            code,
        })
    }

    /// Put the worktree's files back to turn `n` (0 = the base), after snapshotting what is
    /// there now (so nothing is lost: that snapshot can be diffed or forked from). False when
    /// there is nothing to restore (no worktree, or the turn has no snapshot): an error instead
    /// when `required`.
    async fn restore_turn_files(&self, task: &Task, n: u32, required: bool) -> ApiResult<bool> {
        let missing = |why: &str| {
            if required {
                Err(ApiError::BadRequest(why.to_string()))
            } else {
                Ok(false)
            }
        };
        let Some(slot) = self.store.slot_for_task(&task.id).await? else {
            return missing("the task has no worktree to restore");
        };
        let target = if n == 0 {
            task.base_commit.clone()
        } else {
            self.store
                .get_turn(&task.id, n)
                .await?
                .and_then(|t| t.snapshot_ref)
        };
        let Some(target) = target else {
            return missing("that turn has no snapshot of the files");
        };
        let session = self
            .store
            .latest_session_for_task(&task.id)
            .await?
            .map(|s| s.id);
        self.record_snapshot(
            &task.id,
            session,
            Usage::default(),
            Some("snapshot (before rewind)".into()),
            true,
        )
        .await?;
        orochi_git::restore_tree(&slot.path, &target).await?;
        self.publish(Event::DiffChanged {
            task_id: task.id.clone(),
        });
        Ok(true)
    }

    /// `POST /api/tasks/:id/fork`: a new task that continues the conversation from before user
    /// message `seq` (or from where it stands now), on a branch of its own with the files of
    /// that point.
    pub async fn fork_task(
        self: &Arc<Self>,
        task_id: &TaskId,
        seq: Option<u64>,
        title: Option<String>,
    ) -> ApiResult<Forked> {
        let src = self.store.get_task(task_id).await?;
        let rewinds = self.store.list_rewinds(task_id).await?;
        let (entry, cp) = match seq {
            Some(seq) => {
                let (e, c) = self.checkpoint_before(&src, seq, &rewinds).await?;
                (Some(e), c)
            }
            None => {
                let chain = match self.store.latest_session_for_task(task_id).await? {
                    Some(s) => match self.store.session_fork(&s.id).await? {
                        // Not started since a rewind: the chain is still the fork point.
                        Some(p) if s.harness_session_id.is_none() => Some(p),
                        _ => self.store.session_chain(&s.id).await?,
                    },
                    None => None,
                };
                let turn = self.store.latest_turn(task_id).await?.map_or(0, |t| t.n);
                let end = self.store.last_transcript_seq(task_id).await? + 1;
                (
                    None,
                    Checkpoint {
                        seq: end,
                        chain,
                        turn,
                    },
                )
            }
        };
        let harness = match self.store.latest_session_for_task(task_id).await? {
            Some(s) => s.harness,
            None => self.harness_name_for(&src).await,
        };
        if cp.chain.is_some() && harness == orochi_harness::tmux::HARNESS_NAME {
            return Err(ApiError::BadRequest(
                "claude-tmux sessions cannot be forked".into(),
            ));
        }
        // The code of that point: the turn's snapshot (or the base), when the task had a worktree.
        let snapshot = match cp.turn {
            0 => src.base_commit.clone(),
            n => self
                .store
                .get_turn(task_id, n)
                .await?
                .and_then(|t| t.snapshot_ref),
        };
        let head = match cp.turn {
            0 => None,
            n => self.store.turn_head(task_id, n).await?,
        }
        .or_else(|| src.base_commit.clone());
        let want_slot = snapshot.is_some() && head.is_some();

        let title = title
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| format!("{} (fork)", src.title));
        let mut new = NewTask::new(src.repo_id.clone(), title, src.kind);
        new.harness = src.harness.clone();
        new.permission_mode = src.permission_mode.clone();
        new.model = src.model.clone();
        new.effort = src.effort.clone();
        let task = self.store.create_task(&new).await?;
        // The fork gets the source's files and conversation: it is no more trusted.
        if let Some(n) = self.store.task_trust(task_id).await?.checkout_pr {
            self.store.set_checkout_pr(&task.id, n).await?;
        }
        if !src.kind.untrusted_checkout() && self.untrusted(&src).await.is_some() {
            self.store.set_task_untrusted(&task.id).await?;
        }
        let activation = self.begin_activation(&task.id);
        if want_slot {
            self.store
                .set_starting(&task.id, Some(orochi_core::StartPhase::Worktree));
        }
        // History: the conversation path up to the fork point, then a note.
        let all = self.store.list_transcript(task_id, 0, None).await?;
        for e in path_before(&all, cp.seq) {
            self.store
                .append_transcript_at(&task.id, None, &e.ts, &e.kind)
                .await?;
        }
        let session = self.store.create_session(&task.id, &harness).await?;
        if let Some(p) = &cp.chain {
            self.store.set_session_fork(&session.id, p).await?;
        }
        let at = match seq {
            Some(s) => format!("before message {s}"),
            None => "at its latest point".to_string(),
        };
        self.system_note(
            &task.id,
            Some(&session.id),
            SystemLevel::Info,
            format!(
                "forked from \"{}\" {at} ({}); the conversation continues from there",
                src.title,
                turn_label(cp.turn)
            ),
        )
        .await;
        self.system_note(
            task_id,
            None,
            SystemLevel::Info,
            format!("forked {at} into \"{}\"", task.title),
        )
        .await;
        self.audit(
            "task_forked",
            Some(task.id.as_str()),
            serde_json::json!({"from": task_id, "seq": seq, "turn": cp.turn}),
        )
        .await;
        self.emit_task_updated(&task.id).await?;
        self.publish(Event::InboxChanged);
        let view = self.store.get_task_view(&task.id).await?;
        let this = self.clone();
        let (tid, sid) = (task.id.clone(), session.id.clone());
        tokio::spawn(async move {
            let _activation = activation;
            if let (true, Some(snapshot), Some(head)) = (want_slot, snapshot, head) {
                if let Err(e) = this.fork_worktree(&tid, &snapshot, &head).await {
                    tracing::warn!(task = %tid, error = %e, "fork worktree failed");
                    this.system_note(
                        &tid,
                        Some(&sid),
                        SystemLevel::Error,
                        format!("could not set up the fork's worktree: {e}; it starts in the main checkout"),
                    )
                    .await;
                }
            }
            this.set_start_phase(&tid, None).await;
        });
        Ok(Forked {
            task: view,
            restored: entry.as_ref().and_then(restored_of),
        })
    }

    /// Give a forked task a worktree on a new branch at `head` with `snapshot`'s files.
    async fn fork_worktree(
        self: &Arc<Self>,
        task_id: &TaskId,
        snapshot: &str,
        head: &str,
    ) -> ApiResult<()> {
        let task = self.store.get_task(task_id).await?;
        let repo = self.store.get_repo(&task.repo_id).await?;
        let cfg = orochi_git::RepoConfig::load(&repo.root_path).unwrap_or_default();
        let branch = self.neutral_branch(&task);
        orochi_git::create_branch_at(&repo.bare_path, &branch, head).await?;
        let slot = self.acquire_slot(&repo, SlotOwner::Task(&task)).await?;
        let checkout = self.checkout_for(&task).await;
        let prep = async {
            let prep =
                orochi_git::prepare_slot(&slot.path, &branch, &repo.default_branch, &cfg, checkout)
                    .await?;
            orochi_git::restore_tree(&slot.path, snapshot).await?;
            Ok::<_, ApiError>(prep)
        }
        .await;
        let prep = match prep {
            Ok(p) => p,
            Err(e) => {
                self.hand_back(&repo, &slot, &cfg).await;
                return Err(e);
            }
        };
        let task = self
            .store
            .update_task(
                task_id,
                &TaskPatch {
                    slot_id: Some(Some(slot.id.clone())),
                    branch: Some(Some(prep.branch.clone())),
                    base_commit: Some(Some(prep.base_commit.clone())),
                    ..Default::default()
                },
            )
            .await?;
        self.start_watcher(&task, &slot).await;
        self.system_note(
            task_id,
            None,
            SystemLevel::Info,
            format!(
                "worktree {} on new branch {} with the files of the fork point",
                slot.name, prep.branch
            ),
        )
        .await;
        self.emit_task_updated_quiet(task_id).await;
        self.publish(Event::DiffChanged {
            task_id: task_id.clone(),
        });
        Ok(())
    }
}

fn turn_label(n: u32) -> String {
    match n {
        0 => "the start".into(),
        n => format!("turn {n}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orochi_core::now;

    fn e(seq: u64, kind: TranscriptKind) -> TranscriptEntry {
        TranscriptEntry {
            seq,
            task_id: TaskId::from("T"),
            session_id: None,
            ts: now(),
            kind,
        }
    }

    fn msg(t: &str) -> TranscriptKind {
        TranscriptKind::UserMessage {
            text: t.into(),
            queued: false,
            withdrawn: false,
            steered: false,
            attachments: vec![],
            pasted: vec![],
            notice: None,
            from_task: None,
            deliver_at: None,
        }
    }

    fn rw(from_seq: u64, to_seq: u64) -> TranscriptKind {
        TranscriptKind::Rewind {
            from_seq,
            to_seq,
            turn: 1,
            code: false,
        }
    }

    #[test]
    fn path_skips_ranges_rewound_before_the_point() {
        // 1 a, 2 b, 3 c, 4 rewind(2..=3), 5 d, 6 e
        let all = vec![
            e(1, msg("a")),
            e(2, msg("b")),
            e(3, msg("c")),
            e(4, rw(2, 3)),
            e(5, msg("d")),
            e(6, msg("e")),
        ];
        let seqs = |b| {
            path_before(&all, b)
                .iter()
                .map(|e| e.seq)
                .collect::<Vec<_>>()
        };
        // After the rewind: b and c are gone, the marker too.
        assert_eq!(seqs(6), [1, 5]);
        // Inside the rewound range: b is still on c's path.
        assert_eq!(seqs(3), [1, 2]);
    }
}
