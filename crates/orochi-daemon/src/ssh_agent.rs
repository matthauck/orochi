//! orochi's ssh agent for agent sessions (`[ssh_agent]`).
//!
//! The user's own key may need a hardware touch, which stalls `git push` while they are away.
//! Instead each task gets its own agent socket (`SSH_AUTH_SOCK` of its claude process, tmux
//! session and `!` commands), served here with one key kept for this machine (see
//! [`crate::keyring`]; an encrypted one waits for a client to unlock it). The daemon has its
//! own socket too, for the git fetches, clones and pushes it runs itself (`orochi-git`).
//!
//! The protocol is `ssh-agent-lib`'s; orochi only decides what to sign. It signs nothing but
//! ssh logins (`SSH_MSG_USERAUTH_REQUEST` data, so no commit or `ssh-keygen -Y` signatures),
//! and only for a session ssh bound to a host with `session-bind@openssh.com` (OpenSSH 8.9+),
//! whose verified host key `known_hosts` lists for one of the allowed hosts. Requests through a
//! forwarded agent are refused. A refusal adds a note to the task's transcript (rate limited)
//! saying why, so the agent and the user see more than "Permission denied".

use crate::state::{lock, AppState};
use orochi_core::config::SshAgentConfig;
use orochi_core::transcript::SystemLevel;
use orochi_core::TaskId;
use signature::Signer;
use ssh_agent_lib::agent::{listen, Agent, ListeningSocket, Session};
use ssh_agent_lib::error::AgentError;
use ssh_agent_lib::proto::extension::SessionBind;
use ssh_agent_lib::proto::{Extension, Identity, PublicCredential, SignRequest};
use ssh_key::public::KeyData;
use ssh_key::{Algorithm, HashAlg, PublicKey, Signature};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// The keyring user name of the agent's key.
pub const KEY_USER: &str = "ssh_agent";
const SSH_MSG_USERAUTH_REQUEST: u8 = 50;
/// The same refusal is noted in a task's transcript at most this often.
const NOTICE_EVERY: Duration = Duration::from_secs(5 * 60);
/// Host keys from `known_hosts` are re-read this often...
const HOSTS_TTL: Duration = Duration::from_secs(10 * 60);
/// ...or sooner on an unknown host key, but not more often than this.
const HOSTS_RETRY: Duration = Duration::from_secs(30);
/// Session binds kept per connection (OpenSSH's own agent keeps 16).
const MAX_BINDS: usize = 16;

/// Per-task agent sockets and the allowed host keys.
#[derive(Default)]
pub struct AgentSockets {
    /// By task; `None` is the daemon's own socket.
    listeners: Mutex<HashMap<Option<TaskId>, Listener>>,
    dir: Mutex<Option<PathBuf>>,
    hosts: Mutex<HostKeys>,
    /// Replaces the default `known_hosts` files (tests).
    known_hosts_files: Mutex<Option<Vec<PathBuf>>>,
    notices: Mutex<HashMap<(TaskId, &'static str), Instant>>,
}

impl Drop for AgentSockets {
    /// Close every socket.
    fn drop(&mut self) {
        lock(&self.listeners).clear();
    }
}

struct Listener {
    path: PathBuf,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.handle.abort();
        let _ = std::fs::remove_file(&self.path);
    }
}

#[derive(Default)]
struct HostKeys {
    /// The hosts the keys were read for.
    hosts: Vec<String>,
    keys: Vec<(String, KeyData)>,
    read_at: Option<Instant>,
}

/// Why the agent did not sign.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// `[ssh_agent]` is off (removed by a reload).
    Off,
    /// The task's checkout is untrusted ([`crate::trust`]).
    Untrusted,
    /// The request names another key.
    WrongKey,
    /// The data is not an ssh login (commit signing, `ssh-keygen -Y`, ...).
    NotLogin,
    /// ssh did not bind the session to a host (OpenSSH before 8.9, or not OpenSSH).
    Unbound,
    /// The request came through a forwarded agent.
    Forwarded,
    /// The host's key is not in `known_hosts` for an allowed host (its fingerprint).
    Host(String),
    /// The key is encrypted and not unlocked yet.
    Locked,
    /// The key file is unusable (see `/api/keys`).
    Unusable,
    /// RSA or another key type the agent does not sign with, or signing failed.
    Unsupported(String),
}

impl Refusal {
    fn kind(&self) -> &'static str {
        match self {
            Refusal::Off => "off",
            Refusal::Untrusted => "untrusted",
            Refusal::WrongKey => "wrong_key",
            Refusal::NotLogin => "not_login",
            Refusal::Unbound => "unbound",
            Refusal::Forwarded => "forwarded",
            Refusal::Host(_) => "host",
            Refusal::Locked => "locked",
            Refusal::Unusable => "unusable",
            Refusal::Unsupported(_) => "unsupported",
        }
    }

    /// The transcript note for the task, if this is worth telling it.
    fn note(&self, key_file: &str, hosts: &[String]) -> Option<String> {
        let hosts = hosts.join(", ");
        Some(match self {
            Refusal::Off | Refusal::WrongKey => return None,
            Refusal::Untrusted => "orochi's ssh agent does not serve a task that runs untrusted.".into(),
            Refusal::NotLogin => "orochi's ssh agent only signs ssh logins; it refused to sign something else (commit signing and the like are not allowed).".into(),
            Refusal::Unbound => "orochi's ssh agent refused an ssh login that ssh did not bind to a host. It needs OpenSSH 8.9 or newer as the ssh client.".into(),
            Refusal::Forwarded => "orochi's ssh agent refused a request through a forwarded agent (ssh -A); it only signs logins made from this machine.".into(),
            Refusal::Host(fp) => format!("orochi's ssh agent refused an ssh login to a host whose key ({fp}) is not in known_hosts for {hosts}. Add the host to [ssh_agent] hosts in the orochi config if the agent should log in there."),
            Refusal::Locked => format!("ssh logins (git push/fetch over ssh) fail because orochi's ssh key {key_file} is locked. Unlock it in the orochi web UI (it asks for the passphrase)."),
            Refusal::Unusable => format!("ssh logins fail because orochi's ssh key {key_file} cannot be loaded; see the key in the orochi web UI."),
            Refusal::Unsupported(why) => format!("orochi's ssh agent could not sign with {key_file}: {why}. Use an ed25519 or ecdsa key."),
        })
    }
}

/// A host the session was bound to by `session-bind@openssh.com` (signature verified).
#[derive(Debug, Clone)]
pub struct Bound {
    pub session_id: Vec<u8>,
    pub host_key: KeyData,
    pub forwarding: bool,
}

/// The session id of ssh login data (`string session_id, byte SSH_MSG_USERAUTH_REQUEST, ...`,
/// RFC 4252 §7); `None` for anything else.
pub fn login_session_id(data: &[u8]) -> Option<&[u8]> {
    let len = u32::from_be_bytes(data.get(..4)?.try_into().ok()?) as usize;
    let id = data.get(4..4usize.checked_add(len)?)?;
    (*data.get(4 + len)? == SSH_MSG_USERAUTH_REQUEST).then_some(id)
}

/// The host key a login signature is for: the bind with the login's session id.
pub fn bound_host<'a>(binds: &'a [Bound], data: &[u8]) -> Result<&'a KeyData, Refusal> {
    if binds.iter().any(|b| b.forwarding) {
        return Err(Refusal::Forwarded);
    }
    let id = login_session_id(data).ok_or(Refusal::NotLogin)?;
    binds
        .iter()
        .find(|b| b.session_id == id)
        .map(|b| &b.host_key)
        .ok_or(Refusal::Unbound)
}

/// Host keys in `ssh-keygen -F` output (plain or hashed entries); `@cert-authority` and
/// `@revoked` lines are skipped.
pub fn parse_known_hosts_lines(out: &str) -> Vec<KeyData> {
    out.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with('@'))
        .filter_map(|l| {
            let mut t = l.split_whitespace().skip(1);
            let (alg, b64) = (t.next()?, t.next()?);
            PublicKey::from_openssh(&format!("{alg} {b64}"))
                .ok()
                .map(|k| k.key_data().clone())
        })
        .collect()
}

fn default_known_hosts_files() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        let ssh = PathBuf::from(home).join(".ssh");
        v.push(ssh.join("known_hosts"));
        v.push(ssh.join("known_hosts2"));
    }
    v.push("/etc/ssh/ssh_known_hosts".into());
    v.push("/etc/ssh/ssh_known_hosts2".into());
    v
}

/// The keys `known_hosts` `files` list for each of `hosts`, via `ssh-keygen -F` (which also
/// matches hashed entries).
async fn read_host_keys(hosts: &[String], files: &[PathBuf]) -> Vec<(String, KeyData)> {
    let mut out = Vec::new();
    for host in hosts {
        for f in files.iter().filter(|f| f.is_file()) {
            let r = tokio::process::Command::new("ssh-keygen")
                .arg("-F")
                .arg(host)
                .arg("-f")
                .arg(f)
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .output()
                .await;
            match r {
                Ok(o) => {
                    for k in parse_known_hosts_lines(&String::from_utf8_lossy(&o.stdout)) {
                        out.push((host.clone(), k));
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "ssh agent: could not run ssh-keygen -F");
                    return out;
                }
            }
        }
    }
    out
}

fn fingerprint(k: &KeyData) -> String {
    k.fingerprint(HashAlg::Sha256).to_string()
}

/// A Unix listener whose `accept` never fails: `ssh-agent-lib`'s `listen` returns on the first
/// accept error, which would leave the socket file in place with nothing serving it (every ssh
/// then gets "connection refused" until the task's session restarts). An error (`EMFILE`, a
/// client that hung up before the accept, ...) is logged and the accept retried after a pause
/// that grows while errors repeat.
#[derive(Debug)]
struct KeepListening {
    listener: tokio::net::UnixListener,
    task: Option<TaskId>,
}

/// The pause after the first of consecutive accept errors; it doubles up to [`ACCEPT_PAUSE_MAX`].
const ACCEPT_PAUSE: Duration = Duration::from_millis(50);
const ACCEPT_PAUSE_MAX: Duration = Duration::from_secs(2);

#[ssh_agent_lib::async_trait]
impl ListeningSocket for KeepListening {
    type Stream = tokio::net::UnixStream;

    async fn accept(&mut self) -> std::io::Result<Self::Stream> {
        let mut pause = ACCEPT_PAUSE;
        loop {
            match self.listener.accept().await {
                Ok((s, _)) => return Ok(s),
                Err(e) => {
                    tracing::warn!(task = ?self.task, error = %e,
                        "ssh agent: accept failed; retrying");
                    tokio::time::sleep(pause).await;
                    pause = (pause * 2).min(ACCEPT_PAUSE_MAX);
                }
            }
        }
    }
}

/// One connection to a socket: its session binds, and which task it serves (`None`: the
/// daemon's own git).
#[derive(Clone)]
struct TaskAgent {
    app: Weak<AppState>,
    task: Option<TaskId>,
    binds: Vec<Bound>,
}

#[ssh_agent_lib::async_trait]
impl Session for TaskAgent {
    async fn request_identities(&mut self) -> Result<Vec<Identity>, AgentError> {
        let Some(app) = self.app.upgrade() else {
            return Ok(vec![]);
        };
        let Some(cfg) = app.ssh_agent_config() else {
            return Ok(vec![]);
        };
        if let Some(t) = &self.task {
            if app.untrusted_id(t).await {
                return Ok(vec![]);
            }
        }
        // Listed while locked too: the login then fails with a note saying to unlock it.
        Ok(app
            .keys
            .public(&cfg.key_file)
            .map(|p| Identity {
                credential: PublicCredential::Key(p.key_data().clone()),
                comment: "orochi".into(),
            })
            .into_iter()
            .collect())
    }

    async fn sign(&mut self, req: SignRequest) -> Result<Signature, AgentError> {
        let app = self.app.upgrade().ok_or(AgentError::Failure)?;
        match app.agent_sign(self.task.as_ref(), &self.binds, &req).await {
            Ok(sig) => Ok(sig),
            Err(r) => {
                app.agent_refused(self.task.as_ref(), &r).await;
                Err(AgentError::Failure)
            }
        }
    }

    async fn extension(&mut self, ext: Extension) -> Result<Option<Extension>, AgentError> {
        match ext.parse_message::<SessionBind>() {
            Ok(Some(b)) => {
                if b.verify_signature().is_err() || self.binds.len() >= MAX_BINDS {
                    return Err(AgentError::Failure);
                }
                self.binds.push(Bound {
                    session_id: b.session_id,
                    host_key: b.host_key,
                    forwarding: b.is_forwarding,
                });
                Ok(None)
            }
            // Not an extension this agent knows.
            Ok(None) | Err(_) => Err(AgentError::Failure),
        }
    }
}

impl Agent<KeepListening> for TaskAgent {
    fn new_session(&mut self, _socket: &tokio::net::UnixStream) -> impl Session {
        self.clone()
    }
}

impl AppState {
    /// `[ssh_agent]`, when configured and enabled.
    pub fn ssh_agent_config(&self) -> Option<SshAgentConfig> {
        self.config().ssh_agent.clone().filter(|c| c.enabled)
    }

    /// Hosts the agent may log in to: `hosts`, else the enabled forges' hosts.
    fn agent_hosts(&self, cfg: &SshAgentConfig) -> Vec<String> {
        let mut v: Vec<String> = if cfg.hosts.is_empty() {
            self.config()
                .forges
                .iter()
                .filter(|f| f.enabled)
                .map(|f| f.host.clone())
                .collect()
        } else {
            cfg.hosts.clone()
        };
        v.iter_mut().for_each(|h| *h = h.trim().to_string());
        v.sort();
        v.dedup();
        v
    }

    /// Load the agent's key and point the daemon's own git at its socket, or undo both when
    /// `[ssh_agent]` is off; cached host keys are forgotten. At startup and after a reload.
    pub async fn start_ssh_agent(self: &Arc<Self>) {
        *lock(&self.ssh_agent.hosts) = HostKeys::default();
        match self.ssh_agent_config() {
            Some(c) => {
                // Same file as before: keep it (an unlocked key stays unlocked).
                let same = self
                    .keys
                    .status(&c.key_file)
                    .is_some_and(|s| s.used_by.iter().any(|u| u == KEY_USER));
                if !same {
                    self.release_keys(KEY_USER);
                }
                self.load_key(&c.key_file, KEY_USER).await;
                orochi_git::set_ssh_auth_sock(self.agent_socket(None).await);
            }
            None => {
                self.release_keys(KEY_USER);
                orochi_git::set_ssh_auth_sock(None);
                lock(&self.ssh_agent.listeners).clear();
            }
        }
    }

    /// At startup, before any agent session starts: while the agent's key is locked, wait for
    /// a client to unlock it, at most `start_wait_secs`. The API is already up by then, so the
    /// web client shows its unlock dialog; sessions that started first would fail their first
    /// `git fetch` / `push` and stall. Returns at once without `[ssh_agent]`, with a key that
    /// is not encrypted or unusable, once the key is released (a reload turned the agent off),
    /// and on shutdown.
    pub async fn session_start_gate(&self) {
        let Some(cfg) = self.ssh_agent_config() else {
            return;
        };
        let locked = self
            .keys
            .status(&cfg.key_file)
            .is_some_and(|s| s.state == orochi_core::KeyState::Locked);
        if !locked || cfg.start_wait_secs == 0 {
            return;
        }
        tracing::info!(
            key_file = cfg.key_file,
            wait_secs = cfg.start_wait_secs,
            "ssh agent key is locked: agent sessions start once a client unlocks it"
        );
        let stop = self.shutdown.subscribe();
        let wait = Duration::from_secs(cfg.start_wait_secs);
        match tokio::time::timeout(wait, self.keys.wait_unlocked(&cfg.key_file, &stop)).await {
            Ok(Some(_)) => tracing::info!("ssh agent key unlocked: starting agent sessions"),
            Ok(None) => {}
            Err(_) => tracing::warn!(
                wait_secs = cfg.start_wait_secs,
                "ssh agent key still locked: starting agent sessions anyway (their ssh logins \
                 fail until it is unlocked)"
            ),
        }
    }

    /// Use these `known_hosts` files instead of the user's and the system's (tests).
    pub fn set_known_hosts_files(&self, files: Vec<PathBuf>) {
        *lock(&self.ssh_agent.known_hosts_files) = Some(files);
        *lock(&self.ssh_agent.hosts) = HostKeys::default();
    }

    /// The agent socket for `task`, listening from now on; `None` when `[ssh_agent]` is off
    /// or the socket cannot be made (logged).
    pub async fn ssh_agent_socket(self: &Arc<Self>, task: &TaskId) -> Option<PathBuf> {
        self.agent_socket(Some(task)).await
    }

    /// The socket of `task`, or the daemon's own with `None`.
    async fn agent_socket(self: &Arc<Self>, task: Option<&TaskId>) -> Option<PathBuf> {
        let cfg = self.ssh_agent_config()?;
        if self.keys.status(&cfg.key_file).is_none() {
            self.load_key(&cfg.key_file, KEY_USER).await;
        }
        let owner = task.cloned();
        if let Some(l) = lock(&self.ssh_agent.listeners).get(&owner) {
            if !l.handle.is_finished() && l.path.exists() {
                return Some(l.path.clone());
            }
        }
        let dir = self.agent_dir()?;
        let name = task.map_or("orochi", TaskId::as_str);
        let path = dir.join(format!("{name}.sock"));
        let _ = std::fs::remove_file(&path);
        let listener = match tokio::net::UnixListener::bind(&path) {
            Ok(l) => l,
            Err(e) => {
                tracing::warn!(task = ?task, path = %path.display(), error = %e,
                    "ssh agent: could not listen");
                return None;
            }
        };
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        let agent = TaskAgent {
            app: Arc::downgrade(self),
            task: owner.clone(),
            binds: Vec::new(),
        };
        let t = owner.clone();
        let listener = KeepListening {
            listener,
            task: owner.clone(),
        };
        let handle = tokio::spawn(async move {
            if let Err(e) = listen(listener, agent).await {
                tracing::warn!(task = ?t, error = %e, "ssh agent socket stopped");
            }
        });
        lock(&self.ssh_agent.listeners).insert(
            owner,
            Listener {
                path: path.clone(),
                handle,
            },
        );
        Some(path)
    }

    /// Stop serving `task` (archived or deleted).
    pub(crate) fn close_ssh_agent(&self, task: &TaskId) {
        lock(&self.ssh_agent.listeners).remove(&Some(task.clone()));
        lock(&self.ssh_agent.notices).retain(|(t, _), _| t != task);
    }

    /// The socket directory, `<data dir>/ssh-agent` (mode 0700, ours, not a symlink), made on
    /// first use with stale sockets removed. There is deliberately no fallback outside the data
    /// dir (a shared `/tmp` can be planted): when that path is too long for a socket address
    /// (`sun_path` is 104 bytes on macOS), the agent is unavailable.
    fn agent_dir(&self) -> Option<PathBuf> {
        if let Some(d) = lock(&self.ssh_agent.dir).clone() {
            return Some(d);
        }
        let dir = self.info.data_dir.join("ssh-agent");
        // "<dir>/<26-char task id>.sock"
        if dir.as_os_str().len() + 32 > orochi_core::config::MAX_SOCKET_PATH {
            tracing::warn!(dir = %dir.display(),
                "ssh agent: the data dir path is too long for a socket; agents keep your own ssh agent");
            return None;
        }
        let prepare = |d: &Path| -> anyhow::Result<()> {
            std::fs::create_dir_all(&self.info.data_dir)?;
            crate::prepare_socket_dir(d)?;
            for e in std::fs::read_dir(d)?.flatten() {
                if e.path().extension().is_some_and(|x| x == "sock") {
                    let _ = std::fs::remove_file(e.path());
                }
            }
            Ok(())
        };
        if let Err(e) = prepare(&dir) {
            tracing::warn!(dir = %dir.display(), error = %e, "ssh agent: unusable socket directory");
            return None;
        }
        *lock(&self.ssh_agent.dir) = Some(dir.clone());
        Some(dir)
    }

    /// The allowed host `key` belongs to, re-reading `known_hosts` when it is stale.
    async fn allowed_host(&self, cfg: &SshAgentConfig, key: &KeyData) -> Option<String> {
        let hosts = self.agent_hosts(cfg);
        let find = |h: &HostKeys| {
            h.keys
                .iter()
                .find(|(_, k)| k == key)
                .map(|(host, _)| host.clone())
        };
        {
            let h = lock(&self.ssh_agent.hosts);
            let age = h.read_at.filter(|_| h.hosts == hosts).map(|t| t.elapsed());
            if age.is_some_and(|a| a < HOSTS_TTL) {
                if let Some(found) = find(&h) {
                    return Some(found);
                }
            }
            // An unknown key: re-read, unless that was just done.
            if age.is_some_and(|a| a < HOSTS_RETRY) {
                return None;
            }
        }
        let files = lock(&self.ssh_agent.known_hosts_files)
            .clone()
            .unwrap_or_else(default_known_hosts_files);
        let keys = read_host_keys(&hosts, &files).await;
        let mut h = lock(&self.ssh_agent.hosts);
        *h = HostKeys {
            hosts,
            keys,
            read_at: Some(Instant::now()),
        };
        find(&h)
    }

    /// Decide on and make one signature for `task`.
    async fn agent_sign(
        &self,
        task: Option<&TaskId>,
        binds: &[Bound],
        req: &SignRequest,
    ) -> Result<Signature, Refusal> {
        let cfg = self.ssh_agent_config().ok_or(Refusal::Off)?;
        if let Some(t) = task {
            if self.untrusted_id(t).await {
                return Err(Refusal::Untrusted);
            }
        }
        let public = self.keys.public(&cfg.key_file).ok_or(Refusal::Unusable)?;
        match &req.credential {
            PublicCredential::Key(k) if k == public.key_data() => {}
            _ => return Err(Refusal::WrongKey),
        }
        let host_key = bound_host(binds, &req.data)?;
        let host = self
            .allowed_host(&cfg, host_key)
            .await
            .ok_or_else(|| Refusal::Host(fingerprint(host_key)))?;
        let key = self.keys.key(&cfg.key_file).ok_or(Refusal::Locked)?;
        if !matches!(
            key.algorithm(),
            Algorithm::Ed25519 | Algorithm::Ecdsa { .. }
        ) {
            return Err(Refusal::Unsupported(format!(
                "{} keys are not supported",
                key.algorithm()
            )));
        }
        let sig = key
            .try_sign(&req.data)
            .map_err(|e| Refusal::Unsupported(e.to_string()))?;
        tracing::info!(task = ?task, %host, "ssh agent signed a login");
        Ok(sig)
    }

    /// Log a refusal and tell the task why (once per kind per [`NOTICE_EVERY`]).
    async fn agent_refused(&self, task: Option<&TaskId>, r: &Refusal) {
        tracing::warn!(task = ?task, refusal = ?r, "ssh agent refused to sign");
        // The daemon's own git has no transcript; the log line is all.
        let Some(task) = task else {
            return;
        };
        let Some(cfg) = self.ssh_agent_config() else {
            return;
        };
        let Some(text) = r.note(&cfg.key_file, &self.agent_hosts(&cfg)) else {
            return;
        };
        {
            let mut n = lock(&self.ssh_agent.notices);
            let k = (task.clone(), r.kind());
            if n.get(&k).is_some_and(|t| t.elapsed() < NOTICE_EVERY) {
                return;
            }
            n.insert(k, Instant::now());
        }
        let session = self.session_handle(task).map(|h| h.session_id.clone());
        self.system_note(task, session.as_ref(), SystemLevel::Warning, text)
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn login_data(session_id: &[u8]) -> Vec<u8> {
        let mut d = (session_id.len() as u32).to_be_bytes().to_vec();
        d.extend_from_slice(session_id);
        d.push(SSH_MSG_USERAUTH_REQUEST);
        d.extend_from_slice(b"rest");
        d
    }

    fn key_data() -> KeyData {
        ssh_key::PrivateKey::random(&mut ssh_key::rand_core::OsRng, Algorithm::Ed25519)
            .unwrap()
            .public_key()
            .key_data()
            .clone()
    }

    #[test]
    fn only_login_data_has_a_session_id() {
        assert_eq!(login_session_id(&login_data(b"sid")), Some(&b"sid"[..]));
        let mut not_login = login_data(b"sid");
        not_login[7] = 60;
        assert_eq!(login_session_id(&not_login), None);
        assert_eq!(login_session_id(b"SSHSIG\0\0\0\x03git"), None);
        assert_eq!(login_session_id(&[0, 0, 0, 9, 1]), None);
        assert_eq!(login_session_id(&[0xff, 0xff, 0xff, 0xff]), None);
        assert_eq!(login_session_id(&[]), None);
    }

    #[test]
    fn a_login_needs_a_bind_for_its_session() {
        let k = key_data();
        let b = |id: &[u8], forwarding| Bound {
            session_id: id.to_vec(),
            host_key: k.clone(),
            forwarding,
        };
        assert_eq!(bound_host(&[b(b"s1", false)], &login_data(b"s1")), Ok(&k));
        assert_eq!(
            bound_host(&[b(b"s1", false)], &login_data(b"s2")),
            Err(Refusal::Unbound)
        );
        assert_eq!(bound_host(&[], &login_data(b"s1")), Err(Refusal::Unbound));
        assert_eq!(
            bound_host(&[b(b"s1", false)], b"not a login"),
            Err(Refusal::NotLogin)
        );
        assert_eq!(
            bound_host(&[b(b"s0", true), b(b"s1", false)], &login_data(b"s1")),
            Err(Refusal::Forwarded)
        );
    }

    #[test]
    fn parses_ssh_keygen_find_output() {
        let pk = ssh_key::PrivateKey::random(&mut ssh_key::rand_core::OsRng, Algorithm::Ed25519)
            .unwrap()
            .public_key()
            .to_openssh()
            .unwrap();
        let out = format!(
            "# Host github.com found: line 3\ngithub.com {pk}\n|1|c2FsdA==|aGFzaA== {pk}\n@cert-authority *.example {pk}\n\ngarbage\n"
        );
        let keys = parse_known_hosts_lines(&out);
        assert_eq!(keys.len(), 2);
        assert_eq!(keys[0], *PublicKey::from_openssh(&pk).unwrap().key_data());
    }

    #[test]
    fn notes_say_what_to_do() {
        let hosts = vec!["github.com".to_string()];
        assert!(Refusal::Locked
            .note("~/.ssh/k", &hosts)
            .unwrap()
            .contains("Unlock it"));
        assert!(Refusal::Host("SHA256:x".into())
            .note("k", &hosts)
            .unwrap()
            .contains("github.com"));
        assert!(Refusal::WrongKey.note("k", &hosts).is_none());
    }
}
