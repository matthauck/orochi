//! TUI state: server mirror, UI state and the derived queries over them. No IO, no rendering.

use crate::commands;
use crate::diff::{DiffData, DiffRender};
use crate::fuzzy;
use crate::keymap::{default_bindings, Binding, Scope, SequenceMatcher};
use crate::review::{self, LineAnchor, Stop};
use orochi_core::event::TaskView;
use orochi_core::*;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListView {
    Inbox,
    Tasks,
    Prs,
    Repos,
    Rules,
}

impl ListView {
    pub const ALL: [ListView; 5] = [
        ListView::Inbox,
        ListView::Tasks,
        ListView::Prs,
        ListView::Repos,
        ListView::Rules,
    ];
    pub fn title(self) -> &'static str {
        match self {
            ListView::Inbox => "Inbox",
            ListView::Tasks => "Tasks",
            ListView::Prs => "PRs",
            ListView::Repos => "Repos",
            ListView::Rules => "Rules",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|v| v.title().eq_ignore_ascii_case(s))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Target {
    Task(String),
    Pr(PrKey),
    /// A rule by name (Rules view).
    Rule(String),
    /// A rule firing by id (Rules view).
    Firing(i64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Plain,
    Me,
    Agent,
    Ok,
    Warn,
    Err,
    Dim,
    /// A merged PR (purple, as on GitHub).
    Merged,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub header: bool,
    /// A selectable, collapsible section header (key `teammates` / `others`).
    pub section: Option<&'static str>,
    pub target: Option<Target>,
    pub title: String,
    /// Quiet second line (repo, branch, author...), without the age.
    pub meta: String,
    /// Time since the thing last needed attention; shown at the right of the title.
    pub age: String,
    /// The one status word of the row.
    pub badge: String,
    pub tone: Tone,
    pub indent: u8,
}

impl Row {
    fn header(title: impl Into<String>) -> Self {
        Row {
            header: true,
            section: None,
            target: None,
            title: title.into(),
            meta: String::new(),
            age: String::new(),
            badge: String::new(),
            tone: Tone::Dim,
            indent: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Conn {
    Connecting,
    Live,
    Down(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Transcript,
    Diff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffMode {
    Whole,
    Seen,
    Turn(u32),
    /// Everything since turn `n`'s snapshot (`F` leaves a freeze at `n` for this).
    Since(u32),
}

impl DiffMode {
    pub fn refs(self) -> (String, String) {
        match self {
            DiffMode::Whole => ("base".into(), "live".into()),
            DiffMode::Seen => ("seen".into(), "live".into()),
            DiffMode::Turn(n) => (format!("turn:{}", n.saturating_sub(1)), format!("turn:{n}")),
            DiffMode::Since(n) => (format!("turn:{n}"), "live".into()),
        }
    }
    /// The refs to fetch: `live` becomes turn `pin`'s snapshot while a freeze pins the view (see [`DiffPane::pin`]).
    pub fn refs_pinned(self, pin: Option<u32>) -> (String, String) {
        let (from, to) = self.refs();
        match pin {
            Some(n) if to == "live" => (from, format!("turn:{n}")),
            _ => (from, to),
        }
    }
    pub fn label(self) -> String {
        match self {
            DiffMode::Whole => "base → live".into(),
            DiffMode::Seen => "since I looked".into(),
            DiffMode::Turn(n) => format!("turn {n}"),
            DiffMode::Since(n) => format!("since turn {n}"),
        }
    }
}

#[derive(Debug, Clone)]
pub enum DiffState {
    NotLoaded,
    Loading,
    Error(String),
    Ready { data: DiffData, render: DiffRender },
}

#[derive(Debug, Clone)]
pub struct DiffPane {
    pub mode: DiffMode,
    pub state: DiffState,
    pub scroll: usize,
    /// `delta` rendering of the same data (plain viewing only: it has no line cursor or comments).
    pub delta: Option<DiffRender>,
    /// Line mode: where the cursor rests. `None` = plain pager (j/k scroll).
    pub cursor: Option<Stop>,
    /// Start of a line selection; the cursor is its head.
    pub select: Option<LineAnchor>,
    /// A comment to land the cursor on once the diff is (re)loaded.
    pub jump: Option<String>,
    /// Freeze (`f`): live `DiffChanged` refreshes are held back so the lines don't move under the reader.
    pub frozen: bool,
    /// The turn a freeze pinned the view to (the latest snapshot when frozen; `None` = none yet, so the
    /// loaded live diff is held instead).
    pub frozen_at: Option<u32>,
    /// A refresh was held back (frozen, or a line comment was being written).
    pub pending: bool,
}

impl DiffPane {
    /// Live views (the only ones that change under the reader).
    pub fn is_live(&self) -> bool {
        matches!(
            self.mode,
            DiffMode::Whole | DiffMode::Seen | DiffMode::Since(_)
        )
    }

    /// The turn a frozen live view is pinned to: its snapshot stands in for `live`. `None` when not frozen, with
    /// no snapshot yet, or for a since-turn view that starts at or after that turn (it would be empty).
    pub fn pin(&self) -> Option<u32> {
        let n = self.frozen_at.filter(|_| self.frozen && self.is_live())?;
        match self.mode {
            DiffMode::Since(from) if from >= n => None,
            _ => Some(n),
        }
    }

    /// The render on screen: `delta` for plain viewing, the built-in one (cursor, comments) otherwise.
    pub fn shown(&self) -> Option<&DiffRender> {
        let DiffState::Ready { render, .. } = &self.state else {
            return None;
        };
        match &self.delta {
            Some(d) if self.cursor.is_none() && !render.has_comments => Some(d),
            _ => Some(render),
        }
    }

    pub fn shows_delta(&self) -> bool {
        matches!(self.state, DiffState::Ready { .. })
            && self.delta.is_some()
            && self.cursor.is_none()
            && matches!(&self.state, DiffState::Ready { render, .. } if !render.has_comments)
    }

    /// Rows (inclusive) covered by the current selection, if any.
    pub fn selection(&self) -> Option<(LineAnchor, LineAnchor)> {
        match (&self.select, &self.cursor) {
            (Some(a), Some(Stop::Line(h))) => Some((a.clone(), h.clone())),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TaskPane {
    pub id: String,
    pub tab: Tab,
    pub scroll: usize,
    /// Stick to the newest transcript entry.
    pub follow: bool,
    pub expand_tools: bool,
    pub diff: DiffPane,
}

impl TaskPane {
    pub fn new(id: &str) -> Self {
        Self {
            id: id.into(),
            tab: Tab::Transcript,
            scroll: 0,
            follow: true,
            expand_tools: false,
            diff: DiffPane {
                mode: DiffMode::Whole,
                state: DiffState::NotLoaded,
                scroll: 0,
                delta: None,
                cursor: None,
                select: None,
                jump: None,
                frozen: false,
                frozen_at: None,
                pending: false,
            },
        }
    }
}

#[derive(Debug, Clone)]
pub enum Screen {
    List,
    Task(Box<TaskPane>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteMode {
    All,
    Commands,
    Tasks,
    Repos,
    Prs,
    /// Rewind the open task: pick the message to go back to before.
    Rewind,
    /// Rewind to before message `seq`: pick what to restore.
    RewindHow(u64),
    /// Fork the open task: pick the message to fork before (or now).
    Fork,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PaletteState {
    pub mode: PaletteMode,
    pub query: String,
    pub sel: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PaletteAction {
    Command(String),
    Task(String),
    Repo(String),
    Pr(PrKey),
    /// Pick what to restore for a rewind to before `seq`.
    RewindTo(u64),
    Rewind {
        task: String,
        seq: u64,
        restore: orochi_core::RewindRestore,
    },
    Fork {
        task: String,
        seq: Option<u64>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct PaletteItem {
    pub label: String,
    pub detail: String,
    pub source: &'static str,
    pub action: PaletteAction,
    pub hl: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum InputKind {
    Message(String),
    /// A new line comment (or a reply) on the quoted lines.
    Comment {
        task: String,
        anchor: orochi_core::CommentAnchor,
        quote: Vec<String>,
        reply_to: Option<String>,
    },
    /// Edit the body of a pending comment.
    CommentEdit {
        task: String,
        id: String,
    },
    /// The overall note sent with the pending comments.
    CommentNote(String),
    NewTask {
        repo_id: String,
        repo_name: String,
    },
    /// Rename a task (the buffer starts as the current title).
    Rename {
        task: String,
    },
    /// The remote URL of a repo to add (Repos view, `space a`).
    AddRepo,
    Filter,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InputState {
    pub kind: InputKind,
    pub buf: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnoozeChoice {
    Hour,
    FourHours,
    Tomorrow,
    UntilActivity,
    Clear,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ConfirmAction {
    /// Archive with `force`, passing on the branch answer (`delete` / `keep`) and the open
    /// follow-ups answer given so far.
    ForceArchive(String, Option<String>, bool),
    /// The task's branch is not merged: `d` deletes it, `k` / Enter keeps it, then archive.
    ArchiveBranch {
        task: String,
        force: bool,
        follow_ups: bool,
    },
    /// The task's report has open follow-ups: archive anyway (`allow_open_follow_ups`)?
    ArchiveFollowUps {
        task: String,
        force: bool,
        branch: Option<String>,
    },
    /// Permanently delete a done / archived task (the dry-run summary is in the overlay).
    DeleteTask(String),
    /// Remove me from a PR's requested reviewers.
    DeclineReview(PrKey),
    /// Remove one of my requested teams (slug) from a PR's requested reviewers.
    RemoveTeamRequest(PrKey, String),
    /// Several of my teams are requested: digit keys pick which one to remove (no further confirm).
    PickTeamRequest(PrKey, Vec<String>),
}

/// The mode / model / effort picker overlay.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingPicker {
    pub field: crate::settings::SettingField,
    pub task: String,
    pub sel: usize,
    /// Typing a free-text model name (the "Other…" row).
    pub typing: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Overlay {
    Setting(SettingPicker),
    Palette(PaletteState),
    Help {
        scroll: usize,
    },
    Input(InputState),
    Pr(PrKey),
    Snooze(Target),
    /// Pending-comments tray of the open task.
    Tray {
        sel: usize,
        preview: bool,
    },
    Confirm {
        title: String,
        lines: Vec<String>,
        action: ConfirmAction,
    },
    /// Answer form for an `AskUserQuestion` prompt.
    Question(crate::question::QuestionState),
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub text: String,
    pub error: bool,
    pub ttl: u32,
}

#[derive(Debug, Clone, Default)]
pub struct Opts {
    /// `delta` found on PATH: pipe diffs through it.
    pub delta: bool,
    /// Web client base for `w` deep links.
    pub web_base: String,
    /// `notify.desktop`: write an OSC 9 desktop notification for every daemon notification.
    pub desktop_notify: bool,
    /// Current profile (`local` or empty = this machine's daemon).
    pub profile: String,
    /// Every profile name, the current one included.
    pub profiles: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ListState {
    pub view: ListView,
    pub cursor: usize,
    pub filter: String,
    /// List archived tasks too (fetches `archived=all`).
    pub show_archived: bool,
    /// Group the Tasks and PRs views by repo (`view.groupByRepo`).
    pub group_by_repo: bool,
    /// Collapsed inbox sections (`teammates`, `others`); in memory only.
    pub collapsed: std::collections::HashSet<&'static str>,
}

/// Presentation state that is not part of the server mirror: pane split, animation clock.
#[derive(Debug, Clone, Default)]
pub struct UiState {
    /// `<` / `>`: columns added to (or taken from) the list pane's default width.
    pub list_adjust: i16,
    /// `ctrl-b`: collapse the split (list full width, or the open task full width).
    pub list_hidden: bool,
    /// Counts 100 ms ticks: spinner frame, toast fade.
    pub frame: u64,
    /// First visible list row. Written by the renderer as the cursor moves (stateful-widget
    /// style) so scrolling is minimal instead of re-centering on every key.
    pub list_top: std::cell::Cell<usize>,
    /// Tasks whose transcript was already requested for the preview pane.
    pub preview_requested: std::collections::HashSet<String>,
}

/// `GET /api/rules/status` (docs/api-m4.md).
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
pub struct RulesStatus {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub loaded_at: Option<Timestamp>,
    #[serde(default)]
    pub rule_count: usize,
    #[serde(default)]
    pub error: Option<String>,
}

pub struct Model {
    pub tasks: HashMap<String, TaskView>,
    pub repos: Vec<Repo>,
    pub slots: HashMap<String, Slot>,
    pub inbox: Vec<InboxItem>,
    pub prs: Vec<PrView>,
    pub permissions: Vec<PendingPermission>,
    /// Forge sync state (top bar), from the snapshot and `forge_status` events.
    pub forges: Vec<ForgeStatus>,
    /// Line comments per task (loaded when a task opens, kept live by events).
    pub comments: HashMap<String, Vec<Comment>>,
    /// Overall note per task, sent with the pending comments.
    pub comment_notes: HashMap<String, String>,
    pub rules: Vec<RuleView>,
    pub rules_status: Option<RulesStatus>,
    pub firings: Vec<RuleFiring>,
    pub rules_loaded: bool,
    pub transcripts: HashMap<String, Vec<TranscriptEntry>>,
    pub composers: HashMap<String, String>,
    /// Tasks where Esc in the message input already sent an interrupt (the next Esc leaves the input).
    pub interrupt_sent: std::collections::HashSet<String>,
    pub conn: Conn,
    pub server_version: Option<String>,
    pub loaded: bool,
    pub list: ListState,
    pub ui: UiState,
    pub screen: Screen,
    pub overlay: Option<Overlay>,
    /// `GET /api/options` (allowed modes / efforts / suggested models / defaults).
    pub options: Option<serde_json::Value>,
    /// Plan-limit windows per vendor (`GET /api/usage`, then `plan_limits` events).
    pub limits: std::collections::HashMap<orochi_core::Vendor, orochi_core::PlanLimits>,
    /// `GET /api/usage` was asked for.
    pub usage_requested: bool,
    /// `GET /api/codex/auth` was asked for.
    pub codex_auth_requested: bool,
    /// The host has Codex but it is not signed in (picking an OpenAI model then says so).
    pub codex_signed_out: bool,
    pub bindings: Vec<Binding>,
    pub matcher: SequenceMatcher,
    pub pending_ticks: u32,
    pub toast: Option<Toast>,
    pub size: (u16, u16),
    pub opts: Opts,
    pub now: Timestamp,
    pub inbox_dirty: bool,
    pub quit: bool,
}

impl Model {
    pub fn new(opts: Opts) -> Self {
        let bindings = default_bindings();
        Self {
            tasks: HashMap::new(),
            repos: vec![],
            slots: HashMap::new(),
            inbox: vec![],
            prs: vec![],
            permissions: vec![],
            forges: vec![],
            comments: HashMap::new(),
            comment_notes: HashMap::new(),
            rules: vec![],
            rules_status: None,
            firings: vec![],
            rules_loaded: false,
            transcripts: HashMap::new(),
            composers: HashMap::new(),
            interrupt_sent: Default::default(),
            conn: Conn::Connecting,
            server_version: None,
            loaded: false,
            list: ListState {
                view: ListView::Inbox,
                cursor: 0,
                filter: String::new(),
                show_archived: false,
                group_by_repo: false,
                collapsed: Default::default(),
            },
            ui: UiState::default(),
            screen: Screen::List,
            overlay: None,
            options: None,
            limits: Default::default(),
            usage_requested: false,
            codex_auth_requested: false,
            codex_signed_out: false,
            matcher: SequenceMatcher::new(bindings.clone()),
            bindings,
            pending_ticks: 0,
            toast: None,
            size: (120, 40),
            opts,
            now: orochi_core::now(),
            inbox_dirty: false,
            quit: false,
        }
    }

    pub fn task(&self, id: &str) -> Option<&TaskView> {
        self.tasks.get(id)
    }

    pub fn task_pane(&self) -> Option<&TaskPane> {
        match &self.screen {
            Screen::Task(p) => Some(p),
            Screen::List => None,
        }
    }

    pub fn pr(&self, key: &PrKey) -> Option<&PrView> {
        self.prs.iter().find(|p| pr_key(p) == *key)
    }

    /// The PR linked to a task (`PrView.task_ids`), if the forge has reported one.
    pub fn pr_for_task(&self, task: &str) -> Option<&PrView> {
        self.prs
            .iter()
            .find(|p| p.task_ids.iter().any(|t| t.as_str() == task))
    }

    /// The PR `pr.forge` opens: the focused PR, or the PR linked to the focused task.
    pub fn pr_target(&self) -> Option<PrKey> {
        match self.focus_target()? {
            Target::Pr(k) => Some(k),
            Target::Task(t) => self.pr_for_task(&t).map(pr_key),
            _ => None,
        }
    }

    /// The PR the PR-only commands (`space a` / `space v`) act on: only when the list cursor is on a
    /// PR row. An open task's linked PR does not count (the web client needs the PR tab for that).
    pub fn pr_in_context(&self) -> Option<&PrView> {
        match (&self.screen, self.cursor_target()?) {
            (Screen::List, Target::Pr(k)) => self.pr(&k),
            _ => None,
        }
    }

    /// The open PR the review-removal commands act on (same target as `pr.forge`).
    pub fn pr_for_review_removal(&self) -> Option<&PrView> {
        let k = self.pr_target()?;
        self.pr(&k)
            .filter(|p| p.pr.state == orochi_core::PrState::Open)
    }

    pub fn permissions_for(&self, task: &str) -> Vec<&PendingPermission> {
        self.permissions
            .iter()
            .filter(|p| p.task_id.as_str() == task)
            .collect()
    }

    /// `task_badge`, except a task waiting only on agent questions "has a question".
    pub fn badge_for(&self, t: &TaskView) -> (String, Tone) {
        let b = task_badge(t);
        if b.0 == "approve" {
            let perms = self.permissions_for(t.task.id.as_str());
            if !perms.is_empty()
                && perms
                    .iter()
                    .all(|p| crate::question::is_question_tool(&p.tool))
            {
                return ("has a question".into(), Tone::Warn);
            }
        }
        b
    }

    /// Inbox items shown by default (drafts are hidden unless the filter asks for `is:draft`).
    pub fn inbox_count(&self) -> usize {
        self.inbox.iter().filter(|i| !i.draft).count()
    }

    /// The list filter, split into terms and fuzzy text.
    pub fn filter(&self) -> ListFilter {
        ListFilter::parse(&self.list.filter)
    }

    /// Fetch archived tasks too: the View toggle, or `is:archived` in the filter.
    pub fn wants_archived(&self) -> bool {
        self.list.show_archived || self.filter().has("archived", false)
    }

    /// Is this task on my own work (no PR, or a PR I authored), rather than on someone else's
    /// PR? Decided by the linked PR's author (my role, or my login on its forge); without a
    /// mirrored PR, review tasks count as others'.
    pub fn task_is_mine(&self, t: &TaskView) -> bool {
        if let Some(p) = self.pr_for_task(t.task.id.as_str()) {
            if p.pr.my_role == PrRole::Author {
                return true;
            }
            let me = self
                .forges
                .iter()
                .find(|f| f.id == p.pr.forge)
                .and_then(|f| f.me.as_deref());
            return me.is_some_and(|me| me.eq_ignore_ascii_case(&p.pr.author));
        }
        t.task.kind != TaskKind::Review
    }

    /// The thing commands act on: the open task, else the list cursor.
    pub fn focus_target(&self) -> Option<Target> {
        match &self.screen {
            Screen::Task(p) => Some(Target::Task(p.id.clone())),
            Screen::List => self.cursor_target(),
        }
    }

    pub fn cursor_target(&self) -> Option<Target> {
        self.rows()
            .get(self.list.cursor)
            .and_then(|r| r.target.clone())
    }

    /// The pending permission `y`/`x` act on.
    pub fn focused_permission(&self) -> Option<&PendingPermission> {
        let task = match self.focus_target()? {
            Target::Task(t) => t,
            _ => return None,
        };
        if matches!(self.screen, Screen::List) {
            // Prefer the one the inbox row names.
            if let Some(Target::Task(_)) = self.cursor_target() {
                if let Some(item) = self.inbox_item_at_cursor() {
                    if let Some(pid) = &item.permission_id {
                        return self.permissions.iter().find(|p| &p.id == pid);
                    }
                }
            }
        }
        self.permissions_for(&task).into_iter().next()
    }

    fn inbox_item_at_cursor(&self) -> Option<&InboxItem> {
        if !matches!(self.list.view, ListView::Inbox | ListView::Tasks)
            || !matches!(self.screen, Screen::List)
        {
            return None;
        }
        let row = self.rows().get(self.list.cursor)?.clone();
        let t = row.target?;
        self.inbox
            .iter()
            .find(|i| inbox_target(i).as_ref() == Some(&t) && i.title == row.title)
    }

    /// Author of the PR under the cursor (for watch / mute / priority).
    pub fn focused_author(&self) -> Option<(String, Vec<PersonTag>)> {
        let Target::Pr(k) = self.focus_target()? else {
            return None;
        };
        let p = self.pr(&k)?;
        Some((p.pr.author.clone(), p.author_tags.clone()))
    }

    pub fn comments_of(&self, task: &str) -> &[Comment] {
        self.comments.get(task).map_or(&[], Vec::as_slice)
    }

    pub fn pending_comments(&self, task: &str) -> Vec<Comment> {
        review::pending_sorted(self.comments_of(task))
    }

    /// The comment card under the diff cursor.
    pub fn focused_comment(&self) -> Option<&Comment> {
        let p = self.task_pane()?;
        if p.tab != Tab::Diff {
            return None;
        }
        match &p.diff.cursor {
            Some(Stop::Comment(id)) => self.comments_of(&p.id).iter().find(|c| c.id.as_str() == id),
            _ => None,
        }
    }

    /// The rule under the list cursor (Rules view).
    pub fn focused_rule(&self) -> Option<&RuleView> {
        if self.list.view != ListView::Rules || !matches!(self.screen, Screen::List) {
            return None;
        }
        match self.cursor_target() {
            Some(Target::Rule(n)) => self.rules.iter().find(|r| r.name == n),
            _ => None,
        }
    }

    /// Scopes live right now, most specific first.
    pub fn scopes(&self) -> Vec<Scope> {
        let mut s = vec![];
        match &self.screen {
            Screen::List => {
                if self.list.view == ListView::Rules {
                    s.push(Scope::Rules);
                }
                if self.list.view == ListView::Repos {
                    s.push(Scope::Repos);
                }
                s.push(Scope::List);
            }
            Screen::Task(p) => {
                if p.tab == Tab::Diff {
                    match &p.diff.cursor {
                        Some(Stop::Comment(_)) => {
                            s.push(Scope::Comment);
                            s.push(Scope::Select);
                        }
                        Some(Stop::Line(_)) => s.push(Scope::Select),
                        None => {}
                    }
                    s.push(Scope::Diff);
                }
                s.push(Scope::Pane);
            }
        }
        s
    }

    pub fn slot_path_of(&self, task: &str) -> Option<std::path::PathBuf> {
        let slot = self.task(task)?.task.slot_id.as_ref()?;
        self.slots.get(slot.as_str()).map(|s| s.path.clone())
    }

    pub fn web_url(&self, t: &Target) -> String {
        let base = self.opts.web_base.trim_end_matches('/');
        match t {
            Target::Task(id) => format!("{base}/#/task/{id}"),
            Target::Pr(k) => format!(
                "{base}/#/pr/{}/{}/{}/{}",
                k.forge, k.owner, k.repo, k.number
            ),
            Target::Rule(_) | Target::Firing(_) => format!("{base}/#/rules"),
        }
    }

    /// Screen geometry for the current size and state.
    pub fn geometry(&self) -> crate::layout::Geometry {
        self.geometry_in(ratatui::layout::Rect::new(0, 0, self.size.0, self.size.1))
    }

    /// The same for an explicit screen area (the renderer's own).
    pub fn geometry_in(&self, area: ratatui::layout::Rect) -> crate::layout::Geometry {
        crate::layout::geometry(
            area,
            self.ui.list_adjust,
            self.ui.list_hidden,
            matches!(self.screen, Screen::Task(_)),
        )
    }

    /// Width available to the detail pane's content (transcript / diff).
    pub fn detail_width(&self) -> u16 {
        self.geometry().detail.map_or(self.size.0, |r| r.width)
    }

    /// Lines available to the detail pane's scrolling content (below the task header).
    pub fn detail_body_height(&self) -> usize {
        let g = self.geometry();
        let h = g.detail.map_or(g.body.height, |r| r.height) as usize;
        let perms = match &self.screen {
            Screen::Task(p) => crate::ui::perm_lines(self.permissions_for(&p.id).len()),
            Screen::List => 0,
        };
        let bar = match &self.screen {
            Screen::Task(p) if p.tab == Tab::Diff => 1,
            _ => 0,
        };
        h.saturating_sub(crate::ui::TASK_HEADER_H as usize + perms + bar)
            .max(3)
    }

    pub fn set_toast(&mut self, text: impl Into<String>, error: bool) {
        self.toast = Some(Toast {
            text: text.into(),
            error,
            ttl: if error { 50 } else { 25 },
        });
    }

    // ---- list rows ----

    pub fn rows(&self) -> Vec<Row> {
        let mut groups = match self.list.view {
            ListView::Inbox => self.inbox_groups(),
            ListView::Tasks => self.task_groups(),
            ListView::Prs => self.pr_groups(),
            ListView::Repos => self.repo_groups(),
            ListView::Rules => self.rule_groups(),
        };
        let f = self.filter();
        if !f.text.is_empty() {
            for (_, rows) in groups.iter_mut() {
                rows.retain(|r| {
                    r.section.is_some()
                        || fuzzy::fuzzy(&f.text, &format!("{} {} {}", r.title, r.meta, r.badge))
                            .is_some()
                });
            }
            // Tree repo headers with no match drop out; other headers too.
            groups.retain(|(_, rows)| rows.iter().any(|r| r.section.is_none()));
        }
        let mut out = vec![];
        for (h, rows) in groups {
            if let Some(h) = h {
                out.push(Row::header(h));
            }
            out.extend(rows);
        }
        out
    }

    fn age(&self, ts: Timestamp) -> String {
        human_age((self.now - ts).num_seconds())
    }

    fn task_row(&self, t: &TaskView, indent: u8) -> Row {
        let (badge, tone) = self.badge_for(t);
        let mut meta = vec![];
        let mut title = t.task.title.as_str();
        if let Some(n) = t.task.pr_number {
            // "Review owner/repo#42: Fix it" -> "Fix it", with "review of repo#42" in the meta.
            title = strip_pr_ref(title, n);
            let what = if t.task.kind == TaskKind::Review {
                "review of"
            } else {
                "PR"
            };
            let repo = if indent == 0 {
                t.repo_name.clone().unwrap_or_default()
            } else {
                String::new()
            };
            meta.push(format!("{what} {repo}#{n}"));
        } else if indent == 0 {
            if let Some(r) = &t.repo_name {
                meta.push(r.clone());
            }
        }
        if let Some(b) = &t.task.branch {
            if indent > 0 {
                meta.push(b.clone());
            }
        }
        if let Some(sw) = t.activity.summary() {
            meta.push(format!("⧗ {sw}"));
        }
        let age = self.age(t.waiting_since.unwrap_or(t.task.updated_at));
        Row {
            header: false,
            section: None,
            target: Some(Target::Task(t.task.id.0.clone())),
            title: title.to_string(),
            meta: meta.join(" · "),
            age,
            badge,
            tone,
            indent,
        }
    }

    fn visible_tasks(&self) -> Vec<&TaskView> {
        let f = self.filter();
        let only_archived = f.has("archived", false);
        let no_archived = f.has("archived", true);
        let mut v: Vec<&TaskView> = self
            .tasks
            .values()
            .filter(|t| {
                let archived = t.task.archived_at.is_some();
                if only_archived {
                    archived
                } else if archived {
                    self.list.show_archived && !no_archived
                } else {
                    true
                }
            })
            .filter(|t| {
                let mine = self.task_is_mine(t);
                let reject = (f.has("mine", false) && !mine)
                    || (f.has("others", false) && mine)
                    || (f.has("mine", true) && mine)
                    || (f.has("others", true) && !mine);
                !reject
            })
            .collect();
        v.sort_by(|a, b| {
            b.task
                .updated_at
                .cmp(&a.task.updated_at)
                .then(a.task.id.cmp(&b.task.id))
        });
        v
    }

    fn inbox_groups(&self) -> Vec<(Option<String>, Vec<Row>)> {
        let mut groups: Vec<(InboxGroup, Vec<Row>)> = vec![];
        let mut team_rows: Vec<(&'static str, Vec<Row>)> = vec![];
        // Drafts are hidden unless the filter asks for them (`is:draft`, then only drafts).
        let drafts = self.filter().has("draft", false);
        for it in self.inbox.iter().filter(|i| i.draft == drafts) {
            let target = inbox_target(it);
            let (badge, tone) = inbox_badge(it);
            let mut meta = vec![];
            if let Some(p) = &it.pr {
                meta.push(p.to_string());
            } else if let Some(t) = it.task_id.as_ref().and_then(|id| self.task(id.as_str())) {
                if let Some(r) = &t.repo_name {
                    meta.push(r.clone());
                }
            }
            if let Some(a) = &it.author {
                meta.push(format!("@{a}"));
            }
            if !it.teams.is_empty() {
                meta.push(
                    it.teams
                        .iter()
                        .map(|t| format!("team/{t}"))
                        .collect::<Vec<_>>()
                        .join(" "),
                );
            }
            let row = Row {
                header: false,
                section: None,
                target,
                title: match &it.pr {
                    Some(p) => strip_pr_ref(&it.title, p.number).to_string(),
                    None => it.title.clone(),
                },
                meta: meta.join(" · "),
                age: self.age(it.since),
                badge,
                tone,
                indent: 0,
            };
            if it.group == InboxGroup::TeamReviewRequests {
                let (key, _) = team_section(it);
                match team_rows.iter_mut().find(|(k, _)| *k == key) {
                    Some((_, rows)) => rows.push(row),
                    None => team_rows.push((key, vec![row])),
                }
                continue;
            }
            match groups.iter_mut().find(|(g, _)| *g == it.group) {
                Some((_, rows)) => rows.push(row),
                None => groups.push((it.group, vec![row])),
            }
        }
        groups.sort_by_key(|(g, _)| *g);
        let mut out: Vec<(Option<String>, Vec<Row>)> = vec![];
        let mut team_done = false;
        let push_team = |out: &mut Vec<(Option<String>, Vec<Row>)>| {
            // "From your teammates" first, then "Team requests"; each header toggles.
            for key in ["teammates", "others"] {
                let Some((_, rows)) = team_rows.iter().find(|(k, _)| *k == key) else {
                    continue;
                };
                let title = if key == "teammates" {
                    "From your teammates"
                } else {
                    "Team requests"
                };
                let collapsed = self.list.filter.is_empty() && self.list.collapsed.contains(key);
                let mut head = Row::header(format!(
                    "{} {title} ({})",
                    if collapsed { "▸" } else { "▾" },
                    rows.len()
                ));
                head.header = false;
                head.section = Some(key);
                let mut v = vec![head];
                if !collapsed {
                    v.extend(rows.iter().cloned());
                }
                out.push((None, v));
            }
        };
        for (g, rows) in groups {
            if g > InboxGroup::TeamReviewRequests && !team_done {
                push_team(&mut out);
                team_done = true;
            }
            out.push((Some(format!("{} ({})", group_title(g), rows.len())), rows));
        }
        if !team_done {
            push_team(&mut out);
        }
        out
    }

    /// The section header under the cursor (inbox view).
    pub fn cursor_section(&self) -> Option<&'static str> {
        if self.list.view != ListView::Inbox || !matches!(self.screen, Screen::List) {
            return None;
        }
        self.rows().get(self.list.cursor).and_then(|r| r.section)
    }

    /// Collapse / expand an inbox or tasks section; the cursor stays on its header.
    pub fn toggle_section(&mut self, key: &'static str) {
        if !self.list.collapsed.remove(key) {
            self.list.collapsed.insert(key);
        }
        if let Some(i) = self.rows().iter().position(|r| r.section == Some(key)) {
            self.list.cursor = i;
        }
    }

    fn task_groups(&self) -> Vec<(Option<String>, Vec<Row>)> {
        let tasks = self.visible_tasks();
        if !self.list.group_by_repo {
            // Two collapsible sections: my own work, then work on other people's PRs.
            let mut out = vec![];
            for (key, title) in TASK_SECTIONS {
                let rows: Vec<Row> = tasks
                    .iter()
                    .filter(|t| self.task_is_mine(t) == (key == "tasks_mine"))
                    .map(|t| self.task_row(t, 0))
                    .collect();
                if rows.is_empty() {
                    continue;
                }
                let collapsed = self.list.filter.is_empty() && self.list.collapsed.contains(key);
                let mut head = Row::header(format!(
                    "{} {title} ({})",
                    if collapsed { "▸" } else { "▾" },
                    rows.len()
                ));
                head.header = false;
                head.section = Some(key);
                let mut v = vec![head];
                if !collapsed {
                    v.extend(rows);
                }
                out.push((None, v));
            }
            return out;
        }
        let mut repos: Vec<&Repo> = self.repos.iter().collect();
        repos.sort_by(|a, b| a.name.cmp(&b.name));
        repos
            .into_iter()
            .map(|r| {
                let rows: Vec<Row> = tasks
                    .iter()
                    .filter(|t| t.task.repo_id == r.id)
                    .map(|t| self.task_row(t, 1))
                    .collect();
                (Some(format!("{} ({})", r.name, rows.len())), rows)
            })
            .filter(|(_, rows)| !rows.is_empty())
            .collect()
    }

    fn pr_row(&self, p: &PrView, grouped: bool) -> Row {
        let (badge, tone) = match p.pr.state {
            orochi_core::PrState::Open if p.pr.draft => ("draft".to_string(), Tone::Dim),
            orochi_core::PrState::Open if p.pr.review_requested => ("review".into(), Tone::Me),
            orochi_core::PrState::Open => ("open".into(), Tone::Plain),
            orochi_core::PrState::Merged => ("merged".into(), Tone::Merged),
            _ => ("closed".into(), Tone::Dim),
        };
        let mut meta = vec![];
        if !grouped {
            meta.push(format!("{}/{}#{}", p.pr.owner, p.pr.repo, p.pr.number));
        } else {
            meta.push(format!("#{}", p.pr.number));
        }
        meta.push(format!("@{}", p.pr.author));
        Row {
            header: false,
            section: None,
            target: Some(Target::Pr(pr_key(p))),
            title: p.pr.title.clone(),
            meta: meta.join(" · "),
            age: self.age(p.pr.last_activity),
            badge,
            tone,
            indent: u8::from(grouped),
        }
    }

    fn pr_groups(&self) -> Vec<(Option<String>, Vec<Row>)> {
        let mut prs: Vec<&PrView> = self
            .prs
            .iter()
            .filter(|p| !p.snoozed && p.pr.state == orochi_core::PrState::Open)
            .filter(|p| {
                let f = self.filter();
                !((f.has("draft", false) && !p.pr.draft) || (f.has("draft", true) && p.pr.draft))
            })
            .collect();
        prs.sort_by_key(|a| std::cmp::Reverse(a.pr.last_activity));
        if !self.list.group_by_repo {
            return vec![(
                None,
                prs.into_iter().map(|p| self.pr_row(p, false)).collect(),
            )];
        }
        let mut names: Vec<String> = prs
            .iter()
            .map(|p| format!("{}/{}", p.pr.owner, p.pr.repo))
            .collect();
        names.sort();
        names.dedup();
        names
            .into_iter()
            .map(|n| {
                let rows: Vec<Row> = prs
                    .iter()
                    .filter(|p| format!("{}/{}", p.pr.owner, p.pr.repo) == n)
                    .map(|p| self.pr_row(p, true))
                    .collect();
                (Some(format!("{n} ({})", rows.len())), rows)
            })
            .collect()
    }

    fn repo_groups(&self) -> Vec<(Option<String>, Vec<Row>)> {
        let mut repos: Vec<&Repo> = self.repos.iter().collect();
        repos.sort_by(|a, b| a.name.cmp(&b.name));
        let tasks = self.visible_tasks();
        let rows = repos
            .into_iter()
            .map(|r| {
                let n = tasks.iter().filter(|t| t.task.repo_id == r.id).count();
                Row {
                    header: false,
                    section: None,
                    target: None,
                    title: r.name.clone(),
                    meta: format!("{n} task{}", if n == 1 { "" } else { "s" }),
                    age: String::new(),
                    badge: clone_label(r).unwrap_or_default(),
                    tone: Tone::Warn,
                    indent: 0,
                }
            })
            .collect();
        vec![(None, rows)]
    }

    fn rule_groups(&self) -> Vec<(Option<String>, Vec<Row>)> {
        let mut head = format!("Rules ({})", self.rules.len());
        if let Some(e) = self.rules_status.as_ref().and_then(|s| s.error.as_ref()) {
            head.push_str(&format!(" · last reload failed, previous rules kept: {e}"));
        }
        let rules = self
            .rules
            .iter()
            .map(|r| {
                let (badge, tone) = if r.error.is_some() {
                    ("invalid", Tone::Err)
                } else if r.enabled {
                    ("on", Tone::Ok)
                } else {
                    ("off", Tone::Dim)
                };
                let on = if r.builtin {
                    format!("{} · built-in", r.on)
                } else {
                    r.on.clone()
                };
                let meta = [on, format!("{}/{}/h", r.fired_last_hour, r.max_per_hour)];
                let age = r.last_fired_at.map(|t| self.age(t)).unwrap_or_default();
                let badge = if r.overridden && r.error.is_none() {
                    format!("{badge}*")
                } else {
                    badge.to_string()
                };
                Row {
                    header: false,
                    section: None,
                    target: Some(Target::Rule(r.name.clone())),
                    title: r.name.clone(),
                    meta: meta.join(" · "),
                    age,
                    badge,
                    tone,
                    indent: 0,
                }
            })
            .collect();
        let firings = self
            .firings
            .iter()
            .map(|f| {
                let (badge, tone) = firing_badge(f.outcome);
                let mut meta = vec![];
                if let Some(p) = &f.pr {
                    meta.push(p.to_string());
                }
                Row {
                    header: false,
                    section: None,
                    target: Some(Target::Firing(f.id)),
                    title: format!("{} · {}", f.rule, f.detail),
                    meta: meta.join(" · "),
                    age: self.age(f.at),
                    badge,
                    tone,
                    indent: 0,
                }
            })
            .collect();
        let mut out = vec![];
        if !self.rules.is_empty()
            || self
                .rules_status
                .as_ref()
                .is_some_and(|s| s.error.is_some())
        {
            out.push((Some(head), rules));
        }
        if !self.firings.is_empty() {
            out.push((
                Some(format!("Recent firings ({})", self.firings.len())),
                firings,
            ));
        }
        out
    }

    /// Keep the cursor on a selectable row.
    pub fn clamp_cursor(&mut self) {
        let rows = self.rows();
        if rows.is_empty() {
            self.list.cursor = 0;
            return;
        }
        let mut c = self.list.cursor.min(rows.len() - 1);
        if rows[c].header {
            match (c..rows.len())
                .find(|i| !rows[*i].header)
                .or_else(|| (0..c).rev().find(|i| !rows[*i].header))
            {
                Some(i) => c = i,
                None => c = 0,
            }
        }
        self.list.cursor = c;
    }

    pub fn move_cursor(&mut self, delta: isize) {
        let rows = self.rows();
        let sel: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| !r.header)
            .map(|(i, _)| i)
            .collect();
        if sel.is_empty() {
            self.list.cursor = 0;
            return;
        }
        let cur = sel
            .iter()
            .position(|i| *i >= self.list.cursor)
            .unwrap_or(sel.len() - 1);
        let next = (cur as isize + delta).clamp(0, sel.len() as isize - 1) as usize;
        self.list.cursor = sel[next];
    }

    pub fn cursor_to(&mut self, end: bool) {
        let rows = self.rows();
        let mut sel = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| !r.header)
            .map(|(i, _)| i);
        self.list.cursor = if end { sel.next_back() } else { sel.next() }.unwrap_or(0);
    }

    // ---- palette ----

    pub fn palette_items(&self, mode: PaletteMode, query: &str) -> Vec<PaletteItem> {
        let (mode, query) = match (mode, query.chars().next()) {
            (PaletteMode::All, Some('>')) => (PaletteMode::Commands, &query[1..]),
            (PaletteMode::All, Some('#')) => (PaletteMode::Prs, &query[1..]),
            (m, _) => (m, query),
        };
        let query = query.trim_start();
        let mut out: Vec<PaletteItem> = vec![];
        if matches!(mode, PaletteMode::All | PaletteMode::Commands) {
            let items: Vec<_> = commands::COMMANDS
                .iter()
                .filter(|c| !c.hidden && commands::enabled(self, c.id))
                .map(|c| (c.id.to_string(), c.title.to_string(), c.category))
                .chain(commands::profile_commands(self))
                .collect();
            for ((id, title, _), hl) in
                fuzzy::rank(items, query, |(_, title, cat)| format!("{title} {cat}"))
            {
                let keys = crate::keymap::keys_for(&self.bindings, &id).join(" / ");
                let label_hl = hl
                    .into_iter()
                    .filter(|i| *i < title.chars().count())
                    .collect();
                out.push(PaletteItem {
                    label: title,
                    detail: keys,
                    source: "cmd",
                    action: PaletteAction::Command(id),
                    hl: label_hl,
                });
            }
        }
        if matches!(mode, PaletteMode::All | PaletteMode::Tasks) {
            let tasks: Vec<&TaskView> = self.visible_tasks();
            let key = |t: &&TaskView| {
                format!(
                    "{} {} {}",
                    t.task.title,
                    t.task.branch.clone().unwrap_or_default(),
                    t.task
                        .pr_number
                        .map(|n| format!("#{n}"))
                        .unwrap_or_default()
                )
            };
            for (t, hl) in fuzzy::rank(tasks, query, key) {
                let hl = hl
                    .into_iter()
                    .filter(|i| *i < t.task.title.chars().count())
                    .collect();
                out.push(PaletteItem {
                    label: t.task.title.clone(),
                    detail: format!(
                        "{} · {}",
                        t.repo_name.clone().unwrap_or_default(),
                        self.badge_for(t).0
                    ),
                    source: "task",
                    action: PaletteAction::Task(t.task.id.0.clone()),
                    hl,
                });
            }
        }
        if matches!(mode, PaletteMode::All | PaletteMode::Repos) {
            for (r, hl) in fuzzy::rank(self.repos.iter().collect(), query, |r| {
                format!("{} {}", r.name, r.full_name.clone().unwrap_or_default())
            }) {
                let hl: Vec<usize> = hl
                    .into_iter()
                    .filter(|i| *i < r.name.chars().count())
                    .collect();
                out.push(PaletteItem {
                    label: format!("New task in {}", r.name),
                    detail: match clone_label(r) {
                        Some(c) => format!(
                            "{} · {c}",
                            r.full_name.clone().unwrap_or_else(|| r.remote_url.clone())
                        ),
                        None => r.full_name.clone().unwrap_or_else(|| r.remote_url.clone()),
                    },
                    source: "repo",
                    action: PaletteAction::Repo(r.id.0.clone()),
                    hl: if query.is_empty() {
                        vec![]
                    } else {
                        hl.into_iter().map(|i| i + "New task in ".len()).collect()
                    },
                });
            }
        }
        if matches!(mode, PaletteMode::Rewind | PaletteMode::Fork) {
            out.extend(self.point_items(mode, query));
        }
        if let (PaletteMode::RewindHow(seq), Some(task)) =
            (mode, self.task_pane().map(|p| p.id.clone()))
        {
            use orochi_core::RewindRestore as R;
            let opts = [
                (
                    R::Both,
                    "Conversation and files",
                    "back to before the message",
                ),
                (
                    R::Conversation,
                    "Conversation only",
                    "keep the files as they are",
                ),
                (R::Code, "Files only", "keep the conversation"),
            ];
            for ((restore, label, detail), hl) in
                fuzzy::rank(opts.to_vec(), query, |(_, l, _)| l.to_string())
            {
                out.push(PaletteItem {
                    label: label.into(),
                    detail: detail.into(),
                    source: "rewind",
                    action: PaletteAction::Rewind {
                        task: task.clone(),
                        seq,
                        restore,
                    },
                    hl,
                });
            }
        }
        if matches!(mode, PaletteMode::All | PaletteMode::Prs) {
            let prs: Vec<&PrView> = self
                .prs
                .iter()
                .filter(|p| p.pr.state == PrState::Open)
                .collect();
            for (p, _) in fuzzy::rank(prs, query, |p| {
                format!(
                    "{} #{} {} {}",
                    p.pr.title, p.pr.number, p.pr.repo, p.pr.author
                )
            }) {
                out.push(PaletteItem {
                    label: format!("#{} {}", p.pr.number, p.pr.title),
                    detail: format!("{}/{} · @{}", p.pr.owner, p.pr.repo, p.pr.author),
                    source: "pr",
                    action: PaletteAction::Pr(pr_key(p)),
                    hl: vec![],
                });
            }
        }
        out
    }

    /// The open task's messages to rewind or fork to before (docs/api.md "Rewind and fork"),
    /// newest first: delivered ones that started a turn. Rewind skips rewound ones; fork can
    /// also go from now.
    fn point_items(&self, mode: PaletteMode, query: &str) -> Vec<PaletteItem> {
        let Some(task) = self.task_pane().map(|p| p.id.clone()) else {
            return vec![];
        };
        let entries = self
            .transcripts
            .get(&task)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let fork = mode == PaletteMode::Fork;
        let mut pts: Vec<(Option<u64>, String, String)> = vec![];
        if fork {
            pts.push((None, "From now".into(), "the whole conversation".into()));
        }
        // Numbered oldest = 1 (rewound ones counted), listed newest first.
        let all: Vec<(&TranscriptEntry, &str)> = entries
            .iter()
            .filter_map(|e| match &e.kind {
                TranscriptKind::UserMessage {
                    text,
                    queued: false,
                    withdrawn: false,
                    steered: false,
                    ..
                } => Some((e, text.as_str())),
                _ => None,
            })
            .collect();
        for (i, (e, text)) in all.iter().enumerate().rev() {
            let gone = orochi_core::rewound(e.seq, entries);
            if gone && !fork {
                continue;
            }
            let when = point_when(e.ts, self.now, &chrono::Local);
            let mark = if gone { "↶ " } else { "" };
            let detail = format!("{mark}#{} · {when}", i + 1);
            pts.push((Some(e.seq), point_label(text, 90), detail));
        }
        fuzzy::rank(pts, query, |(_, l, _)| l.clone())
            .into_iter()
            .map(|((seq, label, detail), hl)| PaletteItem {
                label,
                detail,
                source: if fork { "fork" } else { "rewind" },
                action: match seq {
                    Some(s) if !fork => PaletteAction::RewindTo(s),
                    _ => PaletteAction::Fork {
                        task: task.clone(),
                        seq,
                    },
                },
                hl,
            })
            .collect()
    }
}

/// When a message was sent, for a picker: clock time in `tz` (with the date when not today)
/// and how long ago (`14:02 · 12m`, `Nov 23 14:00 · 2d`).
pub fn point_when<Tz: chrono::TimeZone>(ts: Timestamp, now: Timestamp, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let (at, today) = (ts.with_timezone(tz), now.with_timezone(tz));
    let clock = if at.date_naive() == today.date_naive() {
        at.format("%H:%M").to_string()
    } else if at.format("%Y").to_string() == today.format("%Y").to_string() {
        at.format("%b %-d %H:%M").to_string()
    } else {
        at.format("%b %-d %Y %H:%M").to_string()
    };
    format!("{clock} · {}", human_age((now - ts).num_seconds()))
}

/// One line for a message in a picker: its first non-empty line, cut to `max` chars.
pub fn point_label(text: &str, max: usize) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("(attachments only)");
    if line.chars().count() > max {
        let cut: String = line.chars().take(max.saturating_sub(1)).collect();
        format!("{cut}…")
    } else {
        line.to_string()
    }
}

/// The single `do` action of a rule (`start_task`, `notify`, ...).
pub fn rule_action(r: &RuleView) -> String {
    r.action
        .as_object()
        .and_then(|o| o.keys().next().cloned())
        .unwrap_or_default()
}

pub fn firing_badge(o: FiringOutcome) -> (String, Tone) {
    match o {
        FiringOutcome::Fired => ("fired".into(), Tone::Ok),
        FiringOutcome::Failed => ("failed".into(), Tone::Err),
        FiringOutcome::SkippedRateLimit => ("rate-limit".into(), Tone::Warn),
        FiringOutcome::SkippedDedupe => ("dedupe".into(), Tone::Dim),
        FiringOutcome::SkippedCapacity => ("capacity".into(), Tone::Warn),
        FiringOutcome::SkippedNoRepo => ("no repo".into(), Tone::Warn),
        FiringOutcome::SkippedExistingTask => ("has task".into(), Tone::Dim),
        FiringOutcome::SkippedNoTask => ("no task".into(), Tone::Dim),
        FiringOutcome::SkippedBranchInUse => ("branch in use".into(), Tone::Dim),
    }
}

/// Collapsible sections of the Tasks list (not grouped by repo): key, title.
pub const TASK_SECTIONS: [(&str, &str); 2] =
    [("tasks_mine", "Mine"), ("tasks_others", "Others' PRs")];

/// The list filter: `is:` terms the TUI understands (`draft`, `archived` (alias `archive`),
/// `mine`, `others`; `-` negates), and the rest as fuzzy text. Unknown `is:` values stay text.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ListFilter {
    pub text: String,
    terms: Vec<(bool, &'static str)>,
}

impl ListFilter {
    pub fn parse(raw: &str) -> Self {
        let mut words = vec![];
        let mut terms = vec![];
        for w in raw.split_whitespace() {
            let (neg, rest) = match w.strip_prefix('-') {
                Some(r) => (true, r),
                None => (false, w),
            };
            let v = rest
                .get(..3)
                .filter(|p| p.eq_ignore_ascii_case("is:"))
                .map(|_| rest[3..].to_ascii_lowercase());
            let term = match v.as_deref() {
                Some("draft") => Some("draft"),
                Some("archived" | "archive") => Some("archived"),
                Some("mine") => Some("mine"),
                Some("others") => Some("others"),
                _ => None,
            };
            match term {
                Some(t) => terms.push((neg, t)),
                None => words.push(w),
            }
        }
        ListFilter {
            text: words.join(" "),
            terms,
        }
    }

    /// Is `is:<value>` (or `-is:<value>` when `neg`) in the filter?
    pub fn has(&self, value: &str, neg: bool) -> bool {
        self.terms.iter().any(|(n, v)| *n == neg && *v == value)
    }
}

/// `title` without a leading reference to PR `number` that the row's meta line already shows:
/// `owner/repo#42: Fix it`, `repo#42: Fix it`, `Review owner/repo#42: Fix it` and
/// `PR owner/repo#42: Fix it` all become `Fix it`. Anything else is returned unchanged.
pub fn strip_pr_ref(title: &str, number: u64) -> &str {
    let s = title
        .strip_prefix("Review ")
        .or_else(|| title.strip_prefix("PR "))
        .unwrap_or(title);
    let Some((head, rest)) = s.split_once(": ") else {
        return title;
    };
    let tag = format!("#{number}");
    let rest = rest.trim_start();
    if head.len() > tag.len()
        && head.ends_with(&tag)
        && !head.contains(char::is_whitespace)
        && !rest.is_empty()
    {
        rest
    } else {
        title
    }
}

pub fn pr_key(p: &PrView) -> PrKey {
    PrKey::new(
        p.pr.forge.clone(),
        p.pr.owner.clone(),
        p.pr.repo.clone(),
        p.pr.number,
    )
}

pub fn inbox_target(it: &InboxItem) -> Option<Target> {
    if let Some(p) = &it.pr {
        return Some(Target::Pr(p.clone()));
    }
    it.task_id.as_ref().map(|t| Target::Task(t.0.clone()))
}

/// The collapsible section a team review request belongs to: `teammates` or `others`.
pub fn team_section(it: &InboxItem) -> (&'static str, bool) {
    if it.from_teammate {
        ("teammates", true)
    } else {
        ("others", false)
    }
}

pub fn group_title(g: InboxGroup) -> &'static str {
    match g {
        InboxGroup::AgentNeedsMe => "Agent needs me",
        InboxGroup::MyPrs => "My PRs",
        InboxGroup::ReviewRequests => "Review requests",
        InboxGroup::TeamReviewRequests => "Team review requests",
        InboxGroup::Watching => "Watching",
    }
}

pub fn inbox_badge(it: &InboxItem) -> (String, Tone) {
    match it.kind {
        InboxKind::Permission => ("approve".into(), Tone::Warn),
        InboxKind::TurnFinished => ("your turn".into(), Tone::Me),
        InboxKind::Error => ("error".into(), Tone::Err),
        // My PR needs me: merge conflict / CI failed / changes requested / approved.
        InboxKind::PrActivity => match it.reason.as_deref() {
            Some("conflicts") => ("conflict".into(), Tone::Err),
            Some("ci_failed") => ("CI failed".into(), Tone::Err),
            Some("changes_requested") => ("changes".into(), Tone::Warn),
            Some("approved") => ("approved".into(), Tone::Ok),
            r => (r.unwrap_or("activity").replace('_', " "), Tone::Me),
        },
        InboxKind::ReviewRequest => ("review".into(), Tone::Me),
        InboxKind::Watching => ("watching".into(), Tone::Dim),
    }
}

/// A repo's clone status for lists and pickers (`cloning 43% Receiving objects`,
/// `clone failed`); `None` for a ready repo.
pub fn clone_label(r: &Repo) -> Option<String> {
    let c = r.clone.as_ref()?;
    Some(match c.state {
        orochi_core::CloneState::Failed => "clone failed".to_string(),
        orochi_core::CloneState::Cloning => {
            let mut s = "cloning".to_string();
            if let Some(p) = c.percent {
                s.push_str(&format!(" {p}%"));
            }
            if let Some(m) = &c.message {
                s.push(' ');
                s.push_str(m);
            }
            s
        }
    })
}

pub fn task_badge(t: &TaskView) -> (String, Tone) {
    use orochi_core::TaskStatus as S;
    let (text, tone) = match t.status {
        S::Archived => ("archived", Tone::Dim),
        S::Done => ("done", Tone::Dim),
        S::Starting => match t.starting {
            Some(orochi_core::StartPhase::Clone) => ("waiting for clone", Tone::Agent),
            Some(orochi_core::StartPhase::Worktree) => ("worktree…", Tone::Agent),
            _ => ("starting", Tone::Agent),
        },
        S::NeedsApproval => ("approve", Tone::Warn),
        S::Running => ("running", Tone::Agent),
        S::WaitingOnCi => ("CI wait", Tone::Agent),
        // `waiting_input` without a verdict reads "input", as before verdicts existed.
        S::NeedsInput if t.agent_status.is_none() => ("input", Tone::Me),
        S::NeedsInput => ("your input", Tone::Warn),
        S::Blocked => ("blocked", Tone::Err),
        S::Errored => ("errored", Tone::Err),
        S::Merged => ("merged", Tone::Merged),
        S::Waiting => ("waiting", Tone::Dim),
        S::YourVerdict => ("verdict", Tone::Warn),
        S::WaitingOnAuthor => ("author", Tone::Dim),
        S::ReviewSubmitted => ("reviewed", Tone::Dim),
        S::Unpushed => ("push", Tone::Warn),
        S::NoPr => ("no PR", Tone::Warn),
        S::InReview => ("in review", Tone::Dim),
        S::Queued => ("merging", Tone::Ok),
        S::Conflicts => ("conflict", Tone::Err),
        S::CiFailed => ("CI failed", Tone::Err),
        S::ChangesRequested => ("changes", Tone::Warn),
        S::Approved => ("approved", Tone::Ok),
        S::Ready => ("ready", Tone::Ok),
        S::Idle => ("your turn", Tone::Me),
        S::Stopped => ("stopped", Tone::Dim),
        S::New if t.task.slot_id.is_none() => ("queued", Tone::Dim),
        S::New => ("new", Tone::Dim),
    };
    (text.into(), tone)
}

pub fn human_age(secs: i64) -> String {
    match secs {
        s if s < 45 => "now".into(),
        s if s < 3600 => format!("{}m", (s + 30) / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

/// How the top bar sums up forge sync: (text, is it an error). `None` without enabled forges.
pub fn sync_label(forges: &[ForgeStatus], now: Timestamp) -> Option<(String, bool)> {
    let on: Vec<&ForgeStatus> = forges.iter().filter(|f| f.enabled).collect();
    if on.is_empty() {
        return None;
    }
    if on.iter().any(|f| f.polling) {
        return Some(("syncing".into(), false));
    }
    if let Some(f) = on.iter().find(|f| f.last_poll_ok == Some(false)) {
        let why = f.last_error.as_deref().unwrap_or("error");
        let why: String = why.chars().take(24).collect();
        return Some((format!("sync failed ({}): {why}", f.host), true));
    }
    match on.iter().filter_map(|f| f.last_poll_at).min() {
        Some(at) => Some((
            format!("synced {} ago", human_age((now - at).num_seconds())),
            false,
        )),
        None => Some(("not synced".into(), false)),
    }
}

#[cfg(test)]
mod point_tests {
    use super::*;

    #[test]
    fn point_when_says_clock_date_and_age() {
        let tz = chrono::FixedOffset::west_opt(5 * 3600).unwrap();
        let t = |s: &str| s.parse::<Timestamp>().unwrap();
        // 15:30 local
        let now = t("2026-11-25T20:30:00Z");
        assert_eq!(
            point_when(t("2026-11-25T20:29:50Z"), now, &tz),
            "15:29 · now"
        );
        assert_eq!(
            point_when(t("2026-11-25T14:05:00Z"), now, &tz),
            "09:05 · 6h"
        );
        // 01:00Z on the 25th is still the 24th locally.
        assert_eq!(
            point_when(t("2026-11-25T01:00:00Z"), now, &tz),
            "Nov 24 20:00 · 19h"
        );
        assert_eq!(
            point_when(t("2025-12-31T13:00:00Z"), now, &tz),
            "Dec 31 2025 08:00 · 329d"
        );
    }
}

#[cfg(test)]
mod topbar_tests {
    use super::*;

    fn forge(json: serde_json::Value) -> ForgeStatus {
        let mut base = serde_json::json!({"id": "github", "kind": "github", "host": "github.com", "enabled": true,
            "me": "me", "interval_secs": 0, "polling": false, "last_poll_at": null, "last_poll_ok": null,
            "last_error": null, "last_poll_ms": null, "next_poll_at": null, "rate_limit": null, "pr_count": 0, "poll_errors": []});
        for (k, v) in json.as_object().unwrap() {
            base[k] = v.clone();
        }
        serde_json::from_value(base).unwrap()
    }

    #[test]
    fn sync_label_prefers_syncing_then_failure_then_oldest_sync() {
        let now: Timestamp = "2026-11-05T12:00:00Z".parse().unwrap();
        assert_eq!(sync_label(&[], now), None);
        assert_eq!(
            sync_label(&[forge(serde_json::json!({"enabled": false}))], now),
            None
        );
        assert_eq!(
            sync_label(&[forge(serde_json::json!({}))], now),
            Some(("not synced".into(), false))
        );
        let ok = forge(
            serde_json::json!({"last_poll_at": "2026-11-05T11:57:00Z", "last_poll_ok": true}),
        );
        assert_eq!(
            sync_label(std::slice::from_ref(&ok), now).unwrap().0,
            format!("synced {} ago", human_age(180))
        );
        let bad = forge(
            serde_json::json!({"id": "ghe", "host": "ghe.corp", "last_poll_ok": false, "last_error": "401 bad credentials"}),
        );
        let (t, err) = sync_label(&[ok.clone(), bad], now).unwrap();
        assert!(err && t.starts_with("sync failed (ghe.corp)"), "{t}");
        let busy = forge(serde_json::json!({"polling": true}));
        assert_eq!(
            sync_label(&[ok, busy], now),
            Some(("syncing".into(), false))
        );
    }
}
