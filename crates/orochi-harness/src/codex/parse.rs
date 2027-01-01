//! Codex app-server messages -> [`HarnessEvent`]s. Pure: no IO, so fixtures replay in tests.

use super::cmdpolicy::{asks_for_escalation, CommandPolicy, Verdict};
use super::pricing;
use super::protect::{canonical_prefix, Protected};
use crate::types::{result_summary, HarnessEvent, PermissionReply};
use orochi_core::{
    Decision, LimitWindow, PlanLimits, SubWorkEvent, SubWorkKind, SubWorkStatus, Usage,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;

const SUMMARY_MAX: usize = 500;

/// Turn bookkeeping the session handle shares with the translator.
#[derive(Debug, Default)]
pub struct TurnState {
    /// The turn currently running (`turn/started` .. `turn/completed`).
    pub active: Option<String>,
    /// The turn that completed last (guards a late `turn/start` response).
    pub last_done: Option<String>,
    /// The directory orochi's `enter_worktree` / `exit_worktree` tools moved the session to;
    /// later `turn/start`s carry it as `cwd`.
    pub cwd: Option<PathBuf>,
    /// Running subagent threads -> the turn running on them (what `stop_task` interrupts).
    pub child_turns: HashMap<String, String>,
    /// The model the thread runs (`thread/start`'s `result.model`), to price its tokens.
    pub model: Option<String>,
}

/// What kind of approval a server request is, to build its JSON-RPC response.
#[derive(Debug, Clone)]
pub enum ApprovalKind {
    Command,
    FileChange,
    /// `item/permissions/requestApproval`; holds the requested permission profile.
    Permissions(Value),
    /// `mcpServer/elicitation/request` asking to run an MCP tool.
    McpTool,
}

impl ApprovalKind {
    /// The JSON-RPC `result` for a decision. Deny is `decline` (the turn goes on and the model
    /// sees the refusal), never `cancel` (which would end the turn).
    pub fn response(&self, d: Decision) -> Value {
        let allow = d == Decision::Allow;
        match self {
            Self::Command | Self::FileChange => {
                json!({"decision": if allow { "accept" } else { "decline" }})
            }
            Self::McpTool => {
                json!({"action": if allow { "accept" } else { "decline" }, "content": null, "_meta": null})
            }
            Self::Permissions(requested) => {
                let granted = match (allow, requested) {
                    (true, Value::Object(m)) => Value::Object(
                        m.iter()
                            .filter(|(_, v)| !v.is_null())
                            .map(|(k, v)| (k.clone(), v.clone()))
                            .collect(),
                    ),
                    _ => json!({}),
                };
                json!({"permissions": granted, "scope": "turn"})
            }
        }
    }
}

/// What the translator wants done.
pub enum Out {
    Event(HarnessEvent),
    /// Answer a server request right away.
    Respond {
        id: Value,
        result: Value,
    },
    /// Refuse a server request (JSON-RPC error).
    Reject {
        id: Value,
        code: i64,
        message: String,
    },
    /// Answer a server request once the user decided.
    Await {
        id: Value,
        kind: ApprovalKind,
        rx: oneshot::Receiver<Decision>,
        /// Cancelled when Codex stops waiting (see [`Translator::cancel_approvals`]): the
        /// answer is then not sent.
        reply: PermissionReply,
    },
}

/// A subagent thread Codex spawned (`subAgentActivity`): its events share the connection with
/// the main thread's and are told apart by `threadId`.
#[derive(Debug)]
struct Child {
    /// The spawn call's item id: the `parent` of the child's tool calls and the `SubWork` id.
    spawn: String,
    tool_uses: u32,
    /// The child's latest finished message (its report when the turn ends).
    last_text: String,
}

pub struct Translator {
    /// Subagent threads by thread id.
    children: HashMap<String, Child>,
    cwd: PathBuf,
    auto_accept_edits: bool,
    turns: Arc<Mutex<TurnState>>,
    /// Items whose text arrived as deltas (so `item/completed` must not repeat it).
    streamed: HashSet<String>,
    /// fileChange item id -> its `changes` (path, kind, diff), for the approval prompt.
    edits: HashMap<String, Value>,
    /// Plan updates seen, to number the synthetic `todo_write` calls.
    plans: u64,
    turn_usage: Usage,
    context_window: Option<u64>,
    error_in_turn: bool,
    /// Files orochi acts on: an edit touching one is refused without asking.
    protected: Protected,
    /// Commands answered without asking (read-only, the user's `Bash` allow/deny rules).
    commands: Option<CommandPolicy>,
    /// Approvals Codex is waiting on, by JSON-RPC request id.
    approvals: HashMap<String, PermissionReply>,
}

impl Translator {
    pub fn new(cwd: PathBuf, auto_accept_edits: bool, turns: Arc<Mutex<TurnState>>) -> Self {
        Self {
            children: HashMap::new(),
            protected: Protected::default(),
            commands: None,
            approvals: HashMap::new(),
            cwd,
            auto_accept_edits,
            turns,
            streamed: HashSet::new(),
            edits: HashMap::new(),
            plans: 0,
            turn_usage: Usage::default(),
            context_window: None,
            error_in_turn: false,
        }
    }

    /// Refuse `fileChange` approvals for these paths (see [`Protected`]).
    pub fn with_protected(mut self, protected: Protected) -> Self {
        self.protected = protected;
        self
    }

    /// Answer command approvals that are read-only or covered by the user's rules (see
    /// [`CommandPolicy`]) without asking.
    pub fn with_command_policy(mut self, policy: CommandPolicy) -> Self {
        self.commands = Some(policy);
        self
    }

    /// Codex no longer waits for the approvals still open (the turn ended, the process is
    /// going away): tell whoever asks the user. Without it an interrupted turn would leave its
    /// prompt on screen for a question nobody reads the answer of.
    pub fn cancel_approvals(&mut self) {
        for (_, reply) in self.approvals.drain() {
            reply.cancel();
        }
    }

    /// Handle one server -> client message that has a `method` (a notification, or a request
    /// when it also has an `id`).
    pub fn handle(&mut self, msg: &Value) -> Vec<Out> {
        let Some(method) = msg.get("method").and_then(Value::as_str) else {
            return vec![];
        };
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        match msg.get("id") {
            Some(id) => self.request(id.clone(), method, &params),
            None => self.notification(method, &params),
        }
    }

    fn request(&mut self, id: Value, method: &str, p: &Value) -> Vec<Out> {
        match method {
            "item/commandExecution/requestApproval" => {
                if let Some(policy) = &self.commands {
                    // A sandbox-escalation request is always the user's call.
                    if let (false, Some(cmd)) = (asks_for_escalation(p), p["command"].as_str()) {
                        let cwd = p["cwd"]
                            .as_str()
                            .map(PathBuf::from)
                            .unwrap_or_else(|| self.cur_cwd());
                        match policy.evaluate(cmd, &cwd) {
                            Verdict::Allow(why) => {
                                tracing::debug!(%why, "auto-approved a codex command");
                                return vec![Out::Respond {
                                    id,
                                    result: ApprovalKind::Command.response(Decision::Allow),
                                }];
                            }
                            Verdict::Deny(rule) => {
                                tracing::warn!(%rule, command = cmd, "declined a codex command: matches a deny rule");
                                return vec![Out::Respond {
                                    id,
                                    result: ApprovalKind::Command.response(Decision::Deny),
                                }];
                            }
                            Verdict::Prompt => {}
                        }
                    }
                }
                let input = json!({
                    "command": display_command(&p["command"], &p["commandActions"]),
                    "cwd": p["cwd"],
                    "reason": p["reason"],
                });
                let item = approval_item_id(p);
                self.approval(id, ApprovalKind::Command, item, "Bash", input)
            }
            "item/fileChange/requestApproval" => {
                let item = str_of(p, "itemId");
                let changes = self.edits.get(&item).cloned().unwrap_or(Value::Null);
                let paths = change_paths(&changes);
                if let Some(hit) = paths
                    .iter()
                    .find(|x| self.protected.matches(&self.cur_cwd(), x))
                {
                    tracing::warn!(path = %hit, "refusing an edit of a protected path");
                    return vec![Out::Respond {
                        id,
                        result: ApprovalKind::FileChange.response(Decision::Deny),
                    }];
                }
                let inside = !paths.is_empty()
                    && p["grantRoot"].is_null()
                    && paths.iter().all(|x| inside_cwd(&self.cur_cwd(), x));
                if self.auto_accept_edits && inside {
                    return vec![Out::Respond {
                        id,
                        result: ApprovalKind::FileChange.response(Decision::Allow),
                    }];
                }
                let input = json!({
                    "file_path": paths.first(),
                    "paths": paths,
                    "changes": changes,
                    "reason": p["reason"],
                    "grant_root": p["grantRoot"],
                });
                self.approval(id, ApprovalKind::FileChange, item, "Edit", input)
            }
            "item/permissions/requestApproval" => {
                let input = json!({
                    "permissions": p["permissions"],
                    "reason": p["reason"],
                    "cwd": p["cwd"],
                });
                let kind = ApprovalKind::Permissions(p["permissions"].clone());
                self.approval(id, kind, str_of(p, "itemId"), "Permissions", input)
            }
            "item/tool/requestUserInput" => {
                tracing::warn!("codex asked the user for input; answering with none");
                vec![Out::Respond {
                    id,
                    result: json!({"answers": {}}),
                }]
            }
            "mcpServer/elicitation/request"
                if p["_meta"]["codex_approval_kind"] == "mcp_tool_call" =>
            {
                // Codex asking before it runs an MCP tool (`approval_mode = "prompt"`): the
                // same question claude's permission prompt asks, under claude's tool name.
                let tool = format!(
                    "mcp__{}__{}",
                    str_of(p, "serverName"),
                    str_of(&p["_meta"], "tool_name")
                );
                let input = p["_meta"]["tool_params"].clone();
                let key = format!("{}:{}", str_of(p, "turnId"), id);
                self.approval(id, ApprovalKind::McpTool, key, &tool, input)
            }
            "mcpServer/elicitation/request" => {
                tracing::warn!(server = %str_of(p, "serverName"), "mcp elicitation declined");
                vec![Out::Respond {
                    id,
                    result: json!({"action": "decline", "content": null, "_meta": null}),
                }]
            }
            other => {
                tracing::warn!(method = other, "unsupported codex server request");
                vec![Out::Reject {
                    id,
                    code: -32601,
                    message: format!("orochi does not handle `{other}`"),
                }]
            }
        }
    }

    fn approval(
        &mut self,
        id: Value,
        kind: ApprovalKind,
        item: String,
        tool: &str,
        input: Value,
    ) -> Vec<Out> {
        let (reply, rx) = PermissionReply::channel();
        self.approvals.insert(id.to_string(), reply.clone());
        vec![
            Out::Event(HarnessEvent::PermissionRequest {
                id: item,
                tool: tool.into(),
                input,
                reply: reply.clone(),
            }),
            Out::Await {
                id,
                kind,
                rx,
                reply,
            },
        ]
    }

    fn notification(&mut self, method: &str, p: &Value) -> Vec<Out> {
        let ev = |e| vec![Out::Event(e)];
        if let Some(thread) = p["threadId"].as_str() {
            if self.children.contains_key(thread) {
                return self.child_notification(thread.to_string(), method, p);
            }
        }
        match method {
            "turn/started" => {
                self.turn_usage = Usage::default();
                self.error_in_turn = false;
                if let Ok(mut t) = self.turns.lock() {
                    t.active = p["turn"]["id"].as_str().map(String::from);
                }
                vec![]
            }
            "item/started" => self.item_started(&p["item"]),
            "item/completed" => self.item_completed(&p["item"]),
            "item/agentMessage/delta" => {
                self.streamed.insert(str_of(p, "itemId"));
                ev(HarnessEvent::AssistantText {
                    delta: str_of(p, "delta"),
                })
            }
            "item/reasoning/textDelta" | "item/reasoning/summaryTextDelta" => {
                self.streamed.insert(str_of(p, "itemId"));
                ev(HarnessEvent::Thinking {
                    delta: str_of(p, "delta"),
                })
            }
            "turn/plan/updated" => self.plan_updated(p),
            "thread/tokenUsage/updated" => self.token_usage(&p["tokenUsage"]),
            "account/rateLimits/updated" => rate_limits(&p["rateLimits"])
                .map(|l| Out::Event(HarnessEvent::RateLimits(l)))
                .into_iter()
                .collect(),
            "error" => {
                if p["willRetry"].as_bool().unwrap_or(false) {
                    tracing::info!(msg = %p["error"]["message"], "codex will retry");
                    return vec![];
                }
                self.error_in_turn = true;
                let mut out = usage_limit(&p["error"]);
                out.push(Out::Event(HarnessEvent::Error {
                    message: error_message(&p["error"]),
                }));
                out
            }
            "serverRequest/resolved" => {
                // Answered, or withdrawn by Codex (an interrupt): drop the bookkeeping, and
                // cancel an open question so its prompt goes away.
                if let Some(reply) = self.approvals.remove(&p["requestId"].to_string()) {
                    reply.cancel();
                }
                vec![]
            }
            "turn/completed" => {
                self.cancel_approvals();
                self.turn_completed(&p["turn"])
            }
            // Informational: tracked by the daemon through other events, or not at all.
            "thread/started"
            | "thread/status/changed"
            | "thread/settings/updated"
            | "skills/changed"
            | "turn/diff/updated"
            | "item/autoApprovalReview/started"
            | "item/autoApprovalReview/completed"
            | "item/commandExecution/outputDelta"
            | "item/fileChange/outputDelta"
            | "mcpServer/startupStatus/updated" => vec![],
            "warning" | "guardianWarning" | "configWarning" | "deprecationNotice" => {
                tracing::warn!(method, params = %p, "codex warning");
                vec![]
            }
            _ => {
                tracing::trace!(method, "ignored codex notification");
                vec![]
            }
        }
    }

    /// A notification of a subagent's thread (see [`Child`]). Its tool calls become nested
    /// calls (`parent` = the spawn call), its messages `SubagentText`; its turn ending ends the
    /// sub-work. Deltas, usage and errors of the thread are not the session's own: ignored.
    fn child_notification(&mut self, thread: String, method: &str, p: &Value) -> Vec<Out> {
        let Some(child) = self.children.get_mut(&thread) else {
            return vec![];
        };
        let parent = child.spawn.clone();
        let ev = |e| Out::Event(e);
        match method {
            "turn/started" => {
                if let (Ok(mut t), Some(turn)) = (self.turns.lock(), p["turn"]["id"].as_str()) {
                    t.child_turns.insert(thread, turn.to_string());
                }
                vec![]
            }
            "item/started" => {
                let item = &p["item"];
                let Some((name, input)) = tool_use(item) else {
                    return vec![];
                };
                child.tool_uses += 1;
                let progress = SubWorkEvent::Progress {
                    id: parent.clone(),
                    tool_uses: Some(child.tool_uses),
                    current_tool: Some(name.clone()),
                };
                vec![
                    ev(HarnessEvent::ToolUse {
                        id: str_of(item, "id"),
                        name,
                        input,
                        parent: Some(parent),
                    }),
                    ev(HarnessEvent::SubWork(progress)),
                ]
            }
            "item/completed" => {
                let item = &p["item"];
                match item["type"].as_str().unwrap_or("") {
                    "agentMessage" => {
                        let text = str_of(item, "text");
                        if text.trim().is_empty() {
                            return vec![];
                        }
                        child.last_text = text.clone();
                        vec![ev(HarnessEvent::SubagentText {
                            parent,
                            text,
                            thinking: false,
                        })]
                    }
                    "reasoning" => {
                        let text = item["summary"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join("\n");
                        if text.trim().is_empty() {
                            return vec![];
                        }
                        vec![ev(HarnessEvent::SubagentText {
                            parent,
                            text,
                            thinking: true,
                        })]
                    }
                    _ => tool_result(item)
                        .map(|(ok, summary)| {
                            ev(HarnessEvent::ToolResult {
                                id: str_of(item, "id"),
                                ok,
                                summary,
                                parent: Some(parent),
                            })
                        })
                        .into_iter()
                        .collect(),
                }
            }
            "turn/completed" => {
                let turn = &p["turn"];
                let status = turn["status"].as_str().unwrap_or("completed");
                let (end, ok) = match status {
                    "interrupted" => (SubWorkStatus::Stopped, false),
                    "failed" => (SubWorkStatus::Failed, false),
                    _ => (SubWorkStatus::Done, true),
                };
                // The report: the turn's last message (the summary view carries it).
                let report = turn["items"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|i| i["type"] == "agentMessage")
                    .filter_map(|i| i["text"].as_str())
                    .next_back()
                    .map(String::from)
                    .unwrap_or_else(|| std::mem::take(&mut child.last_text));
                let summary = match (report.trim().is_empty(), status) {
                    (_, "interrupted") => "interrupted".to_string(),
                    (false, _) => result_summary(&report, SUMMARY_MAX),
                    (true, "completed") => "completed".to_string(),
                    (true, s) => s.to_string(),
                };
                // A later turn of the same thread (a follow-up message) is not tracked.
                self.children.remove(&thread);
                if let Ok(mut t) = self.turns.lock() {
                    t.child_turns.remove(&thread);
                }
                vec![
                    ev(HarnessEvent::SubWork(SubWorkEvent::Ended {
                        id: parent.clone(),
                        status: end,
                    })),
                    ev(HarnessEvent::ToolResult {
                        id: parent,
                        ok,
                        summary,
                        parent: None,
                    }),
                ]
            }
            _ => vec![],
        }
    }

    /// A subagent was spawned (`subAgentActivity` `started`): the `Agent` call claude's clients
    /// know, plus the sub-work entry and its handle (the child thread id, for `stop_task`).
    fn spawned(&mut self, item: &Value) -> Vec<Out> {
        let (id, thread) = (str_of(item, "id"), str_of(item, "agentThreadId"));
        if thread.is_empty() || self.children.contains_key(&thread) {
            return vec![];
        }
        let path = str_of(item, "agentPath");
        let name = path.rsplit('/').find(|s| !s.is_empty()).unwrap_or("agent");
        let model = item["model"].as_str().map(String::from);
        self.children.insert(
            thread.clone(),
            Child {
                spawn: id.clone(),
                tool_uses: 0,
                last_text: String::new(),
            },
        );
        vec![
            Out::Event(HarnessEvent::ToolUse {
                id: id.clone(),
                name: "Agent".into(),
                input: json!({"description": name, "subagent_type": model,
                              "agent_path": path, "agent_id": thread}),
                parent: None,
            }),
            // Codex subagents run on their own thread: they go on when the parent's turn ends.
            Out::Event(HarnessEvent::SubWork(SubWorkEvent::Started {
                id: id.clone(),
                kind: SubWorkKind::Subagent,
                label: name.to_string(),
                detail: model,
                backgrounded: true,
            })),
            Out::Event(HarnessEvent::SubWork(SubWorkEvent::TaskRef {
                id,
                task_ref: thread,
            })),
        ]
    }

    fn item_started(&mut self, item: &Value) -> Vec<Out> {
        if item["type"] == "subAgentActivity" {
            return if item["kind"] == "started" {
                self.spawned(item)
            } else {
                vec![]
            };
        }
        let id = str_of(item, "id");
        if item["type"] == "fileChange" {
            self.edits.insert(id.clone(), item["changes"].clone());
        }
        match tool_use(item) {
            Some((name, input)) => vec![Out::Event(HarnessEvent::ToolUse {
                id,
                name,
                input,
                parent: None,
            })],
            None => vec![],
        }
    }

    fn item_completed(&mut self, item: &Value) -> Vec<Out> {
        let id = str_of(item, "id");
        match item["type"].as_str().unwrap_or("") {
            "agentMessage" => {
                let text = str_of(item, "text");
                let end = Out::Event(HarnessEvent::BlockEnd);
                if self.streamed.remove(&id) {
                    return vec![end];
                }
                if text.is_empty() {
                    return vec![];
                }
                vec![Out::Event(HarnessEvent::AssistantText { delta: text }), end]
            }
            "reasoning" => {
                if self.streamed.remove(&id) {
                    return vec![];
                }
                let text = item["summary"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n");
                // An empty delta still marks that the model thought.
                vec![Out::Event(HarnessEvent::Thinking { delta: text })]
            }
            _ => {
                self.edits.remove(&id);
                self.note_worktree_move(item);
                match tool_result(item) {
                    Some((ok, summary)) => vec![Out::Event(HarnessEvent::ToolResult {
                        id,
                        ok,
                        summary,
                        parent: None,
                    })],
                    None => vec![],
                }
            }
        }
    }

    /// Codex's own plan, as the `todo_write` call the clients already turn into the task's
    /// list (`pending` / `inProgress` / `completed` -> `pending` / `in_progress` / `completed`).
    fn plan_updated(&mut self, p: &Value) -> Vec<Out> {
        let todos: Vec<Value> = p["plan"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| {
                let step = s["step"].as_str()?.trim();
                let status = match s["status"].as_str().unwrap_or("pending") {
                    "completed" => "completed",
                    "inProgress" | "in_progress" => "in_progress",
                    _ => "pending",
                };
                (!step.is_empty()).then(|| json!({"content": step, "status": status}))
            })
            .collect();
        self.plans += 1;
        let id = format!("plan-{}-{}", str_of(p, "turnId"), self.plans);
        vec![
            Out::Event(HarnessEvent::ToolUse {
                id: id.clone(),
                name: "mcp__orochi__todo_write".into(),
                input: json!({"todos": todos}),
                parent: None,
            }),
            Out::Event(HarnessEvent::ToolResult {
                id,
                ok: true,
                summary: "plan updated".into(),
                parent: None,
            }),
        ]
    }

    /// The directory the session works in now (the launch cwd until a worktree tool moved it).
    fn cur_cwd(&self) -> PathBuf {
        self.turns
            .lock()
            .ok()
            .and_then(|t| t.cwd.clone())
            .unwrap_or_else(|| self.cwd.clone())
    }

    /// A finished `enter_worktree` / `exit_worktree` call of orochi's MCP server names the
    /// directory the session works in from now on (`{"cwd": ...}` in its JSON result). Codex
    /// has no worktree tool of its own, so the next `turn/start` moves the thread there.
    fn note_worktree_move(&self, item: &Value) {
        if item["type"] != "mcpToolCall"
            || item["status"] != "completed"
            || item["server"] != super::protect::MCP_SERVER_NAME
            || !matches!(
                item["tool"].as_str(),
                Some("enter_worktree" | "exit_worktree")
            )
        {
            return;
        }
        let cwd = item["result"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| c["text"].as_str())
            .find_map(|t| serde_json::from_str::<Value>(t).ok())
            .and_then(|v| v["cwd"].as_str().map(PathBuf::from))
            .or_else(|| {
                item["result"]["structuredContent"]["cwd"]
                    .as_str()
                    .map(PathBuf::from)
            });
        if let (Some(cwd), Ok(mut t)) = (cwd, self.turns.lock()) {
            t.cwd = Some(cwd);
        }
    }

    fn token_usage(&mut self, u: &Value) -> Vec<Out> {
        let last = &u["last"];
        let n = |k: &str| last[k].as_u64().unwrap_or(0);
        let cached = n("cachedInputTokens");
        let input = n("inputTokens").saturating_sub(cached);
        let model = self.turns.lock().ok().and_then(|t| t.model.clone());
        // An API list-price estimate; 0 for a model the price table does not know.
        let cost_usd = model
            .and_then(|m| pricing::cost_usd(&m, input, cached, n("outputTokens")))
            .unwrap_or(0.0);
        self.turn_usage.add(&Usage {
            input_tokens: input,
            output_tokens: n("outputTokens"),
            cache_read_tokens: cached,
            cache_creation_tokens: n("cacheWriteInputTokens"),
            cost_usd,
        });
        self.context_window = u["modelContextWindow"].as_u64().or(self.context_window);
        vec![Out::Event(HarnessEvent::Context {
            tokens: last["inputTokens"].as_u64(),
            window: self.context_window,
        })]
    }

    fn turn_completed(&mut self, turn: &Value) -> Vec<Out> {
        let id = str_of(turn, "id");
        if let Ok(mut t) = self.turns.lock() {
            t.active = None;
            t.last_done = Some(id.clone());
        }
        let status = turn["status"].as_str().unwrap_or("completed");
        let mut out = Vec::new();
        let stop_reason = match status {
            "interrupted" => {
                out.push(Out::Event(HarnessEvent::Checkpoint { uuid: id }));
                "aborted_streaming"
            }
            // No checkpoint for a failed turn: forking at one was never verified live (a
            // failure cannot be provoked on demand), and a usage-limit / auth failure leaves
            // nothing worth forking at.
            "failed" => {
                if !self.error_in_turn {
                    out.extend(usage_limit(&turn["error"]));
                    out.push(Out::Event(HarnessEvent::Error {
                        message: error_message(&turn["error"]),
                    }));
                }
                "error"
            }
            _ => {
                out.push(Out::Event(HarnessEvent::Checkpoint { uuid: id }));
                "end_turn"
            }
        };
        out.push(Out::Event(HarnessEvent::TurnEnd {
            stop_reason: stop_reason.into(),
            usage: std::mem::take(&mut self.turn_usage),
        }));
        out
    }
}

fn str_of(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}

/// Every path the changes touch: each file, and where a moved one goes.
fn change_paths(changes: &Value) -> Vec<String> {
    changes
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|c| [&c["path"], &c["kind"]["move_path"]])
        .filter_map(|p| p.as_str().map(String::from))
        .collect()
}

fn approval_item_id(p: &Value) -> String {
    p["approvalId"]
        .as_str()
        .or_else(|| p["itemId"].as_str())
        .unwrap_or("")
        .to_string()
}

/// `UsageLimit` for a turn error whose `codexErrorInfo` is `usageLimitExceeded`. The reset time is not in the error (only in its prose), so
/// the daemon takes it from the rate-limit windows.
fn usage_limit(e: &Value) -> Vec<Out> {
    if e["codexErrorInfo"].as_str() == Some("usageLimitExceeded") {
        vec![Out::Event(HarnessEvent::UsageLimit { resets_at: None })]
    } else {
        Vec::new()
    }
}

/// What the user sees when Codex has no login (see [`is_unauthorized`]).
pub const SIGNED_OUT_MESSAGE: &str =
    "Codex isn't signed in \u{2014} sign in from the Codex login dialog or run `codex login`";

/// The error is a missing or rejected login: `codexErrorInfo` is `unauthorized` or carries an
/// HTTP 401 (`{"responseStreamDisconnected": {"httpStatusCode": 401}}`, which is how a signed-out
/// app-server fails: `thread/start` works, the first turn then gets 401 from the API).
fn is_unauthorized(e: &Value) -> bool {
    let info = &e["codexErrorInfo"];
    info.as_str() == Some("unauthorized")
        || info.as_object().is_some_and(|m| {
            m.values()
                .any(|v| v["httpStatusCode"].as_u64() == Some(401))
        })
}

fn error_message(e: &Value) -> String {
    if is_unauthorized(e) {
        return SIGNED_OUT_MESSAGE.to_string();
    }
    let m = e["message"].as_str().unwrap_or("codex error");
    match e["additionalDetails"].as_str() {
        Some(d) if !d.is_empty() => format!("{m}: {d}"),
        _ => m.to_string(),
    }
}

/// Is `path` inside the session's workspace `cwd`, both as written and where it really leads?
/// Symlinks are followed, so a link in the workspace does not bring what it points at with it.
/// `cwd` may itself be reached through a link (macOS `/tmp`). `..` is refused outright.
fn inside_cwd(cwd: &Path, path: &str) -> bool {
    let p = Path::new(path);
    if !p.is_absolute() || p.components().any(|c| c == std::path::Component::ParentDir) {
        return false;
    }
    let (Some(root), Some(real)) = (canonical_prefix(cwd), canonical_prefix(p)) else {
        return false;
    };
    (p.starts_with(cwd) || p.starts_with(&root)) && real.starts_with(&root)
}

/// The command as the model wrote it: Codex runs `bash -lc "<cmd>"`, and when its parse of
/// the command is a single action that action's text is the unwrapped command.
fn display_command(command: &Value, actions: &Value) -> Value {
    match actions.as_array().map(Vec::as_slice) {
        Some([one]) if one["command"].is_string() => one["command"].clone(),
        _ => command.clone(),
    }
}

/// `(name, input)` of the tool call an item starts, for the items that are tool calls.
pub fn tool_use(item: &Value) -> Option<(String, Value)> {
    let s = |k: &str| item[k].as_str().unwrap_or("");
    Some(match item["type"].as_str()? {
        "commandExecution" => {
            let command = display_command(&item["command"], &item["commandActions"]);
            (
                "Bash".into(),
                json!({"command": command, "cwd": item["cwd"]}),
            )
        }
        "fileChange" => {
            let first = item["changes"][0]["path"].clone();
            (
                "Edit".into(),
                json!({"file_path": first, "changes": item["changes"]}),
            )
        }
        "mcpToolCall" => (
            format!("mcp__{}__{}", s("server"), s("tool")),
            item["arguments"].clone(),
        ),
        "dynamicToolCall" => (s("tool").to_string(), item["arguments"].clone()),
        "webSearch" => ("WebSearch".into(), json!({"query": item["query"]})),
        "imageView" => ("ImageView".into(), json!({"path": item["path"]})),
        // wait / close_agent / ... (spawning is a `subAgentActivity`, see `Translator::spawned`).
        "collabAgentToolCall" => (
            format!("collab__{}", s("tool")),
            json!({"prompt": item["prompt"], "model": item["model"],
                   "receivers": item["receiverThreadIds"]}),
        ),
        _ => return None,
    })
}

/// `(ok, summary)` of a finished tool-call item.
pub fn tool_result(item: &Value) -> Option<(bool, String)> {
    let status = item["status"].as_str().unwrap_or("completed");
    let done = status == "completed";
    Some(match item["type"].as_str()? {
        "commandExecution" => {
            let code = item["exitCode"].as_i64();
            let ok = done && code.unwrap_or(0) == 0;
            let out = item["aggregatedOutput"].as_str().unwrap_or("");
            let summary = if out.trim().is_empty() {
                match (done, code) {
                    (true, Some(c)) => format!("exit code {c}"),
                    _ => status.to_string(),
                }
            } else {
                result_summary(out, SUMMARY_MAX)
            };
            (ok, summary)
        }
        "fileChange" => {
            let n = item["changes"].as_array().map_or(0, Vec::len);
            let summary = if done {
                format!("applied {n} file change(s)")
            } else {
                status.to_string()
            };
            (done, summary)
        }
        "mcpToolCall" => {
            let text = if let Some(e) = item["error"]["message"].as_str() {
                e.to_string()
            } else {
                let parts: Vec<&str> = item["result"]["content"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c["text"].as_str())
                    .collect();
                if parts.is_empty() {
                    item["result"]["structuredContent"].to_string()
                } else {
                    parts.join("\n")
                }
            };
            (done, result_summary(&text, SUMMARY_MAX))
        }
        "dynamicToolCall" => {
            let text: Vec<&str> = item["contentItems"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| c["text"].as_str())
                .collect();
            let ok = item["success"].as_bool().unwrap_or(done);
            (ok, result_summary(&text.join("\n"), SUMMARY_MAX))
        }
        "webSearch" | "imageView" => (true, String::new()),
        "collabAgentToolCall" => (done, status.to_string()),
        _ => return None,
    })
}

/// A rate-limit snapshot as orochi windows, each with its real length (`windowDurationMins`)
/// so clients can label it (5h, weekly, monthly: Codex plans mix them). `None` when the
/// snapshot carries no window.
pub fn rate_limits(s: &Value) -> Option<PlanLimits> {
    let reached = !s["rateLimitReachedType"].is_null();
    let mut out = PlanLimits {
        five_hour: None,
        seven_day: None,
        windows: Vec::new(),
        using_overage: false,
        updated_at: orochi_core::now(),
    };
    for key in ["primary", "secondary"] {
        let w = &s[key];
        let (Some(used), Some(resets)) = (w["usedPercent"].as_f64(), w["resetsAt"].as_i64()) else {
            continue;
        };
        let Some(resets_at) = chrono::DateTime::from_timestamp(resets, 0) else {
            continue;
        };
        out.windows.push(LimitWindow {
            utilization: (used / 100.0).clamp(0.0, 1.0),
            resets_at,
            status: if reached || used >= 100.0 {
                "rejected".into()
            } else {
                "allowed".into()
            },
            duration_mins: w["windowDurationMins"].as_u64(),
        });
    }
    // Shortest window first, as claude's gauge lists 5-hour before weekly.
    out.windows
        .sort_by_key(|w| w.duration_mins.unwrap_or(u64::MAX));
    (!out.windows.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limit_windows_keep_their_duration_and_reset() {
        let snap = serde_json::json!({
            "primary": {"usedPercent": 42.0, "windowDurationMins": 43200, "resetsAt": 1_800_000_000},
            "secondary": {"usedPercent": 100, "windowDurationMins": 300, "resetsAt": 1_799_990_000},
            "rateLimitReachedType": null,
        });
        let l = rate_limits(&snap).unwrap();
        assert!(l.five_hour.is_none() && l.seven_day.is_none());
        // Shortest first, whatever the primary/secondary order.
        let d: Vec<_> = l.windows.iter().map(|w| w.duration_mins).collect();
        assert_eq!(d, [Some(300), Some(43200)]);
        assert_eq!(l.windows[0].status, "rejected");
        assert_eq!(l.windows[1].utilization, 0.42);
        assert_eq!(l.windows[1].resets_at.timestamp(), 1_800_000_000);
        // Only the exhausted window blocks.
        let now = chrono::DateTime::from_timestamp(1_799_900_000, 0).unwrap();
        assert_eq!(
            l.blocked_until(now).map(|t| t.timestamp()),
            Some(1_799_990_000)
        );
        assert!(rate_limits(&serde_json::json!({"primary": null})).is_none());
    }

    fn kinds(out: &[Out]) -> Vec<&'static str> {
        out.iter()
            .map(|o| match o {
                Out::Event(HarnessEvent::UsageLimit { .. }) => "usage_limit",
                Out::Event(HarnessEvent::Error { .. }) => "error",
                Out::Event(HarnessEvent::TurnEnd { .. }) => "turn_end",
                _ => "other",
            })
            .collect()
    }

    #[test]
    fn a_signed_out_failure_says_to_sign_in() {
        let mut tr = translator(false, &[]);
        let err = json!({"message": "Reconnecting... 5/5",
            "codexErrorInfo": {"responseStreamDisconnected": {"httpStatusCode": 401}},
            "additionalDetails": "unexpected status 401 Unauthorized"});
        let out = tr.handle(&json!({"method": "error",
            "params": {"error": err, "willRetry": false, "threadId": "th", "turnId": "t1"}}));
        assert!(
            matches!(&out[..], [Out::Event(HarnessEvent::Error { message })]
            if message == SIGNED_OUT_MESSAGE)
        );
        assert!(is_unauthorized(&json!({"codexErrorInfo": "unauthorized"})));
        assert!(!is_unauthorized(
            &json!({"codexErrorInfo": {"responseStreamDisconnected": {"httpStatusCode": 500}}})
        ));
    }

    #[test]
    fn a_usage_limit_error_is_tagged_once_per_turn() {
        let err = json!({"message": "You've hit your usage limit. Try again at 3:00 PM.",
            "codexErrorInfo": "usageLimitExceeded", "additionalDetails": null});
        // Via the `error` notification, then the failed `turn/completed` that repeats it.
        let mut tr = translator(false, &[]);
        tr.handle(&json!({"method": "turn/started", "params": {"turn": {"id": "t1"}}}));
        let a = tr.handle(&json!({"method": "error",
            "params": {"error": err, "willRetry": false, "threadId": "th", "turnId": "t1"}}));
        assert_eq!(kinds(&a), ["usage_limit", "error"]);
        let b = tr.handle(&json!({"method": "turn/completed",
            "params": {"turn": {"id": "t1", "status": "failed", "error": err}}}));
        assert_eq!(kinds(&b), ["turn_end"]);
        // Only the failed turn carries it: still tagged, before the error.
        let mut tr = translator(false, &[]);
        tr.handle(&json!({"method": "turn/started", "params": {"turn": {"id": "t2"}}}));
        let c = tr.handle(&json!({"method": "turn/completed",
            "params": {"turn": {"id": "t2", "status": "failed", "error": err}}}));
        assert_eq!(kinds(&c), ["usage_limit", "error", "turn_end"]);
        // Other failures are plain errors.
        let mut tr = translator(false, &[]);
        let d = tr.handle(&json!({"method": "error", "params": {"willRetry": false,
            "error": {"message": "boom", "codexErrorInfo": "serverOverloaded"}}}));
        assert_eq!(kinds(&d), ["error"]);
    }

    fn translator(auto_accept: bool, protected: &[&str]) -> Translator {
        let p: Vec<String> = protected.iter().map(|s| s.to_string()).collect();
        Translator::new(
            PathBuf::from("/r/wt/01"),
            auto_accept,
            Arc::new(Mutex::new(TurnState::default())),
        )
        .with_protected(Protected::new(&p))
    }

    fn file_change(tr: &mut Translator, paths: &[&str]) -> Vec<Out> {
        let changes: Vec<Value> = paths
            .iter()
            .map(|p| json!({"path": p, "kind": {"type": "update"}, "diff": ""}))
            .collect();
        tr.handle(&json!({"method": "item/started", "params": {
            "item": {"type": "fileChange", "id": "i1", "changes": changes, "status": "inProgress"}}}));
        tr.handle(
            &json!({"id": 7, "method": "item/fileChange/requestApproval",
            "params": {"itemId": "i1", "threadId": "t", "turnId": "u", "grantRoot": null}}),
        )
    }

    fn worktree_call(tool: &str, server: &str, text: &str, status: &str) -> Value {
        json!({"method": "item/completed", "params": {"item": {
            "type": "mcpToolCall", "id": "m1", "server": server, "tool": tool, "status": status,
            "arguments": {}, "result": {"content": [{"type": "text", "text": text}]}}}})
    }

    #[test]
    fn token_usage_is_priced_by_the_threads_model() {
        let usage = |input: u64, cached: u64, output: u64| {
            json!({"method": "thread/tokenUsage/updated", "params": {"threadId": "t", "turnId": "u",
                "tokenUsage": {"modelContextWindow": 400_000, "last": {
                    "inputTokens": input, "cachedInputTokens": cached, "outputTokens": output}}}})
        };
        let done = json!({"method": "turn/completed", "params": {"threadId": "t",
            "turn": {"id": "u", "status": "completed"}}});
        let cost = |out: Vec<Out>| {
            out.into_iter()
                .find_map(|o| match o {
                    Out::Event(HarnessEvent::TurnEnd { usage, .. }) => Some(usage),
                    _ => None,
                })
                .unwrap()
        };
        let turns = Arc::new(Mutex::new(TurnState::default()));
        let mut tr = Translator::new(PathBuf::from("/r"), false, turns.clone());

        // gpt-5.6-terra: $2 fresh input, $0.20 cached, $12 output per 1M; two requests.
        turns.lock().unwrap().model = Some("gpt-5.6-terra".into());
        tr.handle(&usage(150_000, 50_000, 10_000));
        tr.handle(&usage(1_000_000, 0, 0));
        let u = cost(tr.handle(&done));
        assert_eq!(u.input_tokens, 1_100_000);
        assert_eq!(u.cache_read_tokens, 50_000);
        // 0.2 + 0.01 + 0.12, then 1M input over 272k at the long-context $4.
        assert!((u.cost_usd - (0.33 + 4.0)).abs() < 1e-9, "{}", u.cost_usd);

        // A model the price table does not know: tokens, no dollars.
        turns.lock().unwrap().model = Some("gpt-reserve".into());
        tr.handle(&usage(1000, 0, 100));
        let u = cost(tr.handle(&done));
        assert_eq!((u.input_tokens, u.cost_usd), (1000, 0.0));
    }

    #[test]
    fn a_worktree_tool_result_moves_the_session_and_protection_follows() {
        let turns = Arc::new(Mutex::new(TurnState::default()));
        let p = vec!["/r/wt/*/.git".to_string()];
        let mut tr = Translator::new(PathBuf::from("/r"), false, turns.clone())
            .with_protected(Protected::new(&p));
        let enter = |tr: &mut Translator, t: &str, s: &str| {
            tr.handle(&worktree_call("enter_worktree", "orochi", t, s))
        };
        // Not ours, not finished, or not JSON: no move.
        tr.handle(&worktree_call(
            "enter_worktree",
            "other",
            r#"{"cwd":"/x"}"#,
            "completed",
        ));
        enter(&mut tr, r#"{"cwd":"/r/wt/03"}"#, "failed");
        enter(&mut tr, "no json", "completed");
        assert_eq!(turns.lock().unwrap().cwd, None);
        enter(
            &mut tr,
            r#"{"path":"/r/wt/03","cwd":"/r/wt/03"}"#,
            "completed",
        );
        assert_eq!(turns.lock().unwrap().cwd, Some(PathBuf::from("/r/wt/03")));
        // A relative `.git` now resolves against the new directory.
        assert!(tr.protected.matches(&tr.cur_cwd(), ".git"));
        tr.handle(&worktree_call(
            "exit_worktree",
            "orochi",
            r#"{"cwd":"/r"}"#,
            "completed",
        ));
        assert_eq!(turns.lock().unwrap().cwd, Some(PathBuf::from("/r")));
    }

    #[test]
    fn an_edit_of_a_protected_path_is_declined_without_asking() {
        let mut tr = translator(false, &["/r/.orochi/**", "/r/.git"]);
        let out = file_change(&mut tr, &["/r/wt/01/a.rs", "/r/.orochi/repo.toml"]);
        match out.as_slice() {
            [Out::Respond { id, result }] => {
                assert_eq!(id, &json!(7));
                assert_eq!(result, &json!({"decision": "decline"}));
            }
            _ => panic!("expected an immediate decline"),
        }
        assert!(tr.approvals.is_empty());
    }

    #[test]
    fn an_edit_elsewhere_still_asks_and_acceptedits_still_accepts() {
        let mut tr = translator(false, &["/r/.orochi/**"]);
        let out = file_change(&mut tr, &["/r/wt/01/a.rs"]);
        assert!(matches!(
            out.as_slice(),
            [
                Out::Event(HarnessEvent::PermissionRequest { .. }),
                Out::Await { .. }
            ]
        ));
        let mut tr = translator(true, &["/r/.orochi/**"]);
        let out = file_change(&mut tr, &["/r/wt/01/a.rs"]);
        assert!(matches!(out.as_slice(), [Out::Respond { result, .. }]
            if result == &json!({"decision": "accept"})));
        // acceptEdits never waves a protected path through.
        let out = file_change(&mut tr, &["/r/.orochi/AGENTS.md"]);
        assert!(matches!(out.as_slice(), [Out::Respond { result, .. }]
            if result == &json!({"decision": "decline"})));
    }

    #[test]
    fn acceptedits_follows_links_out_of_the_workspace() {
        use std::os::unix::fs::symlink;
        let t = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(t.path()).unwrap();
        let (ws, out) = (root.join("ws"), root.join("out"));
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("there"), "").unwrap();
        symlink(&out, ws.join("dir")).unwrap();
        symlink(out.join("there"), ws.join("file")).unwrap();
        symlink(out.join("not-yet"), ws.join("dangling")).unwrap();
        symlink("../out/not-yet", ws.join("dangling-rel")).unwrap();
        symlink(ws.join("src"), ws.join("within")).unwrap();
        // The session may reach its workspace through a link too.
        let cwd = root.join("cwd");
        symlink(&ws, &cwd).unwrap();
        for base in [&ws, &cwd] {
            for ok in ["a.rs", "src/a.rs", "new/dir/a.rs", "within/a.rs"] {
                let p = base.join(ok);
                assert!(inside_cwd(&cwd, p.to_str().unwrap()), "{p:?}");
            }
            for no in [
                "dir/a.rs",
                "dir/new/a.rs",
                "file",
                "dangling",
                "dangling-rel",
            ] {
                let p = base.join(no);
                assert!(!inside_cwd(&cwd, p.to_str().unwrap()), "{p:?}");
            }
        }
        assert!(!inside_cwd(&cwd, out.join("a").to_str().unwrap()));
        assert!(!inside_cwd(&cwd, "src/a.rs"));
    }

    #[test]
    fn a_move_is_judged_by_where_it_goes_too() {
        let change = |to: &str| {
            json!([{"path": "/r/wt/01/a.rs", "diff": "",
                "kind": {"type": "update", "move_path": to}}])
        };
        let ask = |tr: &mut Translator, to: &str| {
            tr.handle(&json!({"method": "item/started", "params": {"item": {
                "type": "fileChange", "id": "i1", "changes": change(to),
                "status": "inProgress"}}}));
            tr.handle(
                &json!({"id": 7, "method": "item/fileChange/requestApproval",
                "params": {"itemId": "i1", "threadId": "t", "turnId": "u", "grantRoot": null}}),
            )
        };
        let out = ask(&mut translator(true, &["/r/.orochi/**"]), "/r/.orochi/x");
        assert!(matches!(out.as_slice(), [Out::Respond { result, .. }]
            if result == &json!({"decision": "decline"})));
        let out = ask(&mut translator(true, &[]), "/elsewhere/a.rs");
        assert!(matches!(
            out.first(),
            Some(Out::Event(HarnessEvent::PermissionRequest { .. }))
        ));
        let out = ask(&mut translator(true, &[]), "/r/wt/01/b.rs");
        assert!(matches!(out.as_slice(), [Out::Respond { result, .. }]
            if result == &json!({"decision": "accept"})));
    }

    #[test]
    fn a_read_only_command_reaching_outside_the_session_reaches_the_user() {
        let t = tempfile::tempdir().unwrap();
        let ws = t.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let policy = CommandPolicy {
            user_dir: t.path().join("user"),
            trusted: true,
            scope: super::super::readpaths::ReadScope::new(std::slice::from_ref(&ws), |_| None),
        };
        let mut tr = translator(false, &[]).with_command_policy(policy);
        let mut ask = |command: &str| {
            tr.handle(&json!({
                "id": 7,
                "method": "item/commandExecution/requestApproval",
                "params": {"itemId": "c1", "cwd": ws,
                    "command": format!("/bin/zsh -lc '{command}'")},
            }))
        };
        match ask("cat notes.txt").as_slice() {
            [Out::Respond { result, .. }] => assert_eq!(result["decision"], "accept"),
            _ => panic!("a read inside the checkout is answered by orochi"),
        }
        let out = ask("cat /etc/hosts");
        let [Out::Event(HarnessEvent::PermissionRequest { tool, input, .. }), Out::Await { .. }] =
            out.as_slice()
        else {
            panic!("a read outside the session is the user's to answer");
        };
        assert_eq!(tool, "Bash");
        assert_eq!(input["command"], "/bin/zsh -lc 'cat /etc/hosts'");
    }

    #[test]
    fn a_file_change_approval_carries_the_diffs() {
        let mut tr = translator(false, &[]);
        let changes = json!([{"path": "/r/wt/01/a.rs", "kind": {"type": "update", "move_path": null},
            "diff": "@@ -1 +1 @@\n-a\n+b\n"}]);
        tr.handle(&json!({"method": "item/started", "params": {
            "item": {"type": "fileChange", "id": "i1", "changes": changes, "status": "inProgress"}}}));
        let out = tr.handle(
            &json!({"id": 7, "method": "item/fileChange/requestApproval",
            "params": {"itemId": "i1", "threadId": "t", "turnId": "u", "grantRoot": null}}),
        );
        let Some(Out::Event(HarnessEvent::PermissionRequest { tool, input, .. })) =
            out.into_iter().next()
        else {
            panic!()
        };
        assert_eq!(tool, "Edit");
        assert_eq!(input["file_path"], "/r/wt/01/a.rs");
        assert_eq!(input["changes"], changes);
    }

    #[test]
    fn codex_plan_becomes_a_todo_write_call() {
        let mut tr = translator(false, &[]);
        let out = tr.handle(&json!({"method": "turn/plan/updated", "params": {
            "threadId": "t", "turnId": "u", "explanation": null,
            "plan": [{"step": "Read code", "status": "completed"},
                     {"step": "Edit it", "status": "inProgress"},
                     {"step": "Test", "status": "pending"}]}}));
        let [Out::Event(HarnessEvent::ToolUse { name, input, .. }), Out::Event(HarnessEvent::ToolResult { ok, .. })] =
            out.as_slice()
        else {
            panic!("expected a tool call and its result");
        };
        assert_eq!(name, "mcp__orochi__todo_write");
        assert!(ok);
        assert_eq!(
            input,
            &json!({"todos": [
                {"content": "Read code", "status": "completed"},
                {"content": "Edit it", "status": "in_progress"},
                {"content": "Test", "status": "pending"}]})
        );
    }

    fn elicitation(tr: &mut Translator) -> Vec<Out> {
        tr.handle(
            &json!({"id": 3, "method": "mcpServer/elicitation/request", "params": {
            "threadId": "t", "turnId": "u", "serverName": "orochi", "mode": "form",
            "_meta": {"codex_approval_kind": "mcp_tool_call", "tool_name": "spawn_task",
                      "tool_params": {"prompt": "do it"}},
            "message": "Allow the orochi MCP server to run tool \"spawn_task\"?",
            "requestedSchema": {"type": "object", "properties": {}}}}),
        )
    }

    #[test]
    fn an_mcp_tool_approval_is_a_permission_request_under_claudes_tool_name() {
        let mut tr = translator(false, &[]);
        let out = elicitation(&mut tr);
        let [Out::Event(HarnessEvent::PermissionRequest { tool, input, .. }), Out::Await { kind, .. }] =
            out.as_slice()
        else {
            panic!("expected a permission request");
        };
        assert_eq!(tool, "mcp__orochi__spawn_task");
        assert_eq!(input, &json!({"prompt": "do it"}));
        assert_eq!(
            kind.response(Decision::Allow),
            json!({"action": "accept", "content": null, "_meta": null})
        );
        assert_eq!(kind.response(Decision::Deny)["action"], "decline");
    }

    #[test]
    fn other_elicitations_are_still_declined() {
        let mut tr = translator(false, &[]);
        let out = tr.handle(&json!({"id": 4, "method": "mcpServer/elicitation/request",
            "params": {"serverName": "x", "_meta": null, "message": "name?"}}));
        assert!(matches!(out.as_slice(), [Out::Respond { result, .. }]
            if result["action"] == "decline"));
    }

    #[test]
    fn open_questions_are_cancelled_when_codex_withdraws_them_or_the_turn_ends() {
        let mut tr = translator(false, &[]);
        let out = elicitation(&mut tr);
        let Some(Out::Event(HarnessEvent::PermissionRequest { reply, .. })) =
            out.into_iter().next()
        else {
            panic!()
        };
        let cancelled =
            |r: &PermissionReply| futures::FutureExt::now_or_never(r.cancelled()).is_some();
        assert!(!cancelled(&reply));
        tr.handle(&json!({"method": "serverRequest/resolved",
            "params": {"threadId": "t", "requestId": 3}}));
        assert!(cancelled(&reply));

        // A turn that ends with a question open (an interrupt) cancels it too.
        let out = elicitation(&mut tr);
        let Some(Out::Event(HarnessEvent::PermissionRequest { reply, .. })) =
            out.into_iter().next()
        else {
            panic!()
        };
        let out = tr.handle(&json!({"method": "turn/completed",
            "params": {"threadId": "t", "turn": {"id": "u", "status": "interrupted"}}}));
        assert!(cancelled(&reply));
        assert!(out
            .iter()
            .any(|o| matches!(o, Out::Event(HarnessEvent::Checkpoint { uuid }) if uuid == "u")));
    }
}
