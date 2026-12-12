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
