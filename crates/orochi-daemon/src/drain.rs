//! Daemon "draining" state: a restart is pending, so agents are asked not to start new
//! subagents / background jobs (the restart kills them) and to wrap up their turn.
//!
//! In memory only: a restart clears it. The one thing that survives is the set of tasks that
//! were steered (`<data_dir>/drain-steered.json`), so `recover` can tell them to continue.

use crate::state::{lock, AppState};
use orochi_core::{DrainStatus, Event, Notice, TaskId, Timestamp};
use serde_json::{json, Value};
use std::sync::Arc;

/// Steer message sent to every running turn when draining starts.
pub const DRAIN_STEER: &str = "orochi is about to restart, which will kill this session's \
    subagents and background jobs. Do not start new subagents or background jobs. Let the ones \
    already running finish, then wrap up at a good stopping point and end your turn; you will be \
    told to continue after the restart.";

/// Sent to a steered task after the restart.
pub const CONTINUE_AFTER_DRAIN: &str = "orochi restarted as planned. Continue where you left off, \
    and resume any work you paused for the restart.";

/// Sent to a steered task when the drain is cancelled instead.
pub const DRAIN_CANCELLED: &str = "The pending orochi restart was cancelled. You may start \
    subagents and background jobs again; continue where you left off.";

/// [`DRAIN_STEER`] for a Codex session: its subagents die with the restart too (no background
/// jobs, no Ctrl+B), and a running turn is ended.
pub const DRAIN_STEER_CODEX: &str = "orochi is about to restart, which will end your running \
    turn and kill this session's subagents. Do not start new subagents or long-running \
    commands. Wait for the subagents already running to finish (or close them if they are no \
    longer needed), then wrap up at a good stopping point and end your turn; you will be told \
    to continue after the restart.";

/// [`DRAIN_CANCELLED`] for a Codex session.
pub const DRAIN_CANCELLED_CODEX: &str = "The pending orochi restart was cancelled. You may start \
    subagents again; continue where you left off.";

/// What the `PreToolUse` hook shows the model when it blocks a tool call.
pub const DRAIN_DENY_REASON: &str = "orochi is restarting soon: don't start new subagents or \
    background jobs. Let running ones finish, then stop at a good point; you'll be told to \
    continue after the restart.";

#[derive(Debug, Clone)]
pub(crate) struct DrainInfo {
    pub since: Timestamp,
    pub reason: Option<String>,
}

impl AppState {
    /// Whether the task's latest session runs under the Codex harness.
    async fn is_codex_task(&self, t: &TaskId) -> bool {
        matches!(self.store.latest_session_for_task(t).await, Ok(Some(s))
            if crate::tasks::harness_vendor(&s.harness) == orochi_core::Vendor::OpenAi)
    }

    pub fn is_draining(&self) -> bool {
        lock(&self.drain).is_some()
    }

    /// Current drain state with the live count of running sub-work.
    pub async fn drain_status(&self) -> DrainStatus {
        let info = lock(&self.drain).clone();
        let running = self.running_subwork().await.len() as u32;
        DrainStatus {
            draining: info.is_some(),
            since: info.as_ref().map(|i| i.since),
            reason: info.and_then(|i| i.reason),
            running,
        }
    }

    /// Every running subagent / background job across tasks whose latest session is not tmux
    /// (a tmux session outlives a daemon restart, so its sub-work is not at risk).
    pub async fn running_subwork(&self) -> Vec<Value> {
        let mut items = Vec::new();
        for id in self.store.subwork_task_ids() {
            let act = self.store.subwork_activity(&id);
            if !act.any_running() {
                continue;
            }
            if let Ok(Some(sess)) = self.store.latest_session_for_task(&id).await {
                if sess.harness == orochi_harness::tmux::HARNESS_NAME {
                    continue;
                }
            }
            let Ok(task) = self.store.get_task(&id).await else {
                continue;
            };
            let groups = [
                ("subagent", &act.subagents),
                ("background", &act.background),
            ];
            for (kind, list) in groups {
                for w in list.iter().filter(|w| w.is_running()) {
                    items.push(json!({
                        "task_id": id, "task_title": task.title, "kind": kind, "id": w.id,
                        "label": w.label, "detail": w.detail, "started_at": w.started_at,
                    }));
                }
            }
        }
        items.sort_by(|a, b| {
            (a["started_at"].to_string(), a["id"].to_string())
                .cmp(&(b["started_at"].to_string(), b["id"].to_string()))
        });
        items
    }

    /// Turn draining on (idempotent) and steer every running stream-json turn. Returns the
    /// state. A second call changes nothing (the reason of the first stays).
    pub async fn start_drain(self: &Arc<Self>, reason: Option<String>) -> DrainStatus {
        let newly = {
            let mut g = lock(&self.drain);
            if g.is_none() {
                *g = Some(DrainInfo {
                    since: orochi_core::now(),
                    reason: reason.filter(|r| !r.trim().is_empty()),
                });
                true
            } else {
                false
            }
        };
        if newly {
            tracing::info!("draining: a restart is pending");
            let steered = self.steer_running_turns().await;
            self.save_steered(&steered);
            self.publish_drain().await;
        }
        self.drain_status().await
    }

    /// Turn draining off (idempotent). Steered agents are told the restart was cancelled, and
    /// messages held back meanwhile are delivered.
    pub async fn stop_drain(self: &Arc<Self>) -> DrainStatus {
        let was = lock(&self.drain).take().is_some();
        if was {
            tracing::info!("drain cancelled");
            let steered = self.take_steered();
            for t in steered {
                if self.task_wants_continue(&t).await {
                    let text = if self.is_codex_task(&t).await {
                        DRAIN_CANCELLED_CODEX
                    } else {
                        DRAIN_CANCELLED
                    };
                    if let Err(e) = self
                        .send_notice(&t, Notice::RestartCancelled, text.to_string(), true)
                        .await
                    {
                        tracing::warn!(task = %t, error = %e, "telling agent the drain was cancelled failed");
                    }
                }
            }
            self.deliver_drain_held();
            self.publish_drain().await;
        }
        self.drain_status().await
    }

    async fn publish_drain(&self) {
        let status = self.drain_status().await;
        self.publish(Event::DrainStatus { status });
    }

    /// Steer message to every task with a running stream-json (not tmux) turn.
    async fn steer_running_turns(self: &Arc<Self>) -> Vec<TaskId> {
        let handles: Vec<_> = lock(&self.sessions).values().cloned().collect();
        let mut tasks = Vec::new();
        for h in handles {
            if !h.running() {
                continue;
            }
            if let Ok(Some(s)) = self.store.latest_session_for_task(&h.task_id).await {
                if s.harness == orochi_harness::tmux::HARNESS_NAME {
                    continue;
                }
            }
            tasks.push(h.task_id.clone());
        }
        let results = futures::future::join_all(tasks.iter().map(|t| {
            let s = self.clone();
            let t = t.clone();
            async move {
                // steer: written into the running turn, not queued behind it
                let text = if s.is_codex_task(&t).await {
                    DRAIN_STEER_CODEX
                } else {
                    DRAIN_STEER
                };
                let r = s
                    .send_notice(&t, Notice::RestartPending, text.to_string(), true)
                    .await;
                (t, r)
            }
        }))
        .await;
        let mut steered = Vec::new();
        for (t, r) in results {
            match r {
                Ok(_) => steered.push(t),
                Err(e) => tracing::warn!(task = %t, error = %e, "drain steer failed"),
            }
        }
        steered
    }

    /// Tell every idle session holding back messages (held for the drain) to deliver them.
    fn deliver_drain_held(&self) {
        let handles: Vec<_> = lock(&self.sessions).values().cloned().collect();
        for h in handles {
            if h.has_held() && !h.running() {
                let _ = h.tx.send(crate::supervisor::Cmd::DeliverHeld);
            }
        }
    }

    /// A steered task is worth messaging again unless it is done or archived.
    pub(crate) async fn task_wants_continue(&self, id: &TaskId) -> bool {
        match self.store.get_task(id).await {
            Ok(t) => t.done_at.is_none() && t.archived_at.is_none(),
            Err(_) => false,
        }
    }

    fn steered_path(&self) -> std::path::PathBuf {
        self.info.data_dir.join("drain-steered.json")
    }

    fn save_steered(&self, tasks: &[TaskId]) {
        let path = self.steered_path();
        if tasks.is_empty() {
            let _ = std::fs::remove_file(&path);
            return;
        }
        let ids: Vec<&str> = tasks.iter().map(|t| t.as_str()).collect();
        let res = serde_json::to_vec(&ids)
            .map_err(std::io::Error::other)
            .and_then(|b| {
                if let Some(d) = path.parent() {
                    std::fs::create_dir_all(d)?;
                }
                std::fs::write(&path, b)
            });
        if let Err(e) = res {
            tracing::warn!(error = %e, "could not save drain-steered.json");
        }
    }

    /// Read and delete the steered set.
    pub(crate) fn take_steered(&self) -> Vec<TaskId> {
        let path = self.steered_path();
        let ids: Vec<String> = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let _ = std::fs::remove_file(&path);
        ids.into_iter().map(TaskId).collect()
    }
}
