//! The state reducer: `update(model, msg) -> effects`. Pure apart from reading the clock on ticks.

use crate::commands;
use crate::diff::{self, DiffData, DiffRender};
use crate::keymap::{normalize_key, MatchResult};
use crate::model::*;
use crate::review::{self, LineAnchor, Stop};
use orochi_core::event::TaskView;
use orochi_core::*;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use std::path::PathBuf;

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub tasks: Vec<TaskView>,
    pub repos: Vec<Repo>,
    pub slots: Vec<Slot>,
    pub inbox: Vec<InboxItem>,
    pub prs: Vec<PrView>,
    pub permissions: Vec<PendingPermission>,
    /// `GET /api/forge/status` (best effort: empty when it fails).
    pub forges: Vec<ForgeStatus>,
}

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum Msg {
    Key(KeyEvent),
    Mouse(MouseEvent),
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
        /// The turn a freeze pinned this fetch to ([`crate::model::DiffPane::pin`]).
        pin: Option<u32>,
        result: Result<DiffData, String>,
    },
    DiffRendered {
        task: String,
        mode: DiffMode,
        render: DiffRender,
    },
    Notice(String),
    /// Queued messages the interrupt took back: append them to the task's message input.
    Restored {
        task: String,
        texts: Vec<String>,
    },
    Options(serde_json::Value),
    /// `GET /api/usage`.
    Usage(serde_json::Value),
    CodexAuth(orochi_core::codex_auth::CodexAuthStatus),
    Failure(String),
    /// The daemon rejected our session token (HTTP 401). `term::run` may exit to reconnect;
    /// otherwise the accompanying `Failure` / `Conn::Down` shows the error.
    Unauthorized,
    /// A rename was refused: put the old title back (unless the title has moved on since).
    RenameFailed {
        task: String,
        attempted: String,
        prev: String,
        message: String,
    },
    /// Dry-run summary of deleting a task: opens the confirm overlay.
    DeletePreview(Box<orochi_core::TaskDeleteSummary>),
    /// Archiving needs `force` (unsaved work); `branch` and `follow_ups` are the answers given
    /// so far.
    ArchiveConflict {
        task: String,
        message: String,
        branch: Option<String>,
        follow_ups: bool,
    },
    /// Archiving would leave an unmerged branch (`409 branch_unmerged`): delete or keep it?
    ArchiveBranchUnmerged {
        task: String,
        message: String,
        force: bool,
        follow_ups: bool,
    },
    /// The task's report has follow-ups still open (`409 open_follow_ups`): archive anyway?
    ArchiveFollowUps {
        task: String,
        message: String,
        force: bool,
        branch: Option<String>,
    },
    TaskCreated(Box<TaskView>),
    /// A task's full comment list (replaces what we hold).
    Comments {
        task: String,
        list: Vec<Comment>,
    },
    /// The overall note went out with a send; forget it.
    NoteSent(String),
    Rules {
        rules: Vec<RuleView>,
        status: Option<RulesStatus>,
        firings: Option<Vec<RuleFiring>>,
    },
    RuleUpdated(RuleView),
}

#[derive(Debug, Clone)]
pub enum Effect {
    Refresh {
        include_done: bool,
        archived: bool,
    },
    RefreshInbox,
    LoadTranscript {
        task: String,
        after: u64,
    },
    LoadDiff {
        task: String,
        mode: DiffMode,
        /// Fetch turn `pin`'s snapshot in place of `live` (a frozen view).
        pin: Option<u32>,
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
    },
    /// Answer an `AskUserQuestion` prompt (answers keyed by question text).
    Answer {
        id: String,
        answers: serde_json::Map<String, serde_json::Value>,
    },
    SendMessage {
        task: String,
        text: String,
        /// Alt-enter while the agent runs: write to it right away instead of holding the message.
        steer: bool,
    },
    Interrupt(String),
    /// Move the turn's foreground commands / subagents to the background (Ctrl+B in claude).
    Background(String),
    /// Go back to before user message `seq` (`POST /api/tasks/:id/rewind`).
    Rewind {
        task: String,
        seq: u64,
        restore: orochi_core::RewindRestore,
    },
    /// A new task from before user message `seq`, or from now (`POST /api/tasks/:id/fork`).
    Fork {
        task: String,
        seq: Option<u64>,
    },
    /// Run a `!` command in the task's worktree (`POST /api/tasks/:id/shell`).
    RunShell {
        task: String,
        command: String,
    },
    /// Stop a running `!` command.
    KillShell {
        task: String,
        run_id: String,
    },
    /// "Steer now" for messages the daemon is holding (`POST .../messages/:seq/steer`), in order.
    SteerQueued {
        task: String,
        seqs: Vec<u64>,
    },
    /// Finish (stop the agent, free the worktree) and archive; `force` discards unsaved work.
    /// `branch`: `delete` / `keep` for an unmerged branch (`None` = the daemon asks).
    /// `follow_ups`: archive even with open follow-ups (`false` = the daemon asks).
    Archive {
        task: String,
        force: bool,
        branch: Option<String>,
        follow_ups: bool,
    },
    Unarchive(String),
    /// Dry-run delete: fetch the summary for the confirm overlay.
    DeletePreview(String),
    Delete(String),
    CreateTask {
        repo_id: String,
        prompt: String,
    },
    Snooze {
        target: Target,
        choice: SnoozeChoice,
    },
    /// `POST .../review-request/remove`: `team: None` declines for me.
    RemoveReviewRequest {
        key: PrKey,
        team: Option<String>,
    },
    /// `PATCH /api/tasks/:id` with a new title. `prev` is restored if the daemon refuses.
    Rename {
        task: String,
        title: String,
        prev: String,
    },
    /// Fetch `GET /api/options` once.
    LoadOptions,
    /// Fetch `GET /api/usage` (the plan-limit windows) once.
    LoadUsage,
    LoadCodexAuth,
    /// Write an OSC 9 desktop notification to the terminal.
    DesktopNotify {
        title: String,
        body: String,
    },
    /// Persist the `notify.desktop` toggle.
    SaveDesktopNotify(bool),
    /// `PATCH /api/tasks/:id` with one setting (`None` clears it back to the default).
    SetSetting {
        task: String,
        field: crate::settings::SettingField,
        value: Option<String>,
    },
    SetTags {
        login: String,
        tags: Vec<PersonTag>,
    },
    PrTask {
        key: PrKey,
        kind: &'static str,
        /// Start with no first message (`space w`).
        blank: bool,
    },
    PrSeen(PrKey),
    PollForge,
    Discover,
    /// `POST /api/repos` with a remote URL.
    AddRepo(String),
    LoadComments {
        task: String,
    },
    CreateComment {
        task: String,
        anchor: CommentAnchor,
        quote: Vec<String>,
        body: String,
        reply_to: Option<String>,
    },
    UpdateComment {
        task: String,
        id: String,
        body: Option<String>,
        status: Option<CommentStatus>,
    },
    DeleteComment {
        task: String,
        id: String,
    },
    /// `ids: None` = every pending comment.
    SendComments {
        task: String,
        ids: Option<Vec<String>>,
        note: String,
    },
    LoadRules,
    ReloadRules,
    ReloadConfig,
    ToggleRule {
        name: String,
        enabled: bool,
    },
    MarkSeen(String),
    OpenHelix(PathBuf),
    OpenUrl(String),
    Quit,
    /// End the TUI so the CLI re-runs it against another profile (`profile.open:<name>`).
    SwitchProfile(String),
}

pub fn update(m: &mut Model, msg: Msg) -> Vec<Effect> {
    let mut fx = vec![];
    match msg {
        Msg::Key(k) => key(m, k, &mut fx),
        Msg::Mouse(ev) => mouse(m, ev, &mut fx),
        Msg::Tick => tick(m, &mut fx),
        Msg::Resize(w, h) => {
            m.size = (w, h);
            relayout(m);
        }
        Msg::Server(ev) => {
            server_event(m, ev, &mut fx);
            let still: Vec<String> = m
                .interrupt_sent
                .iter()
                .filter(|t| {
                    m.task(t).and_then(|t| t.agent_state) == Some(orochi_core::AgentState::Running)
                })
                .cloned()
                .collect();
            m.interrupt_sent.retain(|t| still.contains(t));
        }
        Msg::Restored { task, texts } => restore_texts(m, &task, &texts),
        Msg::Conn(c) => m.conn = c,
        Msg::Snapshot(s) => {
            apply_snapshot(m, *s);
            if m.options.is_none() {
                fx.push(Effect::LoadOptions);
            }
            if !std::mem::replace(&mut m.usage_requested, true) {
                fx.push(Effect::LoadUsage);
            }
            if !std::mem::replace(&mut m.codex_auth_requested, true) {
                fx.push(Effect::LoadCodexAuth);
            }
        }
        Msg::Options(v) => m.options = Some(v),
        Msg::CodexAuth(s) => m.codex_signed_out = codex_signed_out(&s),
        Msg::Usage(v) => {
            // A `plan_limits` event that arrived first is newer than this read: keep it.
            let mut put = |vendor, l: Option<&serde_json::Value>| {
                if let Some(l) = l.and_then(|l| serde_json::from_value(l.clone()).ok()) {
                    m.limits.entry(vendor).or_insert(l);
                }
            };
            put(orochi_core::Vendor::Anthropic, v.get("limits"));
            put(
                orochi_core::Vendor::OpenAi,
                v.pointer("/vendor_limits/open_ai"),
            );
        }
        Msg::InboxLoaded(items) => {
            m.inbox = items;
            m.clamp_cursor();
        }
        Msg::Transcript { task, entries } => {
            let list = m.transcripts.entry(task).or_default();
            merge_entries(list, entries);
        }
        Msg::Diff {
            task,
            mode,
            pin,
            result,
        } => {
            let tc = m.tasks.get(&task).map_or(0, |t| t.turn_count);
            let (width, delta) = (m.detail_width(), m.opts.delta);
            let comments = m.comments.get(&task).map(Vec::as_slice).unwrap_or(&[]);
            if let Screen::Task(p) = &mut m.screen {
                if p.id == task && p.diff.mode == mode && p.diff.pin() == pin {
                    match result {
                        Ok(data) => {
                            let render = make_render(&data, comments, tc, width);
                            if delta {
                                fx.push(Effect::RenderDelta {
                                    task,
                                    mode,
                                    data: data.clone(),
                                    width: width.saturating_sub(2),
                                });
                            }
                            p.diff.delta = None;
                            p.diff.pending = false;
                            p.diff.state = DiffState::Ready { data, render };
                            validate_cursor(&mut p.diff);
                            apply_jump(m);
                        }
                        Err(e) => p.diff.state = DiffState::Error(e),
                    }
                }
            }
        }
        Msg::DiffRendered { task, mode, render } => {
            if let Screen::Task(p) = &mut m.screen {
                if p.id == task
                    && p.diff.mode == mode
                    && matches!(p.diff.state, DiffState::Ready { .. })
                {
                    p.diff.delta = Some(render);
                }
            }
        }
        Msg::Notice(t) => m.set_toast(t, false),
        Msg::Failure(t) => m.set_toast(t, true),
        Msg::Unauthorized => {}
        Msg::RenameFailed {
            task,
            attempted,
            prev,
            message,
        } => {
            if let Some(t) = m.tasks.get_mut(&task) {
                if t.task.title == attempted {
                    t.task.title = prev;
                }
            }
            m.set_toast(format!("could not rename: {message}"), true);
        }
        Msg::DeletePreview(s) => {
            m.overlay = Some(Overlay::Confirm {
                title: format!("Delete \"{}\" permanently?", s.title),
                lines: delete_lines(&s),
                action: ConfirmAction::DeleteTask(s.task_id.0.clone()),
            });
        }
        Msg::ArchiveConflict {
            task,
            message,
            branch,
            follow_ups,
        } => {
            m.overlay = Some(Overlay::Confirm {
                title: "Force archive?".into(),
                lines: vec![
                    message,
                    String::new(),
                    "Forcing discards uncommitted changes and unpushed commits.".into(),
                ],
                action: ConfirmAction::ForceArchive(task, branch, follow_ups),
            });
        }
        Msg::ArchiveFollowUps {
            task,
            message,
            force,
            branch,
        } => {
            m.overlay = Some(Overlay::Confirm {
                title: "Archive with open follow-ups?".into(),
                lines: vec![
                    message,
                    String::new(),
                    "They stay open in the archived task's report.".into(),
                ],
                action: ConfirmAction::ArchiveFollowUps {
                    task,
                    force,
                    branch,
                },
            });
        }
        Msg::ArchiveBranchUnmerged {
            task,
            message,
            force,
            follow_ups,
        } => {
            m.overlay = Some(Overlay::Confirm {
                title: "Branch not merged".into(),
                lines: vec![
                    message,
                    String::new(),
                    "Either way the task is archived. Unarchiving restores a deleted branch \
                     from the task's latest snapshot."
                        .into(),
                ],
                action: ConfirmAction::ArchiveBranch {
                    task,
                    force,
                    follow_ups,
                },
            });
        }
        Msg::Comments { task, list } => {
            m.comments.insert(task.clone(), list);
            relayout_if_open(m, &task);
        }
        Msg::NoteSent(task) => {
            m.comment_notes.remove(&task);
        }
        Msg::Rules {
            rules,
            status,
            firings,
        } => {
            m.rules = rules;
            if status.is_some() {
                m.rules_status = status;
            }
            if let Some(f) = firings {
                m.firings = f;
            }
            m.rules_loaded = true;
            m.clamp_cursor();
        }
        Msg::RuleUpdated(r) => match m.rules.iter_mut().find(|x| x.name == r.name) {
            Some(x) => *x = r,
            None => m.rules.push(r),
        },
        Msg::TaskCreated(t) => {
            let id = t.task.id.0.clone();
            m.tasks.insert(id.clone(), *t);
            m.set_toast("task created", false);
            open_task(m, &id, &mut fx);
        }
    }
    preview_fetch(m, &mut fx);
    fx
}

/// The list's preview pane shows the tail of the transcript of the task under the cursor: fetch
/// it once per task (live events keep it current afterwards).
fn preview_fetch(m: &mut Model, fx: &mut Vec<Effect>) {
    if !m.loaded || !matches!(m.screen, Screen::List) || m.geometry().detail.is_none() {
        return;
    }
    if let Some(Target::Task(id)) = m.cursor_target() {
        if !m.transcripts.contains_key(&id) && m.ui.preview_requested.insert(id.clone()) {
            fx.push(Effect::LoadTranscript { task: id, after: 0 });
        }
    }
}

// ---- server mirror ----

fn apply_snapshot(m: &mut Model, s: Snapshot) {
    m.tasks = s
        .tasks
        .into_iter()
        .map(|t| (t.task.id.0.clone(), t))
        .collect();
    m.repos = s.repos;
    m.forges = s.forges;
    m.slots = s.slots.into_iter().map(|s| (s.id.0.clone(), s)).collect();
    m.inbox = s.inbox;
    m.prs = s.prs;
    m.permissions = s.permissions;
    m.loaded = true;
    m.clamp_cursor();
}

/// Layout of a diff with this task's comments (line cursor stops, markers, cards).
pub fn make_render(
    data: &DiffData,
    comments: &[Comment],
    turn_count: u32,
    width: u16,
) -> DiffRender {
    let (view, _) = review::view_of(data, turn_count);
    // Comments on report items have no lines in any diff.
    let on_lines: Vec<Comment> = comments
        .iter()
        .filter(|c| c.report_item.is_none())
        .cloned()
        .collect();
    diff::render_review(data, &on_lines, &view, width as usize)
}

/// Drop a cursor / selection that no longer exists in the (new) layout.
fn validate_cursor(d: &mut DiffPane) {
    let DiffState::Ready { render, .. } = &d.state else {
        d.cursor = None;
        d.select = None;
        return;
    };
    let cursor_ok = d.cursor.as_ref().is_none_or(|c| render.row_of(c).is_some());
    let select_ok = d
        .select
        .as_ref()
        .is_none_or(|a| render.row_of(&Stop::Line(a.clone())).is_some());
    if !cursor_ok {
        d.cursor = None;
    }
    if !cursor_ok || !select_ok {
        d.select = None;
    }
}

/// Rebuild the open task's diff layout (comments, width or turn count changed).
fn relayout(m: &mut Model) {
    let width = m.detail_width();
    let Screen::Task(p) = &mut m.screen else {
        return;
    };
    let tc = m.tasks.get(&p.id).map_or(0, |t| t.turn_count);
    let comments = m.comments.get(&p.id).map(Vec::as_slice).unwrap_or(&[]);
    if let DiffState::Ready { data, render } = &mut p.diff.state {
        *render = make_render(data, comments, tc, width);
    }
    validate_cursor(&mut p.diff);
    apply_jump(m);
}

fn relayout_if_open(m: &mut Model, task: &str) {
    if matches!(&m.screen, Screen::Task(p) if p.id == task) {
        relayout(m);
    }
}

/// Land the cursor on a comment requested by the tray once the diff shows it.
fn apply_jump(m: &mut Model) {
    let h = body_height(m);
    let Screen::Task(p) = &mut m.screen else {
        return;
    };
    let Some(id) = p.diff.jump.clone() else {
        return;
    };
    let DiffState::Ready { render, .. } = &p.diff.state else {
        return;
    };
    let stop = Stop::Comment(id);
    let found = render.row_of(&stop).is_some();
    p.diff.jump = None;
    if found {
        p.diff.cursor = Some(stop);
        p.diff.select = None;
        reveal(p, h);
    } else {
        m.set_toast("that comment is not visible in this diff view", false);
    }
}

pub fn merge_entries(list: &mut Vec<TranscriptEntry>, new: Vec<TranscriptEntry>) {
    for e in new {
        match list.binary_search_by_key(&e.seq, |x| x.seq) {
            Ok(i) => list[i] = e,
            Err(i) => list.insert(i, e),
        }
    }
}

/// Lines of the delete confirm overlay: what goes, what stays (and why a branch stays).
pub fn delete_lines(s: &orochi_core::TaskDeleteSummary) -> Vec<String> {
    let mut out = vec![
        "This cannot be undone. Nothing is touched on the remote.".to_string(),
        String::new(),
        "Will be removed:".to_string(),
        format!(
            "  {} sessions, {} turns, {} transcript entries",
            s.sessions, s.turns, s.transcript_entries
        ),
        format!(
            "  {} comments, {} permission records, {} snapshot refs",
            s.comments, s.permissions, s.snapshot_refs
        ),
    ];
    let b = &s.branch;
    let name = b.name.as_deref().unwrap_or("-");
    let why = b
        .reason
        .as_deref()
        .map(|r| format!(" ({r})"))
        .unwrap_or_default();
    if b.action == orochi_core::BranchAction::Deleted {
        out.push(format!("  local branch {name}{why}"));
    }
    out.push(String::new());
    out.push("Stays:".to_string());
    if b.action == orochi_core::BranchAction::Kept {
        out.push(format!("  kept branch {name}{why}"));
    }
    out.push("  audit log entries (history)".to_string());
    out
}

fn server_event(m: &mut Model, ev: Event, fx: &mut Vec<Effect>) {
    match ev {
        // The withdrawn entries arrive as TranscriptAppended; the interrupting client got the texts
        // from the HTTP response.
        Event::MessagesWithdrawn { .. } => {}
        // Background job output is shown by the web client only.
        Event::BackgroundOutput { .. } => {}
        Event::Hello { version, .. } => {
            m.server_version = Some(version);
            m.conn = Conn::Live;
            fx.push(Effect::Refresh {
                include_done: false,
                archived: m.wants_archived(),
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
                fx.push(Effect::LoadComments { task: p.id.clone() });
            }
            if m.list.view == ListView::Rules && matches!(m.screen, Screen::List) {
                fx.push(Effect::LoadRules);
            }
        }
        Event::TaskUpdated { task } => {
            let id = task.task.id.0.clone();
            let turns_changed = m
                .tasks
                .get(&id)
                .is_some_and(|t| t.turn_count != task.turn_count);
            m.tasks.insert(id.clone(), task);
            m.clamp_cursor();
            if turns_changed {
                relayout_if_open(m, &id);
            }
        }
        Event::TaskRemoved { task_id } => {
            m.tasks.remove(task_id.as_str());
            if matches!(&m.screen, Screen::Task(p) if p.id == task_id.as_str()) {
                m.screen = Screen::List;
            }
            m.clamp_cursor();
        }
        Event::TranscriptAppended { entry } => {
            let id = entry.task_id.0.clone();
            let open = matches!(&m.screen, Screen::Task(p) if p.id == id);
            if open || m.transcripts.contains_key(&id) {
                merge_entries(m.transcripts.entry(id).or_default(), vec![entry]);
            }
        }
        Event::ShellOutput {
            task_id,
            seq,
            offset,
            data,
            output_bytes,
            ..
        } => {
            if let Some(e) = m
                .transcripts
                .get_mut(task_id.as_str())
                .and_then(|l| l.iter_mut().rev().find(|e| e.seq == seq))
            {
                if let TranscriptKind::ShellRun(run) = &mut e.kind {
                    run.apply_chunk(
                        offset,
                        &data,
                        output_bytes,
                        orochi_core::shell::DEFAULT_OUTPUT_LIMIT,
                    );
                }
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
            // A line comment being written freezes the diff too, so its lines can't move.
            let composing = matches!(
                &m.overlay,
                Some(Overlay::Input(InputState {
                    kind: InputKind::Comment { .. },
                    ..
                }))
            );
            if let Screen::Task(p) = &mut m.screen {
                if p.id == task_id.as_str()
                    && p.tab == Tab::Diff
                    && !matches!(p.diff.mode, DiffMode::Turn(_))
                {
                    if p.diff.frozen || composing {
                        p.diff.pending = true;
                    } else {
                        fx.push(Effect::LoadDiff {
                            task: p.id.clone(),
                            mode: p.diff.mode,
                            pin: p.diff.pin(),
                        });
                    }
                }
            }
        }
        Event::InboxChanged => m.inbox_dirty = true,
        Event::RepoUpdated { repo } => match m.repos.iter_mut().find(|r| r.id == repo.id) {
            Some(r) => *r = repo,
            None => m.repos.push(repo),
        },
        Event::RepoCloneProgress { repo_id, clone } => {
            if let Some(r) = m.repos.iter_mut().find(|r| r.id == repo_id) {
                r.clone = Some(clone);
            }
        }
        Event::RepoRemoved { repo_id } => m.repos.retain(|r| r.id != repo_id),
        // The task report is a web client view for now (docs/report.md).
        Event::ReportItem { .. } => {}
        Event::PrUpdated { pr } => {
            let k = pr_key(&pr);
            match m.prs.iter_mut().find(|p| pr_key(p) == k) {
                Some(p) => *p = pr,
                None => m.prs.push(pr),
            }
        }
        Event::CommentCreated { comment } | Event::CommentUpdated { comment } => {
            let task = comment.task_id.0.clone();
            review::upsert(m.comments.entry(task.clone()).or_default(), comment);
            relayout_if_open(m, &task);
        }
        Event::CommentDeleted {
            task_id,
            comment_id,
        } => {
            if let Some(l) = m.comments.get_mut(task_id.as_str()) {
                l.retain(|c| c.id != comment_id);
            }
            relayout_if_open(m, task_id.as_str());
        }
        Event::CommentsSent {
            task_id, comments, ..
        } => {
            let list = m.comments.entry(task_id.0.clone()).or_default();
            for c in comments {
                review::upsert(list, c);
            }
            relayout_if_open(m, task_id.as_str());
        }
        Event::RuleFired { firing } => {
            m.firings.retain(|f| f.id != firing.id);
            m.firings.insert(0, firing);
            m.firings.truncate(100);
            if m.list.view == ListView::Rules && matches!(m.screen, Screen::List) {
                fx.push(Effect::LoadRules);
            }
        }
        Event::ForgeStatus { status } => match m.forges.iter_mut().find(|f| f.id == status.id) {
            Some(f) => *f = status,
            None => m.forges.push(status),
        },
        Event::ForgeRemoved { forge } => {
            m.forges.retain(|f| f.id != forge);
            m.prs.retain(|p| p.pr.forge != forge);
        }
        Event::Notification { title, body, .. } => {
            if m.opts.desktop_notify {
                fx.push(Effect::DesktopNotify { title, body });
            }
        }
        Event::SessionStateChanged { .. }
        | Event::TurnSnapshotted { .. }
        | Event::DrainStatus { .. }
        | Event::ClaudeAuth { .. }
        | Event::BazelPool { .. }
        | Event::Builds { .. }
        | Event::KeyStatus { .. } => {}
        Event::CodexAuth { status } => m.codex_signed_out = codex_signed_out(&status),
        Event::PlanLimits { limits, vendor } => {
            m.limits.insert(vendor, limits.clone());
        }
    }
}

fn tick(m: &mut Model, fx: &mut Vec<Effect>) {
    m.now = orochi_core::now();
    m.ui.frame = m.ui.frame.wrapping_add(1);
    if let Some(t) = &mut m.toast {
        t.ttl = t.ttl.saturating_sub(1);
        if t.ttl == 0 {
            m.toast = None;
        }
    }
    if !m.matcher.pending().is_empty() {
        let scopes = m.scopes();
        // Only a prefix that is itself a binding times out (and fires); any other waits for the
        // next key while the which-key popup shows, until esc.
        if m.matcher.pending_is_exact(&scopes) {
            m.pending_ticks += 1;
            if m.pending_ticks >= 10 {
                m.pending_ticks = 0;
                if let Some(cmd) = m.matcher.flush(&scopes) {
                    run_command(m, &cmd, fx);
                }
            }
        } else {
            m.pending_ticks = 0;
        }
    }
    if m.inbox_dirty {
        m.inbox_dirty = false;
        fx.push(Effect::RefreshInbox);
    }
}

// ---- mouse ----

fn set_view_and_load(m: &mut Model, v: ListView, fx: &mut Vec<Effect>) {
    set_view(m, v);
    if v == ListView::Rules {
        fx.push(Effect::LoadRules);
    }
}

fn mouse(m: &mut Model, ev: MouseEvent, fx: &mut Vec<Effect>) {
    use crate::layout::{contains, heights, row_at};
    let (x, y) = (ev.column, ev.row);
    if let Some(Overlay::Help { scroll }) = &mut m.overlay {
        match ev.kind {
            MouseEventKind::ScrollDown => *scroll += 3,
            MouseEventKind::ScrollUp => *scroll = scroll.saturating_sub(3),
            _ => {}
        }
        return;
    }
    if m.overlay.is_some() {
        return;
    }
    let g = m.geometry();
    let in_list = g.list.is_some_and(|r| contains(r, x, y));
    let in_detail = g.detail.is_some_and(|r| contains(r, x, y));
    match ev.kind {
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
            let dir: isize = if ev.kind == MouseEventKind::ScrollDown {
                1
            } else {
                -1
            };
            if in_list {
                m.move_cursor(dir);
            } else if in_detail && matches!(m.screen, Screen::Task(_)) {
                nav(m, dir * 3, None);
            }
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if y == g.top.y {
                let hit = crate::ui::tabs_in_bar(m)
                    .into_iter()
                    .find(|(_, x0, x1, _)| x >= *x0 && x < *x1);
                if let Some((v, ..)) = hit {
                    set_view_and_load(m, v, fx);
                }
            } else if in_list {
                let Some(list) = g.list else { return };
                let rows = m.rows();
                let h = heights(&rows);
                if let Some(i) = row_at(&h, m.ui.list_top.get(), (y - list.y) as usize) {
                    if !rows[i].header {
                        m.list.cursor = i;
                        open_cursor(m, fx);
                    }
                }
            } else if in_detail {
                let Some(d) = g.detail else { return };
                let hit = match &m.screen {
                    Screen::Task(p) if y == d.y + 2 => crate::ui::task_tab_ranges(p)
                        .into_iter()
                        .find(|(_, x0, x1)| x >= d.x + *x0 && x < d.x + *x1)
                        .map(|(tab, ..)| tab),
                    _ => None,
                };
                match hit {
                    Some(Tab::Transcript) => run_command(m, "tab.transcript", fx),
                    Some(Tab::Diff) => run_command(m, "tab.diff", fx),
                    None => {}
                }
            }
        }
        _ => {}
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
    // Esc cancels a pending multi-key sequence and does nothing else.
    if tok == "esc" && !m.matcher.pending().is_empty() {
        m.matcher.reset();
        return;
    }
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
    // Keep the list's cursor on the task being read (it stays visible beside it).
    let target = Some(Target::Task(id.to_string()));
    if m.cursor_target() != target {
        if let Some(i) = m.rows().iter().position(|r| r.target == target) {
            m.list.cursor = i;
        }
    }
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
    fx.push(Effect::LoadComments { task: id.into() });
}

/// `g i` / `g t` / `g p`: go to the view, reopening the list if it was hidden.
fn show_list_view(m: &mut Model, v: ListView) {
    set_view(m, v);
    if m.ui.list_hidden {
        m.ui.list_hidden = false;
        relayout(m);
    }
}

fn set_view(m: &mut Model, v: ListView) {
    m.list.view = v;
    m.screen = Screen::List;
    m.list.cursor = 0;
    m.clamp_cursor();
}

/// Lines the focused pane scrolls through: the list window, or the task body under its header.
fn body_height(m: &Model) -> usize {
    match m.screen {
        Screen::Task(_) => m.detail_body_height(),
        Screen::List => m.geometry().list.map_or(3, |r| r.height as usize).max(3),
    }
}

fn scroll_to(cur: usize, total: usize, h: usize, delta: isize) -> usize {
    let max = total.saturating_sub(h);
    (cur as isize + delta).clamp(0, max as isize) as usize
}

fn nav(m: &mut Model, delta: isize, to: Option<bool>) {
    let h = body_height(m);
    if matches!(&m.screen, Screen::Task(p) if p.tab == Tab::Diff && p.diff.cursor.is_some()) {
        cursor_step(m, delta, to);
        return;
    }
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
    let total_t = match m.task_pane() {
        Some(p) if p.tab == Tab::Transcript => {
            crate::ui::transcript_content(m, &id, p.expand_tools, m.detail_width()).len()
        }
        _ => 0,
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
            let total = p.diff.shown().map_or(0, |r| r.lines.len());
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
    let Some(render) = p.diff.shown() else {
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
    let no_markers = offs.is_empty();
    match target {
        Some(t) => p.diff.scroll = t,
        None if !forward => p.diff.scroll = 0,
        None => {
            if no_markers {
                m.set_toast("no hunk markers with an external diff renderer", false);
            }
            return;
        }
    }
    // In line mode the cursor follows the jump (a selection stays put until cancelled).
    if p.diff.select.is_none() && p.diff.cursor.is_some() {
        if let DiffState::Ready { render, .. } = &p.diff.state {
            let top = p.diff.scroll;
            if let Some((_, s)) = render
                .stops
                .iter()
                .find(|(r, s)| *r >= top && matches!(s, Stop::Line(_)))
            {
                p.diff.cursor = Some(s.clone());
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
    let DiffState::Ready { data, .. } = &p.diff.state else {
        return None;
    };
    match &p.diff.cursor {
        Some(Stop::Line(a)) => return Some(a.path.clone()),
        Some(Stop::Comment(id)) => {
            if let Some(c) = m.comments_of(&p.id).iter().find(|c| c.id.as_str() == id) {
                return Some(c.anchor.path.clone());
            }
        }
        None => {}
    }
    let idx = p
        .diff
        .shown()?
        .file_offsets
        .iter()
        .rposition(|o| *o <= p.diff.scroll)?;
    data.files.get(idx).map(|f| f.path.clone())
}

fn load_diff(m: &mut Model, fx: &mut Vec<Effect>) {
    if let Screen::Task(p) = &mut m.screen {
        p.diff.state = DiffState::Loading;
        p.diff.pending = false;
        p.diff.scroll = 0;
        p.diff.delta = None;
        p.diff.cursor = None;
        p.diff.select = None;
        fx.push(Effect::LoadDiff {
            task: p.id.clone(),
            mode: p.diff.mode,
            pin: p.diff.pin(),
        });
    }
}

/// `f`: freeze / unfreeze live updates. Freezing pins the view to the latest turn's snapshot (or, before the first
/// one, holds the live diff on screen). Unfreezing (or pressing `f` on a diff with held-back changes) loads the latest.
fn diff_freeze(m: &mut Model, fx: &mut Vec<Effect>) {
    let turns = m
        .task_pane()
        .and_then(|p| m.tasks.get(&p.id))
        .map_or(0, |t| t.turn_count);
    let Screen::Task(p) = &mut m.screen else {
        return;
    };
    if !p.diff.is_live() {
        m.set_toast("only live diff views can be frozen", false);
        return;
    }
    let refresh = if p.diff.frozen {
        let pinned = p.diff.pin().is_some();
        p.diff.frozen = false;
        p.diff.frozen_at = None;
        p.diff.pending || pinned
    } else if p.diff.pending {
        true
    } else {
        p.diff.frozen = true;
        p.diff.frozen_at = (turns > 0).then_some(turns);
        p.diff.pin().is_some()
    };
    if refresh {
        p.diff.pending = false;
        fx.push(Effect::LoadDiff {
            task: p.id.clone(),
            mode: p.diff.mode,
            pin: p.diff.pin(),
        });
    }
}

/// `F`: leave a freeze for everything since the turn it was pinned to (what the agent did while you read).
fn diff_since_frozen(m: &mut Model, fx: &mut Vec<Effect>) {
    let Some(n) = m.task_pane().and_then(|p| p.diff.pin()) else {
        m.set_toast("not frozen at a turn", false);
        return;
    };
    if let Screen::Task(p) = &mut m.screen {
        p.diff.frozen = false;
        p.diff.frozen_at = None;
    }
    set_diff_mode(m, DiffMode::Since(n), fx);
}

fn set_diff_mode(m: &mut Model, mode: DiffMode, fx: &mut Vec<Effect>) {
    if let Screen::Task(p) = &mut m.screen {
        p.tab = Tab::Diff;
        p.diff.mode = mode;
    }
    load_diff(m, fx);
}

// ---- line mode (cursor, selection, comment editors) ----

/// Keep the cursor row on screen.
fn reveal(p: &mut TaskPane, h: usize) {
    let Some(cur) = p.diff.cursor.clone() else {
        return;
    };
    let DiffState::Ready { render, .. } = &p.diff.state else {
        return;
    };
    let Some(row) = render.row_of(&cur) else {
        return;
    };
    let total = render.lines.len();
    let max = total.saturating_sub(h);
    let top = p.diff.scroll;
    if row < top + 1 {
        p.diff.scroll = row.saturating_sub(1);
    } else if row + 2 > top + h {
        p.diff.scroll = (row + 2).saturating_sub(h);
    }
    p.diff.scroll = p.diff.scroll.min(max);
}

/// Start line mode at the first diff line in view. `None` if the diff has no lines.
fn ensure_cursor(m: &mut Model) -> Option<Stop> {
    let h = body_height(m);
    let Screen::Task(p) = &mut m.screen else {
        return None;
    };
    if let Some(c) = &p.diff.cursor {
        return Some(c.clone());
    }
    let was_delta = p.diff.shows_delta();
    // Map the scroll position of an external (delta) render onto the built-in layout by file.
    let file_idx = p
        .diff
        .shown()
        .and_then(|r| r.file_offsets.iter().rposition(|o| *o <= p.diff.scroll));
    let DiffState::Ready { render, .. } = &p.diff.state else {
        return None;
    };
    let top = if was_delta {
        file_idx
            .and_then(|i| render.file_offsets.get(i).copied())
            .unwrap_or(0)
    } else {
        p.diff.scroll
    };
    let stop = render
        .stops
        .iter()
        .find(|(r, s)| *r >= top && matches!(s, Stop::Line(_)))
        .or_else(|| {
            render
                .stops
                .iter()
                .find(|(_, s)| matches!(s, Stop::Line(_)))
        })
        .map(|(_, s)| s.clone())?;
    p.diff.scroll = top;
    p.diff.cursor = Some(stop.clone());
    reveal(p, h);
    Some(stop)
}

/// j/k/page/top/bottom in line mode. With a selection active only the head extends.
fn cursor_step(m: &mut Model, delta: isize, to: Option<bool>) {
    let h = body_height(m);
    let Screen::Task(p) = &mut m.screen else {
        return;
    };
    let DiffState::Ready { data, render } = &p.diff.state else {
        return;
    };
    let Some(cur) = p.diff.cursor.clone() else {
        return;
    };
    if let Some(anchor) = p.diff.select.clone() {
        let Stop::Line(mut head) = cur else {
            return;
        };
        let items = review::nav_items(data);
        let n = match to {
            Some(true) => isize::MAX / 2,
            Some(false) => isize::MIN / 2,
            None => delta,
        };
        for _ in 0..n.unsigned_abs().min(100_000) {
            let next = review::step_head(&items, &anchor, &head, n > 0);
            if next == head {
                break;
            }
            head = next;
        }
        p.diff.cursor = Some(Stop::Line(head));
    } else {
        let len = render.stops.len();
        if len == 0 {
            return;
        }
        let idx = render
            .stops
            .iter()
            .position(|(_, s)| *s == cur)
            .unwrap_or(0) as isize;
        let new = match to {
            Some(true) => len - 1,
            Some(false) => 0,
            None => (idx + delta).clamp(0, len as isize - 1) as usize,
        };
        p.diff.cursor = Some(render.stops[new].1.clone());
    }
    reveal(p, h);
}

fn comment_step(m: &mut Model, forward: bool) {
    let h = body_height(m);
    let Screen::Task(p) = &mut m.screen else {
        return;
    };
    let DiffState::Ready { render, .. } = &p.diff.state else {
        return;
    };
    let from = p.diff.cursor.as_ref().and_then(|c| render.row_of(c));
    let mut cards = render
        .stops
        .iter()
        .filter(|(_, s)| matches!(s, Stop::Comment(_)));
    let found = if forward {
        match from {
            Some(r) => cards.find(|(row, _)| *row > r),
            None => cards.find(|(row, _)| *row >= p.diff.scroll),
        }
    } else {
        let top = from.unwrap_or(p.diff.scroll);
        cards.rev().find(|(row, _)| *row < top)
    }
    .map(|(_, s)| s.clone());
    match found {
        Some(s) => {
            p.diff.cursor = Some(s);
            p.diff.select = None;
            reveal(p, h);
        }
        None => m.set_toast("no more comments in this view", false),
    }
}

/// The comment editor for the selection (or the cursor line).
fn comment_editor(m: &mut Model) -> Result<Overlay, &'static str> {
    ensure_cursor(m).ok_or("no lines to comment on")?;
    let Screen::Task(p) = &mut m.screen else {
        return Err("no task open");
    };
    let tc = m.tasks.get(&p.id).map_or(0, |t| t.turn_count);
    let DiffState::Ready { data, .. } = &p.diff.state else {
        return Err("diff not loaded");
    };
    let Some(Stop::Line(head)) = p.diff.cursor.clone() else {
        return Err("move onto a diff line first (R replies to a comment)");
    };
    let from = p.diff.select.clone().unwrap_or_else(|| head.clone());
    let items = review::nav_items(data);
    let r = review::range_of(&items, &from, &head)
        .ok_or("select contiguous lines in one file and side")?;
    let (view, turn) = review::view_of(data, tc);
    p.diff.select = None;
    p.diff.cursor = Some(Stop::Line(LineAnchor {
        path: r.path.clone(),
        side: r.side,
        line: r.end,
    }));
    Ok(Overlay::Input(InputState {
        kind: InputKind::Comment {
            task: p.id.clone(),
            anchor: CommentAnchor {
                snapshot: view.snapshot,
                turn,
                path: r.path,
                start_line: r.start,
                end_line: r.end,
                side: r.side,
            },
            quote: r.quote,
            reply_to: None,
        },
        buf: String::new(),
    }))
}

fn reply_editor(m: &Model, c: &Comment) -> Option<Overlay> {
    let p = m.task_pane()?;
    let tc = m.tasks.get(&p.id).map_or(0, |t| t.turn_count);
    let view = match &p.diff.state {
        DiffState::Ready { data, .. } => review::view_of(data, tc).0,
        _ => review::ViewSnapshot::default(),
    };
    let (s, e) =
        review::display_range(c, &view).unwrap_or((c.anchor.start_line, c.anchor.end_line));
    Some(Overlay::Input(InputState {
        kind: InputKind::Comment {
            task: p.id.clone(),
            anchor: CommentAnchor {
                start_line: s,
                end_line: e,
                ..c.anchor.clone()
            },
            quote: c.quote.clone(),
            reply_to: Some(c.id.0.clone()),
        },
        buf: String::new(),
    }))
}

/// Show a comment in the diff (from the tray): switch to the diff tab and, when the current view
/// cannot show it, to the turn it was made in.
fn jump_to_comment(m: &mut Model, c: &Comment, fx: &mut Vec<Effect>) {
    let Screen::Task(p) = &mut m.screen else {
        return;
    };
    p.tab = Tab::Diff;
    p.diff.jump = Some(c.id.0.clone());
    let live = matches!(p.diff.mode, DiffMode::Whole | DiffMode::Seen);
    let shows_turn = matches!((p.diff.mode, c.anchor.turn), (DiffMode::Turn(a), Some(b)) if a == b);
    let need_load = matches!(p.diff.state, DiffState::NotLoaded);
    if !live && !shows_turn {
        p.diff.mode = c.anchor.turn.map_or(DiffMode::Whole, DiffMode::Turn);
        load_diff(m, fx);
    } else if need_load {
        load_diff(m, fx);
    } else {
        apply_jump(m);
    }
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

/// Put interrupt-restored texts after what is in the task's message input (open input first, else the
/// saved draft), separated by a blank line.
fn restore_texts(m: &mut Model, task: &str, texts: &[String]) {
    let join = |cur: &str| -> String {
        std::iter::once(cur.trim_end())
            .chain(texts.iter().map(|t| t.trim_end()))
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    };
    if let Some(Overlay::Input(st)) = &mut m.overlay {
        if matches!(&st.kind, InputKind::Message(t) if t == task) {
            st.buf = join(&st.buf);
            return;
        }
    }
    let cur = m.composers.get(task).cloned().unwrap_or_default();
    m.composers.insert(task.to_string(), join(&cur));
}

/// The command of a `!` message (leading whitespace allowed; empty for a bare `!`), else `None`.
/// Same rule as the web client's `shellCommand`.
pub fn shell_command(text: &str) -> Option<&str> {
    text.trim_start().strip_prefix('!').map(str::trim)
}

/// orochi's own `/commands` in the message input (the whole message): the command id they run.
pub fn orochi_slash(text: &str) -> Option<&'static str> {
    match text.trim() {
        "/rewind" => Some("task.rewind"),
        "/fork" => Some("task.fork"),
        _ => None,
    }
}

/// The task's latest finished `!` run (for `shell.send_last`).
pub fn last_finished_run(m: &Model, task: &str) -> Option<orochi_core::ShellRun> {
    m.transcripts
        .get(task)?
        .iter()
        .rev()
        .find_map(|e| match &e.kind {
            TranscriptKind::ShellRun(r) if !r.status.is_running() => Some(r.clone()),
            _ => None,
        })
}

/// Ids of the task's running `!` commands.
pub fn running_runs(m: &Model, task: &str) -> Vec<String> {
    m.transcripts
        .get(task)
        .map(|v| {
            v.iter()
                .filter_map(|e| match &e.kind {
                    TranscriptKind::ShellRun(r) if r.status.is_running() => {
                        Some(r.run_id.0.clone())
                    }
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `block` after the draft `cur`, separated by a blank line.
fn append_block(cur: &str, block: &str) -> String {
    let cur = cur.trim_end();
    if cur.is_empty() {
        block.to_string()
    } else {
        format!("{cur}\n\n{block}")
    }
}

/// Sequence numbers of messages the daemon holds for the task (queued, not withdrawn), oldest first.
pub fn queued_seqs(m: &Model, task: &str) -> Vec<u64> {
    m.transcripts
        .get(task)
        .map(|v| {
            v.iter()
                .filter(|e| {
                    matches!(
                        &e.kind,
                        TranscriptKind::UserMessage {
                            queued: true,
                            withdrawn: false,
                            ..
                        }
                    )
                })
                .map(|e| e.seq)
                .collect()
        })
        .unwrap_or_default()
}

/// Send the interrupt. Queued messages the agent never saw come back (`Msg::Restored`), else a
/// last prompt it has not answered, which the daemon rewinds out of the conversation.
fn start_interrupt(m: &mut Model, task: String, fx: &mut Vec<Effect>) {
    m.interrupt_sent.insert(task.clone());
    fx.push(Effect::Interrupt(task));
    m.set_toast("interrupt sent", false);
}

pub fn run_command(m: &mut Model, id: &str, fx: &mut Vec<Effect>) {
    if !commands::enabled(m, id) {
        if matches!(id, "permission.allow" | "permission.deny") {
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
    if let Some(name) = id.strip_prefix(commands::PROFILE_OPEN) {
        m.overlay = None;
        fx.push(Effect::SwitchProfile(name.to_string()));
        return;
    }
    match id {
        "palette.open" => m.overlay = palette(PaletteMode::All),
        "palette.commands" | "cmdline.open" => m.overlay = palette(PaletteMode::Commands),
        "palette.tasks" => m.overlay = palette(PaletteMode::Tasks),
        "palette.repos" | "task.new" => m.overlay = palette(PaletteMode::Repos),
        "palette.prs" => m.overlay = palette(PaletteMode::Prs),
        "task.rewind" | "task.fork" => {
            if m.task_pane().is_some() {
                let mode = if id == "task.fork" {
                    PaletteMode::Fork
                } else {
                    PaletteMode::Rewind
                };
                m.overlay = palette(mode);
            }
        }
        "help.toggle" => m.overlay = Some(Overlay::Help { scroll: 0 }),
        "list.filter" => {
            m.overlay = Some(Overlay::Input(InputState {
                kind: InputKind::Filter,
                buf: m.list.filter.clone(),
            }));
        }
        "view.inbox" => show_list_view(m, ListView::Inbox),
        "view.tasks" => show_list_view(m, ListView::Tasks),
        "view.prs" => show_list_view(m, ListView::Prs),
        "view.repos" => set_view(m, ListView::Repos),
        "view.groupByRepo" => {
            m.list.group_by_repo = !m.list.group_by_repo;
            m.list.cursor = 0;
            m.clamp_cursor();
            m.set_toast(
                if m.list.group_by_repo {
                    "grouped by repo"
                } else {
                    "not grouped"
                },
                false,
            );
        }
        "focus.pane" => {
            // `right` on a PR opens its work session; anywhere else it opens the row.
            if let Some(Target::Pr(k)) = &focus {
                if let Some(t) = active_pr_task(m, k, orochi_core::TaskKind::Work) {
                    open_task(m, &t, fx);
                    return;
                }
            }
            open_cursor(m, fx);
        }
        "pr.openWork" => {
            if let Some(k) = m.pr_target() {
                match active_pr_task(m, &k, orochi_core::TaskKind::Work) {
                    Some(t) => open_task(m, &t, fx),
                    None => m.set_toast("no work session on this PR (space w starts one)", false),
                }
            }
        }
        "rules.open" => {
            set_view(m, ListView::Rules);
            fx.push(Effect::LoadRules);
        }
        "rules.reload" => fx.push(Effect::ReloadRules),
        "config.reload" => fx.push(Effect::ReloadConfig),
        "rules.toggle" => {
            if let Some(r) = m.focused_rule() {
                if r.error.is_some() {
                    m.set_toast("invalid rules cannot be enabled: fix rules.toml", true);
                } else {
                    fx.push(Effect::ToggleRule {
                        name: r.name.clone(),
                        enabled: !r.enabled,
                    });
                }
            }
        }
        "view.toggleList" => {
            m.ui.list_hidden = !m.ui.list_hidden;
            relayout(m);
        }
        "view.listNarrower" => {
            m.ui.list_adjust = (m.ui.list_adjust - 4).max(-40);
            relayout(m);
        }
        "view.listWider" => {
            m.ui.list_adjust = (m.ui.list_adjust + 4).min(60);
            relayout(m);
        }
        "notify.desktop" => {
            m.opts.desktop_notify = !m.opts.desktop_notify;
            m.set_toast(
                if m.opts.desktop_notify {
                    "desktop notifications on (OSC 9: iTerm2, Ghostty, WezTerm)"
                } else {
                    "desktop notifications off"
                },
                false,
            );
            fx.push(Effect::SaveDesktopNotify(m.opts.desktop_notify));
        }
        "view.showArchived" => {
            m.list.show_archived = !m.list.show_archived;
            m.set_toast(
                if m.list.show_archived {
                    "showing archived tasks"
                } else {
                    "hiding archived tasks"
                },
                false,
            );
            fx.push(Effect::Refresh {
                include_done: false,
                archived: m.wants_archived(),
            });
            m.clamp_cursor();
        }
        "task.archive" => {
            if let Some(t) = task_id {
                fx.push(Effect::Archive {
                    task: t,
                    force: false,
                    branch: None,
                    follow_ups: false,
                });
            }
        }
        "task.unarchive" => {
            if let Some(t) = task_id {
                fx.push(Effect::Unarchive(t));
            }
        }
        "task.archiveToggle" => {
            if let Some(t) = task_id {
                if m.task(&t).is_some_and(|v| v.task.archived_at.is_some()) {
                    fx.push(Effect::Unarchive(t));
                } else {
                    fx.push(Effect::Archive {
                        task: t,
                        force: false,
                        branch: None,
                        follow_ups: false,
                    });
                }
            }
        }
        "task.delete" => {
            if let Some(t) = task_id {
                if m.task(&t).is_some_and(|v| v.task.done_at.is_none()) {
                    m.set_toast(
                        "task is still active: archive it first (space A), then delete",
                        true,
                    );
                } else {
                    fx.push(Effect::DeletePreview(t));
                }
            }
        }
        "nav.down" => nav(m, 1, None),
        "nav.up" => nav(m, -1, None),
        "nav.pageDown" => nav(m, body_height(m) as isize / 2, None),
        "nav.pageUp" => nav(m, -(body_height(m) as isize / 2), None),
        "nav.top" => nav(m, 0, Some(false)),
        "nav.bottom" => nav(m, 0, Some(true)),
        "task.open" => open_cursor(m, fx),
        "inbox.toggle_group" => {
            if let Some(sec) = m.cursor_section() {
                m.toggle_section(sec);
            }
        }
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
        "permission.allow" | "permission.deny" => {
            // A question is answered in a form, not approved; `x` skips it.
            if let Some(p) = m
                .focused_permission()
                .filter(|p| crate::question::is_question_tool(&p.tool))
            {
                if id == "permission.deny" {
                    let pid = p.id.0.clone();
                    fx.push(Effect::Decide {
                        id: pid.clone(),
                        allow: false,
                    });
                    m.permissions.retain(|p| p.id.0 != pid);
                } else {
                    m.overlay = Some(Overlay::Question(crate::question::QuestionState::new(
                        p.id.0.clone(),
                        &p.input,
                    )));
                }
                return;
            }
            if let Some(p) = m.focused_permission() {
                let pid = p.id.0.clone();
                fx.push(Effect::Decide {
                    id: pid.clone(),
                    allow: id != "permission.deny",
                });
                m.permissions.retain(|p| p.id.0 != pid);
            }
        }
        "task.interrupt" => {
            if let Some(t) = task_id {
                start_interrupt(m, t, fx);
            }
        }
        "task.background" => {
            if let Some(t) = task_id {
                fx.push(Effect::Background(t));
            }
        }
        "message.steer_queued" => {
            if let Some(t) = task_id {
                let seqs = queued_seqs(m, &t);
                fx.push(Effect::SteerQueued { task: t, seqs });
            }
        }
        "task.rename" => {
            if let Some(t) = task_id {
                let buf = m.task(&t).map(|t| t.task.title.clone()).unwrap_or_default();
                m.overlay = Some(Overlay::Input(InputState {
                    kind: InputKind::Rename { task: t },
                    buf,
                }));
            }
        }
        "task.set_mode" | "task.set_model" | "task.set_effort" => {
            use crate::settings::{choices_for_task, current_index, own_value, SettingField};
            let field = match id {
                "task.set_mode" => SettingField::Mode,
                "task.set_model" => SettingField::Model,
                _ => SettingField::Effort,
            };
            match focus {
                Some(Target::Task(tid)) => match m.task(&tid) {
                    Some(t) if t.task.done_at.is_none() => {
                        let rows = choices_for_task(field, t, m.options.as_ref());
                        let sel = current_index(&rows, own_value(field, t));
                        m.overlay = Some(Overlay::Setting(SettingPicker {
                            field,
                            task: tid,
                            sel,
                            typing: None,
                        }));
                    }
                    _ => m.set_toast("task is done", true),
                },
                _ => m.set_toast("open or select a task first", true),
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
        "pr.decline_review" => {
            if let Some(p) = m.pr_for_review_removal().cloned() {
                if p.pr.review_requested {
                    m.overlay = Some(Overlay::Confirm {
                        title: "Decline this review?".into(),
                        lines: vec![
                            "You are removed from the requested reviewers on GitHub.".into(),
                            "The PR author can re-request you.".into(),
                        ],
                        action: ConfirmAction::DeclineReview(pr_key(&p)),
                    });
                } else {
                    m.set_toast("no review is requested of you personally", true);
                }
            }
        }
        "pr.remove_team_request" => {
            if let Some(p) = m.pr_for_review_removal().cloned() {
                let k = pr_key(&p);
                let note = "It disappears from your teammates' inboxes too.".to_string();
                match p.my_requested_teams.as_slice() {
                    [] => m.set_toast("none of your teams has a review requested here", true),
                    [t] => {
                        m.overlay = Some(Overlay::Confirm {
                            title: format!("Remove team/{t} from review?"),
                            lines: vec![note],
                            action: ConfirmAction::RemoveTeamRequest(k, t.clone()),
                        })
                    }
                    ts => {
                        let mut lines = vec![note];
                        lines.extend(
                            ts.iter()
                                .take(9)
                                .enumerate()
                                .map(|(i, t)| format!("{}  team/{t}", i + 1)),
                        );
                        m.overlay = Some(Overlay::Confirm {
                            title: "Remove which team from review?".into(),
                            lines,
                            action: ConfirmAction::PickTeamRequest(
                                k,
                                ts.iter().take(9).cloned().collect(),
                            ),
                        })
                    }
                }
            }
        }
        "forge.poll" => fx.push(Effect::PollForge),
        "repo.discover" | "repos.discover" => fx.push(Effect::Discover),
        "repo.add" | "repos.add" => {
            set_view(m, ListView::Repos);
            m.overlay = Some(Overlay::Input(InputState {
                kind: InputKind::AddRepo,
                buf: String::new(),
            }));
        }
        "pr.review" | "pr.work" | "pr.address" | "pr.workOn" => {
            if let Some(k) = m.pr_target() {
                let id = if id == "pr.address" { "pr.work" } else { id };
                pr_action(m, &k, id, fx);
            }
        }
        "pr.forge" => {
            if let Some(k) = m.pr_target() {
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
        "diff.freeze" => diff_freeze(m, fx),
        "diff.sinceFrozen" => diff_since_frozen(m, fx),
        "diff.markSeen" => {
            if let Some(t) = task_id {
                fx.push(Effect::MarkSeen(t));
            }
        }
        "diff.select" => {
            if ensure_cursor(m).is_none() {
                m.set_toast("no lines to select", false);
            } else if let Screen::Task(p) = &mut m.screen {
                match (&p.diff.select, &p.diff.cursor) {
                    (Some(_), _) => p.diff.select = None,
                    (None, Some(Stop::Line(a))) => p.diff.select = Some(a.clone()),
                    _ => m.set_toast("move onto a diff line to select", false),
                }
            }
        }
        "diff.cancel" => {
            if let Screen::Task(p) = &mut m.screen {
                if p.diff.select.is_some() {
                    p.diff.select = None;
                } else {
                    p.diff.cursor = None;
                }
            }
        }
        "diff.comment" => match comment_editor(m) {
            Ok(o) => m.overlay = Some(o),
            Err(e) => m.set_toast(e, false),
        },
        "comment.prev" => comment_step(m, false),
        "comment.next" => comment_step(m, true),
        "comment.send" => {
            if let (Some(t), Some(c)) = (&task_id, m.focused_comment()) {
                fx.push(Effect::SendComments {
                    task: t.clone(),
                    ids: Some(vec![c.id.0.clone()]),
                    note: String::new(),
                });
            }
        }
        "comment.edit" => {
            if let Some(c) = m.focused_comment() {
                m.overlay = Some(Overlay::Input(InputState {
                    kind: InputKind::CommentEdit {
                        task: c.task_id.0.clone(),
                        id: c.id.0.clone(),
                    },
                    buf: c.body.clone(),
                }));
            }
        }
        "comment.delete" => {
            if let Some(c) = m.focused_comment() {
                fx.push(Effect::DeleteComment {
                    task: c.task_id.0.clone(),
                    id: c.id.0.clone(),
                });
            }
        }
        "comment.resolve" => {
            if let Some(c) = m.focused_comment() {
                let status = if c.status == CommentStatus::Resolved {
                    CommentStatus::Sent
                } else {
                    CommentStatus::Resolved
                };
                fx.push(Effect::UpdateComment {
                    task: c.task_id.0.clone(),
                    id: c.id.0.clone(),
                    body: None,
                    status: Some(status),
                });
            }
        }
        "comment.reply" => {
            if let Some(o) = m.focused_comment().and_then(|c| reply_editor(m, c)) {
                m.overlay = Some(o);
            }
        }
        "comments.send" => {
            if let Some(t) = open_pane_task(m) {
                let note = m.comment_notes.get(&t).cloned().unwrap_or_default();
                fx.push(Effect::SendComments {
                    task: t,
                    ids: None,
                    note,
                });
            }
        }
        "comments.tray" => {
            m.overlay = Some(Overlay::Tray {
                sel: 0,
                preview: false,
            })
        }
        "comments.note" => {
            if let Some(t) = open_pane_task(m) {
                m.overlay = Some(Overlay::Input(InputState {
                    buf: m.comment_notes.get(&t).cloned().unwrap_or_default(),
                    kind: InputKind::CommentNote(t),
                }));
            }
        }
        "shell.send_last" => {
            if let Some(t) = task_id {
                if let Some(run) = last_finished_run(m, &t) {
                    let body = orochi_core::shell::send_text(&run);
                    let cur = match &m.overlay {
                        Some(Overlay::Input(st)) if matches!(&st.kind, InputKind::Message(x) if *x == t) => {
                            st.buf.clone()
                        }
                        _ => m.composers.get(&t).cloned().unwrap_or_default(),
                    };
                    m.overlay = Some(Overlay::Input(InputState {
                        kind: InputKind::Message(t),
                        buf: append_block(&cur, &body),
                    }));
                }
            }
        }
        "shell.stop" => {
            if let Some(t) = task_id {
                for run_id in running_runs(m, &t) {
                    fx.push(Effect::KillShell {
                        task: t.clone(),
                        run_id,
                    });
                }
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

fn open_pane_task(m: &Model) -> Option<String> {
    m.task_pane().map(|p| p.id.clone())
}

/// What `enter` (or a click) does on the list row under the cursor.
fn open_cursor(m: &mut Model, fx: &mut Vec<Effect>) {
    if let Some(sec) = m.cursor_section() {
        m.toggle_section(sec);
        return;
    }
    match m.cursor_target() {
        Some(Target::Task(t)) => open_task(m, &t, fx),
        Some(Target::Pr(k)) => {
            fx.push(Effect::PrSeen(k.clone()));
            m.overlay = Some(Overlay::Pr(k));
        }
        Some(Target::Rule(_)) => run_command(m, "rules.toggle", fx),
        Some(Target::Firing(i)) => {
            let task = m
                .firings
                .iter()
                .find(|f| f.id == i)
                .and_then(|f| f.task_id.clone())
                .filter(|t| m.tasks.contains_key(t.as_str()));
            match task {
                Some(t) => open_task(m, t.as_str(), fx),
                None => m.set_toast("that firing has no open task", false),
            }
        }
        None => {}
    }
}

/// The PR's unfinished, unarchived task of `kind` (newest first), to reopen instead of starting
/// another (mirrors the web client's `activePrTask`).
pub fn active_pr_task(m: &Model, k: &PrKey, kind: orochi_core::TaskKind) -> Option<String> {
    let p = m.pr(k)?;
    p.task_ids
        .iter()
        .filter_map(|id| m.tasks.get(id.as_str()))
        .filter(|t| t.task.kind == kind && t.task.done_at.is_none() && t.task.archived_at.is_none())
        .max_by_key(|t| t.task.created_at)
        .map(|t| t.task.id.as_str().to_string())
}

/// The PR's unfinished, unarchived task of any kind (newest first): what `space w` reopens.
pub fn any_active_pr_task(m: &Model, k: &PrKey) -> Option<String> {
    let p = m.pr(k)?;
    p.task_ids
        .iter()
        .filter_map(|id| m.tasks.get(id.as_str()))
        .filter(|t| t.task.done_at.is_none() && t.task.archived_at.is_none())
        .max_by_key(|t| t.task.created_at)
        .map(|t| t.task.id.as_str().to_string())
}

fn pr_action(m: &mut Model, k: &PrKey, id: &str, fx: &mut Vec<Effect>) {
    if id == "pr.workOn" {
        match any_active_pr_task(m, k) {
            Some(t) => {
                open_task(m, &t, fx);
                m.set_toast("opened the PR's running session", false);
            }
            None => fx.push(Effect::PrTask {
                key: k.clone(),
                kind: "work",
                blank: true,
            }),
        }
        return;
    }
    let kind = match id {
        "pr.review" => Some(("review", orochi_core::TaskKind::Review)),
        "pr.work" => Some(("work", orochi_core::TaskKind::Work)),
        _ => None,
    };
    if let Some((name, kind)) = kind {
        match active_pr_task(m, k, kind) {
            Some(t) => {
                open_task(m, &t, fx);
                m.set_toast(format!("opened the running {name} session"), false);
            }
            None => fx.push(Effect::PrTask {
                key: k.clone(),
                kind: name,
                blank: false,
            }),
        }
        return;
    }
    match m.pr(k) {
        Some(p) => fx.push(Effect::OpenUrl(p.pr.html_url.clone())),
        None => m.set_toast("unknown PR", true),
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
            KeyCode::Esc
                if matches!(&st.kind, InputKind::Message(t)
                    if !m.interrupt_sent.contains(t)
                        && m.task(t).and_then(|x| x.agent_state)
                            == Some(orochi_core::AgentState::Running)) =>
            {
                // While the agent runs the first Esc interrupts (held text, or an unanswered
                // prompt the daemon rewinds, comes back into the draft); the next Esc leaves.
                if let InputKind::Message(t) = &st.kind {
                    start_interrupt(m, t.clone(), fx);
                }
                m.overlay = Some(Overlay::Input(st));
            }
            // ← in an empty message box leaves it (like `claude agents`; the box has no cursor).
            KeyCode::Left
                if matches!(st.kind, InputKind::Message(_))
                    && st.buf.is_empty()
                    && k.modifiers.is_empty() =>
            {
                if let InputKind::Message(t) = &st.kind {
                    m.composers.remove(t);
                }
            }
            KeyCode::Esc => match &st.kind {
                // Agent idle (or an interrupt already sent): Esc leaves the input, keeping the draft.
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
                InputKind::NewTask { .. }
                | InputKind::AddRepo
                | InputKind::Rename { .. }
                | InputKind::Comment { .. }
                | InputKind::CommentEdit { .. }
                | InputKind::CommentNote(_) => {}
            },
            KeyCode::Enter => {
                let text = st.buf.trim().to_string();
                match st.kind.clone() {
                    InputKind::Message(t) => {
                        let running = m.task(&t).and_then(|x| x.agent_state)
                            == Some(orochi_core::AgentState::Running);
                        let queued = queued_seqs(m, &t);
                        // While the agent runs enter steers and alt-enter queues (like a comment's
                        // send now / add to batch).
                        let queue = k.modifiers.contains(KeyModifiers::ALT);
                        if text.is_empty() && running && !queue && !queued.is_empty() {
                            // enter on an empty draft: steer everything that is queued.
                            fx.push(Effect::SteerQueued {
                                task: t,
                                seqs: queued,
                            });
                        } else if let Some(cmd) =
                            orochi_slash(&text).filter(|c| commands::supported(m, &t, c))
                        {
                            // `/rewind`, `/fork`: orochi's own commands, never sent to the agent.
                            if commands::enabled(m, cmd) {
                                m.composers.remove(&t);
                                run_command(m, cmd, fx);
                            } else {
                                m.set_toast(
                                    "rewind waits until the agent is idle and nothing is held",
                                    true,
                                );
                                m.overlay = Some(Overlay::Input(st));
                            }
                        } else if let Some(command) = shell_command(&text) {
                            // `!command` runs in the worktree; the agent never sees it.
                            if !command.is_empty() {
                                let command = command.to_string();
                                m.composers.remove(&t);
                                if let Screen::Task(p) = &mut m.screen {
                                    p.tab = Tab::Transcript;
                                    p.follow = true;
                                }
                                fx.push(Effect::RunShell { task: t, command });
                            } else {
                                m.overlay = Some(Overlay::Input(st));
                            }
                        } else if !text.is_empty() {
                            m.composers.remove(&t);
                            if let Screen::Task(p) = &mut m.screen {
                                p.tab = Tab::Transcript;
                                p.follow = true;
                            }
                            let steer = !queue && running;
                            fx.push(Effect::SendMessage {
                                task: t,
                                text,
                                steer,
                            });
                        }
                    }
                    InputKind::Rename { task } => {
                        let prev = m.task(&task).map(|t| t.task.title.clone());
                        match (orochi_core::settings::clean_title(&st.buf), prev) {
                            (Err(e), _) => {
                                m.set_toast(e, true);
                                m.overlay = Some(Overlay::Input(st));
                            }
                            (Ok(title), Some(prev)) if title != prev => {
                                if let Some(t) = m.tasks.get_mut(&task) {
                                    t.task.title = title.clone();
                                }
                                fx.push(Effect::Rename { task, title, prev });
                            }
                            _ => {}
                        }
                    }
                    InputKind::AddRepo => {
                        if text.is_empty() {
                            m.overlay = Some(Overlay::Input(st));
                        } else {
                            fx.push(Effect::AddRepo(text));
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
                    InputKind::Comment {
                        task,
                        anchor,
                        quote,
                        reply_to,
                    } => {
                        if text.is_empty() {
                            m.overlay = Some(Overlay::Input(st));
                        } else {
                            fx.push(Effect::CreateComment {
                                task,
                                anchor,
                                quote,
                                body: text,
                                reply_to,
                            });
                        }
                    }
                    InputKind::CommentEdit { task, id } => {
                        if text.is_empty() {
                            m.overlay = Some(Overlay::Input(st));
                        } else {
                            fx.push(Effect::UpdateComment {
                                task,
                                id,
                                body: Some(text),
                                status: None,
                            });
                        }
                    }
                    InputKind::CommentNote(task) => {
                        if text.is_empty() {
                            m.comment_notes.remove(&task);
                            m.set_toast("note cleared", false);
                        } else {
                            m.comment_notes.insert(task, text);
                            m.set_toast("note saved; it goes out with the pending comments", false);
                        }
                    }
                    InputKind::Filter => {}
                }
            }
            _ if ctrl(&k, 'r') => {
                // Rename from inside the composer (keeping the draft); in any other input it does nothing.
                if let InputKind::Message(t) = &st.kind {
                    if !st.buf.is_empty() {
                        m.composers.insert(t.clone(), st.buf.clone());
                    }
                    let task = t.clone();
                    let buf = m
                        .task(&task)
                        .map(|t| t.task.title.clone())
                        .unwrap_or_default();
                    m.overlay = Some(Overlay::Input(InputState {
                        kind: InputKind::Rename { task },
                        buf,
                    }));
                } else {
                    m.overlay = Some(Overlay::Input(st));
                }
            }
            _ => {
                if ctrl(&k, 'c') {
                    if let InputKind::Message(t) = &st.kind {
                        // ctrl-c keeps interrupting from inside the message input too.
                        if m.task(t).and_then(|x| x.agent_state)
                            == Some(orochi_core::AgentState::Running)
                        {
                            start_interrupt(m, t.clone(), fx);
                        }
                        m.overlay = Some(Overlay::Input(st));
                    }
                    return;
                }
                edit(&mut st.buf, &k);
                if st.kind == InputKind::Filter {
                    let had_archived = m.wants_archived();
                    m.list.filter = st.buf.clone();
                    // `is:archived` lists archived tasks: fetch them once it is typed.
                    if !had_archived && m.wants_archived() {
                        fx.push(Effect::Refresh {
                            include_done: false,
                            archived: true,
                        });
                    }
                    m.list.cursor = 0;
                    m.clamp_cursor();
                }
                m.overlay = Some(Overlay::Input(st));
            }
        },
        Overlay::Tray { sel, preview } => {
            let Some(task) = open_pane_task(m) else {
                return;
            };
            let pending = m.pending_comments(&task);
            let sel = sel.min(pending.len().saturating_sub(1));
            let picked = pending.get(sel).cloned();
            let (mut sel, mut preview) = (sel, preview);
            match (is_char(&k), k.code) {
                (_, KeyCode::Esc) | (Some('q'), _) => return,
                (Some('j'), _) | (_, KeyCode::Down) => {
                    sel = (sel + 1).min(pending.len().saturating_sub(1))
                }
                (Some('k'), _) | (_, KeyCode::Up) => sel = sel.saturating_sub(1),
                (Some('p'), _) => preview = !preview,
                (Some('S'), _) => {
                    run_command(m, "comments.send", fx);
                    return;
                }
                _ if k.code == KeyCode::Enter && k.modifiers.contains(KeyModifiers::CONTROL) => {
                    run_command(m, "comments.send", fx);
                    return;
                }
                (Some('n'), _) => {
                    run_command(m, "comments.note", fx);
                    return;
                }
                (_, KeyCode::Enter) => {
                    if let Some(c) = picked {
                        jump_to_comment(m, &c, fx);
                    }
                    return;
                }
                (Some('d'), _) => {
                    if let Some(c) = picked {
                        fx.push(Effect::DeleteComment {
                            task,
                            id: c.id.0.clone(),
                        });
                    }
                }
                (Some('e'), _) => {
                    if let Some(c) = picked {
                        m.overlay = Some(Overlay::Input(InputState {
                            kind: InputKind::CommentEdit {
                                task,
                                id: c.id.0.clone(),
                            },
                            buf: c.body.clone(),
                        }));
                        return;
                    }
                }
                _ => {}
            }
            m.overlay = Some(Overlay::Tray { sel, preview });
        }
        Overlay::Pr(key) => match is_char(&k) {
            _ if k.code == KeyCode::Esc => {}
            Some('q') => {}
            _ if k.code == KeyCode::Right => {
                match active_pr_task(m, &key, orochi_core::TaskKind::Work) {
                    Some(t) => open_task(m, &t, fx),
                    None => {
                        m.set_toast("no work session on this PR (a starts one)", false);
                        m.overlay = Some(Overlay::Pr(key));
                    }
                }
            }
            Some('v' | 'r') => pr_action(m, &key, "pr.review", fx),
            Some('a' | 'p') => pr_action(m, &key, "pr.work", fx),
            Some('o' | 'f') => pr_action(m, &key, "pr.forge", fx),
            Some('w') => fx.push(Effect::OpenUrl(m.web_url(&Target::Pr(key)))),
            Some('s') => m.overlay = Some(Overlay::Snooze(Target::Pr(key))),
            _ => m.overlay = Some(Overlay::Pr(key)),
        },
        Overlay::Setting(mut st) => {
            use crate::settings::choices_for_task;
            let (rows, lock) = match m.task(&st.task) {
                Some(t) => (
                    choices_for_task(st.field, t, m.options.as_ref()),
                    crate::caps::vendor_lock(t),
                ),
                None => return,
            };
            if let Some(buf) = st.typing.as_mut() {
                match k.code {
                    KeyCode::Esc => st.typing = None,
                    KeyCode::Enter => {
                        let v = buf.trim().to_string();
                        if v.is_empty() || v.chars().any(char::is_whitespace) {
                            m.set_toast("model: a non-empty name without spaces", true);
                        } else if !crate::caps::model_name_fits(&v, lock) {
                            m.set_toast(
                                "that model is another vendor's; switching vendor means a new task",
                                true,
                            );
                        } else {
                            codex_sign_in_hint(m, st.field, Some(&v));
                            fx.push(Effect::SetSetting {
                                task: st.task,
                                field: st.field,
                                value: Some(v),
                            });
                            return;
                        }
                    }
                    _ => {
                        edit(buf, &k);
                    }
                }
                m.overlay = Some(Overlay::Setting(st));
                return;
            }
            let last = rows.len().saturating_sub(1);
            let mut pick: Option<usize> = None;
            match (k.code, is_char(&k)) {
                (KeyCode::Esc, _) | (_, Some('q')) => return,
                (KeyCode::Down, _) | (_, Some('j')) => st.sel = (st.sel + 1).min(last),
                (KeyCode::Up, _) | (_, Some('k')) => st.sel = st.sel.saturating_sub(1),
                (KeyCode::Enter, _) => pick = Some(st.sel),
                (_, Some(c)) if c.is_ascii_digit() => {
                    let n = c as usize - '0' as usize;
                    if n <= last {
                        pick = Some(n);
                    }
                }
                _ => {}
            }
            match pick.and_then(|i| rows.get(i)) {
                Some(row) if !row.enabled => m.set_toast(&row.note, true),
                Some(row) if row.custom => st.typing = Some(String::new()),
                Some(row) => {
                    codex_sign_in_hint(m, st.field, row.value.as_deref());
                    fx.push(Effect::SetSetting {
                        task: st.task,
                        field: st.field,
                        value: row.value.clone(),
                    });
                    return;
                }
                None => {}
            }
            m.overlay = Some(Overlay::Setting(st));
        }
        Overlay::Question(mut st) => match st.key(&k) {
            crate::question::Outcome::Stay => m.overlay = Some(Overlay::Question(st)),
            crate::question::Outcome::Close => {}
            crate::question::Outcome::Skip => {
                fx.push(Effect::Decide {
                    id: st.id.clone(),
                    allow: false,
                });
                m.permissions.retain(|p| p.id.0 != st.id);
            }
            crate::question::Outcome::Submit(answers) => {
                fx.push(Effect::Answer {
                    id: st.id.clone(),
                    answers,
                });
                m.permissions.retain(|p| p.id.0 != st.id);
            }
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
            (Some(d @ '1'..='9'), _) if matches!(action, ConfirmAction::PickTeamRequest(..)) => {
                if let ConfirmAction::PickTeamRequest(key, teams) = &action {
                    match teams.get(d as usize - '1' as usize) {
                        Some(t) => fx.push(Effect::RemoveReviewRequest {
                            key: key.clone(),
                            team: Some(t.clone()),
                        }),
                        None => {
                            m.overlay = Some(Overlay::Confirm {
                                title,
                                lines,
                                action,
                            })
                        }
                    }
                }
            }
            (Some('y'), _) | (_, KeyCode::Enter)
                if matches!(action, ConfirmAction::PickTeamRequest(..)) =>
            {
                // Picking needs a digit: y / Enter keep the prompt open.
                m.overlay = Some(Overlay::Confirm {
                    title,
                    lines,
                    action,
                })
            }
            (Some('d' | 'k' | 'y'), _) | (_, KeyCode::Enter)
                if matches!(action, ConfirmAction::ArchiveBranch { .. }) =>
            {
                let delete = is_char(&k) == Some('d');
                if let ConfirmAction::ArchiveBranch {
                    task,
                    force,
                    follow_ups,
                } = action
                {
                    fx.push(Effect::Archive {
                        task,
                        force,
                        branch: Some(if delete { "delete" } else { "keep" }.into()),
                        follow_ups,
                    });
                }
            }
            // Deleting needs an explicit `y`: Enter must not confirm something irreversible.
            (_, KeyCode::Enter) if matches!(action, ConfirmAction::DeleteTask(_)) => {
                m.overlay = Some(Overlay::Confirm {
                    title,
                    lines,
                    action,
                })
            }
            (Some('y'), _) | (_, KeyCode::Enter) => match action {
                ConfirmAction::ForceArchive(t, branch, follow_ups) => fx.push(Effect::Archive {
                    task: t,
                    force: true,
                    branch,
                    follow_ups,
                }),
                ConfirmAction::ArchiveFollowUps {
                    task,
                    force,
                    branch,
                } => fx.push(Effect::Archive {
                    task,
                    force,
                    branch,
                    follow_ups: true,
                }),
                ConfirmAction::ArchiveBranch { .. } => {}
                ConfirmAction::DeleteTask(t) => fx.push(Effect::Delete(t)),
                ConfirmAction::DeclineReview(key) => {
                    fx.push(Effect::RemoveReviewRequest { key, team: None })
                }
                ConfirmAction::RemoveTeamRequest(key, t) => {
                    fx.push(Effect::RemoveReviewRequest { key, team: Some(t) })
                }
                ConfirmAction::PickTeamRequest(..) => {}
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
        PaletteAction::RewindTo(seq) => {
            m.overlay = Some(Overlay::Palette(PaletteState {
                mode: PaletteMode::RewindHow(seq),
                query: String::new(),
                sel: 0,
            }));
        }
        PaletteAction::Rewind { task, seq, restore } => {
            fx.push(Effect::Rewind { task, seq, restore })
        }
        PaletteAction::Fork { task, seq } => fx.push(Effect::Fork { task, seq }),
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
        let status = orochi_core::TaskStatus::derive(&orochi_core::StatusInputs {
            pending_permissions: perms,
            agent_state: state.map(|s| serde_json::from_value(json!(s)).unwrap()),
            ..Default::default()
        });
        json!({
            "id": id, "title": title, "repo_id": "R1", "slot_id": "S1", "branch": format!("me/{id}"), "kind": "work",
            "base_commit": null, "pr_number": null, "created_at": "2026-11-05T10:00:00Z", "updated_at": "2026-11-05T11:00:00Z",
            "done_at": null, "seen_turn": null, "turn": turn, "status": status, "agent_state": state, "pending_permissions": perms, "turn_count": 2,
            "repo_name": "orochi", "slot_name": "00", "waiting_since": if turn == "me" { json!("2026-11-05T10:30:00Z") } else { json!(null) }
        })
    }

    #[test]
    fn badge_shows_starting_phase() {
        use crate::model::{task_badge, Tone};
        let mut v = task_json("T8", "t", "agent", None, 0);
        v["starting"] = json!("worktree");
        v["status"] = json!("starting");
        let t: TaskView = serde_json::from_value(v.clone()).unwrap();
        assert_eq!(task_badge(&t), ("worktree…".into(), Tone::Agent));
        v["starting"] = json!("agent");
        v["status"] = json!("starting");
        let t: TaskView = serde_json::from_value(v).unwrap();
        assert_eq!(task_badge(&t), ("starting".into(), Tone::Agent));
        let mut v = task_json("T9", "t", "agent", None, 0);
        v["starting"] = json!("clone");
        v["status"] = json!("starting");
        let t: TaskView = serde_json::from_value(v).unwrap();
        assert_eq!(task_badge(&t), ("waiting for clone".into(), Tone::Agent));
    }

    #[test]
    fn clone_progress_events_update_repos() {
        use crate::model::clone_label;
        let repo: orochi_core::Repo = serde_json::from_value(json!({
            "id": "R1", "name": "orochi", "full_name": "o/orochi", "root_path": "/r", "bare_path": "/r/.bare",
            "remote_url": "u", "default_branch": "", "forge_id": null, "pool_size": 2,
            "created_at": "2026-11-05T10:00:00Z",
            "clone": {"state": "cloning", "started_at": "2026-11-05T10:00:00Z"}
        }))
        .unwrap();
        let mut m = sample_model();
        m.repos.clear();
        m.repos.push(repo.clone());
        assert_eq!(clone_label(&m.repos[0]).as_deref(), Some("cloning"));
        let clone: orochi_core::RepoClone = serde_json::from_value(json!({
            "state": "cloning", "phase": "clone", "message": "Receiving objects", "percent": 43,
            "started_at": "2026-11-05T10:00:00Z"
        }))
        .unwrap();
        update(
            &mut m,
            Msg::Server(Event::RepoCloneProgress {
                repo_id: repo.id.clone(),
                clone,
            }),
        );
        assert_eq!(
            clone_label(&m.repos[0]).as_deref(),
            Some("cloning 43% Receiving objects")
        );
        update(
            &mut m,
            Msg::Server(Event::RepoRemoved {
                repo_id: repo.id.clone(),
            }),
        );
        assert!(m.repos.is_empty());
    }

    #[test]
    fn badge_shows_agent_status() {
        use crate::model::{task_badge, Tone};
        use orochi_core::TaskStatus as S;
        let mk = |status: S, verdict: Option<&str>| -> TaskView {
            let mut v = task_json("T9", "t", "me", Some("idle"), 0);
            v["agent_status"] = json!(verdict);
            v["status"] = json!(status);
            serde_json::from_value(v).unwrap()
        };
        let b = |s: S| task_badge(&mk(s, Some("done")));
        assert_eq!(
            task_badge(&mk(S::NeedsInput, Some("needs_input"))),
            ("your input".into(), Tone::Warn)
        );
        assert_eq!(
            task_badge(&mk(S::NeedsInput, None)),
            ("input".into(), Tone::Me)
        );
        assert_eq!(b(S::Ready), ("ready".into(), Tone::Ok));
        assert_eq!(b(S::Blocked), ("blocked".into(), Tone::Err));
        assert_eq!(b(S::Waiting), ("waiting".into(), Tone::Dim));
        assert_eq!(b(S::ReviewSubmitted), ("reviewed".into(), Tone::Dim));
        assert_eq!(b(S::WaitingOnAuthor), ("author".into(), Tone::Dim));
        assert_eq!(b(S::Unpushed), ("push".into(), Tone::Warn));
        assert_eq!(b(S::NoPr), ("no PR".into(), Tone::Warn));
        assert_eq!(b(S::InReview), ("in review".into(), Tone::Dim));
        assert_eq!(b(S::Approved), ("approved".into(), Tone::Ok));
        assert_eq!(b(S::Queued), ("merging".into(), Tone::Ok));
        assert_eq!(b(S::CiFailed), ("CI failed".into(), Tone::Err));
        assert_eq!(b(S::ChangesRequested), ("changes".into(), Tone::Warn));
        assert_eq!(b(S::Conflicts), ("conflict".into(), Tone::Err));
        assert_eq!(b(S::Merged), ("merged".into(), Tone::Merged));
        assert_eq!(b(S::YourVerdict), ("verdict".into(), Tone::Warn));
        assert_eq!(task_badge(&mk(S::Idle, None)).0, "your turn");
        assert_eq!(task_badge(&mk(S::Running, None)).0, "running");
    }

    #[test]
    fn notification_events_respect_the_desktop_toggle() {
        let ev = || {
            Msg::Server(Event::Notification {
                kind: "permission".into(),
                title: "t".into(),
                body: "b".into(),
                route: "#/inbox".into(),
                priority: 4,
            })
        };
        let mut m = sample_model();
        assert!(update(&mut m, ev()).is_empty());
        let mut fx = vec![];
        run_command(&mut m, "notify.desktop", &mut fx);
        assert!(m.opts.desktop_notify);
        assert!(matches!(&fx[..], [Effect::SaveDesktopNotify(true)]));
        let fx = update(&mut m, ev());
        assert!(matches!(&fx[..], [Effect::DesktopNotify { .. }]));
    }

    pub fn sample_model() -> Model {
        let mut m = Model::new(Opts {
            delta: false,
            web_base: "http://127.0.0.1:7896".into(),
            desktop_notify: false,
            profile: "local".into(),
            profiles: vec!["local".into()],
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
            "id": "R1", "name": "orochi", "full_name": "mhauck/orochi", "root_path": "/tmp/r", "bare_path": "/tmp/r/.bare",
            "remote_url": "file:///tmp/r.git", "default_branch": "main", "forge_id": null, "pool_size": 3, "created_at": "2026-11-05T09:00:00Z"
        }))
        .unwrap();
        let slot: Slot = serde_json::from_value(json!({"id": "S1", "repo_id": "R1", "name": "00", "path": "/tmp/r/wt/00", "state": "leased", "leased_task": "T1", "last_reset": null})).unwrap();
        let inbox: Vec<InboxItem> = serde_json::from_value(json!([
            {"id": "i1", "kind": "permission", "task_id": "T1", "permission_id": "P1", "title": "Fix flaky test", "since": "2026-11-05T11:50:00Z", "snoozed_until": null, "group": "agent_needs_me"},
            {"id": "i2", "kind": "turn_finished", "task_id": "T3", "permission_id": null, "title": "Refactor config loading", "since": "2026-11-05T10:00:00Z", "snoozed_until": null, "group": "agent_needs_me"},
            {"id": "pr1", "kind": "review_request", "task_id": null, "permission_id": null, "title": "Add widgets", "since": "2026-11-05T08:00:00Z", "snoozed_until": null, "group": "review_requests",
             "pr": {"forge": "github", "owner": "acme", "repo": "widgets", "number": 42}, "author": "alice", "author_tags": ["watch"], "reason": "review_requested"}
        ]))
        .unwrap();
        let perm: PendingPermission = serde_json::from_value(json!({"id": "P1", "task_id": "T1", "session_id": "SE", "tool": "Bash", "input": {"command": "cargo test"}, "requested_at": "2026-11-05T11:50:00Z"})).unwrap();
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
                permissions: vec![perm],
                forges: vec![],
            })),
        );
        m.conn = Conn::Live;
        m
    }

    pub fn cmd(m: &mut Model, id: &str) -> Vec<Effect> {
        let mut fx = vec![];
        run_command(m, id, &mut fx);
        fx
    }

    pub fn press(m: &mut Model, keys: &str) -> Vec<Effect> {
        let mut all = vec![];
        for tok in keys.split_whitespace() {
            let ev = match tok {
                "space" => KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE),
                "enter" => KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
                "esc" => KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
                "backspace" => KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
                "tab" => KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE),
                "left" => KeyEvent::new(KeyCode::Left, KeyModifiers::NONE),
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
    fn pr_review_reopens_the_running_review_session() {
        let mut m = sample_model();
        let k = PrKey::new("github", "acme", "widgets", 42);
        let mut fx = vec![];
        pr_action(&mut m, &k, "pr.review", &mut fx);
        assert!(
            fx.iter()
                .any(|e| matches!(e, Effect::PrTask { kind: "review", .. })),
            "no session yet: start one"
        );
        // T2 becomes the PR's running review: `pr.review` opens it instead of a duplicate.
        m.tasks.get_mut("T2").unwrap().task.kind = TaskKind::Review;
        let i = m.prs.iter().position(|p| pr_key(p) == k).unwrap();
        m.prs[i].task_ids = vec!["T2".into()];
        assert_eq!(
            active_pr_task(&m, &k, TaskKind::Review).as_deref(),
            Some("T2")
        );
        assert_eq!(active_pr_task(&m, &k, TaskKind::Work), None);
        let mut fx = vec![];
        pr_action(&mut m, &k, "pr.review", &mut fx);
        assert!(!fx.iter().any(|e| matches!(e, Effect::PrTask { .. })));
        // A finished review no longer counts.
        m.tasks.get_mut("T2").unwrap().task.done_at = Some(m.now);
        assert_eq!(active_pr_task(&m, &k, TaskKind::Review), None);
    }

    #[test]
    fn pr_work_on_opens_any_running_session_or_starts_a_blank_one() {
        let mut m = sample_model();
        let k = PrKey::new("github", "acme", "widgets", 42);
        let i = m.prs.iter().position(|p| pr_key(p) == k).unwrap();
        m.prs[i].task_ids = vec![];
        let mut fx = vec![];
        pr_action(&mut m, &k, "pr.workOn", &mut fx);
        assert!(
            fx.iter().any(|e| matches!(
                e,
                Effect::PrTask {
                    kind: "work",
                    blank: true,
                    ..
                }
            )),
            "no session yet: start a blank one"
        );
        // A running review session counts too: no review / work distinction.
        m.tasks.get_mut("T2").unwrap().task.kind = TaskKind::Review;
        m.prs[i].task_ids = vec!["T2".into()];
        let mut fx = vec![];
        pr_action(&mut m, &k, "pr.workOn", &mut fx);
        assert!(!fx.iter().any(|e| matches!(e, Effect::PrTask { .. })));
    }

    fn focus_pr0(m: &mut Model) -> PrKey {
        let k = pr_key(&m.prs[0]);
        let tid = m.tasks.keys().next().unwrap().to_string();
        m.prs[0].task_ids = vec![tid.as_str().into()];
        m.prs[0].pr.state = orochi_core::PrState::Open;
        m.screen = Screen::Task(Box::new(TaskPane::new(&tid)));
        k
    }

    #[test]
    fn decline_review_confirms_then_posts() {
        let mut m = sample_model();
        let k = focus_pr0(&mut m);
        m.prs[0].pr.review_requested = false;
        let mut fx = vec![];
        run_command(&mut m, "pr.decline_review", &mut fx);
        assert!(
            m.overlay.is_none() && fx.is_empty(),
            "not requested: nothing"
        );
        assert!(!crate::commands::enabled(&m, "pr.decline_review"));

        m.prs[0].pr.review_requested = true;
        assert!(crate::commands::enabled(&m, "pr.decline_review"));
        run_command(&mut m, "pr.decline_review", &mut fx);
        assert!(matches!(
            &m.overlay,
            Some(Overlay::Confirm { action: ConfirmAction::DeclineReview(x), .. }) if *x == k
        ));
        assert!(fx.is_empty(), "nothing is sent before confirming");
        let mut fx = vec![];
        fx.extend(press(&mut m, "y"));
        assert!(matches!(
            &fx[..],
            [Effect::RemoveReviewRequest { key, team: None }] if *key == k
        ));
    }

    #[test]
    fn remove_team_request_single_and_picked() {
        let mut m = sample_model();
        let k = focus_pr0(&mut m);
        m.prs[0].my_requested_teams = vec!["core".into()];
        let mut fx = vec![];
        run_command(&mut m, "pr.remove_team_request", &mut fx);
        fx.extend(press(&mut m, "y"));
        assert!(matches!(
            &fx[..],
            [Effect::RemoveReviewRequest { key, team: Some(t) }] if *key == k && t == "core"
        ));

        m.prs[0].my_requested_teams = vec!["core".into(), "ops".into()];
        let mut fx = vec![];
        run_command(&mut m, "pr.remove_team_request", &mut fx);
        // y does not pick; a digit does.
        fx.extend(press(&mut m, "y"));
        assert!(fx.is_empty() && m.overlay.is_some());
        fx.extend(press(&mut m, "2"));
        assert!(matches!(
            &fx[..],
            [Effect::RemoveReviewRequest { team: Some(t), .. }] if t == "ops"
        ));
        // Esc cancels.
        let mut fx = vec![];
        run_command(&mut m, "pr.remove_team_request", &mut fx);
        fx.extend(press(&mut m, "esc"));
        assert!(fx.is_empty() && m.overlay.is_none());
    }

    #[test]
    fn pr_actions_are_offered_only_in_pr_contexts() {
        use crate::commands::enabled;
        let mut m = sample_model();
        // Cursor on a task row: no PR context.
        assert!(!enabled(&m, "pr.review") && !enabled(&m, "pr.address"));
        press(&mut m, "g e"); // the PR row (a review request: I am the reviewer)
        assert!(enabled(&m, "pr.review"));
        assert!(!enabled(&m, "pr.address"), "not my PR, no work task");
        m.prs[0].pr.my_role = orochi_core::PrRole::Author;
        assert!(enabled(&m, "pr.address"), "my PR");
        m.prs[0].pr.my_role = orochi_core::PrRole::Reviewer;
        // An open task's linked PR is not a PR context.
        m.prs[0].task_ids = vec![serde_json::from_value(json!("T3")).unwrap()];
        press(&mut m, "g g enter");
        assert!(matches!(m.screen, Screen::Task(_)));
        assert!(!enabled(&m, "pr.review") && !enabled(&m, "pr.address"));
    }

    #[test]
    fn view_keys_reopen_a_hidden_list_and_ctrl_n_starts_a_task() {
        let mut m = sample_model();
        cmd(&mut m, "view.toggleList");
        assert!(m.ui.list_hidden);
        press(&mut m, "g t");
        assert!(!m.ui.list_hidden);
        assert_eq!(m.list.view, ListView::Tasks);
        press(&mut m, "ctrl-n");
        assert!(matches!(
            m.overlay,
            Some(Overlay::Palette(PaletteState {
                mode: PaletteMode::Repos,
                ..
            }))
        ));
    }

    #[test]
    fn repos_view_space_a_adds_and_space_d_discovers() {
        let mut m = sample_model();
        press(&mut m, "g r");
        let fx = press(&mut m, "space d");
        assert!(matches!(&fx[..], [Effect::Discover]));
        press(&mut m, "space a");
        assert!(matches!(
            &m.overlay,
            Some(Overlay::Input(InputState {
                kind: InputKind::AddRepo,
                ..
            }))
        ));
        type_text(&mut m, "git@example.com:o/r.git");
        let fx = press(&mut m, "enter");
        assert!(matches!(&fx[..], [Effect::AddRepo(u)] if u == "git@example.com:o/r.git"));
        // Outside the Repos view `space d` is nothing.
        press(&mut m, "g t");
        assert!(press(&mut m, "space d").is_empty());
    }

    #[test]
    fn forge_opens_the_linked_pr_from_a_task() {
        let mut m = sample_model();
        let k = pr_key(&m.prs[0]);
        let tid = m.tasks.keys().next().unwrap().to_string();
        m.prs[0].task_ids = vec![tid.as_str().into()];
        assert_eq!(m.pr_for_task(&tid).map(pr_key), Some(k.clone()));
        let mut fx = vec![];
        m.screen = Screen::Task(Box::new(TaskPane::new(&tid)));
        assert_eq!(m.pr_target(), Some(k));
        run_command(&mut m, "pr.forge", &mut fx);
        assert!(fx
            .iter()
            .any(|e| matches!(e, Effect::OpenUrl(u) if u.ends_with("/pull/42"))));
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

    fn team_item(id: u64, from_teammate: bool) -> InboxItem {
        serde_json::from_value(json!({
            "id": format!("pr{id}"), "kind": "review_request", "task_id": null, "permission_id": null,
            "title": format!("Team PR {id}"), "since": "2026-11-05T08:00:00Z", "snoozed_until": null,
            "group": "team_review_requests", "reason": "team_review_requested",
            "pr": {"forge": "github", "owner": "acme", "repo": "widgets", "number": id},
            "author": "bob", "author_tags": [], "from_teammate": from_teammate, "teams": ["core"]
        }))
        .unwrap()
    }

    #[test]
    fn team_sections_collapse_and_cursor_skips_hidden_rows() {
        let mut m = sample_model();
        m.inbox.push(team_item(50, false));
        m.inbox.push(team_item(51, true));
        m.inbox.push(team_item(52, true));
        let titles =
            |m: &Model| -> Vec<String> { m.rows().iter().map(|r| r.title.clone()).collect() };
        let t = titles(&m);
        // Teammates first, then others; both after "Review requests".
        let pos = |s: &str| t.iter().position(|x| x.contains(s)).unwrap();
        assert!(pos("Review requests") < pos("From your teammates (2)"));
        assert!(pos("From your teammates (2)") < pos("Team requests (1)"));
        assert!(pos("Team PR 51") < pos("Team requests (1)"));
        // Section headers are cursor stops.
        press(&mut m, "g g");
        for _ in 0..40 {
            if m.cursor_section() == Some("teammates") {
                break;
            }
            press(&mut m, "j");
        }
        assert_eq!(m.cursor_section(), Some("teammates"));
        // Enter collapses: its items disappear, the count stays, the cursor stays on it.
        press(&mut m, "enter");
        let t = titles(&m);
        assert!(!t.iter().any(|x| x.contains("Team PR 51")));
        assert!(t.iter().any(|x| x.contains("▸ From your teammates (2)")));
        assert_eq!(m.cursor_section(), Some("teammates"));
        // j skips to the next section header, then its item.
        press(&mut m, "j");
        assert_eq!(m.cursor_section(), Some("others"));
        press(&mut m, "j");
        assert_eq!(
            m.cursor_target(),
            Some(Target::Pr(PrKey::new("github", "acme", "widgets", 50)))
        );
        // The command expands it again (cursor must be on a header).
        press(&mut m, "k enter");
        assert_eq!(m.cursor_section(), Some("others"));
        press(&mut m, "k enter");
        assert_eq!(m.cursor_section(), Some("teammates"));
        assert!(titles(&m).iter().any(|x| x.contains("Team PR 51")));
    }

    #[test]
    fn inbox_hides_drafts_unless_filtered_and_strips_repo_from_titles() {
        let mut m = sample_model();
        let mut d = team_item(77, false);
        d.group = InboxGroup::ReviewRequests;
        d.title = "acme/widgets#77: Draft thing".into();
        d.draft = true;
        m.inbox.push(d);
        let titles = |m: &Model| m.rows().iter().map(|r| r.title.clone()).collect::<Vec<_>>();
        assert!(!titles(&m).iter().any(|t| t.contains("Draft thing")));
        assert_eq!(m.inbox_count(), 3, "drafts are not counted");
        m.list.filter = "is:draft".into();
        let t = titles(&m);
        assert!(t.contains(&"Draft thing".to_string()), "{t:?}");
        assert!(!t.iter().any(|x| x.contains("Add widgets")), "only drafts");
        let row = m
            .rows()
            .into_iter()
            .find(|r| r.title == "Draft thing")
            .unwrap();
        assert_eq!(row.meta, "acme/widgets#77 · @bob · team/core");
    }

    #[test]
    fn tasks_split_into_mine_and_others_and_filter_terms() {
        let mut m = sample_model();
        press(&mut m, "g t");
        // T2 reviews alice's PR #42.
        let t2 = m.tasks.get_mut("T2").unwrap();
        t2.task.kind = orochi_core::TaskKind::Review;
        t2.task.pr_number = Some(42);
        t2.task.title = "Review acme/widgets#42: Add widgets".into();
        m.prs[0].task_ids.push(TaskId("T2".into()));
        let rows = m.rows();
        let others = rows
            .iter()
            .position(|r| r.section == Some("tasks_others"))
            .unwrap();
        assert_eq!(rows[others + 1].title, "Add widgets");
        assert!(rows[others + 1].meta.starts_with("review of orochi#42"));
        assert!(rows[..others]
            .iter()
            .all(|r| r.target != Some(Target::Task("T2".into()))));
        m.list.filter = "is:others".into();
        let ids: Vec<_> = m.rows().into_iter().filter_map(|r| r.target).collect();
        assert_eq!(ids, vec![Target::Task("T2".into())]);
        m.list.filter = "is:mine".into();
        let ids: Vec<_> = m.rows().into_iter().filter_map(|r| r.target).collect();
        assert_eq!(ids.len(), 2);
        // My own PR: mine, even for a review task.
        m.prs[0].pr.my_role = PrRole::Author;
        m.list.filter = "is:others".into();
        assert!(m.rows().iter().all(|r| r.target.is_none()));
        // Collapsing a section hides its rows.
        m.list.filter.clear();
        m.list.collapsed.insert("tasks_mine");
        assert!(m.rows().iter().all(|r| r.target.is_none()));
    }

    #[test]
    fn is_archived_filter_fetches_and_lists_archived_tasks() {
        let mut m = sample_model();
        press(&mut m, "g t");
        m.tasks.get_mut("T3").unwrap().task.archived_at = Some(m.now);
        assert!(!m
            .rows()
            .iter()
            .any(|r| r.target == Some(Target::Task("T3".into()))));
        press(&mut m, "/");
        type_text(&mut m, "is:archiv");
        let fx = press(&mut m, "e");
        assert!(
            fx.iter()
                .any(|f| matches!(f, Effect::Refresh { archived: true, .. })),
            "typing is:archive fetches archived tasks"
        );
        press(&mut m, "enter");
        let ids: Vec<_> = m.rows().into_iter().filter_map(|r| r.target).collect();
        assert_eq!(ids, vec![Target::Task("T3".into())]);
    }

    #[test]
    fn strip_pr_ref_and_filter_terms() {
        use crate::model::{strip_pr_ref, ListFilter};
        assert_eq!(strip_pr_ref("acme/w#42: Fix it", 42), "Fix it");
        assert_eq!(strip_pr_ref("w#42: Fix it", 42), "Fix it");
        assert_eq!(strip_pr_ref("Review acme/w#42: Fix it", 42), "Fix it");
        assert_eq!(strip_pr_ref("PR acme/w#42: Fix it", 42), "Fix it");
        assert_eq!(strip_pr_ref("acme/w#43: Fix it", 42), "acme/w#43: Fix it");
        assert_eq!(strip_pr_ref("Fix: it #42", 42), "Fix: it #42");
        let f = ListFilter::parse("foo -is:draft IS:Archive bar is:weird");
        assert_eq!(f.text, "foo bar is:weird");
        assert!(f.has("draft", true) && !f.has("draft", false));
        assert!(f.has("archived", false));
    }

    #[test]
    fn view_switching() {
        let mut m = sample_model();
        press(&mut m, "g t");
        assert_eq!(m.list.view, ListView::Tasks);
        // Ungrouped: the Mine / Others' PRs sections (selectable headers), no repo headers.
        assert!(m.rows().iter().all(|r| !r.header));
        assert_eq!(m.rows()[0].section, Some("tasks_mine"));
        run_command(&mut m, "view.groupByRepo", &mut vec![]);
        assert!(m.rows().iter().any(|r| r.header));
        press(&mut m, "g p");
        assert_eq!(m.list.view, ListView::Prs);
        press(&mut m, "g r");
        assert_eq!(m.list.view, ListView::Repos);
        press(&mut m, "g i");
        assert_eq!(m.list.view, ListView::Inbox);
    }

    #[test]
    fn enter_opens_task_and_requests_transcript() {
        let mut m = sample_model();
        let fx = press(&mut m, "enter");
        assert!(matches!(&m.screen, Screen::Task(p) if p.id == "T1"));
        assert!(matches!(
            &fx[..],
            [Effect::LoadTranscript { task, after: 0 }, Effect::LoadComments { task: t2 }]
                if task == "T1" && t2 == "T1"
        ));
        press(&mut m, "esc");
        assert!(matches!(m.screen, Screen::List));
    }

    #[test]
    fn y_x_decide_focused_permission() {
        let mut m = sample_model();
        let fx = press(&mut m, "y");
        assert!(matches!(&fx[..], [Effect::Decide { id, allow: true }] if id == "P1"));
        assert!(m.permissions.is_empty(), "optimistic removal");
        let mut m = sample_model();
        press(&mut m, "enter");
        let fx = press(&mut m, "x");
        assert!(matches!(&fx[..], [Effect::Decide { allow: false, .. }]));
    }

    fn question_model() -> Model {
        let mut m = sample_model();
        m.permissions[0].tool = "AskUserQuestion".into();
        m.permissions[0].input = json!({"questions": [
            {"question": "Which target?", "header": "Target", "multiSelect": false,
             "options": [{"label": "PR", "description": ""}, {"label": "Branch", "description": ""}]},
            {"question": "Which checks?", "header": "Checks", "multiSelect": true,
             "options": [{"label": "Tests", "description": ""}, {"label": "Lint", "description": ""}]}
        ]});
        m
    }

    #[test]
    fn y_on_question_opens_form_and_answers() {
        let mut m = question_model();
        let fx = press(&mut m, "y");
        assert!(fx.is_empty());
        assert!(matches!(&m.overlay, Some(Overlay::Question(_))));
        assert_eq!(m.permissions.len(), 1, "still pending until answered");
        // Q1: option 2 (row 0 -> "2" picks on the current question), then move to Q2 and pick 1, 2.
        press(&mut m, "2 j j j");
        let fx = press(&mut m, "1 2 tab");
        assert!(fx.is_empty());
        let fx = press(&mut m, "enter");
        assert!(
            matches!(&fx[..], [Effect::Answer { id, answers }]
                if id == "P1"
                    && answers.get("Which target?") == Some(&json!("Branch"))
                    && answers.get("Which checks?") == Some(&json!("Tests, Lint"))),
            "{fx:?}"
        );
        assert!(m.permissions.is_empty());
        assert!(m.overlay.is_none());
    }

    #[test]
    fn x_on_question_skips() {
        let mut m = question_model();
        let fx = press(&mut m, "x");
        assert!(matches!(&fx[..], [Effect::Decide { allow: false, .. }]));
        assert!(m.permissions.is_empty());
    }

    #[test]
    fn archive_conflict_asks_to_force() {
        let mut m = sample_model();
        let fx = press(&mut m, "space A");
        assert!(matches!(&fx[..], [Effect::Archive { force: false, .. }]));
        update(
            &mut m,
            Msg::ArchiveConflict {
                task: "T1".into(),
                message: "unpushed commits (2)".into(),
                branch: Some("keep".into()),
                follow_ups: true,
            },
        );
        assert!(matches!(m.overlay, Some(Overlay::Confirm { .. })));
        let fx = press(&mut m, "y");
        assert!(matches!(
            &fx[..],
            [Effect::Archive { force: true, task, branch: Some(b), follow_ups: true }]
                if task == "T1" && b == "keep"
        ));
    }

    #[test]
    fn archive_with_open_follow_ups_asks_first() {
        for (keys, want) in [("y", true), ("enter", true), ("esc", false)] {
            let mut m = sample_model();
            update(
                &mut m,
                Msg::ArchiveFollowUps {
                    task: "T1".into(),
                    message: "open follow-ups in \"T\": \"Add a test\"".into(),
                    force: false,
                    branch: None,
                },
            );
            assert!(matches!(m.overlay, Some(Overlay::Confirm { .. })));
            let fx = press(&mut m, keys);
            if want {
                assert!(
                    matches!(
                        &fx[..],
                        [Effect::Archive { task, force: false, branch: None, follow_ups: true }]
                            if task == "T1"
                    ),
                    "{keys}: {fx:?}"
                );
            } else {
                assert!(fx.is_empty(), "{keys}: {fx:?}");
            }
            assert!(m.overlay.is_none(), "{keys}");
        }
    }

    #[test]
    fn archive_with_an_unmerged_branch_asks_to_delete_or_keep_it() {
        for (keys, want) in [
            ("d", Some("delete")),
            ("k", Some("keep")),
            ("enter", Some("keep")),
            ("esc", None),
        ] {
            let mut m = sample_model();
            update(
                &mut m,
                Msg::ArchiveBranchUnmerged {
                    task: "T1".into(),
                    message: "branch x: 1 unpushed commit".into(),
                    force: false,
                    follow_ups: false,
                },
            );
            assert!(matches!(m.overlay, Some(Overlay::Confirm { .. })));
            let fx = press(&mut m, keys);
            match want {
                Some(w) => assert!(
                    matches!(
                        &fx[..],
                        [Effect::Archive { task, force: false, branch: Some(b), .. }]
                            if task == "T1" && b == w
                    ),
                    "{keys}: {fx:?}"
                ),
                None => assert!(fx.is_empty(), "{keys}: {fx:?}"),
            }
            assert!(m.overlay.is_none(), "{keys}");
        }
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
            matches!(&fx[..], [Effect::SendMessage { task, text, .. }] if task == "T1" && text == "also handle q")
        );
        assert!(m.composers.is_empty());
    }

    #[test]
    fn left_leaves_an_empty_message_input_only() {
        let mut m = sample_model();
        press(&mut m, "enter i");
        type_text(&mut m, "x");
        press(&mut m, "left");
        assert!(
            matches!(&m.overlay, Some(Overlay::Input(_))),
            "a draft keeps the box open"
        );
        press(&mut m, "backspace left");
        assert!(m.overlay.is_none());
        assert!(m.composers.is_empty());
    }

    #[test]
    fn ctrl_c_in_message_input_interrupts_and_esc_after_it_leaves() {
        let mut m = sample_model();
        m.tasks.get_mut("T1").unwrap().agent_state = Some(orochi_core::AgentState::Running);
        press(&mut m, "enter i");
        type_text(&mut m, "draft");
        let fx = press(&mut m, "ctrl-c");
        assert!(
            matches!(&fx[..], [Effect::Interrupt(t)] if t == "T1"),
            "{fx:?}"
        );
        assert!(
            matches!(&m.overlay, Some(Overlay::Input(_))),
            "input stays open"
        );
        update(
            &mut m,
            Msg::Restored {
                task: "T1".into(),
                texts: vec!["one".into(), "two".into()],
            },
        );
        let Some(Overlay::Input(st)) = &m.overlay else {
            panic!()
        };
        assert_eq!(st.buf, "draft\n\none\n\ntwo");
        // esc after the interrupt was sent leaves and keeps the draft; no second interrupt
        let fx = press(&mut m, "esc");
        assert!(fx.is_empty() && m.overlay.is_none(), "{fx:?}");
        assert_eq!(m.composers.get("T1").unwrap(), "draft\n\none\n\ntwo");
    }

    fn entry(seq: u64, kind: serde_json::Value) -> TranscriptEntry {
        let mut v =
            json!({"seq": seq, "task_id": "T1", "session_id": null, "ts": "2026-11-05T12:00:00Z"});
        v.as_object_mut()
            .unwrap()
            .extend(kind.as_object().unwrap().clone());
        serde_json::from_value(v).unwrap()
    }
    fn user(seq: u64, text: &str, queued: bool) -> TranscriptEntry {
        entry(
            seq,
            json!({"type": "user_message", "text": text, "queued": queued}),
        )
    }

    #[test]
    fn esc_while_running_interrupts_then_second_esc_leaves_keeping_draft() {
        let mut m = sample_model();
        m.tasks.get_mut("T1").unwrap().agent_state = Some(orochi_core::AgentState::Running);
        m.transcripts
            .insert("T1".into(), vec![user(1, "do the thing", false)]);
        press(&mut m, "enter i");
        let fx = press(&mut m, "esc");
        assert!(
            matches!(&fx[..], [Effect::Interrupt(t)] if t == "T1"),
            "{fx:?}"
        );
        assert!(matches!(&m.overlay, Some(Overlay::Input(_))), "stays open");
        // nothing held: the prompt the agent already received does not come back
        update(
            &mut m,
            Msg::Restored {
                task: "T1".into(),
                texts: vec![],
            },
        );
        let Some(Overlay::Input(st)) = &m.overlay else {
            panic!()
        };
        assert_eq!(st.buf, "");
        type_text(&mut m, "draft");
        // a second Esc (interrupt already sent) leaves and keeps the draft
        let fx = press(&mut m, "esc");
        assert!(fx.is_empty() && m.overlay.is_none(), "{fx:?}");
        assert_eq!(m.composers.get("T1").unwrap(), "draft");
    }

    #[test]
    fn interrupt_puts_only_held_text_back() {
        let mut m = sample_model();
        m.tasks.get_mut("T1").unwrap().agent_state = Some(orochi_core::AgentState::Running);
        m.transcripts
            .insert("T1".into(), vec![user(1, "do the thing", false)]);
        press(&mut m, "enter i");
        type_text(&mut m, "draft");
        press(&mut m, "esc");
        update(
            &mut m,
            Msg::Restored {
                task: "T1".into(),
                texts: vec!["held".into()],
            },
        );
        let Some(Overlay::Input(st)) = &m.overlay else {
            panic!()
        };
        assert_eq!(st.buf, "draft\n\nheld");
    }

    #[test]
    fn enter_on_empty_draft_steers_all_queued_and_command_does_too() {
        let mut m = sample_model();
        m.tasks.get_mut("T1").unwrap().agent_state = Some(orochi_core::AgentState::Running);
        m.transcripts.insert(
            "T1".into(),
            vec![user(1, "go", false), user(2, "a", true), user(3, "b", true)],
        );
        assert!(commands::enabled(&m, "message.steer_queued"));
        let mut fx = vec![];
        run_command(&mut m, "message.steer_queued", &mut fx);
        assert!(
            matches!(&fx[..], [Effect::SteerQueued { task, seqs }] if task == "T1" && seqs == &[2, 3]),
            "{fx:?}"
        );
        press(&mut m, "enter i");
        let fx = update(
            &mut m,
            Msg::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        );
        assert!(
            matches!(&fx[..], [Effect::SteerQueued { seqs, .. }] if seqs == &[2, 3]),
            "{fx:?}"
        );
        assert!(m.overlay.is_none());
        // nothing queued: not available, and enter on an empty draft does nothing
        m.transcripts
            .insert("T1".into(), vec![user(1, "go", false)]);
        assert!(!commands::enabled(&m, "message.steer_queued"));
        // with text, enter steers and alt-enter queues
        for (mods, want) in [(KeyModifiers::NONE, true), (KeyModifiers::ALT, false)] {
            press(&mut m, "i x");
            let fx = update(&mut m, Msg::Key(KeyEvent::new(KeyCode::Enter, mods)));
            assert!(
                matches!(&fx[..], [Effect::SendMessage { text, steer, .. }] if text == "x" && *steer == want),
                "{fx:?}"
            );
        }
    }

    #[test]
    fn a_backend_without_a_capability_hides_its_commands() {
        let mut m = sample_model();
        m.transcripts
            .insert("T1".into(), vec![user(1, "first", false)]);
        press(&mut m, "enter");
        assert!(commands::enabled(&m, "task.rewind"));
        assert!(commands::enabled(&m, "task.fork"));
        assert!(commands::enabled(&m, "task.set_effort"));
        let t = m.tasks.get_mut("T1").unwrap();
        t.harness = Some("codex".into());
        t.capabilities = Some(Box::new(orochi_core::HarnessCapabilities::none()));
        for id in [
            "task.rewind",
            "task.fork",
            "task.background",
            "task.set_effort",
        ] {
            assert!(!commands::enabled(&m, id), "{id}");
        }
        // Mode and model stay; `/rewind` is then plain text for the agent.
        assert!(commands::enabled(&m, "task.set_mode"));
        assert!(commands::enabled(&m, "task.set_model"));
        assert!(!commands::supported(&m, "T1", "task.rewind"));
        assert!(commands::supported(&m, "T1", "task.set_mode"));
    }

    #[test]
    fn rewind_and_fork_pick_a_message_from_the_palette() {
        let mut m = sample_model();
        let said = |seq| {
            entry(
                seq,
                json!({"type": "assistant_text", "message_id": "m", "text": "ok", "partial": false}),
            )
        };
        m.transcripts.insert(
            "T1".into(),
            vec![
                user(1, "first", false),
                said(2),
                user(3, "\n second line one \nmore", false),
                said(4),
                entry(
                    5,
                    json!({"type": "rewind", "from_seq": 3, "to_seq": 4, "turn": 1, "code": false}),
                ),
                user(6, "third", false),
                user(7, "held", true),
            ],
        );
        // Not without an open task.
        assert!(!commands::enabled(&m, "task.rewind"));
        press(&mut m, "enter");
        // A held message blocks rewinding.
        assert!(!commands::enabled(&m, "task.rewind"));
        m.transcripts.get_mut("T1").unwrap().pop();
        assert!(commands::enabled(&m, "task.rewind"));
        // Rewind lists live points newest first, then asks what to restore.
        press(&mut m, "space z");
        let Some(Overlay::Palette(st)) = &m.overlay else {
            panic!("{:?}", m.overlay)
        };
        let items = m.palette_items(st.mode, &st.query);
        let labels: Vec<_> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, ["third", "first"]);
        assert_eq!(items[0].action, PaletteAction::RewindTo(6));
        press(&mut m, "enter");
        let Some(Overlay::Palette(st)) = &m.overlay else {
            panic!()
        };
        assert_eq!(st.mode, PaletteMode::RewindHow(6));
        assert_eq!(m.palette_items(st.mode, &st.query).len(), 3);
        let fx = press(&mut m, "tab enter");
        assert!(
            matches!(&fx[..], [Effect::Rewind { task, seq: 6, restore: orochi_core::RewindRestore::Conversation }] if task == "T1"),
            "{fx:?}"
        );
        assert!(m.overlay.is_none());
        // Fork also offers now and the rewound message.
        press(&mut m, "space F");
        let Some(Overlay::Palette(st)) = &m.overlay else {
            panic!()
        };
        let items = m.palette_items(st.mode, &st.query);
        let labels: Vec<_> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, ["From now", "third", "second line one", "first"]);
        // Numbered oldest first (rewound ones too), with when; rewound ones marked.
        assert!(items[1].detail.starts_with("#3 · "), "{}", items[1].detail);
        assert!(
            items[2].detail.starts_with("↶ #2 · "),
            "{}",
            items[2].detail
        );
        assert!(items[3].detail.starts_with("#1 · "), "{}", items[3].detail);
        let fx = press(&mut m, "tab tab enter");
        assert!(
            matches!(&fx[..], [Effect::Fork { task, seq: Some(3) }] if task == "T1"),
            "{fx:?}"
        );
        // `/rewind` and `/fork` in the message input open the same pickers, never sent.
        press(&mut m, "i");
        type_text(&mut m, "/rewind");
        let fx = press(&mut m, "enter");
        assert!(fx.is_empty(), "{fx:?}");
        assert!(
            matches!(&m.overlay, Some(Overlay::Palette(st)) if st.mode == PaletteMode::Rewind),
            "{:?}",
            m.overlay
        );
        // Not while the agent runs; forking still works.
        m.tasks.get_mut("T1").unwrap().agent_state = Some(orochi_core::AgentState::Running);
        assert!(!commands::enabled(&m, "task.rewind"));
        assert!(commands::enabled(&m, "task.fork"));
        press(&mut m, "esc i");
        type_text(&mut m, "/rewind");
        let fx = press(&mut m, "enter");
        assert!(fx.is_empty(), "{fx:?}");
        assert!(matches!(&m.overlay, Some(Overlay::Input(st)) if st.buf == "/rewind"));
        m.overlay = None;
        m.composers.remove("T1");
        press(&mut m, "i");
        type_text(&mut m, " /fork ");
        let fx = press(&mut m, "enter");
        assert!(fx.is_empty(), "{fx:?}");
        assert!(matches!(&m.overlay, Some(Overlay::Palette(st)) if st.mode == PaletteMode::Fork));
        assert!(!m.composers.contains_key("T1"));
    }

    #[test]
    fn esc_in_message_input_when_idle_just_leaves() {
        let mut m = sample_model();
        m.tasks.get_mut("T1").unwrap().agent_state = Some(orochi_core::AgentState::Idle);
        press(&mut m, "enter i");
        let fx = press(&mut m, "esc");
        assert!(fx.is_empty() && m.overlay.is_none());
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
        press(&mut m, "g t");
        assert_eq!(
            m.rows().iter().filter(|r| r.target.is_some()).count(),
            1,
            "filter persists across views"
        );
        press(&mut m, "esc");
        assert!(m.list.filter.is_empty());
        assert!(m.rows().iter().filter(|r| r.target.is_some()).count() >= 3);
        // esc inside the filter input also clears it.
        press(&mut m, "/");
        type_text(&mut m, "zzz");
        press(&mut m, "esc");
        assert!(m.list.filter.is_empty() && m.overlay.is_none());
    }

    #[test]
    fn profile_command_switches_profile() {
        let mut m = sample_model();
        let items = m.palette_items(PaletteMode::Commands, "profile");
        assert!(items.is_empty(), "{items:?}");
        m.opts.profiles = vec!["local".into(), "devbox".into()];
        let items = m.palette_items(PaletteMode::Commands, "devbox");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].label, "Switch to profile: devbox");
        assert_eq!(
            items[0].action,
            PaletteAction::Command("profile.open:devbox".into())
        );
        let mut fx = vec![];
        m.overlay = Some(Overlay::Help { scroll: 0 });
        run_command(&mut m, "profile.open:devbox", &mut fx);
        assert!(matches!(&fx[..], [Effect::SwitchProfile(p)] if p == "devbox"));
        assert!(m.overlay.is_none());
        // The current profile is not a target.
        let mut fx = vec![];
        run_command(&mut m, "profile.open:local", &mut fx);
        assert!(fx.is_empty());
    }

    #[test]
    fn palette_commands_tasks_prs() {
        let mut m = sample_model();
        press(&mut m, "space space");
        assert!(matches!(m.overlay, Some(Overlay::Palette(_))));
        type_text(&mut m, ">go to repos");
        let items = m.palette_items(PaletteMode::All, ">go to repos");
        assert_eq!(items[0].action, PaletteAction::Command("view.repos".into()));
        press(&mut m, "enter");
        assert_eq!(m.list.view, ListView::Repos);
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
        let fx = cmd(&mut m, "author.mute");
        assert!(
            matches!(&fx[..], [Effect::SetTags { login, tags }] if login == "alice" && tags.len() == 2)
        );
        let fx = cmd(&mut m, "author.watch");
        assert!(
            matches!(&fx[..], [Effect::SetTags { tags, .. }] if tags.is_empty()),
            "watch toggled off"
        );
        press(&mut m, "space s");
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
    fn setting_picker_sets_and_clears_task_settings() {
        use crate::settings::SettingField;
        let mut m = sample_model();
        // Open the first task (an inbox row for T1).
        press(&mut m, "enter");
        assert!(matches!(m.screen, Screen::Task(_)), "task screen open");
        press(&mut m, "space m");
        let Some(Overlay::Setting(st)) = &m.overlay else {
            panic!("picker should be open")
        };
        assert_eq!(st.field, SettingField::Mode);
        let tid = st.task.clone();
        // Fallback list: 0 Default, 1 manual, 2 acceptEdits, 3 plan, 4 auto.
        let fx = press(&mut m, "4");
        assert!(matches!(
            &fx[..],
            [Effect::SetSetting { task, field: SettingField::Mode, value: Some(v) }]
                if *task == tid && v == "auto"
        ));
        assert!(m.overlay.is_none());
        // The default row clears.
        press(&mut m, "space E");
        let fx = press(&mut m, "0");
        assert!(matches!(
            &fx[..],
            [Effect::SetSetting {
                field: SettingField::Effort,
                value: None,
                ..
            }]
        ));
        // Model: "Other..." opens free text; bad names are refused, good ones sent.
        press(&mut m, "space M");
        for _ in 0..8 {
            press(&mut m, "j");
        }
        press(&mut m, "enter");
        assert!(matches!(&m.overlay, Some(Overlay::Setting(s)) if s.typing.is_some()));
        for c in "claude-x".chars() {
            press(&mut m, &c.to_string());
        }
        let fx = press(&mut m, "enter");
        assert!(matches!(
            &fx[..],
            [Effect::SetSetting { value: Some(v), .. }] if v == "claude-x"
        ));
        // Bypass is listed but cannot be picked without the config opt-in.
        press(&mut m, "space m");
        let fx = press(&mut m, "6");
        assert!(fx.is_empty());
        assert!(matches!(m.overlay, Some(Overlay::Setting(_))));
    }

    #[test]
    fn picking_an_openai_model_while_codex_is_signed_out_says_so() {
        use crate::settings::SettingField;
        let mut m = sample_model();
        codex_sign_in_hint(&mut m, SettingField::Model, Some("gpt-5"));
        assert!(m.toast.is_none(), "signed in or unknown: no hint");
        m.codex_signed_out = true;
        codex_sign_in_hint(&mut m, SettingField::Model, Some("claude-x"));
        codex_sign_in_hint(&mut m, SettingField::Effort, Some("gpt-5"));
        assert!(m.toast.is_none());
        codex_sign_in_hint(&mut m, SettingField::Model, Some("gpt-5"));
        assert!(m.toast.as_ref().unwrap().text.contains("codex login"));
        // The status event and the read both set the flag.
        let mut st = orochi_core::codex_auth::CodexAuthStatus {
            available: true,
            ..Default::default()
        };
        update(&mut m, Msg::CodexAuth(st.clone()));
        assert!(m.codex_signed_out);
        st.logged_in = true;
        update(&mut m, Msg::CodexAuth(st));
        assert!(!m.codex_signed_out);
    }

    #[test]
    fn rename_task_with_ctrl_r_and_space_r() {
        let mut m = sample_model();
        press(&mut m, "enter");
        let Screen::Task(p) = &m.screen else {
            panic!("task screen open")
        };
        let tid = p.id.clone();
        let old = m.task(&tid).unwrap().task.title.clone();
        // space r opens a one-line input prefilled with the title; esc cancels.
        press(&mut m, "space r");
        assert!(matches!(
            &m.overlay,
            Some(Overlay::Input(InputState { kind: InputKind::Rename { task }, buf })) if *task == tid && *buf == old
        ));
        assert!(press(&mut m, "esc").is_empty());
        assert!(m.overlay.is_none());
        assert_eq!(m.task(&tid).unwrap().task.title, old);
        // ctrl-r: ctrl-r inside the rename input does nothing; empty is refused and stays open.
        press(&mut m, "space r");
        assert!(matches!(&m.overlay, Some(Overlay::Input(_))));
        press(&mut m, "ctrl-r");
        assert!(matches!(
            &m.overlay,
            Some(Overlay::Input(InputState {
                kind: InputKind::Rename { .. },
                ..
            }))
        ));
        press(&mut m, "ctrl-u");
        assert!(press(&mut m, "enter").is_empty());
        assert!(matches!(&m.overlay, Some(Overlay::Input(_))), "stays open");
        assert!(m.toast.as_ref().is_some_and(|t| t.error));
        type_text(&mut m, "  Better name ");
        let fx = press(&mut m, "enter");
        assert!(m.overlay.is_none());
        assert!(matches!(
            &fx[..],
            [Effect::Rename { task, title, prev }] if *task == tid && title == "Better name" && *prev == old
        ));
        assert_eq!(m.task(&tid).unwrap().task.title, "Better name");
        // A refused rename is rolled back.
        update(
            &mut m,
            Msg::RenameFailed {
                task: tid.clone(),
                attempted: "Better name".into(),
                prev: old.clone(),
                message: "nope".into(),
            },
        );
        assert_eq!(m.task(&tid).unwrap().task.title, old);
        // Unchanged title: nothing to send.
        press(&mut m, "space r");
        assert!(press(&mut m, "enter").is_empty());
        assert!(m.overlay.is_none());
        // From the composer, ctrl-r keeps the draft and switches to rename.
        press(&mut m, "i");
        type_text(&mut m, "draft msg");
        press(&mut m, "ctrl-r");
        assert!(matches!(
            &m.overlay,
            Some(Overlay::Input(InputState {
                kind: InputKind::Rename { .. },
                ..
            }))
        ));
        assert_eq!(m.composers.get(&tid).map(String::as_str), Some("draft msg"));
        // space R is the repo finder now.
        press(&mut m, "esc");
        press(&mut m, "n");
        assert!(matches!(
            &m.overlay,
            Some(Overlay::Palette(PaletteState {
                mode: PaletteMode::Repos,
                ..
            }))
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
                web_build: None,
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

    fn finish(m: &mut Model, id: &str, archived: bool) {
        let t = m.tasks.get_mut(id).unwrap();
        t.task.done_at = Some("2026-11-05T11:30:00Z".parse().unwrap());
        t.task.slot_id = None;
        if archived {
            t.task.archived_at = Some("2026-11-05T11:40:00Z".parse().unwrap());
        }
    }

    #[test]
    fn delete_refuses_active_tasks_but_archive_finishes_them() {
        let mut m = sample_model();
        press(&mut m, "enter");
        let fx = cmd(&mut m, "task.delete");
        assert!(fx.is_empty(), "delete is not offered while active: {fx:?}");
        let fx = press(&mut m, "space A");
        assert!(matches!(&fx[..], [Effect::Archive { force: false, .. }]));
    }

    #[test]
    fn archive_unarchive_and_delete_preview_effects() {
        let mut m = sample_model();
        finish(&mut m, "T1", false);
        press(&mut m, "enter");
        let fx = press(&mut m, "space A");
        assert!(
            matches!(&fx[..], [Effect::Archive { task: t, force: false, branch: None, .. }] if t == "T1")
        );
        let fx = cmd(&mut m, "task.delete");
        assert!(matches!(&fx[..], [Effect::DeletePreview(t)] if t == "T1"));
        finish(&mut m, "T1", true);
        // `space A` toggles: an archived task is unarchived.
        let fx = press(&mut m, "space A");
        assert!(matches!(&fx[..], [Effect::Unarchive(t)] if t == "T1"));
        let fx = cmd(&mut m, "task.unarchive");
        assert!(matches!(&fx[..], [Effect::Unarchive(t)] if t == "T1"));
        // archived tasks are not offered "archive" again
        assert!(!crate::commands::enabled(&m, "task.archive"));
        assert!(crate::commands::enabled(&m, "task.unarchive"));
    }

    fn summary(branch: serde_json::Value) -> orochi_core::TaskDeleteSummary {
        serde_json::from_value(json!({
            "task_id": "T1", "title": "Fix flaky test", "dry_run": true, "sessions": 1, "turns": 2,
            "transcript_entries": 40, "comments": 3, "permissions": 1,
            "snapshot_refs": 2, "branch": branch, "audit_kept": true
        }))
        .unwrap()
    }

    #[test]
    fn delete_confirm_shows_summary_and_needs_y() {
        let mut m = sample_model();
        finish(&mut m, "T1", false);
        let kept = json!({"name": "me/T1", "action": "kept", "reason": "has unpushed commits"});
        update(&mut m, Msg::DeletePreview(Box::new(summary(kept))));
        let Some(Overlay::Confirm { title, lines, .. }) = &m.overlay else {
            panic!("no confirm overlay")
        };
        assert!(title.contains("Fix flaky test"));
        let text = lines.join("\n");
        assert!(text.contains("40 transcript entries"), "{text}");
        assert!(
            text.contains("kept branch me/T1 (has unpushed commits)"),
            "{text}"
        );
        // Enter does not delete
        let fx = press(&mut m, "enter");
        assert!(fx.is_empty());
        assert!(matches!(m.overlay, Some(Overlay::Confirm { .. })));
        let fx = press(&mut m, "y");
        assert!(matches!(&fx[..], [Effect::Delete(t)] if t == "T1"));
        assert!(m.overlay.is_none());
        // esc cancels
        update(
            &mut m,
            Msg::DeletePreview(Box::new(summary(
                json!({"name": null, "action": "none", "reason": null}),
            ))),
        );
        let fx = press(&mut m, "esc");
        assert!(fx.is_empty() && m.overlay.is_none());
    }

    #[test]
    fn delete_lines_lists_deleted_branch_under_removed() {
        let s = summary(
            json!({"name": "me/x", "action": "deleted", "reason": "merged into origin/main"}),
        );
        let lines = delete_lines(&s);
        let stays = lines.iter().position(|l| l == "Stays:").unwrap();
        let gone = lines
            .iter()
            .position(|l| l.contains("local branch me/x (merged into origin/main)"))
            .unwrap();
        assert!(gone < stays);
        assert!(!lines.iter().any(|l| l.contains("kept branch")));
    }

    #[test]
    fn archived_tasks_hidden_until_toggled() {
        let mut m = sample_model();
        finish(&mut m, "T3", true);
        finish(&mut m, "T2", false);
        press(&mut m, "g t");
        let titles = |m: &Model| m.rows().iter().map(|r| r.title.clone()).collect::<Vec<_>>();
        assert!(!titles(&m).iter().any(|t| t.contains("Refactor config")));
        let fx = cmd(&mut m, "view.showArchived");
        assert!(matches!(&fx[..], [Effect::Refresh { archived: true, .. }]));
        assert!(titles(&m).iter().any(|t| t.contains("Refactor config")));
        let fx = cmd(&mut m, "view.showArchived");
        assert!(matches!(
            &fx[..],
            [Effect::Refresh {
                archived: false,
                ..
            }]
        ));
        assert!(!titles(&m).iter().any(|t| t.contains("Refactor config")));
    }

    #[test]
    fn removed_task_closes_its_pane() {
        let mut m = sample_model();
        press(&mut m, "enter");
        assert!(matches!(&m.screen, Screen::Task(p) if p.id == "T1"));
        update(
            &mut m,
            Msg::Server(Event::TaskRemoved {
                task_id: "T1".into(),
            }),
        );
        assert!(matches!(m.screen, Screen::List));
    }

    #[test]
    fn transcript_merge_replaces_by_seq() {
        let mk = |seq, text: &str| TranscriptEntry {
            seq,
            task_id: "T1".into(),
            session_id: None,
            ts: orochi_core::now(),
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
                pin: None,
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

    // ---- M2 line comments ----

    use crate::review::tests::comment as mkc;

    fn diff_model() -> Model {
        let mut m = sample_model();
        press(&mut m, "enter 2");
        update(
            &mut m,
            Msg::Diff {
                task: "T1".into(),
                mode: DiffMode::Whole,
                pin: None,
                result: Ok(crate::diff::tests::sample()),
            },
        );
        m
    }

    fn add_comment(m: &mut Model, c: Comment) {
        update(m, Msg::Server(Event::CommentCreated { comment: c }));
    }

    fn cursor(m: &Model) -> Option<Stop> {
        m.task_pane().unwrap().diff.cursor.clone()
    }

    fn render_of(m: &Model) -> &DiffRender {
        match &m.task_pane().unwrap().diff.state {
            DiffState::Ready { render, .. } => render,
            _ => panic!("diff not ready"),
        }
    }

    fn ctrl_enter(m: &mut Model) -> Vec<Effect> {
        update(
            m,
            Msg::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL)),
        )
    }

    #[test]
    fn opening_a_task_loads_its_comments_and_events_keep_them_live() {
        let mut m = sample_model();
        let fx = press(&mut m, "enter");
        assert!(fx
            .iter()
            .any(|e| matches!(e, Effect::LoadComments { task } if task == "T1")));
        add_comment(
            &mut m,
            mkc("c1", "a.rs", CommentSide::New, 1, 1, CommentStatus::Pending),
        );
        assert_eq!(m.pending_comments("T1").len(), 1);
        let mut c2 = mkc("c1", "a.rs", CommentSide::New, 1, 1, CommentStatus::Sent);
        c2.sent_in_turn = Some(3);
        update(&mut m, Msg::Server(Event::CommentUpdated { comment: c2 }));
        assert_eq!(m.comments_of("T1").len(), 1);
        assert!(m.pending_comments("T1").is_empty());
        update(
            &mut m,
            Msg::Server(Event::CommentDeleted {
                task_id: "T1".into(),
                comment_id: "c1".into(),
            }),
        );
        assert!(m.comments_of("T1").is_empty());
    }

    fn diff_changed(m: &mut Model) -> Vec<Effect> {
        update(
            m,
            Msg::Server(Event::DiffChanged {
                task_id: "T1".into(),
            }),
        )
    }

    fn reloads(fx: &[Effect]) -> bool {
        fx.iter().any(|e| matches!(e, Effect::LoadDiff { .. }))
    }

    #[test]
    fn frozen_diff_holds_refreshes_until_unfrozen() {
        let mut m = diff_model();
        assert!(reloads(&diff_changed(&mut m)));
        // Freezing pins the view to the latest turn's snapshot (the sample task has 2 turns).
        let fx = press(&mut m, "f");
        assert!(
            matches!(
                &fx[..],
                [Effect::LoadDiff {
                    mode: DiffMode::Whole,
                    pin: Some(2),
                    ..
                }]
            ),
            "{fx:?}"
        );
        assert_eq!(
            DiffMode::Whole.refs_pinned(Some(2)),
            ("base".into(), "turn:2".into())
        );
        let d = &m.task_pane().unwrap().diff;
        assert!(d.frozen && d.pin() == Some(2));
        assert!(!reloads(&diff_changed(&mut m)));
        assert!(m.task_pane().unwrap().diff.pending);
        // A live answer that was in flight when freezing is dropped: only the pinned one lands.
        let late = |pin| Msg::Diff {
            task: "T1".into(),
            mode: DiffMode::Whole,
            pin,
            result: Ok(crate::diff::tests::sample()),
        };
        update(&mut m, late(None));
        assert!(m.task_pane().unwrap().diff.pending);
        // Unfreezing loads the live diff.
        let fx = press(&mut m, "f");
        assert!(
            matches!(&fx[..], [Effect::LoadDiff { pin: None, .. }]),
            "{fx:?}"
        );
        let d = &m.task_pane().unwrap().diff;
        assert!(!d.frozen && !d.pending && d.pin().is_none());
    }

    #[test]
    fn freeze_before_the_first_turn_holds_the_live_diff() {
        let mut m = diff_model();
        m.tasks.get_mut("T1").unwrap().turn_count = 0;
        assert!(!reloads(&press(&mut m, "f")));
        let d = &m.task_pane().unwrap().diff;
        assert!(d.frozen && d.pin().is_none());
        assert!(!reloads(&diff_changed(&mut m)));
        assert!(reloads(&press(&mut m, "f")));
    }

    #[test]
    fn since_frozen_unfreezes_to_the_changes_after_the_pinned_turn() {
        let mut m = diff_model();
        press(&mut m, "f");
        diff_changed(&mut m);
        let fx = press(&mut m, "F");
        assert!(
            matches!(
                &fx[..],
                [Effect::LoadDiff {
                    mode: DiffMode::Since(2),
                    pin: None,
                    ..
                }]
            ),
            "{fx:?}"
        );
        assert_eq!(DiffMode::Since(2).refs(), ("turn:2".into(), "live".into()));
        let d = &m.task_pane().unwrap().diff;
        assert!(!d.frozen && d.is_live());
        // Freezing there pins its live end to the latest turn, unless that would leave nothing.
        press(&mut m, "f");
        assert_eq!(m.task_pane().unwrap().diff.pin(), None);
    }

    #[test]
    fn composing_a_line_comment_holds_refreshes() {
        let mut m = diff_model();
        press(&mut m, "v c");
        assert!(matches!(&m.overlay, Some(Overlay::Input(_))));
        assert!(!reloads(&diff_changed(&mut m)));
        assert!(m.task_pane().unwrap().diff.pending);
    }

    #[test]
    fn select_a_range_and_comment_posts_anchor_and_quote() {
        let mut m = diff_model();
        assert_eq!(cursor(&m), None);
        // v starts line mode on the first visible line and anchors a selection there; j extends
        // along the new side (10 -> 11, skipping the deleted line).
        press(&mut m, "v j");
        let p = m.task_pane().unwrap();
        assert!(p.diff.select.is_some());
        assert!(
            matches!(&cursor(&m), Some(Stop::Line(a)) if a.line == 11 && a.side == CommentSide::New)
        );
        assert_eq!(m.scopes()[0], crate::keymap::Scope::Select);
        press(&mut m, "c");
        let Some(Overlay::Input(st)) = &m.overlay else {
            panic!("editor expected: {:?}", m.overlay)
        };
        let InputKind::Comment {
            task,
            anchor,
            quote,
            reply_to,
        } = &st.kind
        else {
            panic!()
        };
        assert_eq!(task, "T1");
        assert_eq!(
            (
                anchor.path.as_str(),
                anchor.start_line,
                anchor.end_line,
                anchor.side
            ),
            ("src/lib.rs", 10, 11, CommentSide::New)
        );
        assert_eq!((anchor.snapshot.as_str(), anchor.turn), ("live", None));
        assert_eq!(
            quote,
            &vec!["    let a = 1;".to_string(), "    new();".to_string()]
        );
        assert!(reply_to.is_none());
        // An empty comment does not send; text then enter does and closes the editor.
        assert!(press(&mut m, "enter").is_empty());
        assert!(m.overlay.is_some());
        type_text(&mut m, "use a typed error");
        let fx = press(&mut m, "enter");
        assert!(m.overlay.is_none());
        assert!(
            matches!(&fx[..], [Effect::CreateComment { task, body, reply_to: None, anchor, .. }]
            if task == "T1" && body == "use a typed error" && anchor.end_line == 11)
        );
        // the selection is consumed, line mode stays
        assert!(m.task_pane().unwrap().diff.select.is_none());
        assert!(cursor(&m).is_some());
    }

    #[test]
    fn deleted_lines_comment_on_the_old_side_and_selection_cannot_cross_sides() {
        let mut m = diff_model();
        press(&mut m, "c"); // cursor starts on new:10; single-line comment
        assert!(
            matches!(&m.overlay, Some(Overlay::Input(InputState { kind: InputKind::Comment { anchor, .. }, .. })) if anchor.start_line == 10)
        );
        press(&mut m, "esc"); // cancel editor
        assert!(m.overlay.is_none());
        press(&mut m, "j"); // old:11
        press(&mut m, "c");
        let Some(Overlay::Input(st)) = &m.overlay else {
            panic!()
        };
        let InputKind::Comment { anchor, quote, .. } = &st.kind else {
            panic!()
        };
        assert_eq!((anchor.side, anchor.start_line), (CommentSide::Old, 11));
        assert_eq!(quote, &vec!["    old();".to_string()]);
        press(&mut m, "esc v j"); // selection on the old side cannot extend (nothing contiguous)
        assert!(
            matches!(&cursor(&m), Some(Stop::Line(a)) if a.side == CommentSide::Old && a.line == 11)
        );
    }

    #[test]
    fn line_mode_keys_move_cursor_and_esc_leaves_it() {
        let mut m = diff_model();
        let fx = press(&mut m, "j"); // plain pager: scrolls, no cursor
        assert!(fx.is_empty() && cursor(&m).is_none());
        press(&mut m, "v"); // enter line mode (and start a selection)
        press(&mut m, "esc"); // first esc drops the selection
        assert!(m.task_pane().unwrap().diff.select.is_none() && cursor(&m).is_some());
        press(&mut m, "j j");
        assert!(
            matches!(cursor(&m), Some(Stop::Line(a)) if a.line == 11 && a.side == CommentSide::New)
        );
        press(&mut m, "g e");
        assert!(matches!(cursor(&m), Some(Stop::Line(a)) if a.path == "new.txt"));
        press(&mut m, "g g");
        assert!(
            matches!(cursor(&m), Some(Stop::Line(a)) if a.path == "src/lib.rs" && a.line == 10)
        );
        press(&mut m, "esc"); // second esc leaves line mode, third goes back
        assert!(cursor(&m).is_none() && matches!(m.screen, Screen::Task(_)));
        press(&mut m, "esc");
        assert!(matches!(m.screen, Screen::List));
    }

    #[test]
    fn comments_render_as_cards_and_reanchored_ones_follow_current_lines() {
        let mut m = diff_model();
        // Made on line 10, a later turn moved the quote to line 11.
        let mut moved = mkc(
            "c1",
            "src/lib.rs",
            CommentSide::New,
            10,
            10,
            CommentStatus::Sent,
        );
        moved.sent_in_turn = Some(1);
        moved.current_start_line = Some(11);
        moved.current_end_line = Some(11);
        add_comment(&mut m, moved);
        // Quote gone and nowhere in the diff: unplaced.
        let mut gone = mkc(
            "c2",
            "src/lib.rs",
            CommentSide::New,
            40,
            41,
            CommentStatus::Sent,
        );
        gone.sent_in_turn = Some(1);
        gone.outdated = true;
        gone.lines_changed_since_sent = true;
        gone.current_start_line = None;
        gone.current_end_line = None;
        add_comment(&mut m, gone);
        // Old-side comment sits under the deleted line.
        add_comment(
            &mut m,
            mkc(
                "c3",
                "src/lib.rs",
                CommentSide::Old,
                11,
                11,
                CommentStatus::Pending,
            ),
        );
        let r = render_of(&m);
        assert!(r.has_comments);
        let rows: Vec<(usize, Stop)> = r.stops.clone();
        let row = |s: &Stop| r.row_of(s).unwrap();
        let line = |side, n| {
            row(&Stop::Line(LineAnchor {
                path: "src/lib.rs".into(),
                side,
                line: n,
            }))
        };
        let card = |id: &str| row(&Stop::Comment(id.into()));
        assert_eq!(
            card("c1"),
            line(CommentSide::New, 11) + 1,
            "moved comment sits under line 11"
        );
        assert_eq!(card("c3"), line(CommentSide::Old, 11) + 1);
        assert!(
            card("c2") < line(CommentSide::New, 10),
            "unplaced comments come first: {rows:?}"
        );
        let text: Vec<String> = r
            .lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.to_string()).collect())
            .collect();
        assert!(
            text[card("c1")].contains("moved to 11"),
            "{}",
            text[card("c1")]
        );
        assert!(
            text[card("c2")].contains("outdated")
                && text[card("c2")].contains("code changed since sent")
        );
        assert!(text[card("c3")].contains("pending") && text[card("c3")].contains("(old)"));
        assert!(text.iter().any(|l| l.contains("unplaced comments (1)")));
        // gutter marker on the commented lines
        assert!(
            text[line(CommentSide::New, 11)].starts_with('●'),
            "{}",
            text[line(CommentSide::New, 11)]
        );
    }

    #[test]
    fn exact_snapshot_view_places_comments_at_their_original_lines() {
        let mut m = diff_model();
        let mut d = crate::diff::tests::sample();
        d.to = "turn:1".into(); // not the newest turn (T1 has 2)
        d.to_commit = Some("abc".into());
        let mut c = mkc(
            "c1",
            "src/lib.rs",
            CommentSide::New,
            10,
            10,
            CommentStatus::Pending,
        );
        c.anchor.snapshot = "abc".into();
        c.anchor.turn = Some(1);
        c.current_start_line = Some(11);
        c.current_end_line = Some(11);
        add_comment(&mut m, c.clone());
        let mut other = mkc(
            "c2",
            "src/lib.rs",
            CommentSide::New,
            11,
            11,
            CommentStatus::Pending,
        );
        other.anchor.snapshot = "zzz".into();
        add_comment(&mut m, other);
        if let Screen::Task(p) = &mut m.screen {
            p.diff.mode = DiffMode::Turn(1);
        }
        update(
            &mut m,
            Msg::Diff {
                task: "T1".into(),
                mode: DiffMode::Turn(1),
                pin: None,
                result: Ok(d),
            },
        );
        let r = render_of(&m);
        let line10 = r
            .row_of(&Stop::Line(LineAnchor {
                path: "src/lib.rs".into(),
                side: CommentSide::New,
                line: 10,
            }))
            .unwrap();
        assert_eq!(r.row_of(&Stop::Comment("c1".into())), Some(line10 + 1));
        assert_eq!(
            r.row_of(&Stop::Comment("c2".into())),
            None,
            "made on another snapshot: not shown here"
        );
        // a new comment made here records this snapshot and turn
        press(&mut m, "c");
        let Some(Overlay::Input(st)) = &m.overlay else {
            panic!()
        };
        let InputKind::Comment { anchor, .. } = &st.kind else {
            panic!()
        };
        assert_eq!((anchor.snapshot.as_str(), anchor.turn), ("abc", Some(1)));
    }

    #[test]
    fn comment_cards_have_their_own_keys() {
        let mut m = diff_model();
        add_comment(
            &mut m,
            mkc(
                "c1",
                "src/lib.rs",
                CommentSide::New,
                10,
                10,
                CommentStatus::Pending,
            ),
        );
        let mut sent = mkc(
            "c2",
            "src/lib.rs",
            CommentSide::New,
            11,
            11,
            CommentStatus::Sent,
        );
        sent.sent_in_turn = Some(1);
        add_comment(&mut m, sent);
        press(&mut m, "] c");
        assert_eq!(cursor(&m), Some(Stop::Comment("c1".into())));
        assert_eq!(m.scopes()[0], crate::keymap::Scope::Comment);
        // s sends just this one (a single steer), not snooze
        let fx = press(&mut m, "s");
        assert!(
            matches!(&fx[..], [Effect::SendComments { task, ids: Some(ids), .. }] if task == "T1" && ids == &vec!["c1".to_string()])
        );
        // e edits with the current body
        press(&mut m, "e");
        let Some(Overlay::Input(st)) = &m.overlay else {
            panic!()
        };
        assert!(matches!(&st.kind, InputKind::CommentEdit { id, .. } if id == "c1"));
        assert_eq!(st.buf, "body c1");
        type_text(&mut m, "!");
        let fx = press(&mut m, "enter");
        assert!(
            matches!(&fx[..], [Effect::UpdateComment { id, body: Some(b), status: None, .. }] if id == "c1" && b == "body c1!")
        );
        // r resolves, then reopens a resolved one
        let fx = press(&mut m, "r");
        assert!(matches!(
            &fx[..],
            [Effect::UpdateComment {
                status: Some(CommentStatus::Resolved),
                ..
            }]
        ));
        // dd deletes a pending comment
        let fx = press(&mut m, "d d");
        assert!(matches!(&fx[..], [Effect::DeleteComment { id, .. }] if id == "c1"));
        // R replies: new comment on the same lines quoting the same code
        press(&mut m, "R");
        let Some(Overlay::Input(st)) = &m.overlay else {
            panic!()
        };
        let InputKind::Comment {
            reply_to,
            anchor,
            quote,
            ..
        } = &st.kind
        else {
            panic!()
        };
        assert_eq!(reply_to.as_deref(), Some("c1"));
        assert_eq!((anchor.start_line, quote.len()), (10, 1));
        press(&mut m, "esc");
        // next comment is the sent one: it cannot be sent, edited or deleted, only resolved/replied
        press(&mut m, "] c");
        assert_eq!(cursor(&m), Some(Stop::Comment("c2".into())));
        assert!(press(&mut m, "s").is_empty());
        assert!(press(&mut m, "e").is_empty() && m.overlay.is_none());
        assert!(press(&mut m, "d d").is_empty());
        let fx = press(&mut m, "r");
        assert!(matches!(
            &fx[..],
            [Effect::UpdateComment {
                status: Some(CommentStatus::Resolved),
                ..
            }]
        ));
        // and back
        press(&mut m, "[ c");
        assert_eq!(cursor(&m), Some(Stop::Comment("c1".into())));
        press(&mut m, "[ c");
        assert_eq!(
            cursor(&m),
            Some(Stop::Comment("c1".into())),
            "no earlier comment"
        );
    }

    #[test]
    fn tray_note_and_send_all_use_the_send_endpoint() {
        let mut m = diff_model();
        for (id, line) in [("c1", 11), ("c2", 10)] {
            add_comment(
                &mut m,
                mkc(
                    id,
                    "src/lib.rs",
                    CommentSide::New,
                    line,
                    line,
                    CommentStatus::Pending,
                ),
            );
        }
        assert!(cmd(&mut m, "comments.send").len() == 1); // sends without opening the tray
        press(&mut m, "space n");
        type_text(&mut m, "also add a test");
        press(&mut m, "enter");
        assert_eq!(m.comment_notes.get("T1").unwrap(), "also add a test");
        let fx = cmd(&mut m, "comments.send");
        assert!(
            matches!(&fx[..], [Effect::SendComments { ids: None, note, task }] if note == "also add a test" && task == "T1")
        );
        let fx = ctrl_enter(&mut m);
        assert!(matches!(&fx[..], [Effect::SendComments { ids: None, .. }]));
        update(&mut m, Msg::NoteSent("T1".into()));
        assert!(!m.comment_notes.contains_key("T1"));
        // tray: list in send order, preview is the shared composer's output
        press(&mut m, "space c");
        assert!(matches!(m.overlay, Some(Overlay::Tray { .. })));
        press(&mut m, "j p");
        assert!(matches!(
            m.overlay,
            Some(Overlay::Tray {
                sel: 1,
                preview: true
            })
        ));
        let fx = press(&mut m, "S");
        assert!(matches!(&fx[..], [Effect::SendComments { ids: None, .. }]));
        assert!(m.overlay.is_none());
        // d in the tray deletes the selected pending comment
        press(&mut m, "space c");
        let fx = press(&mut m, "d");
        assert!(
            matches!(&fx[..], [Effect::DeleteComment { id, .. }] if id == "c2"),
            "{fx:?}"
        ); // line 10 sorts first
    }

    #[test]
    fn nothing_pending_means_send_and_note_do_nothing() {
        let mut m = diff_model();
        assert!(cmd(&mut m, "comments.send").is_empty());
        press(&mut m, "space n");
        assert!(m.overlay.is_none());
        press(&mut m, "space c");
        assert!(
            matches!(m.overlay, Some(Overlay::Tray { .. })),
            "tray opens even when empty"
        );
    }

    #[test]
    fn tray_enter_jumps_to_the_comment_in_the_diff() {
        let mut m = sample_model();
        press(&mut m, "enter");
        add_comment(
            &mut m,
            mkc(
                "c1",
                "src/lib.rs",
                CommentSide::New,
                11,
                11,
                CommentStatus::Pending,
            ),
        );
        // transcript tab, diff not loaded: the jump loads it and lands once it arrives
        press(&mut m, "space c");
        let fx = press(&mut m, "enter");
        assert!(matches!(
            &fx[..],
            [Effect::LoadDiff {
                mode: DiffMode::Whole,
                ..
            }]
        ));
        assert_eq!(m.task_pane().unwrap().tab, Tab::Diff);
        update(
            &mut m,
            Msg::Diff {
                task: "T1".into(),
                mode: DiffMode::Whole,
                pin: None,
                result: Ok(crate::diff::tests::sample()),
            },
        );
        assert_eq!(cursor(&m), Some(Stop::Comment("c1".into())));
        assert!(m.task_pane().unwrap().diff.jump.is_none());
    }

    #[test]
    fn comment_events_for_other_tasks_do_not_touch_the_open_layout() {
        let mut m = diff_model();
        press(&mut m, "v");
        let mut c = mkc(
            "x",
            "src/lib.rs",
            CommentSide::New,
            10,
            10,
            CommentStatus::Pending,
        );
        c.task_id = "T2".into();
        add_comment(&mut m, c);
        assert!(!render_of(&m).has_comments);
        assert!(cursor(&m).is_some());
    }

    #[test]
    fn a_cursor_on_a_vanished_card_is_dropped() {
        let mut m = diff_model();
        add_comment(
            &mut m,
            mkc(
                "c1",
                "src/lib.rs",
                CommentSide::New,
                10,
                10,
                CommentStatus::Pending,
            ),
        );
        press(&mut m, "] c");
        assert!(cursor(&m).is_some());
        update(
            &mut m,
            Msg::Server(Event::CommentDeleted {
                task_id: "T1".into(),
                comment_id: "c1".into(),
            }),
        );
        assert!(cursor(&m).is_none());
        assert_eq!(m.scopes()[0], crate::keymap::Scope::Diff);
    }

    #[test]
    fn external_renderer_is_used_only_for_plain_viewing() {
        let mut m = diff_model();
        let delta = DiffRender {
            lines: vec![ratatui::text::Line::raw("delta output")],
            ..Default::default()
        };
        update(
            &mut m,
            Msg::DiffRendered {
                task: "T1".into(),
                mode: DiffMode::Whole,
                render: delta,
            },
        );
        assert_eq!(m.task_pane().unwrap().diff.shown().unwrap().lines.len(), 1);
        press(&mut m, "v"); // line mode needs the built-in layout
        assert!(m.task_pane().unwrap().diff.shown().unwrap().lines.len() > 1);
        press(&mut m, "esc esc");
        assert_eq!(m.task_pane().unwrap().diff.shown().unwrap().lines.len(), 1);
        add_comment(
            &mut m,
            mkc(
                "c1",
                "src/lib.rs",
                CommentSide::New,
                10,
                10,
                CommentStatus::Pending,
            ),
        );
        assert!(
            m.task_pane().unwrap().diff.shown().unwrap().lines.len() > 1,
            "comments force the built-in layout"
        );
    }

    // ---- M4 rules view ----

    fn rule_json(name: &str, enabled: bool, error: Option<&str>) -> RuleView {
        serde_json::from_value(json!({
            "name": name, "enabled": enabled, "file_enabled": true, "overridden": !enabled, "on": "ReviewRequested",
            "when": {"author_tag": "watch"}, "do": {"start_task": {"kind": "review"}}, "max_per_hour": 5,
            "error": error, "warnings": [], "fired_last_hour": 1, "last_fired_at": "2026-11-05T11:50:00Z"
        }))
        .unwrap()
    }

    fn firing_json(id: i64, task: Option<&str>) -> RuleFiring {
        serde_json::from_value(json!({
            "id": id, "rule": "pre-review", "event": "ReviewRequested",
            "pr": {"forge": "github", "owner": "acme", "repo": "widgets", "number": 42}, "head_sha": null,
            "outcome": "fired", "action": "start_task", "task_id": task, "detail": "started review task",
            "at": "2026-11-05T11:55:00Z"
        }))
        .unwrap()
    }

    fn rules_model() -> Model {
        let mut m = sample_model();
        let fx = press(&mut m, "g u");
        assert!(matches!(&fx[..], [Effect::LoadRules]));
        update(
            &mut m,
            Msg::Rules {
                rules: vec![
                    rule_json("pre-review", true, None),
                    rule_json("broken", false, Some("unknown key")),
                ],
                status: Some(RulesStatus {
                    path: "/c/rules.toml".into(),
                    rule_count: 2,
                    ..Default::default()
                }),
                firings: Some(vec![firing_json(2, Some("T1")), firing_json(1, None)]),
            },
        );
        m
    }

    #[test]
    fn rules_view_lists_rules_then_firings() {
        let m = rules_model();
        assert_eq!(m.list.view, ListView::Rules);
        let rows = m.rows();
        let titles: Vec<&str> = rows.iter().map(|r| r.title.as_str()).collect();
        assert!(titles[0].starts_with("Rules (2)"));
        assert_eq!(titles[1], "pre-review");
        assert_eq!(titles[3], "Recent firings (2)");
        assert_eq!(rows[1].badge, "on");
        assert_eq!(rows[2].badge, "invalid");
        assert!(rows[4].title.contains("started review task") && rows[4].badge == "fired");
        assert!(matches!(m.cursor_target(), Some(Target::Rule(n)) if n == "pre-review"));
        assert!(m.focused_rule().is_some());
    }

    #[test]
    fn toggling_rules_and_reload_go_through_the_api_effects() {
        let mut m = rules_model();
        let fx = press(&mut m, "e");
        assert!(
            matches!(&fx[..], [Effect::ToggleRule { name, enabled: false }] if name == "pre-review")
        );
        // enter toggles too (disabled -> enabled after the server answers)
        update(
            &mut m,
            Msg::RuleUpdated(rule_json("pre-review", false, None)),
        );
        let fx = press(&mut m, "enter");
        assert!(matches!(
            &fx[..],
            [Effect::ToggleRule { enabled: true, .. }]
        ));
        // an invalid rule cannot be enabled
        press(&mut m, "j");
        let fx = press(&mut m, "e");
        assert!(fx.is_empty());
        assert!(m
            .toast
            .as_ref()
            .is_some_and(|t| t.error && t.text.contains("invalid")));
        let fx = press(&mut m, "R");
        assert!(matches!(&fx[..], [Effect::ReloadRules]));
        assert!(
            !m.rules
                .iter()
                .find(|r| r.name == "pre-review")
                .unwrap()
                .enabled
        );
    }

    #[test]
    fn firings_open_their_task_and_live_firings_prepend() {
        let mut m = rules_model();
        press(&mut m, "j j"); // first firing row (headers are skipped)
        assert!(matches!(m.cursor_target(), Some(Target::Firing(2))));
        let fx = press(&mut m, "enter");
        assert!(matches!(&m.screen, Screen::Task(p) if p.id == "T1"));
        assert!(fx
            .iter()
            .any(|e| matches!(e, Effect::LoadTranscript { .. })));
        press(&mut m, "esc");
        press(&mut m, "j");
        assert!(matches!(m.cursor_target(), Some(Target::Firing(1))));
        press(&mut m, "enter");
        assert!(
            matches!(m.screen, Screen::List),
            "no open task: stays in the list"
        );
        let fx = update(
            &mut m,
            Msg::Server(Event::RuleFired {
                firing: firing_json(3, None),
            }),
        );
        assert_eq!(m.firings[0].id, 3);
        assert!(matches!(&fx[..], [Effect::LoadRules]));
    }

    #[test]
    fn empty_rules_view_and_status_error() {
        let mut m = sample_model();
        press(&mut m, "g u");
        assert!(m.rows().is_empty());
        update(
            &mut m,
            Msg::Rules {
                rules: vec![],
                status: Some(RulesStatus {
                    error: Some("bad toml".into()),
                    ..Default::default()
                }),
                firings: Some(vec![]),
            },
        );
        assert!(m.rows()[0].title.contains("bad toml"));
    }

    #[test]
    fn rules_keys_do_not_leak_into_other_views() {
        let mut m = rules_model();
        press(&mut m, "g i");
        assert!(press(&mut m, "e").is_empty());
        assert!(press(&mut m, "R").is_empty());
    }
}

#[cfg(test)]
mod shell_tests {
    use super::tests::{press, sample_model, type_text};
    use super::*;
    use crate::model::Model;
    use serde_json::json;

    fn shell_entry(seq: u64, run_id: &str, status: &str, output: &str) -> TranscriptEntry {
        serde_json::from_value(json!({
            "seq": seq, "task_id": "T1", "session_id": null, "ts": "2026-11-05T12:00:00Z",
            "type": "shell_run", "run_id": run_id, "command": "cargo test", "cwd": "/w",
            "status": status, "started_at": "2026-11-05T12:00:00Z",
            "finished_at": if status == "running" { serde_json::Value::Null } else { json!("2026-11-05T12:00:02Z") },
            "exit_code": if status == "exited" { json!(1) } else { serde_json::Value::Null },
            "signal": null, "output": output, "output_bytes": output.len(), "omitted_bytes": 0
        }))
        .unwrap()
    }

    fn with_runs(m: &mut Model) {
        m.transcripts.insert(
            "T1".into(),
            vec![
                shell_entry(1, "A", "exited", "boom\n"),
                shell_entry(2, "B", "running", ""),
            ],
        );
    }

    #[test]
    fn shell_command_detection() {
        assert_eq!(shell_command("!ls -la"), Some("ls -la"));
        assert_eq!(shell_command("  ! git status "), Some("git status"));
        assert_eq!(shell_command("!"), Some(""));
        assert_eq!(shell_command("hi !ls"), None);
    }

    #[test]
    fn bang_message_runs_a_shell_command_instead_of_messaging_the_agent() {
        let mut m = sample_model();
        press(&mut m, "enter i");
        type_text(&mut m, "!git status");
        let fx = press(&mut m, "enter");
        assert!(
            matches!(&fx[..], [Effect::RunShell { task, command }] if task == "T1" && command == "git status"),
            "{fx:?}"
        );
        assert!(m.overlay.is_none() && m.composers.is_empty());
        // A bare `!` runs nothing and keeps the input open.
        press(&mut m, "i");
        type_text(&mut m, "!");
        assert!(press(&mut m, "enter").is_empty());
        assert!(matches!(m.overlay, Some(Overlay::Input(_))));
    }

    #[test]
    fn send_last_puts_the_run_in_the_composer_and_stop_kills_running_ones() {
        let mut m = sample_model();
        press(&mut m, "enter");
        assert!(!crate::commands::enabled(&m, "shell.send_last"));
        with_runs(&mut m);
        assert!(crate::commands::enabled(&m, "shell.send_last"));
        assert!(crate::commands::enabled(&m, "shell.stop"));
        m.composers.insert("T1".into(), "look:".into());
        let mut fx = vec![];
        run_command(&mut m, "shell.send_last", &mut fx);
        let Some(Overlay::Input(st)) = &m.overlay else {
            panic!("composer not open")
        };
        assert_eq!(
            st.buf,
            "look:\n\n```console\n$ cargo test\nboom\n[exit 1]\n```"
        );
        m.overlay = None;
        let mut fx = vec![];
        run_command(&mut m, "shell.stop", &mut fx);
        assert!(
            matches!(&fx[..], [Effect::KillShell { task, run_id }] if task == "T1" && run_id == "B"),
            "{fx:?}"
        );
    }

    #[test]
    fn live_output_is_applied_to_the_run() {
        let mut m = sample_model();
        with_runs(&mut m);
        update(
            &mut m,
            Msg::Server(Event::ShellOutput {
                task_id: "T1".into(),
                seq: 2,
                run_id: "B".into(),
                offset: 0,
                data: "ok\n".into(),
                output_bytes: 3,
            }),
        );
        let TranscriptKind::ShellRun(r) = &m.transcripts["T1"][1].kind else {
            panic!()
        };
        assert_eq!(r.output, "ok\n");
    }
}

/// The host's Codex is installed but signed out.
fn codex_signed_out(s: &orochi_core::codex_auth::CodexAuthStatus) -> bool {
    s.available && !s.logged_in && s.error.is_none()
}

/// Picking an OpenAI model while the host's Codex is signed out: say so. The TUI has no login
/// dialog, so it points at the web UI's (and `codex login` on the host).
fn codex_sign_in_hint(m: &mut Model, field: crate::settings::SettingField, model: Option<&str>) {
    if field == crate::settings::SettingField::Model
        && m.codex_signed_out
        && model.is_some_and(|v| orochi_core::models::vendor_of(v) == orochi_core::Vendor::OpenAi)
    {
        m.set_toast(
            "Codex isn't signed in: sign in from the web UI's Codex login or run `codex login` on the host",
            true,
        );
    }
}
