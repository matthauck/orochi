//! The end-of-turn status line (`orochi-status: <status> — <reason>`) the agent is asked to
//! append to the final reply of every turn, and its parser. See docs/api.md "Agent status".

use crate::pr::{parse_pr_link, PrLink};
use serde::{Deserialize, Serialize};

/// What the agent says the user should do next, as of the end of its last turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    /// It asked a question, offered options or wants a go-ahead.
    NeedsInput,
    /// The requested work is finished and ready for review.
    Done,
    /// It cannot continue without something outside its control.
    Blocked,
    /// It did its part; the next move belongs to something external that resolves by itself
    /// (CI running, a reviewer, a deploy). Not the user's turn and not broken.
    Waiting,
    /// Nothing pending: it answered a question, reported something or handed work off, and
    /// expects no action. The task is idle; no notification.
    Idle,
}

/// The number of the last `https://<host>/<owner>/<repo>/pull/<n>` URL in `text` whose
/// `<owner>/<repo>` equals `full_name` (case-insensitive).
pub fn last_pr_number_in_text(text: &str, full_name: &str) -> Option<u64> {
    pr_links_in_text(text)
        .into_iter()
        .rev()
        .find(|l| format!("{}/{}", l.owner, l.repo).eq_ignore_ascii_case(full_name))
        .map(|l| l.number)
}

/// Every PR URL in `text`, in order. Trailing punctuation, `)` and sub-paths (`/files`) are
/// ignored.
pub fn pr_links_in_text(text: &str) -> Vec<PrLink> {
    let mut found = vec![];
    let mut rest = text;
    while let Some(i) = rest.find("://") {
        let (head, tail) = rest.split_at(i);
        let after = &tail[3..];
        let end = after
            .find(|c: char| c.is_whitespace() || ")]>\"'<`,".contains(c))
            .unwrap_or(after.len());
        if head.ends_with("https") || head.ends_with("http") {
            let segs: Vec<&str> = after[..end].split('/').collect();
            if let [host, owner, repo, "pull", n, ..] = segs[..] {
                let digits = n.split(|c: char| !c.is_ascii_digit()).next().unwrap_or("");
                // Reparsed, so the names are ones a forge can have.
                found.extend(parse_pr_link(&format!(
                    "https://{host}/{owner}/{repo}/pull/{digits}"
                )));
            }
        }
        rest = &after[end..];
    }
    found
}

impl AgentStatus {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "needs_input" => Some(Self::NeedsInput),
            "done" => Some(Self::Done),
            "blocked" => Some(Self::Blocked),
            "waiting" => Some(Self::Waiting),
            "idle" => Some(Self::Idle),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::NeedsInput => "needs_input",
            Self::Done => "done",
            Self::Blocked => "blocked",
            Self::Waiting => "waiting",
            Self::Idle => "idle",
        }
    }
}

/// The key of the status line (`orochi-status:`); the underscore spelling is also accepted.
const STATUS_KEY: &str = "orochi-status";

/// Longest reason kept (chars).
const MAX_REASON: usize = 200;

/// Markdown decoration tolerated around the line and its key.
fn is_deco(c: char) -> bool {
    matches!(c, '`' | '*' | '_' | '>') || c.is_whitespace()
}

/// Parse the status line, which must be the last non-empty line of `text`.
/// Returns the status, the reason (if any) and `text` without the line.
pub fn parse_status_line(text: &str) -> Option<(AgentStatus, Option<String>, String)> {
    let body = text.trim_end();
    let start = body.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line = body[start..].trim_matches(is_deco);
    let rest = line.get(..STATUS_KEY.len()).filter(|k| {
        k.eq_ignore_ascii_case(STATUS_KEY) || k.eq_ignore_ascii_case("orochi_status")
    })?;
    let rest = &line[rest.len()..];
    let rest = rest.trim_start_matches(is_deco);
    let rest = rest.strip_prefix(':')?;
    let rest = rest.trim_start_matches(is_deco);
    let end = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    let status = AgentStatus::parse(&rest[..end])?;
    let reason = rest[end..]
        .trim_matches(is_deco)
        .trim_start_matches(['-', '–', '—', ':'])
        .trim_matches(is_deco);
    let reason = (!reason.is_empty()).then(|| reason.chars().take(MAX_REASON).collect());
    Some((status, reason, body[..start].trim_end().to_string()))
}

/// What of a still-streaming reply `raw` may be shown: everything but a complete status line,
/// and a last line that could still grow into one (`o`, `` `orochi-st ``, `orochi-status: ne`).
/// Such a line is held back until it is finished: dropped if it parses, shown otherwise.
pub fn streaming_visible(raw: &str) -> String {
    if let Some((_, _, stripped)) = parse_status_line(raw) {
        return stripped;
    }
    let start = raw.rfind('\n').map(|i| i + 1).unwrap_or(0);
    if could_become_status_line(&raw[start..]) {
        raw[..start].trim_end().to_string()
    } else {
        raw.to_string()
    }
}

/// A closed reply split into its status line (if it ends with one) and the text to show.
pub fn split_status_line(raw: &str) -> (Option<(AgentStatus, Option<String>)>, String) {
    match parse_status_line(raw) {
        Some((status, reason, stripped)) => (Some((status, reason)), stripped),
        None => (None, raw.to_string()),
    }
}

/// Whether an unfinished last line may still turn into the status line: after any markdown
/// decoration, it is a prefix of the key or starts with it.
fn could_become_status_line(line: &str) -> bool {
    let l = line.trim_start_matches(is_deco);
    ["orochi-status:", "orochi_status:"].iter().any(|key| {
        let n = l.len().min(key.len());
        l.get(..n)
            .is_some_and(|p| p.eq_ignore_ascii_case(&key[..n]))
    })
}

/// [`parse_status_line`], else the fallback heuristic: a final line ending in `?` means the
/// agent is waiting for an answer (`needs_input`, no reason, text unchanged).
pub fn classify_final_text(text: &str) -> Option<(AgentStatus, Option<String>, String)> {
    if let Some(r) = parse_status_line(text) {
        return Some(r);
    }
    let last = text.trim_end().lines().last()?;
    let last = last.trim_end_matches(['*', '_', '`', '"', '\'', ')']);
    last.ends_with('?')
        .then(|| (AgentStatus::NeedsInput, None, text.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(t: &str) -> Option<(AgentStatus, Option<String>, String)> {
        parse_status_line(t)
    }

    #[test]
    fn plain_line() {
        let (s, r, t) =
            p("Done with it.\n\norochi-status: needs_input — wants a go-ahead\n").unwrap();
        assert_eq!(s, AgentStatus::NeedsInput);
        assert_eq!(r.as_deref(), Some("wants a go-ahead"));
        assert_eq!(t, "Done with it.");
    }

    #[test]
    fn separators_and_missing_reason() {
        for sep in ["-", "–", "—", ":"] {
            let (s, r, _) = p(&format!("x\norochi-status: blocked {sep} no access")).unwrap();
            assert_eq!(s, AgentStatus::Blocked);
            assert_eq!(r.as_deref(), Some("no access"));
        }
        let (s, r, t) = p("only\norochi-status: done").unwrap();
        assert_eq!((s, r, t.as_str()), (AgentStatus::Done, None, "only"));
        let (_, r, _) = p("x\norochi-status: done —").unwrap();
        assert_eq!(r, None);
    }

    #[test]
    fn markdown_and_case() {
        for l in [
            "**orochi-status:** done",
            "`orochi-status: done`",
            "**OROCHI-STATUS: Done**",
            "_orochi-status: done_",
        ] {
            let (s, _, t) = p(&format!("hi\n{l}")).unwrap();
            assert_eq!(s, AgentStatus::Done, "{l}");
            assert_eq!(t, "hi");
        }
        let (_, r, _) = p("hi\n**orochi-status: done — all green**").unwrap();
        assert_eq!(r.as_deref(), Some("all green"));
    }

    #[test]
    fn waiting_status() {
        let (s, r, t) = p("Pushed.\norochi-status: waiting — CI running on abc123").unwrap();
        assert_eq!(s, AgentStatus::Waiting);
        assert_eq!(r.as_deref(), Some("CI running on abc123"));
        assert_eq!(t, "Pushed.");
        assert_eq!(AgentStatus::Waiting.as_str(), "waiting");
        assert_eq!(AgentStatus::parse("WAITING"), Some(AgentStatus::Waiting));
        let (s, r, _) = p("Because of X.\norochi-status: idle — answered the question").unwrap();
        assert_eq!(
            (s, r.as_deref()),
            (AgentStatus::Idle, Some("answered the question"))
        );
        assert_eq!(AgentStatus::Idle.as_str(), "idle");
    }

    #[test]
    fn underscore_key() {
        let (s, r, _) = p("x\norochi_status: done — ok").unwrap();
        assert_eq!(s, AgentStatus::Done);
        assert_eq!(r.as_deref(), Some("ok"));
    }

    #[test]
    fn only_line() {
        let (s, _, t) = p("orochi-status: done").unwrap();
        assert_eq!((s, t.as_str()), (AgentStatus::Done, ""));
    }

    #[test]
    fn must_be_last_line_and_known() {
        assert!(p("orochi-status: done\nmore text").is_none());
        assert!(p("hi\norochi-status: maybe — dunno").is_none());
        assert!(p("hi\nsee orochi-status: done").is_none());
        assert!(p("hi").is_none());
        assert!(p("").is_none());
    }

    #[test]
    fn heuristic() {
        let (s, r, t) = classify_final_text("Which one?\n\nShall I go ahead?\n").unwrap();
        assert_eq!((s, r), (AgentStatus::NeedsInput, None));
        assert!(t.contains("Which one?"));
        assert!(classify_final_text("Which one? Not sure.\nAll done.").is_none());
        assert!(classify_final_text("").is_none());
        let (s, r, _) = classify_final_text("ok\norochi-status: done — fine").unwrap();
        assert_eq!((s, r.as_deref()), (AgentStatus::Done, Some("fine")));
    }

    #[test]
    fn multibyte_safe() {
        assert!(p("héllo wörld\néé").is_none());
        assert!(p("é").is_none());
    }

    #[test]
    fn pr_url_in_text() {
        let f = |t: &str| last_pr_number_in_text(t, "Acme/Widgets");
        assert_eq!(
            f("opened https://github.com/acme/widgets/pull/481"),
            Some(481)
        );
        assert_eq!(f("see (http://ghe.corp/ACME/widgets/pull/12)."), Some(12));
        assert_eq!(
            f("https://github.com/acme/widgets/pull/481/files"),
            Some(481)
        );
        assert_eq!(f("PR: https://github.com/acme/widgets/pull/9."), Some(9));
        assert_eq!(
            f("[x](https://github.com/acme/widgets/pull/3#issuecomment-1)"),
            Some(3)
        );
        assert_eq!(f("https://github.com/acme/other/pull/5"), None);
        assert_eq!(f("https://github.com/acme/widgets/issues/5"), None);
        assert_eq!(f("ftp://github.com/acme/widgets/pull/5"), None);
        assert_eq!(f("no url"), None);
        // The last match wins; other repos in between are ignored.
        let t = "https://github.com/acme/widgets/pull/1 then https://github.com/acme/widgets/pull/2 and https://github.com/x/y/pull/3";
        assert_eq!(f(t), Some(2));
        let l = pr_links_in_text(t).pop().unwrap();
        assert_eq!((l.host.as_deref(), l.number), (Some("github.com"), 3));
    }

    #[test]
    fn streaming_holds_back_a_line_that_may_become_the_status_line() {
        let full = "Done.\n\norochi-status: needs_input — go-ahead?";
        // Character by character, the line never shows.
        for i in 0..=full.len() {
            if let Some(prefix) = full.get(..i) {
                let v = streaming_visible(prefix);
                assert!("Done.".starts_with(&v), "{prefix:?} showed {v:?}");
            }
        }
        assert_eq!(streaming_visible("`orochi-st"), "");
        assert_eq!(streaming_visible("a\n**Orochi_Status: wai"), "a");
        assert_eq!(streaming_visible("a\norochi-status: nonsense"), "a");
    }

    #[test]
    fn streaming_shows_ordinary_lines_at_once() {
        assert_eq!(streaming_visible("ortho"), "ortho");
        assert_eq!(streaming_visible("Hello\nworld"), "Hello\nworld");
        // An earlier line naming the key is prose, not the status line.
        assert_eq!(
            streaming_visible("orochi-status: is a format\nmore"),
            "orochi-status: is a format\nmore"
        );
    }

    #[test]
    fn split_keeps_text_that_only_looked_like_the_line() {
        assert_eq!(
            split_status_line("x\norochi-status: is the key"),
            (None, "x\norochi-status: is the key".to_string())
        );
        assert_eq!(
            split_status_line("x\n\norochi-status: done — shipped\n"),
            (
                Some((AgentStatus::Done, Some("shipped".into()))),
                "x".to_string()
            )
        );
        assert_eq!(split_status_line("o"), (None, "o".to_string()));
    }
}
