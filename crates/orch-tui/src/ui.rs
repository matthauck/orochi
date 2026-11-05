//! Rendering. `draw` is a pure function of the model (tested with ratatui's `TestBackend`).

use crate::commands::COMMANDS;
use crate::keymap::keys_for;
use crate::model::*;
use crate::transcript::{transcript_lines, truncate, wrap};
use orch_core::*;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

const DIM: Style = Style::new().fg(Color::DarkGray);
const BOLD: Style = Style::new().add_modifier(Modifier::BOLD);

fn tone_style(t: Tone) -> Style {
    match t {
        Tone::Plain => Style::new(),
        Tone::Me => Style::new().fg(Color::Cyan),
        Tone::Agent => Style::new().fg(Color::Blue),
        Tone::Ok => Style::new().fg(Color::Green),
        Tone::Warn => Style::new().fg(Color::Yellow),
        Tone::Err => Style::new().fg(Color::Red),
        Tone::Dim => DIM,
    }
}

fn pad(s: &str, w: usize) -> String {
    let n = s.chars().count();
    if n >= w {
        s.chars().take(w).collect()
    } else {
        format!("{s}{}", " ".repeat(w - n))
    }
}

pub fn draw(f: &mut Frame, m: &Model) {
    let area = f.area();
    let [head, body, foot] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(area);
    draw_header(f, head, m);
    match &m.screen {
        Screen::List => draw_list(f, body, m),
        Screen::Task(p) => draw_task(f, body, m, p),
    }
    draw_footer(f, foot, m);
    if let Some(ov) = &m.overlay {
        draw_overlay(f, area, m, ov);
    }
}

fn draw_header(f: &mut Frame, area: Rect, m: &Model) {
    let mut spans = vec![
        Span::styled(
            " orch ",
            Style::new()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
    ];
    for v in ListView::ALL {
        let count = match v {
            ListView::Inbox => m.inbox_count(),
            ListView::Drafts => m.drafts.len(),
            ListView::Tasks => m
                .tasks
                .values()
                .filter(|t| t.task.done_at.is_none())
                .count(),
            _ => 0,
        };
        let label = if count > 0 && matches!(v, ListView::Inbox | ListView::Drafts) {
            format!("{} {}", v.title(), count)
        } else {
            v.title().to_string()
        };
        let active = v == m.list.view && matches!(m.screen, Screen::List);
        let st = if active {
            Style::new()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            DIM
        };
        spans.push(Span::styled(label, st));
        spans.push(Span::raw("  "));
    }
    let (conn, color) = match &m.conn {
        Conn::Live => ("● live".to_string(), Color::Green),
        Conn::Connecting => ("○ connecting".to_string(), Color::Yellow),
        Conn::Down(e) => (format!("✗ offline: {}", truncate(e, 30)), Color::Red),
    };
    let used: usize = spans.iter().map(|s| s.content.chars().count()).sum();
    let gap = (area.width as usize).saturating_sub(used + conn.chars().count() + 1);
    spans.push(Span::raw(" ".repeat(gap)));
    spans.push(Span::styled(conn, Style::new().fg(color)));
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_footer(f: &mut Frame, area: Rect, m: &Model) {
    let left: Line = if let Some(Overlay::Input(st)) = &m.overlay {
        if st.kind == InputKind::Filter {
            Line::from(vec![
                Span::styled("/", Style::new().fg(Color::Yellow)),
                Span::raw(st.buf.clone()),
                Span::styled("█", DIM),
            ])
        } else {
            Line::raw("")
        }
    } else if !m.matcher.pending().is_empty() {
        Line::styled(
            format!(" {} …", m.matcher.pending().join(" ")),
            Style::new().fg(Color::Yellow),
        )
    } else if let Some(t) = &m.toast {
        Line::styled(
            format!(" {}", t.text),
            Style::new().fg(if t.error { Color::Red } else { Color::Green }),
        )
    } else if !m.list.filter.is_empty() && matches!(m.screen, Screen::List) {
        Line::styled(
            format!(" filter: {}  (esc clears)", m.list.filter),
            Style::new().fg(Color::Yellow),
        )
    } else {
        Line::raw("")
    };
    let hint = match &m.screen {
        Screen::List => {
            "enter open · n new · y/x approve/deny · space space palette · ? help · q quit"
        }
        Screen::Task(_) => {
            "i message · y/x approve/deny · 1/2 tabs · ^c interrupt · o helix · w web · esc back"
        }
    };
    let l = left.width();
    let room = (area.width as usize).saturating_sub(l + 1);
    let hint = if room > hint.chars().count() {
        hint.to_string()
    } else {
        String::new()
    };
    let gap = room.saturating_sub(hint.chars().count());
    let mut spans = left.spans;
    spans.push(Span::raw(" ".repeat(gap)));
    spans.push(Span::styled(hint, DIM));
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

// ---- list ----

pub fn draw_list(f: &mut Frame, area: Rect, m: &Model) {
    let rows = m.rows();
    let h = area.height as usize;
    if !m.loaded {
        f.render_widget(Paragraph::new(Line::styled("  loading…", DIM)), area);
        return;
    }
    if rows.is_empty() {
        let msg = match (m.list.view, m.list.filter.is_empty()) {
            (_, false) => "  nothing matches the filter",
            (ListView::Inbox, _) => "  inbox zero. nothing needs you.",
            (ListView::Drafts, _) => "  no drafts waiting for approval.",
            _ => "  no tasks. press n to start one.",
        };
        f.render_widget(Paragraph::new(Line::styled(msg, DIM)), area);
        return;
    }
    let cur = m.list.cursor.min(rows.len() - 1);
    let mut offset = cur.saturating_sub(h / 2);
    offset = offset.min(rows.len().saturating_sub(h));
    let w = area.width as usize;
    let lines: Vec<Line> = rows
        .iter()
        .enumerate()
        .skip(offset)
        .take(h)
        .map(|(i, r)| row_line(r, i == cur, w))
        .collect();
    f.render_widget(Paragraph::new(lines), area);
}

fn row_line(r: &Row, selected: bool, w: usize) -> Line<'static> {
    if r.header {
        return Line::styled(format!(" ▾ {}", r.title), BOLD.fg(Color::DarkGray));
    }
    let bg = if selected {
        Style::new().bg(Color::Rgb(40, 44, 52))
    } else {
        Style::new()
    };
    let marker = if selected { "▌" } else { " " };
    let indent = "  ".repeat(r.indent as usize);
    let badge = pad(&r.badge, 10);
    let meta_w = r.meta.chars().count().min(w / 3);
    let fixed = 1 + indent.len() + 10 + 2 + 2 + meta_w;
    let title_w = w.saturating_sub(fixed);
    let title = pad(&truncate(&r.title, title_w), title_w);
    let meta = format!("{:>meta_w$}", truncate(&r.meta, meta_w));
    Line::from(vec![
        Span::styled(marker, Style::new().fg(Color::Cyan)),
        Span::raw(indent),
        Span::styled(badge, tone_style(r.tone)),
        Span::raw("  "),
        Span::styled(title, if selected { BOLD } else { Style::new() }),
        Span::raw("  "),
        Span::styled(meta, DIM),
    ])
    .style(bg)
}

// ---- task screen ----

fn draw_task(f: &mut Frame, area: Rect, m: &Model, p: &TaskPane) {
    let Some(t) = m.task(&p.id) else {
        f.render_widget(
            Paragraph::new(Line::styled(
                "  task not found (it may have been removed). esc to go back.",
                Style::new().fg(Color::Red),
            )),
            area,
        );
        return;
    };
    let perms = m.permissions_for(&p.id);
    let perm_h = perms.len().min(2) * 3;
    let [top, rest] = Layout::vertical([Constraint::Length(2), Constraint::Min(1)]).areas(area);
    let [permarea, body] =
        Layout::vertical([Constraint::Length(perm_h as u16), Constraint::Min(1)]).areas(rest);

    let (badge, tone) = task_badge(t);
    let mut meta = vec![t.repo_name.clone().unwrap_or_default()];
    if let Some(b) = &t.task.branch {
        meta.push(b.clone());
    }
    if let Some(n) = t.task.pr_number {
        meta.push(format!("PR #{n}"));
    }
    let l1 = Line::from(vec![
        Span::styled(" ‹ ", DIM),
        Span::styled(t.task.title.clone(), BOLD),
        Span::raw("  "),
        Span::styled(badge, tone_style(tone)),
        Span::styled(format!("  turn: {:?}", t.turn).to_lowercase(), DIM),
    ]);
    let tab = |label: &str, on: bool| {
        Span::styled(
            format!(" {label} "),
            if on {
                Style::new().fg(Color::Black).bg(Color::Cyan)
            } else {
                DIM
            },
        )
    };
    let mut l2 = vec![
        Span::raw(" "),
        tab("1 Transcript", p.tab == Tab::Transcript),
        Span::raw(" "),
        tab(
            &format!("2 Diff · {}", p.diff.mode.label()),
            p.tab == Tab::Diff,
        ),
    ];
    l2.push(Span::styled(
        format!("   {}  ·  {} turn(s)", meta.join(" · "), t.turn_count),
        DIM,
    ));
    f.render_widget(Paragraph::new(vec![l1, Line::from(l2)]), top);

    if perm_h > 0 {
        let mut lines = vec![];
        for pp in perms.iter().take(2) {
            lines.push(Line::from(vec![
                Span::styled(
                    " ? permission  ",
                    Style::new()
                        .fg(Color::Black)
                        .bg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(" {}", pp.tool),
                    Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                ),
            ]));
            lines.push(Line::raw(format!(
                "   {}",
                truncate(
                    &crate::transcript::tool_summary(&pp.tool, &pp.input),
                    (area.width as usize).saturating_sub(6)
                )
            )));
            lines.push(Line::from(vec![
                Span::styled(
                    "   y",
                    Style::new().fg(Color::Green).add_modifier(Modifier::BOLD),
                ),
                Span::styled(" allow  ", DIM),
                Span::styled(
                    "Y",
                    Style::new().fg(Color::Green).add_modifier(Modifier::BOLD),
                ),
                Span::styled(" allow & remember  ", DIM),
                Span::styled(
                    "x",
                    Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
                ),
                Span::styled(" deny", DIM),
            ]));
        }
        f.render_widget(Paragraph::new(lines), permarea);
    }

    match p.tab {
        Tab::Transcript => draw_transcript(f, body, m, p),
        Tab::Diff => draw_diff(f, body, p),
    }
}

fn draw_transcript(f: &mut Frame, area: Rect, m: &Model, p: &TaskPane) {
    let entries = m.transcripts.get(&p.id).map(Vec::as_slice).unwrap_or(&[]);
    if entries.is_empty() {
        f.render_widget(
            Paragraph::new(Line::styled("  no transcript yet", DIM)),
            area,
        );
        return;
    }
    let lines = transcript_lines(entries, area.width as usize, p.expand_tools);
    let h = area.height as usize;
    let max = lines.len().saturating_sub(h);
    let start = if p.follow { max } else { p.scroll.min(max) };
    let shown: Vec<Line> = lines.into_iter().skip(start).take(h).collect();
    f.render_widget(Paragraph::new(shown), area);
    if !p.follow && max > 0 {
        let tag = format!(" ↓ {} more ", max - start);
        let r = Rect {
            x: area.x + area.width.saturating_sub(tag.len() as u16 + 1),
            y: area.y + area.height.saturating_sub(1),
            width: tag.len() as u16,
            height: 1,
        };
        f.render_widget(
            Paragraph::new(Line::styled(
                tag,
                Style::new().fg(Color::Black).bg(Color::DarkGray),
            )),
            r,
        );
    }
}

fn draw_diff(f: &mut Frame, area: Rect, p: &TaskPane) {
    match &p.diff.state {
        DiffState::NotLoaded | DiffState::Loading => {
            f.render_widget(Paragraph::new(Line::styled("  loading diff…", DIM)), area)
        }
        DiffState::Error(e) => f.render_widget(
            Paragraph::new(Line::styled(format!("  {e}"), Style::new().fg(Color::Red))),
            area,
        ),
        DiffState::Ready { render, data } => {
            let h = area.height as usize;
            let start = p.diff.scroll.min(render.lines.len().saturating_sub(h));
            let shown: Vec<Line> = render.lines.iter().skip(start).take(h).cloned().collect();
            f.render_widget(Paragraph::new(shown), area);
            let (a, d) = data.totals();
            let tag = format!(
                " {} file(s) +{a} -{d}  {}% ",
                data.files.len(),
                if render.lines.len() <= h {
                    100
                } else {
                    (start + h) * 100 / render.lines.len()
                }
            );
            let r = Rect {
                x: area.x + area.width.saturating_sub(tag.chars().count() as u16 + 1),
                y: area.y + area.height.saturating_sub(1),
                width: tag.chars().count() as u16,
                height: 1,
            };
            f.render_widget(
                Paragraph::new(Line::styled(
                    tag,
                    Style::new().fg(Color::Black).bg(Color::DarkGray),
                )),
                r,
            );
        }
    }
}

// ---- overlays ----

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    }
}

fn popup(f: &mut Frame, r: Rect, title: &str, lines: Vec<Line<'static>>) {
    f.render_widget(Clear, r);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::new().fg(Color::Cyan))
        .title(Span::styled(format!(" {title} "), BOLD));
    f.render_widget(Paragraph::new(lines).block(block), r);
}

fn draw_overlay(f: &mut Frame, area: Rect, m: &Model, ov: &Overlay) {
    match ov {
        Overlay::Palette(st) => {
            let r = centered(
                area,
                (area.width * 3 / 4).max(50),
                (area.height * 3 / 4).max(10),
            );
            let items = m.palette_items(st.mode, &st.query);
            let inner_h = r.height.saturating_sub(4) as usize;
            let sel = st.sel.min(items.len().saturating_sub(1));
            let off = sel.saturating_sub(inner_h.saturating_sub(1));
            let title = match st.mode {
                PaletteMode::All => "palette  (> commands · # PRs)",
                PaletteMode::Commands => "commands",
                PaletteMode::Tasks => "find task",
                PaletteMode::Repos => "new task: pick a repo",
                PaletteMode::Prs => "find PR",
            };
            let mut lines = vec![
                Line::from(vec![
                    Span::styled("› ", Style::new().fg(Color::Cyan)),
                    Span::raw(st.query.clone()),
                    Span::styled("█", DIM),
                ]),
                Line::raw(""),
            ];
            let w = (r.width as usize).saturating_sub(4);
            for (i, it) in items.iter().enumerate().skip(off).take(inner_h) {
                let src = pad(it.source, 5);
                let det_w = it.detail.chars().count().min(w / 2);
                let label_w = w.saturating_sub(5 + 2 + det_w + 1);
                let mut spans = vec![Span::styled(src, DIM), Span::raw(" ")];
                let label = truncate(&it.label, label_w);
                for (ci, ch) in pad(&label, label_w).chars().enumerate() {
                    let hl = it.hl.contains(&ci);
                    spans.push(Span::styled(
                        ch.to_string(),
                        if hl {
                            Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD)
                        } else {
                            Style::new()
                        },
                    ));
                }
                spans.push(Span::raw(" "));
                spans.push(Span::styled(
                    format!("{:>det_w$}", truncate(&it.detail, det_w)),
                    DIM,
                ));
                let mut line = Line::from(spans);
                if i == sel {
                    line = line.style(
                        Style::new()
                            .bg(Color::Rgb(40, 44, 52))
                            .add_modifier(Modifier::BOLD),
                    );
                }
                lines.push(line);
            }
            if items.is_empty() {
                lines.push(Line::styled("  no matches", DIM));
            }
            popup(f, r, title, lines);
        }
        Overlay::Help { scroll } => {
            let r = centered(area, 78, area.height.saturating_sub(2));
            let all = help_lines(m);
            let h = r.height.saturating_sub(2) as usize;
            let s = (*scroll).min(all.len().saturating_sub(h));
            popup(
                f,
                r,
                "keybindings  (j/k scroll · esc close)",
                all.into_iter().skip(s).take(h).collect(),
            );
        }
        Overlay::Input(st) => match &st.kind {
            InputKind::Filter => {}
            InputKind::Message(t) => {
                let title = m.task(t).map_or("message".to_string(), |t| {
                    format!("message → {}", truncate(&t.task.title, 40))
                });
                let r = Rect {
                    x: area.x,
                    y: area.y + area.height.saturating_sub(4),
                    width: area.width,
                    height: 3,
                };
                popup(
                    f,
                    r,
                    &format!("{title}  (enter send · esc keep draft)"),
                    input_lines(&st.buf, (r.width as usize).saturating_sub(2)),
                );
            }
            InputKind::NewTask { repo_name, .. } => {
                let r = centered(area, (area.width * 3 / 4).max(50), 5);
                popup(
                    f,
                    r,
                    &format!("new task in {repo_name}  (enter start · esc cancel)"),
                    input_lines(&st.buf, (r.width as usize).saturating_sub(2)),
                );
            }
        },
        Overlay::Draft { id, mode } => {
            let Some(d) = m.draft(id) else { return };
            let mut lines = draft_lines(d);
            let w = (area.width * 4 / 5).max(60);
            lines.push(Line::raw(""));
            let (title, footer) = match mode {
                DraftMode::View => (
                    "draft",
                    Line::from(vec![
                        Span::styled("y", Style::new().fg(Color::Green)),
                        Span::styled(" approve · ", DIM),
                        Span::styled("x", Style::new().fg(Color::Red)),
                        Span::styled(" discard · esc close", DIM),
                    ]),
                ),
                DraftMode::Approve => (
                    "approve draft? this sends it",
                    Line::from(vec![
                        Span::styled(
                            "y/enter",
                            Style::new().fg(Color::Green).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(" send exactly this · n/esc back", DIM),
                    ]),
                ),
                DraftMode::Discard => (
                    "discard draft? nothing is sent",
                    Line::from(vec![
                        Span::styled(
                            "x/y/enter",
                            Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(" discard · n/esc back", DIM),
                    ]),
                ),
            };
            lines.push(footer);
            let h = (lines.len() as u16 + 2).min(area.height);
            popup(f, centered(area, w, h), title, lines);
        }
        Overlay::Pr(k) => {
            let Some(p) = m.pr(k) else { return };
            let kv = |k: &str, v: String| {
                Line::from(vec![Span::styled(format!("{k:>8}  "), DIM), Span::raw(v)])
            };
            let lines = vec![
                Line::styled(p.pr.title.clone(), BOLD),
                Line::raw(""),
                kv("PR", k.to_string()),
                kv("author", format!("@{} {}", p.pr.author, p.author_tags.iter().map(|t| format!("{t:?}").to_lowercase()).collect::<Vec<_>>().join(","))),
                kv("my role", format!("{:?}", p.pr.my_role).to_lowercase()),
                kv("state", format!("{:?}{}", p.pr.state, if p.pr.draft { " (draft)" } else { "" }).to_lowercase()),
                kv("review", format!("{:?}", p.pr.review_state).to_lowercase()),
                kv("ci", format!("{:?}", p.pr.ci_state).to_lowercase()),
                kv("branch", format!("{} → {}", p.pr.head_ref, p.pr.base_ref)),
                kv("url", p.pr.html_url.clone()),
                Line::raw(""),
                Line::styled("r review task · p work task · f open on forge · w open in web · s snooze · esc close", DIM),
            ];
            let h = lines.len() as u16 + 2;
            popup(f, centered(area, 84, h), "pull request", lines);
        }
        Overlay::Snooze(_) => {
            let lines = vec![
                Line::raw("1  one hour"),
                Line::raw("2  four hours"),
                Line::raw("3  tomorrow 09:00"),
                Line::raw("4  until there is new activity"),
                Line::raw("5  clear snooze"),
            ];
            popup(f, centered(area, 40, 7), "snooze  (esc cancel)", lines);
        }
        Overlay::Confirm { title, lines, .. } => {
            let mut ls: Vec<Line> = lines
                .iter()
                .flat_map(|l| wrap(l, 66))
                .map(Line::raw)
                .collect();
            ls.push(Line::raw(""));
            ls.push(Line::styled("y/enter confirm · n/esc cancel", DIM));
            let h = ls.len() as u16 + 2;
            popup(f, centered(area, 70, h), title, ls);
        }
    }
}

fn input_lines(buf: &str, w: usize) -> Vec<Line<'static>> {
    let shown: String = {
        let n = buf.chars().count();
        if n + 2 > w {
            buf.chars().skip(n + 2 - w).collect()
        } else {
            buf.to_string()
        }
    };
    vec![Line::from(vec![Span::raw(shown), Span::styled("█", DIM)])]
}

fn snake<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

/// What an approval will send, as plain lines (shown before the user confirms).
pub fn draft_lines(d: &Draft) -> Vec<Line<'static>> {
    let mut out: Vec<Line<'static>> = vec![Line::styled(d.title.clone(), BOLD)];
    let dim = |s: String| Line::styled(s, DIM);
    let pr = d.pr.as_ref().map(|p| p.to_string());
    out.push(dim(format!(
        "rev {} · from {}{}",
        d.rev,
        snake(&d.source),
        d.rule
            .as_ref()
            .map(|r| format!(" (rule: {r})"))
            .unwrap_or_default()
    )));
    out.push(Line::raw(""));
    let body = |out: &mut Vec<Line<'static>>, text: &str| {
        for l in wrap(text, 74) {
            out.push(Line::raw(format!("  {l}")));
        }
    };
    match &d.body {
        DraftBody::Review {
            event,
            body: b,
            comments,
            commit_id,
        } => {
            out.push(Line::styled(
                format!(
                    "Will POST a review to {} as {}",
                    pr.unwrap_or_default(),
                    snake(event)
                ),
                Style::new().fg(Color::Yellow),
            ));
            if let Some(c) = commit_id {
                out.push(dim(format!("pinned to commit {}", &c[..c.len().min(8)])));
            }
            body(&mut out, b);
            for c in comments {
                out.push(Line::styled(
                    format!("  {}:{} ({})", c.path, c.line, snake(&c.side)),
                    Style::new().fg(Color::Cyan),
                ));
                body(&mut out, &format!("  {}", c.body));
            }
        }
        DraftBody::Reply {
            body: b,
            in_reply_to,
        } => {
            let to = in_reply_to.map_or("a conversation comment".to_string(), |i| {
                format!("review comment #{i}")
            });
            out.push(Line::styled(
                format!("Will POST a reply on {} ({to})", pr.unwrap_or_default()),
                Style::new().fg(Color::Yellow),
            ));
            body(&mut out, b);
        }
        DraftBody::Push {
            branch,
            remote,
            base,
            head_sha,
            ahead,
            commits,
            files,
            additions,
            deletions,
        } => {
            out.push(Line::styled(
                format!(
                    "Will run: git push {remote} {}:refs/heads/{branch}",
                    &head_sha[..head_sha.len().min(10)]
                ),
                Style::new().fg(Color::Yellow),
            ));
            out.push(dim(format!(
                "{ahead} commit(s) ahead of {base} · +{additions} -{deletions} in {} file(s)",
                files.len()
            )));
            for c in commits.iter().take(8) {
                out.push(Line::raw(format!(
                    "  {} {}",
                    &c.sha[..c.sha.len().min(7)],
                    c.subject
                )));
            }
            for f in files.iter().take(8) {
                out.push(Line::raw(format!(
                    "  {:<40} +{} -{}",
                    f.path, f.additions, f.deletions
                )));
            }
        }
        DraftBody::ResetSlot {
            slot_name,
            branch,
            summary,
            uncommitted,
            unpushed,
            ..
        } => {
            out.push(Line::styled(
                format!(
                    "Will RESET slot {slot_name} (discarding its contents) and lease it to the task: {summary}"
                ),
                Style::new().fg(Color::Red),
            ));
            if let Some(b) = branch {
                out.push(dim(format!("branch {b}")));
            }
            for c in unpushed.iter().take(8) {
                out.push(Line::raw(format!("  unpushed  {c}")));
            }
            for f in uncommitted.iter().take(8) {
                out.push(Line::raw(format!("  changed   {f}")));
            }
        }
        DraftBody::OpenPr {
            owner,
            repo,
            title,
            body: b,
            head,
            base,
            draft,
        } => {
            out.push(Line::styled(
                format!(
                    "Will OPEN a {}pull request on {owner}/{repo}: {head} → {base}",
                    if *draft { "draft " } else { "" }
                ),
                Style::new().fg(Color::Yellow),
            ));
            out.push(Line::styled(format!("  {title}"), BOLD));
            body(&mut out, b);
        }
    }
    if let Some(e) = &d.error {
        out.push(Line::raw(""));
        out.push(Line::styled(
            format!("last attempt failed: {}", truncate(e, 70)),
            Style::new().fg(Color::Red),
        ));
    }
    out
}

pub fn help_lines(m: &Model) -> Vec<Line<'static>> {
    let mut out = vec![Line::styled("Sequences: type keys one after another (space space, g g, [ t). A pause fires the shorter binding.", DIM), Line::raw("")];
    let mut cat = "";
    for c in COMMANDS {
        let keys = keys_for(&m.bindings, c.id);
        if keys.is_empty() && c.hidden {
            continue;
        }
        if c.category != cat {
            cat = c.category;
            out.push(Line::styled(
                cat.to_string(),
                Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            ));
        }
        let k = if keys.is_empty() {
            "(palette)".to_string()
        } else {
            keys.join(" / ")
        };
        out.push(Line::from(vec![
            Span::styled(format!("  {k:<22}"), Style::new().fg(Color::Yellow)),
            Span::raw(c.title.to_string()),
            Span::styled(format!("  {}", c.id), DIM),
        ]));
    }
    out.push(Line::raw(""));
    out.push(Line::styled("In inputs: enter submit · esc cancel · ^u clear · ^w delete word. q quits (ctrl-c never does; it interrupts the agent).", DIM));
    out
}

/// Plain text of a rendered buffer (for `--dump` and tests).
pub fn buffer_text(buf: &Buffer) -> String {
    let mut s = String::new();
    for y in 0..buf.area.height {
        let line: String = (0..buf.area.width)
            .map(|x| buf[(x, y)].symbol().to_string())
            .collect();
        s.push_str(line.trim_end());
        s.push('\n');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term::render_text;
    use crate::update::tests::{press, sample_model, type_text};
    use crate::update::{update, Msg};
    use orch_core::transcript::SystemLevel;
    use serde_json::json;

    fn screen(m: &Model) -> String {
        render_text(m, 110, 32)
    }

    #[test]
    fn inbox_renders_groups_and_cursor() {
        let m = sample_model();
        let s = screen(&m);
        assert!(
            s.contains("orch") && s.contains("Inbox 4") && s.contains("● live"),
            "{s}"
        );
        assert!(s.contains("Agent needs me (2)"), "{s}");
        assert!(s.contains("Drafts to approve (1)"));
        assert!(s.contains("Review requests (1)"));
        assert!(s.contains("▌approve"), "cursor marker on first row: {s}");
        assert!(s.contains("Fix flaky test") && s.contains("acme/widgets#42"));
    }

    #[test]
    fn board_tree_and_drafts_render() {
        let mut m = sample_model();
        press(&mut m, "space b");
        let s = screen(&m);
        assert!(
            s.contains("Your turn (2)") && s.contains("Agent working (1)") && s.contains("running"),
            "{s}"
        );
        press(&mut m, "space t");
        let s = screen(&m);
        assert!(s.contains("orch (3)") && s.contains("me/T2"), "{s}");
        press(&mut m, "space d");
        let s = screen(&m);
        assert!(
            s.contains("Push mhauck/fix-flaky") && s.contains("push"),
            "{s}"
        );
    }

    #[test]
    fn task_detail_shows_transcript_permission_and_collapsed_tools() {
        let mut m = sample_model();
        press(&mut m, "enter");
        let mk = |seq, kind| TranscriptEntry {
            seq,
            task_id: "T1".into(),
            session_id: None,
            ts: orch_core::now(),
            kind,
        };
        update(
            &mut m,
            Msg::Transcript {
                task: "T1".into(),
                entries: vec![
                    mk(
                        1,
                        TranscriptKind::UserMessage {
                            text: "fix the flaky test".into(),
                            queued: false,
                        },
                    ),
                    mk(
                        2,
                        TranscriptKind::AssistantText {
                            message_id: "m".into(),
                            text: "On it.".into(),
                            partial: false,
                        },
                    ),
                    mk(
                        3,
                        TranscriptKind::ToolUse {
                            tool_use_id: "t".into(),
                            name: "Bash".into(),
                            input: json!({"command": "cargo test"}),
                        },
                    ),
                    mk(
                        4,
                        TranscriptKind::ToolResult {
                            tool_use_id: "t".into(),
                            ok: false,
                            summary: "1 failed".into(),
                        },
                    ),
                    mk(
                        5,
                        TranscriptKind::System {
                            level: SystemLevel::Info,
                            text: "turn done".into(),
                        },
                    ),
                ],
            },
        );
        let s = screen(&m);
        assert!(
            s.contains("Fix flaky test") && s.contains("1 Transcript"),
            "{s}"
        );
        assert!(
            s.contains("? permission")
                && s.contains("Bash")
                && s.contains("y allow")
                && s.contains("x deny"),
            "{s}"
        );
        assert!(s.contains("fix the flaky test") && s.contains("On it."));
        assert!(s.contains("▸ Bash cargo test ✗"), "{s}");
        press(&mut m, "e");
        assert!(screen(&m).contains("▾ Bash"));
    }

    #[test]
    fn diff_tab_renders_builtin_unified() {
        let mut m = sample_model();
        press(&mut m, "enter 2");
        assert!(screen(&m).contains("loading diff"));
        update(
            &mut m,
            Msg::Diff {
                task: "T1".into(),
                mode: DiffMode::Whole,
                result: Ok(crate::diff::tests::sample()),
            },
        );
        let s = screen(&m);
        assert!(
            s.contains("── src/lib.rs (modified)") && s.contains("@@ -10,3 +10,3 @@ fn main() {"),
            "{s}"
        );
        assert!(
            s.contains("-    old();") && s.contains("+    new();") && s.contains("2 file(s) +2 -1"),
            "{s}"
        );
        update(
            &mut m,
            Msg::Diff {
                task: "T1".into(),
                mode: DiffMode::Whole,
                result: Err("task is queued".into()),
            },
        );
        assert!(screen(&m).contains("task is queued"));
    }

    #[test]
    fn overlays_render() {
        let mut m = sample_model();
        press(&mut m, "space space");
        type_text(&mut m, ">inb");
        let s = screen(&m);
        assert!(
            s.contains("› >inb") && s.contains("Inbox") && s.contains("space i"),
            "{s}"
        );
        press(&mut m, "esc ?");
        let s = screen(&m);
        assert!(
            s.contains("keybindings") && s.contains("nav.top") && s.contains("gg"),
            "{s}"
        );
        press(&mut m, "esc space d y");
        let s = screen(&m);
        assert!(
            s.contains("approve draft? this sends it")
                && s.contains("git push origin abc1234:refs/heads/mhauck/fix-flaky"),
            "{s}"
        );
        assert!(s.contains("fix flaky test") && s.contains("src/a.rs"));
    }

    #[test]
    fn narrow_terminal_does_not_panic() {
        let mut m = sample_model();
        for (w, h) in [(20, 6), (40, 10), (1, 1), (80, 3)] {
            let _ = render_text(&m, w, h);
            press(&mut m, "enter");
            let _ = render_text(&m, w, h);
            press(&mut m, "esc space space");
            let _ = render_text(&m, w, h);
            press(&mut m, "esc");
        }
    }

    #[test]
    fn offline_and_empty_states() {
        let mut m = Model::new(Opts::default());
        assert!(
            render_text(&m, 80, 10).contains("connecting")
                && render_text(&m, 80, 10).contains("loading")
        );
        update(&mut m, Msg::Conn(Conn::Down("refused".into())));
        update(&mut m, Msg::Snapshot(Box::default()));
        let s = render_text(&m, 80, 10);
        assert!(
            s.contains("offline: refused") && s.contains("inbox zero"),
            "{s}"
        );
    }

    #[test]
    fn draft_lines_describe_each_kind() {
        let m = sample_model();
        let d = m.draft("D1").unwrap();
        let t: String = draft_lines(d)
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            t.contains("Will run: git push origin abc1234:refs/heads/mhauck/fix-flaky"),
            "{t}"
        );
        let review: Draft = serde_json::from_value(json!({
            "id": "D2", "kind": "review", "payload": {"event": "request_changes", "body": "needs work", "comments": [{"path": "a.rs", "line": 4, "side": "right", "body": "nit"}], "commit_id": "abcdef0123"},
            "status": "pending", "rev": 1, "task_id": null, "pr": {"forge": "github", "owner": "acme", "repo": "widgets", "number": 42}, "title": "Review", "source": "agent", "rule": null,
            "created_at": "2026-11-05T11:00:00Z", "updated_at": "2026-11-05T11:00:00Z", "decided_at": null, "error": "boom", "result": null
        }))
        .unwrap();
        let t: String = draft_lines(&review)
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            t.contains("POST a review to acme/widgets#42")
                && t.contains("needs work")
                && t.contains("a.rs:4")
                && t.contains("last attempt failed: boom"),
            "{t}"
        );

        let reset: Draft = serde_json::from_value(json!({
            "id": "D3", "kind": "reset_slot", "payload": {"repo_id": "R1", "slot_id": "S1", "slot_name": "01", "branch": "me/x", "head": "abc", "uncommitted": [" M a.rs"], "unpushed": ["abc fix"], "summary": "1 unpushed commit(s), 1 uncommitted file(s)"},
            "status": "pending", "rev": 1, "task_id": "T1", "pr": null, "title": "Reset slot 01", "source": "user", "rule": null,
            "created_at": "2026-11-05T11:00:00Z", "updated_at": "2026-11-05T11:00:00Z", "decided_at": null, "error": null, "result": null
        }))
        .unwrap();
        let t: String = draft_lines(&reset)
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            t.contains("RESET slot 01")
                && t.contains("unpushed  abc fix")
                && t.contains("changed    M a.rs"),
            "{t}"
        );
    }
}
