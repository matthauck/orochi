//! `[limits]`: how orochi keeps parallel tasks from starving each other or the host
//! (`docs/build-resources.md`, parts 3 and 4).

use serde::{Deserialize, Serialize};

/// `[limits]` section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LimitsConfig {
    /// Linux with a systemd user manager: run each agent session, `!` command and terminal in
    /// its own transient scope under `orochi-sessions.slice`, with equal CPU and I/O weights.
    pub cgroups: bool,
    /// `MemoryHigh` of each session's scope: above it the kernel reclaims (swaps) that
    /// session's memory rather than letting it starve the others. A percentage of RAM, a size
    /// (`8G`), or `""` for none.
    pub session_memory_high: String,
    /// `MemoryMax` of `orochi-sessions.slice`, all sessions together: past it the kernel kills
    /// inside the slice only, never the daemon or the user's other programs.
    pub sessions_memory_max: String,
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            cgroups: true,
            session_memory_high: "25%".into(),
            sessions_memory_max: "80%".into(),
        }
    }
}

impl LimitsConfig {
    pub fn validate(&self) -> Result<(), String> {
        for (name, v) in [
            ("session_memory_high", &self.session_memory_high),
            ("sessions_memory_max", &self.sessions_memory_max),
        ] {
            if !is_memory_limit(v) {
                return Err(format!(
                    "[limits] {name} = {v:?}: want a percentage (\"25%\"), a size (\"8G\") or \"\""
                ));
            }
        }
        Ok(())
    }
}

/// A systemd memory limit orochi accepts: empty, `N%` (0 < N <= 100), or digits with an
/// optional K/M/G/T suffix.
pub fn is_memory_limit(v: &str) -> bool {
    let v = v.trim();
    if v.is_empty() {
        return true;
    }
    if let Some(p) = v.strip_suffix('%') {
        return p.parse::<f64>().is_ok_and(|n| n > 0.0 && n <= 100.0);
    }
    let digits = v.trim_end_matches(['K', 'M', 'G', 'T', 'k', 'm', 'g', 't']);
    digits.len() + 1 >= v.len() && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_limits() {
        for ok in ["", "25%", "100%", "0.5%", "8G", "512m", "1073741824"] {
            assert!(is_memory_limit(ok), "{ok}");
        }
        for bad in ["0%", "150%", "lots", "8GB", "G", "-1"] {
            assert!(!is_memory_limit(bad), "{bad}");
        }
        assert!(LimitsConfig::default().validate().is_ok());
        let c: LimitsConfig =
            toml::from_str("cgroups = false\nsession_memory_high = \"x\"").unwrap();
        assert!(!c.cgroups);
        assert!(c.validate().is_err());
    }
}
