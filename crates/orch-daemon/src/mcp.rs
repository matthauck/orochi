//! `orch mcp-approve`: a minimal stdio MCP server (JSON-RPC 2.0, newline-delimited) exposing
//! `approve`, which forwards each call to the daemon's `POST /internal/permissions` long-poll and
//! returns the daemon's JSON verbatim as a text content block, plus the draft tools
//! (`draft_review`, `draft_reply`, `propose_push`, `propose_pr`) which POST to
//! `/internal/drafts`. The draft tools only create drafts; nothing they do leaves the machine.
//! `comment_reply` answers a diff line comment of the session's own task
//! (`POST /internal/comment-reply`); it writes only to orch's own state.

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
    /// Create a draft: `kind` is `review` | `reply` | `push` | `open_pr`, `args` the tool input.
    async fn draft(&self, kind: &str, args: Value) -> Result<Value, String>;
    /// Reply to a diff line comment: `args` = `{comment_id, body, resolve?}`.
    async fn comment_reply(&self, args: Value) -> Result<Value, String>;
}

/// MCP tool name for answering a diff line comment (pre-allowed like the draft tools).
pub const COMMENT_REPLY_TOOL: &str = "comment_reply";

/// MCP tool name -> draft kind.
pub const DRAFT_TOOL_KINDS: [(&str, &str); 4] = [
    ("draft_review", "review"),
    ("draft_reply", "reply"),
    ("propose_push", "push"),
    ("propose_pr", "open_pr"),
];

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

fn draft_tool_schemas() -> Vec<Value> {
    let pr = json!({"type": ["string", "object"], "description":
        "Optional. `owner/repo#N`; defaults to the PR this task is linked to."});
    vec![
        json!({
            "name": "draft_review",
            "description": "Propose a pull request review (summary plus inline comments). This only creates a DRAFT that the user reviews, edits and approves; nothing is posted. Use this instead of posting to the forge.",
            "inputSchema": {"type": "object", "properties": {
                "pr": pr,
                "event": {"type": "string", "enum": ["comment", "approve", "request_changes"]},
                "body": {"type": "string", "description": "Review summary (markdown)"},
                "comments": {"type": "array", "items": {"type": "object", "properties": {
                    "path": {"type": "string"},
                    "line": {"type": "integer", "minimum": 1},
                    "side": {"type": "string", "enum": ["left", "right"]},
                    "body": {"type": "string"}
                }, "required": ["path", "line", "body"]}}
            }, "required": ["event", "body"]}
        }),
        json!({
            "name": "draft_reply",
            "description": "Propose a reply on a pull request thread (or a conversation comment). Only creates a DRAFT for the user to approve; nothing is posted.",
            "inputSchema": {"type": "object", "properties": {
                "pr": pr,
                "body": {"type": "string"},
                "in_reply_to": {"type": "integer", "description": "Id of the review comment to reply to; omit for a conversation comment"}
            }, "required": ["body"]}
        }),
        json!({
            "name": "propose_push",
            "description": "Propose pushing this task's branch to origin. Commit your work locally first. Only creates a DRAFT showing the commits and diff summary; the user approves the actual push.",
            "inputSchema": {"type": "object", "properties": {}}
        }),
        json!({
            "name": "propose_pr",
            "description": "Propose opening a pull request for this task's branch. Only creates a DRAFT for the user to approve.",
            "inputSchema": {"type": "object", "properties": {
                "title": {"type": "string"},
                "body": {"type": "string"},
                "base": {"type": "string", "description": "Base branch; defaults to the repo's default branch"},
                "draft": {"type": "boolean", "description": "Open as a draft PR (default true)"}
            }, "required": ["title"]}
        }),
    ]
}

fn comment_reply_schema() -> Value {
    json!({
        "name": COMMENT_REPLY_TOOL,
        "description": "Reply to a diff line comment the user sent you (the `[c:<id>]` tokens in a \"Review comments on your changes (N):\" message; line numbers are as of the commit shown, so read the file there with `git show <commit>:<path>` if it has moved). The reply shows up under that comment in the user's diff view. Set `resolve` to true when the comment is fully addressed.",
        "inputSchema": {"type": "object", "properties": {
            "comment_id": {"type": "string", "description": "The id inside `[c:<id>]`"},
            "body": {"type": "string", "description": "Your reply (markdown)"},
            "resolve": {"type": "boolean", "description": "Also mark the comment thread resolved (default false)"}
        }, "required": ["comment_id", "body"]}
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
                "instructions": crate::worktrees::COMMENT_HELP,
            })
        }
        "ping" => json!({}),
        "tools/list" => {
            let mut tools = vec![tool_schema()];
            tools.extend(draft_tool_schemas());
            tools.push(comment_reply_schema());
            json!({ "tools": tools })
        }
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            if let Some((_, kind)) = DRAFT_TOOL_KINDS.iter().find(|(n, _)| *n == name) {
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let result = match approver.draft(kind, args).await {
                    Ok(v) => json!({"content": [{"type": "text", "text": v.to_string()}]}),
                    Err(e) => json!({"isError": true,
                        "content": [{"type": "text", "text": format!("draft not created: {e}")}]}),
                };
                return Some(json!({"jsonrpc": "2.0", "id": id, "result": result}));
            }
            if name == COMMENT_REPLY_TOOL {
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let result = match approver.comment_reply(args).await {
                    Ok(v) => json!({"content": [{"type": "text", "text": v.to_string()}]}),
                    Err(e) => json!({"isError": true,
                        "content": [{"type": "text", "text": format!("reply not created: {e}")}]}),
                };
                return Some(json!({"jsonrpc": "2.0", "id": id, "result": result}));
            }
            if name != "approve" {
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

    async fn draft(&self, kind: &str, args: Value) -> Result<Value, String> {
        let mut body = match args {
            Value::Object(o) => o,
            _ => return Err("arguments must be an object".into()),
        };
        body.insert("session_id".into(), json!(self.session_id));
        body.insert("kind".into(), json!(kind));
        self.post_internal("/internal/drafts", Value::Object(body))
            .await
    }

    async fn comment_reply(&self, args: Value) -> Result<Value, String> {
        let mut body = match args {
            Value::Object(o) => o,
            _ => return Err("arguments must be an object".into()),
        };
        body.insert("session_id".into(), json!(self.session_id));
        self.post_internal("/internal/comment-reply", Value::Object(body))
            .await
    }
}

impl HttpApprover {
    /// Short POST to another `/internal/*` endpoint of the same daemon.
    async fn post_internal(&self, path: &str, body: Value) -> Result<Value, String> {
        let resp = self
            .client
            .post(self.url.replace("/internal/permissions", path))
            .bearer_auth(&self.token)
            .timeout(std::time::Duration::from_secs(30))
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

/// Translate the daemon's permission answer into the JSON a `PermissionRequest` hook prints.
/// Fails closed: any error becomes a deny.
pub fn hook_permission_output(answer: Result<Value, String>) -> Value {
    let decision = match answer {
        // The daemon echoes the input back unchanged; a bare allow keeps the hook contract
        // minimal. Answered questions carry their answers.
        Ok(v) if v["behavior"] == "allow" && v["updatedInput"].get("answers").is_some() => {
            json!({"behavior": "allow", "updatedInput": v["updatedInput"]})
        }
        Ok(v) if v["behavior"] == "allow" => json!({"behavior": "allow"}),
        Ok(v) => json!({
            "behavior": "deny",
            "message": v["message"].as_str().unwrap_or("denied"),
        }),
        Err(e) => json!({"behavior": "deny", "message": format!("orch approval unavailable: {e}")}),
    };
    json!({"hookSpecificOutput": {"hookEventName": "PermissionRequest", "decision": decision}})
}

/// Entry point for `orch hook-permission`: the `PermissionRequest` hook of interactive
/// (`claude-tmux`) sessions, where `--permission-prompt-tool` does not apply. Reads the hook
/// input from stdin, asks the daemon (long-poll) and prints the hook decision JSON.
pub async fn hook_permission(
    session: String,
    daemon_url: String,
    token_file: &Path,
) -> anyhow::Result<()> {
    use tokio::io::AsyncReadExt;
    let mut raw = String::new();
    tokio::io::stdin().read_to_string(&mut raw).await?;
    let hook: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    let token = std::fs::read_to_string(token_file)
        .map(|t| t.trim().to_string())
        .unwrap_or_default();
    let approver = HttpApprover::new(&daemon_url, token, session);
    let answer = if hook["tool_name"].is_string() {
        approver
            .approve(json!({
                "tool_name": hook["tool_name"],
                "input": hook.get("tool_input").cloned().unwrap_or_else(|| json!({})),
            }))
            .await
    } else {
        Err("hook input has no tool_name".into())
    };
    println!("{}", hook_permission_output(answer));
    Ok(())
}

/// What `orch hook-worktree` prints for Claude Code's `WorktreeCreate` hook: the absolute path
/// of the worktree on stdout, one line, nothing else. `Err` becomes stderr + exit 1 (Claude
/// then reports the hook failure to the model).
pub fn worktree_create_output(answer: Result<Value, String>) -> Result<String, String> {
    let v = answer?;
    match v["path"].as_str() {
        Some(p) if p.starts_with('/') => Ok(p.to_string()),
        _ => Err("the daemon returned no worktree path".into()),
    }
}

/// Entry point for `orch hook-worktree create|remove`: the `WorktreeCreate` / `WorktreeRemove`
/// hooks installed in each clone's `.claude/settings.local.json` (stdin: Claude's hook JSON).
/// `session` is orch's session id (`ORCH_SESSION_ID`, set for sessions orch started); without
/// it the run is a plain `claude` session and Claude's own session id + cwd identify it.
///
/// `create` returns the path to print. It is never refused: daemon calls are retried, and if
/// the daemon still cannot help, a worktree is created locally with `git worktree add` so the
/// agent can carry on. `remove` never fails either (a release problem only keeps the slot).
pub async fn hook_worktree(
    action: &str,
    session: Option<String>,
    daemon_url: String,
    token_file: &Path,
) -> Result<String, String> {
    use tokio::io::AsyncReadExt;
    let mut raw = String::new();
    // A missing stdin is not fatal: Claude always sends one, tests may not.
    let _ = tokio::io::stdin().read_to_string(&mut raw).await;
    let hook: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    let token = std::fs::read_to_string(token_file)
        .map(|t| t.trim().to_string())
        .unwrap_or_default();
    let session = session.filter(|s| !s.is_empty());
    let cwd = hook["cwd"]
        .as_str()
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::current_dir().ok());
    let (endpoint, body) = match action {
        "create" => (
            "enter-worktree",
            json!({"session_id": session, "claude_session_id": hook["session_id"],
                   "cwd": cwd, "name": hook["name"]}),
        ),
        "remove" => (
            "exit-worktree",
            json!({"session_id": session, "claude_session_id": hook["session_id"],
                   "path": hook["worktree_path"]}),
        ),
        other => return Err(format!("unknown action {other:?} (create or remove)")),
    };
    let url = format!("{}/internal/{endpoint}", daemon_url.trim_end_matches('/'));
    let mut answer = Err(String::new());
    for attempt in 0..3u64 {
        if attempt > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(400 * attempt)).await;
        }
        answer = post_json(&url, &token, &body).await;
        if answer.is_ok() {
            break;
        }
    }
    if action == "remove" {
        if let Err(e) = answer {
            eprintln!("orch: could not release the worktree ({e}); it stays as it is");
        }
        return Ok(String::new());
    }
    match worktree_create_output(answer) {
        Ok(p) => Ok(p),
        Err(e) => {
            eprintln!("orch: the daemon could not provide a worktree ({e}); creating one locally");
            let cwd = cwd.ok_or_else(|| format!("{e}; and no working directory"))?;
            local_worktree(&cwd, hook["name"].as_str())
                .await
                .map_err(|e2| format!("{e}; local fallback failed: {e2}"))
        }
    }
}

/// Last resort for `WorktreeCreate`: `git worktree add -b <name>` next to the clone (under
/// `<root>/wt/` for an orch clone, else `<toplevel>/.claude/worktrees/`). Returns the path.
async fn local_worktree(cwd: &Path, name: Option<&str>) -> Result<String, String> {
    async fn git(cwd: &Path, args: &[&str]) -> Result<String, String> {
        let out = tokio::process::Command::new("git")
            .arg("-C")
            .arg(cwd)
            .args(args)
            .output()
            .await
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
    let slug: String = name
        .unwrap_or("worktree")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let leaf = format!("{}-{stamp}", slug.trim_matches('-'));
    let common = git(
        cwd,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await?;
    let common = std::path::PathBuf::from(common);
    let dir = match common.parent() {
        Some(root) if root.join("wt").is_dir() => root.join("wt"),
        _ => {
            let top = git(cwd, &["rev-parse", "--show-toplevel"]).await?;
            std::path::PathBuf::from(top)
                .join(".claude")
                .join("worktrees")
        }
    };
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("adhoc-{leaf}"));
    let p = path.to_string_lossy().into_owned();
    git(cwd, &["worktree", "add", "-b", &leaf, &p, "HEAD"]).await?;
    Ok(p)
}

async fn post_json(url: &str, token: &str, body: &Value) -> Result<Value, String> {
    let resp = reqwest::Client::new()
        .post(url)
        .bearer_auth(token)
        .json(body)
        .send()
        .await
        .map_err(|e| format!("daemon unreachable: {e}"))?;
    let status = resp.status();
    let v: Value = resp
        .json()
        .await
        .map_err(|e| format!("bad daemon response: {e}"))?;
    if !status.is_success() {
        return Err(v
            .pointer("/error/message")
            .and_then(Value::as_str)
            .unwrap_or("request failed")
            .to_string());
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[tokio::test]
    async fn local_worktree_fallback_creates_a_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let g = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(args)
                .status()
                .unwrap()
                .success();
            assert!(ok, "git {args:?}");
        };
        g(&["init", "-q"]);
        g(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "i",
        ]);
        let p = local_worktree(dir.path(), Some("My Spike")).await.unwrap();
        let p = std::path::PathBuf::from(p);
        assert!(p.join(".git").exists());
        assert!(
            p.starts_with(dir.path().join(".claude/worktrees"))
                || p.to_string_lossy().contains(".claude/worktrees")
        );
        assert!(p
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("adhoc-my-spike-"));
    }

    #[test]
    fn worktree_create_prints_only_the_path() {
        let ok = worktree_create_output(Ok(json!({"path": "/r/wt/01", "slot_name": "01"})));
        assert_eq!(ok.unwrap(), "/r/wt/01");
        assert!(worktree_create_output(Ok(json!({"path": "rel"}))).is_err());
        assert!(worktree_create_output(Ok(json!({}))).is_err());
        assert_eq!(
            worktree_create_output(Err("boom".into())).unwrap_err(),
            "boom"
        );
    }

    struct Mock(Mutex<Vec<Value>>, Result<Value, String>);

    #[async_trait]
    impl Approver for Mock {
        async fn approve(&self, args: Value) -> Result<Value, String> {
            self.0.lock().unwrap().push(args);
            self.1.clone()
        }
        async fn draft(&self, kind: &str, args: Value) -> Result<Value, String> {
            self.0
                .lock()
                .unwrap()
                .push(json!({"draft_kind": kind, "args": args}));
            self.1.clone()
        }
        async fn comment_reply(&self, args: Value) -> Result<Value, String> {
            self.0.lock().unwrap().push(json!({"comment_reply": args}));
            self.1.clone()
        }
    }

    fn mock(r: Result<Value, String>) -> Mock {
        Mock(Mutex::new(vec![]), r)
    }

    #[test]
    fn hook_output_allow_deny_and_fail_closed() {
        let allow = hook_permission_output(Ok(
            json!({"behavior": "allow", "updatedInput": {"command": "ls"}}),
        ));
        assert_eq!(
            allow["hookSpecificOutput"]["hookEventName"],
            "PermissionRequest"
        );
        assert_eq!(allow["hookSpecificOutput"]["decision"]["behavior"], "allow");
        assert!(allow["hookSpecificOutput"]["decision"]
            .get("updatedInput")
            .is_none());
        let deny = hook_permission_output(Ok(json!({"behavior": "deny", "message": "no"})));
        assert_eq!(deny["hookSpecificOutput"]["decision"]["message"], "no");
        let err = hook_permission_output(Err("boom".into()));
        assert_eq!(err["hookSpecificOutput"]["decision"]["behavior"], "deny");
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
        let names: Vec<_> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            [
                "approve",
                "draft_review",
                "draft_reply",
                "propose_push",
                "propose_pr",
                "comment_reply"
            ]
        );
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

    #[tokio::test]
    async fn draft_tools_forward_kind_and_args() {
        let m = mock(Ok(json!({"draft_id": "D1", "status": "pending"})));
        for (tool, kind) in DRAFT_TOOL_KINDS {
            let r = handle_message(
                &json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
                    "name": tool, "arguments": {"body": "x"}}}),
                &m,
            )
            .await
            .unwrap();
            assert!(r["result"]["isError"].is_null(), "{tool}");
            let text = r["result"]["content"][0]["text"].as_str().unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(text).unwrap()["draft_id"],
                "D1"
            );
            let seen = m.0.lock().unwrap();
            let last = seen.last().unwrap();
            assert_eq!(last["draft_kind"], kind);
            assert_eq!(last["args"]["body"], "x");
        }
        // Errors surface as tool errors, never as an approval.
        let m = mock(Err("409: nothing to push".into()));
        let r = handle_message(
            &json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"propose_push","arguments":{}}}),
            &m,
        )
        .await
        .unwrap();
        assert_eq!(r["result"]["isError"], true);
        assert!(r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("nothing to push"));
    }

    #[tokio::test]
    async fn comment_reply_forwards_args_and_surfaces_errors() {
        let m = mock(Ok(json!({"comment_id": "R1"})));
        let r = handle_message(
            &json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{
                "name": "comment_reply",
                "arguments": {"comment_id": "C1", "body": "done", "resolve": true}}}),
            &m,
        )
        .await
        .unwrap();
        assert!(r["result"]["isError"].is_null());
        {
            let seen = m.0.lock().unwrap();
            assert_eq!(seen[0]["comment_reply"]["comment_id"], "C1");
            assert_eq!(seen[0]["comment_reply"]["resolve"], true);
        }
        let m = mock(Err("404: not found".into()));
        let r = handle_message(
            &json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{
                "name": "comment_reply", "arguments": {"comment_id": "x", "body": "y"}}}),
            &m,
        )
        .await
        .unwrap();
        assert_eq!(r["result"]["isError"], true);
    }

    #[test]
    fn comment_reply_is_on_the_daemon_allowlist() {
        assert!(crate::drafts::is_draft_tool("mcp__orch__comment_reply"));
    }

    #[test]
    fn draft_tool_names_match_daemon_allowlist() {
        for (tool, _) in DRAFT_TOOL_KINDS {
            assert!(crate::drafts::is_draft_tool(&format!("mcp__orch__{tool}")));
        }
        // The draft tools plus `comment_reply`.
        assert_eq!(crate::drafts::DRAFT_TOOLS.len(), DRAFT_TOOL_KINDS.len() + 1);
        // `approve` itself must never be on the allowlist.
        assert!(!crate::drafts::is_draft_tool("mcp__orch__approve"));
    }
}
