//! `orch mcp-approve`: a minimal stdio MCP server (JSON-RPC 2.0, newline-delimited) exposing one
//! tool, `approve`, that forwards each call to the daemon's `POST /internal/permissions`
//! long-poll and returns the daemon's JSON verbatim as a text content block.

use async_trait::async_trait;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const DEFAULT_PROTOCOL: &str = "2024-11-05";

/// Where permission requests go. The real impl is [`HttpApprover`]; tests use a mock.
#[async_trait]
pub trait Approver: Send + Sync {
    /// `args` = `{tool_name, input, tool_use_id}`. Returns the daemon's decision JSON.
    async fn approve(&self, args: Value) -> Result<Value, String>;
}

fn deny(message: impl Into<String>) -> Value {
    json!({"behavior": "deny", "message": message.into()})
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn tool_schema() -> Value {
    json!({
        "name": "approve",
        "description": "Ask the orch user to approve or deny a tool call.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "tool_name": {"type": "string", "description": "Name of the tool requesting permission"},
                "input": {"type": "object", "description": "The tool's input"},
                "tool_use_id": {"type": "string", "description": "The tool use id"}
            },
            "required": ["tool_name", "input"]
        }
    })
}

/// Handle one JSON-RPC message. `None` for notifications (and anything without an id).
pub async fn handle_message(msg: &Value, approver: &dyn Approver) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let id = match id {
        Some(id) if !id.is_null() => id,
        _ => return None, // notification (e.g. notifications/initialized) or response
    };
    let result = match method {
        "initialize" => {
            let proto = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_PROTOCOL);
            json!({
                "protocolVersion": proto,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "orch", "version": env!("CARGO_PKG_VERSION")},
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools": [tool_schema()]}),
        "tools/call" => {
            if params.get("name").and_then(Value::as_str) != Some("approve") {
                return Some(rpc_error(id, -32602, "unknown tool"));
            }
            let mut args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if args.get("tool_use_id").is_none() {
                if let Some(t) = params.pointer("/_meta/claudecode~1toolUseId") {
                    if let Some(o) = args.as_object_mut() {
                        o.insert("tool_use_id".into(), t.clone());
                    }
                }
            }
            let decision = match approver.approve(args).await {
                Ok(v) => v,
                // Fail closed: never leave the agent hanging or silently allowed.
                Err(e) => deny(format!("orch approval failed: {e}")),
            };
            json!({"content": [{"type": "text", "text": decision.to_string()}]})
        }
        _ => return Some(rpc_error(id, -32601, "method not found")),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

/// Forwards to the daemon over HTTP with no timeout (the user may take hours).
pub struct HttpApprover {
    client: reqwest::Client,
    url: String,
    token: String,
    session_id: String,
}

impl HttpApprover {
    pub fn new(daemon_url: &str, token: String, session_id: String) -> Self {
        Self {
            client: reqwest::Client::builder()
                .tcp_keepalive(Some(std::time::Duration::from_secs(30)))
                .build()
                .unwrap_or_default(),
            url: format!("{}/internal/permissions", daemon_url.trim_end_matches('/')),
            token,
            session_id,
        }
    }
}

#[async_trait]
impl Approver for HttpApprover {
    async fn approve(&self, args: Value) -> Result<Value, String> {
        let body = json!({
            "session_id": self.session_id,
            "tool_name": args.get("tool_name").cloned().unwrap_or(Value::Null),
            "input": args.get("input").cloned().unwrap_or_else(|| json!({})),
            "tool_use_id": args.get("tool_use_id").cloned().unwrap_or(Value::Null),
        });
        let resp = self
            .client
            .post(&self.url)
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("daemon unreachable: {e}"))?;
        let status = resp.status();
        let v: Value = resp
            .json()
            .await
            .map_err(|e| format!("bad daemon response: {e}"))?;
        if !status.is_success() {
            let m = v
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("request failed");
            return Err(format!("{status}: {m}"));
        }
        Ok(v)
    }
}

/// Serve MCP on stdin/stdout until stdin closes.
pub async fn serve_stdio(approver: Arc<dyn Approver>) -> std::io::Result<()> {
    let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(line) = out_rx.recv().await {
            if stdout.write_all(line.as_bytes()).await.is_err()
                || stdout.write_all(b"\n").await.is_err()
                || stdout.flush().await.is_err()
            {
                break;
            }
        }
    });
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(m) => m,
            Err(e) => {
                let err = rpc_error(Value::Null, -32700, &format!("parse error: {e}"));
                let _ = out_tx.send(err.to_string());
                continue;
            }
        };
        // Each call on its own task: approvals block for a long time and may run in parallel.
        let (approver, out_tx) = (approver.clone(), out_tx.clone());
        tokio::spawn(async move {
            if let Some(resp) = handle_message(&msg, approver.as_ref()).await {
                let _ = out_tx.send(resp.to_string());
            }
        });
    }
    drop(out_tx);
    writer.abort();
    Ok(())
}

/// Entry point for `orch mcp-approve`.
pub async fn mcp_approve(
    session: String,
    daemon_url: String,
    token_file: &Path,
) -> anyhow::Result<()> {
    let token = std::fs::read_to_string(token_file)
        .map(|t| t.trim().to_string())
        .unwrap_or_default();
    serve_stdio(Arc::new(HttpApprover::new(&daemon_url, token, session))).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct Mock(Mutex<Vec<Value>>, Result<Value, String>);

    #[async_trait]
    impl Approver for Mock {
        async fn approve(&self, args: Value) -> Result<Value, String> {
            self.0.lock().unwrap().push(args);
            self.1.clone()
        }
    }

    fn mock(r: Result<Value, String>) -> Mock {
        Mock(Mutex::new(vec![]), r)
    }

    #[tokio::test]
    async fn initialize_echoes_protocol_version() {
        let m = mock(Ok(json!({})));
        let r = handle_message(
            &json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"claude","version":"2"}}}),
            &m,
        )
        .await
        .unwrap();
        assert_eq!(r["id"], 0);
        assert_eq!(r["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(r["result"]["capabilities"], json!({"tools": {}}));
        assert_eq!(r["result"]["serverInfo"]["name"], "orch");
    }

    #[tokio::test]
    async fn notifications_get_no_response_and_ping_works() {
        let m = mock(Ok(json!({})));
        assert!(handle_message(
            &json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            &m
        )
        .await
        .is_none());
        let r = handle_message(&json!({"jsonrpc":"2.0","id":"a","method":"ping"}), &m)
            .await
            .unwrap();
        assert_eq!(r["id"], "a");
        assert_eq!(r["result"], json!({}));
        let r = handle_message(&json!({"jsonrpc":"2.0","id":2,"method":"nope"}), &m)
            .await
            .unwrap();
        assert_eq!(r["error"]["code"], -32601);
    }

    #[tokio::test]
    async fn tools_list_has_approve() {
        let m = mock(Ok(json!({})));
        let r = handle_message(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}), &m)
            .await
            .unwrap();
        let tools = r["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], "approve");
        assert_eq!(
            tools[0]["inputSchema"]["required"],
            json!(["tool_name", "input"])
        );
    }

    #[tokio::test]
    async fn tools_call_returns_daemon_json_as_text() {
        let decision = json!({"behavior":"allow","updatedInput":{"file_path":"/x"}});
        let m = mock(Ok(decision.clone()));
        let r = handle_message(
            &json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{
                "name":"approve",
                "arguments":{"tool_name":"Write","input":{"file_path":"/x"}},
                "_meta":{"claudecode/toolUseId":"toolu_1"}}}),
            &m,
        )
        .await
        .unwrap();
        let text = r["result"]["content"][0]["text"].as_str().unwrap();
        assert_eq!(r["result"]["content"][0]["type"], "text");
        assert_eq!(serde_json::from_str::<Value>(text).unwrap(), decision);
        let seen = m.0.lock().unwrap();
        assert_eq!(seen[0]["tool_name"], "Write");
        assert_eq!(seen[0]["tool_use_id"], "toolu_1");
    }

    #[tokio::test]
    async fn tools_call_fails_closed() {
        let m = mock(Err("daemon unreachable".into()));
        let r = handle_message(
            &json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"approve","arguments":{"tool_name":"Bash","input":{}}}}),
            &m,
        )
        .await
        .unwrap();
        let text = r["result"]["content"][0]["text"].as_str().unwrap();
        let v: Value = serde_json::from_str(text).unwrap();
        assert_eq!(v["behavior"], "deny");
        assert!(v["message"].as_str().unwrap().contains("unreachable"));
        let r = handle_message(
            &json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"other","arguments":{}}}),
            &m,
        )
        .await
        .unwrap();
        assert_eq!(r["error"]["code"], -32602);
    }
}
