//! Parse the `claude -p --output-format stream-json` stdout into [`HarnessEvent`]s.
//! See PROTOCOL.md for the observed wire format.

use crate::types::HarnessEvent;
use orch_core::Usage;
use serde_json::Value;

const SUMMARY_MAX: usize = 500;

/// Stateful line parser (one per process).
#[derive(Debug)]
pub struct StreamParser {
    partial: bool,
    init_sent: bool,
    last_cost: f64,
    error_seen: bool,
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
        }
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
        match v.get("type").and_then(Value::as_str) {
            Some("system") => self.system(v),
            Some("stream_event") => self.stream_event(v),
            Some("assistant") => self.assistant(v),
            Some("user") => user(v),
            Some("result") => self.result(v),
            Some("control_response") | Some("rate_limit_event") => {
                tracing::debug!(r#type = ?v.get("type"), "claude control/rate-limit event");
                Vec::new()
            }
            other => {
                tracing::debug!(r#type = ?other, "skipping unknown claude event type");
                Vec::new()
            }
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
                let tools = v
                    .get("tools")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|t| t.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                vec![HarnessEvent::Init {
                    harness_id: id.to_string(),
                    model: v.get("model").and_then(Value::as_str).map(str::to_string),
                    tools,
                }]
            }
            sub => {
                tracing::trace!(subtype = ?sub, "skipping claude system event");
                Vec::new()
            }
        }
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
        let Some(blocks) = v["message"]["content"].as_array() else {
            return out;
        };
        for b in blocks {
            match b["type"].as_str() {
                Some("text") if !self.partial => {
                    if let Some(t) = b["text"].as_str().filter(|t| !t.is_empty()) {
                        out.push(HarnessEvent::AssistantText {
                            delta: t.to_string(),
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
                    out.push(HarnessEvent::ToolUse {
                        id: b["id"].as_str().unwrap_or_default().to_string(),
                        name: b["name"].as_str().unwrap_or_default().to_string(),
                        input: b.get("input").cloned().unwrap_or(Value::Null),
                    });
                }
                _ => {}
            }
        }
        out
    }

    fn result(&mut self, v: &Value) -> Vec<HarnessEvent> {
        let mut out = Vec::new();
        let terminal = v["terminal_reason"].as_str();
        let is_error = v["is_error"].as_bool().unwrap_or(false);
        if is_error && terminal != Some("aborted_streaming") {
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
        let total = v["total_cost_usd"].as_f64().unwrap_or(0.0);
        // `total_cost_usd` is cumulative for the process; report the per-turn delta.
        let cost = if total >= self.last_cost {
            total - self.last_cost
        } else {
            total
        };
        self.last_cost = total;
        let u = &v["usage"];
        let n = |k: &str| u[k].as_u64().unwrap_or(0);
        let stop_reason = v["stop_reason"]
            .as_str()
            .or(terminal)
            .or_else(|| v["subtype"].as_str())
            .unwrap_or("unknown")
            .to_string();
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

/// `user` events: either a replay of our own message (string content, ignored) or tool results.
fn user(v: &Value) -> Vec<HarnessEvent> {
    let Some(blocks) = v["message"]["content"].as_array() else {
        return Vec::new();
    };
    blocks
        .iter()
        .filter(|b| b["type"] == "tool_result")
        .map(|b| HarnessEvent::ToolResult {
            id: b["tool_use_id"].as_str().unwrap_or_default().to_string(),
            ok: !b["is_error"].as_bool().unwrap_or(false),
            summary: truncate(&content_text(&b["content"]), SUMMARY_MAX),
        })
        .collect()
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
