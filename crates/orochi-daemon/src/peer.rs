//! Who is on the other end of the daemon's Unix socket. A peer whose uid is the daemon's own
//! is the `Local` credential (no token). A peer that is `sshd` is refused: OpenSSH forwarding
//! the socket for a remote client (a key line without `permitopen=` allows that) is not local.

use axum::extract::connect_info::Connected;
use axum::serve::IncomingStream;
use tokio::net::UnixListener;

/// Per-connection facts about a Unix-socket peer, available to `require_token` as
/// `ConnectInfo<UnixPeer>`. TCP connections carry none, so they are never `Local`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnixPeer {
    /// Same uid as the daemon, and not an sshd process.
    pub local: bool,
}

/// Process names OpenSSH uses for the process that forwards a connection to a socket.
pub fn is_ssh_forwarder(name: &str) -> bool {
    matches!(name.trim(), "sshd" | "sshd-session")
}

/// The local-credential rule: the peer runs as the daemon's user and is not sshd. An unknown
/// name (pid or name unreadable) is allowed; the uid check is the main gate.
pub fn peer_is_local(peer_uid: u32, my_euid: u32, name: Option<&str>) -> bool {
    peer_uid == my_euid && !name.is_some_and(is_ssh_forwarder)
}

/// The name of process `pid`, if it can be read.
#[cfg(target_os = "macos")]
pub fn process_name(pid: i32) -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: proc_name writes at most buf.len() bytes into the buffer we own.
    let n = unsafe { libc::proc_name(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    let n = usize::try_from(n).ok().filter(|n| *n > 0)?;
    Some(String::from_utf8_lossy(buf.get(..n)?).into_owned())
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn process_name(pid: i32) -> Option<String> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    Some(s.trim_end().to_string())
}

#[cfg(not(unix))]
pub fn process_name(_pid: i32) -> Option<String> {
    None
}

impl Connected<IncomingStream<'_, UnixListener>> for UnixPeer {
    fn connect_info(stream: IncomingStream<'_, UnixListener>) -> Self {
        let local = match stream.io().peer_cred() {
            Ok(cred) => {
                // SAFETY: geteuid has no preconditions and cannot fail.
                let me = unsafe { libc::geteuid() };
                let name = cred.pid().and_then(process_name);
                let ok = peer_is_local(cred.uid(), me, name.as_deref());
                if cred.uid() == me && !ok {
                    tracing::warn!(
                        peer = name.as_deref().unwrap_or("?"),
                        "refusing local access to a socket peer that looks like sshd"
                    );
                }
                ok
            }
            Err(_) => false,
        };
        UnixPeer { local }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sshd_names_are_refused() {
        assert!(is_ssh_forwarder("sshd"));
        assert!(is_ssh_forwarder("sshd-session"));
        assert!(is_ssh_forwarder("sshd-session\n"));
        assert!(!is_ssh_forwarder("orochi"));
        assert!(!is_ssh_forwarder("ssh"));
        assert!(!is_ssh_forwarder("sshd-agent-thing"));
    }

    #[test]
    fn local_needs_our_uid_and_not_sshd() {
        assert!(peer_is_local(501, 501, Some("orochi")));
        assert!(peer_is_local(501, 501, None));
        assert!(!peer_is_local(502, 501, Some("orochi")));
        assert!(!peer_is_local(502, 501, None));
        assert!(!peer_is_local(501, 501, Some("sshd")));
        assert!(!peer_is_local(501, 501, Some("sshd-session")));
    }

    #[cfg(unix)]
    #[test]
    fn own_process_name_is_readable() {
        let name = process_name(std::process::id() as i32).unwrap_or_default();
        assert!(!name.is_empty());
        assert!(!is_ssh_forwarder(&name));
    }
}
