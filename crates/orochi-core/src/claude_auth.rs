//! Wire types for the Claude Code login state of the daemon host (`/api/claude/auth`).

use crate::Timestamp;
use serde::{Deserialize, Serialize};

/// `GET /api/claude/auth`: whether `claude` on the daemon host is signed in, plus the remote
/// login flow in progress (if any).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ClaudeAuthStatus {
    /// `false` also when the check itself failed (see `error`).
    pub logged_in: bool,
    /// `claude.ai`, `console`, `none`, ... as `claude auth status` reports it.
    #[serde(default)]
    pub auth_method: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    /// When the stored OAuth login expires (RFC 3339, as `claude` prints it).
    #[serde(default)]
    pub login_expires_at: Option<String>,
    /// When the status was read.
    #[serde(default)]
    pub checked_at: Option<Timestamp>,
    /// Set when `claude auth status` could not be run or parsed.
    #[serde(default)]
    pub error: Option<String>,
    /// The remote login flow started with `POST /api/claude/auth/login`, until it is cancelled
    /// or replaced (a finished flow stays here so clients can show how it ended).
    #[serde(default)]
    pub login: Option<ClaudeLoginFlow>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaudeLoginState {
    /// `claude auth login` is starting; no URL yet.
    Starting,
    /// The sign-in URL is known; waiting for the code the sign-in page shows.
    AwaitingCode,
    /// The code was handed to `claude`; waiting for it to finish.
    Verifying,
    Succeeded,
    Failed,
}

impl ClaudeLoginState {
    pub fn is_finished(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaudeLoginFlow {
    pub id: String,
    pub state: ClaudeLoginState,
    /// The URL to open in any browser; the page it ends on shows the code to paste back.
    #[serde(default)]
    pub url: Option<String>,
    /// `claude`'s last words on failure (or success).
    #[serde(default)]
    pub message: Option<String>,
    /// `--console` (Anthropic Console / API billing) instead of a Claude subscription.
    #[serde(default)]
    pub console: bool,
    pub started_at: Timestamp,
}
