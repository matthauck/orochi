//! The jobserver shared by every task's builds (`docs/build-resources.md`, part 2): its
//! `[jobserver]` config section.

use serde::{Deserialize, Serialize};

/// `[jobserver]` section: a GNU make jobserver (cargo, rustc, make 4.4+, ninja 1.13+) whose
/// tokens all tasks share, so one build alone uses every core and several split them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct JobserverConfig {
    /// Set `MAKEFLAGS` / `CARGO_MAKEFLAGS` in task sessions. A repo opts out with
    /// `[jobserver] enabled = false` in `.orochi/repo.toml`.
    pub enabled: bool,
    /// Jobs at once across all tasks; 0 = the number of cores.
    pub tokens: u32,
}

impl Default for JobserverConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            tokens: 0,
        }
    }
}

impl JobserverConfig {
    /// `tokens`, or the number of cores when 0.
    pub fn effective_tokens(&self) -> u32 {
        if self.tokens > 0 {
            return self.tokens;
        }
        std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_parse() {
        let c = JobserverConfig::default();
        assert!(c.enabled);
        assert!(c.effective_tokens() >= 1);
        let c: JobserverConfig = toml::from_str("tokens = 6").unwrap();
        assert!(c.enabled);
        assert_eq!(c.effective_tokens(), 6);
    }
}
