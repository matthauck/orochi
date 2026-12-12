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
    /// Why a blocking `Stop` hook of the repo's own `.claude/settings.json` wants the agent to
    /// go on (stderr or `reason`). Only the daemon fills it, for a harness that runs no hooks
    /// itself ([`crate::repo_hooks`]); claude runs those hooks on its own.
    pub repo_stop_block: Option<&'a str>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The turn may end.
    Allow,
    /// Ask the agent to continue and fix its reply; the text is what it is told.
    Nudge(std::borrow::Cow<'static, str>),
}

/// The checks that hold for every backend. Fail-open: no text means allow. A final line ending
/// in `?` already classifies as `needs_input`, so it is allowed too.
pub fn check(reply: &FinalReply) -> Verdict {
    let missing_status = !reply.set_status_called
        && matches!(reply.text, Some(t) if !t.trim().is_empty()
            && orochi_core::classify_final_text(t).is_none());
    match (missing_status, reply.repo_stop_block) {
        (false, None) => Verdict::Allow,
        (true, None) => Verdict::Nudge(STATUS_NUDGE.into()),
        (false, Some(r)) => Verdict::Nudge(stop_hook_text(r).into()),
        (true, Some(r)) => {
            Verdict::Nudge(format!("{STATUS_NUDGE}\n\n{}", stop_hook_text(r)).into())
        }
    }
}

/// What the agent is told when a repo `Stop` hook blocks the end of its turn.
fn stop_hook_text(reason: &str) -> String {
    let reason = reason.trim();
    if reason.is_empty() {
        "A Stop hook of this repository blocked the end of your turn. Carry on.".to_string()
    } else {
        format!("A Stop hook of this repository blocked the end of your turn:\n{reason}")
    }
}

/// Is `text` (a nudge from [`check`]) asking for the status line? (Else it is only a repo Stop
/// hook's.)
pub fn asks_for_status(text: &str) -> bool {
    text.starts_with(STATUS_NUDGE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(text: Option<&str>, set_status_called: bool) -> Verdict {
        check(&FinalReply {
            text,
            set_status_called,
            repo_stop_block: None,
        })
    }

    #[test]
    fn missing_status_line_nudges() {
        assert_eq!(
            reply(Some("All finished."), false),
            Verdict::Nudge(STATUS_NUDGE.into())
        );
        assert_eq!(
            reply(Some("x\norochi-status: maybe \u{2014} y"), false),
            Verdict::Nudge(STATUS_NUDGE.into())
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
    fn a_repo_stop_hook_block_nudges() {
        let check_with = |text, block| {
            check(&FinalReply {
                text,
                set_status_called: false,
                repo_stop_block: block,
            })
        };
        let done = Some("Did it.\norochi-status: done \u{2014} ok");
        let Verdict::Nudge(t) = check_with(done, Some("tests fail\n")) else {
            panic!("expected a nudge");
        };
        assert!(t.contains("tests fail") && !asks_for_status(&t));
        // Both: one text carrying both.
        let Verdict::Nudge(t) = check_with(Some("All finished."), Some("tests fail")) else {
            panic!("expected a nudge");
        };
        assert!(asks_for_status(&t) && t.contains("tests fail"));
        assert_eq!(check_with(done, None), Verdict::Allow);
    }

    #[test]
    fn no_reply_text_allows() {
        assert_eq!(reply(None, false), Verdict::Allow);
        assert_eq!(reply(Some("  \n"), false), Verdict::Allow);
    }
}
