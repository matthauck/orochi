//! Map the interactive `claude` transcript (`~/.claude/projects/<slug>/<session-id>.jsonl`) to
//! [`HarnessEvent`]s. See PROTOCOL.md ("Interactive transcript") for the observed format.

use crate::types::HarnessEvent;
use orochi_core::{SubWorkEvent, SubWorkKind, SubWorkStatus, Usage};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

const SUMMARY_MAX: usize = 500;

/// `claude` names a project directory after the working directory: every character that is not
/// `[A-Za-z0-9]` becomes `-` (`/private/tmp/x.y` -> `-private-tmp-x-y`). The path is the
/// resolved one (macOS `/tmp` is `/private/tmp`), so canonicalize first.
pub fn project_slug(cwd: &Path) -> String {
    let resolved = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    resolved
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Claude's config dir: `CLAUDE_CONFIG_DIR` (from the session env or ours), else `~/.claude`.
pub fn claude_config_dir(env: &[(String, String)]) -> PathBuf {
    if let Some((_, v)) = env.iter().find(|(k, _)| k == "CLAUDE_CONFIG_DIR") {
        return PathBuf::from(v);
    }
    if let Some(v) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        return PathBuf::from(v);
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".claude")
}

/// Expected transcript path for a session.
pub fn transcript_path(config_dir: &Path, cwd: &Path, claude_session_id: &str) -> PathBuf {
    config_dir
        .join("projects")
        .join(project_slug(cwd))
        .join(format!("{claude_session_id}.jsonl"))
}

/// The effort claude stamped on the LAST main-thread assistant entry of a session's transcript
/// (the current one on a resumed session; best effort: `None` when the file or the field is absent). Blocking file IO.
pub fn read_effort(config_dir: &Path, cwd: &Path, claude_session_id: &str) -> Option<String> {
    use std::io::{BufRead, BufReader};
    let path = Some(transcript_path(config_dir, cwd, claude_session_id))
        .filter(|p| p.is_file())
        .or_else(|| find_transcript(config_dir, claude_session_id))?;
    let file = std::fs::File::open(path).ok()?;
    let mut found = None;
    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if v["type"] == "assistant" && !v["isSidechain"].as_bool().unwrap_or(false) {
            if let Some(l) = v["effort"].as_str().filter(|l| !l.is_empty()) {
                found = Some(l.to_string());
            }
        }
    }
    found
}

/// Fallback when the slug rule misses (very long paths are truncated + hashed by claude): scan
/// `<config>/projects/*/<id>.jsonl`.
pub fn find_transcript(config_dir: &Path, claude_session_id: &str) -> Option<PathBuf> {
    let name = format!("{claude_session_id}.jsonl");
    std::fs::read_dir(config_dir.join("projects"))
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path().join(&name))
        .find(|p| p.is_file())
}

/// The last `cost-state.totalCostUSD` in already-written transcript text (seeds the cost
/// baseline when resuming, so the first new turn does not report the whole history).
pub fn last_cost(text: &str) -> f64 {
    text.lines()
        .rev()
        .filter(|l| l.contains("\"cost-state\""))
        .find_map(|l| {
            let v: Value = serde_json::from_str(l).ok()?;
            (v["type"] == "cost-state").then(|| v["totalCostUSD"].as_f64())?
        })
        .unwrap_or(0.0)
}

#[derive(Debug, Default, Clone, Copy)]
struct MsgUsage {
    input: u64,
    output: u64,
    cache_read: u64,
    cache_creation: u64,
}

#[derive(Debug)]
struct PendingEnd {
    stop_reason: String,
}

/// Stateful line parser (one per session). Feed complete lines to [`parse_line`]; call
/// [`flush`] when the file has been idle so a turn end that is still waiting for its
/// `cost-state` line is not held back.
///
/// Turn end = `system`/`turn_duration`. It is held until the following `cost-state` line (or
/// the next real message line, or `flush`) so `TurnEnd.usage.cost_usd` can carry the turn's cost delta.
/// An interrupt writes only a `[Request interrupted by user]` user line and is a turn end of its
/// own (`aborted_streaming`).
#[derive(Debug, Default)]
pub struct TranscriptParser {
    /// Usage per assistant message id (a message is written once per content block, with the
    /// same usage), reset at each turn end.
    usage: BTreeMap<String, MsgUsage>,
    last_stop: Option<String>,
    pending: Option<PendingEnd>,
    last_cost: f64,
    /// Last `(message id, tokens)` reported as context.
    last_ctx: Option<(String, u64)>,
    error_seen: bool,
    /// An `Effort` event was already produced.
    effort_reported: bool,
    /// Sub-work started by a tool_use: id -> (kind, backgrounded). Needed to tell what its
    /// tool_result means (a foreground subagent's result ends it; a background launch's does not).
    subwork: HashMap<String, (SubWorkKind, bool)>,
}

impl TranscriptParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Cost baseline (see [`last_cost`]).
    pub fn with_cost_baseline(mut self, cost: f64) -> Self {
        self.last_cost = cost;
        self
    }

    pub fn parse_line(&mut self, line: &str) -> Vec<HarnessEvent> {
        let line = line.trim();
        if line.is_empty() {
            return Vec::new();
        }
        let v: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "unparseable transcript line");
                return Vec::new();
            }
        };
        let ty = v["type"].as_str().unwrap_or_default();
        let mut out = Vec::new();
        if ty == "cost-state" {
            if let Some(total) = v["totalCostUSD"].as_f64() {
                if let Some(p) = self.pending.take() {
                    out.push(self.finish_turn(p.stop_reason, Some(total)));
                }
                // Outside a pending turn end (an aborted turn) leave the baseline: the cost lands
                // in the next turn's delta.
            }
            return out;
        }
        // Bookkeeping lines (mode, attachments, snapshots, ...) can sit between `turn_duration` and
        // `cost-state`; a real message means no cost-state is coming for the held turn end.
        if !matches!(ty, "assistant" | "user" | "system") {
            return out;
        }
        if let Some(p) = self.pending.take() {
            out.push(self.finish_turn(p.stop_reason, None));
        }
        if v["isSidechain"].as_bool().unwrap_or(false) {
            return out;
        }
        match ty {
            "assistant" => self.assistant(&v, &mut out),
            "user" => self.user(&v, &mut out),
            "system" if v["subtype"] == "turn_duration" => {
                self.pending = Some(PendingEnd {
                    stop_reason: self.last_stop.take().unwrap_or_else(|| "end_turn".into()),
                });
            }
            _ => {}
        }
        out
    }

    /// Emit a held turn end (call when no new transcript data arrived for a moment).
    pub fn flush(&mut self) -> Vec<HarnessEvent> {
        match self.pending.take() {
            Some(p) => vec![self.finish_turn(p.stop_reason, None)],
            None => Vec::new(),
        }
    }

    /// True once an `Error` event was produced.
    pub fn error_seen(&self) -> bool {
        self.error_seen
    }

    fn finish_turn(&mut self, stop_reason: String, total_cost: Option<f64>) -> HarnessEvent {
        let mut u = Usage::default();
        for m in self.usage.values() {
            u.input_tokens += m.input;
            u.output_tokens += m.output;
            u.cache_read_tokens += m.cache_read;
            u.cache_creation_tokens += m.cache_creation;
        }
        self.usage.clear();
        self.last_stop = None;
        if let Some(total) = total_cost {
            u.cost_usd = if total >= self.last_cost {
                total - self.last_cost
            } else {
                total
            };
            self.last_cost = total;
        }
        HarnessEvent::TurnEnd {
            stop_reason,
            usage: u,
        }
    }

    fn assistant(&mut self, v: &Value, out: &mut Vec<HarnessEvent>) {
        let msg = &v["message"];
        if v["isApiErrorMessage"].as_bool().unwrap_or(false) {
            let text = content_text(&msg["content"]);
            self.error_seen = true;
            out.extend(crate::claude::usage_limit(v));
            out.push(HarnessEvent::Error {
                message: if text.is_empty() {
                    "claude API error".into()
                } else {
                    text
                },
            });
            return;
        }
        if !self.effort_reported {
            if let Some(level) = v["effort"].as_str().filter(|l| !l.is_empty()) {
                self.effort_reported = true;
                out.push(HarnessEvent::Effort {
                    level: level.to_string(),
                });
            }
        }
        if let Some(id) = msg["id"].as_str() {
            let u = &msg["usage"];
            let n = |k: &str| u[k].as_u64().unwrap_or(0);
            let tokens =
                n("input_tokens") + n("cache_creation_input_tokens") + n("cache_read_input_tokens");
            // One line per content block repeats the same usage; report each message once.
            if tokens > 0 && self.last_ctx.as_ref() != Some(&(id.to_string(), tokens)) {
                self.last_ctx = Some((id.to_string(), tokens));
                out.push(HarnessEvent::Context {
                    tokens: Some(tokens),
                    window: None,
                });
            }
            self.usage.insert(
                id.to_string(),
                MsgUsage {
                    input: n("input_tokens"),
                    output: n("output_tokens"),
                    cache_read: n("cache_read_input_tokens"),
                    cache_creation: n("cache_creation_input_tokens"),
                },
            );
        }
        if let Some(s) = msg["stop_reason"].as_str() {
            self.last_stop = Some(s.to_string());
        }
        let Some(blocks) = msg["content"].as_array() else {
            return;
        };
        for b in blocks {
            match b["type"].as_str() {
                Some("text") => {
                    if let Some(t) = b["text"].as_str().filter(|t| !t.is_empty()) {
                        out.push(HarnessEvent::AssistantText {
                            delta: t.to_string(),
                        });
                        // Always a whole block, never a delta.
                        out.push(HarnessEvent::BlockEnd);
                    }
                }
                Some("thinking") => {
                    if let Some(t) = b["thinking"].as_str().filter(|t| !t.is_empty()) {
                        out.push(HarnessEvent::Thinking {
                            delta: t.to_string(),
                        });
                    }
                }
                Some("redacted_thinking") => out.push(HarnessEvent::Thinking {
                    delta: String::new(),
                }),
                Some("tool_use") => {
                    let id = b["id"].as_str().unwrap_or_default().to_string();
                    let name = b["name"].as_str().unwrap_or_default().to_string();
                    let input = b.get("input").cloned().unwrap_or(Value::Null);
                    if let Some(ev) = self.start_subwork(&id, &name, &input) {
                        out.push(HarnessEvent::SubWork(ev));
                    }
                    // The transcript has no task lines: a foreground command / subagent counts
                    // from its call (it may still wait for a permission prompt).
                    let foreground = matches!(name.as_str(), "Bash" | "Agent" | "Task")
                        && input["run_in_background"] != true;
                    out.push(HarnessEvent::ToolUse {
                        id: id.clone(),
                        name,
                        input,
                        parent: None,
                    });
                    if foreground {
                        out.push(HarnessEvent::ForegroundTask { id });
                    }
                }
                _ => {}
            }
        }
    }

    /// `Agent`/`Task` (subagent) and `Bash` with `run_in_background` start sub-work.
    fn start_subwork(&mut self, id: &str, name: &str, input: &Value) -> Option<SubWorkEvent> {
        let backgrounded = input["run_in_background"] == true;
        let (kind, label, detail) = match name {
            "Agent" | "Task" => (
                SubWorkKind::Subagent,
                input["description"].as_str().unwrap_or("subagent"),
                input["subagent_type"].as_str().map(str::to_string),
            ),
            "Bash" if backgrounded => (
                SubWorkKind::Background,
                input["description"]
                    .as_str()
                    .or_else(|| input["command"].as_str())
                    .unwrap_or("background command"),
                input["command"].as_str().map(|c| truncate(c, 200)),
            ),
            _ => return None,
        };
        self.subwork.insert(id.to_string(), (kind, backgrounded));
        Some(SubWorkEvent::Started {
            id: id.to_string(),
            kind,
            label: label.to_string(),
            detail,
            backgrounded,
        })
    }

    fn user(&mut self, v: &Value, out: &mut Vec<HarnessEvent>) {
        let Some(blocks) = v["message"]["content"].as_array() else {
            // A typed prompt (string content): orochi already knows what it sent. A
            // `<task-notification>` (background work finished) is also a string.
            if let Some(t) = v["message"]["content"].as_str() {
                if let Some(ev) = self.notification(t) {
                    out.push(HarnessEvent::SubWork(ev));
                }
            }
            return;
        };
        for b in blocks {
            match b["type"].as_str() {
                Some("tool_result") => {
                    let id = b["tool_use_id"].as_str().unwrap_or_default().to_string();
                    let ok = !b["is_error"].as_bool().unwrap_or(false);
                    if let Some(&(kind, bg)) = self.subwork.get(&id) {
                        // Foreground subagent: the result is its end. A launch that errored never
                        // started. Otherwise (background launch ack) the notification ends it.
                        if !ok || (kind == SubWorkKind::Subagent && !bg) {
                            self.subwork.remove(&id);
                            out.push(HarnessEvent::SubWork(SubWorkEvent::Ended {
                                id: id.clone(),
                                status: if ok {
                                    SubWorkStatus::Done
                                } else {
                                    SubWorkStatus::Failed
                                },
                            }));
                        }
                    }
                    out.push(HarnessEvent::ToolResult {
                        id,
                        ok,
                        summary: crate::result_summary(&content_text(&b["content"]), SUMMARY_MAX),
                        parent: None,
                    });
                }
                Some("text")
                    if b["text"]
                        .as_str()
                        .is_some_and(|t| t.starts_with("[Request interrupted by user")) =>
                {
                    let ev = self.finish_turn("aborted_streaming".into(), None);
                    out.push(ev);
                }
                _ => {}
            }
        }
    }
}

impl TranscriptParser {
    /// `<task-notification><tool-use-id>..</tool-use-id><status>completed</status>..` written when
    /// a background task or subagent finishes.
    fn notification(&mut self, text: &str) -> Option<SubWorkEvent> {
        if !text.trim_start().starts_with("<task-notification>") {
            return None;
        }
        let id = tag(text, "tool-use-id")?;
        self.subwork.remove(id);
        Some(SubWorkEvent::Ended {
            id: id.to_string(),
            status: match tag(text, "status") {
                Some("completed") => SubWorkStatus::Done,
                Some("failed") | Some("error") => SubWorkStatus::Failed,
                _ => SubWorkStatus::Stopped,
            },
        })
    }
}

/// Text between `<name>` and `</name>`.
fn tag<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find(&format!("</{name}>"))? + start;
    Some(text[start..end].trim())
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
