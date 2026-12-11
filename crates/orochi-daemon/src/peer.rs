//! Who is on the other end of the daemon's Unix socket. A peer whose uid is the daemon's own
//! is the `Local` credential (no token). A peer that is `sshd` is refused: OpenSSH forwarding
//! the socket for a remote client (a key line without `permitopen=` allows that) is not local.
//! The peer's ancestry and its `OROCHI_SESSION_ID` tell one of the daemon's agents apart from
//! the user (see `auth::refuse_agent_peer`).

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
    /// `OROCHI_SESSION_ID` from the peer process's environment (as it was at exec), when
    /// readable: every agent session's processes inherit it.
    pub session_env: Option<String>,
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

/// The variable the daemon sets in every agent session (`spec.env`, the tmux harness included).
pub use crate::stop_hook::SESSION_ENV;

/// The value of `name` in a NUL-separated `KEY=value` environment block.
pub fn env_value(block: &[u8], name: &str) -> Option<String> {
    block.split(|b| *b == 0).find_map(|kv| {
        let rest = kv.strip_prefix(name.as_bytes())?.strip_prefix(b"=")?;
        Some(String::from_utf8_lossy(rest).into_owned())
    })
}

/// The environment block of `pid` as it was at exec: `/proc/<pid>/environ` (readable for our
/// own uid's processes). `None` when unreadable.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn process_env(pid: u32) -> Option<Vec<u8>> {
    std::fs::read(format!("/proc/{pid}/environ")).ok()
}

/// The environment block of `pid` as it was at exec, from `sysctl(KERN_PROCARGS2)` (the kernel
/// serves it for processes of our own uid): `argc`, the exec path, NUL padding, `argc` argument
/// strings, then the environment strings. `None` when unreadable. macOS leaves the environment
/// out for Apple platform binaries (`/bin/sh`, `/usr/bin/curl`), so this marker is a best-effort
/// signal there, not a boundary.
#[cfg(target_os = "macos")]
pub fn process_env(pid: u32) -> Option<Vec<u8>> {
    let pid = libc::c_int::try_from(pid).ok()?;
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut size: libc::size_t = 0;
    // SAFETY: a size query (null buffer) on a mib array we own.
    let rc = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || size == 0 {
        return None;
    }
    let mut buf = vec![0u8; size];
    // SAFETY: sysctl writes at most `size` bytes into `buf`, which is that large.
    let rc = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            buf.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return None;
    }
    buf.truncate(size);
    procargs_env(&buf).map(<[u8]>::to_vec)
}

#[cfg(not(unix))]
pub fn process_env(_pid: u32) -> Option<Vec<u8>> {
    None
}

/// The environment part of a `KERN_PROCARGS2` buffer (see [`process_env`]).
// Only the macOS build of `process_env` calls this; the tests cover it everywhere.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn procargs_env(buf: &[u8]) -> Option<&[u8]> {
    let argc = i32::from_ne_bytes(buf.get(..4)?.try_into().ok()?);
    let mut rest = buf.get(4..)?;
    // The exec path, then NUL padding.
    let end = rest.iter().position(|b| *b == 0)?;
    rest = rest.get(end..)?;
    let start = rest.iter().position(|b| *b != 0).unwrap_or(rest.len());
    rest = rest.get(start..)?;
    for _ in 0..argc.max(0) {
        let end = rest.iter().position(|b| *b == 0).unwrap_or(rest.len());
        rest = rest.get((end + 1).min(rest.len())..)?;
    }
    Some(rest)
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
        let mut session_env = None;
        let local = match stream.io().peer_cred() {
            Ok(cred) => {
                if let Some(pid) = cred.pid().and_then(|p| u32::try_from(p).ok()) {
                    chain = ancestors(pid);
                    session_env = process_env(pid)
                        .and_then(|env| env_value(&env, SESSION_ENV))
                        .filter(|v| !v.is_empty());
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
            session_env,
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

    #[test]
    fn env_blocks_parse() {
        let block = b"A=1\0OROCHI_SESSION_ID=S1\0OROCHI_SESSION_IDX=no\0B=\0";
        assert_eq!(env_value(block, SESSION_ENV).as_deref(), Some("S1"));
        assert_eq!(env_value(block, "B").as_deref(), Some(""));
        assert_eq!(env_value(block, "C"), None);
        assert_eq!(env_value(b"OROCHI_SESSION_IDX=no", SESSION_ENV), None);
        // KERN_PROCARGS2: argc, exec path, padding, argv, env.
        let mut buf = 2i32.to_ne_bytes().to_vec();
        buf.extend_from_slice(b"/bin/sh\0\0\0sh\0-c\0X=1\0OROCHI_SESSION_ID=S2\0");
        let env = procargs_env(&buf).unwrap();
        assert_eq!(env_value(env, SESSION_ENV).as_deref(), Some("S2"));
        assert_eq!(env_value(env, "sh"), None);
        assert!(procargs_env(b"\x01").is_none());
    }

    /// Child for [`child_env_is_readable`]: idles while the parent reads its environment.
    #[test]
    #[ignore = "helper process for child_env_is_readable"]
    fn env_test_sleeper() {
        if std::env::var_os(SESSION_ENV).is_some() {
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
    }

    /// A child's environment carries the marker it was given. The child is this test binary,
    /// not `/bin/sleep`: macOS hides the environment of Apple platform binaries.
    #[cfg(unix)]
    #[test]
    fn child_env_is_readable() {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "peer::tests::env_test_sleeper", "--ignored"])
            .env(SESSION_ENV, "S-env-test")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut env = None;
        for _ in 0..50 {
            env = process_env(child.id()).filter(|e| env_value(e, SESSION_ENV).is_some());
            if env.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let _ = child.kill();
        let _ = child.wait();
        let env = env.expect("own uid's child env readable");
        assert_eq!(env_value(&env, SESSION_ENV).as_deref(), Some("S-env-test"));
    }

    #[cfg(unix)]
    #[test]
    fn own_process_name_is_readable() {
        let name = process_name(std::process::id() as i32).unwrap_or_default();
        assert!(!name.is_empty());
        assert!(!is_ssh_forwarder(&name));
    }
}
