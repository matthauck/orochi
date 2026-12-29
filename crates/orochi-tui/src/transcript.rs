//! Transcript -> pre-wrapped styled lines (assistant text, collapsed tool calls). Pure.

use crate::theme;
use orochi_core::transcript::SystemLevel;
use orochi_core::{Decision, SubWorkActivity, SubWorkStatus, TranscriptEntry, TranscriptKind};
use ratatui::style::{Modifier, Style};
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
        "Edit" => crate::editdiff::summary(&crate::editdiff::file_edits(name, input))
            .or_else(|| s("file_path")),
        "Read" | "Write" | "MultiEdit" => s("file_path"),
        "NotebookEdit" => s("notebook_path").or_else(|| s("file_path")),
        "Grep" | "Glob" => s("pattern"),
        "WebFetch" => s("url"),
        "WebSearch" | "ToolSearch" => s("query"),
        "Task" | "Agent" => s("description"),
        "TaskCreate" => s("subject"),
        "TaskList" => Some(String::new()),
        "TaskGet" | "TaskUpdate" => {
            let id = match input.get("taskId") {
                Some(Value::String(v)) => format!("#{v}"),
                Some(Value::Number(n)) => format!("#{n}"),
                _ => String::new(),
            };
            let status = s("status").map(|v| v.replace('_', " "));
            Some(
                [Some(id), status, s("subject")]
                    .into_iter()
                    .flatten()
                    .filter(|p| !p.is_empty())
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        }
        "TodoWrite" | "mcp__orochi__todo_write" => {
            input.get("todos").and_then(Value::as_array).map(|todos| {
                let done = todos
                    .iter()
                    .filter(|t| t.get("status").and_then(Value::as_str) == Some("completed"))
                    .count();
                let now = todos
                    .iter()
                    .find(|t| t.get("status").and_then(Value::as_str) == Some("in_progress"))
                    .and_then(|t| {
                        t.get("activeForm")
                            .or_else(|| t.get("content"))
                            .and_then(Value::as_str)
                    });
                match now {
                    Some(n) => format!("{done}/{} done · {n}", todos.len()),
                    None => format!("{done}/{} done", todos.len()),
                }
            })
        }
        "Skill" => s("skill").map(|k| match s("args") {
            Some(a) => format!("{k} {a}"),
            None => k,
        }),
        "ExitPlanMode" => s("plan").map(|p| {
            p.lines()
                .next()
                .unwrap_or("")
                .trim_start_matches('#')
                .trim()
                .to_string()
        }),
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

/// `Task`/`Agent` calls are subagents.
/// A file edit as diff rows (`-` red, `+` green), `indent`ed and capped at `max` rows.
fn diff_lines(
    edits: &[crate::editdiff::FileEdit],
    width: usize,
    max: usize,
    indent: &str,
) -> Vec<Line<'static>> {
    let th = theme::theme();
    let room = width.saturating_sub(indent.chars().count() + 2).max(10);
    crate::editdiff::rows(edits, max)
        .into_iter()
        .map(|(sign, t)| {
            let (prefix, style) = match sign {
                '+' => ("+", th.ok),
                '-' => ("-", th.err),
                '@' => ("", th.text.add_modifier(Modifier::BOLD)),
                _ => ("", th.faint),
            };
            Line::styled(format!("{indent}{prefix}{}", truncate(&t, room)), style)
        })
        .collect()
}

fn is_subagent_tool(name: &str) -> bool {
    matches!(name, "Task" | "Agent")
}

fn is_background_bash(name: &str, input: &Value) -> bool {
    name == "Bash" && input.get("run_in_background") == Some(&Value::Bool(true))
}

/// The in-flight marker: a braille spinner driven by the wall clock (100 ms per frame).
fn spin(now: orochi_core::Timestamp) -> String {
    theme::spinner((now.timestamp_millis() / 100).max(0) as u64).to_string()
}

/// Status of a subagent / background call for display: (mark, style, text). The daemon's
/// `activity` is authoritative while it knows the id (a background launch's own tool_result
/// is only an ack); otherwise the tool result decides.
fn subwork_status(
    id: &str,
    started: orochi_core::Timestamp,
    result: Option<(bool, orochi_core::Timestamp)>,
    sub: &SubWorkActivity,
    now: orochi_core::Timestamp,
) -> (String, Style, String) {
    let th = theme::theme();
    let secs =
        |a: orochi_core::Timestamp, b: orochi_core::Timestamp| (b - a).num_seconds().max(0) as u64;
    if let Some(w) = sub.find(id) {
        return match w.status {
            SubWorkStatus::Running => (
                spin(now),
                th.warn,
                format!("running {}", fmt_secs(secs(w.started_at, now))),
            ),
            st => {
                let d = fmt_secs(secs(w.started_at, w.ended_at.unwrap_or(now)));
                match st {
                    SubWorkStatus::Done => ("✓".into(), th.ok, format!("done in {d}")),
                    SubWorkStatus::Failed => ("✗".into(), th.err, format!("failed after {d}")),
                    _ => ("■".into(), th.faint, format!("stopped after {d}")),
                }
            }
        };
    }
    match result {
        Some((true, at)) => (
            "✓".into(),
            th.ok,
            format!("done in {}", fmt_secs(secs(started, at))),
        ),
        Some((false, at)) => (
            "✗".into(),
            th.err,
            format!("failed after {}", fmt_secs(secs(started, at))),
        ),
        None => (
            spin(now),
            th.warn,
            format!("running {}", fmt_secs(secs(started, now))),
        ),
    }
}

/// Markdown-lite for prose: `#` headings in bold, list bullets and `code` spans left readable.
fn prose_line(l: &str) -> Line<'static> {
    let th = theme::theme();
    if l.trim_start().starts_with('#') {
        let t = l.trim_start().trim_start_matches('#').trim_start();
        return Line::styled(t.to_string(), th.bold());
    }
    Line::styled(l.to_string(), th.text)
}

/// Transcript -> styled lines wrapped to `width` (the reading column; the caller adds the
/// left margin). Layout: your messages carry an accent rail, the agent's prose is plain text,
/// each tool call is ONE line (`✓ Bash  cargo test`), thinking and session notes are faint,
/// warnings and errors are rail callouts.
pub fn transcript_lines(
    entries: &[TranscriptEntry],
    width: usize,
    expand: bool,
    sub: &SubWorkActivity,
    now: orochi_core::Timestamp,
) -> Vec<Line<'static>> {
    transcript_lines_with(entries, width, expand, sub, now, &[])
}

fn is_set_status(name: &str) -> bool {
    name == "set_status" || name == "mcp__orochi__set_status"
}

/// `◦ status: done — all green`, the reason on one line.
fn status_line(status: &str, reason: &str) -> String {
    if reason.trim().is_empty() {
        format!("◦ status: {status}")
    } else {
        format!("◦ status: {status} — {}", reason.replace('\n', " "))
    }
}

/// [`transcript_lines`] that also knows the task's diff comments: `[c:<id>]` tokens in your
/// messages render as `💬 path:lines`, and the agent's `comment_reply` calls as
/// `Replied to 💬 path:lines: <body>`.
pub fn transcript_lines_with(
    entries: &[TranscriptEntry],
    width: usize,
    expand: bool,
    sub: &SubWorkActivity,
    now: orochi_core::Timestamp,
    comments: &[orochi_core::Comment],
) -> Vec<Line<'static>> {
    let th = theme::theme();
    let dim = th.dim;
    let faint = th.faint;
    let mut results: HashMap<&str, (bool, &str, orochi_core::Timestamp)> = HashMap::new();
    // A subagent's own calls, grouped under the Task/Agent call that made them.
    let mut children: HashMap<&str, Vec<&TranscriptEntry>> = HashMap::new();
    for e in entries {
        match &e.kind {
            TranscriptKind::ToolResult {
                tool_use_id,
                ok,
                summary,
                ..
            } => {
                results.insert(tool_use_id.as_str(), (*ok, summary.as_str(), e.ts));
            }
            TranscriptKind::ToolUse {
                parent_tool_use_id: Some(p),
                ..
            } => children.entry(p.as_str()).or_default().push(e),
            _ => {}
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
    // Consecutive tool calls / thinking lines form a run with one blank line before it.
    let mut in_run = false;
    let gap = |out: &mut Vec<Line<'static>>, last_blank: &mut bool| {
        if !*last_blank {
            out.push(Line::raw(""));
            *last_blank = true;
        }
    };
    for e in entries {
        // A rewound part of the conversation: one line at its `rewind` entry, the entries
        // themselves only when expanded.
        if !expand && orochi_core::rewound(e.seq, entries) {
            continue;
        }
        match &e.kind {
            TranscriptKind::Rewind {
                from_seq,
                to_seq,
                turn,
                code,
            } => {
                in_run = false;
                let msgs = entries
                    .iter()
                    .filter(|x| (*from_seq..=*to_seq).contains(&x.seq))
                    .filter(|x| matches!(x.kind, TranscriptKind::UserMessage { notice: None, .. }))
                    .count();
                let to = match turn {
                    0 => "the start".to_string(),
                    n => format!("turn {n}"),
                };
                let files = if *code { ", files restored" } else { "" };
                let tail = if expand {
                    " · above, not part of the conversation"
                } else {
                    ""
                };
                gap(&mut out, &mut last_blank);
                out.push(Line::styled(
                    format!(
                        "↶ Rewound {msgs} message{} · back to {to}{files}{tail}",
                        if msgs == 1 { "" } else { "s" }
                    ),
                    dim,
                ));
                out.push(Line::raw(""));
                last_blank = true;
            }
            // orochi's own messages to the agent: one quiet line (the full text when expanded).
            TranscriptKind::UserMessage {
                text,
                notice: Some(n),
                withdrawn: false,
                ..
            } => {
                in_run = false;
                out.push(Line::styled(format!("↻ {}", n.label()), faint));
                if expand {
                    for l in wrap(text, body_w) {
                        out.push(Line::styled(format!("  {l}"), faint));
                    }
                }
                last_blank = false;
            }
            TranscriptKind::UserMessage {
                text,
                queued,
                withdrawn,
                steered,
                attachments,
                from_task,
                ..
            } => {
                in_run = false;
                gap(&mut out, &mut last_blank);
                // Another task's agent wrote it: say who, and show what it wrote (not the
                // header orochi put in front for the agent).
                let text = match from_task {
                    Some(f) => {
                        out.push(Line::from(vec![
                            Span::styled("▎ ", th.accent),
                            Span::styled(
                                format!(
                                    "↘ message from {}task “{}”",
                                    if f.untrusted { "untrusted " } else { "" },
                                    f.title
                                ),
                                th.accent.add_modifier(Modifier::BOLD),
                            ),
                        ]));
                        orochi_core::FromTask::body(text)
                    }
                    None => text.as_str(),
                };
                let note = if *withdrawn {
                    Some("withdrawn, back in your message box")
                } else if *steered {
                    Some("sent mid-turn")
                } else if *queued {
                    Some("queued, sent when the agent finishes")
                } else {
                    None
                };
                let (bar, body) = if *withdrawn {
                    (faint, faint.add_modifier(Modifier::CROSSED_OUT))
                } else {
                    (th.accent, th.text)
                };
                for l in wrap(&crate::review::expand_comment_refs(text, comments), body_w) {
                    out.push(Line::from(vec![
                        Span::styled("▎ ", bar),
                        Span::styled(l, body),
                    ]));
                }
                if !attachments.is_empty() {
                    out.push(Line::from(vec![
                        Span::styled("▎ ", bar),
                        Span::styled(
                            attachment_label(attachments),
                            faint.add_modifier(Modifier::ITALIC),
                        ),
                    ]));
                }
                if let Some(n) = note {
                    out.push(Line::from(vec![
                        Span::styled("▎ ", bar),
                        Span::styled(n.to_string(), faint.add_modifier(Modifier::ITALIC)),
                    ]));
                }
                out.push(Line::raw(""));
                last_blank = true;
            }
            TranscriptKind::AssistantText { text, partial, .. } => {
                in_run = false;
                gap(&mut out, &mut last_blank);
                let mut lines: Vec<Line<'static>> =
                    wrap(text, width).iter().map(|l| prose_line(l)).collect();
                if *partial {
                    if let Some(last) = lines.last_mut() {
                        last.spans.push(Span::styled(" ▍", th.accent));
                    }
                }
                out.extend(lines);
                last_blank = false;
            }
            TranscriptKind::Thinking {
                text,
                partial,
                duration_ms,
            } => {
                if !in_run {
                    gap(&mut out, &mut last_blank);
                    in_run = true;
                }
                let label = match (partial, duration_ms) {
                    (false, Some(ms)) => format!("thought for {}", fmt_secs(*ms / 1000)),
                    (false, None) => "thought".to_string(),
                    (true, _) => "thinking…".to_string(),
                };
                let italic = faint.add_modifier(Modifier::ITALIC);
                let has_text = !text.trim().is_empty();
                let caret = if has_text && expand { "▾" } else { "◌" };
                out.push(Line::styled(format!("{caret} {label}"), italic));
                if expand {
                    for l in text
                        .lines()
                        .take(30)
                        .flat_map(|l| wrap(l, body_w.saturating_sub(4)))
                    {
                        out.push(Line::styled(format!("  │ {l}"), italic));
                    }
                }
                last_blank = false;
            }
            // Nested calls are drawn under their parent; a subagent's prose is not drawn.
            TranscriptKind::ToolUse {
                parent_tool_use_id: Some(_),
                ..
            }
            | TranscriptKind::ToolResult {
                parent_tool_use_id: Some(_),
                ..
            }
            | TranscriptKind::SubagentText { .. } => {}
            TranscriptKind::ToolUse {
                tool_use_id,
                name,
                input,
                ..
            } if is_subagent_tool(name) || is_background_bash(name, input) => {
                if !in_run {
                    gap(&mut out, &mut last_blank);
                    in_run = true;
                }
                let res = results.get(tool_use_id.as_str());
                let (mark, mstyle, status) = subwork_status(
                    tool_use_id,
                    e.ts,
                    res.map(|(ok, _, at)| (*ok, *at)),
                    sub,
                    now,
                );
                let kids = children
                    .get(tool_use_id.as_str())
                    .map_or(&[][..], Vec::as_slice);
                let title = if is_subagent_tool(name) {
                    let ty = input.get("subagent_type").and_then(Value::as_str);
                    format!(
                        "Subagent: {}{}",
                        tool_summary(name, input),
                        ty.map(|t| format!(" ({t})")).unwrap_or_default()
                    )
                } else {
                    format!("Background: {}", tool_summary(name, input))
                };
                let mut parts = vec![];
                if !kids.is_empty() {
                    parts.push(format!(
                        "{} tool{}",
                        kids.len(),
                        if kids.len() == 1 { "" } else { "s" }
                    ));
                }
                parts.push(status);
                let tail = parts.join(" · ");
                let room = width.saturating_sub(tail.chars().count() + 6);
                out.push(Line::from(vec![
                    Span::styled(format!("{mark} "), mstyle),
                    Span::styled(
                        truncate(&title, room.max(12)),
                        th.violet.add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(format!("  {tail}"), dim),
                ]));
                if expand {
                    for k in kids {
                        if let TranscriptKind::ToolUse {
                            tool_use_id: kid,
                            name: kname,
                            input: kinput,
                            ..
                        } = &k.kind
                        {
                            let kmark = match results.get(kid.as_str()) {
                                Some((true, ..)) => "✓",
                                Some((false, ..)) => "✗",
                                None => "·",
                            };
                            let room = width.saturating_sub(kname.chars().count() + 8);
                            out.push(Line::styled(
                                format!(
                                    "  ↳ {kmark} {kname}  {}",
                                    truncate(&tool_summary(kname, kinput), room.max(10))
                                ),
                                faint,
                            ));
                        }
                    }
                    if let Some((_, r, _)) = res {
                        for l in r
                            .lines()
                            .take(8)
                            .flat_map(|l| wrap(l, body_w.saturating_sub(4)))
                        {
                            out.push(Line::styled(format!("  │ {l}"), faint));
                        }
                    }
                }
                last_blank = false;
            }
            // The end-of-turn status (added by the daemon as the turn ends): one quiet line.
            TranscriptKind::AgentStatus { status, reason } => {
                if !in_run {
                    gap(&mut out, &mut last_blank);
                    in_run = true;
                }
                let line = status_line(status.as_str(), reason.as_deref().unwrap_or(""));
                out.push(Line::styled(truncate(&line, width.max(10)), faint));
                last_blank = false;
            }
            // A `set_status` call (sessions from before the status line): the same quiet line;
            // its result is hidden (the call is `used`).
            TranscriptKind::ToolUse { name, input, .. } if is_set_status(name) => {
                if !in_run {
                    gap(&mut out, &mut last_blank);
                    in_run = true;
                }
                let status = input.get("status").and_then(Value::as_str).unwrap_or("?");
                let reason = input.get("reason").and_then(Value::as_str).unwrap_or("");
                out.push(Line::styled(
                    truncate(&status_line(status, reason), width.max(10)),
                    faint,
                ));
                last_blank = false;
            }
            TranscriptKind::ToolUse {
                tool_use_id,
                name,
                input,
                ..
            } if name == "comment_reply" || name == "mcp__orochi__comment_reply" => {
                if !in_run {
                    gap(&mut out, &mut last_blank);
                    in_run = true;
                }
                let (mark, mstyle) = match results.get(tool_use_id.as_str()) {
                    Some((true, ..)) => ("✓", th.ok),
                    Some((false, ..)) => ("✗", th.err),
                    None => ("·", th.warn),
                };
                let cid = input
                    .get("comment_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let chip = crate::review::expand_comment_refs(&format!("[c:{cid}]"), comments);
                let body = input.get("body").and_then(Value::as_str).unwrap_or("");
                let resolved = input.get("resolve").and_then(Value::as_bool) == Some(true);
                let head = format!(
                    "Replied to {chip}{}: ",
                    if resolved { " (resolved)" } else { "" }
                );
                let room = width.saturating_sub(head.chars().count() + 3);
                out.push(Line::from(vec![
                    Span::styled(format!("{mark} "), mstyle),
                    Span::styled(head, dim.add_modifier(Modifier::BOLD)),
                    Span::styled(truncate(&body.replace('\n', " "), room.max(10)), th.text),
                ]));
                last_blank = false;
            }
            TranscriptKind::ToolUse {
                tool_use_id,
                name,
                input,
                ..
            } => {
                if !in_run {
                    gap(&mut out, &mut last_blank);
                    in_run = true;
                }
                let res = results
                    .get(tool_use_id.as_str())
                    .map(|(ok, r, _)| (*ok, *r));
                let (mark, mstyle) = match res {
                    Some((true, _)) => ("✓".to_string(), th.ok),
                    Some((false, _)) => ("✗".to_string(), th.err),
                    None => (spin(now), th.warn),
                };
                let sum = tool_summary(name, input);
                let head_w = name.chars().count() + 4;
                let room = width.saturating_sub(head_w);
                let mut spans = vec![
                    Span::styled(format!("{mark} "), mstyle),
                    Span::styled(name.clone(), dim.add_modifier(Modifier::BOLD)),
                    Span::styled(format!("  {}", truncate(&sum, room.max(10))), dim),
                ];
                if !expand {
                    if let Some((ok, r)) = res {
                        let used_w: usize = spans.iter().map(|s| s.content.chars().count()).sum();
                        let left = width.saturating_sub(used_w + 3);
                        if left > 12 && !r.trim().is_empty() {
                            spans.push(Span::styled(
                                format!("  {}", truncate(&r.trim().replace('\t', " "), left)),
                                if ok { faint } else { th.err },
                            ));
                        }
                    }
                }
                out.push(Line::from(spans));
                if expand {
                    let edits = crate::editdiff::file_edits(name, input);
                    if edits.is_empty() {
                        let pretty = serde_json::to_string_pretty(input).unwrap_or_default();
                        for l in pretty
                            .lines()
                            .take(12)
                            .flat_map(|l| wrap(l, body_w.saturating_sub(4)))
                        {
                            out.push(Line::styled(format!("    {l}"), faint));
                        }
                    } else {
                        out.extend(diff_lines(&edits, body_w, 40, "    "));
                    }
                    if let Some((_, r)) = res {
                        for l in r
                            .lines()
                            .take(15)
                            .flat_map(|l| wrap(l, body_w.saturating_sub(4)))
                        {
                            out.push(Line::styled(format!("  │ {l}"), faint));
                        }
                    }
                }
                last_blank = false;
            }
            TranscriptKind::ToolResult {
                tool_use_id,
                ok,
                summary,
                ..
            } => {
                if !used.contains(tool_use_id.as_str()) {
                    out.push(Line::styled(
                        format!(
                            "{} {}",
                            if *ok { "✓" } else { "✗" },
                            truncate(summary, width.saturating_sub(4))
                        ),
                        faint,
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
                in_run = false;
                gap(&mut out, &mut last_blank);
                if crate::question::is_question_tool(tool) {
                    let (state, style) = match decision {
                        None => ("waiting for you", th.warn),
                        Some(Decision::Allow) => ("answered", th.ok),
                        Some(Decision::Deny) => ("skipped", th.err),
                    };
                    let qs = crate::question::parse(input);
                    let first = qs.first().map(|q| q.question.as_str()).unwrap_or("");
                    out.push(Line::from(vec![
                        Span::styled("▎ ", th.warn),
                        Span::styled("question  ", th.warn.add_modifier(Modifier::BOLD)),
                        Span::styled(
                            truncate(
                                first,
                                width.saturating_sub(state.chars().count() + 14).max(10),
                            ),
                            th.text,
                        ),
                        Span::styled(format!("  {state}"), style),
                    ]));
                    for (q, a) in crate::question::given(input) {
                        out.push(Line::styled(
                            truncate(&format!("  {q} → {a}"), width.saturating_sub(2).max(10)),
                            faint,
                        ));
                    }
                    last_blank = false;
                    continue;
                }
                let (state, style) = match decision {
                    None => ("waiting for you", th.warn),
                    Some(Decision::Allow) => ("allowed", th.ok),
                    Some(Decision::Deny) => ("denied", th.err),
                };
                out.push(Line::from(vec![
                    Span::styled("▎ ", th.warn),
                    Span::styled("permission  ", th.warn.add_modifier(Modifier::BOLD)),
                    Span::styled(
                        truncate(
                            &format!("{tool}  {}", tool_summary(tool, input)),
                            width.saturating_sub(state.chars().count() + 18).max(10),
                        ),
                        th.text,
                    ),
                    Span::styled(format!("  {state}"), style),
                ]));
                if decision.is_none() {
                    let edits = crate::editdiff::file_edits(tool, input);
                    out.extend(diff_lines(&edits, body_w, 24, "  "));
                }
                last_blank = false;
            }
            TranscriptKind::ShellRun(run) => {
                in_run = false;
                gap(&mut out, &mut last_blank);
                out.extend(shell_lines(run, width, expand, now));
                out.push(Line::raw(""));
                last_blank = true;
            }
            TranscriptKind::System { level, text } => {
                let (rail, style) = match level {
                    SystemLevel::Info => (None, faint),
                    SystemLevel::Warning => (Some(th.warn), th.warn),
                    SystemLevel::Error => (Some(th.err), th.err),
                };
                match rail {
                    // Warnings and errors are callouts: they must not scroll past unnoticed.
                    Some(rail) => {
                        gap(&mut out, &mut last_blank);
                        for l in wrap(text, body_w) {
                            out.push(Line::from(vec![
                                Span::styled("▎ ", rail),
                                Span::styled(l, style),
                            ]));
                        }
                        out.push(Line::raw(""));
                        last_blank = true;
                    }
                    None => {
                        for l in wrap(text, body_w) {
                            out.push(Line::styled(format!("· {l}"), style));
                        }
                        last_blank = false;
                    }
                }
            }
        }
    }
    out
}

/// Output lines of a shell run shown when collapsed (the last ones).
const SHELL_TAIL_LINES: usize = 12;

/// A `!` command: `$ command` on a shell rail, its output (the last lines unless expanded), and
/// how it ended. The agent never sees it.
pub fn shell_lines(
    run: &orochi_core::ShellRun,
    width: usize,
    expand: bool,
    now: orochi_core::Timestamp,
) -> Vec<Line<'static>> {
    use orochi_core::ShellStatus;
    let th = theme::theme();
    let rail = th.warn;
    let body_w = width.saturating_sub(2).max(8);
    let mut out = vec![];
    for (i, l) in wrap(&run.command, body_w.saturating_sub(2))
        .into_iter()
        .enumerate()
    {
        out.push(Line::from(vec![
            Span::styled("▎ ", rail),
            Span::styled(
                if i == 0 { "$ " } else { "  " },
                rail.add_modifier(Modifier::BOLD),
            ),
            Span::styled(l, th.bold()),
        ]));
    }
    let lines: Vec<String> = run
        .output
        .trim_end_matches('\n')
        .lines()
        .flat_map(|l| wrap(l, body_w))
        .collect();
    let skip = if expand {
        0
    } else {
        lines.len().saturating_sub(SHELL_TAIL_LINES)
    };
    if skip > 0 {
        out.push(Line::from(vec![
            Span::styled("▎ ", rail),
            Span::styled(
                format!("… {skip} more lines (e expands)"),
                th.faint.add_modifier(Modifier::ITALIC),
            ),
        ]));
    }
    for l in &lines[skip..] {
        out.push(Line::from(vec![
            Span::styled("▎ ", rail),
            Span::styled(l.clone(), th.dim),
        ]));
    }
    let secs =
        |a: orochi_core::Timestamp, b: orochi_core::Timestamp| (b - a).num_seconds().max(0) as u64;
    let took = fmt_secs(secs(run.started_at, run.finished_at.unwrap_or(now)));
    let (mark, style, text) = match run.status {
        ShellStatus::Running => (spin(now), th.warn, format!("running {took}")),
        ShellStatus::Exited if run.exit_code == Some(0) => {
            ("✓".into(), th.ok, format!("exit 0 · {took}"))
        }
        ShellStatus::Exited => (
            "✗".into(),
            th.err,
            format!("{} · {took}", orochi_core::shell::status_text(run)),
        ),
        ShellStatus::Killed => ("■".into(), th.faint, format!("killed after {took}")),
        ShellStatus::TimedOut => ("■".into(), th.err, format!("timed out after {took}")),
    };
    out.push(Line::from(vec![
        Span::styled("▎ ", rail),
        Span::styled(format!("{mark} {text}"), style),
        Span::styled("  · not sent to the agent", th.faint),
    ]));
    out
}

fn fmt_secs(s: u64) -> String {
    if s < 60 {
        format!("{s}s")
    } else {
        format!("{}m{:02}s", s / 60, s % 60)
    }
}

/// Live activity line: "Thinking… 4s" or "Running Bash… 2s" while a turn runs, with the running
/// sub-work appended ("· 1 subagent · 1 background"); when the agent is idle but sub-work runs,
/// just "1 background running". `None` when nothing to say or visible text is streaming. Elapsed
/// is measured from the last top-level entry's timestamp (when the wait began).
pub fn activity_line(
    entries: &[TranscriptEntry],
    running: bool,
    now: orochi_core::Timestamp,
    sub: &SubWorkActivity,
) -> Option<Line<'static>> {
    let style = theme::theme().accent;
    let spin = spin(now);
    let suffix = sub.summary();
    if !running {
        let s = suffix?;
        return Some(Line::styled(format!("{spin} {s} running"), style));
    }
    let last = entries.iter().rev().find(|e| match &e.kind {
        TranscriptKind::System { .. }
        | TranscriptKind::ShellRun(_)
        | TranscriptKind::Rewind { .. }
        | TranscriptKind::SubagentText { .. } => false,
        TranscriptKind::ToolUse {
            parent_tool_use_id, ..
        }
        | TranscriptKind::ToolResult {
            parent_tool_use_id, ..
        } => parent_tool_use_id.is_none(),
        _ => true,
    })?;
    let label = match &last.kind {
        TranscriptKind::AssistantText { partial: true, .. } => return None,
        TranscriptKind::PermissionPrompt { decision: None, .. } => return None,
        TranscriptKind::ToolUse { name, .. } => format!("Running {name}…"),
        _ => "Thinking…".to_string(),
    };
    let secs = (now - last.ts).num_seconds().max(0) as u64;
    let more = suffix.map(|s| format!(" · {s}")).unwrap_or_default();
    Some(Line::styled(
        format!("{spin} {label} {}{more}", fmt_secs(secs)),
        style,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use orochi_core::TaskId;
    use serde_json::json;

    fn e(seq: u64, kind: TranscriptKind) -> TranscriptEntry {
        TranscriptEntry {
            seq,
            task_id: TaskId::from("T"),
            session_id: None,
            ts: orochi_core::now(),
            kind,
        }
    }

    fn none() -> SubWorkActivity {
        SubWorkActivity::default()
    }

    fn text(lines: &[Line]) -> String {
        lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn orochi_notices_are_one_line_until_expanded() {
        let msg = e(
            1,
            TranscriptKind::UserMessage {
                text: "orochi is about to restart, which will kill this session's subagents".into(),
                queued: false,
                withdrawn: false,
                steered: true,
                attachments: vec![],
                pasted: vec![],
                notice: Some(orochi_core::Notice::RestartPending),
                from_task: None,
                deliver_at: None,
            },
        );
        let lines = transcript_lines(
            std::slice::from_ref(&msg),
            100,
            false,
            &none(),
            orochi_core::now(),
        );
        let out = text(&lines);
        assert!(out.contains("↻ Restart pending"), "{out}");
        assert!(!out.contains("about to restart"), "{out}");
        assert!(!out.contains("sent mid-turn"), "{out}");
        let out = text(&transcript_lines(
            &[msg],
            100,
            true,
            &none(),
            orochi_core::now(),
        ));
        assert!(out.contains("about to restart"), "{out}");
    }

    #[test]
    fn messages_from_other_tasks_name_the_sender_without_the_header() {
        let msg = e(
            1,
            TranscriptKind::UserMessage {
                text: "[from task \"mid\" (01X), another orochi task.]\n\nAPI ready".into(),
                queued: false,
                withdrawn: false,
                steered: false,
                attachments: vec![],
                pasted: vec![],
                notice: None,
                from_task: Some(orochi_core::FromTask {
                    task_id: "01X".into(),
                    title: "mid".into(),
                    untrusted: false,
                }),
                deliver_at: None,
            },
        );
        let out = text(&transcript_lines(
            std::slice::from_ref(&msg),
            100,
            false,
            &none(),
            orochi_core::now(),
        ));
        assert!(out.contains("↘ message from task “mid”"), "{out}");
        assert!(out.contains("API ready"), "{out}");
        assert!(!out.contains("[from task"), "{out}");

        let mut untrusted = msg;
        if let TranscriptKind::UserMessage {
            from_task: Some(f), ..
        } = &mut untrusted.kind
        {
            f.untrusted = true;
        }
        let out = text(&transcript_lines(
            &[untrusted],
            100,
            false,
            &none(),
            orochi_core::now(),
        ));
        assert!(out.contains("↘ message from untrusted task “mid”"), "{out}");
    }

    #[test]
    fn comment_refs_and_agent_replies_render_as_chips() {
        use crate::review::tests::comment;
        use orochi_core::{CommentSide, CommentStatus};
        let c = comment(
            "01JABC",
            "src/config/loader.rs",
            CommentSide::New,
            14,
            15,
            CommentStatus::Sent,
        );
        let entries = vec![
            e(
                1,
                TranscriptKind::UserMessage {
                    text:
                        "Review comments (1).\n\n[c:01JABC] src/config/loader.rs:14-15 @ abc\nfix"
                            .into(),
                    queued: false,
                    withdrawn: false,
                    steered: false,
                    attachments: vec![],
                    pasted: vec![],
                    notice: None,
                    from_task: None,
                    deliver_at: None,
                },
            ),
            e(
                2,
                TranscriptKind::ToolUse {
                    tool_use_id: "t1".into(),
                    name: "mcp__orochi__comment_reply".into(),
                    input: json!({"comment_id": "01JABC", "body": "Done.", "resolve": true}),
                    parent_tool_use_id: None,
                },
            ),
            e(
                3,
                TranscriptKind::ToolResult {
                    tool_use_id: "t1".into(),
                    ok: true,
                    summary: "{}".into(),
                    parent_tool_use_id: None,
                },
            ),
        ];
        let out = text(&transcript_lines_with(
            &entries,
            100,
            false,
            &none(),
            orochi_core::now(),
            &[c],
        ));
        assert!(
            out.contains("💬 loader.rs:14-15 src/config/loader.rs:14-15 @ abc"),
            "{out}"
        );
        assert!(!out.contains("[c:01JABC]"), "{out}");
        assert!(
            out.contains("✓ Replied to 💬 loader.rs:14-15 (resolved): Done."),
            "{out}"
        );
        // Without the comment list the chip degrades to a plain "comment".
        let out = text(&transcript_lines(
            &entries,
            100,
            false,
            &none(),
            orochi_core::now(),
        ));
        assert!(
            out.contains("Replied to 💬 comment (resolved): Done."),
            "{out}"
        );
    }

    #[test]
    fn set_status_renders_one_quiet_line_and_hides_its_result() {
        let entries = vec![
            e(
                1,
                TranscriptKind::ToolUse {
                    tool_use_id: "t1".into(),
                    name: "mcp__orochi__set_status".into(),
                    input: json!({"status": "done", "reason": "all green"}),
                    parent_tool_use_id: None,
                },
            ),
            e(
                2,
                TranscriptKind::ToolResult {
                    tool_use_id: "t1".into(),
                    ok: true,
                    summary: "status recorded: done".into(),
                    parent_tool_use_id: None,
                },
            ),
        ];
        let out = text(&transcript_lines(
            &entries,
            100,
            false,
            &none(),
            orochi_core::now(),
        ));
        assert!(out.contains("◦ status: done — all green"), "{out}");
        assert!(!out.contains("recorded"), "{out}");
    }

    #[test]
    fn agent_status_entry_renders_one_quiet_line_where_it_is() {
        let entries = vec![
            e(
                1,
                TranscriptKind::AssistantText {
                    message_id: "m1".into(),
                    text: "final words".into(),
                    partial: false,
                },
            ),
            e(
                2,
                TranscriptKind::AgentStatus {
                    status: orochi_core::AgentStatus::NeedsInput,
                    reason: Some("go-ahead?".into()),
                },
            ),
        ];
        let out = text(&transcript_lines(
            &entries,
            100,
            false,
            &none(),
            orochi_core::now(),
        ));
        let (a, b) = (
            out.find("final words"),
            out.find("◦ status: needs_input — go-ahead?"),
        );
        assert!(a.is_some() && a < b, "{out}");
    }

    #[test]
    fn thinking_collapses_and_activity_line() {
        let entries = vec![
            e(
                1,
                TranscriptKind::UserMessage {
                    text: "go".into(),
                    queued: false,
                    withdrawn: false,
                    steered: false,
                    attachments: vec![],
                    pasted: vec![],
                    notice: None,
                    from_task: None,
                    deliver_at: None,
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
        let c = text(&transcript_lines(
            &entries,
            80,
            false,
            &none(),
            orochi_core::now(),
        ));
        assert!(c.contains("◌ thought for 12s"), "{c}");
        assert!(!c.contains("hmm"), "{c}");
        let x = text(&transcript_lines(
            &entries,
            80,
            true,
            &none(),
            orochi_core::now(),
        ));
        assert!(
            x.contains("▾ thought for 12s") && x.contains("hmm let me see"),
            "{x}"
        );

        let now = orochi_core::now();
        let l = activity_line(&entries, true, now, &none()).expect("indicator");
        assert!(l.to_string().contains("Thinking…"));
        assert!(activity_line(&entries, false, now, &none()).is_none());
        let mut streaming = entries.clone();
        streaming.push(e(
            3,
            TranscriptKind::AssistantText {
                message_id: "m".into(),
                text: "Hi".into(),
                partial: true,
            },
        ));
        assert!(activity_line(&streaming, true, now, &none()).is_none());
        streaming.push(e(
            4,
            TranscriptKind::ToolUse {
                tool_use_id: "t".into(),
                name: "Bash".into(),
                input: json!({}),
                parent_tool_use_id: None,
            },
        ));
        let l = activity_line(&streaming, true, now, &none()).expect("indicator");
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
                    withdrawn: false,
                    steered: false,
                    attachments: vec![],
                    pasted: vec![],
                    notice: None,
                    from_task: None,
                    deliver_at: None,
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
                    parent_tool_use_id: None,
                },
            ),
            e(
                4,
                TranscriptKind::ToolResult {
                    tool_use_id: "t1".into(),
                    ok: true,
                    summary: "total 8\nfoo".into(),
                    parent_tool_use_id: None,
                },
            ),
        ];
        let c = text(&transcript_lines(
            &entries,
            80,
            false,
            &none(),
            orochi_core::now(),
        ));
        assert!(c.contains("▎ fix it"), "user rail: {c}");
        assert!(c.contains("Looking."));
        assert!(c.contains("✓ Bash  ls -la"), "{c}");
        assert!(!c.contains("foo\n"), "result body is collapsed: {c}");
        let x = text(&transcript_lines(
            &entries,
            80,
            true,
            &none(),
            orochi_core::now(),
        ));
        assert!(x.contains("✓ Bash") && x.contains("│ foo"), "{x}");
    }

    #[test]
    fn subagent_block_groups_nested_calls_and_shows_status() {
        use orochi_core::{SubWork, SubWorkStatus};
        let t0 = orochi_core::now();
        let entries = vec![
            e(
                1,
                TranscriptKind::ToolUse {
                    tool_use_id: "a1".into(),
                    name: "Agent".into(),
                    input: json!({"description": "read the file", "subagent_type": "general-purpose"}),
                    parent_tool_use_id: None,
                },
            ),
            e(
                2,
                TranscriptKind::ToolUse {
                    tool_use_id: "n1".into(),
                    name: "Read".into(),
                    input: json!({"file_path": "a.txt"}),
                    parent_tool_use_id: Some("a1".into()),
                },
            ),
            e(
                3,
                TranscriptKind::ToolResult {
                    tool_use_id: "n1".into(),
                    ok: true,
                    summary: "hi".into(),
                    parent_tool_use_id: Some("a1".into()),
                },
            ),
            e(
                4,
                TranscriptKind::ToolUse {
                    tool_use_id: "b1".into(),
                    name: "Bash".into(),
                    input: json!({"command": "sleep 20", "run_in_background": true}),
                    parent_tool_use_id: None,
                },
            ),
            // Only an ack: the daemon's activity decides that it is still running.
            e(
                5,
                TranscriptKind::ToolResult {
                    tool_use_id: "b1".into(),
                    ok: true,
                    summary: "Command running in background".into(),
                    parent_tool_use_id: None,
                },
            ),
        ];
        let w = |id: &str, status, secs_ago: i64| SubWork {
            id: id.into(),
            label: "x".into(),
            detail: None,
            backgrounded: true,
            status,
            started_at: t0 - chrono::Duration::seconds(secs_ago),
            ended_at: (status != SubWorkStatus::Running)
                .then(|| t0 - chrono::Duration::seconds(secs_ago - 63)),
            tool_uses: 1,
            current_tool: None,
        };
        let sub = SubWorkActivity {
            subagents: vec![w("a1", SubWorkStatus::Done, 100)],
            background: vec![w("b1", SubWorkStatus::Running, 42)],
        };
        let c = text(&transcript_lines(&entries, 100, false, &sub, t0));
        assert!(
            c.contains("Subagent: read the file (general-purpose)")
                && c.contains("1 tool · done in 1m03s"),
            "{c}"
        );
        assert!(
            c.contains("Background: sleep 20") && c.contains("running 42s"),
            "{c}"
        );
        assert!(
            !c.contains("Read a.txt"),
            "nested call hidden when collapsed: {c}"
        );
        assert!(!c.contains("Command running"), "{c}");
        let x = text(&transcript_lines(&entries, 100, true, &sub, t0));
        assert!(x.contains("↳ ✓ Read  a.txt"), "{x}");

        // Live line: nested entries never count as the agent's current tool; sub-work is named.
        let l = activity_line(&entries, true, t0, &sub).unwrap().to_string();
        assert!(l.contains("Thinking…") && l.contains("1 background"), "{l}");
        let idle = activity_line(&entries, false, t0, &sub)
            .unwrap()
            .to_string();
        assert!(idle.contains("1 background running"), "{idle}");
        assert!(activity_line(&entries, false, t0, &none()).is_none());
    }

    #[test]
    fn codex_file_changes_render_as_diffs() {
        let input = json!({"file_path": "/w/a.rs", "changes": [
            {"path": "/w/a.rs", "kind": {"type": "update", "move_path": null},
             "diff": "@@ -1 +1 @@\n-old\n+new\n"},
            {"path": "/w/n.txt", "kind": {"type": "add"}, "diff": "hi\n"}]});
        let entries = vec![
            e(
                1,
                TranscriptKind::ToolUse {
                    tool_use_id: "t1".into(),
                    name: "Edit".into(),
                    input: input.clone(),
                    parent_tool_use_id: None,
                },
            ),
            e(
                2,
                TranscriptKind::PermissionPrompt {
                    permission_id: "p".into(),
                    tool: "Edit".into(),
                    input,
                    decision: None,
                },
            ),
        ];
        let now = orochi_core::now();
        let c = text(&transcript_lines(&entries, 80, false, &none(), now));
        assert!(c.contains("Edit  /w/a.rs +1 more file"), "{c}");
        assert!(
            c.contains("-old") && c.contains("+new") && c.contains("+hi"),
            "prompt shows the diff: {c}"
        );
        assert!(c.contains("/w/n.txt (new file)  +1 −0"), "{c}");
        let x = text(&transcript_lines(&entries, 80, true, &none(), now));
        assert!(x.contains("-old") && !x.contains("\"changes\""), "{x}");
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
        let c = text(&transcript_lines(
            &entries,
            80,
            false,
            &none(),
            orochi_core::now(),
        ));
        assert!(
            c.contains("▎ permission  Bash  rm x  waiting for you"),
            "{c}"
        );
        assert!(c.contains("▎ boom"), "errors are callouts: {c}");
    }

    #[test]
    fn question_prompts_render_as_questions() {
        let input = json!({"questions": [
            {"question": "Which db?", "header": "DB", "multiSelect": false,
             "options": [{"label": "pg", "description": ""}]}],
            "answers": {"Which db?": "pg"}});
        let mk = |decision| {
            vec![e(
                1,
                TranscriptKind::PermissionPrompt {
                    permission_id: "p".into(),
                    tool: "AskUserQuestion".into(),
                    input: input.clone(),
                    decision,
                },
            )]
        };
        let render = |d| {
            text(&transcript_lines(
                &mk(d),
                80,
                false,
                &none(),
                orochi_core::now(),
            ))
        };
        let w = render(None);
        assert!(w.contains("▎ question  Which db?  waiting for you"), "{w}");
        let a = render(Some(Decision::Allow));
        assert!(
            a.contains("answered") && a.contains("  Which db? → pg"),
            "{a}"
        );
        assert!(render(Some(Decision::Deny)).contains("skipped"));
    }
}

/// `[2 images, spec.pdf, notes.md]`: inline images counted, other files by name.
fn attachment_label(atts: &[orochi_core::AttachmentRef]) -> String {
    let images = atts
        .iter()
        .filter(|a| is_inline_image(&a.media_type))
        .count();
    let mut parts = Vec::new();
    if images > 0 {
        parts.push(format!(
            "{images} image{}",
            if images == 1 { "" } else { "s" }
        ));
    }
    for a in atts.iter().filter(|a| !is_inline_image(&a.media_type)) {
        parts.push(a.name.clone().unwrap_or_else(|| a.media_type.clone()));
    }
    format!("[{}]", parts.join(", "))
}

/// PNG/JPEG/GIF/WebP: sent inline (mirrors `orochi_harness::is_inline_image`; the TUI does not
/// depend on the harness crate).
fn is_inline_image(m: &str) -> bool {
    matches!(m, "image/png" | "image/jpeg" | "image/gif" | "image/webp")
}

#[cfg(test)]
mod attachment_label_tests {
    use super::attachment_label;
    use orochi_core::AttachmentRef;

    #[test]
    fn counts_images_and_names_files() {
        let r = |m: &str, n: Option<&str>| AttachmentRef {
            id: "x".into(),
            media_type: m.into(),
            size: 1,
            name: n.map(Into::into),
        };
        assert_eq!(attachment_label(&[r("image/png", None)]), "[1 image]");
        assert_eq!(
            attachment_label(&[
                r("image/png", None),
                r("image/gif", None),
                r("application/pdf", Some("spec.pdf")),
                r("text/plain", None),
            ]),
            "[2 images, spec.pdf, text/plain]"
        );
    }
}

#[cfg(test)]
mod builtin_summary_tests {
    use super::tool_summary;
    use serde_json::json;

    #[test]
    fn task_list_and_other_builtins_are_summarized() {
        assert_eq!(
            tool_summary(
                "TodoWrite",
                &json!({"todos": [
                    {"content": "A", "status": "completed"},
                    {"content": "B", "status": "in_progress", "activeForm": "Doing B"}
                ]})
            ),
            "1/2 done · Doing B"
        );
        assert_eq!(
            tool_summary(
                "mcp__orochi__todo_write",
                &json!({"todos": [{"content": "A", "status": "pending"}]})
            ),
            "0/1 done"
        );
        assert_eq!(
            tool_summary(
                "TaskUpdate",
                &json!({"taskId": "2", "status": "in_progress"})
            ),
            "#2 in progress"
        );
        assert_eq!(tool_summary("TaskList", &json!({})), "");
        assert_eq!(
            tool_summary("Skill", &json!({"skill": "pdf", "args": "x"})),
            "pdf x"
        );
        assert_eq!(
            tool_summary("ExitPlanMode", &json!({"plan": "# Fix it\n\n1. a"})),
            "Fix it"
        );
    }
}

#[cfg(test)]
mod shell_render_tests {
    use super::*;
    use orochi_core::{ShellRun, ShellStatus};

    #[test]
    fn shell_run_shows_command_tail_of_output_and_status() {
        let t0 = orochi_core::now();
        let output: String = (1..=20).map(|i| format!("line {i}\n")).collect();
        let mut run = ShellRun {
            run_id: "R".into(),
            command: "cargo test".into(),
            cwd: "/w".into(),
            status: ShellStatus::Exited,
            started_at: t0,
            finished_at: Some(t0 + chrono::Duration::seconds(3)),
            exit_code: Some(2),
            signal: None,
            output,
            output_bytes: 0,
            omitted_bytes: 0,
        };
        let text = |l: &[Line]| l.iter().map(|l| l.to_string()).collect::<Vec<_>>();
        let lines = text(&shell_lines(&run, 60, false, t0));
        assert_eq!(lines[0], "▎ $ cargo test");
        assert_eq!(lines[1], "▎ … 8 more lines (e expands)");
        assert_eq!(lines[2], "▎ line 9");
        assert!(lines.last().unwrap().contains("✗ exit 2 · 3s"), "{lines:?}");
        assert!(lines.last().unwrap().contains("not sent to the agent"));
        assert_eq!(text(&shell_lines(&run, 60, true, t0)).len(), 22);
        run.status = ShellStatus::Running;
        run.finished_at = None;
        let last = text(&shell_lines(
            &run,
            60,
            false,
            t0 + chrono::Duration::seconds(5),
        ));
        assert!(last.last().unwrap().contains("running 5s"));
    }
}
