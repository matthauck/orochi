//! `orochi hook-pre-tool-use`: a Claude Code `PreToolUse` hook that refuses to start new
//! subagents / background jobs while the daemon is draining for a restart.
//!
//! Fast and fail-open: anything unexpected (daemon unreachable, slow, bad JSON) allows the
//! call: exit 0 with no output.

use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

/// Does this tool call start sub-work (a subagent, or a background Bash job)?
pub fn starts_subwork(input: &Value) -> bool {
    match input["tool_name"].as_str() {
        Some("Task") | Some("Agent") => true,
        Some("Bash") => input["tool_input"]["run_in_background"].as_bool() == Some(true),
        _ => false,
    }
}

/// The hook output for a call, given whether the daemon is draining. `None`: allow (print
/// nothing).
pub fn pre_tool_use_output(input: &Value, draining: bool) -> Option<Value> {
    if !draining || !starts_subwork(input) {
        return None;
    }
    Some(json!({"hookSpecificOutput": {
        "hookEventName": "PreToolUse",
        "permissionDecision": "deny",
        "permissionDecisionReason": crate::drain::DRAIN_DENY_REASON,
    }}))
}

async fn ask_draining(daemon_url: &str, token: &str) -> Option<bool> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(1))
        .build()
        .ok()?;
    let resp = client
        .get(format!(
            "{}/internal/drain",
            daemon_url.trim_end_matches('/')
        ))
        .bearer_auth(token)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let v: Value = resp.json().await.ok()?;
    v["draining"].as_bool()
}

/// Entry point for `orochi hook-pre-tool-use`. Never fails.
pub async fn hook_pre_tool_use(_session: String, daemon_url: String, token_file: &Path) {
    use tokio::io::AsyncReadExt;
    let mut raw = String::new();
    if tokio::io::stdin().read_to_string(&mut raw).await.is_err() {
        return;
    }
    let Ok(input) = serde_json::from_str::<Value>(&raw) else {
        return;
    };
    // Only calls that start sub-work cost a daemon round trip.
    if !starts_subwork(&input) {
        return;
    }
    let token = std::fs::read_to_string(token_file)
        .map(|t| t.trim().to_string())
        .unwrap_or_default();
    let draining = ask_draining(&daemon_url, &token).await.unwrap_or(false);
    if let Some(out) = pre_tool_use_output(&input, draining) {
        println!("{out}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(tool: &str, input: Value) -> Value {
        json!({"hook_event_name": "PreToolUse", "tool_name": tool, "tool_input": input})
    }

    #[test]
    fn denies_subagents_and_background_bash_while_draining() {
        for c in [
            call("Task", json!({"prompt": "x"})),
            call("Agent", json!({"prompt": "x"})),
            call(
                "Bash",
                json!({"command": "sleep 9", "run_in_background": true}),
            ),
        ] {
            let out = pre_tool_use_output(&c, true).expect("denied");
            assert_eq!(out["hookSpecificOutput"]["hookEventName"], "PreToolUse");
            assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny");
            assert!(out["hookSpecificOutput"]["permissionDecisionReason"]
                .as_str()
                .unwrap()
                .contains("restarting soon"));
        }
    }

    #[test]
    fn allows_everything_else_and_everything_when_not_draining() {
        let bg = call("Bash", json!({"command": "x", "run_in_background": true}));
        assert!(pre_tool_use_output(&bg, false).is_none());
        assert!(pre_tool_use_output(&call("Task", json!({})), false).is_none());
        for c in [
            call("Bash", json!({"command": "ls"})),
            call("Bash", json!({"command": "ls", "run_in_background": false})),
            call("Read", json!({"file_path": "/x"})),
            json!({"nonsense": true}),
        ] {
            assert!(pre_tool_use_output(&c, true).is_none(), "{c}");
        }
    }
}
