//! The end-of-turn status line (`orch-status: <status> — <reason>`) the agent is asked to
//! append to the final reply of every turn, and its parser. See docs/api.md "Agent status".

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
}

/// Where a `done` task's work stands relative to GitHub, when it is not ready for review yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShipState {
    /// Uncommitted changes, or commits on no remote.
    Unpushed,
    /// Pushed, but the task has no PR and its branch is ahead of the default branch.
    NoPr,
}

impl ShipState {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "unpushed" => Some(Self::Unpushed),
            "no_pr" => Some(Self::NoPr),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unpushed => "unpushed",
            Self::NoPr => "no_pr",
        }
    }
}

impl AgentStatus {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "needs_input" => Some(Self::NeedsInput),
            "done" => Some(Self::Done),
            "blocked" => Some(Self::Blocked),
            "waiting" => Some(Self::Waiting),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::NeedsInput => "needs_input",
            Self::Done => "done",
            Self::Blocked => "blocked",
            Self::Waiting => "waiting",
        }
    }
}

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
    let rest = line.get(..11).filter(|k| {
        k.eq_ignore_ascii_case("orch-status") || k.eq_ignore_ascii_case("orch_status")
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
            p("Done with it.\n\norch-status: needs_input — wants a go-ahead\n").unwrap();
        assert_eq!(s, AgentStatus::NeedsInput);
        assert_eq!(r.as_deref(), Some("wants a go-ahead"));
        assert_eq!(t, "Done with it.");
    }

    #[test]
    fn separators_and_missing_reason() {
        for sep in ["-", "–", "—", ":"] {
            let (s, r, _) = p(&format!("x\norch-status: blocked {sep} no access")).unwrap();
            assert_eq!(s, AgentStatus::Blocked);
            assert_eq!(r.as_deref(), Some("no access"));
        }
        let (s, r, t) = p("only\norch-status: done").unwrap();
        assert_eq!((s, r, t.as_str()), (AgentStatus::Done, None, "only"));
        let (_, r, _) = p("x\norch-status: done —").unwrap();
        assert_eq!(r, None);
    }

    #[test]
    fn markdown_and_case() {
        for l in [
            "**orch-status:** done",
            "`orch-status: done`",
            "**ORCH-STATUS: Done**",
            "_orch-status: done_",
        ] {
            let (s, _, t) = p(&format!("hi\n{l}")).unwrap();
            assert_eq!(s, AgentStatus::Done, "{l}");
            assert_eq!(t, "hi");
        }
        let (_, r, _) = p("hi\n**orch-status: done — all green**").unwrap();
        assert_eq!(r.as_deref(), Some("all green"));
    }

    #[test]
    fn waiting_status() {
        let (s, r, t) = p("Pushed.\norch-status: waiting — CI running on abc123").unwrap();
        assert_eq!(s, AgentStatus::Waiting);
        assert_eq!(r.as_deref(), Some("CI running on abc123"));
        assert_eq!(t, "Pushed.");
        assert_eq!(AgentStatus::Waiting.as_str(), "waiting");
        assert_eq!(AgentStatus::parse("WAITING"), Some(AgentStatus::Waiting));
    }

    #[test]
    fn underscore_key() {
        let (s, r, _) = p("x\norch_status: done — ok").unwrap();
        assert_eq!(s, AgentStatus::Done);
        assert_eq!(r.as_deref(), Some("ok"));
    }

    #[test]
    fn only_line() {
        let (s, _, t) = p("orch-status: done").unwrap();
        assert_eq!((s, t.as_str()), (AgentStatus::Done, ""));
    }

    #[test]
    fn must_be_last_line_and_known() {
        assert!(p("orch-status: done\nmore text").is_none());
        assert!(p("hi\norch-status: maybe — dunno").is_none());
        assert!(p("hi\nsee orch-status: done").is_none());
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
        let (s, r, _) = classify_final_text("ok\norch-status: done — fine").unwrap();
        assert_eq!((s, r.as_deref()), (AgentStatus::Done, Some("fine")));
    }

    #[test]
    fn multibyte_safe() {
        assert!(p("héllo wörld\néé").is_none());
        assert!(p("é").is_none());
    }
}
