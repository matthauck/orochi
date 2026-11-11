//! Environment hygiene for spawned `claude` processes.
//!
//! When the orochi daemon is itself started from inside a Claude Code host (the Claude
//! desktop app's Code tab or terminal panel, an IDE extension, another `claude`), it
//! inherits that host's session variables: `CLAUDECODE`, `CLAUDE_CODE_ENTRYPOINT`,
//! `CLAUDE_CODE_OAUTH_SCOPES`, `CLAUDE_CODE_SDK_HAS_HOST_AUTH_REFRESH`, an
//! `ANTHROPIC_BASE_URL` pointing at the host's proxy, and so on. A `claude` child that
//! sees them behaves like a session embedded in that host (its auth, its MCP setup)
//! instead of like `claude` run from your terminal, e.g. MCP servers you signed into
//! with the CLI show up as needing authentication. So orochi drops them.
//!
//! Detection is conservative: nothing is removed unless the daemon's own environment
//! carries a host marker (`CLAUDECODE` or `CLAUDE_CODE_ENTRYPOINT`). Names listed in
//! `OROCHI_KEEP_CLAUDE_ENV` (comma separated) are always kept, and variables a session
//! sets explicitly are re-applied after removal by the callers.

/// Exact names removed when a host is detected.
const EXACT: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_PID",
    "CLAUDE_EFFORT",
    "ANTHROPIC_BASE_URL",
    "MCP_CONNECTION_NONBLOCKING",
    "MCP_SERVER_CONNECTION_BATCH_SIZE",
];

/// Prefixes removed when a host is detected.
const PREFIXES: &[&str] = &["CLAUDE_CODE_", "CLAUDE_AGENT_SDK_", "CLAUDE_PREVIEW_"];

/// Names to remove from a spawned `claude`'s environment, given the daemon's environment.
pub fn host_vars_to_remove<I>(vars: I) -> Vec<String>
where
    I: IntoIterator<Item = (String, String)>,
{
    let vars: Vec<(String, String)> = vars.into_iter().collect();
    let hosted = vars
        .iter()
        .any(|(k, _)| k == "CLAUDECODE" || k == "CLAUDE_CODE_ENTRYPOINT");
    if !hosted {
        return Vec::new();
    }
    let keep: Vec<String> = vars
        .iter()
        .find(|(k, _)| k == "OROCHI_KEEP_CLAUDE_ENV")
        .map(|(_, v)| {
            v.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let mut out: Vec<String> = vars
        .into_iter()
        .map(|(k, _)| k)
        .filter(|k| EXACT.contains(&k.as_str()) || PREFIXES.iter().any(|p| k.starts_with(p)))
        .filter(|k| !keep.contains(k))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// [`host_vars_to_remove`] for the current process environment.
pub fn current_host_vars_to_remove() -> Vec<String> {
    host_vars_to_remove(std::env::vars())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn nothing_removed_outside_a_host() {
        let e = env(&[
            ("HOME", "/h"),
            ("ANTHROPIC_BASE_URL", "https://proxy"),
            ("CLAUDE_CODE_USE_BEDROCK", "1"),
        ]);
        assert!(host_vars_to_remove(e).is_empty());
    }

    #[test]
    fn host_session_vars_removed_others_kept() {
        let e = env(&[
            ("HOME", "/h"),
            ("PATH", "/bin"),
            ("CLAUDECODE", "1"),
            ("CLAUDE_CODE_ENTRYPOINT", "claude-desktop"),
            ("CLAUDE_CODE_OAUTH_SCOPES", "x"),
            ("CLAUDE_AGENT_SDK_VERSION", "1"),
            ("ANTHROPIC_BASE_URL", "http://127.0.0.1:1234"),
            ("MCP_CONNECTION_NONBLOCKING", "1"),
            ("ANTHROPIC_API_KEY", "k"),
            ("CLAUDE_CONFIG_DIR", "/c"),
        ]);
        let r = host_vars_to_remove(e);
        assert_eq!(
            r,
            vec![
                "ANTHROPIC_BASE_URL",
                "CLAUDECODE",
                "CLAUDE_AGENT_SDK_VERSION",
                "CLAUDE_CODE_ENTRYPOINT",
                "CLAUDE_CODE_OAUTH_SCOPES",
                "MCP_CONNECTION_NONBLOCKING",
            ]
        );
    }

    #[test]
    fn keep_list_is_respected() {
        let e = env(&[
            ("CLAUDECODE", "1"),
            ("ANTHROPIC_BASE_URL", "https://mine"),
            (
                "OROCHI_KEEP_CLAUDE_ENV",
                "ANTHROPIC_BASE_URL, CLAUDE_CODE_USE_BEDROCK",
            ),
            ("CLAUDE_CODE_USE_BEDROCK", "1"),
        ]);
        assert_eq!(host_vars_to_remove(e), vec!["CLAUDECODE"]);
    }
}
