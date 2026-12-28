//! Profiles and SSH tunnels to remote daemons (docs/remote.md).
//!
//! Plain blocking code: `connect` runs before the async runtime starts, so a command run with
//! `--profile` can export `OROCHI_DAEMON_URL` / `OROCHI_TOKEN` and every client command works
//! against the remote unchanged. One detached supervisor (`orochi profile tunnel <name>`) per
//! profile owns the `ssh -N -L` process and restarts it with backoff; its pid and log live in
//! `<data_dir>/profiles/<name>/`. No session token is ever cached: every connect mints one.
//! A token goes to the local port only while that supervisor's `ssh` is what listens there (see
//! `owns_port`): a port that merely answers may belong to any program on this machine.

use anyhow::{bail, Context};
use orochi_core::profiles::{Profile, Profiles, Target, TEMPLATE};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Login-shell wrapper for the remote command when `remote_orochi` is not set. ssh runs the
/// command with a non-login shell, so run it through a login shell (the user's profile PATH)
/// with the usual install dirs added. `{}` is replaced by the `orochi session new ...` command.
const LOGIN_SHELL_WRAPPER: &str =
    "exec \"${SHELL:-/bin/sh}\" -lc 'PATH=\"$HOME/.local/bin:$HOME/.cargo/bin:$PATH\"; {}'";

/// The `session new` arguments an ssh profile runs remotely (after the orochi binary).
fn session_args(client: &str) -> String {
    format!("session new --client {client} --scope full")
}

/// This machine's short hostname as a client name (`^[A-Za-z0-9._@-]{1,64}$`): the domain is
/// dropped, other characters become `-`; `cli` when it cannot be read.
pub fn client_name() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: gethostname writes at most buf.len() bytes into the buffer we own.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast::<libc::c_char>(), buf.len()) };
    if rc != 0 {
        return "cli".to_string();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    sanitize_client_name(&String::from_utf8_lossy(&buf[..end]))
}

/// `<prefix>@<short host>` as a client name, cut to the 64 characters the daemon allows.
pub fn client_label(prefix: &str) -> String {
    format!("{prefix}@{}", client_name())
        .chars()
        .take(64)
        .collect()
}

fn sanitize_client_name(host: &str) -> String {
    let short = host.trim().split('.').next().unwrap_or_default();
    let name: String = short
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '@' | '-') {
                c
            } else {
                '-'
            }
        })
        .take(64)
        .collect();
    if name.chars().all(|c| c == '-') {
        "cli".to_string()
    } else {
        name
    }
}

/// How long `connect` waits for a fresh tunnel to answer.
const UP_TIMEOUT: Duration = Duration::from_secs(30);

/// ssh gives up on an unreachable host after this many seconds (instead of the OS default).
const SSH_CONNECT_TIMEOUT: &str = "ConnectTimeout=10";

pub fn profiles_path(config_dir: &Path) -> PathBuf {
    config_dir.join("profiles.toml")
}

/// Read `profiles.toml` (missing file: just `local`).
pub fn load(config_dir: &Path) -> anyhow::Result<Profiles> {
    let path = profiles_path(config_dir);
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
            Profiles::parse(&text, &home).with_context(|| path.display().to_string())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Profiles::default()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Write the commented template if `path` does not exist yet.
pub fn ensure_template(path: &Path) -> std::io::Result<()> {
    if path.exists() {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, TEMPLATE)
}

/// `<data_dir>/profiles/<name>`: tunnel pid and log.
pub fn state_dir(data_dir: &Path, name: &str) -> PathBuf {
    data_dir.join("profiles").join(name)
}

/// The ssh binary (`OROCHI_SSH` overrides it, for tests).
pub fn ssh_bin() -> String {
    std::env::var("OROCHI_SSH")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "ssh".into())
}

/// Arguments of the long-running forward. `BatchMode` so a detached ssh never waits on a prompt;
/// `ControlPath=none` so this ssh holds the local port itself (a shared `ControlMaster`
/// connection would hold it instead), where `owns_port` can see it.
pub fn forward_args(
    dest: &str,
    remote_port: u16,
    local_port: u16,
    extra: &[String],
) -> Vec<String> {
    let mut a: Vec<String> = [
        "-N",
        "-o",
        "ExitOnForwardFailure=yes",
        "-o",
        "ControlPath=none",
        "-o",
        "ServerAliveInterval=15",
        "-o",
        "ServerAliveCountMax=3",
        "-o",
        "BatchMode=yes",
        "-o",
        SSH_CONNECT_TIMEOUT,
        "-L",
    ]
    .map(String::from)
    .to_vec();
    a.push(format!("127.0.0.1:{local_port}:127.0.0.1:{remote_port}"));
    a.extend(extra.iter().cloned());
    a.extend(["--".to_string(), dest.to_string()]);
    a
}

/// Arguments of the one-shot `ssh <dest> '<orochi> session new --client <client> --scope full'`.
pub fn token_args(
    dest: &str,
    remote_orochi: Option<&str>,
    client: &str,
    extra: &[String],
) -> Vec<String> {
    let cmd = match remote_orochi {
        Some(o) => format!("{o} {}", session_args(client)),
        None => LOGIN_SHELL_WRAPPER.replace("{}", &format!("orochi {}", session_args(client))),
    };
    let mut a: Vec<String> = ["-o", "BatchMode=yes", "-o", SSH_CONNECT_TIMEOUT]
        .map(String::from)
        .to_vec();
    a.extend(extra.iter().cloned());
    a.extend(["--".to_string(), dest.to_string(), cmd]);
    a
}

/// `http://127.0.0.1:<port>` -> the socket address, for the plain-TCP health check.
fn addr_of(url: &str) -> Option<SocketAddr> {
    let rest = url.strip_prefix("http://")?;
    let hostport = rest.split('/').next()?;
    use std::net::ToSocketAddrs;
    hostport.to_socket_addrs().ok()?.next()
}

/// Status code of a tiny HTTP/1.0 GET (no TLS; http:// URLs only).
fn http_status(url: &str, path: &str) -> Option<u16> {
    let addr = addr_of(url)?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    s.set_write_timeout(Some(Duration::from_secs(2))).ok()?;
    write!(
        s,
        "GET {path} HTTP/1.0\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )
    .ok()?;
    let mut head = [0u8; 64];
    let n = s.read(&mut head).ok()?;
    let line = String::from_utf8_lossy(&head[..n]);
    line.split_whitespace().nth(1)?.parse().ok()
}

/// The daemon at `url` answers `/api/health`.
pub fn healthy(url: &str) -> bool {
    http_status(url, "/api/health") == Some(200)
}

/// Something accepts TCP connections at `url` (for a tunnel: ssh has logged in and listens).
fn port_open(url: &str) -> bool {
    addr_of(url).is_some_and(|a| TcpStream::connect_timeout(&a, Duration::from_secs(1)).is_ok())
}

fn pid_alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Pid of a live tunnel supervisor for this state dir.
pub fn running_pid(dir: &Path) -> Option<u32> {
    let pid: u32 = std::fs::read_to_string(dir.join("tunnel.pid"))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    pid_alive(pid).then_some(pid)
}

/// This profile's own tunnel holds `127.0.0.1:<port>`: the supervisor of this state dir is
/// running and a process of its group (itself and its ssh) listens there. Connections to that
/// address then reach that listener, and no other program can bind it meanwhile.
fn owns_port(dir: &Path, port: u16) -> bool {
    running_pid(dir).is_some_and(|group| group_listens(group, port))
}

/// Some process of process group `group` listens on `127.0.0.1:<port>`.
#[cfg(target_os = "linux")]
fn group_listens(group: u32, port: u16) -> bool {
    let Ok(table) = std::fs::read_to_string("/proc/net/tcp") else {
        return false;
    };
    let sockets = listening_sockets(&table, port);
    if sockets.is_empty() {
        return false;
    }
    let Ok(procs) = std::fs::read_dir("/proc") else {
        return false;
    };
    procs
        .flatten()
        .filter(|p| {
            let pid = p.file_name().to_str().and_then(|n| n.parse::<i32>().ok());
            // SAFETY: getpgid only reads the process table.
            pid.is_some_and(|pid| u32::try_from(unsafe { libc::getpgid(pid) }) == Ok(group))
        })
        .filter_map(|p| std::fs::read_dir(p.path().join("fd")).ok())
        .flat_map(|fds| fds.flatten())
        .filter_map(|fd| std::fs::read_link(fd.path()).ok())
        .any(|link| {
            link.to_str()
                .is_some_and(|l| sockets.iter().any(|s| s == l))
        })
}

/// The `socket:[inode]` names (as `/proc/<pid>/fd` links read) of the sockets listening on
/// `127.0.0.1:<port>`, from the text of `/proc/net/tcp`.
#[cfg(any(target_os = "linux", test))]
fn listening_sockets(table: &str, port: u16) -> Vec<String> {
    // The kernel prints the address as the host-order value of its network-order bytes.
    let local = format!("{:08X}:{port:04X}", u32::from_ne_bytes([127, 0, 0, 1]));
    table
        .lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            let listening = f.get(1) == Some(&local.as_str()) && f.get(3) == Some(&"0A");
            listening.then(|| f.get(9).map(|inode| format!("socket:[{inode}]")))?
        })
        .collect()
}

/// Some process of process group `group` listens on `127.0.0.1:<port>`.
#[cfg(not(target_os = "linux"))]
fn group_listens(group: u32, port: u16) -> bool {
    // macOS ships lsof in /usr/sbin, which is not on every caller's PATH.
    let lsof = if cfg!(target_os = "macos") {
        "/usr/sbin/lsof"
    } else {
        "lsof"
    };
    Command::new(lsof)
        .args(["-nP", "-w", "-a", "-t", "-g", &group.to_string()])
        .args([&format!("-iTCP@127.0.0.1:{port}"), "-sTCP:LISTEN"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|o| !o.stdout.is_empty())
}

/// Start `orochi profile tunnel <name>` detached (own process group, so `down` stops it and its ssh).
fn spawn_supervisor(config: Option<&Path>, name: &str, dir: &Path) -> anyhow::Result<()> {
    use std::os::unix::process::CommandExt;
    orochi_daemon::auth::ensure_private_dir(dir)?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("tunnel.log"))?;
    let mut cmd = Command::new(std::env::current_exe()?);
    if let Some(c) = config {
        cmd.arg("--config").arg(c);
    }
    cmd.args(["profile", "tunnel", name])
        .env_remove("OROCHI_PROFILE")
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .process_group(0);
    cmd.spawn().context("starting the tunnel")?;
    Ok(())
}

/// Mint a session over ssh and read its token, with a timeout.
fn fetch_token(
    dest: &str,
    remote_orochi: Option<&str>,
    client: &str,
    extra: &[String],
) -> Result<String, ConnectError> {
    let cmd = remote_orochi.unwrap_or("orochi");
    let mut child = Command::new(ssh_bin())
        .args(token_args(dest, remote_orochi, client, extra))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| ConnectError::new(format!("Could not run ssh: {e}")))?;
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {}
            Err(e) => return Err(ConnectError::new(format!("ssh failed: {e}"))),
        }
        if started.elapsed() > Duration::from_secs(30) {
            let _ = child.kill();
            return Err(ConnectError::new(format!("Timed out signing in to {dest}")));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let mut out = String::new();
    let mut err = String::new();
    if let Some(mut o) = child.stdout.take() {
        let _ = o.read_to_string(&mut out);
    }
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut err);
    }
    if !status.success() {
        if let Some(e) = explain_ssh(&err, dest) {
            return Err(e);
        }
        let hint = if status.code() == Some(127) {
            format!("`{cmd}` was not found on {dest}. Set `remote_orochi` in profiles.toml to its full path (`command -v orochi` there).")
        } else {
            format!("`{cmd} session new` failed on {dest}. The daemon there may be too old for client sessions; update orochi on {dest}.")
        };
        return Err(ConnectError {
            title: format!("Could not sign in to the daemon on {dest}"),
            hint,
            detail: last_lines(&err, 4),
            log: None,
        });
    }
    let token = parse_token(&out).unwrap_or_default();
    if token.is_empty() {
        return Err(ConnectError {
            title: format!("Could not sign in to the daemon on {dest}"),
            hint: format!("`{cmd} session new` printed no usable token."),
            detail: last_lines(&out, 4),
            log: None,
        });
    }
    Ok(token)
}

/// The token in `orochi session new`'s output: its last non-empty line (a login shell's profile may
/// print before it), which must be one word.
fn parse_token(out: &str) -> Option<String> {
    let last = out.lines().map(str::trim).rfind(|l| !l.is_empty())?;
    (!last.contains(char::is_whitespace)).then(|| last.to_string())
}

/// Why a profile could not be reached, for people: a one-line `title`, what to do about it
/// (`hint`), what ssh said (`detail`) and the tunnel log. `profile connect --json` prints it as
/// `{"error": {...}}`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ConnectError {
    pub title: String,
    pub hint: String,
    pub detail: String,
    pub log: Option<PathBuf>,
}

impl ConnectError {
    fn new(title: String) -> Self {
        Self {
            title,
            hint: String::new(),
            detail: String::new(),
            log: None,
        }
    }

    fn with_log(mut self, log: PathBuf) -> Self {
        self.log = Some(log);
        self
    }
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.title)?;
        if !self.hint.is_empty() {
            write!(f, "\n{}", self.hint)?;
        }
        if !self.detail.is_empty() {
            write!(f, "\n\nssh said:\n  {}", self.detail.replace('\n', "\n  "))?;
        }
        if let Some(l) = &self.log {
            write!(f, "\n\nTunnel log: {}", l.display())?;
        }
        Ok(())
    }
}

impl std::error::Error for ConnectError {}

impl From<anyhow::Error> for ConnectError {
    fn from(e: anyhow::Error) -> Self {
        Self::new(format!("{e:#}"))
    }
}

impl From<std::io::Error> for ConnectError {
    fn from(e: std::io::Error) -> Self {
        Self::new(e.to_string())
    }
}

/// Last `n` non-empty lines of `s`.
fn last_lines(s: &str, n: usize) -> String {
    let lines: Vec<&str> = s.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// Turn what ssh printed on a failed login into a `ConnectError`; `None` when ssh said nothing
/// recognisable (it connected, and the remote command failed).
pub fn explain_ssh(stderr: &str, dest: &str) -> Option<ConnectError> {
    let lower = stderr.to_lowercase();
    let has = |s: &str| lower.contains(s);
    let (title, hint) = if has("permission denied") || has("too many authentication failures") {
        (
            format!("SSH login to {dest} was refused"),
            format!("orochi logs in without prompting, so your key must be in an ssh agent or unencrypted. Check that `ssh -o BatchMode=yes {dest} true` works, and that `ssh` in profiles.toml names the right host and user. An agent set up in your shell profile (gpg-agent, 1Password) is not seen by everything; `IdentityAgent` in ~/.ssh/config is."),
        )
    } else if has("host key verification failed") || has("remote host identification has changed") {
        (
            format!("{dest}'s host key is not trusted"),
            format!("Run `ssh {dest}` once in a terminal to check and accept its host key."),
        )
    } else if has("could not resolve hostname") || has("name or service not known") {
        (
            format!("Unknown host {dest}"),
            "Check `ssh` in profiles.toml (a Host from ~/.ssh/config, or user@host).".into(),
        )
    } else if has("connection timed out")
        || has("operation timed out")
        || has("connection refused")
        || has("no route to host")
        || has("network is unreachable")
        || has("connection closed by")
        || has("connection reset")
    {
        (
            format!("Can't reach {dest}"),
            format!("Is {dest} up, and reachable from this network (VPN)?"),
        )
    } else if has("address already in use")
        || has("cannot listen to port")
        || has("could not request local forwarding")
    {
        (
            "The tunnel's local port is taken".into(),
            format!("Another program listens on this profile's local_port; pick a free one in profiles.toml. If `ssh {dest}` shares connections (ControlMaster), a tunnel an older orochi opened may still be on it: `ssh -O exit {dest}` closes it."),
        )
    } else {
        return None;
    };
    Some(ConnectError {
        title,
        hint,
        detail: last_lines(
            &stderr
                .lines()
                .filter(|l| !l.contains(" tunnel ") || !l.starts_with("20"))
                .collect::<Vec<_>>()
                .join("\n"),
            3,
        ),
        log: None,
    })
}

/// A step of `connect`, for progress displays: `step` of `steps`, and what is happening.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Progress {
    pub step: u8,
    pub steps: u8,
    pub text: String,
}

/// A reachable profile: where to send requests and with which token.
pub struct Connected {
    pub url: String,
    pub token: String,
}

/// Make a non-local profile reachable: tunnel up (started if needed), health checked, and a fresh
/// session minted over ssh as client `client` (never cached on disk; a cache file an older build
/// left is deleted).
/// `progress` hears about each step that is not already done. A failed ssh login fails at once
/// with what ssh said, instead of waiting out the timeout.
pub fn connect(
    config: Option<&Path>,
    data_dir: &Path,
    p: &Profile,
    client: &str,
    progress: &mut dyn FnMut(Progress),
) -> Result<Connected, ConnectError> {
    match &p.target {
        Target::Local => Err(ConnectError::new(
            "the local profile needs no connecting".into(),
        )),
        Target::Url { url, token_file } => {
            let token = match (std::env::var("OROCHI_TOKEN").ok(), token_file) {
                (Some(t), _) if !t.is_empty() => t,
                (_, Some(f)) => orochi_daemon::auth::read_token(f).map_err(|e| {
                    ConnectError::new(format!(
                        "profile {}: token_file {}: {e}",
                        p.name,
                        f.display()
                    ))
                })?,
                _ => {
                    return Err(ConnectError::new(format!(
                        "profile {}: set token_file in profiles.toml (or OROCHI_TOKEN)",
                        p.name
                    )))
                }
            };
            Ok(Connected {
                url: url.clone(),
                token,
            })
        }
        Target::Ssh {
            dest,
            remote_port,
            local_port,
            remote_orochi,
            ssh_args,
        } => {
            let dir = state_dir(data_dir, &p.name);
            let log = dir.join("tunnel.log");
            let url = format!("http://127.0.0.1:{local_port}");
            let step = |n: u8, text: String| Progress {
                step: n,
                steps: 4,
                text,
            };
            // Another program may hold the port and answer like a daemon: only a listener that
            // is this profile's own tunnel may be sent the token.
            let ready = || healthy(&url) && owns_port(&dir, *local_port);
            if !ready() {
                progress(step(1, format!("Starting the SSH tunnel to {dest}")));
                // A supervisor that is up but not serving is backing off after failures, or runs
                // an old profiles.toml: replace it so this attempt starts now, with this config.
                if running_pid(&dir).is_some() {
                    down(data_dir, &p.name);
                }
                let from = std::fs::metadata(&log).map(|m| m.len()).unwrap_or(0);
                spawn_supervisor(config, &p.name, &dir)?;
                progress(step(2, format!("Signing in to {dest}")));
                let started = Instant::now();
                let mut signed_in = false;
                while !ready() {
                    let new = log_since(&log, from);
                    if new.contains("ssh exited") {
                        let err = explain_ssh(&new, dest).unwrap_or_else(|| ConnectError {
                            title: format!("The SSH tunnel to {dest} failed"),
                            hint: String::new(),
                            detail: last_lines(&new, 4),
                            log: None,
                        });
                        // Leave no supervisor retrying a login that cannot work.
                        down(data_dir, &p.name);
                        return Err(err.with_log(log));
                    }
                    if !signed_in && port_open(&url) && owns_port(&dir, *local_port) {
                        signed_in = true;
                        progress(step(3, format!("Waiting for the orochi daemon on {dest}")));
                    }
                    if started.elapsed() > UP_TIMEOUT {
                        let err = if signed_in {
                            ConnectError {
                                title: format!("No orochi daemon is answering on {dest}"),
                                hint: format!("The SSH tunnel is up, but nothing answered on {dest}'s port {remote_port}. Start the daemon there (`orochi service install`), or set remote_port in profiles.toml if it uses another port."),
                                detail: String::new(),
                                log: None,
                            }
                        } else {
                            ConnectError {
                                title: format!("SSH to {dest} did not connect"),
                                hint: format!(
                                    "ssh did not finish logging in within {}s.",
                                    UP_TIMEOUT.as_secs()
                                ),
                                detail: last_lines(&log_since(&log, from), 4),
                                log: None,
                            }
                        };
                        return Err(err.with_log(log));
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
            // Older builds cached the token here; none is kept any more.
            let _ = std::fs::remove_file(dir.join("token"));
            progress(step(4, format!("Getting a session token from {dest}")));
            let token = fetch_token(dest, remote_orochi.as_deref(), client, ssh_args)?;
            // Signing in takes a while, and the port is free for others once ssh drops.
            if !owns_port(&dir, *local_port) {
                return Err(ConnectError {
                    title: format!("The SSH tunnel to {dest} dropped while signing in"),
                    hint: "Try again.".into(),
                    detail: last_lines(&std::fs::read_to_string(&log).unwrap_or_default(), 4),
                    log: Some(log),
                });
            }
            Ok(Connected { url, token })
        }
    }
}

/// What the tunnel log gained after byte `from`.
fn log_since(log: &Path, from: u64) -> String {
    let text = std::fs::read(log).unwrap_or_default();
    let start = usize::try_from(from).unwrap_or(0).min(text.len());
    String::from_utf8_lossy(&text[start..]).into_owned()
}

/// `orochi profile tunnel <name>`: keep `ssh -N -L ...` running, restarting it with backoff.
pub fn run_supervisor(data_dir: &Path, p: &Profile) -> anyhow::Result<()> {
    let Target::Ssh {
        dest,
        remote_port,
        local_port,
        ssh_args,
        ..
    } = &p.target
    else {
        bail!("profile {} has no ssh tunnel", p.name);
    };
    let dir = state_dir(data_dir, &p.name);
    orochi_daemon::auth::ensure_private_dir(&dir)?;
    if let Some(pid) = running_pid(&dir).filter(|pid| *pid != std::process::id()) {
        bail!("a tunnel for {} is already running (pid {pid})", p.name);
    }
    std::fs::write(dir.join("tunnel.pid"), std::process::id().to_string())?;
    let args = forward_args(dest, *remote_port, *local_port, ssh_args);
    let mut backoff = 1u64;
    loop {
        let started = Instant::now();
        eprintln!(
            "{} tunnel {}: {} {}",
            chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ"),
            p.name,
            ssh_bin(),
            args.join(" ")
        );
        let status = Command::new(ssh_bin())
            .args(&args)
            .stdin(Stdio::null())
            .status();
        let ran = started.elapsed();
        backoff = if ran > Duration::from_secs(60) {
            1
        } else {
            (backoff * 2).min(30)
        };
        eprintln!(
            "{} tunnel {}: ssh exited ({}) after {}s; retrying in {backoff}s",
            chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ"),
            p.name,
            match status {
                Ok(s) => s.to_string(),
                Err(e) => e.to_string(),
            },
            ran.as_secs()
        );
        std::thread::sleep(Duration::from_secs(backoff));
    }
}

/// Stop a profile's tunnel (supervisor and ssh: the whole process group). True if one ran.
pub fn down(data_dir: &Path, name: &str) -> bool {
    let dir = state_dir(data_dir, name);
    let Some(pid) = running_pid(&dir) else {
        let _ = std::fs::remove_file(dir.join("tunnel.pid"));
        return false;
    };
    let _ = Command::new("kill")
        .args(["-TERM", "--", &format!("-{pid}")])
        .stderr(Stdio::null())
        .status();
    let _ = std::fs::remove_file(dir.join("tunnel.pid"));
    true
}

/// `tunnel` field of `profile list --json`: no tunnel needed, or whether this profile's own
/// tunnel holds its port and the daemon answers through it.
pub fn tunnel_state(data_dir: &Path, p: &Profile) -> Option<&'static str> {
    match &p.target {
        Target::Ssh { local_port, .. } => {
            let up = healthy(&format!("http://127.0.0.1:{local_port}"))
                && owns_port(&state_dir(data_dir, &p.name), *local_port);
            Some(if up { "up" } else { "down" })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_arguments() {
        let extra = vec!["-J".to_string(), "bastion".to_string()];
        assert_eq!(
            forward_args("me@dev", 7878, 17842, &extra).join(" "),
            "-N -o ExitOnForwardFailure=yes -o ControlPath=none -o ServerAliveInterval=15 -o ServerAliveCountMax=3 -o BatchMode=yes -o ConnectTimeout=10 -L 127.0.0.1:17842:127.0.0.1:7878 -J bastion -- me@dev"
        );
        assert_eq!(
            token_args("dev", None, "cli@laptop", &[]),
            [
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=10",
                "--",
                "dev",
                "exec \"${SHELL:-/bin/sh}\" -lc 'PATH=\"$HOME/.local/bin:$HOME/.cargo/bin:$PATH\"; orochi session new --client cli@laptop --scope full'"
            ]
        );
        assert_eq!(
            token_args("dev", Some("/opt/o/orochi"), "tui@laptop", &extra)
                .last()
                .unwrap(),
            "/opt/o/orochi session new --client tui@laptop --scope full"
        );
    }

    #[test]
    fn client_names_are_sanitized() {
        assert_eq!(
            sanitize_client_name("Matts-MacBook.local\n"),
            "Matts-MacBook"
        );
        assert_eq!(sanitize_client_name("my laptop"), "my-laptop");
        assert_eq!(sanitize_client_name(""), "cli");
        assert_eq!(sanitize_client_name(".local"), "cli");
        assert_eq!(sanitize_client_name(&"a".repeat(100)).len(), 64);
        let n = client_name();
        assert!(crate::session::valid_client(&n), "{n}");
        for prefix in ["cli", "mac", "tui"] {
            let l = client_label(prefix);
            assert!(l.starts_with(&format!("{prefix}@")), "{l}");
            assert!(crate::session::valid_client(&l), "{l}");
        }
    }

    #[test]
    fn addresses_and_health_of_nothing() {
        assert_eq!(
            addr_of("http://127.0.0.1:17842"),
            Some("127.0.0.1:17842".parse().unwrap())
        );
        assert_eq!(addr_of("https://x:1"), None);
        // A closed port is simply unhealthy.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        assert!(!healthy(&format!("http://127.0.0.1:{port}")));
    }

    #[test]
    fn port_ownership_is_by_process_group() {
        let d = tempfile::tempdir().unwrap();
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        // SAFETY: getpgrp only reads this process's group id.
        let group = u32::try_from(unsafe { libc::getpgrp() }).unwrap();
        assert!(group_listens(group, port));
        assert!(!group_listens(1, port));
        // No supervisor recorded in the state dir: nobody owns it.
        assert!(!owns_port(d.path(), port));
        drop(l);
        assert!(!group_listens(group, port));
    }

    #[test]
    fn proc_net_tcp_listeners() {
        let addr = format!("{:08X}", u32::from_ne_bytes([127, 0, 0, 1]));
        let table = format!(
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
             0: {addr}:45B1 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 111 1\n\
             1: {addr}:45B1 {addr}:D2F0 01 00000000:00000000 00:00000000 00000000  1000        0 222 1\n\
             2: 00000000:45B1 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 333 1\n"
        );
        assert_eq!(listening_sockets(&table, 0x45B1), ["socket:[111]"]);
        assert!(listening_sockets(&table, 1).is_empty());
    }

    #[test]
    fn token_is_the_last_line() {
        assert_eq!(parse_token("abc123\n").as_deref(), Some("abc123"));
        assert_eq!(
            parse_token("Welcome to toad!\n\nabc123\n\n").as_deref(),
            Some("abc123")
        );
        assert_eq!(parse_token("  \n"), None);
        assert_eq!(parse_token("not a token\n"), None);
    }

    #[test]
    fn explains_ssh_failures() {
        let log = "2026-11-11T06:47:32Z tunnel plat: ssh -N -L 1:2 -- toad\nme@172.16.0.147: Permission denied (publickey,password).\n2026-11-11T06:47:32Z tunnel plat: ssh exited (exit status: 255) after 0s; retrying in 1s\n";
        let e = explain_ssh(log, "toad").unwrap();
        assert_eq!(e.title, "SSH login to toad was refused");
        assert!(e.hint.contains("IdentityAgent"));
        assert_eq!(
            e.detail,
            "me@172.16.0.147: Permission denied (publickey,password)."
        );
        let title = |s: &str| explain_ssh(s, "h").map(|e| e.title);
        assert_eq!(
            title("ssh: Could not resolve hostname h: nodename nor servname provided"),
            Some("Unknown host h".into())
        );
        assert_eq!(
            title("ssh: connect to host h port 22: Operation timed out"),
            Some("Can't reach h".into())
        );
        assert_eq!(
            title("Host key verification failed."),
            Some("h's host key is not trusted".into())
        );
        assert_eq!(
            title("bind [127.0.0.1]:7879: Address already in use"),
            Some("The tunnel's local port is taken".into())
        );
        assert_eq!(title("bash: orochi: command not found"), None);
    }

    #[test]
    fn connect_error_text() {
        let e = ConnectError {
            title: "SSH login to toad was refused".into(),
            hint: "Add your key.".into(),
            detail: "Permission denied".into(),
            log: Some("/d/tunnel.log".into()),
        };
        assert_eq!(
            e.to_string(),
            "SSH login to toad was refused\nAdd your key.\n\nssh said:\n  Permission denied\n\nTunnel log: /d/tunnel.log"
        );
        assert_eq!(
            serde_json::to_value(&e).unwrap()["log"],
            serde_json::json!("/d/tunnel.log")
        );
    }

    #[test]
    fn template_written_once() {
        let d = tempfile::tempdir().unwrap();
        let p = profiles_path(d.path());
        ensure_template(&p).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), TEMPLATE);
        std::fs::write(&p, "default = \"local\"").unwrap();
        ensure_template(&p).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "default = \"local\"");
        assert_eq!(load(d.path()).unwrap(), Profiles::default());
    }
}
