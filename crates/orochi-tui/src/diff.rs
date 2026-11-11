//! Diff pager data: the daemon's structured diff -> unified text -> styled lines.
//!
//! The built-in renderer is always available; when `delta` is on PATH each file's unified text is
//! piped through it instead and the ANSI output is parsed back into styled lines.

use crate::review::{self, Stop, ViewSnapshot};
use crate::transcript::wrap;
use orochi_core::{Comment, CommentSide, CommentStatus};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use serde::Deserialize;
use std::io::Write;
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct DiffData {
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub to: String,
    /// Commit of the `to` side; `None` for the live working tree.
    #[serde(default)]
    pub to_commit: Option<String>,
    #[serde(default)]
    pub files: Vec<DiffFile>,
    /// The task works at the clone root and has not entered a worktree yet.
    #[serde(default)]
    pub no_worktree: bool,
    /// Turn views: the turn's prompt and stats (from `/turns`; filled in by the API layer).
    #[serde(skip)]
    pub turn_info: Option<Box<TurnInfo>>,
}

/// A turn's prompt and `(files, additions, deletions)` stats, for the diff bar.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnInfo {
    pub prompt: Option<String>,
    pub stats: Option<(u32, u32, u32)>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct DiffFile {
    pub path: String,
    #[serde(default)]
    pub old_path: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub binary: bool,
    #[serde(default)]
    pub additions: u32,
    #[serde(default)]
    pub deletions: u32,
    #[serde(default)]
    pub hunks: Vec<DiffHunk>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct DiffHunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    #[serde(default)]
    pub header: Option<String>,
    #[serde(default)]
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
pub struct DiffLine {
    pub kind: String,
    #[serde(default)]
    pub old: Option<u32>,
    #[serde(default)]
    pub new: Option<u32>,
    pub text: String,
}

/// Rendered pager content with jump targets (line indexes).
#[derive(Debug, Clone, Default)]
pub struct DiffRender {
    pub lines: Vec<Line<'static>>,
    pub file_offsets: Vec<usize>,
    /// Empty when rendered by an external tool (hunks can't be located in its output).
    pub hunk_offsets: Vec<usize>,
    /// Rows the line cursor can rest on (diff lines and comment cards), ascending by row. Only
    /// the built-in renderer produces them.
    pub stops: Vec<(usize, Stop)>,
    /// At least one comment card is part of this render.
    pub has_comments: bool,
}

impl DiffRender {
    pub fn stop_at(&self, row: usize) -> Option<&Stop> {
        self.stops
            .binary_search_by_key(&row, |(r, _)| *r)
            .ok()
            .map(|i| &self.stops[i].1)
    }
    pub fn row_of(&self, stop: &Stop) -> Option<usize> {
        self.stops.iter().find(|(_, s)| s == stop).map(|(r, _)| *r)
    }
}

impl DiffData {
    pub fn totals(&self) -> (u32, u32) {
        self.files
            .iter()
            .fold((0, 0), |a, f| (a.0 + f.additions, a.1 + f.deletions))
    }
}

fn hunk_header(h: &DiffHunk) -> String {
    let r = |s: u32, n: u32| {
        if n == 1 {
            s.to_string()
        } else {
            format!("{s},{n}")
        }
    };
    let mut out = format!(
        "@@ -{} +{} @@",
        r(h.old_start, h.old_lines),
        r(h.new_start, h.new_lines)
    );
    if let Some(t) = h.header.as_deref().filter(|t| !t.is_empty()) {
        out.push(' ');
        out.push_str(t);
    }
    out
}

/// One file as `git diff`-style unified text.
pub fn unified_file_text(f: &DiffFile) -> String {
    let old = f.old_path.as_deref().unwrap_or(&f.path);
    let mut s = format!("diff --git a/{old} b/{}\n", f.path);
    if f.binary {
        s.push_str(&format!("Binary files a/{old} and b/{} differ\n", f.path));
        return s;
    }
    let a = if f.status == "added" {
        "/dev/null".to_string()
    } else {
        format!("a/{old}")
    };
    let b = if f.status == "deleted" {
        "/dev/null".to_string()
    } else {
        format!("b/{}", f.path)
    };
    s.push_str(&format!("--- {a}\n+++ {b}\n"));
    for h in &f.hunks {
        s.push_str(&hunk_header(h));
        s.push('\n');
        for l in &h.lines {
            let p = match l.kind.as_str() {
                "add" => '+',
                "del" => '-',
                _ => ' ',
            };
            s.push(p);
            s.push_str(&l.text);
            s.push('\n');
        }
    }
    s
}

/// Whole diff as unified text (what gets piped to an external pager).
pub fn unified_text(d: &DiffData) -> String {
    d.files.iter().map(unified_file_text).collect()
}

/// Built-in colored unified rendering with line-number gutters (no comments).
pub fn render_builtin(d: &DiffData) -> DiffRender {
    render_review(d, &[], &ViewSnapshot::default(), 100)
}

fn status_style(s: CommentStatus) -> Style {
    let th = crate::theme::theme();
    match s {
        CommentStatus::Pending => th.warn,
        CommentStatus::Sent => th.accent,
        CommentStatus::Resolved => th.faint,
    }
}

/// The card shown under a commented line: a header (the cursor stop) and the wrapped body.
fn card_lines(c: &Comment, v: &ViewSnapshot, width: usize) -> Vec<Line<'static>> {
    let st = status_style(c.status);
    let a = &c.anchor;
    let mut head = format!(
        "{} · {}{}",
        review::status_str(c.status),
        review::range_label(a.start_line, a.end_line),
        if a.side == CommentSide::Old {
            " (old)"
        } else {
            ""
        }
    );
    if v.latest && review::hasmoved(c) {
        if let (Some(s), Some(e)) = (c.current_start_line, c.current_end_line) {
            head.push_str(&format!(" · moved to {}", review::range_label(s, e)));
        }
    }
    if c.outdated {
        head.push_str(" · outdated (quoted code is gone)");
    }
    if c.lines_changed_since_sent {
        head.push_str(" · code changed since sent");
    }
    if let Some(n) = c
        .sent_in_turn
        .filter(|_| c.status != CommentStatus::Pending)
    {
        head.push_str(&format!(" · sent in turn {n}"));
    }
    if c.author == orochi_core::CommentAuthor::Agent {
        head.push_str(" · Claude replied");
    } else if c.reply_to.is_some() {
        head.push_str(" · reply");
    }
    let mut out = vec![Line::from(vec![
        Span::styled("     ┃ ", st),
        Span::styled(head, st.add_modifier(Modifier::BOLD)),
    ])];
    let body_w = width.saturating_sub(10).max(20);
    for raw in c.body.trim().split('\n') {
        let wrapped = if raw.is_empty() {
            vec![String::new()]
        } else {
            wrap(raw, body_w)
        };
        for l in wrapped {
            out.push(Line::from(vec![Span::styled("     ┃ ", st), Span::raw(l)]));
        }
    }
    out
}

/// Built-in rendering with line-comment markers and cards (docs/api-m2.md "Re-anchoring": cards
/// sit under `current_end_line` in the latest view, under `anchor.end_line` in the exact snapshot).
pub fn render_review(
    d: &DiffData,
    comments: &[Comment],
    view: &ViewSnapshot,
    width: usize,
) -> DiffRender {
    let mut r = DiffRender::default();
    let th = crate::theme::theme();
    let file_style = th.text.add_modifier(Modifier::BOLD);
    let hunk_style = th.hunk;
    let dim = th.faint;
    let by_line = review::comments_by_line(comments, view);
    let items = review::nav_items(d);
    // Gutter marker per commented line (strongest status wins: pending > sent > resolved).
    let rank = |s: CommentStatus| match s {
        CommentStatus::Pending => 0,
        CommentStatus::Sent => 1,
        CommentStatus::Resolved => 2,
    };
    let mut marks: std::collections::HashMap<String, CommentStatus> = Default::default();
    for c in comments {
        if let Some((s, e)) = review::display_range(c, view) {
            for n in s..=e {
                let k = review::key(&c.anchor.path, c.anchor.side, n);
                match marks.get(&k) {
                    Some(old) if rank(*old) <= rank(c.status) => {}
                    _ => {
                        marks.insert(k, c.status);
                    }
                }
            }
        }
    }
    let push_cards = |r: &mut DiffRender, idx: &[usize]| {
        for &i in idx {
            let c = &comments[i];
            r.stops.push((r.lines.len(), Stop::Comment(c.id.0.clone())));
            r.lines.extend(card_lines(c, view, width));
            r.has_comments = true;
        }
    };
    let orphans = review::orphans(comments, view, &items);
    if !orphans.is_empty() {
        r.lines.push(Line::styled(
            format!(
                "── unplaced comments ({}): their lines are not in this diff ──",
                orphans.len()
            ),
            th.warn.add_modifier(Modifier::BOLD),
        ));
        push_cards(&mut r, &orphans);
        r.lines.push(Line::raw(""));
    }
    for f in &d.files {
        r.file_offsets.push(r.lines.len());
        let name = match &f.old_path {
            Some(o) if o != &f.path => format!("{o} -> {}", f.path),
            _ => f.path.clone(),
        };
        // File header: a full-width bar so it reads as a heading (and as the sticky header).
        r.lines.push(
            Line::from(vec![
                Span::styled(format!(" {name}"), file_style),
                Span::styled(format!("  {}", f.status), dim),
                Span::styled(format!("  +{}", f.additions), th.ok),
                Span::styled(format!(" -{}", f.deletions), th.err),
            ])
            .style(th.bar),
        );
        if f.binary {
            r.lines.push(Line::styled("      binary file", dim));
        }
        for h in &f.hunks {
            r.hunk_offsets.push(r.lines.len());
            r.lines.push(Line::styled(
                format!("      {}", hunk_header(h)),
                hunk_style,
            ));
            for l in &h.lines {
                // Added / removed lines get a tinted background across the whole row (the row
                // style) and a coloured sign + text; context lines stay in the plain foreground.
                let (mark, st, row_bg) = match l.kind.as_str() {
                    "add" => ('+', Style::new().fg(th.add.fg.unwrap_or_default()), th.add),
                    "del" => ('-', Style::new().fg(th.del.fg.unwrap_or_default()), th.del),
                    _ => (' ', th.text, th.text),
                };
                let row_style = Style::new().bg(row_bg.bg.unwrap_or_default());
                let row_style = if row_bg.bg.is_some() {
                    row_style
                } else {
                    Style::new()
                };
                let st = if th.is_mono() { Style::new() } else { st };
                let anchor = review::anchor_of(&f.path, l);
                let k = anchor
                    .as_ref()
                    .map(|a| review::key(&a.path, a.side, a.line));
                let marker = match k.as_ref().and_then(|k| marks.get(k)) {
                    Some(s) => Span::styled("●", status_style(*s)),
                    None => Span::raw(" "),
                };
                let n = |v: Option<u32>| v.map_or("    ".to_string(), |v| format!("{v:>4}"));
                if let Some(a) = anchor {
                    r.stops.push((r.lines.len(), Stop::Line(a)));
                }
                r.lines.push(
                    Line::from(vec![
                        marker,
                        Span::styled(format!("{} {}  ", n(l.old), n(l.new)), dim),
                        Span::styled(format!("{mark} {}", l.text.replace('\t', "    ")), st),
                    ])
                    .style(row_style),
                );
                if let Some(idx) = k.and_then(|k| by_line.get(&k)) {
                    push_cards(&mut r, idx);
                }
            }
        }
        r.lines.push(Line::raw(""));
    }
    if d.files.is_empty() && r.lines.is_empty() {
        if d.no_worktree {
            r.lines.push(Line::styled("  No worktree yet.", dim));
            r.lines.push(Line::styled(
                "  The agent is reading at the clone root; it takes a worktree (EnterWorktree) when it starts changing files.",
                dim,
            ));
        } else {
            r.lines.push(Line::styled("  No changes.", dim));
        }
    }
    r
}

/// Is an executable called `name` on PATH?
pub fn find_in_path(name: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// Render through `delta` (blocking: call from `spawn_blocking`). Falls back to the built-in
/// renderer for any file delta fails on.
pub fn render_with_delta(d: &DiffData, width: u16) -> DiffRender {
    let builtin = render_builtin(d);
    let mut r = DiffRender::default();
    for (i, f) in d.files.iter().enumerate() {
        r.file_offsets.push(r.lines.len());
        match run_delta(&unified_file_text(f), width) {
            Some(out) => r.lines.extend(parse_ansi(&out)),
            None => {
                let end = builtin
                    .file_offsets
                    .get(i + 1)
                    .copied()
                    .unwrap_or(builtin.lines.len());
                r.lines
                    .extend(builtin.lines[builtin.file_offsets[i]..end].iter().cloned());
            }
        }
        r.lines.push(Line::raw(""));
    }
    if d.files.is_empty() {
        return builtin;
    }
    r
}

fn run_delta(text: &str, width: u16) -> Option<String> {
    let mut child = Command::new("delta")
        .args([
            "--paging=never",
            "--color-only=false",
            &format!("--width={width}"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let input = text.to_string();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
    });
    let out = child.wait_with_output().ok()?;
    let _ = writer.join();
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

/// Parse SGR-colored text into styled lines. Other escape sequences are dropped.
pub fn parse_ansi(s: &str) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for raw in s.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        lines.push(parse_ansi_line(raw));
    }
    if lines.last().is_some_and(|l| l.spans.is_empty()) {
        lines.pop();
    }
    lines
}

fn parse_ansi_line(raw: &str) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut style = Style::new();
    let mut text = String::new();
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\x1b' {
            match chars.get(i + 1) {
                Some('[') => {
                    let mut j = i + 2;
                    while j < chars.len() && !(chars[j] >= '@' && chars[j] <= '~') {
                        j += 1;
                    }
                    if j < chars.len() && chars[j] == 'm' {
                        if !text.is_empty() {
                            spans.push(Span::styled(std::mem::take(&mut text), style));
                        }
                        let params: String = chars[i + 2..j].iter().collect();
                        style = apply_sgr(style, &params);
                    }
                    i = j + 1;
                }
                Some(']') => {
                    // OSC: until BEL or ST (ESC \).
                    let mut j = i + 2;
                    while j < chars.len()
                        && chars[j] != '\x07'
                        && !(chars[j] == '\x1b' && chars.get(j + 1) == Some(&'\\'))
                    {
                        j += 1;
                    }
                    i = if j < chars.len() && chars[j] == '\x1b' {
                        j + 2
                    } else {
                        j + 1
                    };
                }
                _ => i += 2,
            }
            continue;
        }
        if c == '\t' {
            text.push_str("    ");
        } else if !c.is_control() {
            text.push(c);
        }
        i += 1;
    }
    if !text.is_empty() {
        spans.push(Span::styled(text, style));
    }
    Line::from(spans)
}

fn basic(n: u8) -> Color {
    [
        Color::Black,
        Color::Red,
        Color::Green,
        Color::Yellow,
        Color::Blue,
        Color::Magenta,
        Color::Cyan,
        Color::Gray,
    ][n as usize % 8]
}
fn bright(n: u8) -> Color {
    [
        Color::DarkGray,
        Color::LightRed,
        Color::LightGreen,
        Color::LightYellow,
        Color::LightBlue,
        Color::LightMagenta,
        Color::LightCyan,
        Color::White,
    ][n as usize % 8]
}

fn apply_sgr(mut st: Style, params: &str) -> Style {
    let nums: Vec<u16> = if params.is_empty() {
        vec![0]
    } else {
        params
            .split([';', ':'])
            .map(|p| p.parse().unwrap_or(0))
            .collect()
    };
    let mut i = 0;
    while i < nums.len() {
        match nums[i] {
            0 => st = Style::new(),
            1 => st = st.add_modifier(Modifier::BOLD),
            2 => st = st.add_modifier(Modifier::DIM),
            3 => st = st.add_modifier(Modifier::ITALIC),
            4 => st = st.add_modifier(Modifier::UNDERLINED),
            7 => st = st.add_modifier(Modifier::REVERSED),
            22 => st = st.remove_modifier(Modifier::BOLD | Modifier::DIM),
            23 => st = st.remove_modifier(Modifier::ITALIC),
            24 => st = st.remove_modifier(Modifier::UNDERLINED),
            27 => st = st.remove_modifier(Modifier::REVERSED),
            n @ 30..=37 => st = st.fg(basic((n - 30) as u8)),
            39 => st.fg = None,
            n @ 40..=47 => st = st.bg(basic((n - 40) as u8)),
            49 => st.bg = None,
            n @ 90..=97 => st = st.fg(bright((n - 90) as u8)),
            n @ 100..=107 => st = st.bg(bright((n - 100) as u8)),
            n @ (38 | 48) => {
                let color = match nums.get(i + 1) {
                    Some(5) => {
                        let c = nums.get(i + 2).map(|v| Color::Indexed(*v as u8));
                        i += 2;
                        c
                    }
                    Some(2) => {
                        let c = match (nums.get(i + 2), nums.get(i + 3), nums.get(i + 4)) {
                            (Some(r), Some(g), Some(b)) => {
                                Some(Color::Rgb(*r as u8, *g as u8, *b as u8))
                            }
                            _ => None,
                        };
                        i += 4;
                        c
                    }
                    _ => None,
                };
                if let Some(c) = color {
                    st = if n == 38 { st.fg(c) } else { st.bg(c) };
                }
            }
            _ => {}
        }
        i += 1;
    }
    st
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn sample() -> DiffData {
        serde_json::from_value(serde_json::json!({
            "from": "base", "to": "live",
            "files": [
              {"path": "src/lib.rs", "status": "modified", "additions": 1, "deletions": 1, "binary": false,
               "hunks": [{"old_start": 10, "old_lines": 3, "new_start": 10, "new_lines": 3, "header": "fn main() {",
                 "lines": [
                   {"kind":"ctx","old":10,"new":10,"text":"    let a = 1;"},
                   {"kind":"del","old":11,"new":null,"text":"    old();"},
                   {"kind":"add","old":null,"new":11,"text":"    new();"}]}]},
              {"path": "new.txt", "status": "added", "additions": 1, "deletions": 0, "binary": false,
               "hunks": [{"old_start": 0, "old_lines": 0, "new_start": 1, "new_lines": 1, "header": null,
                 "lines": [{"kind":"add","old":null,"new":1,"text":"hello"}]}]}
            ]
        }))
        .unwrap()
    }

    #[test]
    fn unified_text_shape() {
        let t = unified_text(&sample());
        assert!(t.starts_with("diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -10,3 +10,3 @@ fn main() {\n"));
        assert!(t.contains("\n-    old();\n+    new();\n"));
        assert!(t.contains("--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+hello\n"));
    }

    #[test]
    fn builtin_has_offsets_and_colors() {
        let r = render_builtin(&sample());
        assert_eq!(r.file_offsets.len(), 2);
        assert_eq!(r.hunk_offsets.len(), 2);
        assert!(r.file_offsets[1] > r.file_offsets[0]);
        let add = r
            .lines
            .iter()
            .find(|l| l.to_string().contains("+     new();"))
            .unwrap();
        assert_eq!(
            add.spans.last().unwrap().style.fg,
            crate::theme::theme().add.fg
        );
        assert!(add.style.bg.is_some(), "tinted row");
        let del = r
            .lines
            .iter()
            .find(|l| l.to_string().contains("-     old();"))
            .unwrap();
        assert_eq!(
            del.spans.last().unwrap().style.fg,
            crate::theme::theme().del.fg
        );
    }

    #[test]
    fn ansi_parses_colors_and_drops_osc() {
        let l = parse_ansi("\x1b[1;31mred\x1b[0m plain \x1b]8;;http://x\x1b\\link\x1b]8;;\x1b\\ \x1b[38;2;1;2;3mrgb\x1b[0m\n");
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].to_string(), "red plain link rgb");
        assert_eq!(l[0].spans[0].style.fg, Some(Color::Red));
        assert!(l[0].spans[0].style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(
            l[0].spans.last().unwrap().style.fg,
            Some(Color::Rgb(1, 2, 3))
        );
    }

    #[test]
    fn ansi_256_and_bg() {
        let l = parse_ansi("\x1b[38;5;196;48;5;22mx\x1b[m");
        assert_eq!(l[0].spans[0].style.fg, Some(Color::Indexed(196)));
        assert_eq!(l[0].spans[0].style.bg, Some(Color::Indexed(22)));
    }
}
