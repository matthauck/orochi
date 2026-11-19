//! Per-task Claude settings: permission mode, model and effort.
//!
//! Resolution order (first set wins): the task's own value, the per-task-kind config table
//! (`permission_modes`, `efforts`), the global config value (`permission_mode`, `effort`,
//! `model`), then claude's own default.

use crate::{Config, TaskKind};
use serde::{Deserialize, Serialize};

/// Canonical permission modes, in picker order. `default` is accepted everywhere as an alias of
/// `manual` (claude 2.1.312 reports `default` for both) and normalised to `manual`.
pub const PERMISSION_MODES: [&str; 6] = [
    "manual",
    "acceptEdits",
    "plan",
    "auto",
    "dontAsk",
    "bypassPermissions",
];

/// `--effort` levels, lowest first.
pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// Model aliases suggested in pickers; any other (full) model name is accepted too.
pub const SUGGESTED_MODELS: [&str; 4] = ["fable", "opus", "sonnet", "haiku"];

/// The mode that needs `allow_bypass_permissions = true` in the config.
pub const BYPASS_MODE: &str = "bypassPermissions";

/// Where an effective value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingSource {
    /// Set on the task itself.
    Task,
    /// The per-task-kind config table.
    Kind,
    /// The global config key.
    Global,
    /// Nothing configured: claude's own default.
    Default,
}

/// An effective value and its origin. `value` is `None` only when claude picks (source
/// `default`) for model/effort.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resolved {
    pub value: Option<String>,
    pub source: SettingSource,
}

/// What a task will actually run with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectiveSettings {
    pub permission_mode: Resolved,
    pub model: Resolved,
    pub effort: Resolved,
}

/// Validate and normalise a permission mode (`default` -> `manual`). Does not apply the bypass
/// gate; see [`check_mode_allowed`].
pub fn normalize_permission_mode(s: &str) -> Result<String, String> {
    let t = s.trim();
    if t == "default" {
        return Ok("manual".into());
    }
    PERMISSION_MODES
        .iter()
        .find(|m| **m == t)
        .map(|m| (*m).to_string())
        .ok_or_else(|| {
            format!(
                "unknown permission mode {s:?} (expected one of: {})",
                PERMISSION_MODES.join(", ")
            )
        })
}

/// Validate an effort level.
pub fn normalize_effort(s: &str) -> Result<String, String> {
    let t = s.trim();
    EFFORTS
        .iter()
        .find(|e| **e == t)
        .map(|e| (*e).to_string())
        .ok_or_else(|| {
            format!(
                "unknown effort {s:?} (expected one of: {})",
                EFFORTS.join(", ")
            )
        })
}

/// Trim a model name; empty is an error (use `null` to clear instead).
pub fn normalize_model(s: &str) -> Result<String, String> {
    let t = s.trim();
    if t.is_empty() || t.chars().any(char::is_whitespace) {
        return Err(format!(
            "invalid model {s:?} (a non-empty alias or model name without spaces)"
        ));
    }
    Ok(t.to_string())
}

/// Longest allowed task title, in characters.
pub const MAX_TITLE_CHARS: usize = 200;

/// Validate a task title for a rename: trimmed, non-empty, one line, at most 200 characters.
pub fn clean_title(s: &str) -> Result<String, String> {
    let t = s.trim();
    if t.is_empty() {
        return Err("title must not be empty".into());
    }
    if t.contains(['\n', '\r']) {
        return Err("title must be a single line".into());
    }
    if t.chars().count() > MAX_TITLE_CHARS {
        return Err(format!(
            "title must be at most {MAX_TITLE_CHARS} characters"
        ));
    }
    Ok(t.to_string())
}

/// `bypassPermissions` skips every safety check, so it is refused unless the config opts in.
pub fn check_mode_allowed(mode: &str, cfg: &Config) -> Result<(), String> {
    if mode == BYPASS_MODE && !cfg.allow_bypass_permissions {
        return Err(
            "bypassPermissions disables all permission checks and is refused unless \
             `allow_bypass_permissions = true` is set in the config"
                .into(),
        );
    }
    Ok(())
}

fn kind_key(kind: TaskKind) -> &'static str {
    match kind {
        TaskKind::Work => "work",
        TaskKind::Review => "review",
        TaskKind::Triage => "triage",
        TaskKind::Scratch => "scratch",
    }
}

impl Config {
    /// Resolve a task's effective settings: task > kind > global > claude default.
    pub fn effective_settings(
        &self,
        kind: TaskKind,
        task_mode: Option<&str>,
        task_model: Option<&str>,
        task_effort: Option<&str>,
    ) -> EffectiveSettings {
        let key = kind_key(kind);
        let norm = |m: &str| normalize_permission_mode(m).unwrap_or_else(|_| m.to_string());
        let permission_mode = if let Some(m) = task_mode {
            Resolved {
                value: Some(norm(m)),
                source: SettingSource::Task,
            }
        } else if let Some(m) = self.permission_modes.get(key) {
            Resolved {
                value: Some(norm(m)),
                source: SettingSource::Kind,
            }
        } else {
            Resolved {
                value: Some(norm(&self.permission_mode)),
                source: SettingSource::Global,
            }
        };
        let model = if let Some(m) = task_model {
            Resolved {
                value: Some(m.to_string()),
                source: SettingSource::Task,
            }
        } else if let Some(m) = &self.model {
            Resolved {
                value: Some(m.clone()),
                source: SettingSource::Global,
            }
        } else {
            Resolved {
                value: None,
                source: SettingSource::Default,
            }
        };
        let effort = if let Some(e) = task_effort {
            Resolved {
                value: Some(e.to_string()),
                source: SettingSource::Task,
            }
        } else if let Some(e) = self.efforts.get(key) {
            Resolved {
                value: Some(e.clone()),
                source: SettingSource::Kind,
            }
        } else if let Some(e) = &self.effort {
            Resolved {
                value: Some(e.clone()),
                source: SettingSource::Global,
            }
        } else {
            Resolved {
                value: None,
                source: SettingSource::Default,
            }
        };
        EffectiveSettings {
            permission_mode,
            model,
            effort,
        }
    }

    /// Check the settings keys of a loaded config. Called by [`Config::load`].
    pub fn validate_settings(&self) -> Result<(), String> {
        let mut modes = vec![("permission_mode".to_string(), self.permission_mode.clone())];
        for (k, v) in &self.permission_modes {
            modes.push((format!("permission_modes.{k}"), v.clone()));
        }
        for (key, v) in modes {
            let m = normalize_permission_mode(&v).map_err(|e| format!("{key}: {e}"))?;
            check_mode_allowed(&m, self).map_err(|e| format!("{key}: {e}"))?;
        }
        let mut efforts: Vec<(String, String)> = self
            .efforts
            .iter()
            .map(|(k, v)| (format!("efforts.{k}"), v.clone()))
            .collect();
        if let Some(e) = &self.effort {
            efforts.push(("effort".into(), e.clone()));
        }
        for (key, v) in efforts {
            normalize_effort(&v).map_err(|e| format!("{key}: {e}"))?;
        }
        if let Some(m) = &self.model {
            normalize_model(m).map_err(|e| format!("model: {e}"))?;
        }
        for f in &self.forges {
            if let Some(o) = &f.octobot {
                o.validate(&f.id)?;
            }
        }
        if let Some(a) = &self.ssh_agent {
            a.validate()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_manual_alias() {
        assert_eq!(normalize_permission_mode("default").unwrap(), "manual");
        assert_eq!(normalize_permission_mode(" auto ").unwrap(), "auto");
        assert!(normalize_permission_mode("yolo").is_err());
    }

    #[test]
    fn effort_and_model_validation() {
        assert_eq!(normalize_effort("xhigh").unwrap(), "xhigh");
        assert!(normalize_effort("ultra").is_err());
        assert_eq!(normalize_model("  sonnet ").unwrap(), "sonnet");
        assert!(normalize_model("   ").is_err());
        assert!(normalize_model("a b").is_err());
    }

    #[test]
    fn resolution_order_task_kind_global_default() {
        let cfg = Config::from_toml(
            r#"
permission_mode = "acceptEdits"
model = "opus"
effort = "high"
[permission_modes]
review = "plan"
[efforts]
review = "low"
"#,
        )
        .unwrap();
        // Global.
        let e = cfg.effective_settings(TaskKind::Work, None, None, None);
        assert_eq!(e.permission_mode.value.as_deref(), Some("acceptEdits"));
        assert_eq!(e.permission_mode.source, SettingSource::Global);
        assert_eq!(e.model.source, SettingSource::Global);
        assert_eq!(e.effort.value.as_deref(), Some("high"));
        // Kind.
        let e = cfg.effective_settings(TaskKind::Review, None, None, None);
        assert_eq!(e.permission_mode.value.as_deref(), Some("plan"));
        assert_eq!(e.permission_mode.source, SettingSource::Kind);
        assert_eq!(e.effort.value.as_deref(), Some("low"));
        assert_eq!(e.effort.source, SettingSource::Kind);
        // Task wins.
        let e = cfg.effective_settings(TaskKind::Review, Some("auto"), Some("haiku"), Some("max"));
        assert_eq!(e.permission_mode.value.as_deref(), Some("auto"));
        assert_eq!(e.permission_mode.source, SettingSource::Task);
        assert_eq!(e.model.value.as_deref(), Some("haiku"));
        assert_eq!(e.effort.value.as_deref(), Some("max"));
        assert_eq!(e.effort.source, SettingSource::Task);
        // Nothing configured: claude's default for model and effort.
        let e = Config::from_toml("")
            .unwrap()
            .effective_settings(TaskKind::Work, None, None, None);
        assert_eq!(e.model.value, None);
        assert_eq!(e.model.source, SettingSource::Default);
        assert_eq!(e.effort.source, SettingSource::Default);
        assert_eq!(e.permission_mode.value.as_deref(), Some("auto"));
        // Reviews too: no per-kind override by default.
        let e = Config::default().effective_settings(TaskKind::Review, None, None, None);
        assert_eq!(e.permission_mode.value.as_deref(), Some("auto"));
    }

    #[test]
    fn bypass_gate() {
        let cfg = Config::default();
        assert!(check_mode_allowed("bypassPermissions", &cfg).is_err());
        assert!(check_mode_allowed("auto", &cfg).is_ok());
        let cfg = Config::from_toml("allow_bypass_permissions = true").unwrap();
        assert!(check_mode_allowed("bypassPermissions", &cfg).is_ok());
    }

    #[test]
    fn config_validation() {
        assert!(Config::default().validate_settings().is_ok());
        let bad = Config::from_toml("permission_mode = \"nope\"").unwrap();
        assert!(bad
            .validate_settings()
            .unwrap_err()
            .contains("permission_mode"));
        let bad = Config::from_toml("[efforts]\nwork = \"turbo\"").unwrap();
        assert!(bad
            .validate_settings()
            .unwrap_err()
            .contains("efforts.work"));
        let bad = Config::from_toml("permission_mode = \"bypassPermissions\"").unwrap();
        assert!(bad.validate_settings().is_err());
        let ok = Config::from_toml(
            "permission_mode = \"bypassPermissions\"\nallow_bypass_permissions = true",
        )
        .unwrap();
        assert!(ok.validate_settings().is_ok());
    }
}
