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
    /// What the model is for, in one sentence (codex: `model/list`'s own; claude: built in).
    /// Agents read it in `spawn_task`, so they can pick a model of the other vendor too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Set on a family alias (`luna`): the model it stands for now, the family's newest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias_of: Option<String>,
    /// The backend's own default model for its vendor (codex: `model/list`'s `isDefault`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_default: bool,
    /// The effort the backend uses for this model when none is set, when it says (codex:
    /// `defaultReasoningEffort`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
}

impl ModelInfo {
    pub fn new(id: &str, label: &str, vendor: Vendor) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            vendor,
            efforts: None,
            description: None,
            alias_of: None,
            is_default: false,
            default_effort: None,
        }
    }

    pub fn with_default_effort(mut self, effort: &str) -> Self {
        let e = effort.trim();
        self.default_effort = (!e.is_empty()).then(|| e.to_string());
        self
    }

    pub fn with_default(mut self, is_default: bool) -> Self {
        self.is_default = is_default;
        self
    }

    pub fn with_description(mut self, description: &str) -> Self {
        let d = description.trim();
        self.description = (!d.is_empty()).then(|| d.to_string());
        self
    }

    pub fn with_efforts<S: AsRef<str>>(mut self, efforts: &[S]) -> Self {
        self.efforts = Some(efforts.iter().map(|e| e.as_ref().to_string()).collect());
        self
    }
}

/// Suggested Anthropic models (aliases claude accepts).
pub fn builtin_models() -> Vec<ModelInfo> {
    let claude = |id: &str, label: &str, description: &str| {
        ModelInfo::new(id, label, Vendor::Anthropic)
            .with_efforts(&crate::settings::EFFORTS)
            .with_description(description)
    };
    vec![
        claude(
            "fable",
            "Fable",
            "Anthropic's largest Claude model, always its newest version: the most capable, for \
             the hardest and longest work, and the most expensive.",
        ),
        claude(
            "opus",
            "Opus",
            "Anthropic's frontier Claude model, always its newest version: complex coding and \
             long agentic work.",
        ),
        claude(
            "sonnet",
            "Sonnet",
            "Claude's balanced model, always its newest version: fast and capable, for everyday \
             coding.",
        ),
        claude(
            "haiku",
            "Haiku",
            "Claude's fastest and cheapest model, always its newest version: small, well-defined \
             tasks.",
        ),
        ModelInfo::new("gpt-5.5", "GPT-5.5", Vendor::OpenAi),
        ModelInfo::new("gpt-5.5-codex", "GPT-5.5 Codex", Vendor::OpenAi),
    ]
}

/// `gpt-<version>-<family>` (`gpt-6-luna`) -> `(family, version)`; `None` for other names.
fn family_of(id: &str) -> Option<(String, Vec<u32>)> {
    let rest = id.strip_prefix("gpt-")?;
    let (version, family) = rest.split_once('-')?;
    let version = version
        .split('.')
        .map(|p| p.parse::<u32>().ok())
        .collect::<Option<Vec<_>>>()?;
    (!family.is_empty() && family.chars().all(|c| c.is_ascii_lowercase()))
        .then(|| (family.to_string(), version))
}

/// One alias per OpenAI model family (`luna` -> `gpt-6-luna`), standing for its newest
/// version, as claude's `opus` does. A family name that is a model id itself gets none.
fn family_aliases(models: &[ModelInfo]) -> Vec<ModelInfo> {
    let mut newest: Vec<(String, Vec<u32>, &ModelInfo)> = Vec::new();
    for m in models.iter().filter(|m| m.vendor == Vendor::OpenAi) {
        let Some((family, version)) = family_of(&m.id) else {
            continue;
        };
        match newest.iter_mut().find(|(f, _, _)| *f == family) {
            Some(slot) if slot.1 < version => *slot = (family, version, m),
            Some(_) => {}
            None => newest.push((family, version, m)),
        }
    }
    newest
        .into_iter()
        .filter(|(family, _, _)| !models.iter().any(|m| m.id == *family))
        .map(|(family, _, m)| {
            let mut label: Vec<char> = family.chars().collect();
            label[0] = label[0].to_ascii_uppercase();
            let label: String = label.into_iter().collect();
            ModelInfo {
                id: family,
                label,
                vendor: Vendor::OpenAi,
                efforts: m.efforts.clone(),
                description: m.description.clone(),
                alias_of: Some(m.id.clone()),
                is_default: false,
                default_effort: m.default_effort.clone(),
            }
        })
        .collect()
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
        let aliases = family_aliases(&out);
        out.extend(aliases);
        out
    }

    /// The model `id` names: a family alias (`luna`, any case) becomes the family's newest
    /// model; anything else is returned as given.
    pub fn resolve(&self, id: &str) -> String {
        let t = id.trim();
        self.list()
            .into_iter()
            .find(|m| m.alias_of.is_some() && m.id.eq_ignore_ascii_case(t))
            .and_then(|m| m.alias_of)
            .unwrap_or_else(|| t.to_string())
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

    #[test]
    fn family_aliases_name_the_newest() {
        let c = ModelCatalog::default();
        let m = |id: &str, d: &str| {
            ModelInfo::new(id, &id.to_uppercase(), Vendor::OpenAi)
                .with_efforts(&["low", "high"])
                .with_default_effort("high")
                .with_description(d)
        };
        c.set_dynamic(
            Vendor::OpenAi,
            vec![
                m("gpt-5.6-luna", "old"),
                m("gpt-6-luna", "fast"),
                m("gpt-5.10-astra", "big"),
                m("gpt-5.9-astra", "older big"),
                m("gpt-6", "plain"),
            ],
        );
        assert_eq!(c.resolve("luna"), "gpt-6-luna");
        assert_eq!(c.resolve(" Astra "), "gpt-5.10-astra");
        assert_eq!(c.resolve("gpt-5.6-luna"), "gpt-5.6-luna");
        assert_eq!(c.resolve("opus"), "opus");
        let list = c.list();
        let luna = list.iter().find(|m| m.id == "luna").unwrap();
        assert_eq!(luna.alias_of.as_deref(), Some("gpt-6-luna"));
        assert_eq!(luna.description.as_deref(), Some("fast"));
        assert_eq!(luna.label, "Luna");
        assert_eq!(c.efforts_for("luna").unwrap(), ["low", "high"]);
        assert_eq!(luna.default_effort.as_deref(), Some("high"));
        assert!(list.iter().all(|m| m.id != "gpt"));
        // Claude models carry their own descriptions.
        assert!(list
            .iter()
            .filter(|m| m.vendor == Vendor::Anthropic)
            .all(|m| m.description.is_some()));
    }
}
