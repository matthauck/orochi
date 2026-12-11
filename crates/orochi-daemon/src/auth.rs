//! Auth: the Unix-socket `Local` credential, bearer tokens (client sessions, per-session agent
//! tokens) and the axum middleware. There is no master token.

use crate::client_sessions::{Caller, Credential, Scope};
use crate::error::ApiError;
use crate::peer::UnixPeer;
use crate::state::AppState;
use axum::extract::connect_info::ConnectInfo;
use axum::extract::{Request, State};
use axum::http::header::AUTHORIZATION;
use axum::middleware::Next;
use axum::response::Response;
use orochi_core::SessionId;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// A fresh random 64-hex-char token.
pub fn random_token() -> String {
    let mut bytes = [0u8; 32];
    rand::fill(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Agent tokens: one random token per running agent session, minted when the daemon launches
/// it and revoked when it ends. Kept in memory only, as SHA-256 of the token, each mapped to its
/// session: a request with one acts as that session and no other, so a token a process reads
/// off disk is worth exactly what the session's own MCP tools already are.
#[derive(Default)]
pub struct AgentTokens(std::sync::Mutex<HashMap<String, SessionId>>);

impl AgentTokens {
    /// A fresh token for `session` (a session may briefly hold two while it relaunches).
    pub fn mint(&self, session: &SessionId) -> String {
        let token = random_token();
        crate::state::lock(&self.0).insert(crate::client_sessions::hash(&token), session.clone());
        token
    }

    /// The session `token` belongs to, if it is live.
    pub fn resolve(&self, token: &str) -> Option<SessionId> {
        crate::state::lock(&self.0)
            .get(&crate::client_sessions::hash(token))
            .cloned()
    }

    pub fn revoke(&self, token: &str) {
        crate::state::lock(&self.0).remove(&crate::client_sessions::hash(token));
    }

    /// Whether `session` holds a live token (its process runs under this daemon).
    pub fn is_live(&self, session: &str) -> bool {
        crate::state::lock(&self.0)
            .values()
            .any(|s| s.as_str() == session)
    }
}

/// Create `dir` (and parents) and restrict it to the owner (0700), tightening an existing one.
/// The data dir holds the agent session tokens, database, logs and socket; other users must not read them.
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

fn query_token(query: Option<&str>) -> Option<String> {
    query?.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == "token").then(|| v.to_string())
    })
}

/// Why a token-free socket request from an agent's process is refused.
const AGENT_REFUSAL: &str =
    "an agent session may not use its daemon's API without a token (see the session's system prompt)";

/// `/internal/*` routes a token-free `Local` caller may use: the clone's worktree hooks, which a
/// plain `claude` run (not an orochi session, so it has no agent token) calls too.
const LOCAL_INTERNAL: &[&str] = &["/internal/enter-worktree", "/internal/exit-worktree"];

/// Refuse a token-free socket request from one of this daemon's agents: the peer descends from
/// a live agent session's root process, or its environment carries `OROCHI_SESSION_ID` naming a
/// session this daemon knows (live, or in its database: an orphaned leftover of an ended one).
///
/// Both are speed bumps, not walls: the agent runs as the user, so `env -u OROCHI_SESSION_ID`
/// together with escaping the process tree (`launchctl submit`, `systemd-run --user`, an rc file
/// the user's next shell runs) gets past them. Only an OS sandbox closes that. They stop the
/// harmless-looking cases: a curl from the agent's shell, a background job that outlives it.
/// An unreadable environment (another uid, an Apple platform binary such as `/usr/bin/curl` on
/// macOS) counts as no marker.
async fn refuse_agent_peer(state: &AppState, p: &UnixPeer) -> Result<(), ApiError> {
    let root = state.agent_pids.find_in(&p.ancestors);
    let by_env = match (&root, &p.session_env) {
        (None, Some(sid)) => {
            state.agent_tokens.is_live(sid)
                || state
                    .store
                    .get_session(&SessionId(sid.clone()))
                    .await
                    .is_ok()
        }
        _ => false,
    };
    if root.is_none() && !by_env {
        return Ok(());
    }
    if !p.agent_warned.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            session_pid = root.unwrap_or(0),
            session = p.session_env.as_deref().unwrap_or(""),
            peer_pid = p.ancestors.first().copied().unwrap_or(0),
            "refusing token-free socket access from an agent session's process"
        );
    }
    Err(ApiError::Forbidden(AGENT_REFUSAL.into()))
}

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
    let path = req.uri().path();
    let internal = path.starts_with("/internal/");
    let peer = req
        .extensions()
        .get::<ConnectInfo<UnixPeer>>()
        .map(|c| &c.0);
    let local = peer.is_some_and(|p| p.local);
    let caller = match supplied {
        // No token: a peer on the Unix socket running as the daemon's user is `Local`. TCP is
        // never `Local`. Under `/internal/*` only the worktree hooks of a plain `claude` run take
        // it (everything else there acts as an agent session and needs its token). Unless the
        // peer is one of this daemon's agents: that must use its own token.
        None => {
            if let (true, Some(p)) = (local, peer) {
                refuse_agent_peer(&state, p).await?;
            }
            (local && (!internal || LOCAL_INTERNAL.contains(&path))).then(Caller::local)
        }
        // Agent tokens only open `/internal/*` (hooks, MCP tools), as their session.
        Some(t) if internal => match state.agent_tokens.resolve(&t) {
            Some(session) => Some(Caller {
                credential: Credential::Agent { session },
                client: None,
                scope: Scope::Full,
            }),
            None => {
                return Err(ApiError::Unauthorized(
                    "unknown agent token: this session was started by an older orochi or has \
                     ended; restart the task's session to get a new one"
                        .into(),
                ))
            }
        },
        // Client sessions open `/api/*`, never `/internal/*`.
        Some(t) => state.client_sessions.resolve(&t),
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

    #[test]
    fn query_token_parse() {
        assert_eq!(query_token(Some("a=1&token=xyz")), Some("xyz".into()));
        assert_eq!(query_token(Some("a=1")), None);
    }
}
