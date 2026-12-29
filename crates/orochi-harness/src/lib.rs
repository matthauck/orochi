//! orochi-harness: the `Harness` / `HarnessSession` traits, the Claude Code stream-json
//! adapter ([`claude`]) and a token-free [`fake::FakeHarness`] for tests.
//!
//! Protocol notes (verified against `claude` 2.1.312) live in `PROTOCOL.md`; the Codex
//! adapter ([`codex`], over `codex app-server`) is documented in `CODEX_PROTOCOL.md`.

pub mod claude;
pub mod codex;
pub mod fake;
pub mod hostenv;
pub mod tmux;
mod types;

pub use types::*;

/// How long a session's `shutdown` waits for the process to exit once its stdin is closed. A
/// busy agent does not: it finishes its turn first.
pub(crate) const EXIT_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// How long it then waits after SIGTERM before SIGKILL. Together with [`EXIT_WAIT`] this stays
/// well under the 5 seconds launchd can give a stopping daemon: past that the daemon is killed
/// and its agents work on without it.
pub(crate) const TERM_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

/// How a harness process ended, for a person: `exited with status 1`, `was killed by signal 9`.
pub fn describe_exit(status: Option<std::process::ExitStatus>) -> String {
    use std::os::unix::process::ExitStatusExt;
    match status {
        Some(s) => match (s.code(), s.signal()) {
            (Some(c), _) => format!("exited with status {c}"),
            (None, Some(sig)) => format!("was killed by signal {sig}"),
            (None, None) => "exited".to_string(),
        },
        None => "ended (its exit status is unknown)".to_string(),
    }
}

/// `"<what> <how it ended>"`, then the end of its stderr on the next line when there is any.
pub fn exit_message(what: &str, status: Option<std::process::ExitStatus>, tail: &str) -> String {
    let head = format!("{what} {}", describe_exit(status));
    match tail.trim() {
        "" => head,
        t => format!("{head}:\n{t}"),
    }
}

#[cfg(test)]
mod exit_tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;

    #[test]
    fn exit_messages_read_plainly() {
        let s = std::process::ExitStatus::from_raw(256);
        assert_eq!(
            exit_message("claude", Some(s), "  Unable to verify.\n"),
            "claude exited with status 1:\nUnable to verify."
        );
        assert_eq!(
            exit_message("codex", Some(std::process::ExitStatus::from_raw(9)), ""),
            "codex was killed by signal 9"
        );
        assert_eq!(
            exit_message("claude", None, ""),
            "claude ended (its exit status is unknown)"
        );
    }
}
