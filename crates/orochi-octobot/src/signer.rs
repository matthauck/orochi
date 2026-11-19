//! Signers for the octobot subscribe challenge: an ssh-agent at an explicit socket, or an
//! OpenSSH private key loaded from a file (decrypted with a passphrase the caller supplies).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use octobot_events::sign::{AgentSigner, Signer};
use ssh_key::{PrivateKey, PublicKey};

use crate::{OctobotError, SignerSpec};

/// Expand a leading `~/` (or a bare `~`) to the home directory.
pub fn expand_tilde(p: &str) -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match (p, home) {
        ("~", Some(h)) => h,
        (p, Some(h)) if p.starts_with("~/") => h.join(&p[2..]),
        (p, _) => PathBuf::from(p),
    }
}

/// Why [`load_key_file`] could not produce a usable key.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum KeyFileError {
    /// The key is passphrase-protected and no passphrase was given.
    #[error("key_file {0}: the key is encrypted and needs its passphrase")]
    Encrypted(String),
    #[error("key_file {0}: wrong passphrase")]
    WrongPassphrase(String),
    /// Missing or unreadable file, too-open permissions, not an OpenSSH key, ...
    #[error("key_file {path}: {message}")]
    Unusable { path: String, message: String },
}

/// Load an OpenSSH private key, decrypting it with `passphrase` if it is encrypted (an
/// unencrypted key ignores it). On unix a file that group or others can access is refused
/// (like ssh does). Decrypting is deliberately slow (bcrypt KDF): call it off the async
/// runtime.
pub fn load_key_file(path: &Path, passphrase: Option<&str>) -> Result<PrivateKey, KeyFileError> {
    let shown = path.display().to_string();
    let bad = |message: String| KeyFileError::Unusable {
        path: shown.clone(),
        message,
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(path).map_err(|e| bad(e.to_string()))?;
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(bad(format!(
                "permissions {mode:04o} are too open; run chmod 600 on it"
            )));
        }
    }
    let key = PrivateKey::read_openssh_file(path).map_err(|e| bad(e.to_string()))?;
    if !key.is_encrypted() {
        return Ok(key);
    }
    match passphrase {
        None => Err(KeyFileError::Encrypted(shown)),
        Some(p) => key
            .decrypt(p.as_bytes())
            .map_err(|_| KeyFileError::WrongPassphrase(shown.clone())),
    }
}

/// A private key loaded (and decrypted) by the caller. Its `Debug` never shows the key.
#[derive(Clone)]
pub struct LoadedKey(Arc<PrivateKey>);

impl LoadedKey {
    pub fn new(key: PrivateKey) -> Self {
        Self(Arc::new(key))
    }

    pub fn from_arc(key: Arc<PrivateKey>) -> Self {
        Self(key)
    }
}

impl std::fmt::Debug for LoadedKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LoadedKey(..)")
    }
}

pub(crate) fn build(spec: SignerSpec) -> Result<Arc<dyn Signer>, OctobotError> {
    match spec {
        SignerSpec::Key(LoadedKey(key)) => Ok(key),
        SignerSpec::Agent { socket, key } => {
            let signer = match socket {
                Some(s) => AgentSigner::new(s),
                None => AgentSigner::from_env().map_err(|_| {
                    OctobotError::Signer(
                        "SSH_AUTH_SOCK is not set; set octobot.ssh_auth_sock or key_file".into(),
                    )
                })?,
            };
            let signer = match key {
                Some(k) => signer.with_key(
                    PublicKey::from_openssh(k.trim())
                        .map_err(|e| OctobotError::Signer(format!("octobot.key: {e}")))?,
                ),
                None => signer,
            };
            Ok(Arc::new(signer))
        }
    }
}
