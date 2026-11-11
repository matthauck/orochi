//! Profiles and SSH tunnels to remote daemons (docs/remote.md).
//!
//! Plain blocking code: `connect` runs before the async runtime starts, so a command run with
//! `--profile` can export `OROCHI_DAEMON_URL` / `OROCHI_TOKEN` and every client command works
//! against the remote unchanged. One detached supervisor (`orochi tunnel run <name>`) per
//! profile owns the `ssh -N -L` process and restarts it with backoff; its pid, log and the
//! cached token live in `<data_dir>/profiles/<name>/`.

use anyhow::{bail, Context};
use orochi_core::profiles::{Profile, Profiles, Target, TEMPLATE};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Remote command that prints the daemon's token when `remote_orochi` is not set. ssh runs it
/// with a non-login shell, so add the usual install dirs to PATH.
pub const DEFAULT_TOKEN_CMD: &str = "PATH=\"$HOME/.local/bin:$HOME/.cargo/bin:$PATH\" orochi token";

/// How long `connect` waits for a fresh tunnel to answer.
const UP_TIMEOUT: Duration = Duration::from_secs(30);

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

/// `<data_dir>/profiles/<name>`: tunnel pid, log and cached token.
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

/// Arguments of the long-running forward. `BatchMode` so a detached ssh never waits on a prompt.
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
        "ServerAliveInterval=15",
        "-o",
        "ServerAliveCountMax=3",
        "-o",
        "BatchMode=yes",
        "-L",
    ]
    .map(String::from)
    .to_vec();
    a.push(format!("127.0.0.1:{local_port}:127.0.0.1:{remote_port}"));
    a.extend(extra.iter().cloned());
    a.extend(["--".to_string(), dest.to_string()]);
    a
}

/// Arguments of the one-shot `ssh <dest> '<orochi> token'`.
pub fn token_args(dest: &str, remote_orochi: Option<&str>, extra: &[String]) -> Vec<String> {
    let cmd = match remote_orochi {
        Some(o) => format!("{o} token"),
        None => DEFAULT_TOKEN_CMD.to_string(),
    };
    let mut a: Vec<String> = ["-o", "BatchMode=yes"].map(String::from).to_vec();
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
fn http_status(url: &str, path: &str, token: Option<&str>) -> Option<u16> {
    let addr = addr_of(url)?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    s.set_write_timeout(Some(Duration::from_secs(2))).ok()?;
    let auth = token
        .map(|t| format!("Authorization: Bearer {t}\r\n"))
        .unwrap_or_default();
    write!(
        s,
        "GET {path} HTTP/1.0\r\nHost: {addr}\r\n{auth}Connection: close\r\n\r\n"
    )
    .ok()?;
    let mut head = [0u8; 64];
    let n = s.read(&mut head).ok()?;
    let line = String::from_utf8_lossy(&head[..n]);
    line.split_whitespace().nth(1)?.parse().ok()
}

/// The daemon at `url` answers `/api/health`.
pub fn healthy(url: &str) -> bool {
    http_status(url, "/api/health", None) == Some(200)
}

/// `Some(true)`: the token is accepted; `Some(false)`: 401; `None`: could not tell.
fn token_accepted(url: &str, token: &str) -> Option<bool> {
    match http_status(url, "/api/drain", Some(token))? {
        401 => Some(false),
        _ => Some(true),
    }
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

fn log_tail(dir: &Path, n: usize) -> String {
    let text = std::fs::read_to_string(dir.join("tunnel.log")).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// Start `orochi tunnel run <name>` detached (own process group, so `down` stops it and its ssh).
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
    cmd.args(["tunnel", "run", name])
        .env_remove("OROCHI_PROFILE")
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .process_group(0);
    cmd.spawn().context("starting the tunnel")?;
    Ok(())
}

/// Read the token over ssh, with a timeout.
fn fetch_token(
    dest: &str,
    remote_orochi: Option<&str>,
    extra: &[String],
) -> anyhow::Result<String> {
    let mut child = Command::new(ssh_bin())
        .args(token_args(dest, remote_orochi, extra))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("running ssh")?;
    let started = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if started.elapsed() > Duration::from_secs(30) {
            let _ = child.kill();
            bail!("ssh {dest}: timed out reading the token");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let mut out = String::new();
    let mut err = String::new();
    if let Some(mut o) = child.stdout.take() {
        o.read_to_string(&mut out)?;
    }
    if let Some(mut e) = child.stderr.take() {
        e.read_to_string(&mut err)?;
    }
    if !status.success() {
        bail!(
            "ssh {dest}: reading the token failed ({status}): {}",
            err.trim()
        );
    }
    let token = out.trim().to_string();
    if token.is_empty() || token.contains(char::is_whitespace) {
        bail!("ssh {dest}: `orochi token` printed no usable token");
    }
    Ok(token)
}

/// A reachable profile: where to send requests and with which token.
pub struct Connected {
    pub url: String,
    pub token: String,
}

/// Make a non-local profile reachable: tunnel up (started if needed), health checked, token
/// cached (`refresh` re-reads it over ssh; a cached token the daemon rejects is re-read too).
pub fn connect(
    config: Option<&Path>,
    data_dir: &Path,
    p: &Profile,
    refresh: bool,
) -> anyhow::Result<Connected> {
    match &p.target {
        Target::Local => bail!("the local profile needs no connecting"),
        Target::Url { url, token_file } => {
            let token = match (std::env::var("OROCHI_TOKEN").ok(), token_file) {
                (Some(t), _) if !t.is_empty() => t,
                (_, Some(f)) => orochi_daemon::auth::read_token(f)
                    .with_context(|| format!("profile {}: token_file {}", p.name, f.display()))?,
                _ => bail!(
                    "profile {}: set token_file in profiles.toml (or OROCHI_TOKEN)",
                    p.name
                ),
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
            let url = format!("http://127.0.0.1:{local_port}");
            if !healthy(&url) {
                if running_pid(&dir).is_none() {
                    spawn_supervisor(config, &p.name, &dir)?;
                }
                let started = Instant::now();
                while !healthy(&url) {
                    if started.elapsed() > UP_TIMEOUT {
                        bail!(
                            "profile {}: no daemon answered through the tunnel to {dest} (port {local_port} -> {remote_port}) within {}s. Is the daemon running there? Last tunnel log lines ({}):\n{}",
                            p.name,
                            UP_TIMEOUT.as_secs(),
                            dir.join("tunnel.log").display(),
                            log_tail(&dir, 8)
                        );
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
            let token_path = dir.join("token");
            let cached = if refresh {
                None
            } else {
                orochi_daemon::auth::read_token(&token_path).ok()
            };
            let token = match cached {
                Some(t) if token_accepted(&url, &t) != Some(false) => t,
                _ => {
                    let t = fetch_token(dest, remote_orochi.as_deref(), ssh_args)?;
                    orochi_daemon::auth::write_token(&token_path, &t)?;
                    t
                }
            };
            Ok(Connected { url, token })
        }
    }
}

/// `orochi tunnel run <name>`: keep `ssh -N -L ...` running, restarting it with backoff.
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

/// `tunnel` field of `profile list --json`: no tunnel needed, or whether it answers.
pub fn tunnel_state(p: &Profile) -> Option<&'static str> {
    match &p.target {
        Target::Ssh { local_port, .. } => {
            Some(if healthy(&format!("http://127.0.0.1:{local_port}")) {
                "up"
            } else {
                "down"
            })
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
            "-N -o ExitOnForwardFailure=yes -o ServerAliveInterval=15 -o ServerAliveCountMax=3 -o BatchMode=yes -L 127.0.0.1:17842:127.0.0.1:7878 -J bastion -- me@dev"
        );
        assert_eq!(
            token_args("dev", None, &[]),
            ["-o", "BatchMode=yes", "--", "dev", DEFAULT_TOKEN_CMD]
        );
        assert_eq!(
            token_args("dev", Some("/opt/o/orochi"), &extra)
                .last()
                .unwrap(),
            "/opt/o/orochi token"
        );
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
