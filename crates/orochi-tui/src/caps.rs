//! What a task's backend can do (`TaskView.capabilities`, else `GET /api/options`
//! `harness_capabilities[harness]`, else everything), so the TUI hides what it cannot.
//! Mirrors `web/src/lib/capabilities.ts`.

use orochi_core::event::TaskView;
use orochi_core::models::{vendor_of, Vendor};
use orochi_core::HarnessCapabilities;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feature {
    Rewind,
    Fork,
    SlashCommands,
    SubWork,
    StopTask,
    Background,
    PlanMode,
    Efforts,
}

/// The harness a vendor's tasks run under.
pub fn harness_for(v: Vendor) -> &'static str {
    match v {
        Vendor::OpenAi => "codex",
        Vendor::Anthropic => "claude",
    }
}

pub fn vendor_of_harness(h: &str) -> Vendor {
    if h == "codex" {
        Vendor::OpenAi
    } else {
        Vendor::Anthropic
    }
}

pub fn vendor_label(v: Vendor) -> &'static str {
    match v {
        Vendor::Anthropic => "Anthropic",
        Vendor::OpenAi => "OpenAI",
    }
}

/// The vendor a task is locked to once it has had a session (it has a harness).
pub fn vendor_lock(t: &TaskView) -> Option<Vendor> {
    t.harness.as_deref().map(vendor_of_harness)
}

fn from_options(options: Option<&Value>, harness: &str) -> Option<HarnessCapabilities> {
    let v = options?.get("harness_capabilities")?.get(harness)?;
    serde_json::from_value(v.clone()).ok()
}

/// An existing task's capabilities.
pub fn caps_of(t: &TaskView, options: Option<&Value>) -> HarnessCapabilities {
    if let Some(c) = &t.capabilities {
        return (**c).clone();
    }
    t.harness
        .as_deref()
        .and_then(|h| from_options(options, h))
        .unwrap_or_default()
}

pub fn can(t: &TaskView, options: Option<&Value>, f: Feature) -> bool {
    has(&caps_of(t, options), f)
}

pub fn has(c: &HarnessCapabilities, f: Feature) -> bool {
    match f {
        Feature::Rewind => c.rewind,
        Feature::Fork => c.fork,
        Feature::SlashCommands => c.slash_commands,
        Feature::SubWork => c.sub_work,
        Feature::StopTask => c.stop_task,
        Feature::Background => c.background,
        Feature::PlanMode => c.plan_mode,
        Feature::Efforts => !c.efforts.is_empty(),
    }
}

/// A permission mode the backend supports (`plan` also needs `plan_mode`).
pub fn mode_allowed(c: &HarnessCapabilities, id: &str) -> bool {
    c.permission_modes.iter().any(|m| m == id) && (id != "plan" || c.plan_mode)
}

/// The next supported mode of `order` after `current` (a cycle); an unsupported `current`
/// starts from the first supported one.
pub fn next_mode<'a>(c: &HarnessCapabilities, order: &[&'a str], current: &str) -> Option<&'a str> {
    let ok: Vec<&str> = order
        .iter()
        .copied()
        .filter(|m| mode_allowed(c, m))
        .collect();
    if ok.is_empty() {
        return None;
    }
    let i = ok.iter().position(|m| *m == current).map_or(0, |i| i + 1);
    Some(ok[i % ok.len()])
}

/// The model entries of `GET /api/options` (`models`), or the suggestions as Anthropic's.
pub fn catalog(options: Option<&Value>) -> Vec<orochi_core::ModelInfo> {
    if let Some(list) = options
        .and_then(|o| o.get("models"))
        .and_then(|v| serde_json::from_value::<Vec<orochi_core::ModelInfo>>(v.clone()).ok())
        .filter(|l| !l.is_empty())
    {
        return list;
    }
    match options
        .and_then(|o| o.get("suggested_models"))
        .and_then(Value::as_array)
    {
        Some(a) => a
            .iter()
            .filter_map(Value::as_str)
            .map(|s| orochi_core::ModelInfo::new(s, s, Vendor::Anthropic))
            .collect(),
        None => orochi_core::models::builtin_models(),
    }
}

/// Models grouped by vendor (Anthropic first); a locked task gets only its vendor's.
pub fn models_for(options: Option<&Value>, lock: Option<Vendor>) -> Vec<orochi_core::ModelInfo> {
    let all = catalog(options);
    [Vendor::Anthropic, Vendor::OpenAi]
        .into_iter()
        .filter(|v| lock.is_none_or(|l| l == *v))
        .flat_map(|v| all.iter().filter(move |m| m.vendor == v).cloned())
        .collect()
}

/// Whether a typed model name may be used on a task locked to `lock`.
pub fn model_name_fits(name: &str, lock: Option<Vendor>) -> bool {
    lock.is_none_or(|l| vendor_of(name) == l)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn codex() -> HarnessCapabilities {
        HarnessCapabilities {
            plan_mode: false,
            efforts: vec!["low".into(), "high".into()],
            permission_modes: vec!["manual".into(), "acceptEdits".into(), "auto".into()],
            ..HarnessCapabilities::none()
        }
    }

    #[test]
    fn modes_and_cycle_skip_unsupported() {
        let c = codex();
        assert!(!mode_allowed(&c, "plan"));
        assert!(!mode_allowed(&c, "dontAsk"));
        assert!(mode_allowed(&c, "auto"));
        let order = ["manual", "acceptEdits", "plan", "auto", "dontAsk"];
        assert_eq!(next_mode(&c, &order, "acceptEdits"), Some("auto"));
        assert_eq!(next_mode(&c, &order, "auto"), Some("manual"));
        // The current mode is unsupported: start over, never cycle into plan.
        assert_eq!(next_mode(&c, &order, "plan"), Some("manual"));
    }

    #[test]
    fn features() {
        let c = codex();
        assert!(!has(&c, Feature::Rewind));
        assert!(has(&c, Feature::Efforts));
        assert!(!has(&HarnessCapabilities::none(), Feature::Efforts));
        assert!(has(&HarnessCapabilities::claude(), Feature::PlanMode));
    }

    #[test]
    fn catalog_falls_back_and_locks_by_vendor() {
        let o = json!({"models": [
            {"id": "gpt-5", "label": "GPT-5", "vendor": "open_ai"},
            {"id": "opus", "label": "Opus", "vendor": "anthropic"},
        ]});
        let ids = |l: Vec<orochi_core::ModelInfo>| l.into_iter().map(|m| m.id).collect::<Vec<_>>();
        assert_eq!(ids(models_for(Some(&o), None)), ["opus", "gpt-5"]);
        assert_eq!(ids(models_for(Some(&o), Some(Vendor::OpenAi))), ["gpt-5"]);
        let old = json!({"suggested_models": ["sonnet"]});
        assert_eq!(ids(models_for(Some(&old), None)), ["sonnet"]);
        assert!(model_name_fits("gpt-6", Some(Vendor::OpenAi)));
        assert!(!model_name_fits("gpt-6", Some(Vendor::Anthropic)));
        assert!(model_name_fits("anything", None));
    }

    #[test]
    fn vendor_harness_mapping() {
        assert_eq!(harness_for(Vendor::OpenAi), "codex");
        assert_eq!(vendor_of_harness("claude-tmux"), Vendor::Anthropic);
    }
}
