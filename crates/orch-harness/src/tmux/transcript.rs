//! Map the interactive `claude` transcript (`~/.claude/projects/<slug>/<session-id>.jsonl`) to
//! [`HarnessEvent`]s. See PROTOCOL.md ("Interactive transcript") for the observed format.

use crate::types::HarnessEvent;
use orch_core::Usage;
use serde_json::Value;
use std::collections::BTreeMap;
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
    error_seen: bool,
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
            out.push(HarnessEvent::Error {
                message: if text.is_empty() {
                    "claude API error".into()
                } else {
                    text
                },
            });
            return;
        }
        if let Some(id) = msg["id"].as_str() {
            let u = &msg["usage"];
            let n = |k: &str| u[k].as_u64().unwrap_or(0);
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
                Some("tool_use") => out.push(HarnessEvent::ToolUse {
                    id: b["id"].as_str().unwrap_or_default().to_string(),
                    name: b["name"].as_str().unwrap_or_default().to_string(),
                    input: b.get("input").cloned().unwrap_or(Value::Null),
                }),
                _ => {}
            }
        }
    }

    fn user(&mut self, v: &Value, out: &mut Vec<HarnessEvent>) {
        let Some(blocks) = v["message"]["content"].as_array() else {
            return; // a typed prompt (string content): orch already knows what it sent
        };
        for b in blocks {
            match b["type"].as_str() {
                Some("tool_result") => out.push(HarnessEvent::ToolResult {
                    id: b["tool_use_id"].as_str().unwrap_or_default().to_string(),
                    ok: !b["is_error"].as_bool().unwrap_or(false),
                    summary: truncate(&content_text(&b["content"]), SUMMARY_MAX),
                }),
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
