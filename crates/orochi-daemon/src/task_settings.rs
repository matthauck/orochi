//! Per-task Claude settings (permission mode, model, effort): validation, changing them on a
//! live task, and the `GET /api/options` listing. Resolution lives in `orochi_core::settings`.

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use orochi_core::event::TaskView;
use orochi_core::settings::{
    check_mode_allowed, normalize_effort, normalize_model, normalize_permission_mode, EFFORTS,
    PERMISSION_MODES,
};
use orochi_core::transcript::SystemLevel;
use orochi_core::{Task, TaskId, TaskKind};
use orochi_store::TaskPatch;
use serde_json::{json, Value};
use std::sync::Arc;

/// Settings for a new task (`None` = use the config defaults).
#[derive(Debug, Clone, Default)]
pub struct TaskSettingsInput {
    pub permission_mode: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// A change request: outer `None` = leave as is, `Some(None)` = clear back to the default.
#[derive(Debug, Clone, Default)]
pub struct TaskSettingsChange {
    pub permission_mode: Option<Option<String>>,
    pub model: Option<Option<String>>,
    pub effort: Option<Option<String>>,
    /// New title (renaming is allowed on done and archived tasks too).
    pub title: Option<String>,
}

impl AppState {
    fn clean_mode(&self, m: &str) -> ApiResult<String> {
        let m = normalize_permission_mode(m).map_err(ApiError::BadRequest)?;
        check_mode_allowed(&m, &self.config()).map_err(ApiError::BadRequest)?;
        Ok(m)
    }

    /// Validate a model; a family alias (`luna`) becomes the model it stands for now, so the
    /// task keeps that model (and its vendor) whatever codex lists later.
    fn clean_model(&self, m: &str) -> ApiResult<String> {
        let m = normalize_model(m).map_err(ApiError::BadRequest)?;
        Ok(self.models.resolve(&m))
    }

    /// Validate an effort for `model` (the task's effective model, `None` = default): the model's
    /// own list when the catalog has one (codex models list theirs, some with `ultra`), else
    /// claude's `low..max`.
    fn clean_effort(&self, e: &str, model: Option<&str>) -> ApiResult<String> {
        match model.and_then(|m| self.models.efforts_for(m)) {
            Some(list) => {
                let e = e.trim();
                if list.iter().any(|k| k == e) {
                    Ok(e.to_string())
                } else {
                    Err(ApiError::BadRequest(format!(
                        "effort {e:?} is not supported by {} (expected one of: {})",
                        model.unwrap_or_default(),
                        list.join(", ")
                    )))
                }
            }
            None => normalize_effort(e).map_err(ApiError::BadRequest),
        }
    }

    /// Validate and normalise the three optional settings of a new task.
    pub(crate) fn validate_task_settings(
        &self,
        s: &TaskSettingsInput,
    ) -> ApiResult<TaskSettingsInput> {
        let model = s
            .model
            .as_deref()
            .map(|m| self.clean_model(m))
            .transpose()?;
        Ok(TaskSettingsInput {
            permission_mode: s
                .permission_mode
                .as_deref()
                .map(|m| self.clean_mode(m))
                .transpose()?,
            effort: s
                .effort
                .as_deref()
                .map(|e| self.clean_effort(e, model.as_deref()))
                .transpose()?,
            model,
        })
    }

    /// The settings a session of `task` starts with: `(permission_mode, model, effort)`.
    /// Refuses `bypassPermissions` unless the config allows it (also covers a mode stored
    /// before the gate was tightened).
    pub(crate) fn session_settings(
        &self,
        task: &Task,
    ) -> ApiResult<(String, Option<String>, Option<String>)> {
        let e = self.config().effective_settings(
            task.kind,
            task.permission_mode.as_deref(),
            task.model.as_deref(),
            task.effort.as_deref(),
        );
        let mode = e.permission_mode.value.unwrap_or_else(|| "manual".into());
        check_mode_allowed(&mode, &self.config()).map_err(ApiError::Conflict)?;
        // A family alias in the config (`model = "luna"`) means that family's newest model.
        let model = e.model.value.map(|m| self.models.resolve(&m));
        Ok((mode, model, e.effort.value))
    }

    /// A task left on claude's default model is pinned to the model its first session reported
    /// (`init`), so the UI names it and later sessions (`--resume`) keep it even if claude's
    /// default changes. A model set on the task or in the config is left alone.
    pub(crate) async fn pin_default_model(&self, task_id: &TaskId, model: &str) {
        let Ok(task) = self.store.get_task(task_id).await else {
            return;
        };
        let eff = self.config().effective_settings(
            task.kind,
            task.permission_mode.as_deref(),
            task.model.as_deref(),
            task.effort.as_deref(),
        );
        if eff.model.source != orochi_core::settings::SettingSource::Default {
            return;
        }
        let Ok(model) = normalize_model(model) else {
            return;
        };
        let patch = TaskPatch {
            model: Some(Some(model)),
            ..Default::default()
        };
        if let Err(e) = self.store.update_task(task_id, &patch).await {
            tracing::warn!(%task_id, error = %e, "pin default model failed");
            return;
        }
        self.emit_task_updated_quiet(task_id).await;
    }

    /// As [`Self::pin_default_model`], for the effort level the harness reported claude is
    /// running with (a default effort has no `init` field; see `HarnessEvent::Effort`).
    pub(crate) async fn pin_default_effort(&self, task_id: &TaskId, effort: &str) {
        let Ok(task) = self.store.get_task(task_id).await else {
            return;
        };
        let eff = self.config().effective_settings(
            task.kind,
            task.permission_mode.as_deref(),
            task.model.as_deref(),
            task.effort.as_deref(),
        );
        if eff.effort.source != orochi_core::settings::SettingSource::Default {
            return;
        }
        let Ok(effort) = normalize_effort(effort) else {
            return;
        };
        let patch = TaskPatch {
            effort: Some(Some(effort)),
            ..Default::default()
        };
        if let Err(e) = self.store.update_task(task_id, &patch).await {
            tracing::warn!(%task_id, error = %e, "pin default effort failed");
            return;
        }
        self.emit_task_updated_quiet(task_id).await;
    }

    /// Change a task's settings. They apply from the next turn: an idle session process is shut
    /// down now (the next message resumes it with `--resume <id>` and the new flags); a running
    /// turn finishes first and the process is recycled right after it.
    pub async fn update_task_settings(
        self: &Arc<Self>,
        task_id: &TaskId,
        change: TaskSettingsChange,
    ) -> ApiResult<TaskView> {
        let has_settings =
            change.permission_mode.is_some() || change.model.is_some() || change.effort.is_some();
        let title = change
            .title
            .as_deref()
            .map(|t| orochi_core::settings::clean_title(t).map_err(ApiError::BadRequest))
            .transpose()?;
        if has_settings {
            self.task_not_done(task_id).await?;
        } else {
            // Existence check (404) for a title-only change.
            self.store.get_task_view(task_id).await?;
        }
        let mut patch = TaskPatch::default();
        if let Some(m) = &change.permission_mode {
            patch.permission_mode = Some(m.as_deref().map(|m| self.clean_mode(m)).transpose()?);
        }
        if let Some(m) = &change.model {
            patch.model = Some(m.as_deref().map(|m| self.clean_model(m)).transpose()?);
        }
        if has_settings {
            // Effort is checked against the model the task will have: the new one, else its own.
            let task = self.store.get_task(task_id).await?;
            let model = match &patch.model {
                Some(m) => m.clone(),
                None => task.model.clone(),
            };
            let model = model.or_else(|| {
                self.config()
                    .effective_settings(
                        task.kind,
                        task.permission_mode.as_deref(),
                        None,
                        task.effort.as_deref(),
                    )
                    .model
                    .value
            });
            if let Some(e) = &change.effort {
                patch.effort = Some(
                    e.as_deref()
                        .map(|e| self.clean_effort(e, model.as_deref()))
                        .transpose()?,
                );
            } else if patch.model.is_some() {
                // A new model that does not take the task's effort drops it back to the default.
                if let Some(old) = task.effort.as_deref() {
                    if self.clean_effort(old, model.as_deref()).is_err() {
                        patch.effort = Some(None);
                    }
                }
            }
        }
        if patch.permission_mode.is_none()
            && patch.model.is_none()
            && patch.effort.is_none()
            && title.is_none()
        {
            return Ok(self.store.get_task_view(task_id).await?);
        }
        if let Some(new_model) = &patch.model {
            let task = self.store.get_task(task_id).await?;
            let mut changed = task.clone();
            changed.model = new_model.clone();
            let pinned = self
                .store
                .latest_session_for_task(task_id)
                .await?
                .map(|s| crate::tasks::harness_vendor(&s.harness));
            if pinned.is_some_and(|v| v != self.task_vendor(&changed)) {
                return Err(ApiError::BadRequest(
                    "this task already ran with a model from another vendor; a task keeps its \
                     vendor, so start a new task to use that model"
                        .into(),
                ));
            }
        }
        let old_title = if title.is_some() {
            Some(self.store.get_task(task_id).await?.title)
        } else {
            None
        };
        patch.title = title.clone();
        let before = self.store.get_task_view(task_id).await?.effective;
        let updated = self.store.update_task(task_id, &patch).await?;
        let view = self.store.get_task_view(task_id).await?;
        let changed = before != view.effective;
        if let (Some(new), Some(old)) = (&title, old_title) {
            if *new != old {
                self.audit(
                    "task_renamed",
                    Some(task_id.as_str()),
                    json!({ "from": old, "to": new }),
                )
                .await;
            }
        }
        if has_settings {
            self.audit(
                "task_settings_changed",
                Some(task_id.as_str()),
                json!({
                    "permission_mode": updated.permission_mode,
                    "model": updated.model,
                    "effort": updated.effort,
                }),
            )
            .await;
        }
        self.publish(orochi_core::Event::TaskUpdated { task: view.clone() });
        if has_settings && changed {
            if let Some(h) = self.session_handle(task_id) {
                let describe = describe_effective(&view);
                if h.running() {
                    h.request_restart();
                    self.system_note(
                        task_id,
                        Some(&h.session_id),
                        SystemLevel::Info,
                        format!("settings changed ({describe}); applies after the current turn"),
                    )
                    .await;
                } else {
                    self.system_note(
                        task_id,
                        Some(&h.session_id),
                        SystemLevel::Info,
                        format!("settings changed ({describe}); applies from the next message"),
                    )
                    .await;
                    self.shutdown_session(&h, crate::ExitMode::Reap).await;
                }
            }
        }
        Ok(view)
    }

    /// `GET /api/options`: allowed values, suggestions and the per-kind defaults so clients do
    /// not hardcode them.
    pub fn options_json(&self) -> Value {
        let cfg_arc = self.config();
        let cfg = &*cfg_arc;
        let modes: Vec<Value> = PERMISSION_MODES
            .iter()
            .map(|m| {
                let (label, desc, risk) = mode_info(m);
                json!({
                    "id": m,
                    "label": label,
                    "description": desc,
                    "risk": risk,
                    "enabled": check_mode_allowed(m, cfg).is_ok(),
                })
            })
            .collect();
        let defaults: serde_json::Map<String, Value> = [
            TaskKind::Work,
            TaskKind::Review,
            TaskKind::Triage,
            TaskKind::Scratch,
        ]
        .into_iter()
        .map(|k| {
            let key = serde_json::to_value(k)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default();
            (
                key,
                serde_json::to_value(cfg.effective_settings(k, None, None, None))
                    .unwrap_or(Value::Null),
            )
        })
        .collect();
        let caps = self.all_harness_capabilities();
        let models = self.available_models();
        json!({
            "permission_modes": modes,
            "efforts": EFFORTS,
            "suggested_models": models.iter().map(|m| &m.id).collect::<Vec<_>>(),
            "models": models,
            "harness_capabilities": caps,
            "allow_bypass_permissions": cfg.allow_bypass_permissions,
            "defaults": defaults,
        })
    }
}

fn describe_effective(v: &TaskView) -> String {
    let Some(e) = &v.effective else {
        return "defaults".into();
    };
    // Unset model / effort: the backend's own default (Codex's on a Codex task).
    let fallback = if v.harness.as_deref() == Some(orochi_harness::CODEX_HARNESS_NAME) {
        "codex default"
    } else {
        "claude default"
    };
    format!(
        "mode {}, model {}, effort {}",
        e.permission_mode.value.as_deref().unwrap_or("manual"),
        e.model.value.as_deref().unwrap_or(fallback),
        e.effort.value.as_deref().unwrap_or(fallback),
    )
}

/// `(label, description, risk)` where risk is `normal`, `auto` or `dangerous`.
fn mode_info(id: &str) -> (&'static str, &'static str, &'static str) {
    match id {
        "manual" => (
            "Manual",
            "Claude asks before edits and commands; the requests land in your inbox for approval.",
            "normal",
        ),
        "acceptEdits" => (
            "Accept edits",
            "File edits are allowed without asking; other risky actions still ask you.",
            "normal",
        ),
        "plan" => (
            "Plan",
            "Read-only planning: Claude researches and proposes a plan but does not edit.",
            "normal",
        ),
        "auto" => (
            "Auto",
            "Claude's own classifier approves or blocks each action. Blocked actions are denied \
             rather than sent to your inbox, so orochi approvals are mostly not raised.",
            "auto",
        ),
        "dontAsk" => (
            "Don't ask",
            "Never asks: anything not already allowed is denied.",
            "normal",
        ),
        _ => (
            "Bypass permissions",
            "DANGEROUS: all permission checks are off, including orochi's approval flow. Needs \
             allow_bypass_permissions in the config.",
            "dangerous",
        ),
    }
}
