//! Signers for the octobot subscribe challenge: an ssh-agent at an explicit socket, or an
//! unencrypted private key file.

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

/// Load an unencrypted OpenSSH private key. Refuses an encrypted key, and on unix a file that
/// group or others can access (like ssh does).
pub(crate) fn load_key_file(path: &Path) -> Result<PrivateKey, OctobotError> {
    let bad = |m: String| OctobotError::Signer(format!("key_file {}: {m}", path.display()));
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
    if key.is_encrypted() {
        return Err(bad(
            "the key is encrypted; use an unencrypted key file or an ssh-agent".into(),
        ));
    }
    Ok(key)
}

pub(crate) fn build(spec: SignerSpec) -> Result<Arc<dyn Signer>, OctobotError> {
    match spec {
        SignerSpec::KeyFile(path) => Ok(Arc::new(load_key_file(&path)?)),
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
