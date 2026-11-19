//! ssh keys the daemon holds: octobot `key_file`s and the `[ssh_agent]` key (`/api/keys`).
//!
//! Each key file is loaded once and shared by everything that names it. An encrypted key stays
//! `locked` until a client sends its passphrase ([`AppState::unlock_key`]); the decrypted key
//! lives in memory only, so every daemon start asks again. Users wait for it with
//! [`Keyring::wait_unlocked`].

use crate::state::{lock, AppState};
use orochi_core::{now, Event, KeyState, KeyStatus, Timestamp};
use orochi_octobot::KeyFileError;
use ssh_key::{HashAlg, PrivateKey, PublicKey};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

/// Why `POST /api/keys/unlock` failed.
#[derive(Debug, thiserror::Error)]
pub enum UnlockError {
    #[error("no key {0} is configured")]
    NoKey(String),
    #[error("key {0} is not waiting for a passphrase")]
    NotLocked(String),
    #[error("passphrase is empty")]
    Empty,
    #[error("wrong passphrase")]
    Wrong,
    #[error("{0}")]
    Unusable(String),
}

struct Entry {
    /// The path as first configured (the id clients use).
    configured: String,
    state: KeyState,
    error: Option<String>,
    key: Option<Arc<PrivateKey>>,
    public: Option<PublicKey>,
    used_by: BTreeSet<String>,
    since: Timestamp,
}

impl Entry {
    fn status(&self) -> KeyStatus {
        KeyStatus {
            key_file: self.configured.clone(),
            state: self.state,
            error: self.error.clone(),
            public_key: self.public.as_ref().and_then(|p| p.to_openssh().ok()),
            fingerprint: self
                .public
                .as_ref()
                .map(|p| p.fingerprint(HashAlg::Sha256).to_string()),
            used_by: self.used_by.iter().cloned().collect(),
            since: self.since,
        }
    }

    fn set_state(&mut self, state: KeyState) {
        if self.state != state {
            self.state = state;
            self.since = now();
        }
    }
}

/// The daemon's keys, by expanded path.
pub struct Keyring {
    entries: Mutex<HashMap<PathBuf, Entry>>,
    /// Bumped on every change, so waiters re-check.
    changed: watch::Sender<u64>,
}

impl Default for Keyring {
    fn default() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            changed: watch::channel(0).0,
        }
    }
}

fn expand(configured: &str) -> PathBuf {
    orochi_octobot::expand_tilde(configured.trim())
}

/// Load `path` (decrypting with `passphrase`) on a blocking thread: the KDF is slow. The
/// passphrase is zeroed afterwards (best effort).
async fn load_blocking(
    path: &Path,
    passphrase: Option<String>,
) -> Result<PrivateKey, KeyFileError> {
    let p = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let r = orochi_octobot::load_key_file(&p, passphrase.as_deref());
        if let Some(pass) = passphrase {
            pass.into_bytes().fill(0);
        }
        r
    })
    .await
    .unwrap_or_else(|e| {
        Err(KeyFileError::Unusable {
            path: path.display().to_string(),
            message: format!("loading the key failed: {e}"),
        })
    })
}

/// The public half of a key file, readable even while it is encrypted.
fn read_public(path: &Path) -> Option<PublicKey> {
    PrivateKey::read_openssh_file(path)
        .ok()
        .map(|k| k.public_key().clone())
}

impl Keyring {
    pub fn statuses(&self) -> Vec<KeyStatus> {
        let mut v: Vec<KeyStatus> = lock(&self.entries).values().map(Entry::status).collect();
        v.sort_by(|a, b| a.key_file.cmp(&b.key_file));
        v
    }

    pub fn status(&self, configured: &str) -> Option<KeyStatus> {
        lock(&self.entries)
            .get(&expand(configured))
            .map(Entry::status)
    }

    /// The decrypted key, when it is unlocked.
    pub fn key(&self, configured: &str) -> Option<Arc<PrivateKey>> {
        lock(&self.entries)
            .get(&expand(configured))
            .and_then(|e| e.key.clone())
    }

    /// The public key, also while locked.
    pub fn public(&self, configured: &str) -> Option<PublicKey> {
        lock(&self.entries)
            .get(&expand(configured))
            .and_then(|e| e.public.clone())
    }

    /// Register `configured` for `user` and (re)load it from disk unless it is unlocked.
    /// Returns its status and whether that changed.
    async fn load(&self, configured: &str, user: &str) -> (KeyStatus, bool) {
        let path = expand(configured);
        {
            let mut m = lock(&self.entries);
            let e = m.entry(path.clone()).or_insert_with(|| Entry {
                configured: configured.trim().to_string(),
                state: KeyState::Unusable,
                error: Some("not loaded yet".into()),
                key: None,
                public: None,
                used_by: BTreeSet::new(),
                since: now(),
            });
            let added = e.used_by.insert(user.to_string());
            if e.state == KeyState::Unlocked {
                let st = e.status();
                drop(m);
                if added {
                    self.bump();
                }
                return (st, added);
            }
        }
        let loaded = load_blocking(&path, None).await;
        let public = read_public(&path);
        let mut m = lock(&self.entries);
        let Some(e) = m.get_mut(&path) else {
            // Released meanwhile.
            return (
                KeyStatus {
                    key_file: configured.to_string(),
                    state: KeyState::Unusable,
                    error: Some("released".into()),
                    public_key: None,
                    fingerprint: None,
                    used_by: vec![],
                    since: now(),
                },
                false,
            );
        };
        let before = e.status();
        if e.state != KeyState::Unlocked {
            match loaded {
                Ok(k) => {
                    e.public = Some(k.public_key().clone());
                    e.key = Some(Arc::new(k));
                    e.error = None;
                    e.set_state(KeyState::Unlocked);
                }
                Err(KeyFileError::Encrypted(_)) => {
                    e.public = public;
                    e.error = None;
                    e.set_state(KeyState::Locked);
                }
                Err(err) => {
                    e.public = public;
                    e.error = Some(err.to_string());
                    e.set_state(KeyState::Unusable);
                }
            }
        }
        let st = e.status();
        drop(m);
        let changed = st != before || before.used_by.len() != st.used_by.len();
        if changed {
            self.bump();
        }
        (st, changed)
    }

    /// Stop using keys for `user`; keys nothing uses any more are forgotten (and their
    /// decrypted copy dropped). Returns the statuses that changed.
    pub fn release(&self, user: &str) -> Vec<KeyStatus> {
        let mut changed = Vec::new();
        let mut m = lock(&self.entries);
        m.retain(|_, e| {
            if !e.used_by.remove(user) {
                return true;
            }
            changed.push(e.status());
            !e.used_by.is_empty()
        });
        drop(m);
        if !changed.is_empty() {
            self.bump();
        }
        changed
    }

    /// Wait until `configured` is unlocked; `None` once `stop` fires or the key is released.
    pub async fn wait_unlocked(
        &self,
        configured: &str,
        stop: &watch::Receiver<bool>,
    ) -> Option<Arc<PrivateKey>> {
        let path = expand(configured);
        let mut changed = self.changed.subscribe();
        let mut stop = stop.clone();
        loop {
            match lock(&self.entries).get(&path) {
                None => return None,
                Some(e) if e.key.is_some() => return e.key.clone(),
                Some(_) => {}
            }
            tokio::select! {
                r = changed.changed() => if r.is_err() { return None },
                _ = stop.wait_for(|v| *v) => return None,
            }
        }
    }

    /// Decrypt a locked key with `passphrase`.
    async fn unlock(&self, configured: &str, passphrase: String) -> Result<KeyStatus, UnlockError> {
        let path = expand(configured);
        {
            let m = lock(&self.entries);
            let e = m
                .get(&path)
                .ok_or_else(|| UnlockError::NoKey(configured.to_string()))?;
            if e.state != KeyState::Locked {
                return Err(UnlockError::NotLocked(configured.to_string()));
            }
        }
        if passphrase.is_empty() {
            return Err(UnlockError::Empty);
        }
        let r = load_blocking(&path, Some(passphrase)).await;
        let mut m = lock(&self.entries);
        let e = m
            .get_mut(&path)
            .ok_or_else(|| UnlockError::NoKey(configured.to_string()))?;
        match r {
            Ok(k) => {
                if e.state == KeyState::Unlocked {
                    // Another request won the race; same key either way.
                    return Err(UnlockError::NotLocked(configured.to_string()));
                }
                e.public = Some(k.public_key().clone());
                e.key = Some(Arc::new(k));
                e.error = None;
                e.set_state(KeyState::Unlocked);
                let st = e.status();
                drop(m);
                self.bump();
                Ok(st)
            }
            Err(KeyFileError::WrongPassphrase(_)) => Err(UnlockError::Wrong),
            Err(err) => Err(UnlockError::Unusable(err.to_string())),
        }
    }

    fn bump(&self) {
        self.changed.send_modify(|v| *v = v.wrapping_add(1));
    }

    #[cfg(test)]
    fn path_of(&self, configured: &str) -> Option<PathBuf> {
        lock(&self.entries)
            .get(&expand(configured))
            .map(|_| expand(configured))
    }
}

impl AppState {
    /// Register `key_file` for `user` (`ssh_agent`, `octobot:<forge>`) and load it unless it
    /// is already unlocked; publishes `key_status` when that changed anything.
    pub async fn load_key(&self, key_file: &str, user: &str) -> KeyStatus {
        let (st, changed) = self.keys.load(key_file, user).await;
        if changed {
            if st.state == KeyState::Locked {
                tracing::info!(
                    key_file,
                    user,
                    "ssh key is encrypted; waiting for its passphrase from a client"
                );
            } else if let Some(e) = &st.error {
                tracing::warn!(key_file, user, error = %e, "ssh key is unusable");
            }
            self.publish(Event::KeyStatus { key: st.clone() });
        }
        st
    }

    /// Stop using keys for `user` (a forge removed by a reload, the agent turned off).
    pub fn release_keys(&self, user: &str) {
        for st in self.keys.release(user) {
            self.publish(Event::KeyStatus { key: st });
        }
    }

    /// `POST /api/keys/unlock`: decrypt a locked key; everything waiting on it continues.
    pub async fn unlock_key(
        &self,
        key_file: &str,
        passphrase: String,
    ) -> Result<KeyStatus, UnlockError> {
        let st = self.keys.unlock(key_file, passphrase).await?;
        tracing::info!(key_file, "ssh key unlocked");
        self.publish(Event::KeyStatus { key: st.clone() });
        Ok(st)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ssh_key::{Algorithm, LineEnding};

    fn write_key(dir: &Path, passphrase: Option<&str>) -> String {
        let mut k = PrivateKey::random(&mut ssh_key::rand_core::OsRng, Algorithm::Ed25519).unwrap();
        if let Some(p) = passphrase {
            k = k.encrypt(&mut ssh_key::rand_core::OsRng, p).unwrap();
        }
        let path = dir.join("k");
        std::fs::write(&path, k.to_openssh(LineEnding::LF).unwrap().as_bytes()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        path.display().to_string()
    }

    #[tokio::test]
    async fn locked_key_is_shared_and_unlocked_once() {
        let d = tempfile::tempdir().unwrap();
        let p = write_key(d.path(), Some("hunter2"));
        let ring = Keyring::default();
        let (st, changed) = ring.load(&p, "ssh_agent").await;
        assert!(changed);
        assert_eq!(st.state, KeyState::Locked);
        assert!(st
            .public_key
            .as_deref()
            .unwrap()
            .starts_with("ssh-ed25519 "));
        assert!(st.fingerprint.as_deref().unwrap().starts_with("SHA256:"));
        let (st, _) = ring.load(&p, "octobot:g").await;
        assert_eq!(st.used_by, vec!["octobot:g", "ssh_agent"]);
        assert!(ring.key(&p).is_none());
        assert!(ring.public(&p).is_some());

        let (_tx, stop) = watch::channel(false);
        let waiter = {
            let p = p.clone();
            let ring = Arc::new(ring);
            let r = ring.clone();
            (
                tokio::spawn(async move { r.wait_unlocked(&p, &stop).await.is_some() }),
                ring,
            )
        };
        let (handle, ring) = waiter;
        assert!(matches!(
            ring.unlock(&p, "".into()).await,
            Err(UnlockError::Empty)
        ));
        assert!(matches!(
            ring.unlock(&p, "nope".into()).await,
            Err(UnlockError::Wrong)
        ));
        assert!(matches!(
            ring.unlock("/nope", "x".into()).await,
            Err(UnlockError::NoKey(_))
        ));
        let st = ring.unlock(&p, "hunter2".into()).await.unwrap();
        assert_eq!(st.state, KeyState::Unlocked);
        assert!(handle.await.unwrap(), "the waiter got the key");
        assert!(ring.key(&p).is_some());
        assert!(matches!(
            ring.unlock(&p, "hunter2".into()).await,
            Err(UnlockError::NotLocked(_))
        ));
        // Loading again for another user keeps the decrypted key.
        let (st, _) = ring.load(&p, "octobot:h").await;
        assert_eq!(st.state, KeyState::Unlocked);
    }

    #[tokio::test]
    async fn release_forgets_unused_keys() {
        let d = tempfile::tempdir().unwrap();
        let p = write_key(d.path(), None);
        let ring = Keyring::default();
        assert_eq!(ring.load(&p, "a").await.0.state, KeyState::Unlocked);
        ring.load(&p, "b").await;
        assert_eq!(ring.release("a").len(), 1);
        assert!(ring.path_of(&p).is_some());
        ring.release("b");
        assert!(ring.path_of(&p).is_none());
        assert!(ring.statuses().is_empty());
    }

    #[tokio::test]
    async fn missing_key_is_unusable_and_retried() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("k").display().to_string();
        let ring = Keyring::default();
        let (st, _) = ring.load(&p, "a").await;
        assert_eq!(st.state, KeyState::Unusable);
        assert!(st.error.unwrap().contains("key_file"));
        write_key(d.path(), None);
        assert_eq!(ring.load(&p, "a").await.0.state, KeyState::Unlocked);
    }
}
