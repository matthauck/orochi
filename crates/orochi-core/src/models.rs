//! The model catalog and vendor derivation.
//!
//! The user picks a *model*, never a backend: the vendor of the model decides which harness
//! runs it (`Anthropic` -> claude / claude-tmux, `OpenAi` -> codex).

use serde::{Deserialize, Serialize};
use std::sync::RwLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Vendor {
    Anthropic,
    OpenAi,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub label: String,
    pub vendor: Vendor,
    /// Effort levels this model accepts, lowest first, when known (claude models: all of
    /// [`crate::settings::EFFORTS`]; codex models: what `model/list` reports). `None`: the
    /// harness's own list applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub efforts: Option<Vec<String>>,
}

impl ModelInfo {
    pub fn new(id: &str, label: &str, vendor: Vendor) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            vendor,
            efforts: None,
        }
    }

    pub fn with_efforts<S: AsRef<str>>(mut self, efforts: &[S]) -> Self {
        self.efforts = Some(efforts.iter().map(|e| e.as_ref().to_string()).collect());
        self
    }
}

/// Suggested Anthropic models (aliases claude accepts).
pub fn builtin_models() -> Vec<ModelInfo> {
    vec![
        ModelInfo::new("fable", "Fable", Vendor::Anthropic).with_efforts(&crate::settings::EFFORTS),
        ModelInfo::new("opus", "Opus", Vendor::Anthropic).with_efforts(&crate::settings::EFFORTS),
        ModelInfo::new("sonnet", "Sonnet", Vendor::Anthropic)
            .with_efforts(&crate::settings::EFFORTS),
        ModelInfo::new("haiku", "Haiku", Vendor::Anthropic).with_efforts(&crate::settings::EFFORTS),
        ModelInfo::new("gpt-5.5", "GPT-5.5", Vendor::OpenAi),
        ModelInfo::new("gpt-5.5-codex", "GPT-5.5 Codex", Vendor::OpenAi),
    ]
}

/// The vendor a model name belongs to: `gpt-*`, `o<digit>*` and `codex-*` are OpenAI's,
/// everything else (aliases, `claude-*`, unknown) is Anthropic's.
pub fn vendor_of(model: &str) -> Vendor {
    let m = model.trim().to_ascii_lowercase();
    let o_series = m
        .strip_prefix('o')
        .and_then(|r| r.chars().next())
        .is_some_and(|c| c.is_ascii_digit());
    if m.starts_with("gpt-") || m.starts_with("codex-") || o_series {
        Vendor::OpenAi
    } else {
        Vendor::Anthropic
    }
}

/// The vendor of an optional model; `None` (backend default) is Anthropic's.
pub fn vendor_of_opt(model: Option<&str>) -> Vendor {
    model.map(vendor_of).unwrap_or(Vendor::Anthropic)
}

/// The suggestion list: the built-ins plus whatever a backend reported at runtime (for example
/// Codex's `model/list`). Replacing one vendor's runtime list leaves the other's alone.
#[derive(Debug)]
pub struct ModelCatalog {
    dynamic: RwLock<Vec<ModelInfo>>,
}

impl Default for ModelCatalog {
    fn default() -> Self {
        Self {
            dynamic: RwLock::new(Vec::new()),
        }
    }
}

impl ModelCatalog {
    /// Replace the runtime-discovered models of `vendor`. A non-empty list also replaces that
    /// vendor's built-in suggestions.
    pub fn set_dynamic(&self, vendor: Vendor, models: Vec<ModelInfo>) {
        if let Ok(mut g) = self.dynamic.write() {
            g.retain(|m| m.vendor != vendor);
            g.extend(models.into_iter().filter(|m| m.vendor == vendor));
        }
    }

    /// Built-ins (minus vendors with a runtime list) followed by the runtime models.
    pub fn list(&self) -> Vec<ModelInfo> {
        let dynamic = self.dynamic.read().map(|g| g.clone()).unwrap_or_default();
        let mut out: Vec<ModelInfo> = builtin_models()
            .into_iter()
            .filter(|b| !dynamic.iter().any(|d| d.vendor == b.vendor))
            .collect();
        out.extend(dynamic);
        out
    }

    /// The efforts the catalog model `id` accepts, when it is listed with them.
    pub fn efforts_for(&self, id: &str) -> Option<Vec<String>> {
        self.list()
            .into_iter()
            .find(|m| m.id == id)
            .and_then(|m| m.efforts)
    }

    pub fn ids(&self) -> Vec<String> {
        self.list().into_iter().map(|m| m.id).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendors() {
        for m in ["gpt-5.5", "GPT-4o", "o3", "o4-mini", "codex-mini-latest"] {
            assert_eq!(vendor_of(m), Vendor::OpenAi, "{m}");
        }
        for m in [
            "opus",
            "fable",
            "claude-opus-5-5",
            "orange",
            "ollama",
            "o",
            "",
        ] {
            assert_eq!(vendor_of(m), Vendor::Anthropic, "{m}");
        }
        assert_eq!(vendor_of_opt(None), Vendor::Anthropic);
        assert_eq!(vendor_of_opt(Some("gpt-5.5")), Vendor::OpenAi);
        assert_eq!(
            serde_json::to_string(&Vendor::OpenAi).unwrap(),
            "\"open_ai\""
        );
    }

    #[test]
    fn catalog_extends_at_runtime() {
        let c = ModelCatalog::default();
        let ids = c.ids();
        assert!(ids.contains(&"sonnet".to_string()) && ids.contains(&"gpt-5.5".to_string()));
        c.set_dynamic(
            Vendor::OpenAi,
            vec![ModelInfo::new("gpt-6", "GPT-6", Vendor::OpenAi)],
        );
        let ids = c.ids();
        assert!(ids.contains(&"gpt-6".to_string()));
        assert!(!ids.contains(&"gpt-5.5".to_string()));
        assert!(ids.contains(&"haiku".to_string()));
    }
}
