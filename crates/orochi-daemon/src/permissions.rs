//! Permission routing: pending requests from `mcp-approve` long-polls, allowlist,
//! resolution via the API, and cleanup when sessions die.

use crate::error::{ApiError, ApiResult};
use crate::state::{lock, AppState, Resolution};
use orochi_core::{AgentState, Decision, Event, PermissionId, SessionId, TranscriptKind};
use orochi_store::PermissionRecord;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::oneshot;

/// Claude's tool for asking the user multiple-choice questions. Its "permission" prompt is the
/// question itself: allowing it carries the answers back as `updatedInput.answers`.
pub const ASK_USER_QUESTION: &str = "AskUserQuestion";

/// Answers keyed by question text, checked against the questions asked. Multi-select answers
/// are one string (labels joined with ", "), as Claude expects.
fn validate_answers(input: &Value, answers: &serde_json::Map<String, Value>) -> Result<(), String> {
    let asked: Vec<&str> = input
        .get("questions")
        .and_then(Value::as_array)
        .map(|qs| {
            qs.iter()
                .filter_map(|q| q.get("question").and_then(Value::as_str))
                .collect()
        })
        .unwrap_or_default();
    if answers.is_empty() {
        return Err("answers must not be empty".into());
    }
    for (q, a) in answers {
        if !asked.contains(&q.as_str()) {
            return Err(format!("no such question: {q:?}"));
        }
        if a.as_str().is_none_or(|a| a.trim().is_empty()) {
            return Err(format!("answer to {q:?} must be a non-empty string"));
        }
    }
    Ok(())
}

/// Allowlist pattern for a tool call: the exact command for `Bash`, none otherwise.
fn pattern_for(tool: &str, input: &Value) -> Option<String> {
    (tool == "Bash")
        .then(|| {
            input
                .get("command")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .flatten()
}

/// Denies the permission if the long-poll future is dropped before a decision arrives.
struct DisconnectGuard {
    state: Arc<AppState>,
    id: PermissionId,
    armed: bool,
}

impl Drop for DisconnectGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let (state, id) = (self.state.clone(), self.id.clone());
        tokio::spawn(async move {
            let _ = state
                .resolve_permission(
                    &id,
                    Decision::Deny,
                    Some("approval connection closed".into()),
                    false,
                    "disconnect",
                )
                .await;
        });
    }
}

impl AppState {
    /// Register a permission request and wait for the user's decision (or the allowlist).
    pub async fn request_permission(
        self: &Arc<Self>,
        session_id: &SessionId,
        tool: &str,
        tool_use_id: Option<&str>,
        input: Value,
    ) -> ApiResult<Resolution> {
        let session = self.store.get_session(session_id).await?;
        let task_id = session.task_id.clone();
        let pattern = pattern_for(tool, &input);
        // Pre-allowed orochi tools (`comment_reply`) never need a prompt: they write only to
        // orochi's own state.
        if orochi_harness::claude::PREALLOWED_TOOLS.contains(&tool) {
            self.audit(
                "permission_decision",
                Some(task_id.as_str()),
                json!({"tool": tool, "decision": "allow", "source": "preallowed_tool"}),
            )
            .await;
            return Ok(Resolution {
                decision: Decision::Allow,
                message: None,
                updated_input: None,
            });
        }
        // A question always reaches the user: allowing it without answers says nothing.
        if tool != ASK_USER_QUESTION
            && self
                .store
                .is_allowed(&task_id, tool, pattern.as_deref())
                .await?
        {
            self.audit(
                "permission_decision",
                Some(task_id.as_str()),
                json!({"tool": tool, "input": input, "decision": "allow", "source": "allowlist"}),
            )
            .await;
            return Ok(Resolution {
                decision: Decision::Allow,
                message: None,
                updated_input: None,
            });
        }
        let perm = self
            .store
            .create_permission(&task_id, session_id, tool, tool_use_id, &input)
            .await?;
        let entry = self
            .store
            .append_transcript(
                &task_id,
                Some(session_id),
                TranscriptKind::PermissionPrompt {
                    permission_id: perm.id.clone(),
                    tool: tool.to_string(),
                    input: input.clone(),
                    decision: None,
                },
            )
            .await?;
        let (tx, rx) = oneshot::channel();
        lock(&self.waiters).insert(perm.id.clone(), tx);
        let mut guard = DisconnectGuard {
            state: self.clone(),
            id: perm.id.clone(),
            armed: true,
        };
        self.publish(Event::TranscriptAppended { entry });
        self.set_agent_state(session_id, &task_id, AgentState::WaitingPermission)
            .await;
        self.publish(Event::PermissionRequested { permission: perm });
        self.publish(Event::InboxChanged);
        let res = rx.await.unwrap_or(Resolution {
            decision: Decision::Deny,
            message: Some("approval cancelled".into()),
            updated_input: None,
        });
        guard.armed = false;
        Ok(res)
    }

    /// Answer a pending `AskUserQuestion`: the agent's tool call runs with these answers.
    pub async fn answer_question(
        self: &Arc<Self>,
        id: &PermissionId,
        answers: serde_json::Map<String, Value>,
    ) -> ApiResult<()> {
        let rec = self.store.get_permission(id).await.map_err(|e| match e {
            orochi_store::StoreError::NotFound(_) => {
                ApiError::NotFound(format!("permission {id} not found"))
            }
            other => other.into(),
        })?;
        let p = &rec.permission;
        if p.tool != ASK_USER_QUESTION {
            return Err(ApiError::BadRequest(format!(
                "answers only apply to {ASK_USER_QUESTION}, not {}",
                p.tool
            )));
        }
        validate_answers(&p.input, &answers).map_err(ApiError::BadRequest)?;
        let mut updated = p.input.clone();
        if let Some(obj) = updated.as_object_mut() {
            obj.insert("answers".into(), Value::Object(answers));
        }
        lock(&self.perm_answers).insert(id.clone(), updated);
        let res = self
            .resolve_permission(id, Decision::Allow, None, false, "user")
            .await;
        if res.is_err() {
            lock(&self.perm_answers).remove(id);
        }
        res
    }

    /// Resolve a pending permission (user decision, disconnect, restart).
    pub async fn resolve_permission(
        self: &Arc<Self>,
        id: &PermissionId,
        decision: Decision,
        message: Option<String>,
        remember: bool,
        source: &str,
    ) -> ApiResult<()> {
        let rec = self
            .store
            .resolve_permission(id, decision, message.as_deref())
            .await
            .map_err(|e| match e {
                orochi_store::StoreError::NotFound(_) => {
                    ApiError::NotFound(format!("permission {id} not found"))
                }
                other => other.into(),
            })?;
        if remember && decision == Decision::Allow && rec.permission.tool != ASK_USER_QUESTION {
            let p = &rec.permission;
            self.store
                .add_allow_rule(
                    &p.task_id,
                    &p.tool,
                    pattern_for(&p.tool, &p.input).as_deref(),
                )
                .await?;
        }
        self.apply_resolution(&rec, source, remember).await;
        // The agent continues: back to running if nothing else is pending.
        let task_id = rec.permission.task_id.clone();
        let session_id = rec.permission.session_id.clone();
        let still = self
            .store
            .list_pending_permissions_for_task(&task_id)
            .await?;
        let running = self.session_handle(&task_id).is_some_and(|h| h.running());
        let waiting = self
            .store
            .get_session(&session_id)
            .await
            .is_ok_and(|s| s.state == AgentState::WaitingPermission);
        if still.is_empty() && waiting {
            let next = if running {
                AgentState::Running
            } else {
                AgentState::Idle
            };
            self.set_agent_state(&session_id, &task_id, next).await;
        } else {
            self.emit_task_updated_quiet(&task_id).await;
            self.publish(Event::InboxChanged);
        }
        Ok(())
    }

    /// Shared tail of every resolution: transcript entry, audit, event, wake the waiter.
    async fn apply_resolution(&self, rec: &PermissionRecord, source: &str, remember: bool) {
        let p = &rec.permission;
        let decision = rec.decision.unwrap_or(Decision::Deny);
        let staged = lock(&self.perm_answers).remove(&p.id);
        let updated_input = staged.filter(|_| decision == Decision::Allow);
        match self
            .store
            .find_permission_prompt_entry(&p.task_id, &p.id)
            .await
        {
            Ok(Some(mut e)) => {
                if let TranscriptKind::PermissionPrompt {
                    decision: d, input, ..
                } = &mut e.kind
                {
                    *d = Some(decision);
                    // Show the answers with the question in the transcript.
                    if let Some(u) = &updated_input {
                        *input = u.clone();
                    }
                }
                match self.store.upsert_transcript(&e).await {
                    Ok(()) => self.publish(Event::TranscriptAppended { entry: e }),
                    Err(err) => tracing::warn!(error = %err, "update permission prompt failed"),
                }
            }
            Ok(None) => {}
            Err(err) => tracing::warn!(error = %err, "find permission prompt failed"),
        }
        self.audit(
            "permission_decision",
            Some(p.task_id.as_str()),
            json!({
                "permission_id": p.id, "tool": p.tool, "input": p.input,
                "decision": decision, "message": rec.message,
                "remember": remember, "source": source,
            }),
        )
        .await;
        self.publish(Event::PermissionResolved {
            permission_id: p.id.clone(),
            task_id: p.task_id.clone(),
            decision,
        });
        let waiter = lock(&self.waiters).remove(&p.id);
        if let Some(tx) = waiter {
            let _ = tx.send(Resolution {
                decision,
                message: rec.message.clone(),
                updated_input,
            });
        }
    }

    /// Deny everything still pending for a session that is going away.
    pub async fn deny_session_permissions(&self, session_id: &SessionId, message: &str) {
        match self
            .store
            .deny_pending_for_session(session_id, message)
            .await
        {
            Ok(recs) => {
                for rec in &recs {
                    self.apply_resolution(rec, "session_ended", false).await;
                }
                if !recs.is_empty() {
                    self.publish(Event::InboxChanged);
                }
            }
            Err(e) => tracing::warn!(error = %e, "deny pending for session failed"),
        }
    }

    /// Startup: nothing can still be waiting for a decision from before the restart.
    pub(crate) async fn deny_stale_permissions(self: &Arc<Self>) {
        let pending = match self.store.list_pending_permissions().await {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(error = %e, "list pending permissions failed");
                return;
            }
        };
        for p in pending {
            let _ = self
                .resolve_permission(
                    &p.id,
                    Decision::Deny,
                    Some("daemon restarted".into()),
                    false,
                    "restart",
                )
                .await;
        }
    }
}
