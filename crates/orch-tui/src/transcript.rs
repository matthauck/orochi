//! Transcript -> pre-wrapped styled lines (assistant text, collapsed tool calls). Pure.

use orch_core::transcript::SystemLevel;
use orch_core::{Decision, TranscriptEntry, TranscriptKind};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;
use std::collections::HashMap;

/// Hard-wrap `text` to `width` chars, breaking at spaces when possible. Keeps blank lines.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(8);
    let mut out = vec![];
    for raw in text.lines() {
        let raw = raw.replace('\t', "    ");
        let chars: Vec<char> = raw.chars().collect();
        if chars.len() <= width {
            out.push(raw);
            continue;
        }
        let mut start = 0;
        while start < chars.len() {
            let end = (start + width).min(chars.len());
            let mut cut = end;
            if end < chars.len() {
                if let Some(sp) = chars[start..end].iter().rposition(|c| *c == ' ') {
                    if sp > 0 {
                        cut = start + sp;
                    }
                }
            }
            out.push(
                chars[start..cut]
                    .iter()
                    .collect::<String>()
                    .trim_end()
                    .to_string(),
            );
            start = cut;
            while start < chars.len() && chars[start] == ' ' && cut != end {
                start += 1;
            }
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

pub fn truncate(s: &str, max: usize) -> String {
    let s = s.split('\n').next().unwrap_or("");
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

/// One-line description of a tool call's input.
pub fn tool_summary(name: &str, input: &Value) -> String {
    let s = |k: &str| input.get(k).and_then(Value::as_str).map(str::to_string);
    let v = match name {
        "Bash" => s("command"),
        "Read" | "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => s("file_path"),
        "Grep" | "Glob" => s("pattern"),
        "WebFetch" => s("url"),
        "Task" | "Agent" => s("description"),
        _ => None,
    };
    v.unwrap_or_else(|| {
        let t = input.to_string();
        if t == "null" || t == "{}" {
            String::new()
        } else {
            t
        }
    })
}

fn heading(label: &str, color: Color) -> Span<'static> {
    Span::styled(
        label.to_string(),
        Style::new().fg(color).add_modifier(Modifier::BOLD),
    )
}

pub fn transcript_lines(
    entries: &[TranscriptEntry],
    width: usize,
    expand: bool,
) -> Vec<Line<'static>> {
    let dim = Style::new().fg(Color::DarkGray);
    let mut results: HashMap<&str, (bool, &str)> = HashMap::new();
    for e in entries {
        if let TranscriptKind::ToolResult {
            tool_use_id,
            ok,
            summary,
        } = &e.kind
        {
            results.insert(tool_use_id.as_str(), (*ok, summary.as_str()));
        }
    }
    let used: std::collections::HashSet<&str> = entries
        .iter()
        .filter_map(|e| match &e.kind {
            TranscriptKind::ToolUse { tool_use_id, .. } => Some(tool_use_id.as_str()),
            _ => None,
        })
        .collect();
    let body_w = width.saturating_sub(2);
    let mut out: Vec<Line<'static>> = vec![];
    let mut last_blank = true;
    let gap = |out: &mut Vec<Line<'static>>, last_blank: &mut bool| {
        if !*last_blank {
            out.push(Line::raw(""));
            *last_blank = true;
        }
    };
    for e in entries {
        match &e.kind {
            TranscriptKind::UserMessage { text, queued } => {
                gap(&mut out, &mut last_blank);
                out.push(Line::from(vec![
                    heading("you", Color::Cyan),
                    Span::styled(if *queued { "  (queued steer)" } else { "" }, dim),
                ]));
                for l in wrap(text, body_w) {
                    out.push(Line::from(vec![
                        Span::styled("▌ ", Style::new().fg(Color::Cyan)),
                        Span::raw(l),
                    ]));
                }
                last_blank = false;
            }
            TranscriptKind::AssistantText { text, partial, .. } => {
                gap(&mut out, &mut last_blank);
                out.push(Line::from(vec![
                    heading("agent", Color::Magenta),
                    Span::styled(if *partial { "  …" } else { "" }, dim),
                ]));
                for l in wrap(text, body_w) {
                    out.push(Line::raw(format!("  {l}")));
                }
                last_blank = false;
            }
            TranscriptKind::Thinking {
                text,
                partial,
                duration_ms,
            } => {
                let label = match (partial, duration_ms) {
                    (false, Some(ms)) => format!("thought for {}", fmt_secs(*ms / 1000)),
                    (false, None) => "thought".to_string(),
                    (true, _) => "thinking…".to_string(),
                };
                let italic = dim.add_modifier(Modifier::ITALIC);
                let has_text = !text.trim().is_empty();
                let caret = if has_text && expand { "▾" } else { "▸" };
                out.push(Line::styled(format!("  {caret} {label}"), italic));
                if expand {
                    for l in text
                        .lines()
                        .take(30)
                        .flat_map(|l| wrap(l, body_w.saturating_sub(4)))
                    {
                        out.push(Line::styled(format!("    │ {l}"), italic));
                    }
                }
                last_blank = false;
            }
            TranscriptKind::ToolUse {
                tool_use_id,
                name,
                input,
            } => {
                let res = results.get(tool_use_id.as_str());
                let (mark, mcolor) = match res {
                    Some((true, _)) => ("✓", Color::Green),
                    Some((false, _)) => ("✗", Color::Red),
                    None => ("…", Color::Yellow),
                };
                let sum = tool_summary(name, input);
                let head = format!("{} {}", if expand { "▾" } else { "▸" }, name);
                let room = width.saturating_sub(head.chars().count() + 6);
                let mut spans = vec![
                    Span::styled(format!("  {head} "), Style::new().fg(Color::Blue)),
                    Span::raw(truncate(&sum, room.max(10))),
                    Span::raw(" "),
                    Span::styled(mark, Style::new().fg(mcolor)),
                ];
                if !expand {
                    if let Some((_, r)) = res {
                        let used_w: usize = spans.iter().map(|s| s.content.chars().count()).sum();
                        let left = width.saturating_sub(used_w + 2);
                        if left > 12 && !r.trim().is_empty() {
                            spans
                                .push(Span::styled(format!("  {}", truncate(r.trim(), left)), dim));
                        }
                    }
                }
                out.push(Line::from(spans));
                if expand {
                    let pretty = serde_json::to_string_pretty(input).unwrap_or_default();
                    for l in pretty
                        .lines()
                        .take(12)
                        .flat_map(|l| wrap(l, body_w.saturating_sub(4)))
                    {
                        out.push(Line::styled(format!("      {l}"), dim));
                    }
                    if let Some((_, r)) = res {
                        for l in r
                            .lines()
                            .take(15)
                            .flat_map(|l| wrap(l, body_w.saturating_sub(4)))
                        {
                            out.push(Line::styled(format!("    │ {l}"), dim));
                        }
                    }
                }
                last_blank = false;
            }
            TranscriptKind::ToolResult {
                tool_use_id,
                ok,
                summary,
            } => {
                if !used.contains(tool_use_id.as_str()) {
                    out.push(Line::styled(
                        format!(
                            "  {} {}",
                            if *ok { "✓" } else { "✗" },
                            truncate(summary, width.saturating_sub(6))
                        ),
                        dim,
                    ));
                    last_blank = false;
                }
            }
            TranscriptKind::PermissionPrompt {
                tool,
                input,
                decision,
                ..
            } => {
                gap(&mut out, &mut last_blank);
                let (state, color) = match decision {
                    None => ("pending", Color::Yellow),
                    Some(Decision::Allow) => ("allowed", Color::Green),
                    Some(Decision::Deny) => ("denied", Color::Red),
                };
                out.push(Line::from(vec![
                    Span::styled(
                        "? permission ",
                        Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(format!(
                        "{tool}: {} ",
                        truncate(&tool_summary(tool, input), width.saturating_sub(30).max(10))
                    )),
                    Span::styled(format!("[{state}]"), Style::new().fg(color)),
                ]));
                last_blank = false;
            }
            TranscriptKind::System { level, text } => {
                let color = match level {
                    SystemLevel::Info => Color::DarkGray,
                    SystemLevel::Warning => Color::Yellow,
                    SystemLevel::Error => Color::Red,
                };
                for l in wrap(text, body_w) {
                    out.push(Line::styled(format!("  • {l}"), Style::new().fg(color)));
                }
                last_blank = false;
            }
        }
    }
    out
}

fn fmt_secs(s: u64) -> String {
    if s < 60 {
        format!("{s}s")
    } else {
        format!("{}m{:02}s", s / 60, s % 60)
    }
}

/// Live activity line for a running turn: "Thinking… 4s" or "Running Bash… 2s". `None` when
/// the agent is not running or visible text is actively streaming. Elapsed is measured from
/// the last entry's timestamp (when the wait began).
pub fn activity_line(
    entries: &[TranscriptEntry],
    running: bool,
    now: orch_core::Timestamp,
) -> Option<Line<'static>> {
    if !running {
        return None;
    }
    let last = entries
        .iter()
        .rev()
        .find(|e| !matches!(e.kind, TranscriptKind::System { .. }))?;
    let label = match &last.kind {
        TranscriptKind::AssistantText { partial: true, .. } => return None,
        TranscriptKind::PermissionPrompt { decision: None, .. } => return None,
        TranscriptKind::ToolUse { name, .. } => format!("Running {name}…"),
        _ => "Thinking…".to_string(),
    };
    let secs = (now - last.ts).num_seconds().max(0) as u64;
    Some(Line::styled(
        format!("  ✻ {label} {}", fmt_secs(secs)),
        Style::new()
            .fg(Color::Yellow)
            .add_modifier(Modifier::ITALIC),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use orch_core::TaskId;
    use serde_json::json;

    fn e(seq: u64, kind: TranscriptKind) -> TranscriptEntry {
        TranscriptEntry {
            seq,
            task_id: TaskId::from("T"),
            session_id: None,
            ts: orch_core::now(),
            kind,
        }
    }

    fn text(lines: &[Line]) -> String {
        lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn thinking_collapses_and_activity_line() {
        let entries = vec![
            e(
                1,
                TranscriptKind::UserMessage {
                    text: "go".into(),
                    queued: false,
                },
            ),
            e(
                2,
                TranscriptKind::Thinking {
                    text: "hmm let me see".into(),
                    partial: false,
                    duration_ms: Some(12_400),
                },
            ),
        ];
        let c = text(&transcript_lines(&entries, 80, false));
        assert!(c.contains("▸ thought for 12s"), "{c}");
        assert!(!c.contains("hmm"), "{c}");
        let x = text(&transcript_lines(&entries, 80, true));
        assert!(
            x.contains("▾ thought for 12s") && x.contains("hmm let me see"),
            "{x}"
        );

        let now = orch_core::now();
        let l = activity_line(&entries, true, now).expect("indicator");
        assert!(l.to_string().contains("Thinking…"));
        assert!(activity_line(&entries, false, now).is_none());
        let mut streaming = entries.clone();
        streaming.push(e(
            3,
            TranscriptKind::AssistantText {
                message_id: "m".into(),
                text: "Hi".into(),
                partial: true,
            },
        ));
        assert!(activity_line(&streaming, true, now).is_none());
        streaming.push(e(
            4,
            TranscriptKind::ToolUse {
                tool_use_id: "t".into(),
                name: "Bash".into(),
                input: json!({}),
            },
        ));
        let l = activity_line(&streaming, true, now).expect("indicator");
        assert!(l.to_string().contains("Running Bash…"));
    }

    #[test]
    fn wraps_at_spaces_and_hard() {
        let w = wrap("hello world this is a long sentence", 12);
        assert!(w.iter().all(|l| l.chars().count() <= 12), "{w:?}");
        assert_eq!(w.join(" "), "hello world this is a long sentence");
        let w = wrap(&"x".repeat(30), 10);
        assert_eq!(w.len(), 3);
        assert_eq!(wrap("a\n\nb", 10), vec!["a", "", "b"]);
    }

    #[test]
    fn tool_calls_collapse_with_result() {
        let entries = vec![
            e(
                1,
                TranscriptKind::UserMessage {
                    text: "fix it".into(),
                    queued: false,
                },
            ),
            e(
                2,
                TranscriptKind::AssistantText {
                    message_id: "m".into(),
                    text: "Looking.".into(),
                    partial: false,
                },
            ),
            e(
                3,
                TranscriptKind::ToolUse {
                    tool_use_id: "t1".into(),
                    name: "Bash".into(),
                    input: json!({"command": "ls -la"}),
                },
            ),
            e(
                4,
                TranscriptKind::ToolResult {
                    tool_use_id: "t1".into(),
                    ok: true,
                    summary: "total 8\nfoo".into(),
                },
            ),
        ];
        let c = text(&transcript_lines(&entries, 80, false));
        assert!(c.contains("you") && c.contains("fix it"));
        assert!(c.contains("Looking."));
        assert!(c.contains("▸ Bash ls -la ✓"), "{c}");
        assert!(!c.contains("foo\n"), "result body is collapsed: {c}");
        let x = text(&transcript_lines(&entries, 80, true));
        assert!(x.contains("▾ Bash") && x.contains("│ foo"), "{x}");
    }

    #[test]
    fn permission_and_errors() {
        let entries = vec![
            e(
                1,
                TranscriptKind::PermissionPrompt {
                    permission_id: "p".into(),
                    tool: "Bash".into(),
                    input: json!({"command": "rm x"}),
                    decision: None,
                },
            ),
            e(
                2,
                TranscriptKind::System {
                    level: SystemLevel::Error,
                    text: "boom".into(),
                },
            ),
        ];
        let c = text(&transcript_lines(&entries, 80, false));
        assert!(c.contains("? permission Bash: rm x [pending]"), "{c}");
        assert!(c.contains("• boom"));
    }
}
