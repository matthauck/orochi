//! The state reducer: `update(model, msg) -> effects`. Pure apart from reading the clock on ticks.

use crate::commands;
use crate::diff::{self, DiffData, DiffRender};
use crate::keymap::{normalize_key, MatchResult};
use crate::model::*;
use crate::transcript::transcript_lines;
use orch_core::event::TaskView;
use orch_core::*;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::path::PathBuf;

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub tasks: Vec<TaskView>,
    pub repos: Vec<Repo>,
    pub slots: Vec<Slot>,
    pub inbox: Vec<InboxItem>,
    pub prs: Vec<PrView>,
    pub drafts: Vec<Draft>,
    pub permissions: Vec<PendingPermission>,
}

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum Msg {
    Key(KeyEvent),
    Tick,
    Resize(u16, u16),
    Server(Event),
    Conn(Conn),
    Snapshot(Box<Snapshot>),
    InboxLoaded(Vec<InboxItem>),
    Transcript {
        task: String,
        entries: Vec<TranscriptEntry>,
    },
    Diff {
        task: String,
        mode: DiffMode,
        result: Result<DiffData, String>,
    },
    DiffRendered {
        task: String,
        mode: DiffMode,
        render: DiffRender,
    },
    Notice(String),
    Failure(String),
    DoneConflict {
        task: String,
        message: String,
    },
    TaskCreated(Box<TaskView>),
}

#[derive(Debug, Clone)]
pub enum Effect {
    Refresh {
        include_done: bool,
    },
    RefreshInbox,
    LoadTranscript {
        task: String,
        after: u64,
    },
    LoadDiff {
        task: String,
        mode: DiffMode,
    },
    RenderDelta {
        task: String,
        mode: DiffMode,
        data: DiffData,
        width: u16,
    },
    Decide {
        id: String,
        allow: bool,
        remember: bool,
    },
    SendMessage {
        task: String,
        text: String,
    },
    Interrupt(String),
    Done {
        task: String,
        force: bool,
    },
    CreateTask {
        repo_id: String,
        prompt: String,
    },
    Snooze {
        target: Target,
        choice: SnoozeChoice,
    },
    SetTags {
        login: String,
        tags: Vec<PersonTag>,
    },
    DraftApprove {
        id: String,
        rev: u32,
    },
    DraftDiscard(String),
    DraftPush(String),
    DraftOpenPr(String),
    PrTask {
        key: PrKey,
        kind: &'static str,
    },
    PrSeen(PrKey),
    PollForge,
    Discover,
    MarkSeen(String),
    OpenHelix(PathBuf),
    OpenUrl(String),
    Quit,
}

pub fn update(m: &mut Model, msg: Msg) -> Vec<Effect> {
    let mut fx = vec![];
    match msg {
        Msg::Key(k) => key(m, k, &mut fx),
        Msg::Tick => tick(m, &mut fx),
        Msg::Resize(w, h) => m.size = (w, h),
        Msg::Server(ev) => server_event(m, ev, &mut fx),
        Msg::Conn(c) => m.conn = c,
        Msg::Snapshot(s) => apply_snapshot(m, *s),
        Msg::InboxLoaded(items) => {
            m.inbox = items;
            m.clamp_cursor();
        }
        Msg::Transcript { task, entries } => {
            let list = m.transcripts.entry(task).or_default();
            merge_entries(list, entries);
        }
        Msg::Diff { task, mode, result } => {
            if let Screen::Task(p) = &mut m.screen {
                if p.id == task && p.diff.mode == mode {
                    match result {
                        Ok(data) => {
                            let render = diff::render_builtin(&data);
                            if m.opts.delta {
                                fx.push(Effect::RenderDelta {
                                    task,
                                    mode,
                                    data: data.clone(),
                                    width: m.size.0.saturating_sub(2),
                                });
                            }
                            p.diff.state = DiffState::Ready { data, render };
                        }
                        Err(e) => p.diff.state = DiffState::Error(e),
                    }
                }
            }
        }
        Msg::DiffRendered { task, mode, render } => {
            if let Screen::Task(p) = &mut m.screen {
                if p.id == task && p.diff.mode == mode {
                    if let DiffState::Ready { render: r, .. } = &mut p.diff.state {
                        *r = render;
                    }
                }
            }
        }
        Msg::Notice(t) => m.set_toast(t, false),
        Msg::Failure(t) => m.set_toast(t, true),
        Msg::DoneConflict { task, message } => {
            m.overlay = Some(Overlay::Confirm {
                title: "Force mark done?".into(),
                lines: vec![
                    message,
                    String::new(),
                    "Forcing discards uncommitted changes and unpushed commits.".into(),
                ],
                action: ConfirmAction::ForceDone(task),
            });
        }
        Msg::TaskCreated(t) => {
            let id = t.task.id.0.clone();
            m.tasks.insert(id.clone(), *t);
            m.set_toast("task created", false);
            open_task(m, &id, &mut fx);
        }
    }
    fx
}

// ---- server mirror ----

fn apply_snapshot(m: &mut Model, s: Snapshot) {
    m.tasks = s
        .tasks
        .into_iter()
        .map(|t| (t.task.id.0.clone(), t))
        .collect();
    m.repos = s.repos;
    m.slots = s.slots.into_iter().map(|s| (s.id.0.clone(), s)).collect();
    m.inbox = s.inbox;
    m.prs = s.prs;
    m.drafts = s
        .drafts
        .into_iter()
        .filter(|d| d.status == DraftStatus::Pending)
        .collect();
    m.permissions = s.permissions;
    m.loaded = true;
    m.clamp_cursor();
}

pub fn merge_entries(list: &mut Vec<TranscriptEntry>, new: Vec<TranscriptEntry>) {
    for e in new {
        match list.binary_search_by_key(&e.seq, |x| x.seq) {
            Ok(i) => list[i] = e,
            Err(i) => list.insert(i, e),
        }
    }
}

fn server_event(m: &mut Model, ev: Event, fx: &mut Vec<Effect>) {
    match ev {
        Event::Hello { version } => {
            m.server_version = Some(version);
            m.conn = Conn::Live;
            fx.push(Effect::Refresh {
                include_done: m.list.show_done,
            });
            if let Screen::Task(p) = &m.screen {
                let after = m
                    .transcripts
                    .get(&p.id)
                    .and_then(|l| l.last())
                    .map_or(0, |e| e.seq);
                fx.push(Effect::LoadTranscript {
                    task: p.id.clone(),
                    after,
                });
            }
        }
        Event::TaskUpdated { task } => {
            m.tasks.insert(task.task.id.0.clone(), task);
            m.clamp_cursor();
        }
        Event::TaskRemoved { task_id } => {
            m.tasks.remove(task_id.as_str());
            m.clamp_cursor();
        }
        Event::TranscriptAppended { entry } => {
            let id = entry.task_id.0.clone();
            let open = matches!(&m.screen, Screen::Task(p) if p.id == id);
            if open || m.transcripts.contains_key(&id) {
                merge_entries(m.transcripts.entry(id).or_default(), vec![entry]);
            }
        }
        Event::PermissionRequested { permission } => {
            if !m.permissions.iter().any(|p| p.id == permission.id) {
                m.permissions.push(permission);
            }
        }
        Event::PermissionResolved { permission_id, .. } => {
            m.permissions.retain(|p| p.id != permission_id)
        }
        Event::DiffChanged { task_id } => {
            if let Screen::Task(p) = &m.screen {
                if p.id == task_id.as_str()
                    && p.tab == Tab::Diff
                    && !matches!(p.diff.mode, DiffMode::Turn(_))
                {
                    fx.push(Effect::LoadDiff {
                        task: p.id.clone(),
                        mode: p.diff.mode,
                    });
                }
            }
        }
        Event::InboxChanged => m.inbox_dirty = true,
        Event::RepoUpdated { repo } => match m.repos.iter_mut().find(|r| r.id == repo.id) {
            Some(r) => *r = repo,
            None => m.repos.push(repo),
        },
        Event::PrUpdated { pr } => {
            let k = pr_key(&pr);
            match m.prs.iter_mut().find(|p| pr_key(p) == k) {
                Some(p) => *p = pr,
                None => m.prs.push(pr),
            }
        }
        Event::DraftCreated { draft } | Event::DraftUpdated { draft } => {
            m.drafts.retain(|d| d.id != draft.id);
            if draft.status == DraftStatus::Pending {
                m.drafts.insert(0, draft);
            }
            if let Some(Overlay::Draft { id, .. }) = &m.overlay {
                if m.draft(id).is_none() {
                    m.overlay = None;
                }
            }
            m.clamp_cursor();
        }
        Event::SessionStateChanged { .. }
        | Event::TurnSnapshotted { .. }
        | Event::CommentCreated { .. }
        | Event::CommentUpdated { .. }
        | Event::CommentDeleted { .. }
        | Event::CommentsSent { .. }
        | Event::ForgeStatus { .. }
        | Event::RuleFired { .. } => {}
    }
}

fn tick(m: &mut Model, fx: &mut Vec<Effect>) {
    m.now = orch_core::now();
    if let Some(t) = &mut m.toast {
        t.ttl = t.ttl.saturating_sub(1);
        if t.ttl == 0 {
            m.toast = None;
        }
    }
    if !m.matcher.pending().is_empty() {
        m.pending_ticks += 1;
        if m.pending_ticks >= 10 {
            m.pending_ticks = 0;
            let scopes = m.scopes();
            if let Some(cmd) = m.matcher.flush(&scopes) {
                run_command(m, &cmd, fx);
            }
        }
    }
    if m.inbox_dirty {
        m.inbox_dirty = false;
        fx.push(Effect::RefreshInbox);
    }
}

// ---- keys ----

fn key(m: &mut Model, k: KeyEvent, fx: &mut Vec<Effect>) {
    m.pending_ticks = 0;
    if m.overlay.is_some() {
        overlay_key(m, k, fx);
        return;
    }
    let Some(tok) = normalize_key(&k) else { return };
    let scopes = m.scopes();
    // A binding that doesn't apply right now must not eat the key: only fire enabled commands.
    match m.matcher.feed(&tok, &scopes) {
        MatchResult::Match { command, .. } => {
            run_command(m, &command, fx);
        }
        MatchResult::Pending { .. } | MatchResult::None => {}
    }
}

pub fn open_task(m: &mut Model, id: &str, fx: &mut Vec<Effect>) {
    m.overlay = None;
    m.screen = Screen::Task(Box::new(TaskPane::new(id)));
    let after = m
        .transcripts
        .get(id)
        .and_then(|l| l.last())
        .map_or(0, |e| e.seq);
    fx.push(Effect::LoadTranscript {
        task: id.into(),
        after,
    });
}

fn set_view(m: &mut Model, v: ListView) {
    m.list.view = v;
    m.screen = Screen::List;
    m.list.cursor = 0;
    m.clamp_cursor();
}

fn body_height(m: &Model) -> usize {
    (m.size.1 as usize).saturating_sub(7).max(3)
}

fn scroll_to(cur: usize, total: usize, h: usize, delta: isize) -> usize {
    let max = total.saturating_sub(h);
    (cur as isize + delta).clamp(0, max as isize) as usize
}

fn nav(m: &mut Model, delta: isize, to: Option<bool>) {
    let h = body_height(m);
    let width = (m.size.0 as usize).saturating_sub(2);
    let id = match &m.screen {
        Screen::List => {
            match to {
                Some(end) => m.cursor_to(end),
                None => m.move_cursor(delta),
            }
            return;
        }
        Screen::Task(p) => p.id.clone(),
    };
    let total_t = {
        let p = m.task_pane().expect("task screen");
        let entries = m.transcripts.get(&id).map(Vec::as_slice).unwrap_or(&[]);
        transcript_lines(entries, width, p.expand_tools).len()
    };
    let Screen::Task(p) = &mut m.screen else {
        return;
    };
    match p.tab {
        Tab::Transcript => {
            let max = total_t.saturating_sub(h);
            match to {
                Some(true) => p.follow = true,
                Some(false) => {
                    p.follow = false;
                    p.scroll = 0;
                }
                None => {
                    let cur = if p.follow { max } else { p.scroll };
                    p.scroll = scroll_to(cur, total_t, h, delta);
                    p.follow = p.scroll >= max;
                }
            }
        }
        Tab::Diff => {
            let total = match &p.diff.state {
                DiffState::Ready { render, .. } => render.lines.len(),
                _ => 0,
            };
            p.diff.scroll = match to {
                Some(true) => total.saturating_sub(h),
                Some(false) => 0,
                None => scroll_to(p.diff.scroll, total, h, delta),
            };
        }
    }
}

fn diff_jump(m: &mut Model, files: bool, forward: bool) {
    let Screen::Task(p) = &mut m.screen else {
        return;
    };
    let DiffState::Ready { render, .. } = &p.diff.state else {
        return;
    };
    let offs = if files {
        &render.file_offsets
    } else {
        &render.hunk_offsets
    };
    let cur = p.diff.scroll;
    let target = if forward {
        offs.iter().copied().find(|o| *o > cur)
    } else {
        offs.iter().copied().rev().find(|o| *o < cur)
    };
    match target {
        Some(t) => p.diff.scroll = t,
        None if !forward => p.diff.scroll = 0,
        None => {
            if offs.is_empty() {
                m.set_toast("no hunk markers with an external diff renderer", false);
            }
        }
    }
}

/// Path of the file under the diff pager's top line, relative to the slot.
fn current_diff_file(m: &Model) -> Option<String> {
    let p = m.task_pane()?;
    if p.tab != Tab::Diff {
        return None;
    }
    let DiffState::Ready { data, render } = &p.diff.state else {
        return None;
    };
    let idx = render
        .file_offsets
        .iter()
        .rposition(|o| *o <= p.diff.scroll)?;
    data.files.get(idx).map(|f| f.path.clone())
}

fn load_diff(m: &mut Model, fx: &mut Vec<Effect>) {
    if let Screen::Task(p) = &mut m.screen {
        p.diff.state = DiffState::Loading;
        p.diff.scroll = 0;
        fx.push(Effect::LoadDiff {
            task: p.id.clone(),
            mode: p.diff.mode,
        });
    }
}

fn set_diff_mode(m: &mut Model, mode: DiffMode, fx: &mut Vec<Effect>) {
    if let Screen::Task(p) = &mut m.screen {
        p.tab = Tab::Diff;
        p.diff.mode = mode;
    }
    load_diff(m, fx);
}

fn turn_step(m: &mut Model, dir: i32, fx: &mut Vec<Effect>) {
    let Some(p) = m.task_pane() else { return };
    let n = m.task(&p.id).map_or(0, |t| t.turn_count);
    if n == 0 {
        m.set_toast("no turns yet", false);
        return;
    }
    let next = match p.diff.mode {
        DiffMode::Turn(t) => (t as i32 + dir).clamp(1, n as i32) as u32,
        _ => {
            if dir > 0 {
                1
            } else {
                n
            }
        }
    };
    set_diff_mode(m, DiffMode::Turn(next), fx);
}

pub fn run_command(m: &mut Model, id: &str, fx: &mut Vec<Effect>) {
    if !commands::enabled(m, id) {
        if matches!(
            id,
            "permission.allow" | "permission.deny" | "permission.allowAlways"
        ) {
            m.set_toast("no pending permission here", false);
        } else if id == "task.interrupt" {
            m.set_toast("no running task selected", false);
        }
        return;
    }
    let focus = m.focus_target();
    let task_id = match &focus {
        Some(Target::Task(t)) => Some(t.clone()),
        _ => None,
    };
    let palette = |mode| {
        Some(Overlay::Palette(PaletteState {
            mode,
            query: String::new(),
            sel: 0,
        }))
    };
    match id {
        "palette.open" => m.overlay = palette(PaletteMode::All),
        "palette.commands" | "cmdline.open" => m.overlay = palette(PaletteMode::Commands),
        "palette.tasks" => m.overlay = palette(PaletteMode::Tasks),
        "palette.repos" | "task.new" => m.overlay = palette(PaletteMode::Repos),
        "palette.prs" => m.overlay = palette(PaletteMode::Prs),
        "help.toggle" => m.overlay = Some(Overlay::Help { scroll: 0 }),
        "list.filter" => {
            m.overlay = Some(Overlay::Input(InputState {
                kind: InputKind::Filter,
                buf: m.list.filter.clone(),
            }));
        }
        "view.inbox" => set_view(m, ListView::Inbox),
        "view.tasks" => set_view(m, ListView::Tasks),
        "view.board" => set_view(m, ListView::Board),
        "view.tree" => set_view(m, ListView::Tree),
        "view.drafts" => set_view(m, ListView::Drafts),
        "view.showDone" => {
            m.list.show_done = !m.list.show_done;
            m.set_toast(
                if m.list.show_done {
                    "showing done tasks"
                } else {
                    "hiding done tasks"
                },
                false,
            );
            fx.push(Effect::Refresh {
                include_done: m.list.show_done,
            });
            m.clamp_cursor();
        }
        "nav.down" => nav(m, 1, None),
        "nav.up" => nav(m, -1, None),
        "nav.pageDown" => nav(m, body_height(m) as isize / 2, None),
        "nav.pageUp" => nav(m, -(body_height(m) as isize / 2), None),
        "nav.top" => nav(m, 0, Some(false)),
        "nav.bottom" => nav(m, 0, Some(true)),
        "task.open" => match m.cursor_target() {
            Some(Target::Task(t)) => open_task(m, &t, fx),
            Some(Target::Pr(k)) => {
                fx.push(Effect::PrSeen(k.clone()));
                m.overlay = Some(Overlay::Pr(k));
            }
            Some(Target::Draft(d)) => {
                m.overlay = Some(Overlay::Draft {
                    id: d,
                    mode: DraftMode::View,
                })
            }
            None => {}
        },
        "pane.back" => match &m.screen {
            Screen::Task(_) => m.screen = Screen::List,
            Screen::List if !m.list.filter.is_empty() => {
                m.list.filter.clear();
                m.clamp_cursor();
            }
            Screen::List => {}
        },
        "tab.transcript" => {
            if let Screen::Task(p) = &mut m.screen {
                p.tab = Tab::Transcript;
            }
        }
        "tab.diff" => {
            let need = matches!(
                m.task_pane().map(|p| &p.diff.state),
                Some(DiffState::NotLoaded)
            );
            if let Screen::Task(p) = &mut m.screen {
                p.tab = Tab::Diff;
            }
            if need {
                load_diff(m, fx);
            }
        }
        "composer.focus" => {
            if let Some(t) = task_id {
                let buf = m.composers.get(&t).cloned().unwrap_or_default();
                m.overlay = Some(Overlay::Input(InputState {
                    kind: InputKind::Message(t),
                    buf,
                }));
            }
        }
        "permission.allow" | "permission.allowAlways" | "permission.deny" => {
            if let Some(p) = m.focused_permission() {
                let pid = p.id.0.clone();
                fx.push(Effect::Decide {
                    id: pid.clone(),
                    allow: id != "permission.deny",
                    remember: id == "permission.allowAlways",
                });
                m.permissions.retain(|p| p.id.0 != pid);
            }
        }
        "task.interrupt" => {
            if let Some(t) = task_id {
                fx.push(Effect::Interrupt(t));
                m.set_toast("interrupt sent", false);
            }
        }
        "task.done" => {
            if let Some(t) = task_id {
                fx.push(Effect::Done {
                    task: t,
                    force: false,
                });
            }
        }
        "task.snooze" => {
            if let Some(t) = focus {
                m.overlay = Some(Overlay::Snooze(t));
            }
        }
        "author.watch" | "author.mute" | "author.priority" => {
            if let Some((login, mut tags)) = m.focused_author() {
                let tag = match id {
                    "author.watch" => PersonTag::Watch,
                    "author.mute" => PersonTag::Mute,
                    _ => PersonTag::Priority,
                };
                if tags.contains(&tag) {
                    tags.retain(|t| *t != tag);
                } else {
                    tags.push(tag);
                }
                fx.push(Effect::SetTags { login, tags });
            }
        }
        "draft.approve" | "draft.discard" => {
            if let Some(d) = m.focused_draft() {
                let mode = if id == "draft.approve" {
                    DraftMode::Approve
                } else {
                    DraftMode::Discard
                };
                m.overlay = Some(Overlay::Draft {
                    id: d.id.0.clone(),
                    mode,
                });
            }
        }
        "cmd.push" => {
            if let Some(t) = task_id {
                fx.push(Effect::DraftPush(t));
            }
        }
        "cmd.pr.open" => {
            if let Some(t) = task_id {
                fx.push(Effect::DraftOpenPr(t));
            }
        }
        "forge.poll" => fx.push(Effect::PollForge),
        "repo.discover" => fx.push(Effect::Discover),
        "pr.review" | "pr.work" | "pr.forge" => {
            if let Some(Target::Pr(k)) = focus {
                pr_action(m, &k, id, fx);
            }
        }
        "diff.prevTurn" => turn_step(m, -1, fx),
        "diff.nextTurn" => turn_step(m, 1, fx),
        "diff.whole" => set_diff_mode(m, DiffMode::Whole, fx),
        "diff.seen" => set_diff_mode(m, DiffMode::Seen, fx),
        "diff.prevFile" => diff_jump(m, true, false),
        "diff.nextFile" => diff_jump(m, true, true),
        "diff.prevHunk" => diff_jump(m, false, false),
        "diff.nextHunk" => diff_jump(m, false, true),
        "diff.markSeen" => {
            if let Some(t) = task_id {
                fx.push(Effect::MarkSeen(t));
            }
        }
        "transcript.tools" => {
            if let Screen::Task(p) = &mut m.screen {
                p.expand_tools = !p.expand_tools;
            }
        }
        "task.openHelix" => {
            if let Some(t) = task_id {
                match m.slot_path_of(&t) {
                    Some(dir) => {
                        let path = match current_diff_file(m) {
                            Some(f) => dir.join(f),
                            None => dir,
                        };
                        fx.push(Effect::OpenHelix(path));
                    }
                    None => m.set_toast("task has no slot yet", true),
                }
            }
        }
        "task.openWeb" => {
            let target = match &m.overlay {
                Some(Overlay::Pr(k)) => Some(Target::Pr(k.clone())),
                _ => focus,
            };
            if let Some(t) = target {
                fx.push(Effect::OpenUrl(m.web_url(&t)));
            }
        }
        "app.quit" => {
            m.quit = true;
            fx.push(Effect::Quit);
        }
        _ => {}
    }
}

fn pr_action(m: &mut Model, k: &PrKey, id: &str, fx: &mut Vec<Effect>) {
    match id {
        "pr.review" => fx.push(Effect::PrTask {
            key: k.clone(),
            kind: "review",
        }),
        "pr.work" => fx.push(Effect::PrTask {
            key: k.clone(),
            kind: "work",
        }),
        _ => match m.pr(k) {
            Some(p) => fx.push(Effect::OpenUrl(p.pr.html_url.clone())),
            None => m.set_toast("unknown PR", true),
        },
    }
}

// ---- overlays ----

fn is_char(k: &KeyEvent) -> Option<char> {
    match k.code {
        KeyCode::Char(c)
            if !k
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            Some(c)
        }
        _ => None,
    }
}
fn ctrl(k: &KeyEvent, c: char) -> bool {
    k.code == KeyCode::Char(c) && k.modifiers.contains(KeyModifiers::CONTROL)
}

/// Shared single-line editing keys. Returns true if the key was an edit.
fn edit(buf: &mut String, k: &KeyEvent) -> bool {
    if let Some(c) = is_char(k) {
        buf.push(c);
        return true;
    }
    if k.code == KeyCode::Backspace {
        buf.pop();
        return true;
    }
    if ctrl(k, 'u') {
        buf.clear();
        return true;
    }
    if ctrl(k, 'w') {
        let t = buf.trim_end().len();
        let cut = buf[..t].rfind(char::is_whitespace).map_or(0, |i| i + 1);
        buf.truncate(cut);
        return true;
    }
    false
}

fn overlay_key(m: &mut Model, k: KeyEvent, fx: &mut Vec<Effect>) {
    let Some(ov) = m.overlay.take() else { return };
    match ov {
        Overlay::Palette(mut st) => {
            let n = m.palette_items(st.mode, &st.query).len();
            match k.code {
                KeyCode::Esc => return,
                KeyCode::Enter => {
                    let items = m.palette_items(st.mode, &st.query);
                    if let Some(it) = items.get(st.sel) {
                        palette_select(m, it.action.clone(), fx);
                    }
                    return;
                }
                KeyCode::Down | KeyCode::Tab => st.sel = if n == 0 { 0 } else { (st.sel + 1) % n },
                KeyCode::Up | KeyCode::BackTab => {
                    st.sel = if n == 0 { 0 } else { (st.sel + n - 1) % n }
                }
                _ if ctrl(&k, 'n') || ctrl(&k, 'j') => {
                    st.sel = if n == 0 { 0 } else { (st.sel + 1) % n }
                }
                _ if ctrl(&k, 'p') || ctrl(&k, 'k') => {
                    st.sel = if n == 0 { 0 } else { (st.sel + n - 1) % n }
                }
                _ if ctrl(&k, 'c') => return,
                _ => {
                    if edit(&mut st.query, &k) {
                        st.sel = 0;
                    }
                }
            }
            m.overlay = Some(Overlay::Palette(st));
        }
        Overlay::Help { scroll } => {
            let scroll = match k.code {
                KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q') => return,
                KeyCode::Char('j') | KeyCode::Down => scroll + 1,
                KeyCode::Char('k') | KeyCode::Up => scroll.saturating_sub(1),
                KeyCode::PageDown => scroll + 10,
                KeyCode::PageUp => scroll.saturating_sub(10),
                _ => scroll,
            };
            m.overlay = Some(Overlay::Help { scroll });
        }
        Overlay::Input(mut st) => match k.code {
            KeyCode::Esc => match &st.kind {
                InputKind::Message(t) => {
                    // Keep the unsent draft, like leaving insert mode.
                    if st.buf.is_empty() {
                        m.composers.remove(t);
                    } else {
                        m.composers.insert(t.clone(), st.buf.clone());
                    }
                }
                InputKind::Filter => {
                    m.list.filter.clear();
                    m.clamp_cursor();
                }
                InputKind::NewTask { .. } => {}
            },
            KeyCode::Enter => {
                let text = st.buf.trim().to_string();
                match st.kind.clone() {
                    InputKind::Message(t) => {
                        if !text.is_empty() {
                            m.composers.remove(&t);
                            if let Screen::Task(p) = &mut m.screen {
                                p.tab = Tab::Transcript;
                                p.follow = true;
                            }
                            fx.push(Effect::SendMessage { task: t, text });
                        }
                    }
                    InputKind::NewTask { repo_id, .. } => {
                        if text.is_empty() {
                            m.overlay = Some(Overlay::Input(st));
                        } else {
                            fx.push(Effect::CreateTask {
                                repo_id,
                                prompt: text,
                            });
                        }
                    }
                    InputKind::Filter => {}
                }
            }
            _ => {
                if ctrl(&k, 'c') && !matches!(st.kind, InputKind::Message(_)) {
                    return;
                }
                edit(&mut st.buf, &k);
                if st.kind == InputKind::Filter {
                    m.list.filter = st.buf.clone();
                    m.list.cursor = 0;
                    m.clamp_cursor();
                }
                m.overlay = Some(Overlay::Input(st));
            }
        },
        Overlay::Draft { id, mode } => {
            let Some(d) = m.draft(&id) else { return };
            let rev = d.rev;
            let c = is_char(&k);
            match (mode, c, k.code) {
                (_, _, KeyCode::Esc) | (DraftMode::View, Some('q'), _) => {}
                (DraftMode::View, Some('y'), _) => {
                    m.overlay = Some(Overlay::Draft {
                        id,
                        mode: DraftMode::Approve,
                    })
                }
                (DraftMode::View, Some('x'), _) => {
                    m.overlay = Some(Overlay::Draft {
                        id,
                        mode: DraftMode::Discard,
                    })
                }
                (DraftMode::Approve, Some('y'), _) | (DraftMode::Approve, _, KeyCode::Enter) => {
                    fx.push(Effect::DraftApprove { id, rev });
                    m.set_toast("approving…", false);
                }
                (DraftMode::Discard, Some('x' | 'y'), _)
                | (DraftMode::Discard, _, KeyCode::Enter) => {
                    fx.push(Effect::DraftDiscard(id));
                }
                (_, Some('n'), _) => {
                    m.overlay = Some(Overlay::Draft {
                        id,
                        mode: DraftMode::View,
                    })
                }
                _ => m.overlay = Some(Overlay::Draft { id, mode }),
            }
        }
        Overlay::Pr(key) => match is_char(&k) {
            _ if k.code == KeyCode::Esc => {}
            Some('q') => {}
            Some('r') => pr_action(m, &key, "pr.review", fx),
            Some('p') => pr_action(m, &key, "pr.work", fx),
            Some('f') => pr_action(m, &key, "pr.forge", fx),
            Some('w') => fx.push(Effect::OpenUrl(m.web_url(&Target::Pr(key)))),
            Some('s') => m.overlay = Some(Overlay::Snooze(Target::Pr(key))),
            _ => m.overlay = Some(Overlay::Pr(key)),
        },
        Overlay::Snooze(target) => {
            let choice = match is_char(&k) {
                Some('1') => Some(SnoozeChoice::Hour),
                Some('2') => Some(SnoozeChoice::FourHours),
                Some('3') => Some(SnoozeChoice::Tomorrow),
                Some('4') => Some(SnoozeChoice::UntilActivity),
                Some('5') => Some(SnoozeChoice::Clear),
                _ => None,
            };
            match choice {
                Some(c) => fx.push(Effect::Snooze { target, choice: c }),
                None if k.code == KeyCode::Esc => {}
                None => m.overlay = Some(Overlay::Snooze(target)),
            }
        }
        Overlay::Confirm {
            title,
            lines,
            action,
        } => match (is_char(&k), k.code) {
            (Some('y'), _) | (_, KeyCode::Enter) => match action {
                ConfirmAction::ForceDone(t) => fx.push(Effect::Done {
                    task: t,
                    force: true,
                }),
            },
            (_, KeyCode::Esc) | (Some('n' | 'q'), _) => {}
            _ => {
                m.overlay = Some(Overlay::Confirm {
                    title,
                    lines,
                    action,
                })
            }
        },
    }
}

fn palette_select(m: &mut Model, action: PaletteAction, fx: &mut Vec<Effect>) {
    match action {
        PaletteAction::Command(id) => run_command(m, &id, fx),
        PaletteAction::Task(id) => open_task(m, &id, fx),
        PaletteAction::Repo(id) => {
            let name = m
                .repos
                .iter()
                .find(|r| r.id.0 == id)
                .map(|r| r.name.clone())
                .unwrap_or_default();
            m.overlay = Some(Overlay::Input(InputState {
                kind: InputKind::NewTask {
                    repo_id: id,
                    repo_name: name,
                },
                buf: String::new(),
            }));
        }
        PaletteAction::Pr(k) => {
            fx.push(Effect::PrSeen(k.clone()));
            m.overlay = Some(Overlay::Pr(k));
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::model::Model;
    use ratatui::crossterm::event::KeyEvent;
    use serde_json::json;

    pub fn task_json(
        id: &str,
        title: &str,
        turn: &str,
        state: Option<&str>,
        perms: u32,
    ) -> serde_json::Value {
        json!({
            "id": id, "title": title, "repo_id": "R1", "slot_id": "S1", "branch": format!("me/{id}"), "kind": "work",
            "base_commit": null, "pr_number": null, "created_at": "2026-11-05T10:00:00Z", "updated_at": "2026-11-05T11:00:00Z",
            "done_at": null, "seen_turn": null, "turn": turn, "agent_state": state, "pending_permissions": perms, "turn_count": 2,
            "repo_name": "orch", "slot_name": "00", "waiting_since": if turn == "me" { json!("2026-11-05T10:30:00Z") } else { json!(null) }
        })
    }

    pub fn sample_model() -> Model {
        let mut m = Model::new(Opts {
            delta: false,
            web_base: "http://127.0.0.1:7896".into(),
        });
        m.now = "2026-11-05T12:00:00Z".parse().unwrap();
        let tasks: Vec<TaskView> = vec![
            serde_json::from_value(task_json(
                "T1",
                "Fix flaky test",
                "me",
                Some("waiting_permission"),
                1,
            ))
            .unwrap(),
            serde_json::from_value(task_json(
                "T2",
                "Add retry to uploader",
                "agent",
                Some("running"),
                0,
            ))
            .unwrap(),
            serde_json::from_value(task_json(
                "T3",
                "Refactor config loading",
                "me",
                Some("idle"),
                0,
            ))
            .unwrap(),
        ];
        let repo: Repo = serde_json::from_value(json!({
            "id": "R1", "name": "orch", "full_name": "mhauck/orch", "root_path": "/tmp/r", "bare_path": "/tmp/r/.bare",
            "remote_url": "file:///tmp/r.git", "default_branch": "main", "forge_id": null, "pool_size": 3, "created_at": "2026-11-05T09:00:00Z"
        }))
        .unwrap();
        let slot: Slot = serde_json::from_value(json!({"id": "S1", "repo_id": "R1", "name": "00", "path": "/tmp/r/wt/00", "state": "leased", "leased_task": "T1", "last_reset": null})).unwrap();
        let inbox: Vec<InboxItem> = serde_json::from_value(json!([
            {"id": "i1", "kind": "permission", "task_id": "T1", "permission_id": "P1", "title": "Fix flaky test", "since": "2026-11-05T11:50:00Z", "snoozed_until": null, "group": "agent_needs_me"},
            {"id": "i2", "kind": "turn_finished", "task_id": "T3", "permission_id": null, "title": "Refactor config loading", "since": "2026-11-05T10:00:00Z", "snoozed_until": null, "group": "agent_needs_me"},
            {"id": "draft:D1", "kind": "draft", "task_id": "T1", "permission_id": null, "title": "Push mhauck/fix-flaky", "since": "2026-11-05T11:00:00Z", "snoozed_until": null, "group": "drafts_to_approve", "draft_id": "D1", "reason": "push"},
            {"id": "pr1", "kind": "review_request", "task_id": null, "permission_id": null, "title": "Add widgets", "since": "2026-11-05T08:00:00Z", "snoozed_until": null, "group": "review_requests",
             "pr": {"forge": "github", "owner": "acme", "repo": "widgets", "number": 42}, "author": "alice", "author_tags": ["watch"], "reason": "review_requested"}
        ]))
        .unwrap();
        let perm: PendingPermission = serde_json::from_value(json!({"id": "P1", "task_id": "T1", "session_id": "SE", "tool": "Bash", "input": {"command": "cargo test"}, "requested_at": "2026-11-05T11:50:00Z"})).unwrap();
        let draft: Draft = serde_json::from_value(json!({
            "id": "D1", "kind": "push", "payload": {"branch": "mhauck/fix-flaky", "remote": "origin", "base": "origin/main", "head_sha": "abc1234", "ahead": 1,
              "commits": [{"sha": "abc1234", "subject": "fix flaky test"}], "files": [{"path": "src/a.rs", "additions": 3, "deletions": 1}], "additions": 3, "deletions": 1},
            "status": "pending", "rev": 2, "task_id": "T1", "pr": null, "title": "Push mhauck/fix-flaky", "source": "user", "rule": null,
            "created_at": "2026-11-05T11:00:00Z", "updated_at": "2026-11-05T11:00:00Z", "decided_at": null, "error": null, "result": null
        }))
        .unwrap();
        let pr: PrView = serde_json::from_value(json!({
            "forge": "github", "owner": "acme", "repo": "widgets", "number": 42, "title": "Add widgets", "author": "alice", "my_role": "reviewer",
            "state": "open", "draft": false, "review_state": "none", "ci_state": "success", "review_requested": true, "html_url": "https://github.com/acme/widgets/pull/42",
            "head_sha": "abc", "head_ref": "alice/w", "base_ref": "main", "last_activity": "2026-11-05T08:00:00Z", "attention_since": "2026-11-05T08:00:00Z",
            "last_seen": null, "snoozed_until": null, "snooze_until_activity": false, "repo_id": null, "author_tags": ["watch"], "group": "review_requests",
            "unseen": true, "snoozed": false, "task_ids": []
        }))
        .unwrap();
        update(
            &mut m,
            Msg::Snapshot(Box::new(Snapshot {
                tasks,
                repos: vec![repo],
                slots: vec![slot],
                inbox,
                prs: vec![pr],
                drafts: vec![draft],
                permissions: vec![perm],
            })),
        );
        m.conn = Conn::Live;
        m
    }

    pub fn press(m: &mut Model, keys: &str) -> Vec<Effect> {
        let mut all = vec![];
        for tok in keys.split_whitespace() {
            let ev = match tok {
                "space" => KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
                "enter" => KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                "esc" => KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                "backspace" => KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
                t if t.starts_with("ctrl-") => KeyEvent::new(
                    KeyCode::Char(t.chars().last().unwrap()),
                    KeyModifiers::CONTROL,
                ),
                t => {
                    let c = t.chars().next().unwrap();
                    KeyEvent::new(
                        KeyCode::Char(c),
                        if c.is_uppercase() {
                            KeyModifiers::SHIFT
                        } else {
                            KeyModifiers::NONE
                        },
                    )
                }
            };
            all.extend(update(m, Msg::Key(ev)));
        }
        all
    }

    pub fn type_text(m: &mut Model, text: &str) {
        for c in text.chars() {
            update(
                m,
                Msg::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)),
            );
        }
    }

    #[test]
    fn inbox_groups_and_cursor_skip_headers() {
        let mut m = sample_model();
        let rows = m.rows();
        assert!(rows[0].header && rows[0].title.starts_with("Agent needs me (2)"));
        assert_eq!(m.list.cursor, 1, "cursor starts on first selectable row");
        press(&mut m, "j j j");
        assert_eq!(
            m.cursor_target(),
            Some(Target::Pr(PrKey::new("github", "acme", "widgets", 42)))
        );
        press(&mut m, "j");
        assert_eq!(
            m.cursor_target(),
            Some(Target::Pr(PrKey::new("github", "acme", "widgets", 42))),
            "stops at end"
        );
        press(&mut m, "g g");
        assert_eq!(m.cursor_target(), Some(Target::Task("T1".into())));
        press(&mut m, "g e");
        assert!(matches!(m.cursor_target(), Some(Target::Pr(_))));
    }

    #[test]
    fn view_switching() {
        let mut m = sample_model();
        press(&mut m, "space b");
        assert_eq!(m.list.view, ListView::Board);
        let titles: Vec<_> = m
            .rows()
            .iter()
            .filter(|r| r.header)
            .map(|r| r.title.clone())
            .collect();
        assert_eq!(titles, vec!["Your turn (2)", "Agent working (1)"]);
        press(&mut m, "space t");
        assert_eq!(m.rows()[0].title, "orch (3)");
        assert!(m.rows()[1].indent == 1);
        press(&mut m, "space d");
        assert_eq!(m.rows().len(), 1);
        press(&mut m, "space i");
        assert_eq!(m.list.view, ListView::Inbox);
    }

    #[test]
    fn enter_opens_task_and_requests_transcript() {
        let mut m = sample_model();
        let fx = press(&mut m, "enter");
        assert!(matches!(&m.screen, Screen::Task(p) if p.id == "T1"));
        assert!(matches!(&fx[..], [Effect::LoadTranscript { task, after: 0 }] if task == "T1"));
        press(&mut m, "esc");
        assert!(matches!(m.screen, Screen::List));
    }

    #[test]
    fn y_x_decide_focused_permission() {
        let mut m = sample_model();
        let fx = press(&mut m, "y");
        assert!(
            matches!(&fx[..], [Effect::Decide { id, allow: true, remember: false }] if id == "P1")
        );
        assert!(m.permissions.is_empty(), "optimistic removal");
        let mut m = sample_model();
        press(&mut m, "enter");
        let fx = press(&mut m, "x");
        assert!(matches!(&fx[..], [Effect::Decide { allow: false, .. }]));
        let mut m = sample_model();
        let fx = press(&mut m, "Y");
        assert!(matches!(
            &fx[..],
            [Effect::Decide {
                allow: true,
                remember: true,
                ..
            }]
        ));
    }

    #[test]
    fn y_on_draft_opens_confirm_then_sends_rev() {
        let mut m = sample_model();
        press(&mut m, "space d");
        let fx = press(&mut m, "y");
        assert!(fx.is_empty());
        assert!(matches!(
            &m.overlay,
            Some(Overlay::Draft {
                mode: DraftMode::Approve,
                ..
            })
        ));
        let fx = press(&mut m, "y");
        assert!(matches!(&fx[..], [Effect::DraftApprove { id, rev: 2 }] if id == "D1"));
        assert!(m.overlay.is_none());
        // n backs out; x discards after a confirm.
        let mut m = sample_model();
        press(&mut m, "space d y n");
        assert!(matches!(
            &m.overlay,
            Some(Overlay::Draft {
                mode: DraftMode::View,
                ..
            })
        ));
        press(&mut m, "esc x");
        let fx = press(&mut m, "x");
        assert!(matches!(&fx[..], [Effect::DraftDiscard(id)] if id == "D1"));
    }

    #[test]
    fn done_conflict_asks_to_force() {
        let mut m = sample_model();
        let fx = press(&mut m, "D");
        assert!(matches!(&fx[..], [Effect::Done { force: false, .. }]));
        update(
            &mut m,
            Msg::DoneConflict {
                task: "T1".into(),
                message: "unpushed commits (2)".into(),
            },
        );
        assert!(matches!(m.overlay, Some(Overlay::Confirm { .. })));
        let fx = press(&mut m, "y");
        assert!(matches!(&fx[..], [Effect::Done { force: true, task }] if task == "T1"));
    }

    #[test]
    fn message_composer_roundtrip() {
        let mut m = sample_model();
        press(&mut m, "enter i");
        type_text(&mut m, "also handle q");
        press(&mut m, "esc");
        assert_eq!(m.composers.get("T1").unwrap(), "also handle q");
        press(&mut m, "i");
        let Some(Overlay::Input(st)) = &m.overlay else {
            panic!()
        };
        assert_eq!(st.buf, "also handle q", "draft restored");
        let fx = press(&mut m, "enter");
        assert!(
            matches!(&fx[..], [Effect::SendMessage { task, text }] if task == "T1" && text == "also handle q")
        );
        assert!(m.composers.is_empty());
    }

    #[test]
    fn q_quits_but_ctrl_c_does_not() {
        let mut m = sample_model();
        let fx = press(&mut m, "ctrl-c");
        assert!(!m.quit, "ctrl-c interrupts, never quits");
        assert!(matches!(&fx[..], [Effect::Interrupt(t)] if t == "T1"));
        let fx = press(&mut m, "q");
        assert!(m.quit && matches!(&fx[..], [Effect::Quit]));
        let mut m = sample_model();
        press(&mut m, "ctrl-q");
        assert!(m.quit);
    }

    #[test]
    fn q_is_text_inside_inputs() {
        let mut m = sample_model();
        press(&mut m, "/");
        type_text(&mut m, "q");
        assert!(!m.quit);
        assert_eq!(m.list.filter, "q");
    }

    #[test]
    fn filter_narrows_rows_and_esc_clears() {
        let mut m = sample_model();
        press(&mut m, "/");
        type_text(&mut m, "uploader");
        press(&mut m, "enter");
        assert!(m.rows().is_empty(), "inbox has no uploader task");
        press(&mut m, "space b");
        assert_eq!(
            m.rows().iter().filter(|r| !r.header).count(),
            1,
            "filter persists across views"
        );
        press(&mut m, "esc");
        assert!(m.list.filter.is_empty());
        assert!(m.rows().iter().filter(|r| !r.header).count() >= 3);
        // esc inside the filter input also clears it.
        press(&mut m, "/");
        type_text(&mut m, "zzz");
        press(&mut m, "esc");
        assert!(m.list.filter.is_empty() && m.overlay.is_none());
    }

    #[test]
    fn palette_commands_tasks_prs() {
        let mut m = sample_model();
        press(&mut m, "space space");
        assert!(matches!(m.overlay, Some(Overlay::Palette(_))));
        type_text(&mut m, ">board");
        let items = m.palette_items(PaletteMode::All, ">board");
        assert_eq!(items[0].action, PaletteAction::Command("view.board".into()));
        press(&mut m, "enter");
        assert_eq!(m.list.view, ListView::Board);
        // tasks by fuzzy title
        press(&mut m, "space space");
        type_text(&mut m, "retry");
        let Some(Overlay::Palette(st)) = &m.overlay else {
            panic!()
        };
        assert_eq!(
            m.palette_items(st.mode, &st.query)[0].action,
            PaletteAction::Task("T2".into())
        );
        press(&mut m, "enter");
        assert!(matches!(&m.screen, Screen::Task(p) if p.id == "T2"));
        // # prefix narrows to PRs
        press(&mut m, "esc space space");
        type_text(&mut m, "#widg");
        let Some(Overlay::Palette(st)) = &m.overlay else {
            panic!()
        };
        let items = m.palette_items(st.mode, &st.query);
        assert!(
            items
                .iter()
                .all(|i| matches!(i.action, PaletteAction::Pr(_)))
                && items.len() == 1
        );
    }

    #[test]
    fn new_task_flow_repo_then_prompt() {
        let mut m = sample_model();
        press(&mut m, "n");
        let Some(Overlay::Palette(st)) = &m.overlay else {
            panic!()
        };
        assert_eq!(st.mode, PaletteMode::Repos);
        press(&mut m, "enter");
        assert!(matches!(
            &m.overlay,
            Some(Overlay::Input(InputState {
                kind: InputKind::NewTask { .. },
                ..
            }))
        ));
        type_text(&mut m, "do the thing");
        let fx = press(&mut m, "enter");
        assert!(
            matches!(&fx[..], [Effect::CreateTask { repo_id, prompt }] if repo_id == "R1" && prompt == "do the thing")
        );
    }

    #[test]
    fn web_and_helix_effects() {
        let mut m = sample_model();
        let fx = press(&mut m, "w");
        assert!(matches!(&fx[..], [Effect::OpenUrl(u)] if u == "http://127.0.0.1:7896/#/task/T1"));
        let fx = press(&mut m, "o");
        assert!(matches!(&fx[..], [Effect::OpenHelix(p)] if p == &PathBuf::from("/tmp/r/wt/00")));
    }

    #[test]
    fn snooze_menu_and_author_tags() {
        let mut m = sample_model();
        press(&mut m, "g e");
        let fx = press(&mut m, "m");
        assert!(
            matches!(&fx[..], [Effect::SetTags { login, tags }] if login == "alice" && tags.len() == 2)
        );
        let fx = press(&mut m, "*");
        assert!(
            matches!(&fx[..], [Effect::SetTags { tags, .. }] if tags.is_empty()),
            "watch toggled off"
        );
        press(&mut m, "s");
        assert!(matches!(m.overlay, Some(Overlay::Snooze(Target::Pr(_)))));
        let fx = press(&mut m, "2");
        assert!(matches!(
            &fx[..],
            [Effect::Snooze {
                choice: SnoozeChoice::FourHours,
                ..
            }]
        ));
    }

    #[test]
    fn server_events_update_state() {
        let mut m = sample_model();
        update(
            &mut m,
            Msg::Server(Event::PermissionResolved {
                permission_id: "P1".into(),
                task_id: "T1".into(),
                decision: Decision::Allow,
            }),
        );
        assert!(m.permissions.is_empty());
        update(&mut m, Msg::Server(Event::InboxChanged));
        let fx = update(&mut m, Msg::Tick);
        assert!(matches!(&fx[..], [Effect::RefreshInbox]));
        let fx = update(
            &mut m,
            Msg::Server(Event::Hello {
                version: "x".into(),
            }),
        );
        assert!(matches!(&fx[..], [Effect::Refresh { .. }]));
        assert_eq!(m.conn, Conn::Live);
        update(
            &mut m,
            Msg::Server(Event::TaskRemoved {
                task_id: "T2".into(),
            }),
        );
        assert!(m.task("T2").is_none());
    }

    #[test]
    fn transcript_merge_replaces_by_seq() {
        let mk = |seq, text: &str| TranscriptEntry {
            seq,
            task_id: "T1".into(),
            session_id: None,
            ts: orch_core::now(),
            kind: TranscriptKind::AssistantText {
                message_id: "m".into(),
                text: text.into(),
                partial: true,
            },
        };
        let mut l = vec![];
        merge_entries(&mut l, vec![mk(2, "b"), mk(1, "a")]);
        merge_entries(&mut l, vec![mk(2, "bb"), mk(3, "c")]);
        assert_eq!(l.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert!(matches!(&l[1].kind, TranscriptKind::AssistantText { text, .. } if text == "bb"));
    }

    #[test]
    fn diff_tab_navigation() {
        let mut m = sample_model();
        press(&mut m, "enter");
        let fx = press(&mut m, "2");
        assert!(matches!(
            &fx[..],
            [Effect::LoadDiff {
                mode: DiffMode::Whole,
                ..
            }]
        ));
        let data = crate::diff::tests::sample();
        update(
            &mut m,
            Msg::Diff {
                task: "T1".into(),
                mode: DiffMode::Whole,
                result: Ok(data),
            },
        );
        press(&mut m, "] f");
        let p = m.task_pane().unwrap();
        let DiffState::Ready { render, .. } = &p.diff.state else {
            panic!()
        };
        assert_eq!(p.diff.scroll, render.file_offsets[1]);
        let fx = press(&mut m, "o");
        assert!(
            matches!(&fx[..], [Effect::OpenHelix(p)] if p == &PathBuf::from("/tmp/r/wt/00/new.txt")),
            "{fx:?}"
        );
        press(&mut m, "[ f");
        assert_eq!(m.task_pane().unwrap().diff.scroll, 0);
        let fx = press(&mut m, "] t");
        assert!(matches!(
            &fx[..],
            [Effect::LoadDiff {
                mode: DiffMode::Turn(1),
                ..
            }]
        ));
    }

    #[test]
    fn pending_sequence_flushes_exact_on_timeout() {
        let mut m = sample_model();
        m.matcher = crate::keymap::SequenceMatcher::new(vec![
            crate::keymap::Binding {
                keys: "g".into(),
                command: "nav.bottom".into(),
                scope: None,
            },
            crate::keymap::Binding {
                keys: "g g".into(),
                command: "nav.top".into(),
                scope: None,
            },
        ]);
        press(&mut m, "g");
        for _ in 0..10 {
            update(&mut m, Msg::Tick);
        }
        assert!(matches!(m.cursor_target(), Some(Target::Pr(_))));
    }
}
