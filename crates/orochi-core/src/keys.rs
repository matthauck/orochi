//! Wire types for the ssh keys the daemon holds (`/api/keys`): the octobot `key_file`s and the
//! `[ssh_agent]` key. An encrypted key waits `locked` until a client sends its passphrase.

use crate::Timestamp;
use serde::{Deserialize, Serialize};

/// `locked` | `unlocked` | `unusable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyState {
    /// Encrypted; waiting for `POST /api/keys/unlock`.
    Locked,
    /// Loaded (decrypted) in daemon memory.
    Unlocked,
    /// Missing, unreadable, too-open permissions or not an OpenSSH key (see `error`).
    Unusable,
}

/// One key file the daemon uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyStatus {
    /// The path as written in the config (the key's id in `POST /api/keys/unlock`).
    pub key_file: String,
    pub state: KeyState,
    /// Why the key is `unusable`.
    #[serde(default)]
    pub error: Option<String>,
    /// OpenSSH public key line (readable even while locked), to add to a forge account.
    #[serde(default)]
    pub public_key: Option<String>,
    /// SHA256 fingerprint of the public key, as `ssh-keygen -l` prints it.
    #[serde(default)]
    pub fingerprint: Option<String>,
    /// What uses the key: `ssh_agent`, `octobot:<forge id>`.
    pub used_by: Vec<String>,
    /// When `state` last changed.
    pub since: Timestamp,
}
