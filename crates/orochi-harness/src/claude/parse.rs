//! Parse the `claude -p --output-format stream-json` stdout into [`HarnessEvent`]s.
//! See PROTOCOL.md for the observed wire format.

use crate::types::HarnessEvent;
use orochi_core::{SubWorkEvent, SubWorkKind, SubWorkStatus, Usage};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const SUMMARY_MAX: usize = 500;

/// Stateful line parser (one per process).
#[derive(Debug)]
pub struct StreamParser {
    partial: bool,
    init_sent: bool,
    last_cost: f64,
    error_seen: bool,
    /// Model from `system/init`, to pick its entry in `result.modelUsage`.
    model: Option<String>,
    /// Last `(message id, tokens)` reported as context (one message arrives once per block).
    last_ctx: Option<(String, u64)>,
    /// Commands of the main conversation's Bash calls by tool_use id, until their result (the
    /// `task_started` line only carries the description).
    bash_commands: HashMap<String, String>,
    /// Main-conversation tasks running in the foreground, by claude's task id: what
    /// `task_updated{patch:{is_backgrounded:true}}` (Ctrl+B, `background_tasks`, claude's own
    /// Bash timeout) turns into background sub-work.
    fg_tasks: HashMap<String, FgTask>,
    /// Task ids of calls moved to the background, by tool_use id, until their result (the
    /// "manually backgrounded" ack names the output file).
    moved: HashMap<String, String>,
    /// Set when claude rejects `stop_task` as an unknown control subtype (old CLI).
    stop_unsupported: Option<Arc<AtomicBool>>,
    stop_warned: bool,
    /// This turn already produced a [`HarnessEvent::UsageLimit`].
    limit_seen: bool,
    /// Partial mode: text streamed as deltas for the current top-level message, so its whole
    /// `assistant` text blocks can be matched against it (see [`Streamed`]).
    streamed: Streamed,
}

/// A main-conversation task running in the foreground (see `StreamParser::fg_tasks`).
#[derive(Debug)]
struct FgTask {
    tool_use_id: String,
    kind: SubWorkKind,
    label: String,
    detail: Option<String>,
}

/// Text deltas streamed for one API message (`id`), and how much of it whole `assistant` text
/// blocks have already accounted for. Claude Code sends some text only as a whole block, with
/// no deltas (synthetic messages such as a usage-limit notice, a reply after a non-streaming
/// fallback): in partial mode such text used to be dropped, so the turn showed no reply.
#[derive(Debug, Default)]
struct Streamed {
    id: String,
    text: String,
    used: usize,
}

impl Streamed {
    fn reset(&mut self, id: &str) {
        if self.id != id {
            self.id = id.to_string();
            self.text.clear();
            self.used = 0;
        }
    }

    /// The part of a whole text block of message `id` that was not streamed as deltas.
    fn unstreamed<'a>(&mut self, id: &str, block: &'a str) -> &'a str {
        self.reset(id);
        let rest = self.text.get(self.used..).unwrap_or_default();
        if rest.starts_with(block) {
            self.used += block.len();
            return "";
        }
        if let Some(tail) = block.strip_prefix(rest) {
            // Only a prefix (or nothing) streamed: the remainder is new.
            self.used = self.text.len();
            return tail;
        }
        // Streamed text that does not match the block: trust the stream (no duplicates).
        ""
    }
}

impl StreamParser {
    /// `partial`: the process was started with `--include-partial-messages`, so text comes
    /// from `stream_event` deltas and whole `assistant` text blocks are ignored (no dupes).
    pub fn new(partial: bool) -> Self {
        Self {
            partial,
            init_sent: false,
            last_cost: 0.0,
            error_seen: false,
            model: None,
            last_ctx: None,
            bash_commands: HashMap::new(),
            fg_tasks: HashMap::new(),
            moved: HashMap::new(),
            stop_unsupported: None,
            stop_warned: false,
            limit_seen: false,
            streamed: Streamed::default(),
        }
    }

    /// Cost already counted for this claude session before this process: a resumed process
    /// (`--resume`) restores claude's cumulative cost, so its first `result.total_cost_usd`
    /// includes every earlier process. Seed with the last `cost-state.totalCostUSD` of the
    /// session transcript (what claude restores) so only new spending is reported.
    pub fn with_cost_baseline(mut self, cost: f64) -> Self {
        if cost.is_finite() && cost > 0.0 {
            self.last_cost = cost;
        }
        self
    }

    /// Flag raised when claude answers a `stop_task` request with an unsupported-subtype error.
    pub fn with_stop_unsupported_flag(mut self, flag: Arc<AtomicBool>) -> Self {
        self.stop_unsupported = Some(flag);
        self
    }

    /// True once an `Error` event was produced (used to avoid double-reporting on exit).
    pub fn error_seen(&self) -> bool {
        self.error_seen
    }

    pub fn parse_line(&mut self, line: &str) -> Vec<HarnessEvent> {
        let line = line.trim();
        if line.is_empty() {
            return Vec::new();
        }
        let v: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, line = %truncate(line, 200), "unparseable claude stdout line");
                return Vec::new();
            }
        };
        let out = self.parse_value(&v);
        if out.iter().any(|e| matches!(e, HarnessEvent::Error { .. })) {
            self.error_seen = true;
        }
        out
    }

    fn parse_value(&mut self, v: &Value) -> Vec<HarnessEvent> {
        let mut out = self.parse_kind(v);
        if let Some(uuid) = chain_uuid(v) {
            out.push(HarnessEvent::Checkpoint { uuid });
        }
        out
    }

    fn parse_kind(&mut self, v: &Value) -> Vec<HarnessEvent> {
        match v.get("type").and_then(Value::as_str) {
            Some("system") => self.system(v),
            Some("stream_event") => self.stream_event(v),
            Some("assistant") => self.assistant(v),
            Some("user") => self.user(v),
            Some("result") => self.result(v),
            Some("control_response") => {
                self.control_response(v);
                Vec::new()
            }
            Some("rate_limit_event") => rate_limits(v)
                .map(HarnessEvent::RateLimits)
                .into_iter()
                .collect(),
            other => {
                tracing::debug!(r#type = ?other, "skipping unknown claude event type");
                Vec::new()
            }
        }
    }

    /// Answers to our control requests are mostly ignored; an error for a `stop_task` request
    /// (`orochi_stop_*`) is logged once, and an unsupported-subtype one flags the old CLI.
    fn control_response(&mut self, v: &Value) {
        let r = &v["response"];
        if r["subtype"] == "error"
            && r["request_id"]
                .as_str()
                .is_some_and(|i| i.starts_with("orochi_bg_"))
        {
            tracing::warn!(error = %r["error"].as_str().unwrap_or_default(), "claude rejected background_tasks");
            return;
        }
        if r["subtype"] != "error"
            || !r["request_id"]
                .as_str()
                .is_some_and(|i| i.starts_with("orochi_stop_"))
        {
            return;
        }
        let msg = r["error"].as_str().unwrap_or_default();
        let lower = msg.to_lowercase();
        if lower.contains("unsupported") || lower.contains("unknown") {
            if let Some(f) = &self.stop_unsupported {
                f.store(true, Ordering::SeqCst);
            }
        }
        if !self.stop_warned {
            self.stop_warned = true;
            tracing::warn!(error = %msg, "claude rejected stop_task (old CLI?); background jobs are not stopped by orochi");
        }
    }

    fn system(&mut self, v: &Value) -> Vec<HarnessEvent> {
        match v.get("subtype").and_then(Value::as_str) {
            Some("init") => {
                if self.init_sent {
                    return Vec::new();
                }
                let Some(id) = v.get("session_id").and_then(Value::as_str) else {
                    return Vec::new();
                };
                self.init_sent = true;
                self.model = v.get("model").and_then(Value::as_str).map(str::to_string);
                let tools = v
                    .get("tools")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|t| t.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let names = |key: &str| -> Vec<String> {
                    v.get(key)
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(|t| t.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default()
                };
                let terminal_only = names("terminal_slash_commands");
                let mut slash_commands = names("slash_commands");
                slash_commands.retain(|c| !terminal_only.contains(c));
                vec![HarnessEvent::Init {
                    harness_id: id.to_string(),
                    model: v.get("model").and_then(Value::as_str).map(str::to_string),
                    tools,
                    slash_commands,
                    skills: names("skills"),
                }]
            }
            // Compaction (manual or automatic): `post_tokens` is the new context size.
            Some("compact_boundary") => match v["compact_metadata"]["post_tokens"].as_u64() {
                Some(t) => {
                    self.last_ctx = None;
                    vec![HarnessEvent::Context {
                        tokens: Some(t),
                        window: None,
                    }]
                }
                None => Vec::new(),
            },
            Some("task_started") => self.task_started(v),
            Some("task_updated") => self.task_updated(v),
            Some("task_progress") => {
                let Some(id) = v["tool_use_id"].as_str() else {
                    return Vec::new();
                };
                vec![HarnessEvent::SubWork(SubWorkEvent::Progress {
                    id: id.to_string(),
                    tool_uses: v["usage"]["tool_uses"].as_u64().map(|n| n as u32),
                    current_tool: v["last_tool_name"].as_str().map(str::to_string),
                })]
            }
            Some("task_notification") => {
                let Some(id) = v["tool_use_id"].as_str() else {
                    return Vec::new();
                };
                self.bash_commands.remove(id);
                self.fg_tasks.retain(|_, t| t.tool_use_id != id);
                vec![HarnessEvent::SubWork(SubWorkEvent::Ended {
                    id: id.to_string(),
                    status: match v["status"].as_str() {
                        Some("completed") => SubWorkStatus::Done,
                        Some("failed") | Some("error") => SubWorkStatus::Failed,
                        _ => SubWorkStatus::Stopped,
                    },
                })]
            }
            sub => {
                tracing::trace!(subtype = ?sub, "skipping claude system event");
                Vec::new()
            }
        }
    }

    /// `system/task_started`: a subagent (`task_type: local_agent`) or a backgrounded task
    /// (`local_bash`, ...). A foreground task of the main conversation is remembered (and
    /// reported as [`HarnessEvent::ForegroundTask`]) so it can be moved to the background;
    /// foreground tasks owned by a subagent are ignored.
    fn task_started(&mut self, v: &Value) -> Vec<HarnessEvent> {
        let Some(id) = v["tool_use_id"].as_str() else {
            return Vec::new();
        };
        let task_ref = v["task_id"].as_str().map(|t| SubWorkEvent::TaskRef {
            id: id.to_string(),
            task_ref: t.to_string(),
        });
        let backgrounded = v["is_backgrounded"].as_bool().unwrap_or(false);
        let owned = v["owned_by_subagent"].as_bool().unwrap_or(false);
        let label = v["description"].as_str().unwrap_or_default().to_string();
        let (kind, detail) = if v["task_type"] == "local_agent" {
            (
                SubWorkKind::Subagent,
                v["subagent_type"].as_str().map(str::to_string),
            )
        } else {
            (SubWorkKind::Background, self.bash_commands.get(id).cloned())
        };
        let mut out = Vec::new();
        if kind == SubWorkKind::Subagent || (backgrounded && !owned) {
            out.push(HarnessEvent::SubWork(SubWorkEvent::Started {
                id: id.to_string(),
                kind,
                label: label.clone(),
                detail: detail.clone(),
                backgrounded,
            }));
            out.extend(task_ref.map(HarnessEvent::SubWork));
        }
        if !backgrounded && !owned {
            if let Some(t) = v["task_id"].as_str() {
                if self.fg_tasks.len() > 64 {
                    self.fg_tasks.clear();
                }
                self.fg_tasks.insert(
                    t.to_string(),
                    FgTask {
                        tool_use_id: id.to_string(),
                        kind,
                        label,
                        detail,
                    },
                );
                out.push(HarnessEvent::ForegroundTask { id: id.to_string() });
            }
        }
        out
    }

    /// `system/task_updated` with `patch.is_backgrounded: true`: a foreground task was moved to
    /// the background. A command becomes background sub-work from here on; a subagent's entry
    /// is marked backgrounded.
    fn task_updated(&mut self, v: &Value) -> Vec<HarnessEvent> {
        if v["patch"]["is_backgrounded"] != true {
            return Vec::new();
        }
        let Some(task) = v["task_id"].as_str() else {
            return Vec::new();
        };
        let Some(t) = self.fg_tasks.remove(task) else {
            return Vec::new();
        };
        if self.moved.len() > 64 {
            self.moved.clear();
        }
        self.moved.insert(t.tool_use_id.clone(), task.to_string());
        vec![
            HarnessEvent::SubWork(SubWorkEvent::Started {
                id: t.tool_use_id.clone(),
                kind: t.kind,
                label: t.label,
                detail: t.detail,
                backgrounded: true,
            }),
            HarnessEvent::SubWork(SubWorkEvent::TaskRef {
                id: t.tool_use_id,
                task_ref: task.to_string(),
            }),
        ]
    }

    fn stream_event(&mut self, v: &Value) -> Vec<HarnessEvent> {
        let nested = v
            .get("parent_tool_use_id")
            .map(|p| !p.is_null())
            .unwrap_or(false);
        if !self.partial || nested {
            return Vec::new();
        }
        let ev = &v["event"];
        if ev["type"] == "message_start" {
            if let Some(id) = ev["message"]["id"].as_str() {
                self.streamed.reset(id);
            }
        }
        if ev["type"] == "content_block_stop" {
            return vec![HarnessEvent::BlockEnd];
        }
        if ev["type"] == "content_block_start"
            && matches!(
                ev["content_block"]["type"].as_str(),
                Some("thinking") | Some("redacted_thinking")
            )
        {
            // Marker (and any initial text); the signature / redacted `data` are dropped.
            return vec![HarnessEvent::Thinking {
                delta: ev["content_block"]["thinking"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
            }];
        }
        if ev["type"] == "content_block_delta" && ev["delta"]["type"] == "thinking_delta" {
            if let Some(t) = ev["delta"]["thinking"].as_str().filter(|t| !t.is_empty()) {
                return vec![HarnessEvent::Thinking {
                    delta: t.to_string(),
                }];
            }
        }
        if ev["type"] == "content_block_delta" && ev["delta"]["type"] == "text_delta" {
            if let Some(t) = ev["delta"]["text"].as_str() {
                if !t.is_empty() {
                    if let Some(id) = v["api_message_id"].as_str() {
                        self.streamed.reset(id);
                    }
                    self.streamed.text.push_str(t);
                    return vec![HarnessEvent::AssistantText {
                        delta: t.to_string(),
                    }];
                }
            }
        }
        Vec::new()
    }

    fn assistant(&mut self, v: &Value) -> Vec<HarnessEvent> {
        let mut out = Vec::new();
        if let Some(e) = usage_limit(v) {
            self.limit_seen = true;
            out.push(e);
        }
        let Some(blocks) = v["message"]["content"].as_array() else {
            return out;
        };
        // A subagent's own messages: its tool calls nest under the parent like the main
        // conversation's; its text and thinking come as whole blocks (its nested stream_events are
        // skipped) and stay apart from the main reply.
        let parent = parent_of(v);
        for b in blocks {
            match b["type"].as_str() {
                Some(kind @ ("text" | "thinking")) if parent.is_some() => {
                    let text = b[kind].as_str().unwrap_or_default();
                    if !text.trim().is_empty() {
                        out.push(HarnessEvent::SubagentText {
                            parent: parent.clone().unwrap_or_default(),
                            text: text.to_string(),
                            thinking: kind == "thinking",
                        });
                    }
                }
                _ if parent.is_some() && b["type"] != "tool_use" => {}
                Some("text") if !self.partial => {
                    if let Some(t) = b["text"].as_str().filter(|t| !t.is_empty()) {
                        out.push(HarnessEvent::AssistantText {
                            delta: t.to_string(),
                        });
                        out.push(HarnessEvent::BlockEnd);
                    }
                }
                // Partial mode: the text came as deltas, unless this block was never streamed.
                Some("text") => {
                    let id = v["message"]["id"].as_str().unwrap_or_default();
                    let t = b["text"].as_str().unwrap_or_default();
                    let rest = self.streamed.unstreamed(id, t);
                    if !rest.is_empty() {
                        out.push(HarnessEvent::AssistantText {
                            delta: rest.to_string(),
                        });
                    }
                }
                Some("thinking") if !self.partial => {
                    if let Some(t) = b["thinking"].as_str().filter(|t| !t.is_empty()) {
                        out.push(HarnessEvent::Thinking {
                            delta: t.to_string(),
                        });
                    }
                }
                Some("redacted_thinking") if !self.partial => {
                    out.push(HarnessEvent::Thinking {
                        delta: String::new(),
                    });
                }
                Some("tool_use") => {
                    let id = b["id"].as_str().unwrap_or_default().to_string();
                    if parent.is_none() && b["name"] == "Bash" {
                        if let Some(cmd) = b["input"]["command"].as_str() {
                            if self.bash_commands.len() > 64 {
                                self.bash_commands.clear();
                            }
                            self.bash_commands.insert(id.clone(), truncate(cmd, 200));
                        }
                    }
                    out.push(HarnessEvent::ToolUse {
                        id,
                        name: b["name"].as_str().unwrap_or_default().to_string(),
                        input: b.get("input").cloned().unwrap_or(Value::Null),
                        parent: parent.clone(),
                    });
                }
                _ => {}
            }
        }
        if parent.is_none() {
            if let Some(ev) = self.context_of(&v["message"]) {
                out.push(ev);
            }
        }
        out
    }

    /// Context event for a top-level assistant message: its prompt size, once per message id.
    fn context_of(&mut self, msg: &Value) -> Option<HarnessEvent> {
        let u = &msg["usage"];
        let n = |k: &str| u[k].as_u64().unwrap_or(0);
        let tokens =
            n("input_tokens") + n("cache_creation_input_tokens") + n("cache_read_input_tokens");
        if tokens == 0 {
            return None;
        }
        let id = msg["id"].as_str().unwrap_or_default().to_string();
        if self.last_ctx.as_ref() == Some(&(id.clone(), tokens)) {
            return None;
        }
        self.last_ctx = Some((id, tokens));
        Some(HarnessEvent::Context {
            tokens: Some(tokens),
            window: None,
        })
    }

    /// Context window from `result.modelUsage`: the init model's entry, else the largest.
    fn window_of(&self, v: &Value) -> Option<u64> {
        let m = v["modelUsage"].as_object()?;
        let win = |e: &Value| e["contextWindow"].as_u64().filter(|w| *w > 0);
        self.model
            .as_deref()
            .and_then(|k| m.get(k))
            .and_then(win)
            .or_else(|| m.values().filter_map(win).max())
    }

    fn result(&mut self, v: &Value) -> Vec<HarnessEvent> {
        let mut out = Vec::new();
        let terminal = v["terminal_reason"].as_str();
        let is_error = v["is_error"].as_bool().unwrap_or(false);
        // `aborted_streaming` (interrupted while the model streamed) and `aborted_tools`
        // (interrupted while a tool ran) are both an interrupt, not a failure.
        let aborted = terminal.is_some_and(|t| t.starts_with("aborted"));
        if is_error && !aborted {
            // The API-error assistant line normally said so already, with the reset time.
            if !self.limit_seen && v["api_error"] == USAGE_LIMIT_REACHED {
                out.push(HarnessEvent::UsageLimit { resets_at: None });
            }
            let message = v["errors"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("; ")
                })
                .filter(|s| !s.is_empty())
                .or_else(|| v["result"].as_str().map(str::to_string))
                .unwrap_or_else(|| {
                    format!(
                        "claude turn failed ({})",
                        v["subtype"].as_str().unwrap_or("error")
                    )
                });
            out.push(HarnessEvent::Error { message });
        }
        self.limit_seen = false;
        if let Some(w) = self.window_of(v) {
            out.push(HarnessEvent::Context {
                tokens: None,
                window: Some(w),
            });
        }
        // `total_cost_usd` is cumulative for the claude session (restored on `--resume`, see
        // `with_cost_baseline`); report the per-turn delta. A result without it leaves the
        // baseline alone instead of resetting it to 0, which would make the next result count
        // the whole history again.
        let cost = match v["total_cost_usd"].as_f64().filter(|t| t.is_finite()) {
            Some(total) => {
                let delta = if total >= self.last_cost {
                    total - self.last_cost
                } else {
                    // Below the baseline: claude did not restore the history (or the baseline
                    // was off); it counts from 0 in this process.
                    total
                };
                self.last_cost = total;
                delta
            }
            None => 0.0,
        };
        let u = &v["usage"];
        let n = |k: &str| u[k].as_u64().unwrap_or(0);
        let stop_reason = if aborted {
            // `aborted_tools` results carry a stale `stop_reason` ("tool_use").
            "aborted_streaming".to_string()
        } else {
            v["stop_reason"]
                .as_str()
                .or(terminal)
                .or_else(|| v["subtype"].as_str())
                .unwrap_or("unknown")
                .to_string()
        };
        out.push(HarnessEvent::TurnEnd {
            stop_reason,
            usage: Usage {
                input_tokens: n("input_tokens"),
                output_tokens: n("output_tokens"),
                cache_read_tokens: n("cache_read_input_tokens"),
                cache_creation_tokens: n("cache_creation_input_tokens"),
                cost_usd: cost,
            },
        });
        out
    }
}

/// `parent_tool_use_id` of a message that a subagent produced (`None` at top level).
fn parent_of(v: &Value) -> Option<String> {
    v["parent_tool_use_id"].as_str().map(str::to_string)
}

impl StreamParser {
    /// `user` events: either a replay of our own message (string content, ignored), a
    /// subagent's prompt (text, ignored) or tool results.
    fn user(&mut self, v: &Value) -> Vec<HarnessEvent> {
        let Some(blocks) = v["message"]["content"].as_array() else {
            return Vec::new();
        };
        let parent = parent_of(v);
        let bg_task = v["tool_use_result"]["backgroundTaskId"].as_str();
        let mut out = Vec::new();
        for b in blocks.iter().filter(|b| b["type"] == "tool_result") {
            let id = b["tool_use_id"].as_str().unwrap_or_default().to_string();
            let text = content_text(&b["content"]);
            let moved = if parent.is_none() {
                self.bash_commands.remove(&id);
                self.fg_tasks.retain(|_, t| t.tool_use_id != id);
                self.moved.remove(&id)
            } else {
                None
            };
            // A background Bash's launch ack (or the ack of a command moved to the background)
            // names the file its output goes to.
            let output = match bg_task.or(moved.as_deref()) {
                Some(task) if parent.is_none() => background_output_file(&text, task),
                _ => None,
            };
            out.push(HarnessEvent::ToolResult {
                id: id.clone(),
                ok: !b["is_error"].as_bool().unwrap_or(false),
                summary: crate::result_summary(&text, SUMMARY_MAX),
                parent: parent.clone(),
            });
            if let Some(path) = output {
                out.push(HarnessEvent::SubWork(SubWorkEvent::OutputFile { id, path }));
            }
        }
        out
    }
}

/// The output file a background Bash launch ack names ("... Output is being written to:
/// <path>. ..."): only an absolute path whose file name is `<task id>.output`, the task the
/// ack is for, so nothing else is ever followed.
fn background_output_file(ack: &str, task: &str) -> Option<std::path::PathBuf> {
    const MARK: &str = "Output is being written to: ";
    if task.is_empty() || !task.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let rest = &ack[ack.find(MARK)? + MARK.len()..];
    let name = format!("{task}.output");
    let path = std::path::PathBuf::from(&rest[..rest.find(&name)? + name.len()]);
    let ok = path.is_absolute()
        && path.file_name() == Some(std::ffi::OsStr::new(&name))
        && !path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir));
    ok.then_some(path)
}

/// The `uuid` of a main-conversation `user` / `assistant` line: an entry of the session's
/// message chain (what `--resume-session-at` takes). Subagent lines (`parent_tool_use_id`,
/// `isSidechain`) are not part of it.
fn chain_uuid(v: &Value) -> Option<String> {
    let t = v.get("type").and_then(Value::as_str)?;
    if t != "user" && t != "assistant" {
        return None;
    }
    if parent_of(v).is_some() || v["isSidechain"].as_bool().unwrap_or(false) {
        return None;
    }
    v.get("uuid")
        .and_then(Value::as_str)
        .filter(|u| !u.is_empty())
        .map(str::to_string)
}

const USAGE_LIMIT_REACHED: &str = "usage_limit_reached";

/// A [`HarnessEvent::UsageLimit`] for an API-error assistant line whose `api_error` is
/// `usage_limit_reached`. stream-json spells the fields in snake_case (`api_error`,
/// `api_error_params`), claude's on-disk transcript in camelCase (`apiError`,
/// `apiErrorParams`, also `quotaLimits`); the reset is `rate_limit_info.resetsAt` (unix secs).
pub(crate) fn usage_limit(v: &Value) -> Option<HarnessEvent> {
    let code = v.get("api_error").or_else(|| v.get("apiError"))?;
    if code != USAGE_LIMIT_REACHED {
        return None;
    }
    let params = v
        .get("api_error_params")
        .or_else(|| v.get("apiErrorParams"));
    let resets_at = params
        .and_then(|p| p["rate_limit_info"]["resetsAt"].as_i64())
        .or_else(|| v["quotaLimits"]["resetsAt"].as_i64())
        .and_then(|s| orochi_core::Timestamp::from_timestamp(s, 0));
    Some(HarnessEvent::UsageLimit { resets_at })
}

/// `rate_limit_event.rate_limit_info.unifiedWindows.{five_hour,seven_day}`, each
/// `{utilization (0..1), resetsAt (unix secs), status}`. A window without a utilization is
/// skipped, and an event with no usable window yields nothing.
fn rate_limits(v: &Value) -> Option<orochi_core::PlanLimits> {
    use orochi_core::{LimitWindow, PlanLimits, Timestamp};
    let info = &v["rate_limit_info"];
    let window = |k: &str| {
        let w = &info["unifiedWindows"][k];
        Some(LimitWindow {
            utilization: w["utilization"].as_f64()?.clamp(0.0, 1.0),
            resets_at: Timestamp::from_timestamp(w["resetsAt"].as_i64()?, 0)?,
            status: w["status"].as_str().unwrap_or("allowed").to_string(),
            duration_mins: None,
        })
    };
    let (five_hour, seven_day) = (window("five_hour"), window("seven_day"));
    if five_hour.is_none() && seven_day.is_none() {
        return None;
    }
    Some(PlanLimits {
        five_hour,
        seven_day,
        windows: vec![],
        using_overage: info["isUsingOverage"].as_bool().unwrap_or(false),
        updated_at: orochi_core::now(),
    })
}

fn content_text(c: &Value) -> String {
    match c {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut t: String = s.chars().take(max).collect();
    t.push('…');
    t
}

/// Parse `claude --version` output (`2.1.312 (Claude Code)`) into `(major, minor, patch)`.
pub fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let tok = s.split_whitespace().next()?;
    let mut it = tok.split('.');
    let a = it.next()?.parse().ok()?;
    let b = it.next()?.parse().ok()?;
    let c = it
        .next()?
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()?;
    Some((a, b, c))
}
