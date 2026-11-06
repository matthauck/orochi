//! Overlays: palette, help, pickers, confirmations and the docked inputs. Rounded borders live
//! only here; the screen behind is dimmed and the surface casts a one-cell shadow.

use crate::commands::COMMANDS;
use crate::keymap::keys_for;
use crate::model::*;
use crate::review;
use crate::theme::theme as th;
use crate::transcript::{truncate, wrap};
use orch_core::*;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;

/// Centered rectangle of at most `w` x `h`.
pub fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    }
}

/// Mute everything already on screen: the overlay is the only thing at full contrast.
pub fn dim_backdrop(buf: &mut Buffer, area: Rect) {
    let t = th();
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let cell = &mut buf[(x, y)];
            if t.is_mono() {
                cell.set_style(Style::new().add_modifier(Modifier::DIM));
            } else {
                cell.set_style(
                    Style::new()
                        .fg(t.scrim.fg.unwrap_or(Color::DarkGray))
                        .bg(Color::Reset)
                        .remove_modifier(
                            Modifier::BOLD | Modifier::UNDERLINED | Modifier::REVERSED,
                        ),
                );
            }
        }
    }
}

/// Bordered surface with a title (top) and an optional key hint (bottom).
pub fn popup(
    f: &mut Frame,
    r: Rect,
    title: &str,
    hint: Option<&str>,
    border: Style,
    lines: Vec<Line<'static>>,
) {
    let t = th();
    // One-cell drop shadow, right and below.
    if !t.is_mono() {
        let area = f.area();
        let buf = f.buffer_mut();
        for y in (r.y + 1)..(r.y + r.height + 1).min(area.bottom()) {
            if r.right() < area.right() {
                buf[(r.right(), y)].set_style(t.shadow);
            }
        }
        if r.bottom() < area.bottom() {
            for x in (r.x + 1)..(r.x + r.width + 1).min(area.right()) {
                buf[(x, r.bottom())].set_style(t.shadow);
            }
        }
    }
    f.render_widget(Clear, r);
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(border)
        .style(t.surface)
        .title(Span::styled(format!(" {title} "), t.bold()));
    if let Some(h) = hint {
        block = block.title_bottom(Line::styled(format!(" {h} "), t.faint).right_aligned());
    }
    let inner = block.inner(r);
    f.render_widget(block, r);
    // Inset the content by one column on each side.
    let inner = Rect {
        x: inner.x + 1,
        width: inner.width.saturating_sub(2),
        ..inner
    };
    f.render_widget(
        Paragraph::new(lines)
            .style(t.surface)
            .wrap(Wrap { trim: false }),
        inner,
    );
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
    vec![Line::from(vec![
        Span::raw(shown),
        Span::styled("▏", th().accent),
    ])]
}

/// The strip above the status bar that message-style inputs dock to.
fn dock(area: Rect, m: &Model, h: u16) -> Rect {
    let g = m.geometry_in(area);
    let pane = g.detail.unwrap_or(g.body);
    let bottom = g.status.y.min(area.bottom());
    Rect {
        x: pane.x + 1,
        y: bottom.saturating_sub(h),
        width: pane.width.saturating_sub(2),
        height: h,
    }
}

fn kv(k: &str, v: String) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{k:>8}  "), th().dim),
        Span::raw(v),
    ])
}

fn key_hint(pairs: &[(&str, &str, Style)]) -> Line<'static> {
    let mut spans = vec![];
    for (i, (k, label, st)) in pairs.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled("   ", th().faint));
        }
        spans.push(Span::styled(k.to_string(), st.add_modifier(Modifier::BOLD)));
        spans.push(Span::styled(format!(" {label}"), th().dim));
    }
    Line::from(spans)
}

pub fn draw_overlay(f: &mut Frame, area: Rect, m: &Model, ov: &Overlay) {
    let t = th();
    let hl = t.accent.add_modifier(Modifier::BOLD);
    // Overlays that take over the screen dim it first; the docked inputs leave it readable.
    let docked = matches!(
        ov,
        Overlay::Input(InputState {
            kind: InputKind::Filter
                | InputKind::Message(_)
                | InputKind::Comment { .. }
                | InputKind::CommentEdit { .. }
                | InputKind::CommentNote(_),
            ..
        })
    );
    if !docked {
        dim_backdrop(f.buffer_mut(), area);
    }
    match ov {
        Overlay::Palette(st) => {
            let items = m.palette_items(st.mode, &st.query);
            let w = area.width.saturating_sub(4).clamp(40, 84);
            let want = (items.len() as u16).clamp(1, 14) + 4;
            let h = want.min(area.height.saturating_sub(2)).max(5);
            let r = centered(area, w, h);
            let r = Rect {
                y: (area.y + (area.height / 6).min(6)).min(area.bottom().saturating_sub(h)),
                ..r
            };
            let inner_h = r.height.saturating_sub(4) as usize;
            let sel = st.sel.min(items.len().saturating_sub(1));
            let off = sel.saturating_sub(inner_h.saturating_sub(1));
            let title = match st.mode {
                PaletteMode::All => "Go to…",
                PaletteMode::Commands => "Commands",
                PaletteMode::Tasks => "Find task",
                PaletteMode::Repos => "New task: pick a repo",
                PaletteMode::Prs => "Find PR",
            };
            let iw = r.width.saturating_sub(4) as usize;
            let mut lines = vec![
                Line::from(vec![
                    Span::styled("› ", t.accent),
                    Span::raw(st.query.clone()),
                    Span::styled("▏", t.accent),
                ]),
                Line::styled("─".repeat(iw), t.faint),
            ];
            for (i, it) in items.iter().enumerate().skip(off).take(inner_h) {
                let det_w = it.detail.chars().count().min(iw / 3);
                let label_w = iw.saturating_sub(2 + 6 + det_w + 1);
                let label = truncate(&it.label, label_w);
                let mut spans = vec![
                    Span::styled(if i == sel { "▎ " } else { "  " }, t.accent),
                    Span::styled(format!("{:<6}", it.source), t.faint),
                ];
                let n = label.chars().count();
                for (ci, ch) in label.chars().enumerate() {
                    spans.push(Span::styled(
                        ch.to_string(),
                        if it.hl.contains(&ci) {
                            hl
                        } else {
                            Style::new()
                        },
                    ));
                }
                spans.push(Span::raw(" ".repeat(label_w.saturating_sub(n) + 1)));
                spans.push(Span::styled(
                    format!("{:>det_w$}", truncate(&it.detail, det_w)),
                    t.dim,
                ));
                let mut line = Line::from(spans);
                if i == sel {
                    line = line.style(t.sel);
                }
                lines.push(line);
            }
            if items.is_empty() {
                lines.push(Line::styled("  no matches", t.dim));
            }
            popup(
                f,
                r,
                title,
                Some("↑↓ select · enter run · esc close"),
                t.accent,
                lines,
            );
        }
        Overlay::Help { scroll } => {
            let r = centered(
                area,
                (area.width.saturating_sub(6)).clamp(40, 92),
                area.height.saturating_sub(4),
            );
            let all = help_lines(m);
            let h = r.height.saturating_sub(2) as usize;
            let s = (*scroll).min(all.len().saturating_sub(h));
            popup(
                f,
                r,
                "Keys",
                Some("j/k scroll · esc close"),
                t.accent,
                all.into_iter().skip(s).take(h).collect(),
            );
        }
        Overlay::Input(st) => match &st.kind {
            InputKind::Filter => {}
            InputKind::Message(task) => {
                let title = m.task(task).map_or("Message".to_string(), |t| {
                    format!("Message · {}", truncate(&t.task.title, 40))
                });
                let r = dock(area, m, 3);
                popup(
                    f,
                    r,
                    &title,
                    Some("enter send · alt-enter steer now · esc keep draft"),
                    t.accent,
                    input_lines(&st.buf, (r.width as usize).saturating_sub(4)),
                );
            }
            InputKind::Comment {
                anchor,
                quote,
                reply_to,
                ..
            } => {
                let shown = quote.len().min(4);
                let r = dock(area, m, shown as u16 + 3);
                let side = if anchor.side == CommentSide::Old {
                    " (old)"
                } else {
                    ""
                };
                let title = format!(
                    "{} {}:{}{side}",
                    if reply_to.is_some() {
                        "Reply on"
                    } else {
                        "Comment on"
                    },
                    anchor.path,
                    review::range_label(anchor.start_line, anchor.end_line)
                );
                let w = (r.width as usize).saturating_sub(6);
                let mut lines: Vec<Line> = quote
                    .iter()
                    .take(shown)
                    .map(|q| Line::styled(format!("│ {}", truncate(q, w)), t.dim))
                    .collect();
                lines.extend(input_lines(&st.buf, (r.width as usize).saturating_sub(4)));
                popup(
                    f,
                    r,
                    &title,
                    Some("enter save as pending · esc cancel"),
                    t.accent,
                    lines,
                );
            }
            InputKind::CommentEdit { .. } => {
                let r = dock(area, m, 3);
                popup(
                    f,
                    r,
                    "Edit comment",
                    Some("enter save · esc cancel"),
                    t.accent,
                    input_lines(&st.buf, (r.width as usize).saturating_sub(4)),
                );
            }
            InputKind::CommentNote(_) => {
                let r = dock(area, m, 3);
                popup(
                    f,
                    r,
                    "Overall note for the pending comments",
                    Some("enter save · empty clears · esc cancel"),
                    t.accent,
                    input_lines(&st.buf, (r.width as usize).saturating_sub(4)),
                );
            }
            InputKind::Rename { .. } => {
                let r = centered(area, area.width.saturating_sub(8).clamp(40, 80), 3);
                popup(
                    f,
                    r,
                    "Rename task",
                    Some("enter save · esc cancel"),
                    t.accent,
                    input_lines(&st.buf, (r.width as usize).saturating_sub(4)),
                );
            }
            InputKind::NewTask { repo_name, .. } => {
                let r = centered(area, area.width.saturating_sub(8).clamp(40, 84), 5);
                let mut l = vec![Line::styled("What should the agent do?", t.dim)];
                l.extend(input_lines(&st.buf, (r.width as usize).saturating_sub(4)));
                popup(
                    f,
                    r,
                    &format!("New task in {repo_name}"),
                    Some("enter start · esc cancel"),
                    t.accent,
                    l,
                );
            }
        },
        Overlay::Draft { id, mode } => {
            let Some(d) = m.draft(id) else { return };
            let mut lines = draft_lines(d);
            let w = (area.width * 4 / 5).clamp(50, 100);
            lines.push(Line::raw(""));
            let (title, border, footer) = match mode {
                DraftMode::View => (
                    "Draft",
                    t.accent,
                    key_hint(&[
                        ("y", "approve", t.ok),
                        ("x", "discard", t.err),
                        ("esc", "close", t.dim),
                    ]),
                ),
                DraftMode::Approve => (
                    "Approve draft? This sends it.",
                    t.ok,
                    key_hint(&[
                        ("y/enter", "send exactly this", t.ok),
                        ("n/esc", "back", t.dim),
                    ]),
                ),
                DraftMode::Discard => (
                    "Discard draft? Nothing is sent.",
                    t.err,
                    key_hint(&[("x/y/enter", "discard", t.err), ("n/esc", "back", t.dim)]),
                ),
            };
            lines.push(footer);
            let h = (lines.len() as u16 + 2).min(area.height);
            popup(f, centered(area, w, h), title, None, border, lines);
        }
        Overlay::Pr(k) => {
            let Some(p) = m.pr(k) else { return };
            let lines = vec![
                Line::styled(p.pr.title.clone(), t.bold()),
                Line::raw(""),
                kv("PR", k.to_string()),
                kv(
                    "author",
                    format!(
                        "@{} {}",
                        p.pr.author,
                        p.author_tags
                            .iter()
                            .map(|t| format!("{t:?}").to_lowercase())
                            .collect::<Vec<_>>()
                            .join(",")
                    ),
                ),
                kv("my role", format!("{:?}", p.pr.my_role).to_lowercase()),
                kv(
                    "state",
                    format!(
                        "{:?}{}",
                        p.pr.state,
                        if p.pr.draft { " (draft)" } else { "" }
                    )
                    .to_lowercase(),
                ),
                kv("review", format!("{:?}", p.pr.review_state).to_lowercase()),
                kv("ci", format!("{:?}", p.pr.ci_state).to_lowercase()),
                kv("branch", format!("{} → {}", p.pr.head_ref, p.pr.base_ref)),
                kv("url", p.pr.html_url.clone()),
                Line::raw(""),
                key_hint(&[
                    ("r", "review task", t.accent),
                    ("p", "work task", t.accent),
                    ("f", "forge", t.accent),
                    ("w", "web", t.accent),
                    ("s", "snooze", t.accent),
                ]),
            ];
            let h = lines.len() as u16 + 2;
            popup(
                f,
                centered(area, 84.min(area.width.saturating_sub(4)), h),
                "Pull request",
                Some("esc close"),
                t.accent,
                lines,
            );
        }
        Overlay::Tray { sel, preview } => {
            let Screen::Task(tp) = &m.screen else { return };
            let pending = m.pending_comments(&tp.id);
            let note = m.comment_notes.get(&tp.id).cloned().unwrap_or_default();
            let w = (area.width * 4 / 5).clamp(60, 110).min(area.width);
            let inner = (w as usize).saturating_sub(6);
            let mut lines = vec![];
            if pending.is_empty() {
                lines.push(Line::styled(
                    "no pending comments. select lines in the diff (v) and press c.",
                    t.dim,
                ));
            }
            let sel = (*sel).min(pending.len().saturating_sub(1));
            for (i, c) in pending.iter().enumerate() {
                let a = &c.anchor;
                let label = format!(
                    "{}:{}{}",
                    a.path,
                    review::range_label(a.start_line, a.end_line),
                    if a.side == CommentSide::Old {
                        " (old)"
                    } else {
                        ""
                    }
                );
                let mut line = Line::from(vec![
                    Span::styled(if i == sel { "▎ " } else { "  " }, t.accent),
                    Span::styled(format!("{} ", i + 1), t.faint),
                    Span::styled(label.clone(), t.warn),
                    Span::raw("  "),
                    Span::raw(truncate(
                        c.body.trim(),
                        inner.saturating_sub(label.chars().count() + 6),
                    )),
                ]);
                if i == sel {
                    line = line.style(t.sel);
                }
                lines.push(line);
            }
            lines.push(Line::raw(""));
            lines.push(Line::from(vec![
                Span::styled("overall note: ", t.dim),
                if note.is_empty() {
                    Span::styled("(none; n to write one)", t.faint)
                } else {
                    Span::raw(truncate(&note, inner.saturating_sub(14)))
                },
            ]));
            if *preview && !pending.is_empty() {
                lines.push(Line::raw(""));
                lines.push(Line::styled("message that will be sent:", t.dim));
                for l in review::preview_message(
                    m.comments_of(&tp.id),
                    &note,
                    m.task(&tp.id).and_then(|v| v.task.base_commit.as_deref()),
                )
                .lines()
                {
                    lines.push(Line::raw(format!(
                        "  {}",
                        truncate(l, inner.saturating_sub(2))
                    )));
                }
            }
            lines.push(Line::raw(""));
            lines.push(key_hint(&[
                ("S", "send all", t.ok),
                ("enter", "jump", t.accent),
                ("e", "edit", t.dim),
                ("d", "delete", t.dim),
                ("n", "note", t.dim),
                ("p", "preview", t.dim),
            ]));
            let h = (lines.len() as u16 + 2).min(area.height);
            popup(
                f,
                centered(area, w, h),
                &format!("Pending comments ({})", pending.len()),
                Some("j/k · esc close"),
                t.accent,
                lines,
            );
        }
        Overlay::Setting(st) => {
            use crate::settings::{choices, Risk};
            let Some(task) = m.task(&st.task) else { return };
            let kind = serde_json::to_value(task.task.kind)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default();
            let rows = choices(st.field, &kind, m.options.as_ref());
            let mut lines: Vec<Line<'static>> = vec![];
            for (i, r) in rows.iter().enumerate() {
                let style = match (r.enabled, r.risk) {
                    (false, _) => t.faint,
                    (_, Risk::Dangerous) => t.err,
                    (_, Risk::Auto) => t.violet,
                    _ => t.text,
                };
                let mut line = Line::from(vec![
                    Span::styled(if i == st.sel { "▎ " } else { "  " }, t.accent),
                    Span::styled(format!("{i}  "), t.faint),
                    Span::styled(
                        r.label.clone(),
                        if i == st.sel {
                            style.add_modifier(Modifier::BOLD)
                        } else {
                            style
                        },
                    ),
                    Span::styled(format!("   {}", truncate(&r.note, 60)), t.dim),
                ]);
                if i == st.sel {
                    line = line.style(t.sel);
                }
                lines.push(line);
            }
            if let Some(buf) = &st.typing {
                lines.push(Line::raw(""));
                lines.push(Line::from(vec![
                    Span::styled("model name  ", t.dim),
                    Span::raw(buf.clone()),
                    Span::styled("▏", t.accent),
                ]));
            } else if st.field == crate::settings::SettingField::Mode {
                lines.push(Line::raw(""));
                lines.push(Line::styled(
                    "auto: Claude's classifier decides; blocked actions are denied,",
                    t.dim,
                ));
                lines.push(Line::styled("not sent to your inbox.", t.dim));
            }
            let h = (lines.len() as u16 + 2).min(area.height);
            popup(
                f,
                centered(area, 100.min(area.width.saturating_sub(4)), h),
                &format!("Task {}", st.field.label()),
                Some("j/k · 0-9 · enter · esc"),
                t.accent,
                lines,
            );
        }
        Overlay::Snooze(_) => {
            let row = |k: &str, label: &str| {
                Line::from(vec![
                    Span::styled(format!("{k}  "), t.accent.add_modifier(Modifier::BOLD)),
                    Span::raw(label.to_string()),
                ])
            };
            let lines = vec![
                row("1", "one hour"),
                row("2", "four hours"),
                row("3", "tomorrow 09:00"),
                row("4", "until there is new activity"),
                row("5", "clear snooze"),
            ];
            popup(
                f,
                centered(area, 44, 7),
                "Snooze",
                Some("esc cancel"),
                t.accent,
                lines,
            );
        }
        Overlay::Question(st) => {
            let w = area.width.saturating_sub(6).clamp(36, 92);
            let ls = question_lines(st, w.saturating_sub(4) as usize);
            let h = (ls.len() as u16 + 2).min(area.height);
            popup(
                f,
                centered(area, w, h),
                "Question from the agent",
                Some("esc close"),
                t.accent,
                ls,
            );
        }
        Overlay::Confirm {
            title,
            lines,
            action,
        } => {
            let danger = matches!(action, crate::model::ConfirmAction::DeleteTask(_));
            let w = area.width.saturating_sub(8).clamp(30, 70);
            let mut ls: Vec<Line> = lines
                .iter()
                .flat_map(|l| wrap(l, w.saturating_sub(4) as usize))
                .map(Line::raw)
                .collect();
            ls.push(Line::raw(""));
            ls.push(if danger {
                key_hint(&[("y", "delete", t.err), ("n/esc", "cancel", t.dim)])
            } else {
                key_hint(&[("y/enter", "confirm", t.warn), ("n/esc", "cancel", t.dim)])
            });
            let h = (ls.len() as u16 + 2).min(area.height);
            popup(
                f,
                centered(area, w, h),
                title,
                None,
                if danger { t.err } else { t.warn },
                ls,
            );
        }
    }
}

/// The answer form: each question with its options, an "Other" field and the Answer button.
pub fn question_lines(st: &crate::question::QuestionState, width: usize) -> Vec<Line<'static>> {
    use crate::question::Row;
    let t = th();
    let cur = st.current();
    let mut out: Vec<Line<'static>> = vec![];
    let marker = |on: bool| if on { "› " } else { "  " };
    for (qi, q) in st.qs.iter().enumerate() {
        if qi > 0 {
            out.push(Line::raw(""));
        }
        let mut head = vec![];
        if !q.header.is_empty() {
            head.push(Span::styled(format!("{} ", q.header), t.accent));
        }
        head.push(Span::styled(q.question.clone(), t.bold()));
        if q.multi {
            head.push(Span::styled("  (choose any)", t.faint));
        }
        out.push(Line::from(head));
        for (oi, o) in q.options.iter().enumerate() {
            let here = cur == Row::Opt(qi, oi);
            let on = st.picks[qi].labels.contains(&o.label);
            let mark = match (q.multi, on) {
                (true, true) => "[x]",
                (true, false) => "[ ]",
                (false, true) => "(•)",
                (false, false) => "( )",
            };
            let style = if here {
                t.accent.add_modifier(Modifier::BOLD)
            } else {
                t.text
            };
            out.push(Line::from(vec![
                Span::styled(marker(here), t.accent),
                Span::styled(format!("{mark} "), if on { t.accent } else { t.dim }),
                Span::styled(format!("{} ", oi + 1), t.faint),
                Span::styled(o.label.clone(), style),
            ]));
            if !o.description.is_empty() {
                for l in crate::transcript::wrap(&o.description, width.saturating_sub(10).max(10)) {
                    out.push(Line::styled(format!("          {l}"), t.dim));
                }
            }
        }
        let here = cur == Row::Other(qi);
        let text = &st.picks[qi].other;
        let mut other = vec![
            Span::styled(marker(here), t.accent),
            Span::styled("Other: ", if here { t.accent } else { t.dim }),
        ];
        if text.is_empty() && !(here && st.editing) {
            other.push(Span::styled("type to add details", t.faint));
        } else {
            other.push(Span::raw(text.clone()));
        }
        if here && st.editing {
            other.push(Span::styled("▏", t.accent));
        }
        out.push(Line::from(other));
    }
    out.push(Line::raw(""));
    let ready = st.answers().is_some();
    let here = cur == Row::Submit;
    out.push(Line::from(vec![
        Span::styled(marker(here), t.accent),
        Span::styled(
            "[ Answer ]",
            match (ready, here) {
                (true, true) => t.accent.add_modifier(Modifier::BOLD | Modifier::REVERSED),
                (true, false) => t.accent.add_modifier(Modifier::BOLD),
                _ => t.faint,
            },
        ),
        Span::styled(
            if ready {
                ""
            } else {
                "  answer every question first"
            },
            t.faint,
        ),
    ]));
    out.push(key_hint(&[
        ("j/k", "move", t.dim),
        ("space", "pick", t.dim),
        ("1-9", "option", t.dim),
        ("tab", "to Answer", t.dim),
        ("x", "skip", t.dim),
    ]));
    out
}

fn snake<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

/// What an approval will send, as plain lines (shown before the user confirms).
pub fn draft_lines(d: &Draft) -> Vec<Line<'static>> {
    let mut out: Vec<Line<'static>> = vec![Line::styled(d.title.clone(), th().bold())];
    let dim = |s: String| Line::styled(s, th().dim);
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
                th().warn,
            ));
            if let Some(c) = commit_id {
                out.push(dim(format!("pinned to commit {}", &c[..c.len().min(8)])));
            }
            body(&mut out, b);
            for c in comments {
                out.push(Line::styled(
                    format!("  {}:{} ({})", c.path, c.line, snake(&c.side)),
                    th().accent,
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
                th().warn,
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
                th().warn,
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
                th().err,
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
                th().warn,
            ));
            out.push(Line::styled(format!("  {title}"), th().bold()));
            body(&mut out, b);
        }
    }
    if let Some(e) = &d.error {
        out.push(Line::raw(""));
        out.push(Line::styled(
            format!("last attempt failed: {}", truncate(e, 70)),
            th().err,
        ));
    }
    out
}

pub fn help_lines(m: &Model) -> Vec<Line<'static>> {
    let mut out = vec![
        Line::styled(
            "Sequences: type keys one after another (space space, g g, [ t).",
            th().dim,
        ),
        Line::styled("A pause fires the shorter binding.", th().dim),
        Line::raw(""),
    ];
    let mut cat = "";
    for c in COMMANDS {
        let keys = keys_for(&m.bindings, c.id);
        if keys.is_empty() && c.hidden {
            continue;
        }
        if c.category != cat {
            cat = c.category;
            if !out.is_empty() {
                out.push(Line::raw(""));
            }
            out.push(Line::styled(
                cat.to_string(),
                th().accent.add_modifier(Modifier::BOLD),
            ));
        }
        let k = if keys.is_empty() {
            "(palette)".to_string()
        } else {
            keys.join(" / ")
        };
        out.push(Line::from(vec![
            Span::styled(format!("  {k:<22}"), th().text.add_modifier(Modifier::BOLD)),
            Span::raw(c.title.to_string()),
            Span::styled(format!("  {}", c.id), th().faint),
        ]));
    }
    out.push(Line::raw(""));
    for l in [
        "In inputs: enter submit (while the agent runs: queue for its next turn;",
        "alt-enter steers it now) · esc cancel · ^u clear · ^w delete word.",
        "esc while the agent runs interrupts and restores queued text.",
        "q quits (ctrl-c never does; it interrupts the agent).",
    ] {
        out.push(Line::styled(l, th().dim));
    }
    out
}
