//! Auth: the Unix-socket `Local` credential, bearer tokens (client sessions, the agent token)
//! and the axum middleware. There is no master token.

use crate::client_sessions::{Caller, Credential, Scope};
use crate::error::ApiError;
use crate::peer::UnixPeer;
use crate::state::AppState;
use axum::extract::connect_info::ConnectInfo;
use axum::extract::{Request, State};
use axum::http::header::AUTHORIZATION;
use axum::middleware::Next;
use axum::response::Response;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// A fresh random 64-hex-char token.
pub fn random_token() -> String {
    let mut bytes = [0u8; 32];
    rand::fill(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Create `dir` (and parents) and restrict it to the owner (0700), tightening an existing one.
/// The data dir holds the agent token, database, logs and socket; other users must not read them.
pub fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir)?.permissions().mode() & 0o777;
        if mode != 0o700 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

/// Write `token` to `path` (0600), replacing any existing file.
pub fn write_token(path: &Path, token: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent)?;
    }
    write_private(path, token.as_bytes())
}

/// Read a non-empty token from `path` without creating anything. For clients talking to a
/// daemon elsewhere: a token made up locally could never match the remote one.
pub fn read_token(path: &Path) -> std::io::Result<String> {
    let t = std::fs::read_to_string(path)?.trim().to_string();
    if t.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("{} is empty", path.display()),
        ));
    }
    Ok(t)
}

/// Write `data` to `path` readable by the owner only. Written to a fresh temp file
/// (`O_EXCL`, 0600, so a planted symlink is never followed) and renamed over `path`.
fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension(format!("tmp-{}", random_token().get(..8).unwrap_or("x")));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let res = opts
        .open(&tmp)
        .and_then(|mut f| f.write_all(data).and_then(|_| f.sync_all()))
        .and_then(|_| std::fs::rename(&tmp, path));
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

/// Why a token file (or its directory) may have been readable by someone else: a symlink or
/// not a regular file, not owned by us, group/other permission bits, or a directory that is
/// not ours or not private. `None`: protected (a missing file is not exposed).
#[cfg(unix)]
pub fn token_exposure(path: &Path) -> Option<String> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    // SAFETY: geteuid has no preconditions and cannot fail.
    let me = unsafe { libc::geteuid() };
    if let Some(dir) = path.parent() {
        if let Ok(m) = std::fs::symlink_metadata(dir) {
            if m.uid() != me {
                return Some(format!("{} is owned by uid {}", dir.display(), m.uid()));
            }
            let mode = m.permissions().mode() & 0o777;
            if mode & 0o077 != 0 {
                return Some(format!("{} has mode {mode:o}", dir.display()));
            }
        }
    }
    let m = std::fs::symlink_metadata(path).ok()?;
    if !m.file_type().is_file() {
        return Some(format!("{} is not a regular file", path.display()));
    }
    if m.uid() != me {
        return Some(format!("{} is owned by uid {}", path.display(), m.uid()));
    }
    let mode = m.permissions().mode() & 0o777;
    (mode & 0o077 != 0).then(|| format!("{} has mode {mode:o}", path.display()))
}

#[cfg(not(unix))]
pub fn token_exposure(_path: &Path) -> Option<String> {
    None
}

/// What [`guard_token_file`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenGuard {
    /// Protected and holding the current token.
    Ok,
    /// Missing or stale (not the current token) but never exposed: rewritten as is.
    Rewritten,
    /// Possibly read by someone else (the reason): a fresh token was written.
    Rotated { reason: String, token: String },
}

/// Check the token file at `path` against the in-memory `current` token and repair it: a
/// missing or stale file is rewritten with `current`; an exposed one (see [`token_exposure`])
/// gets its directory tightened and a fresh token, which the caller must switch to.
pub fn guard_token_file(path: &Path, current: &str) -> std::io::Result<TokenGuard> {
    if let Some(reason) = token_exposure(path) {
        let token = random_token();
        let _ = std::fs::remove_file(path);
        write_token(path, &token)?;
        return Ok(TokenGuard::Rotated { reason, token });
    }
    match std::fs::read_to_string(path) {
        Ok(t) if token_eq(t.trim(), current) => Ok(TokenGuard::Ok),
        _ => {
            write_token(path, current)?;
            Ok(TokenGuard::Rewritten)
        }
    }
}

/// Constant-time-ish comparison.
fn token_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn query_token(query: Option<&str>) -> Option<String> {
    query?.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == "token").then(|| v.to_string())
    })
}

/// Why a token-free socket request from an agent's process is refused.
const AGENT_REFUSAL: &str =
    "an agent session may not use its daemon's API without a token (see the session's system prompt)";

/// The one route that accepts the token as `?token=` (the web client's WebSocket).
const EVENTS_PATH: &str = "/api/events";

/// WebSocket endpoints, where browsers cannot send a header: `/api/events` and
/// `/api/tasks/:id/terminal`.
fn is_websocket_path(path: &str) -> bool {
    if path == EVENTS_PATH {
        return true;
    }
    let segs: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    matches!(segs.as_slice(), ["api", "tasks", id, "terminal"] if !id.is_empty())
}

pub async fn require_token(
    State(state): State<Arc<AppState>>,
    mut req: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let header = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(|s| s.trim().to_string());
    // `?token=` only on the WebSocket upgrade, which browsers cannot give a header; anywhere
    // else it would put the token in URLs (logs, history) for no reason.
    let supplied = header.or_else(|| {
        is_websocket_path(req.uri().path())
            .then(|| query_token(req.uri().query()))
            .flatten()
    });
    let internal = req.uri().path().starts_with("/internal/");
    let peer = req
        .extensions()
        .get::<ConnectInfo<UnixPeer>>()
        .map(|c| &c.0);
    let local = peer.is_some_and(|p| p.local);
    let caller = match supplied {
        // No token: a peer on the Unix socket running as the daemon's user is `Local`
        // (never for `/internal/*`, which only the agent token opens). TCP is never `Local`.
        // Unless the peer descends from one of this daemon's agent sessions: that is the
        // agent, which must use its tokens.
        None => {
            if let (true, Some(p)) = (local && !internal, peer) {
                if let Some(root) = state.agent_pids.find_in(&p.ancestors) {
                    if !p.agent_warned.swap(true, Ordering::Relaxed) {
                        tracing::warn!(
                            session_pid = root,
                            peer_pid = p.ancestors.first().copied().unwrap_or(0),
                            "refusing token-free socket access from an agent session's process"
                        );
                    }
                    return Err(ApiError::Forbidden(AGENT_REFUSAL.into()));
                }
            }
            (local && !internal).then(Caller::local)
        }
        // The agent token only opens `/internal/*` (hooks, MCP tools).
        Some(t) if internal && token_eq(&t, &state.agent_token()) => Some(Caller {
            credential: Credential::Agent,
            client: None,
            scope: Scope::Full,
        }),
        // Client sessions open `/api/*`, never `/internal/*`.
        Some(t) if !internal => state.client_sessions.resolve(&t),
        Some(_) => None,
    };
    match caller {
        Some(c) => {
            req.extensions_mut().insert(c);
            Ok(next.run(req).await)
        }
        None => Err(ApiError::Unauthorized("missing or invalid token".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_tokens_only_on_websockets() {
        assert!(is_websocket_path("/api/events"));
        assert!(is_websocket_path("/api/tasks/T1/terminal"));
        assert!(!is_websocket_path("/api/tasks//terminal"));
        assert!(!is_websocket_path("/api/tasks/T1/terminal/x"));
        assert!(!is_websocket_path("/api/tasks/T1"));
        assert!(!is_websocket_path("/internal/tasks/T1/terminal"));
    }

    #[test]
    fn read_token_never_creates() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("token");
        assert!(read_token(&p).is_err());
        assert!(!p.exists());
        std::fs::write(&p, "  \n").unwrap();
        assert!(read_token(&p).is_err());
        std::fs::write(&p, "abc\n").unwrap();
        assert_eq!(read_token(&p).unwrap(), "abc");
    }

    #[cfg(unix)]
    #[test]
    fn private_dir_is_created_and_tightened() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let fresh = d.path().join("a/b");
        ensure_private_dir(&fresh).unwrap();
        assert_eq!(mode(&fresh), 0o700);
        let loose = d.path().join("loose");
        std::fs::create_dir(&loose).unwrap();
        std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o755)).unwrap();
        ensure_private_dir(&loose).unwrap();
        assert_eq!(mode(&loose), 0o700);
        // A token's parent is tightened too.
        write_token(&d.path().join("c/token"), "t").unwrap();
        assert_eq!(mode(&d.path().join("c")), 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn exposed_token_files_are_rotated() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("data");
        let p = dir.join("token");
        let t = random_token();
        write_token(&p, &t).unwrap();
        assert_eq!(token_exposure(&p), None);
        assert_eq!(guard_token_file(&p, &t).unwrap(), TokenGuard::Ok);
        // Deleted, or overwritten while private: the current token is written back.
        std::fs::remove_file(&p).unwrap();
        assert_eq!(guard_token_file(&p, &t).unwrap(), TokenGuard::Rewritten);
        assert_eq!(read_token(&p).unwrap(), t);
        // World-readable file: a new token, 0600 again.
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(token_exposure(&p).unwrap().contains("mode 644"));
        let TokenGuard::Rotated { token, .. } = guard_token_file(&p, &t).unwrap() else {
            panic!("not rotated")
        };
        assert_ne!(token, t);
        assert_eq!(read_token(&p).unwrap(), token);
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&p), 0o600);
        // A loose directory counts too, and is tightened.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(
            guard_token_file(&p, &token).unwrap(),
            TokenGuard::Rotated { .. }
        ));
        assert_eq!(mode(&dir), 0o700);
        // A symlink is replaced, not followed.
        let target = d.path().join("elsewhere");
        std::fs::write(&target, "x").unwrap();
        std::fs::remove_file(&p).unwrap();
        std::os::unix::fs::symlink(&target, &p).unwrap();
        let TokenGuard::Rotated {
            reason,
            token: fresh,
        } = guard_token_file(&p, &token).unwrap()
        else {
            panic!("not rotated")
        };
        assert!(reason.contains("not a regular file"));
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "x");
        assert!(std::fs::symlink_metadata(&p).unwrap().file_type().is_file());
        assert_eq!(read_token(&p).unwrap(), fresh);
    }

    #[test]
    fn query_token_parse() {
        assert_eq!(query_token(Some("a=1&token=xyz")), Some("xyz".into()));
        assert_eq!(query_token(Some("a=1")), None);
        assert!(token_eq("abc", "abc") && !token_eq("abc", "abd"));
    }
}
