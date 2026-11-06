//! Wire types for `GET /api/tasks/:id/completions` (names the message box can offer after `/`).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletionItem {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Where a [`Completions`] list came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompletionSource {
    /// The `init` message of this task's own session (authoritative).
    Session,
    /// The `init` of the latest session of another task in the same repo.
    Repo,
    /// No session has started yet: skill / command names read from `~/.claude` and the repo's
    /// `.claude` directories.
    Scan,
}

/// Everything that can follow a `/` at the start of a message; headless `claude` runs all of
/// them (terminal-only commands are left out).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Completions {
    pub skills: Vec<CompletionItem>,
    /// Custom commands (`.claude/commands`, plugins) and built-ins that work headless.
    pub commands: Vec<CompletionItem>,
    pub source: CompletionSource,
}

/// The names from a session's `init`, kept by the daemon.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InitCommands {
    pub slash_commands: Vec<String>,
    pub skills: Vec<String>,
}

impl InitCommands {
    pub fn is_empty(&self) -> bool {
        self.slash_commands.is_empty() && self.skills.is_empty()
    }
}
