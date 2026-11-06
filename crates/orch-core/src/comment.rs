//! M2 line comments: wire types, steering-message composer and quote re-anchoring.
//!
//! `compose_message`, `reanchor` and `evaluate_comment` are ports of the reference
//! implementations in `web/src/lib/comments.ts` and must stay byte/behaviour identical
//! (see docs/api-m2.md).

use crate::ids::{CommentId, TaskId};
use crate::Timestamp;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommentStatus {
    Pending,
    Sent,
    Resolved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommentSide {
    New,
    Old,
}

/// Who wrote a comment: the user (diff review) or the agent (`comment_reply` MCP tool).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommentAuthor {
    #[default]
    User,
    Agent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentAnchor {
    /// Snapshot commit sha, or `"live"`.
    pub snapshot: String,
    /// Turn number of the snapshot; `None` for `"live"`.
    #[serde(default)]
    pub turn: Option<u32>,
    pub path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub side: CommentSide,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub id: CommentId,
    pub task_id: TaskId,
    pub anchor: CommentAnchor,
    pub quote: Vec<String>,
    pub body: String,
    pub status: CommentStatus,
    pub reply_to: Option<CommentId>,
    #[serde(default)]
    pub author: CommentAuthor,
    pub created_at: Timestamp,
    pub sent_at: Option<Timestamp>,
    pub sent_in_turn: Option<u32>,
    pub outdated: bool,
    pub lines_changed_since_sent: bool,
    pub current_start_line: Option<u32>,
    pub current_end_line: Option<u32>,
}

impl Comment {
    /// Server-computed fields for a freshly created comment (quote is where it was made).
    pub fn initial_computed(anchor: &CommentAnchor) -> Computed {
        Computed {
            outdated: false,
            lines_changed_since_sent: false,
            current_start_line: Some(anchor.start_line),
            current_end_line: Some(anchor.end_line),
        }
    }

    pub fn computed(&self) -> Computed {
        Computed {
            outdated: self.outdated,
            lines_changed_since_sent: self.lines_changed_since_sent,
            current_start_line: self.current_start_line,
            current_end_line: self.current_end_line,
        }
    }

    pub fn set_computed(&mut self, c: Computed) {
        self.outdated = c.outdated;
        self.lines_changed_since_sent = c.lines_changed_since_sent;
        self.current_start_line = c.current_start_line;
        self.current_end_line = c.current_end_line;
    }
}

/// The fields the server derives from the latest snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Computed {
    pub outdated: bool,
    pub lines_changed_since_sent: bool,
    pub current_start_line: Option<u32>,
    pub current_end_line: Option<u32>,
}

// ---------- ordering + message composition ----------

/// Message order: path (byte order), start_line, created_at, id.
pub fn sort_for_send(cs: &mut [Comment]) {
    cs.sort_by(|a, b| {
        a.anchor
            .path
            .cmp(&b.anchor.path)
            .then(a.anchor.start_line.cmp(&b.anchor.start_line))
            .then(a.created_at.cmp(&b.created_at))
            .then(a.id.cmp(&b.id))
    });
}

pub fn range_label(a: &CommentAnchor) -> String {
    if a.start_line == a.end_line {
        a.start_line.to_string()
    } else {
        format!("{}-{}", a.start_line, a.end_line)
    }
}

/// Length of the commit sha shown in steering messages.
pub const SHA_LEN: usize = 12;

fn short_sha(s: &str) -> &str {
    match s.char_indices().nth(SHA_LEN) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// Compose the single steering message (docs/api-m2.md "Message format").
/// Sorts `comments` into message order in place. `base_commit` is the task's base commit,
/// named for old-side comments.
pub fn compose_message(
    comments: &mut [Comment],
    note: Option<&str>,
    base_commit: Option<&str>,
) -> String {
    sort_for_send(comments);
    let mut parts = vec![format!(
        "Review comments on your changes ({}). Each [c:<id>] is a comment; answer one with the orch comment_reply tool if useful. Line numbers are as of the commit shown; read the file there (git show <commit>:<path>) if it has moved since.",
        comments.len()
    )];
    for c in comments.iter() {
        let a = &c.anchor;
        let place = if a.side == CommentSide::Old {
            match base_commit.filter(|b| !b.is_empty()) {
                Some(b) => format!("(old side, base {})", short_sha(b)),
                None => "(old side)".to_string(),
            }
        } else if a.snapshot == "live" {
            "@ working tree".to_string()
        } else {
            format!("@ {}", short_sha(&a.snapshot))
        };
        let mut s = format!("[c:{}] {}:{} {}", c.id, a.path, range_label(a), place);
        if let Some(r) = &c.reply_to {
            s.push_str(&format!(" (reply to [c:{r}])"));
        }
        s.push('\n');
        s.push_str(c.body.trim());
        parts.push(s);
    }
    let n = note.unwrap_or("").trim();
    if !n.is_empty() {
        parts.push(format!("Overall:\n{n}"));
    }
    parts.join("\n\n")
}

// ---------- re-anchoring ----------

fn norm(s: &str) -> &str {
    s.trim_end()
}

/// Find `quote` as a contiguous block in `file_lines`; pick the occurrence nearest `orig_start`
/// (ties: earlier). Returns a 1-based inclusive range or `None`. Trailing whitespace is ignored.
pub fn reanchor<S: AsRef<str>>(
    quote: &[String],
    file_lines: &[S],
    orig_start: u32,
) -> Option<(u32, u32)> {
    if quote.is_empty() || quote.len() > file_lines.len() {
        return None;
    }
    let mut best: Option<u32> = None;
    for i in 0..=(file_lines.len() - quote.len()) {
        let ok = quote
            .iter()
            .enumerate()
            .all(|(j, q)| norm(file_lines[i + j].as_ref()) == norm(q));
        if !ok {
            continue;
        }
        let start = (i + 1) as u32;
        let dist = |s: u32| (i64::from(s) - i64::from(orig_start)).abs();
        if best.map_or(true, |b| dist(start) < dist(b)) {
            best = Some(start);
        }
    }
    best.map(|s| (s, s + quote.len() as u32 - 1))
}

/// Evaluation after a snapshot. `file` is the text of `anchor.path` at the latest snapshot
/// (`None` if missing); `latest_turn` its turn number.
pub fn evaluate_comment(c: &Comment, file: Option<&str>, latest_turn: u32) -> Computed {
    let a = &c.anchor;
    if a.side == CommentSide::Old {
        return Computed {
            outdated: false,
            lines_changed_since_sent: false,
            current_start_line: Some(a.start_line),
            current_end_line: Some(a.end_line),
        };
    }
    let r = file.and_then(|f| {
        let lines: Vec<&str> = f.split('\n').collect();
        reanchor(&c.quote, &lines, a.start_line)
    });
    let evaluated = c.status != CommentStatus::Pending
        && c.sent_in_turn.is_some_and(|t| latest_turn >= t)
        && r.is_none();
    Computed {
        outdated: r.is_none(),
        lines_changed_since_sent: evaluated,
        current_start_line: r.map(|x| x.0),
        current_end_line: r.map(|x| x.1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mirrors `mk` in web/src/lib/comments.test.ts.
    fn mk(id: &str, path: &str, s: u32, e: u32, side: CommentSide) -> Comment {
        Comment {
            id: CommentId(id.into()),
            task_id: TaskId("T".into()),
            anchor: CommentAnchor {
                snapshot: "live".into(),
                turn: None,
                path: path.into(),
                start_line: s,
                end_line: e,
                side,
            },
            quote: (s..=e).map(|n| format!("l{n}")).collect(),
            body: "b".into(),
            status: CommentStatus::Pending,
            reply_to: None,
            author: CommentAuthor::User,
            created_at: "2026-01-01T00:00:00Z".parse().unwrap(),
            sent_at: None,
            sent_in_turn: None,
            outdated: false,
            lines_changed_since_sent: false,
            current_start_line: Some(s),
            current_end_line: Some(e),
        }
    }
    fn mkn(id: &str, path: &str, s: u32) -> Comment {
        mk(id, path, s, s, CommentSide::New)
    }
    fn strs(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    const HEADER: &str = "Review comments on your changes (2). Each [c:<id>] is a comment; answer one with the orch comment_reply tool if useful. Line numbers are as of the commit shown; read the file there (git show <commit>:<path>) if it has moved since.";

    /// Mirrors the documented example in docs/api-m2.md and `composeMessage` tests in
    /// web/src/lib/comments.test.ts.
    #[test]
    fn documented_example_byte_for_byte() {
        let mut b = mk("01JDEF", "src/main.rs", 30, 30, CommentSide::Old);
        b.body = "Why was this removed?\n".into();
        let mut a = mk("01JABC", "src/config/loader.rs", 14, 15, CommentSide::New);
        a.anchor.snapshot = "3f9a2c1d7e0b4455667788990011223344556677".into();
        a.anchor.turn = Some(2);
        a.body = "  Return a typed error here instead of unwrap.".into();
        let msg = compose_message(
            &mut [b, a],
            Some("  Please also add a test for the malformed-TOML case.  "),
            Some("9e1d5a7c3b2f00112233445566778899aabbccdd"),
        );
        let expected = [
            HEADER,
            "",
            "[c:01JABC] src/config/loader.rs:14-15 @ 3f9a2c1d7e0b",
            "Return a typed error here instead of unwrap.",
            "",
            "[c:01JDEF] src/main.rs:30 (old side, base 9e1d5a7c3b2f)",
            "Why was this removed?",
            "",
            "Overall:",
            "Please also add a test for the malformed-TOML case.",
        ]
        .join("\n");
        assert_eq!(msg, expected);
    }

    #[test]
    fn live_reply_multiline_and_no_base() {
        let mut c = mkn("C1", "a.rs", 10);
        c.reply_to = Some(CommentId("P1".into()));
        c.body = "line one\n\n  line three\n".into();
        let mut o = mk("C2", "b.rs", 3, 3, CommentSide::Old);
        o.body = "x".into();
        let m = compose_message(&mut [c, o], Some("   "), None);
        let header = HEADER;
        assert_eq!(
            m,
            format!(
                "{header}\n\n[c:C1] a.rs:10 @ working tree (reply to [c:P1])\nline one\n\n  line three\n\n[c:C2] b.rs:3 (old side)\nx"
            )
        );
    }

    #[test]
    fn author_defaults_to_user_on_the_wire() {
        let mut v = serde_json::to_value(mkn("C1", "a.rs", 1)).unwrap();
        assert_eq!(v["author"], "user");
        v.as_object_mut().unwrap().remove("author");
        let c: Comment = serde_json::from_value(v).unwrap();
        assert_eq!(c.author, CommentAuthor::User);
        assert_eq!(serde_json::to_value(CommentAuthor::Agent).unwrap(), "agent");
    }

    #[test]
    fn orders_by_path_line_created_id() {
        let mut cs = vec![
            mkn("3", "b.rs", 1),
            mkn("2", "a.rs", 9),
            mkn("1", "a.rs", 2),
        ];
        sort_for_send(&mut cs);
        let ids: Vec<_> = cs.iter().map(|c| c.id.0.as_str()).collect();
        assert_eq!(ids, ["1", "2", "3"]);
    }

    #[test]
    fn reanchor_cases() {
        let file = ["a", "b", "c", "b", "c", "d"];
        let q = |v: &[&str]| strs(v);
        assert_eq!(reanchor(&q(&["b", "c"]), &file, 2), Some((2, 3)));
        assert_eq!(reanchor(&q(&["b", "c"]), &file, 4), Some((4, 5)));
        assert_eq!(reanchor(&q(&["b", "c"]), &file, 3), Some((2, 3)));
        assert_eq!(
            reanchor(&q(&["x  ", "y"]), &["new", "new2", "x", "y  "], 1),
            Some((3, 4))
        );
        assert_eq!(reanchor(&q(&["zzz"]), &file, 1), None);
        assert_eq!(reanchor(&q(&[]), &file, 1), None);
        assert_eq!(
            reanchor(&q(&["a", "b", "c", "b", "c", "d", "e"]), &file, 1),
            None
        );
    }

    fn sent() -> Comment {
        let mut c = mk("C1", "a.rs", 2, 3, CommentSide::New);
        c.quote = strs(&["b", "c"]);
        c.status = CommentStatus::Sent;
        c.sent_in_turn = Some(2);
        c
    }

    #[test]
    fn evaluate_cases() {
        let c = sent();
        let e = evaluate_comment(&c, Some("a\nb\nc\nd"), 2);
        assert_eq!(
            e,
            Computed {
                outdated: false,
                lines_changed_since_sent: false,
                current_start_line: Some(2),
                current_end_line: Some(3)
            }
        );
        let e = evaluate_comment(&c, Some("x\na\nb\nc\nd"), 2);
        assert!(!e.lines_changed_since_sent && !e.outdated);
        assert_eq!(
            (e.current_start_line, e.current_end_line),
            (Some(3), Some(4))
        );
        let e = evaluate_comment(&c, Some("a\nb\nCHANGED\nd"), 2);
        assert!(e.lines_changed_since_sent && e.outdated && e.current_start_line.is_none());
        assert!(!evaluate_comment(&c, Some("a\nCHANGED"), 1).lines_changed_since_sent);
        let mut p = sent();
        p.status = CommentStatus::Pending;
        p.sent_in_turn = None;
        assert!(!evaluate_comment(&p, Some("a\nx"), 5).lines_changed_since_sent);
        let mut o = sent();
        o.anchor.side = CommentSide::Old;
        let e = evaluate_comment(&o, Some("zz"), 5);
        assert!(!e.outdated && !e.lines_changed_since_sent && e.current_start_line == Some(2));
        let e = evaluate_comment(&c, None, 2);
        assert!(e.outdated && e.lines_changed_since_sent);
    }

    #[test]
    fn wire_shape() {
        let v = serde_json::to_value(sent()).unwrap();
        assert_eq!(v["status"], "sent");
        assert_eq!(v["anchor"]["side"], "new");
        assert!(v["reply_to"].is_null());
    }
}
