//! `model/list` through a short-lived `codex app-server`.

use crate::types::{HarnessError, Result};
use serde_json::{json, Value};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

/// A model Codex offers this account (`model/list`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexModel {
    /// What `thread/start`'s `model` takes.
    pub id: String,
    pub display_name: String,
    /// What the model is for, in one sentence (may be empty).
    pub description: String,
    /// Left out of Codex's own picker (internal models such as the auto-review one).
    pub hidden: bool,
    pub is_default: bool,
    /// Reasoning efforts the model supports, lowest first.
    pub efforts: Vec<String>,
    /// The effort Codex uses when none is set (`defaultReasoningEffort`; may be empty).
    pub default_effort: String,
}

/// The models Codex offers, from a throwaway app-server (`initialize`, `model/list`, exit).
/// Fails when the binary does not start, is not logged in, or takes longer than `timeout`.
pub async fn list_models(bin: &Path, timeout: Duration) -> Result<Vec<CodexModel>> {
    tokio::time::timeout(timeout, fetch(bin))
        .await
        .map_err(|_| HarnessError::Other("model/list timed out".into()))?
}

async fn fetch(bin: &Path) -> Result<Vec<CodexModel>> {
    let mut cmd = Command::new(bin);
    for k in crate::hostenv::current_host_vars_to_remove() {
        cmd.env_remove(k);
    }
    let mut child = cmd
        .arg("app-server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .process_group(0)
        .spawn()
        .map_err(|source| HarnessError::Spawn {
            binary: bin.display().to_string(),
            source,
        })?;
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(HarnessError::Other("codex app-server has no stdio".into()));
    };
    let mut lines = BufReader::new(stdout).lines();
    let mut next_id = 0u64;
    let mut call = |method: &str, params: Value| {
        next_id += 1;
        (
            next_id,
            format!(
                "{}\n",
                json!({"id": next_id, "method": method, "params": params})
            ),
        )
    };
    let io = |e: std::io::Error| HarnessError::Other(format!("codex app-server: {e}"));

    let (id, line) = call(
        "initialize",
        json!({
            "clientInfo": {"name": "orochi", "title": null, "version": env!("CARGO_PKG_VERSION")},
            "capabilities": {"experimentalApi": true, "requestAttestation": false},
        }),
    );
    stdin.write_all(line.as_bytes()).await.map_err(io)?;
    response(&mut lines, id).await?;
    stdin
        .write_all(b"{\"method\":\"initialized\"}\n")
        .await
        .map_err(io)?;

    let mut out = Vec::new();
    let mut cursor = Value::Null;
    // A handful of pages is plenty; a server that never stops paging must not hang startup.
    for _ in 0..10 {
        let (id, line) = call("model/list", json!({"limit": 100, "cursor": cursor}));
        stdin.write_all(line.as_bytes()).await.map_err(io)?;
        let r = response(&mut lines, id).await?;
        out.extend(
            r["data"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(model_of),
        );
        cursor = r["nextCursor"].clone();
        if cursor.is_null() {
            break;
        }
    }
    drop(stdin);
    Ok(out)
}

/// The `result` of response `id`, skipping notifications.
async fn response(
    lines: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    id: u64,
) -> Result<Value> {
    loop {
        let line = lines
            .next_line()
            .await
            .map_err(|e| HarnessError::Other(format!("codex app-server: {e}")))?
            .ok_or_else(|| HarnessError::Other("codex app-server exited".into()))?;
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if msg.get("method").is_some() || msg["id"].as_u64() != Some(id) {
            continue;
        }
        if let Some(e) = msg.get("error") {
            return Err(HarnessError::Other(format!(
                "codex app-server: {}",
                e["message"].as_str().unwrap_or("request failed")
            )));
        }
        return Ok(msg["result"].clone());
    }
}

fn model_of(m: &Value) -> Option<CodexModel> {
    Some(CodexModel {
        id: m["model"]
            .as_str()
            .or_else(|| m["id"].as_str())?
            .to_string(),
        display_name: m["displayName"].as_str().unwrap_or_default().to_string(),
        description: m["description"].as_str().unwrap_or_default().to_string(),
        hidden: m["hidden"].as_bool().unwrap_or(false),
        is_default: m["isDefault"].as_bool().unwrap_or(false),
        efforts: m["supportedReasoningEfforts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| e["reasoningEffort"].as_str().map(String::from))
            .collect(),
        default_effort: m["defaultReasoningEffort"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_of_reads_a_list_entry() {
        let m = model_of(&json!({
            "id": "a", "model": "gpt-x", "displayName": "GPT-X", "hidden": true,
            "description": "Fast model.", "defaultReasoningEffort": "high",
            "isDefault": false,
            "supportedReasoningEfforts": [{"reasoningEffort": "low"}, {"reasoningEffort": "high"}],
        }))
        .unwrap();
        assert_eq!(m.id, "gpt-x");
        assert_eq!(m.display_name, "GPT-X");
        assert_eq!(m.description, "Fast model.");
        assert!(m.hidden && !m.is_default);
        assert_eq!(m.efforts, ["low", "high"]);
        assert_eq!(m.default_effort, "high");
        assert!(model_of(&json!({"displayName": "no id"})).is_none());
    }
}
