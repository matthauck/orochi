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
    /// `login_expires_at` has passed. The login can no longer be renewed, but the access token
    /// it issued last may keep agents working for a while, so `logged_in` stays `true` until a
    /// request is refused (`rejected`).
    #[serde(default)]
    pub expired: bool,
    /// When the status was read.
    #[serde(default)]
    pub checked_at: Option<Timestamp>,
    /// Set when `claude auth status` could not be run or parsed.
    #[serde(default)]
    pub error: Option<String>,
    /// An agent's request was refused for authentication since the last sign-in (`claude`'s
    /// message, e.g. a subscription login past its time limit, which `claude auth status`
    /// still reports as signed in). `logged_in` is `false` while it is set.
    #[serde(default)]
    pub rejected: Option<String>,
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

/// Whether a claude turn error says its login is unusable: an expired or revoked OAuth login
/// (`Failed to authenticate: this login reached its time limit and cannot be renewed. Run
/// \`claude auth login\` ...`, `OAuth token has expired`), a bad API key or no login at all
/// (`Invalid API key · Please run /login`, `Not logged in · Please run /login`).
pub fn is_auth_error(message: &str) -> bool {
    let m = message.to_lowercase();
    [
        "failed to authenticate",
        "authentication_error",
        "oauth token has expired",
        "oauth token has been revoked",
        "invalid api key",
        "not logged in",
        "please run /login",
        "run `claude auth login`",
    ]
    .iter()
    .any(|p| m.contains(p))
}

/// Does this error, from an agent process that ended before it got going, look like a
/// momentary condition (the network or the login check not ready yet, typically right after a
/// restart or a wake from sleep) that one more attempt is likely to get past? A definite
/// login problem ([`is_auth_error`]) is not.
pub fn is_transient_start_error(message: &str) -> bool {
    if is_auth_error(message) {
        return false;
    }
    let m = message.to_lowercase();
    [
        "network error",
        "unable to verify organization",
        "could not be validated",
        "try again",
        "econnrefused",
        "econnreset",
        "etimedout",
        "enotfound",
        "eai_again",
        "getaddrinfo",
        "socket hang up",
        "fetch failed",
        "connection error",
        "could not resolve host",
        "network is unreachable",
    ]
    .iter()
    .any(|p| m.contains(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_start_errors_are_recognized() {
        assert!(is_transient_start_error(
            "claude exited with status 1:\nUnable to verify organization for the current \
             authentication token. This machine requires organization <org-uuid> but the \
             token could not be validated. This may be a network error, or the token may \
             have been revoked. Try again, or run: claude auth login"
        ));
        assert!(is_transient_start_error(
            "API Error: Connection error. (getaddrinfo ENOTFOUND api.example.com)"
        ));
        assert!(!is_transient_start_error(
            "Invalid API key · Please run /login"
        ));
        assert!(!is_transient_start_error(
            "claude exited with status 1:\nSyntaxError"
        ));
    }

    #[test]
    fn auth_errors_are_recognized() {
        assert!(is_auth_error(
            "Failed to authenticate: this login reached its time limit and cannot be renewed. \
             Run `claude auth login` to sign in again, or use `claude setup-token` and set \
             CLAUDE_CODE_OAUTH_TOKEN for unattended jobs"
        ));
        assert!(is_auth_error("Invalid API key · Please run /login"));
        assert!(is_auth_error("Not logged in · Please run /login"));
        assert!(is_auth_error(
            r#"API Error: 401 {"type":"error","error":{"type":"authentication_error","message":"OAuth token has expired."}}"#
        ));
        assert!(!is_auth_error("Claude AI usage limit reached|1759280400"));
        assert!(!is_auth_error("API Error: 500 Internal server error"));
    }
}
