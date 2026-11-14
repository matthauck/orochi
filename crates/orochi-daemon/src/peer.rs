//! Who is on the other end of the daemon's Unix socket. A peer whose uid is the daemon's own
//! is the `Local` credential (no token). A peer that is `sshd` is refused: OpenSSH forwarding
//! the socket for a remote client (a key line without `permitopen=` allows that) is not local.

use axum::extract::connect_info::Connected;
use axum::serve::IncomingStream;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use tokio::net::UnixListener;

/// Per-connection facts about a Unix-socket peer, available to `require_token` as
/// `ConnectInfo<UnixPeer>`. TCP connections carry none, so they are never `Local`.
#[derive(Debug, Clone)]
pub struct UnixPeer {
    /// Same uid as the daemon, and not an sshd process.
    pub local: bool,
    /// The peer's pid and its parents up to pid 1 (empty when the pid is unknown). Taken when
    /// the connection is accepted.
    pub ancestors: Vec<u32>,
    /// Set once an agent-descendant refusal has been logged for this connection (shared by the
    /// clones each request gets).
    pub agent_warned: Arc<AtomicBool>,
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

/// Most parent hops [`ancestors`] follows.
const MAX_HOPS: usize = 64;

/// The parent of `pid`, if it can be read.
#[cfg(target_os = "macos")]
pub fn parent_pid(pid: u32) -> Option<u32> {
    let pid = i32::try_from(pid).ok()?;
    // SAFETY: proc_bsdinfo is plain old data, so all-zero is a valid value.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: proc_pidinfo writes at most `size` bytes into `info`, which we own and which is
    // exactly that large.
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size,
        )
    };
    (n == size).then_some(info.pbi_ppid)
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn parent_pid(pid: u32) -> Option<u32> {
    parse_stat_ppid(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

#[cfg(not(unix))]
pub fn parent_pid(_pid: u32) -> Option<u32> {
    None
}

/// The parent pid in a `/proc/<pid>/stat` line: `pid (comm) state ppid ...`. `comm` may hold
/// spaces and parentheses, so the fields start after the LAST `)`.
// Only the Linux build of `parent_pid` calls this; the tests cover it everywhere.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub fn parse_stat_ppid(stat: &str) -> Option<u32> {
    let rest = stat.get(stat.rfind(')')? + 1..)?;
    rest.split_whitespace().nth(1)?.parse().ok()
}

/// `pid` and its parents up to pid 1 (at most [`MAX_HOPS`] hops), stopping at the first
/// unreadable parent or a loop. `pid` itself comes first.
pub fn ancestors(pid: u32) -> Vec<u32> {
    walk_ancestors(pid, parent_pid)
}

/// [`ancestors`] with the parent lookup supplied, so the walk is testable.
pub fn walk_ancestors(pid: u32, parent: impl Fn(u32) -> Option<u32>) -> Vec<u32> {
    let mut chain = vec![pid];
    let mut cur = pid;
    while chain.len() <= MAX_HOPS && cur > 1 {
        let Some(p) = parent(cur) else { break };
        if p == 0 || chain.contains(&p) {
            break;
        }
        chain.push(p);
        cur = p;
    }
    chain
}

impl Connected<IncomingStream<'_, UnixListener>> for UnixPeer {
    fn connect_info(stream: IncomingStream<'_, UnixListener>) -> Self {
        let mut chain = Vec::new();
        let local = match stream.io().peer_cred() {
            Ok(cred) => {
                if let Some(pid) = cred.pid().and_then(|p| u32::try_from(p).ok()) {
                    chain = ancestors(pid);
                }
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
        UnixPeer {
            local,
            ancestors: chain,
            agent_warned: Arc::new(AtomicBool::new(false)),
        }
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

    #[test]
    fn stat_parser_handles_odd_comm() {
        assert_eq!(parse_stat_ppid("42 (bash) S 7 42 42 0"), Some(7));
        assert_eq!(parse_stat_ppid("42 (a) b (c) S 9 42 42 0"), Some(9));
        assert_eq!(parse_stat_ppid("42 (x) S"), None);
        assert_eq!(parse_stat_ppid("garbage"), None);
        assert_eq!(parse_stat_ppid("42 (x) S notanumber"), None);
    }

    #[test]
    fn walk_stops_at_init_loops_errors_and_the_cap() {
        let tree = |p: u32| match p {
            300 => Some(200),
            200 => Some(100),
            100 => Some(1),
            _ => None,
        };
        assert_eq!(walk_ancestors(300, tree), vec![300, 200, 100, 1]);
        assert_eq!(walk_ancestors(1, tree), vec![1]);
        // Unreadable parent: what was found so far.
        assert_eq!(walk_ancestors(999, tree), vec![999]);
        // A loop ends the walk.
        let cyc = |p: u32| Some(if p == 5 { 6 } else { 5 });
        assert_eq!(walk_ancestors(5, cyc), vec![5, 6]);
        // The cap: a chain that never reaches 1.
        let deep = |p: u32| Some(p + 1);
        assert_eq!(walk_ancestors(10, deep).len(), MAX_HOPS + 1);
    }

    #[cfg(unix)]
    #[test]
    fn walking_our_own_pid_includes_our_parent() {
        let chain = ancestors(std::process::id());
        assert_eq!(chain.first(), Some(&std::process::id()));
        // SAFETY: getppid has no preconditions and cannot fail.
        let ppid = unsafe { libc::getppid() } as u32;
        assert!(chain.contains(&ppid), "{chain:?} lacks {ppid}");
    }

    #[cfg(unix)]
    #[test]
    fn own_process_name_is_readable() {
        let name = process_name(std::process::id() as i32).unwrap_or_default();
        assert!(!name.is_empty());
        assert!(!is_ssh_forwarder(&name));
    }
}
