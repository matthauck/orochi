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
    /// The session that asked for it (`None`: the Local socket). The code dies with it.
    issuer: Option<String>,
}

/// Sessions and pending codes share one lock, so revoking a session and redeeming a code it
/// issued cannot interleave.
#[derive(Default)]
struct Registry {
    /// Keyed by SHA-256 (hex) of the token.
    map: HashMap<String, Entry>,
    /// Pending one-time login codes (SHA-256 of the code -> what it will mint).
    codes: HashMap<String, PendingCode>,
}

impl Registry {
    /// Remove the sessions under `keys`, with every code they issued; returns their ids.
    fn remove_sessions(&mut self, keys: &[String]) -> Vec<String> {
        let ids: Vec<String> = keys
            .iter()
            .filter_map(|k| self.map.remove(k))
            .map(|e| e.info.id)
            .collect();
        self.codes
            .retain(|_, c| c.issuer.as_ref().is_none_or(|i| !ids.contains(i)));
        ids
    }

    /// Add a session for `token`, first dropping the client's oldest ones past
    /// [`MAX_PER_CLIENT`]; returns it and the dropped ids.
    fn insert(&mut self, token: &str, client: &str, scope: Scope) -> (SessionInfo, Vec<String>) {
        let now = chrono::Utc::now();
        let info = SessionInfo {
            id: ulid::Ulid::generate().to_string(),
            client: client.to_string(),
            scope,
            created_at: now,
            last_seen_at: now,
        };
        let mut mine: Vec<(Timestamp, String, String)> = self
            .map
            .iter()
            .filter(|(_, e)| e.info.client == client)
            .map(|(k, e)| (e.info.created_at, e.info.id.clone(), k.clone()))
            .collect();
        // Oldest first (ULIDs break ties within the same instant).
        mine.sort();
        let excess = (mine.len() + 1).saturating_sub(MAX_PER_CLIENT);
        let keys: Vec<String> = mine.into_iter().take(excess).map(|(.., k)| k).collect();
        let dropped = self.remove_sessions(&keys);
        self.map.insert(
            hash(token),
            Entry {
                info: info.clone(),
                last_touch: Instant::now(),
            },
        );
        (info, dropped)
    }

    fn has_session(&self, id: &str) -> bool {
        self.map.values().any(|e| e.info.id == id)
    }
}

pub struct ClientSessions {
    inner: Mutex<Registry>,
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
            inner: Mutex::new(Registry::default()),
            revoked: broadcast::channel(64).0,
        }
    }

    /// Register a session for `token` (the caller generates it). Returns its info; drops the
    /// client's oldest session when it already has [`MAX_PER_CLIENT`].
    pub fn mint(&self, token: &str, client: &str, scope: Scope) -> SessionInfo {
        let (info, dropped) = lock(&self.inner).insert(token, client, scope);
        self.announce_revoked(dropped);
        info
    }

    fn announce_revoked(&self, ids: Vec<String>) {
        for id in ids {
            let _ = self.revoked.send(id);
        }
    }

    /// Resolve a presented token to its caller, refreshing `last_seen_at` (at most once a minute).
    pub fn resolve(&self, token: &str) -> Option<Caller> {
        self.resolve_at(token, Instant::now())
    }

    fn resolve_at(&self, token: &str, now: Instant) -> Option<Caller> {
        let mut inner = lock(&self.inner);
        let e = inner.map.get_mut(&hash(token))?;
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
        let mut v: Vec<SessionInfo> = lock(&self.inner)
            .map
            .values()
            .map(|e| e.info.clone())
            .collect();
        v.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.id.cmp(&a.id)));
        v
    }

    pub fn exists(&self, id: &str) -> bool {
        lock(&self.inner).has_session(id)
    }

    /// Revoke one session by id, with the login codes it issued; true if it existed.
    pub fn revoke_id(&self, id: &str) -> bool {
        let ids = {
            let mut inner = lock(&self.inner);
            let keys: Vec<String> = inner
                .map
                .iter()
                .filter(|(_, e)| e.info.id == id)
                .map(|(k, _)| k.clone())
                .collect();
            inner.remove_sessions(&keys)
        };
        let found = !ids.is_empty();
        self.announce_revoked(ids);
        found
    }

    /// Revoke every session of `client`; returns how many. Pending login codes those sessions
    /// issued, or that would sign `client` in again, go too.
    pub fn revoke_client(&self, client: &str) -> usize {
        let ids = {
            let mut inner = lock(&self.inner);
            inner.codes.retain(|_, c| c.client != client);
            let keys: Vec<String> = inner
                .map
                .iter()
                .filter(|(_, e)| e.info.client == client)
                .map(|(k, _)| k.clone())
                .collect();
            inner.remove_sessions(&keys)
        };
        let n = ids.len();
        self.announce_revoked(ids);
        n
    }

    /// Register a one-time login code (the caller generates it) that [`Self::redeem_code`]
    /// turns into a session for `client` with `scope`, once, within [`LOGIN_CODE_TTL`].
    /// `issuer` is the session asking (`None`: the Local socket); false, and nothing is
    /// registered, when that session is gone.
    pub fn mint_code(&self, code: &str, client: &str, scope: Scope, issuer: Option<&str>) -> bool {
        self.mint_code_at(code, client, scope, issuer, Instant::now())
    }

    fn mint_code_at(
        &self,
        code: &str,
        client: &str,
        scope: Scope,
        issuer: Option<&str>,
        now: Instant,
    ) -> bool {
        let mut inner = lock(&self.inner);
        if issuer.is_some_and(|id| !inner.has_session(id)) {
            return false;
        }
        let codes = &mut inner.codes;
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
                issuer: issuer.map(str::to_string),
            },
        );
        true
    }

    /// Consume a login code and register the session it was minted for under `token`; `None`
    /// when the code is unknown, already used, expired or revoked. A code works exactly once.
    pub fn redeem_code(&self, code: &str, token: &str) -> Option<SessionInfo> {
        self.redeem_code_at(code, token, Instant::now())
    }

    fn redeem_code_at(&self, code: &str, token: &str, now: Instant) -> Option<SessionInfo> {
        let (info, dropped) = {
            let mut inner = lock(&self.inner);
            let c = inner.codes.remove(&hash(code))?;
            if c.expires <= now {
                return None;
            }
            inner.insert(token, &c.client, c.scope)
        };
        self.announce_revoked(dropped);
        Some(info)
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
        assert!(s.mint_code("c1", "browser@h", Scope::Full, None));
        assert!(s.redeem_code("nope", "t0").is_none());
        let info = s.redeem_code("c1", "t1").unwrap();
        assert_eq!(
            (info.client.as_str(), info.scope),
            ("browser@h", Scope::Full)
        );
        assert!(s.resolve("t1").is_some());
        assert!(s.redeem_code("c1", "t2").is_none());
    }

    #[test]
    fn login_codes_die_with_their_issuer() {
        let s = ClientSessions::new();
        let code = |c: &str, issuer: &str| {
            assert!(s.mint_code(c, "browser@h", Scope::Full, Some(issuer)));
        };
        let dead = |c: &str| assert!(s.redeem_code(c, "new").is_none(), "{c}");

        // Revoked by id.
        let a = s.mint("a", "mac", Scope::Full);
        let b = s.mint("b", "mac", Scope::Full);
        code("by-a", &a.id);
        code("by-b", &b.id);
        assert!(s.mint_code("local", "browser@h", Scope::Full, None));
        assert!(s.revoke_id(&a.id));
        dead("by-a");
        assert!(s.redeem_code("by-b", "from-b").is_some());
        assert!(s.redeem_code("local", "from-local").is_some());
        // A revoked session cannot register one either.
        assert!(!s.mint_code("late", "browser@h", Scope::Full, Some(&a.id)));
        dead("late");

        // Revoked by client name: the issuer's codes, and codes that would sign it in again.
        code("by-b2", &b.id);
        assert!(s.mint_code("for-phone", "phone", Scope::Full, None));
        assert_eq!(s.revoke_client("mac"), 1);
        assert_eq!(s.revoke_client("phone"), 0);
        dead("by-b2");
        dead("for-phone");

        // Evicted by the per-client cap.
        let old = s.mint("old", "tui", Scope::Full);
        code("by-old", &old.id);
        for i in 0..MAX_PER_CLIENT {
            s.mint(&format!("t{i}"), "tui", Scope::Full);
        }
        assert!(!s.exists(&old.id));
        dead("by-old");
    }

    #[test]
    fn login_code_expires() {
        let s = ClientSessions::new();
        let t0 = Instant::now();
        s.mint_code_at("c1", "b", Scope::Full, None, t0);
        s.mint_code_at("c2", "b", Scope::Full, None, t0);
        assert!(s
            .redeem_code_at("c1", "t1", t0 + LOGIN_CODE_TTL - Duration::from_secs(1))
            .is_some());
        // An expired code is gone for good, and is refused.
        assert!(s
            .redeem_code_at("c2", "t2", t0 + LOGIN_CODE_TTL + Duration::from_secs(1))
            .is_none());
        assert!(s.redeem_code_at("c2", "t3", t0).is_none());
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
                None,
                t0 + Duration::from_millis(i as u64),
            );
        }
        assert!(lock(&s.inner).codes.len() <= MAX_CODES);
        assert!(s.redeem_code_at("c0", "t0", t0).is_none());
        assert!(s
            .redeem_code_at(&format!("c{MAX_CODES}"), "t1", t0)
            .is_some());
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
