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
    /// Memory gate (macOS and Linux): heavy commands (cargo, make, ninja, bazel builds) in
    /// task sessions ask the daemon before starting and wait while memory is short.
    pub gate: bool,
    /// Admit a build only while this much memory stays free after its expected peak: a
    /// percentage of RAM or a size.
    pub gate_free_memory: String,
    /// Under critical memory pressure, pause (`SIGSTOP`) the most recently started build until
    /// pressure eases, rather than let the kernel kill something.
    pub pause_on_pressure: bool,
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            cgroups: true,
            session_memory_high: "25%".into(),
            sessions_memory_max: "80%".into(),
            gate: true,
            gate_free_memory: "15%".into(),
            pause_on_pressure: true,
        }
    }
}

impl LimitsConfig {
    pub fn validate(&self) -> Result<(), String> {
        for (name, v) in [
            ("session_memory_high", &self.session_memory_high),
            ("sessions_memory_max", &self.sessions_memory_max),
            ("gate_free_memory", &self.gate_free_memory),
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

/// `v` (a [`is_memory_limit`] value) in bytes of `total`; `None` for `""`.
pub fn memory_limit_bytes(v: &str, total: u64) -> Option<u64> {
    let v = v.trim();
    if v.is_empty() {
        return None;
    }
    if let Some(p) = v.strip_suffix('%') {
        let p: f64 = p.parse().ok()?;
        return Some((total as f64 * p / 100.0) as u64);
    }
    let (digits, mult) = match v.chars().last()?.to_ascii_uppercase() {
        'K' => (&v[..v.len() - 1], 1u64 << 10),
        'M' => (&v[..v.len() - 1], 1 << 20),
        'G' => (&v[..v.len() - 1], 1 << 30),
        'T' => (&v[..v.len() - 1], 1 << 40),
        _ => (v, 1),
    };
    digits.parse::<u64>().ok().map(|n| n.saturating_mul(mult))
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
        assert_eq!(memory_limit_bytes("25%", 1000), Some(250));
        assert_eq!(memory_limit_bytes("2G", 0), Some(2 << 30));
        assert_eq!(memory_limit_bytes("512m", 0), Some(512 << 20));
        assert_eq!(memory_limit_bytes("", 1000), None);
        let c: LimitsConfig =
            toml::from_str("cgroups = false\nsession_memory_high = \"x\"").unwrap();
        assert!(!c.cgroups);
        assert!(c.validate().is_err());
    }
}
