//! End-of-turn policy, independent of the harness: what an agent's final reply must have before
//! the turn really ends. Today that is the verdict (`orochi-status:` line, see
//! [`orochi_core::classify_final_text`]).
//!
//! Delivery differs by backend (`HarnessCapabilities::stop_hook`): Claude's `Stop` hook
//! ([`crate::stop_hook`], a thin adapter over [`check`]) blocks the stop and the same turn goes on;
//! a harness without in-turn stop hooks (Codex) gets the supervisor's follow-up turn on
//! `TurnEnd` instead, with the same text.

/// Reminder for a final reply that has no status line.
pub const STATUS_NUDGE: &str = "Your reply did not end with the status line. If you have not written your \
answer to the user as reply text yet, write it now. Then end with one last line, exactly: \
`orochi-status: <status> — <short reason>` (needs_input = you cannot continue until the \
user answers a question or gives a go-ahead, done = work finished and ready for review, idle = \
nothing pending: you answered or explained something, or handed work off, blocked = cannot continue without \
something outside your control, waiting = you did your part and are waiting on something \
external that finishes on its own, such as CI, a reviewer or a deploy).";

/// What the policy needs to know about the turn that is ending.
pub struct FinalReply<'a> {
    /// Text of the turn's final assistant reply; `None` when it had none (interrupted or
    /// tool-only turn: nothing to classify).
    pub text: Option<&'a str>,
    /// The agent reported its verdict with the `set_status` tool this turn.
    pub set_status_called: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The turn may end.
    Allow,
    /// Ask the agent to continue and fix its reply; the text is what it is told.
    Nudge(&'static str),
}

/// The checks that hold for every backend. Fail-open: no text means allow. A final line ending
/// in `?` already classifies as `needs_input`, so it is allowed too.
pub fn check(reply: &FinalReply) -> Verdict {
    if reply.set_status_called {
        return Verdict::Allow;
    }
    match reply.text {
        Some(t) if !t.trim().is_empty() && orochi_core::classify_final_text(t).is_none() => {
            Verdict::Nudge(STATUS_NUDGE)
        }
        _ => Verdict::Allow,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(text: Option<&str>, set_status_called: bool) -> Verdict {
        check(&FinalReply {
            text,
            set_status_called,
        })
    }

    #[test]
    fn missing_status_line_nudges() {
        assert_eq!(
            reply(Some("All finished."), false),
            Verdict::Nudge(STATUS_NUDGE)
        );
        assert_eq!(
            reply(Some("x\norochi-status: maybe \u{2014} y"), false),
            Verdict::Nudge(STATUS_NUDGE)
        );
    }

    #[test]
    fn a_verdict_allows() {
        assert_eq!(
            reply(Some("Did it.\norochi-status: done \u{2014} ok"), false),
            Verdict::Allow
        );
        assert_eq!(reply(Some("Which one do you want?"), false), Verdict::Allow);
        assert_eq!(reply(Some("All finished."), true), Verdict::Allow);
    }

    #[test]
    fn no_reply_text_allows() {
        assert_eq!(reply(None, false), Verdict::Allow);
        assert_eq!(reply(Some("  \n"), false), Verdict::Allow);
    }
}
