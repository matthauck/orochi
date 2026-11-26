//! Thin adapter around the `octobot_events` client: a stream of change hints for one GitHub
//! user, with its own types so the rest of orochi never sees octobot's.
//!
//! octobot pushes `Change { repo, kind, action, number }` hints; the consumer refetches from
//! GitHub itself. The stream reconnects forever; each (re)connect yields
//! [`Update::Connected`], meaning changes may have been missed and state should be resynced.

use std::path::PathBuf;
use std::time::Duration;

use futures::{Stream, StreamExt};
use octobot_events::client::{self, Update as Raw};
use octobot_events::Kind as RawKind;

mod signer;

pub use signer::{expand_tilde, load_key_file, KeyFileError, LoadedKey};

#[derive(Debug, thiserror::Error)]
pub enum OctobotError {
    #[error("octobot endpoint: {0}")]
    Endpoint(String),
    #[error("octobot signer: {0}")]
    Signer(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    /// Connected (or reconnected) and subscribed; changes may have been missed.
    Connected,
    /// Refetch this entity.
    Change(Change),
    /// Not connected: an attempt failed or the stream ended. The client retries after
    /// `retry_in` on its own.
    Disconnected {
        cause: DisconnectCause,
        error: String,
        retry_in: Duration,
    },
}

/// Why the stream is down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisconnectCause {
    /// Something the user must fix (no key accepted, unusable signer, bad endpoint or
    /// username); retrying does not help until they do.
    Config,
    /// octobot could not be reached or did not answer.
    Unreachable,
    /// A live stream closed, was aborted or went silent.
    Ended,
}

impl DisconnectCause {
    pub fn as_str(self) -> &'static str {
        match self {
            DisconnectCause::Config => "config",
            DisconnectCause::Unreachable => "unreachable",
            DisconnectCause::Ended => "ended",
        }
    }
}

impl From<client::Cause> for DisconnectCause {
    fn from(c: client::Cause) -> Self {
        match c {
            client::Cause::Config => DisconnectCause::Config,
            client::Cause::Unreachable => DisconnectCause::Unreachable,
            client::Cause::Ended => DisconnectCause::Ended,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub owner: String,
    pub repo: String,
    pub kind: Kind,
    pub action: String,
    /// The pull request or issue, if there is one.
    pub number: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    PullRequest,
    PullRequestReview,
    PullRequestReviewComment,
    CommitComment,
    IssueComment,
    /// A push; one per open PR of the branch, with its number (none without a PR).
    Push,
    /// A check run that completed with a failure (passing runs are covered by the suite).
    CheckRun,
    /// Any check suite action; `completed` means all its runs finished.
    CheckSuite,
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub endpoint: String,
    /// GitHub login.
    pub username: String,
    pub signer: SignerSpec,
}

#[derive(Debug, Clone)]
pub enum SignerSpec {
    /// An ssh-agent: at `socket` (default `$SSH_AUTH_SOCK`), optionally only trying `key`
    /// (an OpenSSH public key line).
    Agent {
        socket: Option<PathBuf>,
        key: Option<String>,
    },
    /// A private key the caller loaded with [`load_key_file`].
    Key(LoadedKey),
}

fn map_kind(k: RawKind) -> Kind {
    match k {
        RawKind::PullRequest => Kind::PullRequest,
        RawKind::PullRequestReview => Kind::PullRequestReview,
        RawKind::PullRequestReviewComment => Kind::PullRequestReviewComment,
        RawKind::CommitComment => Kind::CommitComment,
        RawKind::IssueComment => Kind::IssueComment,
        RawKind::Push => Kind::Push,
        RawKind::CheckRun => Kind::CheckRun,
        RawKind::CheckSuite => Kind::CheckSuite,
    }
}

/// Split `org/repo`; `None` for anything else.
fn split_repo(full: &str) -> Option<(&str, &str)> {
    let (owner, repo) = full.split_once('/')?;
    (!owner.is_empty() && !repo.is_empty() && !repo.contains('/')).then_some((owner, repo))
}

fn map_change(c: client::Change) -> Option<Change> {
    let Some((owner, repo)) = split_repo(&c.repo) else {
        tracing::debug!(repo = %c.repo, "octobot: dropping change with a malformed repo");
        return None;
    };
    Some(Change {
        owner: owner.to_string(),
        repo: repo.to_string(),
        kind: map_kind(c.kind),
        action: c.action,
        number: c.number,
    })
}

fn map_update(u: Raw) -> Option<Update> {
    match u {
        Raw::Reset => Some(Update::Connected),
        Raw::Change(c) => map_change(c).map(Update::Change),
        Raw::Disconnected {
            cause,
            error,
            retry_in,
        } => Some(Update::Disconnected {
            cause: cause.into(),
            error,
            retry_in,
        }),
    }
}

/// The kinds octobot sends us (it sends nothing else): those that can name a PR orochi
/// refetches. A push to a PR arrives as `Push` with the PR's number (octobot sends no hint for
/// `pull_request`/`synchronize`); commit comments are not PR-visible.
const SUBSCRIBED: &[RawKind] = &[
    RawKind::PullRequest,
    RawKind::PullRequestReview,
    RawKind::PullRequestReviewComment,
    RawKind::IssueComment,
    RawKind::Push,
    RawKind::CheckRun,
    RawKind::CheckSuite,
];

/// Subscribe and stay subscribed. Must be called inside a tokio runtime (the client spawns its
/// reconnect loop). Dropping the stream stops it.
pub fn subscribe(s: Settings) -> Result<impl Stream<Item = Update> + Send + Unpin, OctobotError> {
    let uri = s.endpoint.trim();
    if !(uri.starts_with("http://") || uri.starts_with("https://")) {
        return Err(OctobotError::Endpoint(format!(
            "{:?} is not an http(s) URL",
            s.endpoint
        )));
    }
    let signer = signer::build(s.signer)?;
    let raw = client::subscribe(
        client::Config {
            endpoint: uri.to_string(),
            username: s.username,
            kinds: SUBSCRIBED.to_vec(),
        },
        signer,
    );
    Ok(raw.filter_map(|u| std::future::ready(map_update(u))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ssh_key::{Algorithm, LineEnding, PrivateKey};

    #[test]
    fn repo_splitting() {
        assert_eq!(split_repo("org/repo"), Some(("org", "repo")));
        for bad in ["", "org", "/repo", "org/", "a/b/c"] {
            assert_eq!(split_repo(bad), None, "{bad}");
        }
    }

    #[test]
    fn subscribes_to_every_pr_kind() {
        // Anything mapped but left out here is silently never delivered.
        let mut got: Vec<Kind> = SUBSCRIBED.iter().map(|k| map_kind(*k)).collect();
        got.sort_by_key(|k| format!("{k:?}"));
        let mut want = vec![
            Kind::PullRequest,
            Kind::PullRequestReview,
            Kind::PullRequestReviewComment,
            Kind::IssueComment,
            Kind::Push,
            Kind::CheckRun,
            Kind::CheckSuite,
        ];
        want.sort_by_key(|k| format!("{k:?}"));
        assert_eq!(got, want);
    }

    #[test]
    fn kind_mapping() {
        for (raw, want) in [
            (RawKind::PullRequest, Kind::PullRequest),
            (RawKind::PullRequestReview, Kind::PullRequestReview),
            (
                RawKind::PullRequestReviewComment,
                Kind::PullRequestReviewComment,
            ),
            (RawKind::CommitComment, Kind::CommitComment),
            (RawKind::IssueComment, Kind::IssueComment),
            (RawKind::Push, Kind::Push),
            (RawKind::CheckRun, Kind::CheckRun),
            (RawKind::CheckSuite, Kind::CheckSuite),
        ] {
            assert_eq!(map_kind(raw), want);
        }
    }

    #[test]
    fn updates_are_mapped_and_malformed_repos_dropped() {
        assert_eq!(map_update(Raw::Reset), Some(Update::Connected));
        let ok = client::Change {
            repo: "o/r".into(),
            kind: RawKind::IssueComment,
            action: "created".into(),
            number: Some(7),
        };
        assert_eq!(
            map_update(Raw::Change(ok)),
            Some(Update::Change(Change {
                owner: "o".into(),
                repo: "r".into(),
                kind: Kind::IssueComment,
                action: "created".into(),
                number: Some(7),
            }))
        );
        let bad = client::Change {
            repo: "norepo".into(),
            kind: RawKind::Push,
            action: String::new(),
            number: None,
        };
        assert_eq!(map_update(Raw::Change(bad)), None);
    }

    #[test]
    fn disconnected_cause_mapping() {
        for (raw, want) in [
            (client::Cause::Config, DisconnectCause::Config),
            (client::Cause::Unreachable, DisconnectCause::Unreachable),
            (client::Cause::Ended, DisconnectCause::Ended),
        ] {
            assert_eq!(
                map_update(Raw::Disconnected {
                    cause: raw,
                    error: "boom".into(),
                    retry_in: Duration::from_secs(3),
                }),
                Some(Update::Disconnected {
                    cause: want,
                    error: "boom".into(),
                    retry_in: Duration::from_secs(3),
                })
            );
        }
        assert_eq!(DisconnectCause::Config.as_str(), "config");
        assert_eq!(DisconnectCause::Unreachable.as_str(), "unreachable");
        assert_eq!(DisconnectCause::Ended.as_str(), "ended");
    }

    fn write_key(
        dir: &std::path::Path,
        name: &str,
        mode: u32,
        passphrase: Option<&str>,
    ) -> PathBuf {
        let mut key = PrivateKey::random(&mut ssh_key::rand_core::OsRng, Algorithm::Ed25519)
            .expect("generate key");
        if let Some(p) = passphrase {
            key = key
                .encrypt(&mut ssh_key::rand_core::OsRng, p)
                .expect("encrypt");
        }
        let path = dir.join(name);
        std::fs::write(
            &path,
            key.to_openssh(LineEnding::LF).expect("encode").as_bytes(),
        )
        .expect("write key");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).expect("chmod");
        }
        let _ = mode;
        path
    }

    #[test]
    fn key_file_unencrypted_is_loaded() {
        let d = tempfile::tempdir().expect("tempdir");
        let p = write_key(d.path(), "k", 0o600, None);
        assert!(load_key_file(&p, None).is_ok());
        // A passphrase is ignored for an unencrypted key.
        assert!(load_key_file(&p, Some("x")).is_ok());
    }

    #[test]
    fn key_file_encrypted_needs_the_right_passphrase() {
        let d = tempfile::tempdir().expect("tempdir");
        let p = write_key(d.path(), "k", 0o600, Some("hunter2"));
        assert!(matches!(
            load_key_file(&p, None),
            Err(KeyFileError::Encrypted(_))
        ));
        let e = load_key_file(&p, Some("hunter3")).expect_err("wrong");
        assert!(matches!(e, KeyFileError::WrongPassphrase(_)), "{e}");
        assert!(!e.to_string().contains("hunter3"));
        let k = load_key_file(&p, Some("hunter2")).expect("decrypted");
        assert!(!k.is_encrypted());
        assert!(signer::build(SignerSpec::Key(LoadedKey::new(k.clone()))).is_ok());
        assert_eq!(format!("{:?}", LoadedKey::new(k)), "LoadedKey(..)");
    }

    #[cfg(unix)]
    #[test]
    fn key_file_group_readable_is_refused() {
        let d = tempfile::tempdir().expect("tempdir");
        let p = write_key(d.path(), "k", 0o644, None);
        let e = load_key_file(&p, None).expect_err("too open");
        assert!(e.to_string().contains("too open"), "{e}");
    }

    #[test]
    fn key_file_missing_is_an_error() {
        let d = tempfile::tempdir().expect("tempdir");
        assert!(matches!(
            load_key_file(&d.path().join("nope"), None),
            Err(KeyFileError::Unusable { .. })
        ));
    }

    #[test]
    fn agent_spec_validates_key_line() {
        let r = signer::build(SignerSpec::Agent {
            socket: Some("/nonexistent.sock".into()),
            key: Some("not a key".into()),
        });
        assert!(r.is_err());
        let r = signer::build(SignerSpec::Agent {
            socket: Some("/nonexistent.sock".into()),
            key: None,
        });
        assert!(r.is_ok(), "the socket is only opened when signing");
    }

    #[test]
    fn tilde_expansion() {
        let home = std::env::var("HOME").unwrap_or_default();
        if !home.is_empty() {
            assert_eq!(expand_tilde("~/a/b"), PathBuf::from(&home).join("a/b"));
        }
        assert_eq!(expand_tilde("/abs"), PathBuf::from("/abs"));
        assert_eq!(expand_tilde("rel"), PathBuf::from("rel"));
    }
}
