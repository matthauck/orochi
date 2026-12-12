//! Wire types for the Codex (ChatGPT) login state of the daemon host (`/api/codex/auth`).

use crate::Timestamp;
use serde::{Deserialize, Serialize};

/// `GET /api/codex/auth`: whether `codex` on the daemon host is signed in, plus the remote
/// login flow in progress (if any).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CodexAuthStatus {
    /// `codex` was found on the host. When `false` there is nothing to sign in to.
    #[serde(default)]
    pub available: bool,
    /// `false` also when the check itself failed (see `error`).
    pub logged_in: bool,
    /// `chatgpt`, `api_key`, ...; absent when signed out.
    #[serde(default)]
    pub auth_method: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    /// The ChatGPT plan (`plus`, `pro`, ...).
    #[serde(default)]
    pub plan: Option<String>,
    #[serde(default)]
    pub checked_at: Option<Timestamp>,
    /// Set when the status could not be read.
    #[serde(default)]
    pub error: Option<String>,
    /// The sign-in started with `POST /api/codex/auth/login`, until cancelled or replaced
    /// (a finished one stays so clients can show how it ended).
    #[serde(default)]
    pub login: Option<CodexLoginFlow>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodexLoginState {
    /// Codex is starting the sign-in; no URL yet.
    Starting,
    /// The URL (and code) is known; waiting for the user to sign in with a browser.
    AwaitingSignIn,
    Succeeded,
    Failed,
}

impl CodexLoginState {
    pub fn is_finished(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodexLoginFlow {
    pub id: String,
    pub state: CodexLoginState,
    /// The URL to open in a browser.
    #[serde(default)]
    pub url: Option<String>,
    /// The code to enter there (device-code sign-ins).
    #[serde(default)]
    pub user_code: Option<String>,
    /// How it ended (or why it failed).
    #[serde(default)]
    pub message: Option<String>,
    /// `device_code` (any browser) or `browser` (a browser on the daemon host).
    pub method: String,
    pub started_at: Timestamp,
}
