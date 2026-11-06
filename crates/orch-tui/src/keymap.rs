//! Key normalisation and the Helix-flavoured multi-key sequence matcher. Pure: no terminal state.
//!
//! Binding tables use the same key tokens and command ids as `web/src/lib/keymap.ts`.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Contexts a binding can be limited to. Mirrors the web scopes that make sense in a terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// The list screen has focus.
    List,
    /// A task is open.
    Pane,
    /// The diff tab of an open task.
    Diff,
    /// A pending draft is focused (list cursor on a draft row).
    Draft,
    /// The Rules list view.
    Rules,
    /// Diff line mode: the line cursor is active (selecting / commenting).
    Select,
    /// The line cursor rests on a comment card.
    Comment,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    /// Space-separated key tokens, e.g. `space i`, `g g`, `[ t`, `ctrl-k`.
    pub keys: String,
    pub command: String,
    pub scope: Option<Scope>,
}

fn b(keys: &str, command: &str) -> Binding {
    Binding {
        keys: keys.into(),
        command: command.into(),
        scope: None,
    }
}
fn bs(keys: &str, command: &str, scope: Scope) -> Binding {
    Binding {
        keys: keys.into(),
        command: command.into(),
        scope: Some(scope),
    }
}

/// Default bindings: keys to command ids (the web table, plus TUI-only quit/open/page keys).
pub fn default_bindings() -> Vec<Binding> {
    use Scope::*;
    vec![
        b("ctrl-k", "palette.open"),
        b("space space", "palette.open"),
        b("space i", "view.inbox"),
        b("space b", "view.board"),
        b("space t", "view.tree"),
        b("space l", "view.tasks"),
        b("space f", "palette.tasks"),
        b("space R", "palette.repos"),
        b("space r", "task.rename"),
        b("ctrl-r", "task.rename"),
        b("space p", "palette.prs"),
        b("space d", "view.drafts"),
        b("space u", "rules.open"),
        bs("e", "rules.toggle", Rules),
        bs("R", "rules.reload", Rules),
        b("j", "nav.down"),
        b("k", "nav.up"),
        b("down", "nav.down"),
        b("up", "nav.up"),
        b("g g", "nav.top"),
        b("g e", "nav.bottom"),
        b("G", "nav.bottom"),
        b("ctrl-d", "nav.pageDown"),
        b("ctrl-u", "nav.pageUp"),
        b("pagedown", "nav.pageDown"),
        b("pageup", "nav.pageUp"),
        b("home", "nav.top"),
        b("end", "nav.bottom"),
        bs("enter", "task.open", List),
        b("n", "task.new"),
        b("/", "list.filter"),
        b("1", "tab.transcript"),
        b("2", "tab.diff"),
        b("i", "composer.focus"),
        b("y", "permission.allow"),
        b("x", "permission.deny"),
        b("Y", "permission.allowAlways"),
        bs("y", "draft.approve", Draft),
        bs("x", "draft.discard", Draft),
        b("ctrl-c", "task.interrupt"),
        b("[ t", "diff.prevTurn"),
        b("] t", "diff.nextTurn"),
        b("[ f", "diff.prevFile"),
        b("] f", "diff.nextFile"),
        b("[ h", "diff.prevHunk"),
        b("] h", "diff.nextHunk"),
        // M2 line comments (ids and keys as in the web client; `esc` leaves line mode).
        bs("v", "diff.select", Diff),
        bs("c", "diff.comment", Diff),
        bs("esc", "diff.cancel", Select),
        bs("[ c", "comment.prev", Diff),
        bs("] c", "comment.next", Diff),
        bs("s", "comment.send", Comment),
        bs("e", "comment.edit", Comment),
        bs("d d", "comment.delete", Comment),
        bs("r", "comment.resolve", Comment),
        bs("R", "comment.reply", Comment),
        bs("ctrl-enter", "comments.send", Pane),
        b("space s", "comments.send"),
        b("space c", "comments.tray"),
        b("space n", "comments.note"),
        b("space m", "task.set_mode"),
        b("space M", "task.set_model"),
        b("space e", "task.set_effort"),
        b("D", "task.done"),
        b("A", "task.archive"),
        b("U", "task.unarchive"),
        b("X", "task.delete"),
        b("space A", "tasks.archive_done"),
        b("g a", "view.showArchived"),
        bs("s", "task.snooze", List),
        bs("s", "task.snooze", Pane),
        b("*", "author.watch"),
        b("m", "author.mute"),
        b(":", "cmdline.open"),
        b("esc", "pane.back"),
        b("?", "help.toggle"),
        // Split layout: ctrl-b hides the list (same id and key as the web client).
        b("ctrl-b", "view.toggleList"),
        // tmux eats ctrl-b (its default prefix), so `g b` does the same everywhere.
        b("g b", "view.toggleList"),
        // TUI-only.
        b("<", "view.listNarrower"),
        b(">", "view.listWider"),
        b("q", "app.quit"),
        b("ctrl-q", "app.quit"),
        b("o", "task.openHelix"),
        b("w", "task.openWeb"),
        bs("e", "transcript.tools", Pane),
    ]
}

/// Normalise a crossterm key event to a token like `j`, `J`, `ctrl-k`, `space`, `esc`. `None` = ignore.
pub fn normalize_key(e: &KeyEvent) -> Option<String> {
    let ctrl = e.modifiers.contains(KeyModifiers::CONTROL);
    if e.modifiers.contains(KeyModifiers::ALT) {
        return None;
    }
    let name = match e.code {
        KeyCode::Char(' ') => "space".to_string(),
        KeyCode::Char(c) => {
            if ctrl {
                format!("ctrl-{}", c.to_ascii_lowercase())
            } else {
                c.to_string()
            }
        }
        KeyCode::Esc => "esc".into(),
        KeyCode::Enter => "enter".into(),
        KeyCode::Tab => "tab".into(),
        KeyCode::BackTab => "shift-tab".into(),
        KeyCode::Backspace => "backspace".into(),
        KeyCode::Up => "up".into(),
        KeyCode::Down => "down".into(),
        KeyCode::Left => "left".into(),
        KeyCode::Right => "right".into(),
        KeyCode::PageUp => "pageup".into(),
        KeyCode::PageDown => "pagedown".into(),
        KeyCode::Home => "home".into(),
        KeyCode::End => "end".into(),
        _ => return None,
    };
    if ctrl && !matches!(e.code, KeyCode::Char(_)) {
        return Some(format!("ctrl-{name}"));
    }
    if ctrl && matches!(e.code, KeyCode::Char(' ')) {
        return Some("ctrl-space".into());
    }
    Some(name)
}

/// Parse a key token (`j`, `space`, `enter`, `esc`, `ctrl-c`, `down`, ...) into an event. Used by `--keys`.
pub fn parse_key(tok: &str) -> Option<KeyEvent> {
    let none = KeyModifiers::NONE;
    let code = match tok {
        "space" => KeyCode::Char(' '),
        "enter" => KeyCode::Enter,
        "esc" => KeyCode::Esc,
        "tab" => KeyCode::Tab,
        "backspace" => KeyCode::Backspace,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "pageup" => KeyCode::PageUp,
        "pagedown" => KeyCode::PageDown,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "ctrl-enter" => return Some(KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL)),
        t => {
            if let Some(r) = t.strip_prefix("ctrl-") {
                let mut cs = r.chars();
                let c = cs.next()?;
                return cs
                    .next()
                    .is_none()
                    .then(|| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
            }
            let mut cs = t.chars();
            let c = cs.next()?;
            if cs.next().is_some() {
                return None;
            }
            return Some(KeyEvent::new(
                KeyCode::Char(c),
                if c.is_uppercase() {
                    KeyModifiers::SHIFT
                } else {
                    none
                },
            ));
        }
    };
    Some(KeyEvent::new(code, none))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchResult {
    None,
    /// A longer binding is still possible. `exact` fires on timeout via [`SequenceMatcher::flush`].
    Pending {
        keys: Vec<String>,
        exact: Option<String>,
    },
    Match {
        command: String,
        keys: Vec<String>,
    },
}

#[derive(Debug, Clone)]
pub struct SequenceMatcher {
    buf: Vec<String>,
    table: Vec<(Vec<String>, Binding)>,
}

impl SequenceMatcher {
    pub fn new(bindings: Vec<Binding>) -> Self {
        let table = bindings
            .into_iter()
            .map(|b| (b.keys.split_whitespace().map(String::from).collect(), b))
            .collect();
        Self {
            buf: Vec::new(),
            table,
        }
    }

    pub fn pending(&self) -> &[String] {
        &self.buf
    }

    pub fn reset(&mut self) {
        self.buf.clear();
    }

    /// Bindings live for `scopes` (most specific first). Unscoped ones are always live; a scoped
    /// one wins over an unscoped one with the same keys.
    fn live(&self, scopes: &[Scope]) -> Vec<&(Vec<String>, Binding)> {
        let rank = |b: &Binding| match b.scope {
            Some(s) => scopes.iter().position(|x| *x == s).unwrap_or(usize::MAX),
            None => scopes.len(),
        };
        let mut v: Vec<_> = self
            .table
            .iter()
            .filter(|(_, b)| rank(b) != usize::MAX)
            .collect();
        v.sort_by_key(|(_, b)| rank(b));
        v
    }

    /// Feed one normalised key. A key that breaks a pending sequence is retried as a fresh start.
    pub fn feed(&mut self, key: &str, scopes: &[Scope]) -> MatchResult {
        let mut seq = self.buf.clone();
        seq.push(key.to_string());
        let r = self.step(seq, scopes);
        if r == MatchResult::None && !self.buf.is_empty() {
            self.buf.clear();
            return self.feed(key, scopes);
        }
        r
    }

    /// Timeout: the exact match for the pending buffer, if any.
    pub fn flush(&mut self, scopes: &[Scope]) -> Option<String> {
        let buf = std::mem::take(&mut self.buf);
        self.live(scopes)
            .into_iter()
            .find(|(t, _)| *t == buf)
            .map(|(_, b)| b.command.clone())
    }

    fn step(&mut self, seq: Vec<String>, scopes: &[Scope]) -> MatchResult {
        let live = self.live(scopes);
        let exact = live
            .iter()
            .find(|(t, _)| *t == seq)
            .map(|(_, b)| b.command.clone());
        let longer = live
            .iter()
            .any(|(t, _)| t.len() > seq.len() && t[..seq.len()] == seq[..]);
        if longer {
            self.buf = seq.clone();
            return MatchResult::Pending { keys: seq, exact };
        }
        if let Some(command) = exact {
            self.buf.clear();
            return MatchResult::Match { command, keys: seq };
        }
        MatchResult::None
    }
}

/// Keys bound to a command, for help and the palette.
pub fn keys_for(bindings: &[Binding], command: &str) -> Vec<String> {
    bindings
        .iter()
        .filter(|b| b.command == command)
        .map(|b| format_keys(&b.keys))
        .collect()
}

/// `g g` -> `gg`, `space i` -> `space i`, `ctrl-k` -> `^k`.
pub fn format_keys(keys: &str) -> String {
    let toks: Vec<String> = keys
        .split_whitespace()
        .map(|t| match t.strip_prefix("ctrl-") {
            Some(r) => format!("^{r}"),
            None => t.to_string(),
        })
        .collect();
    if toks.iter().all(|t| t.chars().count() == 1) {
        toks.concat()
    } else {
        toks.join(" ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m() -> SequenceMatcher {
        SequenceMatcher::new(default_bindings())
    }
    fn key(c: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(c, mods)
    }

    #[test]
    fn normalizes() {
        assert_eq!(
            normalize_key(&key(KeyCode::Char('j'), KeyModifiers::NONE)).unwrap(),
            "j"
        );
        assert_eq!(
            normalize_key(&key(KeyCode::Char('D'), KeyModifiers::SHIFT)).unwrap(),
            "D"
        );
        assert_eq!(
            normalize_key(&key(KeyCode::Char(' '), KeyModifiers::NONE)).unwrap(),
            "space"
        );
        assert_eq!(
            normalize_key(&key(KeyCode::Char('c'), KeyModifiers::CONTROL)).unwrap(),
            "ctrl-c"
        );
        assert_eq!(
            normalize_key(&key(KeyCode::Esc, KeyModifiers::NONE)).unwrap(),
            "esc"
        );
        assert_eq!(
            normalize_key(&key(KeyCode::Char('x'), KeyModifiers::ALT)),
            None
        );
    }

    #[test]
    fn parses_tokens() {
        assert_eq!(
            normalize_key(&parse_key("ctrl-c").unwrap()).unwrap(),
            "ctrl-c"
        );
        assert_eq!(
            normalize_key(&parse_key("space").unwrap()).unwrap(),
            "space"
        );
        assert_eq!(normalize_key(&parse_key("D").unwrap()).unwrap(), "D");
        assert!(parse_key("nope").is_none());
    }

    #[test]
    fn single_key_matches() {
        let mut m = m();
        assert_eq!(
            m.feed("j", &[Scope::List]),
            MatchResult::Match {
                command: "nav.down".into(),
                keys: vec!["j".into()]
            }
        );
    }

    #[test]
    fn sequences_pending_then_match() {
        let mut m = m();
        let r = m.feed("space", &[Scope::List]);
        assert!(matches!(r, MatchResult::Pending { exact: None, .. }));
        assert_eq!(m.pending(), ["space"]);
        let r = m.feed("b", &[Scope::List]);
        assert_eq!(
            r,
            MatchResult::Match {
                command: "view.board".into(),
                keys: vec!["space".into(), "b".into()]
            }
        );
        assert!(m.pending().is_empty());
        m.feed("g", &[]);
        assert!(
            matches!(m.feed("e", &[]), MatchResult::Match { command, .. } if command == "nav.bottom")
        );
    }

    #[test]
    fn breaking_key_restarts() {
        let mut m = m();
        m.feed("g", &[]);
        // `g j` is nothing; `j` is then retried fresh.
        assert!(
            matches!(m.feed("j", &[]), MatchResult::Match { command, .. } if command == "nav.down")
        );
    }

    #[test]
    fn scoped_binding_wins_and_is_filtered() {
        let mut m = m();
        assert!(
            matches!(m.feed("y", &[Scope::List]), MatchResult::Match { command, .. } if command == "permission.allow")
        );
        assert!(
            matches!(m.feed("y", &[Scope::Draft, Scope::List]), MatchResult::Match { command, .. } if command == "draft.approve")
        );
        // `e` in pane scope only.
        assert_eq!(m.feed("e", &[Scope::List]), MatchResult::None);
        assert!(
            matches!(m.feed("e", &[Scope::Pane]), MatchResult::Match { command, .. } if command == "transcript.tools")
        );
    }

    #[test]
    fn exact_that_is_also_prefix_fires_on_flush() {
        let mut m = SequenceMatcher::new(vec![b("g", "a"), b("g g", "b")]);
        let r = m.feed("g", &[]);
        assert_eq!(
            r,
            MatchResult::Pending {
                keys: vec!["g".into()],
                exact: Some("a".into())
            }
        );
        assert_eq!(m.flush(&[]), Some("a".into()));
        assert!(m.pending().is_empty());
    }

    #[test]
    fn formats() {
        assert_eq!(format_keys("g g"), "gg");
        assert_eq!(format_keys("space i"), "space i");
        assert_eq!(format_keys("ctrl-k"), "^k");
        assert_eq!(
            keys_for(&default_bindings(), "palette.open"),
            vec!["^k", "space space"]
        );
    }

    #[test]
    fn comment_scopes_win_over_task_keys() {
        use Scope::*;
        let cmd = |keys: &[&str], scopes: &[Scope]| {
            let mut m = m();
            let mut last = MatchResult::None;
            for k in keys {
                last = m.feed(k, scopes);
            }
            match last {
                MatchResult::Match { command, .. } => command,
                other => format!("{other:?}"),
            }
        };
        // `s` snoozes in the pane but sends a focused comment; `e` toggles tools vs edits.
        assert_eq!(cmd(&["s"], &[Pane]), "task.snooze");
        assert_eq!(cmd(&["s"], &[Comment, Select, Diff, Pane]), "comment.send");
        assert_eq!(cmd(&["e"], &[Pane]), "transcript.tools");
        assert_eq!(cmd(&["e"], &[Comment, Select, Diff, Pane]), "comment.edit");
        assert_eq!(
            cmd(&["d", "d"], &[Comment, Select, Diff, Pane]),
            "comment.delete"
        );
        assert_eq!(cmd(&["d", "d"], &[Pane]), "None");
        // esc leaves line mode only while it is active
        assert_eq!(cmd(&["esc"], &[Select, Diff, Pane]), "diff.cancel");
        assert_eq!(cmd(&["esc"], &[Diff, Pane]), "pane.back");
        // line-comment keys exist only in the diff
        assert_eq!(cmd(&["v"], &[Diff, Pane]), "diff.select");
        assert_eq!(cmd(&["c"], &[Diff, Pane]), "diff.comment");
        assert_eq!(cmd(&["v"], &[Pane]), "None");
        assert_eq!(cmd(&["[", "c"], &[Diff, Pane]), "comment.prev");
        assert_eq!(cmd(&["]", "c"], &[Diff, Pane]), "comment.next");
        // rules view
        assert_eq!(cmd(&["e"], &[Rules, List]), "rules.toggle");
        assert_eq!(cmd(&["R"], &[Rules, List]), "rules.reload");
        assert_eq!(cmd(&["R"], &[List]), "None");
        assert_eq!(cmd(&["space", "u"], &[List]), "rules.open");
        assert_eq!(cmd(&["space", "c"], &[Pane]), "comments.tray");
        assert_eq!(cmd(&["ctrl-enter"], &[Pane]), "comments.send");
        let ce = parse_key("ctrl-enter").unwrap();
        assert_eq!(normalize_key(&ce).unwrap(), "ctrl-enter");
    }
}
