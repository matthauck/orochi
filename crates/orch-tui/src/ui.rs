//! Rendering. `draw` is a pure function of the model (tested with ratatui's `TestBackend`).
//!
//! Layout (see `layout.rs`): a one-line top bar, the list on the left, a single subtle divider and
//! the detail on the right (open task, or a preview of the item under the cursor), and a status
//! line whose hints follow the focus. Below 100 columns only one pane shows at a time. Hierarchy
//! comes from bold / dim / one accent colour, never from boxes: rounded borders exist only on
//! overlays (`overlay.rs`).

use crate::keymap::NextKey;
use crate::layout;
use crate::model::*;
use crate::review::Stop;
use crate::theme::{self, theme as th};
use crate::transcript::{activity_line, transcript_lines_with, truncate};
use orch_core::*;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};
use ratatui::Frame;

pub use crate::overlay::{draft_lines, help_lines};

/// Lines the task header takes: title, meta, tabs, rule.
pub const TASK_HEADER_H: u16 = 4;

/// Lines the pending-permission callouts take for `n` permissions (at most two are shown).
pub fn perm_lines(n: usize) -> usize {
    n.min(2) * 3
}

fn tone_style(t: Tone) -> Style {
    let th = th();
    match t {
        Tone::Plain => th.text,
        Tone::Me => th.accent,
        Tone::Agent => th.dim,
        Tone::Ok => th.ok,
        Tone::Warn => th.warn,
        Tone::Err => th.err,
        Tone::Dim => th.faint,
    }
}

// ---- text helpers (display width, not char count) ----

fn tw(s: &str) -> usize {
    Span::raw(s).width()
}

fn spans_w(v: &[Span]) -> usize {
    v.iter().map(Span::width).sum()
}

/// `s` cut to at most `w` display columns, with an ellipsis when it was cut.
pub fn fit(s: &str, w: usize) -> String {
    if tw(s) <= w {
        return s.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let cw = Span::raw(c.to_string()).width();
        if used + cw + 1 > w {
            break;
        }
        out.push(c);
        used += cw;
    }
    if w > 0 {
        out.push('…');
    }
    out
}

/// Cut a span list to `w` columns.
fn clip(spans: Vec<Span<'static>>, w: usize) -> Vec<Span<'static>> {
    if spans_w(&spans) <= w {
        return spans;
    }
    let mut out = vec![];
    let mut left = w;
    for s in spans {
        let sw = s.width();
        if sw <= left {
            left -= sw;
            out.push(s);
        } else {
            out.push(Span::styled(fit(&s.content, left), s.style));
            break;
        }
    }
    out
}

/// One line of exactly `w` columns: `left` flush left (clipped to fit), `right` flush right.
fn lr(left: Vec<Span<'static>>, right: Vec<Span<'static>>, w: usize) -> Line<'static> {
    let rw = spans_w(&right);
    let room = w.saturating_sub(rw + if rw > 0 { 2 } else { 0 });
    let mut spans = clip(left, room);
    let gap = w.saturating_sub(spans_w(&spans) + rw);
    spans.push(Span::raw(" ".repeat(gap)));
    spans.extend(right);
    Line::from(spans)
}

fn rect_inset(r: Rect, left: u16, right: u16) -> Rect {
    Rect {
        x: r.x + left.min(r.width),
        width: r.width.saturating_sub(left + right),
        ..r
    }
}

pub fn draw(f: &mut Frame, m: &Model) {
    let area = f.area();
    let g = m.geometry_in(area);
    draw_top(f, g.top, m);
    let in_task = matches!(m.screen, Screen::Task(_));
    if let Some(l) = g.list {
        let narrow_rules = g.detail.is_none();
        draw_list(f, l, m, !in_task, narrow_rules);
    }
    if let Some(d) = g.divider {
        let lines: Vec<Line> = (0..d.height)
            .map(|_| Line::styled("│", th().faint))
            .collect();
        f.render_widget(Paragraph::new(lines), d);
    }
    if let Some(d) = g.detail {
        match &m.screen {
            Screen::Task(p) => draw_task(f, d, m, p),
            Screen::List => draw_preview(f, d, m),
        }
    }
    draw_status(f, g.status, m);
    draw_which_key(f, area, g.status, m);
    if let Some(ov) = &m.overlay {
        crate::overlay::draw_overlay(f, area, m, ov);
    }
}

// ---- top bar ----

/// Tabs of the top bar with their x ranges `[x0, x1)`: used for drawing and for mouse clicks.
pub fn top_tabs(m: &Model, avail: usize) -> Vec<(ListView, u16, u16, String)> {
    let label = |v: ListView| -> String {
        let count = match v {
            ListView::Inbox => m.inbox_count(),
            ListView::Drafts => m.drafts.len(),
            _ => 0,
        };
        if count > 0 {
            format!("{} {}", v.title(), count)
        } else {
            v.title().to_string()
        }
    };
    let start = 8u16; // " orch" + gap
    let mut out = vec![];
    let mut x = start;
    for v in ListView::ALL {
        let l = label(v);
        let w = tw(&l) as u16;
        out.push((v, x, x + w, l));
        x += w + 2;
    }
    if x as usize > avail + 2 {
        // Not enough room: only the current view's name.
        let l = label(m.list.view);
        let w = tw(&l) as u16;
        return vec![(m.list.view, start, start + w, l)];
    }
    out
}

/// The top bar's tabs for the current width: what `draw_top` draws and the mouse hits.
pub fn tabs_in_bar(m: &Model) -> Vec<(ListView, u16, u16, String)> {
    let w = m.size.0 as usize;
    top_tabs(m, w.saturating_sub(spans_w(&top_right(m)) + 1))
}

fn top_right(m: &Model) -> Vec<Span<'static>> {
    let t = th();
    let mut right: Vec<Span<'static>> = vec![];
    let running = running_count(m);
    if running > 0 {
        right.push(Span::styled(
            format!("{} {running} running", theme::spinner(m.ui.frame)),
            t.accent,
        ));
        right.push(Span::raw("   "));
    }
    if let Some((text, err)) = sync_label(&m.forges, m.now) {
        let st = if err { t.err } else { t.dim };
        right.push(Span::styled(text, st));
        right.push(Span::raw("   "));
    }
    let spent = total_spend(m);
    if spent >= 0.005 {
        right.push(Span::styled(format!("${spent:.2}"), t.dim));
        right.push(Span::raw("   "));
    }
    let conn = match &m.conn {
        Conn::Live => Span::styled("● live", t.ok),
        Conn::Connecting => Span::styled("○ connecting", t.warn),
        Conn::Down(e) => Span::styled(format!("✗ offline: {}", truncate(e, 28)), t.err),
    };
    right.push(conn);
    right.push(Span::raw(" "));
    right
}

/// Does anything on screen move by itself (spinners, elapsed counters, fading toasts)?
pub fn animating(m: &Model) -> bool {
    running_count(m) > 0 || m.toast.is_some() || !m.matcher.pending().is_empty()
}

fn running_count(m: &Model) -> usize {
    m.tasks
        .values()
        .filter(|t| t.agent_state == Some(AgentState::Running) && t.task.done_at.is_none())
        .count()
}

fn draw_top(f: &mut Frame, area: Rect, m: &Model) {
    let t = th();
    let w = area.width as usize;
    let right = top_right(m);
    let avail = w.saturating_sub(spans_w(&right) + 1);
    let mut left = vec![Span::styled(" orch", t.accent.add_modifier(Modifier::BOLD))];
    let mut x = 5u16;
    for (v, x0, _x1, label) in top_tabs(m, avail) {
        left.push(Span::raw(" ".repeat((x0.saturating_sub(x)) as usize)));
        let active = v == m.list.view;
        let st = if active {
            t.accent.add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            t.dim
        };
        let is_count = matches!(v, ListView::Inbox | ListView::Drafts);
        match (is_count, label.split_once(' ')) {
            (true, Some((name, n))) => {
                left.push(Span::styled(name.to_string(), st));
                left.push(Span::styled(format!(" {n}"), t.warn));
            }
            _ => left.push(Span::styled(label.clone(), st)),
        }
        x = x0 + tw(&label) as u16;
    }
    let line = lr(left, right, w).style(t.bar);
    f.render_widget(Paragraph::new(line), area);
}

// ---- status line ----

fn is_question(p: &orch_core::model::PendingPermission) -> bool {
    crate::question::is_question_tool(&p.tool)
}

/// Key hints for the focused pane: (key, what it does), most useful first.
pub fn hints(m: &Model) -> Vec<(&'static str, &'static str)> {
    let mut h: Vec<(&'static str, &'static str)> = vec![];
    match &m.screen {
        Screen::List if m.list.view == ListView::Rules => {
            h.extend([("enter", "toggle"), ("R", "reload"), ("/", "filter")]);
        }
        Screen::List => {
            h.push(("enter", "open"));
            h.push(("n", "new task"));
            if m.focused_permission().is_some_and(is_question) {
                h.extend([("y", "answer"), ("x", "skip")]);
            } else if m.focused_permission().is_some() || m.focused_draft().is_some() {
                h.push(("y/x", "approve/deny"));
            }
            h.extend([("s", "snooze"), ("/", "filter")]);
        }
        Screen::Task(p) if p.tab == Tab::Diff && p.diff.cursor.is_some() => {
            h.extend([
                ("j/k", "move"),
                ("v", "select"),
                ("c", "comment"),
                ("[c ]c", "comments"),
                ("space c", "tray"),
                ("esc", "leave"),
            ]);
        }
        Screen::Task(p) if p.tab == Tab::Diff => {
            h.extend([
                ("v", "line comments"),
                ("[f ]f", "files"),
                ("[t ]t", "turns"),
                ("space c", "tray"),
                ("1", "transcript"),
                ("esc", "back"),
            ]);
        }
        Screen::Task(p) => {
            if m.focused_permission().is_some_and(is_question) {
                h.extend([("y", "answer"), ("x", "skip")]);
            } else if m.focused_permission().is_some() {
                h.push(("y/x", "allow/deny"));
            }
            h.push(("i", "message"));
            if m.task(&p.id)
                .and_then(|t| t.agent_state)
                .is_some_and(|s| s == AgentState::Running)
            {
                h.push(("^c", "interrupt"));
            }
            h.extend([
                ("2", "diff"),
                ("e", "tools"),
                ("o", "editor"),
                ("esc", "back"),
            ]);
        }
    }
    h
}

/// Longest label shown in the which-key popup, in columns.
const WHICH_LABEL_MAX: usize = 32;

/// Which-key popup: while a multi-key sequence is pending, a bordered box at the bottom-right
/// (above the status line) listing each possible next key and what it does.
fn draw_which_key(f: &mut Frame, area: Rect, status: Rect, m: &Model) {
    let pending = m.matcher.pending();
    if pending.is_empty() || m.overlay.is_some() {
        return;
    }
    let scopes = m.scopes();
    let items = m.matcher.next_keys(
        &scopes,
        |id| crate::commands::find(id).map(|c| c.title.to_string()),
        |id| crate::commands::enabled(m, id),
    );
    if items.is_empty() {
        return;
    }
    // Rows available between the top of the frame and the status line, less the border.
    let avail = (status.y.saturating_sub(area.y) as usize)
        .saturating_sub(2)
        .max(1);
    let max_cols = 3usize;
    let rows = items.len().min(avail);
    let cols = items.len().div_ceil(rows).min(max_cols);
    let cap = rows * cols;
    let truncated = items.len() > cap;
    let t = th();
    let shown = &items[..items.len().min(cap)];
    // Column widths: key column + 2 gap + label column (capped), columns joined by 3 spaces.
    let col_of = |c: usize| -> &[NextKey] {
        &shown[(c * rows).min(shown.len())..((c + 1) * rows).min(shown.len())]
    };
    let widths: Vec<(usize, usize)> = (0..cols)
        .map(|c| {
            let s = col_of(c);
            (
                s.iter().map(|k| tw(&k.key)).max().unwrap_or(0),
                s.iter()
                    .map(|k| tw(&k.label))
                    .max()
                    .unwrap_or(0)
                    .min(WHICH_LABEL_MAX),
            )
        })
        .collect();
    let inner_w: usize =
        widths.iter().map(|(k, l)| k + 2 + l).sum::<usize>() + 3 * cols.saturating_sub(1);
    let title = format!(" {} ", pending.join(" "));
    let w = (inner_w.max(tw(&title)) + 4).min(area.width as usize) as u16;
    let h = (rows + 2 + usize::from(truncated)) as u16;
    let h = h.min(status.y.saturating_sub(area.y));
    if w < 6 || h < 3 {
        return;
    }
    let r = Rect {
        x: area.right().saturating_sub(w),
        y: status.y.saturating_sub(h),
        width: w,
        height: h,
    };
    let room = (w as usize).saturating_sub(4);
    let mut lines: Vec<Line<'static>> = Vec::new();
    for row in 0..rows {
        let mut spans: Vec<Span<'static>> = Vec::new();
        for (c, (kw, lw)) in widths.iter().enumerate() {
            if let Some(it) = col_of(c).get(row) {
                if c > 0 {
                    spans.push(Span::raw("   "));
                }
                spans.push(Span::styled(
                    format!("{}{}", it.key, " ".repeat(kw - tw(&it.key))),
                    t.accent,
                ));
                spans.push(Span::raw("  "));
                let label = fit(&it.label, *lw);
                let pad = lw.saturating_sub(tw(&label));
                spans.push(Span::styled(format!("{label}{}", " ".repeat(pad)), t.text));
            }
        }
        lines.push(Line::from(clip(spans, room)));
    }
    if truncated {
        lines.push(Line::styled("…", t.faint));
    }
    crate::overlay::popup(f, r, pending.join(" ").as_str(), None, t.dim, lines);
}

fn draw_status(f: &mut Frame, area: Rect, m: &Model) {
    let t = th();
    let w = area.width as usize;
    let mut left: Vec<Span<'static>> = vec![];
    let mut show_hints = false;
    if let Some(Overlay::Input(st)) = &m.overlay {
        if st.kind == InputKind::Filter {
            left = vec![
                Span::styled(" /", t.accent),
                Span::raw(st.buf.clone()),
                Span::styled("▏", t.accent),
                Span::styled("   enter keep · esc clear", t.faint),
            ];
        } else {
            show_hints = false;
        }
    } else if let Some(toast) = &m.toast {
        // Fade over the last second: bright, then dim, then gone.
        let base = if toast.error { t.err } else { t.ok };
        let st = if toast.ttl < 8 { t.dim } else { base };
        left = vec![Span::styled(format!(" {}", toast.text), st)];
    } else if !m.list.filter.is_empty() && matches!(m.screen, Screen::List) {
        left = vec![
            Span::styled(format!(" filter: {}", m.list.filter), t.warn),
            Span::styled("   esc clears", t.faint),
        ];
    } else {
        show_hints = true;
    }
    if show_hints {
        left.push(Span::raw(" "));
        let tail = [("space space", "palette"), ("?", "help")];
        let tail_w: usize = tail.iter().map(|(k, l)| tw(k) + tw(l) + 3).sum::<usize>() + 1;
        let budget = w.saturating_sub(tail_w + 2);
        let mut used = 1;
        for (k, label) in hints(m) {
            let cost = tw(k) + tw(label) + 3;
            if used + cost > budget {
                break;
            }
            left.push(Span::styled(
                k.to_string(),
                t.text.add_modifier(Modifier::BOLD),
            ));
            left.push(Span::styled(format!(" {label}   "), t.faint));
            used += cost;
        }
    }
    let mut right = vec![];
    if show_hints {
        for (k, label) in [("space space", "palette"), ("?", "help")] {
            right.push(Span::styled(
                k.to_string(),
                t.text.add_modifier(Modifier::BOLD),
            ));
            right.push(Span::styled(format!(" {label}   "), t.faint));
        }
    }
    let line = lr(left, right, w).style(t.bar);
    f.render_widget(Paragraph::new(line), area);
}

// ---- list ----

/// Split `Agent needs me (3)` into the label and its count.
fn header_parts(title: &str) -> (String, Option<String>) {
    if let Some(stripped) = title.strip_suffix(')') {
        if let Some((name, n)) = stripped.rsplit_once(" (") {
            if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) {
                return (name.to_string(), Some(n.to_string()));
            }
        }
    }
    (title.to_string(), None)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sel {
    No,
    /// The cursor in the focused pane.
    Focus,
    /// The cursor while the other pane has focus.
    Dim,
}

fn header_line(r: &Row, w: usize) -> Line<'static> {
    let t = th();
    let (name, n) = header_parts(&r.title);
    let mut spans = vec![Span::styled(
        format!(" {name}"),
        t.dim.add_modifier(Modifier::BOLD),
    )];
    if let Some(n) = n {
        spans.push(Span::styled(format!("  {n}"), t.faint));
    }
    lr(spans, vec![], w)
}

fn item_lines(r: &Row, w: usize, sel: Sel, open: bool, frame: u64) -> [Line<'static>; 2] {
    let t = th();
    let marker_style = match (sel, open) {
        (_, true) | (Sel::Focus, _) => t.accent,
        _ => t.faint,
    };
    let marker = if open || sel == Sel::Focus {
        "▎"
    } else {
        " "
    };
    let indent = " ".repeat(r.indent as usize * 2);
    let title_style = if sel == Sel::Focus || open {
        t.text.add_modifier(Modifier::BOLD)
    } else {
        t.text
    };
    let row_style = match sel {
        Sel::Focus => t.sel,
        Sel::Dim => t.sel_dim,
        Sel::No => Style::new(),
    };
    let l1 = lr(
        vec![
            Span::styled(marker, marker_style),
            Span::raw(format!(" {indent}")),
            Span::styled(r.title.clone(), title_style),
        ],
        vec![Span::styled(r.age.clone(), t.faint), Span::raw(" ")],
        w,
    )
    .style(row_style);
    let status = if r.badge.is_empty() {
        vec![]
    } else {
        let st = tone_style(r.tone);
        let dot = match r.tone {
            Tone::Agent if r.badge == "running" => theme::spinner(frame).to_string(),
            Tone::Dim | Tone::Plain => String::new(),
            _ => "●".to_string(),
        };
        let st = if t.is_mono() && r.tone != Tone::Dim {
            st.add_modifier(Modifier::BOLD)
        } else {
            st
        };
        let text = if dot.is_empty() {
            r.badge.clone()
        } else {
            format!("{dot} {}", r.badge)
        };
        vec![Span::styled(text, st), Span::raw(" ")]
    };
    let l2 = lr(
        vec![
            Span::raw(format!("  {indent}")),
            Span::styled(r.meta.clone(), t.dim),
        ],
        status,
        w,
    )
    .style(row_style);
    [l1, l2]
}

pub fn draw_list(f: &mut Frame, area: Rect, m: &Model, focused: bool, rules_detail_below: bool) {
    let t = th();
    let mut area = area;
    if m.list.view == ListView::Rules && m.loaded && rules_detail_below {
        let detail = rule_detail_lines(m);
        if !detail.is_empty() && area.height > 8 {
            let dh = detail.len() as u16;
            let bottom = Rect {
                y: area.y + area.height - dh,
                height: dh,
                ..area
            };
            f.render_widget(Paragraph::new(detail), bottom);
            area.height -= dh;
        }
    }
    if !m.loaded {
        f.render_widget(
            Paragraph::new(Line::styled("  loading…", t.dim)),
            rect_inset(area, 0, 0),
        );
        return;
    }
    let rows = m.rows();
    if rows.is_empty() {
        let (msg, hint) = match (m.list.view, m.list.filter.is_empty()) {
            (_, false) => ("Nothing matches the filter.", "esc clears it"),
            (ListView::Inbox, _) => ("Inbox zero.", "Nothing needs you right now."),
            (ListView::Drafts, _) => ("No drafts waiting.", "Agents propose; you approve."),
            (ListView::Rules, _) if !m.rules_loaded => ("Loading rules…", ""),
            (ListView::Rules, _) => (
                "No rules.",
                "Copy docs/examples/rules.toml next to your config, then press R.",
            ),
            _ => ("No tasks yet.", "Press n to start one."),
        };
        let lines = vec![
            Line::raw(""),
            Line::styled(format!("  {msg}"), t.text),
            Line::styled(format!("  {hint}"), t.faint),
        ];
        f.render_widget(Paragraph::new(lines), area);
        return;
    }
    let cur = m.list.cursor.min(rows.len() - 1);
    let heights = layout::heights(&rows);
    let headers: Vec<bool> = rows.iter().map(|r| r.header).collect();
    let top = layout::adjust_top(
        &heights,
        &headers,
        cur,
        m.ui.list_top.get(),
        area.height as usize,
    );
    m.ui.list_top.set(top);
    let open = match &m.screen {
        Screen::Task(p) => Some(Target::Task(p.id.clone())),
        Screen::List => None,
    };
    let w = area.width as usize;
    let mut lines: Vec<Line<'static>> = vec![];
    for (i, r) in rows.iter().enumerate().skip(top) {
        if lines.len() >= area.height as usize {
            break;
        }
        if r.header {
            lines.push(header_line(r, w));
            continue;
        }
        let sel = match (i == cur, focused) {
            (true, true) => Sel::Focus,
            (true, false) => Sel::Dim,
            _ => Sel::No,
        };
        let is_open = open.is_some() && r.target == open;
        let [a, b] = item_lines(r, w, sel, is_open, m.ui.frame);
        lines.push(a);
        lines.push(b);
    }
    lines.truncate(area.height as usize);
    f.render_widget(Paragraph::new(lines), area);
}

// ---- task header ----

fn tab_labels(p: &TaskPane, data_totals: Option<(u32, u32)>) -> [(Tab, String); 2] {
    let _ = data_totals;
    let diff = format!("Diff · {}", p.diff.mode.label());
    [
        (Tab::Transcript, "Transcript".to_string()),
        (Tab::Diff, diff),
    ]
}

fn diff_totals(p: &TaskPane) -> Option<(u32, u32)> {
    match &p.diff.state {
        DiffState::Ready { data, .. } => Some(data.totals()),
        _ => None,
    }
}

/// x ranges (relative to the detail pane) of the two task tabs, for mouse clicks.
pub fn task_tab_ranges(p: &TaskPane) -> Vec<(Tab, u16, u16)> {
    let mut x = 2u16;
    let mut out = vec![];
    for (tab, label) in tab_labels(p, diff_totals(p)) {
        let w = tw(&label) as u16;
        out.push((tab, x, x + w));
        x += w + 3;
    }
    out
}

fn task_header(
    m: &Model,
    t: &orch_core::event::TaskView,
    p: Option<&TaskPane>,
    w: usize,
) -> Vec<Line<'static>> {
    let th = th();
    let (badge, tone) = m.badge_for(t);
    let running = t.agent_state == Some(AgentState::Running)
        && t.task.done_at.is_none()
        && t.pending_permissions == 0;
    let status = if running {
        Span::styled(format!("{} working", theme::spinner(m.ui.frame)), th.accent)
    } else {
        let dot = if matches!(tone, Tone::Dim | Tone::Plain) {
            ""
        } else {
            "● "
        };
        Span::styled(format!("{dot}{badge}"), tone_style(tone))
    };
    let l0 = lr(
        vec![
            Span::raw("  "),
            Span::styled(t.task.title.clone(), th.text.add_modifier(Modifier::BOLD)),
        ],
        vec![status, Span::raw("  ")],
        w,
    );
    let mut meta = vec![];
    if let Some(r) = &t.repo_name {
        meta.push(r.clone());
    }
    if let Some(b) = &t.task.branch {
        meta.push(b.clone());
    }
    if let Some(p) = m.pr_for_task(t.task.id.as_str()) {
        meta.push(format!("PR {}#{}", p.pr.repo, p.pr.number));
    } else if let Some(n) = t.task.pr_number {
        meta.push(format!("PR #{n}"));
    }
    meta.push(format!(
        "{} turn{}",
        t.turn_count,
        if t.turn_count == 1 { "" } else { "s" }
    ));
    if let Some(sw) = t.activity.summary() {
        meta.push(sw);
    }
    if !running && t.task.done_at.is_none() {
        if let Some(reason) = t
            .agent_status_reason
            .as_deref()
            .filter(|_| t.agent_status.is_some())
        {
            meta.push(reason.to_string());
        }
    }
    let mut right1 = vec![];
    if let Some((ctx, tone)) = crate::usage::context_chip(&t.usage) {
        right1.push(Span::styled(ctx, tone_style(tone)));
    }
    if let Some(cost) = crate::usage::fmt_cost(t.usage.cost_usd) {
        right1.push(Span::styled(format!("  {cost}"), th.faint));
    }
    right1.push(Span::raw("  "));
    let l1 = lr(
        vec![Span::raw("  "), Span::styled(meta.join(" · "), th.dim)],
        right1,
        w,
    );
    let mut left2: Vec<Span<'static>> = vec![Span::raw("  ")];
    match p {
        Some(p) => {
            for (i, (tab, label)) in tab_labels(p, diff_totals(p)).into_iter().enumerate() {
                if i > 0 {
                    left2.push(Span::raw("   "));
                }
                left2.push(Span::styled(
                    label,
                    if p.tab == tab {
                        th.accent
                            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
                    } else {
                        th.dim
                    },
                ));
            }
        }
        None => left2.push(Span::styled("preview · enter opens it", th.faint)),
    }
    let mut right2 = vec![];
    if let Some(p) = p {
        let pending = m.pending_comments(&p.id).len();
        if pending > 0 {
            right2.push(Span::styled(format!("✎ {pending} pending   "), th.warn));
        }
    }
    if let Some(chips) = chips_for(t, w) {
        let risk = t
            .effective
            .as_ref()
            .and_then(|e| e.permission_mode.value.as_deref())
            .map_or(crate::settings::Risk::Normal, crate::settings::mode_risk);
        let st = match risk {
            crate::settings::Risk::Dangerous => th.err,
            crate::settings::Risk::Auto => th.violet,
            crate::settings::Risk::Normal => th.faint,
        };
        right2.push(Span::styled(chips, st));
    }
    right2.push(Span::raw("  "));
    let l2 = lr(left2, right2, w);
    let l3 = Line::styled("─".repeat(w), th.faint);
    vec![l0, l1, l2, l3]
}

/// `[mode · model · effort]` chips: labelled when there is room, else just the values that are
/// set (`manual · sonnet · high`); nothing at all when every one is the default.
fn chips_for(t: &orch_core::event::TaskView, w: usize) -> Option<String> {
    if w >= 110 {
        return crate::settings::header_chips(t);
    }
    let e = t.effective.as_ref()?;
    let parts: Vec<String> = [&e.permission_mode, &e.model, &e.effort]
        .into_iter()
        .filter_map(|r| {
            let v = r.value.as_deref()?;
            let star = if r.source == SettingSource::Task {
                "*"
            } else {
                ""
            };
            Some(format!("{v}{star}"))
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn permission_callouts(m: &Model, task: &str, w: usize) -> Vec<Line<'static>> {
    let th = th();
    let mut lines = vec![];
    for pp in m.permissions_for(task).into_iter().take(2) {
        let rail = |mut v: Vec<Span<'static>>| {
            v.insert(0, Span::styled("  ▎ ", th.warn));
            lr(v, vec![], w).style(th.sel_dim)
        };
        lines.push(rail(vec![
            Span::styled("Permission needed  ", th.warn.add_modifier(Modifier::BOLD)),
            Span::styled(pp.tool.clone(), th.text.add_modifier(Modifier::BOLD)),
        ]));
        lines.push(rail(vec![Span::raw(truncate(
            &crate::transcript::tool_summary(&pp.tool, &pp.input),
            w.saturating_sub(8),
        ))]));
        lines.push(rail(vec![
            Span::styled("y", th.ok.add_modifier(Modifier::BOLD)),
            Span::styled(" allow   ", th.dim),
            Span::styled("Y", th.ok.add_modifier(Modifier::BOLD)),
            Span::styled(" allow & remember   ", th.dim),
            Span::styled("x", th.err.add_modifier(Modifier::BOLD)),
            Span::styled(" deny", th.dim),
        ]));
    }
    lines
}

// ---- detail: open task ----

fn draw_task(f: &mut Frame, area: Rect, m: &Model, p: &TaskPane) {
    let th = th();
    let Some(t) = m.task(&p.id) else {
        f.render_widget(
            Paragraph::new(Line::styled(
                "  task not found (it may have been removed). esc to go back.",
                th.err,
            )),
            area,
        );
        return;
    };
    let w = area.width as usize;
    let header = task_header(m, t, Some(p), w);
    let perms = permission_callouts(m, &p.id, w);
    let used = (header.len() + perms.len()) as u16;
    let (top, rest) = (
        Rect {
            height: used.min(area.height),
            ..area
        },
        Rect {
            y: area.y + used.min(area.height),
            height: area.height.saturating_sub(used),
            ..area
        },
    );
    let mut all = header;
    all.extend(perms);
    f.render_widget(Paragraph::new(all), top);
    match p.tab {
        Tab::Transcript => draw_transcript(f, rest, m, p),
        Tab::Diff => draw_diff(f, rest, p),
    }
}

/// Everything the transcript tab shows, as lines (reading column margin applied, live activity
/// line last). Shared by the renderer and the scroll maths so they cannot disagree.
pub fn transcript_content(m: &Model, id: &str, expand: bool, pane_w: u16) -> Vec<Line<'static>> {
    let entries = m.transcripts.get(id).map(Vec::as_slice).unwrap_or(&[]);
    let (margin, width) = layout::column(pane_w);
    let sub = m.task(id).map(|t| t.activity.clone()).unwrap_or_default();
    let running = m.task(id).and_then(|t| t.agent_state) == Some(AgentState::Running);
    let mut lines = transcript_lines_with(
        entries,
        width as usize,
        expand,
        &sub,
        m.now,
        m.comments_of(id),
    );
    if let Some(l) = activity_line(entries, running, m.now, &sub) {
        if !lines.last().is_some_and(|l| l.width() == 0) {
            lines.push(Line::raw(""));
        }
        lines.push(l);
    }
    let pad = " ".repeat(margin as usize);
    for l in &mut lines {
        l.spans.insert(0, Span::raw(pad.clone()));
    }
    lines
}

fn draw_transcript(f: &mut Frame, area: Rect, m: &Model, p: &TaskPane) {
    let th = th();
    let lines = transcript_content(m, &p.id, p.expand_tools, area.width);
    if lines.is_empty() {
        let (margin, _) = layout::column(area.width);
        let pad = " ".repeat(margin as usize);
        f.render_widget(
            Paragraph::new(vec![
                Line::raw(""),
                Line::styled(format!("{pad}Nothing here yet."), th.text),
                Line::styled(format!("{pad}Press i to message the agent."), th.faint),
            ]),
            area,
        );
        return;
    }
    let h = area.height as usize;
    let max = lines.len().saturating_sub(h);
    let start = if p.follow { max } else { p.scroll.min(max) };
    let shown: Vec<Line> = lines.into_iter().skip(start).take(h).collect();
    f.render_widget(Paragraph::new(shown), area);
    if max > start {
        let tag = format!(" ↓ {} more · G ", max - start);
        let wtag = tw(&tag) as u16;
        let r = Rect {
            x: area.x + area.width.saturating_sub(wtag + 2),
            y: area.y + area.height.saturating_sub(1),
            width: wtag.min(area.width),
            height: 1,
        };
        f.render_widget(
            Paragraph::new(Line::styled(tag, th.sel.patch(th.accent))),
            r,
        );
    }
}

/// Replace a row's first column with a marker (cursor / selection), keeping the rest.
fn mark_row(l: &mut Line<'static>, mark: char, style: Style) {
    if let Some(sp) = l.spans.first_mut() {
        let rest: String = sp.content.chars().skip(1).collect();
        sp.content = format!("{mark}{rest}").into();
        sp.style = sp.style.patch(style);
    }
}

fn draw_diff(f: &mut Frame, area: Rect, p: &TaskPane) {
    let th = th();
    match &p.diff.state {
        DiffState::NotLoaded | DiffState::Loading => f.render_widget(
            Paragraph::new(Line::styled("  loading diff…", th.dim)),
            area,
        ),
        DiffState::Error(e) => {
            f.render_widget(Paragraph::new(Line::styled(format!("  {e}"), th.err)), area)
        }
        DiffState::Ready { data, .. } => {
            let Some(render) = p.diff.shown() else {
                return;
            };
            let [bar_area, body] = [
                Rect {
                    height: 1.min(area.height),
                    ..area
                },
                Rect {
                    y: area.y + 1.min(area.height),
                    height: area.height.saturating_sub(1),
                    ..area
                },
            ];
            let h = body.height as usize;
            let start = p.diff.scroll.min(render.lines.len().saturating_sub(h));
            // Sticky file bar: the file the first visible line belongs to.
            let file_ix = render.file_offsets.iter().rposition(|o| *o <= start);
            let (a, d) = data.totals();
            let pct = if render.lines.len() <= h {
                100
            } else {
                (start + h) * 100 / render.lines.len()
            };
            let mode = match (&p.diff.select, &p.diff.cursor) {
                (Some(_), _) => Some("SELECT"),
                (None, Some(_)) => Some("LINE"),
                _ => None,
            };
            let mut left = vec![Span::raw("  ")];
            // The bar names the file only when its own header has scrolled out of view.
            let file_ix = file_ix.filter(|i| render.file_offsets[*i] < start);
            match file_ix.and_then(|i| data.files.get(i).map(|f| (i, f))) {
                Some((i, file)) => {
                    left.push(Span::styled(
                        file.path.clone(),
                        th.text.add_modifier(Modifier::BOLD),
                    ));
                    left.push(Span::styled(
                        format!("  {}/{}", i + 1, data.files.len()),
                        th.faint,
                    ));
                }
                None => left.push(Span::styled(
                    format!("{} file(s)", data.files.len()),
                    th.dim,
                )),
            }
            let mut right = vec![];
            if let Some(mode) = mode {
                right.push(Span::styled(
                    format!(" {mode} "),
                    th.accent.add_modifier(Modifier::BOLD | Modifier::REVERSED),
                ));
                right.push(Span::raw("  "));
            }
            right.push(Span::styled(format!("+{a}"), th.ok));
            right.push(Span::styled(format!(" -{d}"), th.err));
            right.push(Span::styled(format!("   {pct}%  "), th.faint));
            f.render_widget(
                Paragraph::new(lr(left, right, bar_area.width as usize).style(th.bar)),
                bar_area,
            );

            let cursor_row = p.diff.cursor.as_ref().and_then(|c| render.row_of(c));
            let sel = p.diff.selection();
            let body = rect_inset(body, 1, 0);
            let shown: Vec<Line> = render
                .lines
                .iter()
                .enumerate()
                .skip(start)
                .take(h)
                .map(|(i, l)| {
                    let mut l = l.clone();
                    let selected = sel.as_ref().is_some_and(|(a, hd)| {
                        matches!(render.stop_at(i), Some(Stop::Line(x))
                            if x.path == a.path && x.side == a.side
                                && x.line >= a.line.min(hd.line) && x.line <= a.line.max(hd.line))
                    });
                    if selected {
                        mark_row(&mut l, '▍', th.accent);
                        l = l.style(th.sel_dim);
                    }
                    if Some(i) == cursor_row {
                        mark_row(&mut l, '▌', th.accent);
                        l = l.style(th.sel);
                    }
                    l
                })
                .collect();
            f.render_widget(Paragraph::new(shown), body);
        }
    }
}

// ---- detail: preview of the item under the list cursor ----

fn draw_preview(f: &mut Frame, area: Rect, m: &Model) {
    let th = th();
    let w = area.width as usize;
    if !m.loaded {
        return;
    }
    let target = m.cursor_target();
    match target {
        Some(Target::Task(id)) => {
            let Some(t) = m.task(&id) else { return };
            let mut lines = task_header(m, t, None, w);
            let perms = permission_callouts(m, &id, w);
            lines.extend(perms);
            let used = lines.len();
            let h = (area.height as usize).saturating_sub(used);
            let body = transcript_content(m, &id, false, area.width);
            if body.is_empty() {
                lines.push(Line::raw(""));
                lines.push(Line::styled("  Nothing to show yet.", th.faint));
            } else {
                let skip = body.len().saturating_sub(h);
                lines.extend(body.into_iter().skip(skip));
            }
            f.render_widget(Paragraph::new(lines), area);
        }
        Some(Target::Draft(id)) => {
            if let Some(d) = m.draft(&id) {
                let mut lines = vec![Line::raw("")];
                lines.extend(draft_lines(d).into_iter().map(|mut l| {
                    l.spans.insert(0, Span::raw("  "));
                    l
                }));
                lines.push(Line::raw(""));
                lines.push(Line::from(vec![
                    Span::raw("  "),
                    Span::styled("y", th.ok.add_modifier(Modifier::BOLD)),
                    Span::styled(" approve   ", th.dim),
                    Span::styled("x", th.err.add_modifier(Modifier::BOLD)),
                    Span::styled(" discard   ", th.dim),
                    Span::styled("enter", th.text.add_modifier(Modifier::BOLD)),
                    Span::styled(" open", th.dim),
                ]));
                f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), area);
            }
        }
        Some(Target::Rule(_)) => {
            let mut lines = vec![Line::raw("")];
            lines.extend(rule_detail_lines(m));
            f.render_widget(Paragraph::new(lines), area);
        }
        Some(Target::Pr(k)) => {
            if let Some(p) = m.pr(&k) {
                let kv = |k: &str, v: String| {
                    Line::from(vec![
                        Span::styled(format!("  {k:>8}  "), th.dim),
                        Span::raw(v),
                    ])
                };
                let lines = vec![
                    Line::raw(""),
                    Line::styled(
                        format!("  {}", p.pr.title),
                        th.text.add_modifier(Modifier::BOLD),
                    ),
                    Line::raw(""),
                    kv("PR", k.to_string()),
                    kv("author", format!("@{}", p.pr.author)),
                    kv("review", format!("{:?}", p.pr.review_state).to_lowercase()),
                    kv("ci", format!("{:?}", p.pr.ci_state).to_lowercase()),
                    kv("branch", format!("{} → {}", p.pr.head_ref, p.pr.base_ref)),
                ];
                f.render_widget(Paragraph::new(lines), area);
            }
        }
        Some(Target::Firing(_)) | None => {
            let lines = vec![
                Line::raw(""),
                Line::styled("  orch", th.accent.add_modifier(Modifier::BOLD)),
                Line::raw(""),
                Line::from(vec![
                    Span::styled("  n", th.text.add_modifier(Modifier::BOLD)),
                    Span::styled("  start a task", th.dim),
                ]),
                Line::from(vec![
                    Span::styled("  space space", th.text.add_modifier(Modifier::BOLD)),
                    Span::styled("  palette", th.dim),
                ]),
                Line::from(vec![
                    Span::styled("  ?", th.text.add_modifier(Modifier::BOLD)),
                    Span::styled("  all keys", th.dim),
                ]),
            ];
            f.render_widget(Paragraph::new(lines), area);
        }
    }
}

// ---- rules ----

/// `author_tag=watch repo=*` / `start_task(kind=review draft_only=true)`; long strings are cut.
fn fmt_rule_value(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Object(o) if !o.is_empty() => o
            .iter()
            .map(|(k, v)| match v {
                serde_json::Value::Object(_) => format!("{k}({})", fmt_rule_value(v)),
                serde_json::Value::String(s) => format!("{k}={}", truncate(s, 40)),
                other => format!("{k}={other}"),
            })
            .collect::<Vec<_>>()
            .join(" "),
        _ => "(always)".to_string(),
    }
}

/// Detail of the rule under the cursor (its `when` / `do`, warnings, error).
fn rule_detail_lines(m: &Model) -> Vec<Line<'static>> {
    let th = th();
    let Some(r) = m.focused_rule() else {
        return vec![];
    };
    let fmt = fmt_rule_value;
    let mut out = vec![Line::styled(
        format!("  {}", r.name),
        th.text.add_modifier(Modifier::BOLD),
    )];
    for (k, v) in [
        ("on", r.on.clone()),
        ("when", fmt(&r.when)),
        ("do", fmt(&r.action)),
    ] {
        out.push(Line::from(vec![
            Span::styled(format!("  {k:<5}"), th.dim),
            Span::raw(v),
        ]));
    }
    if let Some(e) = &r.error {
        out.push(Line::styled(
            format!("  error: {e} (this rule never fires)"),
            th.err,
        ));
    }
    for w in r.warnings.iter().take(2) {
        out.push(Line::styled(format!("  warning: {w}"), th.warn));
    }
    if r.overridden {
        out.push(Line::styled(
            format!(
                "  overridden here ({}); rules.toml says {}",
                if r.enabled { "on" } else { "off" },
                if r.file_enabled { "on" } else { "off" }
            ),
            th.dim,
        ));
    }
    out.push(Line::styled(
        "  * = overridden here; rules.toml is never rewritten",
        th.faint,
    ));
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
    fn which_key_popup_shows_while_a_prefix_is_pending() {
        let mut m = sample_model();
        assert!(!screen(&m).contains("Board (by turn)"));
        press(&mut m, "space");
        let s = screen(&m);
        assert!(s.contains("Board (by turn)") && s.contains("space"), "{s}");
        // No timeout while the prefix is not itself a binding.
        for _ in 0..30 {
            update(&mut m, Msg::Tick);
        }
        assert!(screen(&m).contains("Board (by turn)"));
        // Esc cancels without going back.
        press(&mut m, "esc");
        assert!(m.matcher.pending().is_empty());
        assert!(!screen(&m).contains("Board (by turn)"));
    }

    #[test]
    fn inbox_renders_groups_and_cursor() {
        let m = sample_model();
        let s = screen(&m);
        assert!(
            s.contains("orch") && s.contains("Inbox 4") && s.contains("● live"),
            "{s}"
        );
        assert!(s.contains("Agent needs me  2"), "{s}");
        assert!(s.contains("Drafts to approve  1"));
        assert!(s.contains("Review requests  1"));
        assert!(
            s.contains("▎ Fix flaky test") && s.contains("● approve"),
            "cursor marker on first row: {s}"
        );
        assert!(s.contains("Fix flaky test") && s.contains("acme/widgets#42"));
    }

    #[test]
    fn board_tree_and_drafts_render() {
        let mut m = sample_model();
        press(&mut m, "space b");
        let s = screen(&m);
        assert!(
            s.contains("Your turn  2") && s.contains("Agent working  1") && s.contains("running"),
            "{s}"
        );
        press(&mut m, "space t");
        let s = screen(&m);
        assert!(s.contains("orch  3") && s.contains("me/T2"), "{s}");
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
                            withdrawn: false,
                            steered: false,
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
                            parent_tool_use_id: None,
                        },
                    ),
                    mk(
                        4,
                        TranscriptKind::ToolResult {
                            tool_use_id: "t".into(),
                            ok: false,
                            summary: "1 failed".into(),
                            parent_tool_use_id: None,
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
            s.contains("Fix flaky test") && s.contains("Transcript"),
            "{s}"
        );
        assert!(
            s.contains("Permission needed")
                && s.contains("Bash")
                && s.contains("y allow")
                && s.contains("x deny"),
            "{s}"
        );
        assert!(s.contains("fix the flaky test") && s.contains("On it."));
        assert!(s.contains("✗ Bash  cargo test"), "{s}");
        press(&mut m, "e");
        assert!(screen(&m).contains("\"command\""), "expanded tool input");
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
            s.contains("src/lib.rs  modified") && s.contains("@@ -10,3 +10,3 @@ fn main() {"),
            "{s}"
        );
        assert!(
            s.contains("-     old();")
                && s.contains("+     new();")
                && s.contains("2 file(s)")
                && s.contains("+2 -1"),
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
        press(&mut m, &["j"; 24].join(" "));
        let s = screen(&m);
        assert!(
            s.contains("Keys") && s.contains("nav.top") && s.contains("gg"),
            "{s}"
        );
        press(&mut m, "esc space d y");
        let s = screen(&m);
        assert!(
            s.contains("Approve draft? This sends it.")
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
            s.contains("offline: refused") && s.contains("Inbox zero."),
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

    fn diff_screen() -> Model {
        let mut m = sample_model();
        press(&mut m, "enter 2");
        update(
            &mut m,
            Msg::Diff {
                task: "T1".into(),
                mode: DiffMode::Whole,
                result: Ok(crate::diff::tests::sample()),
            },
        );
        m
    }

    fn add_comment(m: &mut Model, c: Comment) {
        update(m, Msg::Server(Event::CommentCreated { comment: c }));
    }

    #[test]
    fn diff_shows_comment_cards_markers_and_pending_count() {
        use crate::review::tests::comment;
        let mut m = diff_screen();
        let mut c = comment(
            "c1",
            "src/lib.rs",
            CommentSide::New,
            10,
            10,
            CommentStatus::Sent,
        );
        c.sent_in_turn = Some(1);
        c.current_start_line = Some(11);
        c.current_end_line = Some(11);
        c.body = "Return a typed error here.".into();
        add_comment(&mut m, c);
        add_comment(
            &mut m,
            comment(
                "c2",
                "src/lib.rs",
                CommentSide::Old,
                11,
                11,
                CommentStatus::Pending,
            ),
        );
        let s = screen(&m);
        assert!(s.contains("sent · 10 · moved to 11"), "{s}");
        assert!(s.contains("┃ Return a typed error here."), "{s}");
        assert!(
            s.contains("pending · 11 (old)") && s.contains("body c2"),
            "{s}"
        );
        assert!(s.contains("✎ 1 pending"), "{s}");
        assert!(s.contains("●") && s.contains("space c tray"), "{s}");
    }

    #[test]
    fn line_mode_shows_cursor_selection_and_hint() {
        let mut m = diff_screen();
        press(&mut m, "v j");
        let s = screen(&m);
        assert!(s.contains("SELECT"), "{s}");
        let sel: Vec<&str> = s
            .lines()
            .filter_map(|l| l.split('│').nth(1))
            .map(str::trim_start)
            .filter(|l| l.starts_with('▍') || l.starts_with('▌'))
            .collect();
        assert_eq!(sel.len(), 2, "anchor row and cursor row: {s}");
        assert!(
            sel[0].contains("let a = 1;") && sel[1].contains("+     new();"),
            "{sel:?}"
        );
        assert!(
            s.contains("j/k move") && s.contains("v select") && s.contains("c comment"),
            "{s}"
        );
        press(&mut m, "c");
        type_text(&mut m, "typed error");
        let s = screen(&m);
        assert!(
            s.contains("Comment on src/lib.rs:10-11") && !s.contains("│ +"),
            "{s}"
        );
        assert!(
            s.contains("│     let a = 1;") && s.contains("typed error▏"),
            "{s}"
        );
    }

    #[test]
    fn tray_lists_pending_and_previews_the_shared_message() {
        use crate::review::tests::comment;
        let mut m = diff_screen();
        add_comment(
            &mut m,
            comment(
                "c1",
                "src/lib.rs",
                CommentSide::New,
                10,
                10,
                CommentStatus::Pending,
            ),
        );
        add_comment(
            &mut m,
            comment("c2", "a.rs", CommentSide::New, 3, 4, CommentStatus::Pending),
        );
        press(&mut m, "space n");
        type_text(&mut m, "ship it");
        press(&mut m, "enter space c p");
        let s = screen(&m);
        assert!(s.contains("Pending comments (2)"), "{s}");
        // send order: path then line
        let a = s.find("a.rs:3-4").expect(&s);
        let b = s.find("src/lib.rs:10").expect(&s);
        assert!(a < b, "{s}");
        assert!(s.contains("overall note: ship it"), "{s}");
        assert!(
            s.contains("Review comments on your changes (2):")
                && s.contains("[c:c2] a.rs:3-4 @ working tree"),
            "{s}"
        );
        assert!(s.contains("Overall:") && s.contains("S send all"), "{s}");
    }

    #[test]
    fn rules_view_renders_state_detail_and_firings() {
        let mut m = sample_model();
        press(&mut m, "space u");
        assert!(screen(&m).contains("Loading rules"));
        let rule = |name: &str, enabled: bool, err: Option<&str>| -> RuleView {
            serde_json::from_value(json!({
                "name": name, "enabled": enabled, "file_enabled": true, "overridden": !enabled, "on": "ReviewRequested",
                "when": {"author_tag": "watch", "repo": "acme/*"}, "do": {"start_task": {"kind": "review"}}, "max_per_hour": 5,
                "error": err, "warnings": ["unknown template variable pr.nope"], "fired_last_hour": 2, "last_fired_at": "2026-11-05T11:50:00Z"
            }))
            .unwrap()
        };
        update(
            &mut m,
            Msg::Rules {
                rules: vec![rule("pre-review", true, None), rule("off one", false, None), rule("broken", false, Some("unknown key `foo`"))],
                status: None,
                firings: Some(vec![serde_json::from_value(json!({
                    "id": 1, "rule": "pre-review", "event": "ReviewRequested",
                    "pr": {"forge": "github", "owner": "acme", "repo": "widgets", "number": 42}, "head_sha": null,
                    "outcome": "skipped_rate_limit", "action": "start_task", "task_id": null, "detail": "5 fired in the last hour",
                    "at": "2026-11-05T11:55:00Z"
                })).unwrap()]),
            },
        );
        let s = screen(&m);
        assert!(
            s.contains("Rules  3") && s.contains("Recent firings  1"),
            "{s}"
        );
        assert!(
            s.contains("▎ pre-review")
                && s.contains("pre-review")
                && s.contains("ReviewRequested · 2/5/h"),
            "{s}"
        );
        assert!(
            s.contains("off*") && s.contains("invalid") && s.contains("* = overridden"),
            "{s}"
        );
        assert!(
            s.contains("rate-limit") && s.contains("acme/widgets#42"),
            "{s}"
        );
        // detail of the focused rule
        assert!(
            s.contains("when author_tag=watch repo=acme/*")
                && s.contains("do   start_task(kind=review)"),
            "{s}"
        );
        assert!(
            s.contains("warning: unknown template variable pr.nope"),
            "{s}"
        );
        assert!(
            s.contains("Rules") && s.contains("enter toggle") && s.contains("R reload"),
            "{s}"
        );
        press(&mut m, "j j");
        assert!(screen(&m).contains("error: unknown key `foo` (this rule never fires)"));
    }

    // ---- redesign: layout, rows, hints, mouse ----

    fn render_at(m: &mut Model, w: u16, h: u16) -> String {
        m.size = (w, h);
        render_text(m, w, h)
    }

    #[test]
    fn wide_screens_split_list_and_detail_with_one_divider() {
        let mut m = sample_model();
        let s = render_at(&mut m, 120, 30);
        let body: Vec<&str> = s.lines().skip(1).take(10).collect();
        assert!(
            body.iter()
                .all(|l| l.chars().nth(36) == Some('│') || l.trim().is_empty()),
            "divider at the list width: {s}"
        );
        // The preview shows the item under the cursor, not an empty pane.
        assert!(s.contains("preview · enter opens it"), "{s}");
        // Narrow: one pane, no divider.
        let s = render_at(&mut m, 80, 24);
        assert!(!s.contains('│') && !s.contains("preview"), "{s}");
    }

    #[test]
    fn rows_take_two_lines_title_and_age_then_meta_and_status() {
        let mut m = sample_model();
        let s = render_at(&mut m, 80, 24);
        let lines: Vec<&str> = s.lines().collect();
        let i = lines
            .iter()
            .position(|l| l.contains("Fix flaky test"))
            .expect(&s);
        assert!(lines[i].trim_end().ends_with("10m"), "age on line 1: {s}");
        assert!(
            lines[i + 1].contains("orch") && lines[i + 1].trim_end().ends_with("● approve"),
            "meta left, one status word right: {s}"
        );
        assert!(
            lines[i].starts_with("▎ "),
            "accent bar on the selected row: {s}"
        );
    }

    #[test]
    fn ctrl_b_hides_the_list_and_angle_brackets_resize_it() {
        let mut m = sample_model();
        let w0 = m.geometry().list.map(|r| r.width);
        press(&mut m, ">");
        assert!(m.geometry().list.map(|r| r.width) > w0);
        press(&mut m, "< <");
        assert!(m.geometry().list.map(|r| r.width) < w0);
        press(&mut m, "enter");
        let open = render_at(&mut m, 120, 30);
        assert!(
            open.contains('│'),
            "list stays beside the open task: {open}"
        );
        press(&mut m, "ctrl-b");
        assert!(m.ui.list_hidden);
        let s = render_at(&mut m, 120, 30);
        assert!(
            !s.contains('│'),
            "hidden list gives the width to the task: {s}"
        );
        press(&mut m, "ctrl-b");
        assert!(!m.ui.list_hidden);
    }

    #[test]
    fn status_line_hints_follow_the_focused_pane() {
        let mut m = sample_model();
        let keys =
            |m: &Model| -> Vec<&'static str> { hints(m).into_iter().map(|(k, _)| k).collect() };
        let list = keys(&m);
        assert!(list.contains(&"enter") && list.contains(&"n") && !list.contains(&"i"));
        press(&mut m, "enter");
        let task = keys(&m);
        assert!(task.contains(&"i") && task.contains(&"esc") && !task.contains(&"n"));
        press(&mut m, "2");
        assert!(keys(&m).contains(&"[f ]f"));
        let s = render_at(&mut m, 120, 30);
        let last = s.lines().rfind(|l| !l.trim().is_empty()).unwrap();
        assert!(
            last.contains("space space") && last.contains("? help"),
            "{last}"
        );
        // A narrow bar drops hints from the end but keeps the palette / help keys.
        let s = render_at(&mut m, 60, 20);
        let last = s.lines().rfind(|l| !l.trim().is_empty()).unwrap();
        assert!(last.contains("? help"), "{last}");
    }

    #[test]
    fn fit_cuts_by_display_width() {
        assert_eq!(fit("hello", 10), "hello");
        assert_eq!(fit("hello world", 6), "hello…");
        assert_eq!(fit("日本語日本語", 7), "日本語…");
        assert_eq!(fit("abc", 0), "");
    }

    #[test]
    fn clicking_a_row_opens_it_and_the_wheel_scrolls() {
        use ratatui::crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
        let ev = |kind, x, y| {
            Msg::Mouse(MouseEvent {
                kind,
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            })
        };
        let mut m = sample_model();
        m.size = (120, 30);
        // Draw once so the list scroll offset is known (as the runtime does).
        let _ = render_text(&m, 120, 30);
        // Line 1 is the first header; items follow at 2 lines each: header, item, item.
        let before = m.list.cursor;
        update(&mut m, ev(MouseEventKind::ScrollDown, 5, 5));
        assert_ne!(
            m.list.cursor, before,
            "wheel over the list moves the cursor"
        );
        // Click the second line of the first item (y = 2 header + 1): opens that task.
        let fx = update(&mut m, ev(MouseEventKind::Down(MouseButton::Left), 5, 3));
        assert!(
            matches!(&m.screen, Screen::Task(p) if p.id == "T1"),
            "{:?}",
            m.cursor_target()
        );
        assert!(fx
            .iter()
            .any(|e| matches!(e, crate::update::Effect::LoadTranscript { .. })));
        // The detail tabs are clickable.
        let g = m.geometry();
        let d = g.detail.unwrap();
        update(
            &mut m,
            ev(MouseEventKind::Down(MouseButton::Left), d.x + 17, d.y + 2),
        );
        assert!(matches!(&m.screen, Screen::Task(p) if p.tab == Tab::Diff));
        update(
            &mut m,
            ev(MouseEventKind::Down(MouseButton::Left), d.x + 4, d.y + 2),
        );
        assert!(matches!(&m.screen, Screen::Task(p) if p.tab == Tab::Transcript));
        // The top bar's view tabs switch views.
        let tabs = tabs_in_bar(&m);
        let (v, x0, ..) = tabs
            .iter()
            .find(|t| t.0 == ListView::Board)
            .unwrap()
            .clone();
        update(&mut m, ev(MouseEventKind::Down(MouseButton::Left), x0, 0));
        assert_eq!(m.list.view, v);
        assert!(matches!(m.screen, Screen::List));
    }

    #[test]
    fn the_preview_fetches_a_transcript_once_per_task() {
        let mut m = sample_model();
        m.size = (120, 30);
        assert!(
            m.ui.preview_requested.contains("T1"),
            "the snapshot already asked for the task under the cursor"
        );
        m.ui.preview_requested.clear();
        let fx = update(&mut m, Msg::Tick);
        let loads = |fx: &[crate::update::Effect]| {
            fx.iter()
                .filter(|e| matches!(e, crate::update::Effect::LoadTranscript { .. }))
                .count()
        };
        assert_eq!(loads(&fx), 1);
        let fx = update(&mut m, Msg::Tick);
        assert_eq!(loads(&fx), 0, "not again for the same task");
        // Narrow screens have no preview and therefore no fetch.
        let mut n = sample_model();
        n.size = (80, 24);
        n.ui.preview_requested.clear();
        assert_eq!(loads(&update(&mut n, Msg::Tick)), 0);
    }

    #[test]
    fn the_header_spinner_runs_while_the_agent_works() {
        let mut m = sample_model();
        m.size = (120, 30);
        let a = render_text(&m, 120, 30);
        assert!(a.contains("1 running"), "{a}");
        m.ui.frame += 1;
        let b = render_text(&m, 120, 30);
        assert_ne!(a.lines().next(), b.lines().next(), "spinner frame advances");
    }

    #[test]
    fn toasts_fade_then_disappear() {
        let mut m = sample_model();
        m.set_toast("saved", false);
        assert!(render_text(&m, 100, 20).contains("saved"));
        for _ in 0..30 {
            update(&mut m, Msg::Tick);
        }
        assert!(m.toast.is_none());
        assert!(!render_text(&m, 100, 20).contains("saved"));
    }

    #[test]
    fn help_and_palette_list_comment_and_rules_commands() {
        let m = sample_model();
        let all: String = help_lines(&m)
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        for needle in [
            "diff.select",
            "diff.comment",
            "comment.next",
            "comment.send",
            "comment.resolve",
            "comments.send",
            "comments.tray",
            "rules.open",
            "rules.reload",
            "rules.toggle",
            "space u",
            "space c",
            "ctrl-enter",
        ] {
            let needle = needle.replace("ctrl-enter", "^enter");
            assert!(all.contains(&needle), "help is missing {needle}:\n{all}");
        }
    }
}
