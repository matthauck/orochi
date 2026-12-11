//! Client sessions: per-client bearer tokens minted by the daemon (`POST /api/client-sessions`),
//! kept only in memory (as SHA-256 of the token), revocable, and scoped (`full` or `mobile`).
//! They die with the daemon; clients mint a new one when they get a 401.

use crate::state::lock;
use orochi_core::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

/// Most sessions kept per client name; minting one more drops that client's oldest.
pub const MAX_PER_CLIENT: usize = 8;
/// `last_seen_at` is refreshed at most this often per session.
const TOUCH_EVERY: Duration = Duration::from_secs(60);

/// What a client may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// Everything except `/internal/*` (agent session tokens only).
    #[default]
    Full,
    /// Agents it starts or prompts always run under the auto-mode classifier (only tasks in
    /// `auto` or `plan` mode may be prompted); no shell, attach, permission decisions, forced
    /// or branch-deleting archives, task deletion, file-restoring rewinds, claude sign-in, repo
    /// or daemon administration (see docs/api.md).
    Mobile,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Full => "full",
            Scope::Mobile => "mobile",
        }
    }
}

/// Which credential a request carried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Credential {
    /// A request on the daemon's Unix socket from a process of the daemon's own user.
    Local,
    /// A per-session agent token: the request acts as that orochi session and no other.
    Agent {
        session: orochi_core::SessionId,
    },
    Session {
        id: String,
    },
}

impl Credential {
    pub fn as_str(&self) -> &'static str {
        match self {
            Credential::Local => "local",
            Credential::Agent { .. } => "agent",
            Credential::Session { .. } => "session",
        }
    }
}

/// The authenticated caller of a request, inserted as a request extension by `require_token`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub credential: Credential,
    pub client: Option<String>,
    pub scope: Scope,
}

impl Caller {
    pub fn local() -> Self {
        Caller {
            credential: Credential::Local,
            client: None,
            scope: Scope::Full,
        }
    }

    pub fn is_mobile(&self) -> bool {
        self.scope == Scope::Mobile
    }

    /// The orochi session an agent token belongs to.
    pub fn agent_session(&self) -> Option<&orochi_core::SessionId> {
        match &self.credential {
            Credential::Agent { session } => Some(session),
            _ => None,
        }
    }

    /// The session id, if the credential is a client session.
    pub fn session_id(&self) -> Option<&str> {
        match &self.credential {
            Credential::Session { id } => Some(id),
            _ => None,
        }
    }
}

/// A session as listed (never includes the token).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionInfo {
    pub id: String,
    pub client: String,
    pub scope: Scope,
    pub created_at: Timestamp,
    pub last_seen_at: Timestamp,
}

struct Entry {
    info: SessionInfo,
    last_touch: Instant,
}

/// How long a login code can be redeemed.
pub const LOGIN_CODE_TTL: Duration = Duration::from_secs(60);
/// Most unredeemed codes kept; minting more drops the oldest.
const MAX_CODES: usize = 32;

/// A minted, unredeemed login code: the session it will create.
struct PendingCode {
    client: String,
    scope: Scope,
    expires: Instant,
}

/// The in-memory registry, keyed by SHA-256 (hex) of the token.
pub struct ClientSessions {
    map: Mutex<HashMap<String, Entry>>,
    /// Pending one-time login codes (SHA-256 of the code -> what it will mint).
    codes: Mutex<HashMap<String, PendingCode>>,
    revoked: broadcast::Sender<String>,
}

impl Default for ClientSessions {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn hash(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `^[A-Za-z0-9._@-]{1,64}$`.
pub fn valid_client_name(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'@' | b'-'))
}

impl ClientSessions {
    pub fn new() -> Self {
        ClientSessions {
            map: Mutex::new(HashMap::new()),
            codes: Mutex::new(HashMap::new()),
            revoked: broadcast::channel(64).0,
        }
    }

    /// Register a session for `token` (the caller generates it). Returns its info; drops the
    /// client's oldest session when it already has [`MAX_PER_CLIENT`].
    pub fn mint(&self, token: &str, client: &str, scope: Scope) -> SessionInfo {
        let now = chrono::Utc::now();
        let info = SessionInfo {
            id: ulid::Ulid::generate().to_string(),
            client: client.to_string(),
            scope,
            created_at: now,
            last_seen_at: now,
        };
        let mut dropped = Vec::new();
        {
            let mut map = lock(&self.map);
            let mut mine: Vec<(String, String, Timestamp, String)> = map
                .iter()
                .filter(|(_, e)| e.info.client == client)
                .map(|(k, e)| {
                    (
                        k.clone(),
                        e.info.id.clone(),
                        e.info.created_at,
                        e.info.id.clone(),
                    )
                })
                .collect();
            if mine.len() >= MAX_PER_CLIENT {
                // Oldest first (ULIDs break ties within the same instant).
                mine.sort_by(|a, b| a.2.cmp(&b.2).then(a.3.cmp(&b.3)));
                let n = mine.len() + 1 - MAX_PER_CLIENT;
                dropped = mine
                    .into_iter()
                    .take(n)
                    .map(|(k, id, ..)| (k, id))
                    .collect();
            }
            for (k, _) in &dropped {
                map.remove(k);
            }
            map.insert(
                hash(token),
                Entry {
                    info: info.clone(),
                    last_touch: Instant::now(),
                },
            );
        }
        for (_, id) in dropped {
            let _ = self.revoked.send(id);
        }
        info
    }

    /// Resolve a presented token to its caller, refreshing `last_seen_at` (at most once a minute).
    pub fn resolve(&self, token: &str) -> Option<Caller> {
        self.resolve_at(token, Instant::now())
    }

    fn resolve_at(&self, token: &str, now: Instant) -> Option<Caller> {
        let mut map = lock(&self.map);
        let e = map.get_mut(&hash(token))?;
        if now.saturating_duration_since(e.last_touch) >= TOUCH_EVERY {
            e.last_touch = now;
            e.info.last_seen_at = chrono::Utc::now();
        }
        Some(Caller {
            credential: Credential::Session {
                id: e.info.id.clone(),
            },
            client: Some(e.info.client.clone()),
            scope: e.info.scope,
        })
    }

    /// All sessions, newest first.
    pub fn list(&self) -> Vec<SessionInfo> {
        let mut v: Vec<SessionInfo> = lock(&self.map).values().map(|e| e.info.clone()).collect();
        v.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.id.cmp(&a.id)));
        v
    }

    pub fn exists(&self, id: &str) -> bool {
        lock(&self.map).values().any(|e| e.info.id == id)
    }

    /// Revoke one session by id; true if it existed.
    pub fn revoke_id(&self, id: &str) -> bool {
        let removed = {
            let mut map = lock(&self.map);
            let key = map
                .iter()
                .find(|(_, e)| e.info.id == id)
                .map(|(k, _)| k.clone());
            key.and_then(|k| map.remove(&k))
        };
        match removed {
            Some(e) => {
                let _ = self.revoked.send(e.info.id);
                true
            }
            None => false,
        }
    }

    /// Revoke every session of `client`; returns how many.
    pub fn revoke_client(&self, client: &str) -> usize {
        let ids: Vec<String> = {
            let mut map = lock(&self.map);
            let keys: Vec<String> = map
                .iter()
                .filter(|(_, e)| e.info.client == client)
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter()
                .filter_map(|k| map.remove(&k))
                .map(|e| e.info.id)
                .collect()
        };
        for id in &ids {
            let _ = self.revoked.send(id.clone());
        }
        ids.len()
    }

    /// Register a one-time login code (the caller generates it) that [`Self::redeem_code`]
    /// turns into a session for `client` with `scope`, once, within [`LOGIN_CODE_TTL`].
    pub fn mint_code(&self, code: &str, client: &str, scope: Scope) {
        self.mint_code_at(code, client, scope, Instant::now());
    }

    fn mint_code_at(&self, code: &str, client: &str, scope: Scope, now: Instant) {
        let mut codes = lock(&self.codes);
        codes.retain(|_, c| c.expires > now);
        if codes.len() >= MAX_CODES {
            if let Some(oldest) = codes
                .iter()
                .min_by_key(|(_, c)| c.expires)
                .map(|(k, _)| k.clone())
            {
                codes.remove(&oldest);
            }
        }
        codes.insert(
            hash(code),
            PendingCode {
                client: client.to_string(),
                scope,
                expires: now + LOGIN_CODE_TTL,
            },
        );
    }

    /// Consume a login code: its client name and scope, or `None` when unknown, already used
    /// or expired. A code works exactly once.
    pub fn redeem_code(&self, code: &str) -> Option<(String, Scope)> {
        self.redeem_code_at(code, Instant::now())
    }

    fn redeem_code_at(&self, code: &str, now: Instant) -> Option<(String, Scope)> {
        let c = lock(&self.codes).remove(&hash(code))?;
        (c.expires > now).then_some((c.client, c.scope))
    }

    /// Ids of sessions as they are revoked (WebSockets close on their own id).
    pub fn subscribe_revoked(&self) -> broadcast::Receiver<String> {
        self.revoked.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(valid_client_name("ios"));
        assert!(valid_client_name("matt@laptop.local_1-b"));
        assert!(!valid_client_name(""));
        assert!(!valid_client_name("a b"));
        assert!(!valid_client_name("a/b"));
        assert!(!valid_client_name(&"x".repeat(65)));
        assert!(valid_client_name(&"x".repeat(64)));
    }

    #[test]
    fn login_code_is_single_use() {
        let s = ClientSessions::new();
        s.mint_code("c1", "browser@h", Scope::Full);
        assert_eq!(s.redeem_code("nope"), None);
        assert_eq!(
            s.redeem_code("c1"),
            Some(("browser@h".to_string(), Scope::Full))
        );
        assert_eq!(s.redeem_code("c1"), None);
    }

    #[test]
    fn login_code_expires() {
        let s = ClientSessions::new();
        let t0 = Instant::now();
        s.mint_code_at("c1", "b", Scope::Full, t0);
        s.mint_code_at("c2", "b", Scope::Full, t0);
        assert!(s
            .redeem_code_at("c1", t0 + LOGIN_CODE_TTL - Duration::from_secs(1))
            .is_some());
        // An expired code is gone for good, and is refused.
        assert!(s
            .redeem_code_at("c2", t0 + LOGIN_CODE_TTL + Duration::from_secs(1))
            .is_none());
        assert!(s.redeem_code_at("c2", t0).is_none());
    }

    #[test]
    fn login_codes_are_capped() {
        let s = ClientSessions::new();
        let t0 = Instant::now();
        for i in 0..=MAX_CODES {
            s.mint_code_at(
                &format!("c{i}"),
                "b",
                Scope::Full,
                t0 + Duration::from_millis(i as u64),
            );
        }
        assert!(lock(&s.codes).len() <= MAX_CODES);
        assert!(s.redeem_code_at("c0", t0).is_none());
        assert!(s.redeem_code_at(&format!("c{MAX_CODES}"), t0).is_some());
    }

    #[test]
    fn cap_per_client_drops_oldest() {
        let s = ClientSessions::new();
        let first = s.mint("t0", "ios", Scope::Mobile);
        for i in 1..=MAX_PER_CLIENT {
            s.mint(&format!("t{i}"), "ios", Scope::Mobile);
        }
        s.mint("other", "mac", Scope::Full);
        let ios = s.list().iter().filter(|i| i.client == "ios").count();
        assert_eq!(ios, MAX_PER_CLIENT);
        assert!(s.resolve("t0").is_none());
        assert!(!s.exists(&first.id));
        assert!(s.resolve("t1").is_some());
        assert!(s.resolve("other").is_some());
    }

    #[test]
    fn last_seen_is_throttled() {
        let s = ClientSessions::new();
        let info = s.mint("t", "ios", Scope::Full);
        let start = Instant::now();
        s.resolve_at("t", start);
        assert_eq!(s.list()[0].last_seen_at, info.last_seen_at);
        std::thread::sleep(Duration::from_millis(5));
        s.resolve_at("t", start + TOUCH_EVERY);
        assert!(s.list()[0].last_seen_at > info.last_seen_at);
    }

    #[test]
    fn revoke() {
        let s = ClientSessions::new();
        let a = s.mint("a", "ios", Scope::Full);
        s.mint("b", "ios", Scope::Full);
        assert!(s.revoke_id(&a.id));
        assert!(!s.revoke_id(&a.id));
        assert_eq!(s.revoke_client("ios"), 1);
        assert_eq!(s.revoke_client("ios"), 0);
    }
}
