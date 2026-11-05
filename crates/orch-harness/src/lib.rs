//! orch-harness: `Harness` trait and the Claude Code stream-json adapter.
//! Stub: the harness agent fills this in per docs/design.md "Harness adapter".

#[derive(Debug, thiserror::Error)]
pub enum HarnessError {
    #[error("harness error: {0}")]
    Other(String),
}
