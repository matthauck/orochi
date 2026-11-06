//! Line-comment logic for the diff pager. Pure. Ports of the helpers in `web/src/lib/diffmodel.ts`
//! (anchors, navigation items, selection) and `web/src/lib/comments.ts` (display placement).
//!
//! Message composition and re-anchoring are NOT reimplemented here: the daemon composes the steer
//! on `POST /api/tasks/:id/comments/send`, and previews use `orch_core::comment::compose_message`
//! (the Rust side of the byte-for-byte contract with `composeMessage` in `comments.ts`).

use crate::diff::{DiffData, DiffLine};
use orch_core::comment::compose_message;
use orch_core::{Comment, CommentSide, CommentStatus};
use std::collections::{HashMap, HashSet};

/// One diff line a comment can be anchored to (deleted lines are `old`, everything else `new`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineAnchor {
    pub path: String,
    pub side: CommentSide,
    pub line: u32,
}

/// Something the pager cursor can rest on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    Line(LineAnchor),
    /// A comment card (by comment id).
    Comment(String),
}

pub fn side_str(s: CommentSide) -> &'static str {
    match s {
        CommentSide::Old => "old",
        CommentSide::New => "new",
    }
}

/// `path:side:line`, the same key shape as the web client's `anchorKey`.
pub fn key(path: &str, side: CommentSide, line: u32) -> String {
    format!("{path}:{}:{line}", side_str(side))
}

pub fn anchor_of(path: &str, l: &DiffLine) -> Option<LineAnchor> {
    if l.kind == "del" {
        if let Some(o) = l.old {
            return Some(LineAnchor {
                path: path.into(),
                side: CommentSide::Old,
                line: o,
            });
        }
    }
    l.new.map(|n| LineAnchor {
        path: path.into(),
        side: CommentSide::New,
        line: n,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavItem {
    pub anchor: LineAnchor,
    pub text: String,
}

/// Every commentable line in unified order (the order `j`/`k` walk).
pub fn nav_items(d: &DiffData) -> Vec<NavItem> {
    let mut out = vec![];
    for f in &d.files {
        for h in &f.hunks {
            for l in &h.lines {
                if let Some(a) = anchor_of(&f.path, l) {
                    out.push(NavItem {
                        anchor: a,
                        text: l.text.clone(),
                    });
                }
            }
        }
    }
    out
}

/// Extend a selection head by one line along the anchor's own side. A selection stays on one
/// file+side and must be contiguous; a blocked step leaves the head in place.
pub fn step_head(
    items: &[NavItem],
    anchor: &LineAnchor,
    head: &LineAnchor,
    forward: bool,
) -> LineAnchor {
    let side: Vec<&NavItem> = items
        .iter()
        .filter(|x| x.anchor.path == anchor.path && x.anchor.side == anchor.side)
        .collect();
    let Some(i) = side.iter().position(|x| x.anchor.line == head.line) else {
        return head.clone();
    };
    let n = if forward {
        i + 1
    } else {
        match i.checked_sub(1) {
            Some(n) => n,
            None => return head.clone(),
        }
    };
    let Some(next) = side.get(n) else {
        return head.clone();
    };
    let cur = side[i].anchor.line;
    let contiguous = if forward {
        next.anchor.line == cur + 1
    } else {
        cur > 0 && next.anchor.line == cur - 1
    };
    if contiguous {
        next.anchor.clone()
    } else {
        head.clone()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineRange {
    pub path: String,
    pub side: CommentSide,
    pub start: u32,
    pub end: u32,
    pub quote: Vec<String>,
}

/// Normalised range + quoted lines for a selection (anchor/head in any order).
pub fn range_of(items: &[NavItem], anchor: &LineAnchor, head: &LineAnchor) -> Option<LineRange> {
    if anchor.path != head.path || anchor.side != head.side {
        return None;
    }
    let start = anchor.line.min(head.line);
    let end = anchor.line.max(head.line);
    let lines: Vec<&NavItem> = items
        .iter()
        .filter(|x| {
            x.anchor.path == anchor.path
                && x.anchor.side == anchor.side
                && x.anchor.line >= start
                && x.anchor.line <= end
        })
        .collect();
    if lines.len() != (end - start + 1) as usize {
        return None;
    }
    Some(LineRange {
        path: anchor.path.clone(),
        side: anchor.side,
        start,
        end,
        quote: lines.iter().map(|x| x.text.clone()).collect(),
    })
}

// ---------- display placement (web/src/lib/comments.ts) ----------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewSnapshot {
    /// Commit sha of the view's `to` side, or "live".
    pub snapshot: String,
    /// True for the live working tree and the newest turn (server `current_*` apply).
    pub latest: bool,
}

impl Default for ViewSnapshot {
    fn default() -> Self {
        Self {
            snapshot: "live".into(),
            latest: true,
        }
    }
}

/// The view a diff response represents, and its turn number (None when live).
pub fn view_of(d: &DiffData, turn_count: u32) -> (ViewSnapshot, Option<u32>) {
    let turn =
        d.to.strip_prefix("turn:")
            .and_then(|n| n.parse::<u32>().ok());
    (
        ViewSnapshot {
            snapshot: d.to_commit.clone().unwrap_or_else(|| "live".into()),
            latest: d.to == "live" || turn == Some(turn_count),
        },
        turn,
    )
}

/// Line (on the comment's side) under which the comment renders in this view.
pub fn display_end(c: &Comment, v: &ViewSnapshot) -> Option<u32> {
    let a = &c.anchor;
    if a.side == CommentSide::Old {
        return Some(a.end_line);
    }
    if v.latest {
        return Some(c.current_end_line.unwrap_or(a.end_line));
    }
    (v.snapshot == a.snapshot).then_some(a.end_line)
}

pub fn display_range(c: &Comment, v: &ViewSnapshot) -> Option<(u32, u32)> {
    let a = &c.anchor;
    if a.side == CommentSide::Old {
        return Some((a.start_line, a.end_line));
    }
    if v.latest {
        return Some(match (c.current_start_line, c.current_end_line) {
            (Some(s), Some(e)) => (s, e),
            _ => (a.start_line, a.end_line),
        });
    }
    (v.snapshot == a.snapshot).then_some((a.start_line, a.end_line))
}

/// Comments (as indexes into `cs`) grouped by the `path:side:endLine` key they render under.
pub fn comments_by_line(cs: &[Comment], v: &ViewSnapshot) -> HashMap<String, Vec<usize>> {
    let mut m: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, c) in cs.iter().enumerate() {
        if let Some(end) = display_end(c, v) {
            m.entry(key(&c.anchor.path, c.anchor.side, end))
                .or_default()
                .push(i);
        }
    }
    m
}

/// Latest-view comments whose line is not rendered anywhere in the diff ("unplaced").
pub fn orphans(cs: &[Comment], v: &ViewSnapshot, items: &[NavItem]) -> Vec<usize> {
    if !v.latest {
        return vec![];
    }
    let keys: HashSet<String> = items
        .iter()
        .map(|i| key(&i.anchor.path, i.anchor.side, i.anchor.line))
        .collect();
    cs.iter()
        .enumerate()
        .filter(|(_, c)| match display_end(c, v) {
            Some(e) => !keys.contains(&key(&c.anchor.path, c.anchor.side, e)),
            None => true,
        })
        .map(|(i, _)| i)
        .collect()
}

pub fn hasmoved(c: &Comment) -> bool {
    !c.outdated
        && c.anchor.side == CommentSide::New
        && c.current_start_line
            .is_some_and(|s| s != c.anchor.start_line)
}

pub fn range_label(s: u32, e: u32) -> String {
    if s == e {
        format!("{s}")
    } else {
        format!("{s}-{e}")
    }
}

pub fn status_str(s: CommentStatus) -> &'static str {
    match s {
        CommentStatus::Pending => "pending",
        CommentStatus::Sent => "sent",
        CommentStatus::Resolved => "resolved",
    }
}

/// Pending comments of a task in the order they will be sent.
pub fn pending_sorted(cs: &[Comment]) -> Vec<Comment> {
    let mut v: Vec<Comment> = cs
        .iter()
        .filter(|c| c.status == CommentStatus::Pending)
        .cloned()
        .collect();
    orch_core::comment::sort_for_send(&mut v);
    v
}

/// `loader.rs:14-15` (basename + range) for a comment reference chip.
pub fn comment_ref_label(c: &Comment) -> String {
    let a = &c.anchor;
    let base = a
        .path
        .rsplit('/')
        .next()
        .filter(|b| !b.is_empty())
        .unwrap_or(&a.path);
    format!("{base}:{}", range_label(a.start_line, a.end_line))
}

/// Replace each `[c:<id>]` token in transcript text with `💬 path:lines` (`💬 comment` when the
/// id is unknown). Mirrors `splitCommentRefs` in web/src/lib/comments.ts.
pub fn expand_comment_refs(text: &str, comments: &[Comment]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("[c:") {
        let after = &rest[i + 3..];
        let id_len = after
            .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'))
            .unwrap_or(after.len());
        if id_len > 0 && after[id_len..].starts_with(']') {
            let id = &after[..id_len];
            out.push_str(&rest[..i]);
            match comments.iter().find(|c| c.id.as_str() == id) {
                Some(c) => out.push_str(&format!("💬 {}", comment_ref_label(c))),
                None => out.push_str("💬 comment"),
            }
            rest = &after[id_len + 1..];
        } else {
            out.push_str(&rest[..i + 3]);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Local preview of the steering message Send would produce (the daemon's composer, same bytes).
pub fn preview_message(cs: &[Comment], note: &str, base_commit: Option<&str>) -> String {
    let mut v = pending_sorted(cs);
    compose_message(&mut v, Some(note), base_commit)
}

/// Insert or replace by id, keeping creation order.
pub fn upsert(list: &mut Vec<Comment>, c: Comment) {
    match list.iter().position(|x| x.id == c.id) {
        Some(i) => list[i] = c,
        None => {
            list.push(c);
            list.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use orch_core::{CommentAnchor, CommentId, TaskId};

    pub fn comment(
        id: &str,
        path: &str,
        side: CommentSide,
        s: u32,
        e: u32,
        status: CommentStatus,
    ) -> Comment {
        Comment {
            id: CommentId(id.into()),
            task_id: TaskId("T1".into()),
            anchor: CommentAnchor {
                snapshot: "live".into(),
                turn: None,
                path: path.into(),
                start_line: s,
                end_line: e,
                side,
            },
            quote: (s..=e).map(|n| format!("l{n}")).collect(),
            body: format!("body {id}"),
            status,
            reply_to: None,
            author: orch_core::CommentAuthor::User,
            created_at: format!("2026-11-05T10:00:{:02}Z", id.len() % 60)
                .parse()
                .unwrap(),
            sent_at: None,
            sent_in_turn: None,
            outdated: false,
            lines_changed_since_sent: false,
            current_start_line: Some(s),
            current_end_line: Some(e),
        }
    }

    fn anchor(line: u32) -> LineAnchor {
        LineAnchor {
            path: "src/lib.rs".into(),
            side: CommentSide::New,
            line,
        }
    }

    #[test]
    fn items_follow_unified_order_with_sides() {
        let items = nav_items(&crate::diff::tests::sample());
        let got: Vec<(String, &str, u32)> = items
            .iter()
            .map(|i| {
                (
                    i.anchor.path.clone(),
                    side_str(i.anchor.side),
                    i.anchor.line,
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                ("src/lib.rs".into(), "new", 10),
                ("src/lib.rs".into(), "old", 11),
                ("src/lib.rs".into(), "new", 11),
                ("new.txt".into(), "new", 1),
            ]
        );
    }

    #[test]
    fn selection_is_contiguous_on_one_side() {
        let items = nav_items(&crate::diff::tests::sample());
        let a = anchor(10);
        // 10 -> 11 on the new side is contiguous; 11 -> 12 does not exist.
        let h = step_head(&items, &a, &a, true);
        assert_eq!(h.line, 11);
        assert_eq!(step_head(&items, &a, &h, true), h);
        assert_eq!(step_head(&items, &a, &a, false), a);
        let r = range_of(&items, &a, &h).unwrap();
        assert_eq!((r.start, r.end), (10, 11));
        assert_eq!(r.quote, vec!["    let a = 1;", "    new();"]);
        // old side is a separate line space
        let old = LineAnchor {
            path: "src/lib.rs".into(),
            side: CommentSide::Old,
            line: 11,
        };
        assert_eq!(range_of(&items, &a, &old), None);
        assert_eq!(
            range_of(&items, &old, &old).unwrap().quote,
            vec!["    old();"]
        );
        // a gap (10, 12 would skip 11) is rejected
        let gap = LineAnchor {
            line: 12,
            ..a.clone()
        };
        assert_eq!(range_of(&items, &a, &gap), None);
    }

    #[test]
    fn placement_follows_reanchoring() {
        let live = ViewSnapshot::default();
        let mut c = comment(
            "c1",
            "src/lib.rs",
            CommentSide::New,
            10,
            11,
            CommentStatus::Sent,
        );
        assert_eq!(display_end(&c, &live), Some(11));
        // moved by a later turn
        c.current_start_line = Some(20);
        c.current_end_line = Some(21);
        assert!(hasmoved(&c));
        assert_eq!(display_range(&c, &live), Some((20, 21)));
        // quote gone: best effort at the original line, flagged outdated
        c.current_start_line = None;
        c.current_end_line = None;
        c.outdated = true;
        assert_eq!(display_end(&c, &live), Some(11));
        assert!(!hasmoved(&c));
        // an exact snapshot only shows comments made on it, at their original lines
        let snap = ViewSnapshot {
            snapshot: "abc".into(),
            latest: false,
        };
        assert_eq!(display_end(&c, &snap), None);
        c.anchor.snapshot = "abc".into();
        assert_eq!(display_range(&c, &snap), Some((10, 11)));
        // old-side comments never move
        let o = comment(
            "c2",
            "src/lib.rs",
            CommentSide::Old,
            11,
            11,
            CommentStatus::Pending,
        );
        assert_eq!(display_end(&o, &snap), Some(11));
    }

    #[test]
    fn orphans_are_latest_comments_with_no_rendered_line() {
        let items = nav_items(&crate::diff::tests::sample());
        let live = ViewSnapshot::default();
        let cs = vec![
            comment(
                "a",
                "src/lib.rs",
                CommentSide::New,
                11,
                11,
                CommentStatus::Pending,
            ),
            comment(
                "b",
                "src/lib.rs",
                CommentSide::New,
                99,
                99,
                CommentStatus::Pending,
            ),
            comment(
                "c",
                "other.rs",
                CommentSide::New,
                1,
                1,
                CommentStatus::Pending,
            ),
        ];
        assert_eq!(orphans(&cs, &live, &items), vec![1, 2]);
        let snap = ViewSnapshot {
            snapshot: "abc".into(),
            latest: false,
        };
        assert!(orphans(&cs, &snap, &items).is_empty());
    }

    #[test]
    fn view_of_detects_latest_turn() {
        let mut d = crate::diff::tests::sample();
        assert_eq!(view_of(&d, 3).0, ViewSnapshot::default());
        d.to = "turn:3".into();
        d.to_commit = Some("abc".into());
        let (v, t) = view_of(&d, 3);
        assert!(v.latest && v.snapshot == "abc" && t == Some(3));
        assert!(!view_of(&d, 4).0.latest);
    }

    /// The preview must be the daemon's composer: same header, fence and ordering rules
    /// as `composeMessage` in web/src/lib/comments.ts (checked against the documented example).
    #[test]
    fn preview_uses_the_shared_composer() {
        let mut a = comment(
            "a",
            "src/main.rs",
            CommentSide::Old,
            30,
            30,
            CommentStatus::Pending,
        );
        a.quote = vec!["let c = load();".into()];
        a.body = "  Why was this removed?  ".into();
        let mut b = comment(
            "bb",
            "src/config/loader.rs",
            CommentSide::New,
            14,
            15,
            CommentStatus::Pending,
        );
        b.quote = vec![
            "let s = read()?;".into(),
            "let c = parse(&s).unwrap();".into(),
        ];
        b.body = "Return a typed error here instead of unwrap.".into();
        let sent = comment("s", "z.rs", CommentSide::New, 1, 1, CommentStatus::Sent);
        let msg = preview_message(
            &[a, sent, b],
            "Please also add a test.",
            Some("9e1d5a7c3b2f0011"),
        );
        assert_eq!(
            msg,
            "Review comments on your changes (2). Each [c:<id>] is a comment; answer one with the orch comment_reply tool if useful. Line numbers are as of the commit shown; read the file there (git show <commit>:<path>) if it has moved since.\n\n\
[c:bb] src/config/loader.rs:14-15 @ working tree\nReturn a typed error here instead of unwrap.\n\n\
[c:a] src/main.rs:30 (old side, base 9e1d5a7c3b2f)\nWhy was this removed?\n\n\
Overall:\nPlease also add a test."
        );
    }

    #[test]
    fn comment_refs_become_chips() {
        let mut a = comment(
            "01JABC",
            "src/config/loader.rs",
            CommentSide::New,
            14,
            15,
            CommentStatus::Sent,
        );
        a.body = "x".into();
        let cs = [a];
        assert_eq!(
            expand_comment_refs("see [c:01JABC] and [c:ZZZ]!\n[c:<id>] [c:] [c:01JABC", &cs),
            "see 💬 loader.rs:14-15 and 💬 comment!\n[c:<id>] [c:] [c:01JABC"
        );
        assert_eq!(expand_comment_refs("plain", &cs), "plain");
    }

    #[test]
    fn upsert_replaces_by_id() {
        let mut v = vec![];
        let mut c = comment("a", "x", CommentSide::New, 1, 1, CommentStatus::Pending);
        upsert(&mut v, c.clone());
        c.status = CommentStatus::Sent;
        upsert(&mut v, c);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].status, CommentStatus::Sent);
    }
}
