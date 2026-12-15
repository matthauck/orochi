//! Pure logic for the permission mode / model / effort picker and the header chips.
//!
//! The lists come from `GET /api/options`; when that is unavailable (older daemon, not yet
//! loaded) the constants from `orochi_core::settings` stand in.

use orochi_core::event::TaskView;
use orochi_core::settings::{EFFORTS, PERMISSION_MODES};
use orochi_core::{Resolved, SettingSource};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingField {
    Mode,
    Model,
    Effort,
}

impl SettingField {
    pub fn label(self) -> &'static str {
        match self {
            SettingField::Mode => "permission mode",
            SettingField::Model => "model",
            SettingField::Effort => "effort",
        }
    }

    /// Key in the `PATCH /api/tasks/:id` body.
    pub fn patch_key(self) -> &'static str {
        match self {
            SettingField::Mode => "permission_mode",
            SettingField::Model => "model",
            SettingField::Effort => "effort",
        }
    }

    /// The command id that opens the picker.
    pub fn command(self) -> &'static str {
        match self {
            SettingField::Mode => "task.set_mode",
            SettingField::Model => "task.set_model",
            SettingField::Effort => "task.set_effort",
        }
    }

    pub fn resolved(self, t: &TaskView) -> Option<&Resolved> {
        let e = t.effective.as_ref()?;
        Some(match self {
            SettingField::Mode => &e.permission_mode,
            SettingField::Model => &e.model,
            SettingField::Effort => &e.effort,
        })
    }
}

/// How risky a mode is, for colouring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Risk {
    Normal,
    Auto,
    Dangerous,
}

pub fn mode_risk(id: &str) -> Risk {
    match id {
        "auto" => Risk::Auto,
        "bypassPermissions" => Risk::Dangerous,
        _ => Risk::Normal,
    }
}

/// One row of the picker.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    /// `None` = clear back to the configured default.
    pub value: Option<String>,
    pub label: String,
    pub note: String,
    pub risk: Risk,
    pub enabled: bool,
    /// The "type a model name" row.
    pub custom: bool,
}

fn source_word(s: SettingSource) -> &'static str {
    match s {
        SettingSource::Task => "task",
        SettingSource::Kind => "kind default",
        SettingSource::Global => "config",
        SettingSource::Default => "claude default",
    }
}

/// `value (source)` for the header and the default row.
pub fn describe(r: &Resolved) -> String {
    format!(
        "{} ({})",
        r.value.as_deref().unwrap_or("Claude Code default"),
        source_word(r.source)
    )
}

/// Compact header text: `mode auto · model sonnet · effort low`, with `*` after values set on
/// the task itself.
pub fn header_chips(t: &TaskView) -> Option<String> {
    let e = t.effective.as_ref()?;
    let one = |name: &str, r: &Resolved| {
        let star = if r.source == SettingSource::Task {
            "*"
        } else {
            ""
        };
        format!("{name} {}{star}", r.value.as_deref().unwrap_or("default"))
    };
    let mut parts = vec![one("mode", &e.permission_mode), one("model", &e.model)];
    // No effort for a backend without effort levels.
    if !crate::caps::caps_of(t, None).efforts.is_empty() {
        parts.push(one("effort", &e.effort));
    }
    if let Some(v) = crate::caps::vendor_lock(t) {
        parts.push(crate::caps::vendor_label(v).to_string());
    }
    Some(parts.join(" · "))
}

/// Rows for `field`. Row 0 is always "Default (…)" with what the default currently resolves to
/// for this task's kind (from `options.defaults`).
pub fn choices(field: SettingField, kind: &str, options: Option<&Value>) -> Vec<Choice> {
    let key = field.patch_key();
    let default_label = options
        .and_then(|o| o.pointer(&format!("/defaults/{kind}/{key}/value")))
        .and_then(Value::as_str)
        .map_or("Claude Code default".to_string(), str::to_string);
    let mut out = vec![Choice {
        value: None,
        label: format!("Default ({default_label})"),
        note: "use the configured default".into(),
        risk: Risk::Normal,
        enabled: true,
        custom: false,
    }];
    let row = |v: &str, note: &str, risk, enabled| Choice {
        value: Some(v.to_string()),
        label: v.to_string(),
        note: note.to_string(),
        risk,
        enabled,
        custom: false,
    };
    match field {
        SettingField::Mode => {
            let listed = options
                .and_then(|o| o.get("permission_modes"))
                .and_then(Value::as_array);
            match listed {
                Some(modes) => {
                    for m in modes {
                        let id = m["id"].as_str().unwrap_or_default();
                        let risk = match m["risk"].as_str() {
                            Some("auto") => Risk::Auto,
                            Some("dangerous") => Risk::Dangerous,
                            _ => Risk::Normal,
                        };
                        let mut note = m["description"].as_str().unwrap_or_default().to_string();
                        let enabled = m["enabled"].as_bool().unwrap_or(true);
                        if !enabled {
                            note = "disabled: set allow_bypass_permissions in the config".into();
                        }
                        out.push(row(id, &note, risk, enabled));
                    }
                }
                None => {
                    for id in PERMISSION_MODES {
                        let risk = mode_risk(id);
                        out.push(row(id, "", risk, risk != Risk::Dangerous));
                    }
                }
            }
        }
        SettingField::Effort => {
            let listed: Vec<String> = options
                .and_then(|o| o.get("efforts"))
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_else(|| EFFORTS.iter().map(|s| s.to_string()).collect());
            for e in listed {
                out.push(row(&e, "", Risk::Normal, true));
            }
        }
        SettingField::Model => {
            // Grouped by vendor (Anthropic first); the note names the vendor.
            for mdl in crate::caps::models_for(options, None) {
                let note = format!("{} · {}", crate::caps::vendor_label(mdl.vendor), mdl.label);
                out.push(row(&mdl.id, &note, Risk::Normal, true));
            }
            out.push(Choice {
                value: None,
                label: "Other…".into(),
                note: "type a full model name".into(),
                risk: Risk::Normal,
                enabled: true,
                custom: true,
            });
        }
    }
    out
}

/// `choices` for an existing task: only what its backend supports. A mode or effort the task
/// already has stays listed (shown as is), but nothing unsupported is offered; a task that has
/// had a session offers only models of its vendor.
pub fn choices_for_task(field: SettingField, t: &TaskView, options: Option<&Value>) -> Vec<Choice> {
    use crate::caps;
    let kind = serde_json::to_value(t.task.kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default();
    let own_efforts = (field == SettingField::Effort)
        .then(|| model_efforts(t, options))
        .flatten();
    // A model that lists its efforts (codex's `model/list`) offers exactly those.
    let patched;
    let options = match (&own_efforts, options) {
        (Some(list), Some(o)) => {
            let mut o = o.clone();
            o["efforts"] = serde_json::json!(list);
            patched = o;
            Some(&patched)
        }
        _ => options,
    };
    let mut rows = choices(field, &kind, options);
    // Nothing configured on a Codex task: the default is Codex's own, not Claude Code's.
    if caps::vendor_lock(t) == Some(orochi_core::Vendor::OpenAi) {
        if let Some(first) = rows
            .first_mut()
            .filter(|r| r.value.is_none() && r.label == "Default (Claude Code default)")
        {
            first.label = format!("Default ({})", codex_default(field, t, options));
        }
    }
    let c = caps::caps_of(t, options);
    let current = field.resolved(t).and_then(|r| r.value.clone());
    match field {
        SettingField::Mode => rows.retain(|r| match &r.value {
            None => true,
            Some(v) => caps::mode_allowed(&c, v) || current.as_deref() == Some(v),
        }),
        SettingField::Effort if own_efforts.is_some() => {}
        SettingField::Effort => rows.retain(|r| match &r.value {
            None => true,
            Some(v) => c.efforts.contains(v),
        }),
        SettingField::Model => {
            if let Some(lock) = caps::vendor_lock(t) {
                let keep: Vec<String> = caps::models_for(options, Some(lock))
                    .into_iter()
                    .map(|m| m.id)
                    .collect();
                rows.retain(|r| {
                    r.custom || r.value.is_none() || r.value.iter().any(|v| keep.contains(v))
                });
            }
        }
    }
    rows
}

/// What an unset setting means on a Codex task: Codex's default, with the model's own effort
/// when the catalog has it (`models[].default_effort`).
fn codex_default(field: SettingField, t: &TaskView, options: Option<&Value>) -> String {
    let effort = (field == SettingField::Effort)
        .then(|| {
            let model = SettingField::Model
                .resolved(t)
                .and_then(|r| r.value.clone())
                .or_else(|| t.task.model.clone())?;
            options?
                .get("models")?
                .as_array()?
                .iter()
                .find(|m| m["id"] == model.as_str())?
                .get("default_effort")?
                .as_str()
                .map(str::to_string)
        })
        .flatten();
    match effort {
        Some(e) => format!("{e}, Codex default"),
        None => "Codex default".into(),
    }
}

/// The efforts the task's model accepts, when the catalog lists them (`GET /api/options`
/// `models[].efforts`).
fn model_efforts(t: &TaskView, options: Option<&Value>) -> Option<Vec<String>> {
    let model = SettingField::Model
        .resolved(t)
        .and_then(|r| r.value.clone())
        .or_else(|| t.task.model.clone())?;
    options?
        .get("models")?
        .as_array()?
        .iter()
        .find(|m| m["id"] == model.as_str())?
        .get("efforts")?
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .filter(|l: &Vec<String>| !l.is_empty())
}

/// One line under a model picker for a locked task, `None` otherwise.
pub fn lock_hint(t: &TaskView) -> Option<String> {
    crate::caps::vendor_lock(t).map(|v| {
        format!(
            "{} models only; switching vendor means a new task",
            crate::caps::vendor_label(v)
        )
    })
}

/// Index of the row matching the task's own value (so the picker opens on it).
pub fn current_index(rows: &[Choice], own: Option<&str>) -> usize {
    match own {
        None => 0,
        Some(v) => rows
            .iter()
            .position(|r| r.value.as_deref() == Some(v))
            .or_else(|| rows.iter().position(|r| r.custom))
            .unwrap_or(0),
    }
}

/// The task's own (task-level) value for a field, if set.
pub fn own_value(field: SettingField, t: &TaskView) -> Option<&str> {
    match field {
        SettingField::Mode => t.task.permission_mode.as_deref(),
        SettingField::Model => t.task.model.as_deref(),
        SettingField::Effort => t.task.effort.as_deref(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn opts() -> Value {
        json!({
            "permission_modes": [
                {"id": "manual", "description": "asks", "risk": "normal", "enabled": true},
                {"id": "auto", "description": "classifier", "risk": "auto", "enabled": true},
                {"id": "bypassPermissions", "description": "danger", "risk": "dangerous", "enabled": false},
            ],
            "efforts": ["low", "high"],
            "suggested_models": ["sonnet", "haiku"],
            "defaults": {"work": {
                "permission_mode": {"value": "manual", "source": "global"},
                "model": {"value": "sonnet", "source": "global"},
                "effort": {"value": null, "source": "default"},
            }},
        })
    }

    #[test]
    fn default_row_shows_what_the_default_resolves_to() {
        let o = opts();
        let r = choices(SettingField::Model, "work", Some(&o));
        assert_eq!(r[0].label, "Default (sonnet)");
        assert_eq!(r[0].value, None);
        let r = choices(SettingField::Effort, "work", Some(&o));
        assert_eq!(r[0].label, "Default (Claude Code default)");
        assert_eq!(
            r.iter()
                .filter_map(|c| c.value.as_deref())
                .collect::<Vec<_>>(),
            ["low", "high"]
        );
    }

    #[test]
    fn modes_carry_risk_and_enabled_and_fall_back_to_constants() {
        let o = opts();
        let r = choices(SettingField::Mode, "work", Some(&o));
        assert_eq!(r[2].risk, Risk::Auto);
        assert!(!r[3].enabled);
        assert_eq!(r[3].risk, Risk::Dangerous);
        let fb = choices(SettingField::Mode, "work", None);
        assert_eq!(fb[0].label, "Default (Claude Code default)");
        assert!(fb.iter().any(|c| c.value.as_deref() == Some("auto")));
        assert!(
            !fb.iter()
                .find(|c| c.value.as_deref() == Some("bypassPermissions"))
                .unwrap()
                .enabled
        );
    }

    #[test]
    fn model_has_an_other_row_and_current_index_finds_custom_names() {
        let r = choices(SettingField::Model, "work", None);
        assert!(r.last().unwrap().custom);
        assert_eq!(current_index(&r, None), 0);
        assert_eq!(current_index(&r, Some("haiku")), 4);
        assert_eq!(current_index(&r, Some("claude-x-1")), r.len() - 1);
    }

    fn task_with(harness: &str, caps: orochi_core::HarnessCapabilities) -> TaskView {
        let mut t: TaskView = serde_json::from_value(json!({
            "id": "T1", "repo_id": "R1", "title": "t", "kind": "work", "created_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-01T00:00:00Z", "turn": "me", "turn_count": 1, "seen_turn": 0,
            "pending_permissions": 0, "status": "idle",
            "usage": {"context_tokens": null, "context_window": null, "context_window_assumed": false, "context_pct": null, "cost_usd": 0.0, "input_tokens": 0, "output_tokens": 0, "cache_read_tokens": 0, "cache_write_tokens": 0},
        }))
        .unwrap();
        t.harness = Some(harness.into());
        t.capabilities = Some(Box::new(caps));
        t
    }

    #[test]
    fn a_model_that_lists_efforts_offers_exactly_those() {
        let mut o = opts();
        o["models"] = json!([
            {"id": "gpt-big", "label": "Big", "vendor": "open_ai", "efforts": ["low", "ultra"]},
        ]);
        let codex = orochi_core::HarnessCapabilities {
            efforts: vec!["low".into(), "high".into()],
            ..orochi_core::HarnessCapabilities::none()
        };
        let mut t = task_with("codex", codex);
        t.task.model = Some("gpt-big".into());
        let vals: Vec<_> = choices_for_task(SettingField::Effort, &t, Some(&o))
            .into_iter()
            .filter_map(|c| c.value)
            .collect();
        assert_eq!(vals, ["low", "ultra"]);
        // Another model without a list falls back to the harness's.
        t.task.model = Some("gpt-other".into());
        let vals: Vec<_> = choices_for_task(SettingField::Effort, &t, Some(&o))
            .into_iter()
            .filter_map(|c| c.value)
            .collect();
        assert!(!vals.contains(&"ultra".to_string()), "{vals:?}");
    }

    #[test]
    fn a_codex_task_names_codexs_own_default() {
        let mut o = opts();
        o["defaults"]["work"]["effort"] = json!({"value": null, "source": "default"});
        o["defaults"]["work"]["model"] = json!({"value": null, "source": "default"});
        o["models"] = json!([
            {"id": "gpt-6-astra", "label": "Astra", "vendor": "open_ai",
             "efforts": ["low", "high"], "default_effort": "high"},
        ]);
        let mut t = task_with("codex", orochi_core::HarnessCapabilities::none());
        t.task.model = Some("gpt-6-astra".into());
        let label = |f| choices_for_task(f, &t, Some(&o))[0].label.clone();
        assert_eq!(label(SettingField::Effort), "Default (high, Codex default)");
        assert_eq!(label(SettingField::Model), "Default (Codex default)");
        let claude = task_with("claude", orochi_core::HarnessCapabilities::none());
        assert_eq!(
            choices_for_task(SettingField::Effort, &claude, Some(&o))[0].label,
            "Default (Claude Code default)"
        );
    }

    #[test]
    fn a_task_offers_only_what_its_backend_supports() {
        let mut o = opts();
        o["models"] = json!([
            {"id": "sonnet", "label": "Sonnet", "vendor": "anthropic"},
            {"id": "gpt-5", "label": "GPT-5", "vendor": "open_ai"},
        ]);
        o["efforts"] = json!(["low", "high", "max"]);
        o["permission_modes"] = json!([
            {"id": "manual", "description": "", "risk": "normal", "enabled": true},
            {"id": "plan", "description": "", "risk": "normal", "enabled": true},
            {"id": "auto", "description": "", "risk": "auto", "enabled": true},
        ]);
        let codex = orochi_core::HarnessCapabilities {
            efforts: vec!["low".into(), "high".into()],
            permission_modes: vec!["manual".into(), "auto".into()],
            ..orochi_core::HarnessCapabilities::none()
        };
        let t = task_with("codex", codex);
        let vals = |f| {
            choices_for_task(f, &t, Some(&o))
                .into_iter()
                .filter_map(|c| c.value)
                .collect::<Vec<_>>()
        };
        assert_eq!(vals(SettingField::Mode), ["manual", "auto"]);
        assert_eq!(vals(SettingField::Effort), ["low", "high"]);
        // Locked to OpenAI: only its models (and the free-text row).
        assert_eq!(vals(SettingField::Model), ["gpt-5"]);
        assert!(choices_for_task(SettingField::Model, &t, Some(&o))
            .iter()
            .any(|c| c.custom));
        assert!(lock_hint(&t).unwrap().starts_with("OpenAI"));
        // No effort chip when the backend has no efforts.
        let none = task_with("codex", orochi_core::HarnessCapabilities::none());
        assert!(choices_for_task(SettingField::Effort, &none, Some(&o))
            .iter()
            .all(|c| c.value.is_none()));
        // A new-vendor-free task keeps everything.
        let claude = task_with("claude", orochi_core::HarnessCapabilities::claude());
        assert_eq!(
            choices_for_task(SettingField::Model, &claude, Some(&o))
                .iter()
                .filter_map(|c| c.value.as_deref())
                .collect::<Vec<_>>(),
            ["sonnet"]
        );
    }

    #[test]
    fn commands_and_keys_match_the_web() {
        assert_eq!(SettingField::Mode.command(), "task.set_mode");
        assert_eq!(SettingField::Effort.patch_key(), "effort");
        assert_eq!(mode_risk("auto"), Risk::Auto);
    }
}
