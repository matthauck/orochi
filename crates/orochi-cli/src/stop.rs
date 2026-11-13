//! `orochi stop` / `orochi start`: process identity checks and the service managers.
//!
//! The rules: never signal a pid that has exited, and never signal one that is not the very
//! daemon process we looked at before (same pid, same start time, an `orochi daemon` command
//! line), since a pid can be reused by an unrelated process. When the daemon runs under
//! launchd (`KeepAlive`) or systemd it is stopped through the service manager, which would
//! otherwise just start a new one.
//!
//! The parsing and decision helpers are pure so they can be unit tested; the functions that
//! run `ps`, `kill`, `launchctl` and `systemctl` are thin wrappers around them.

use crate::service::LAUNCHD_LABEL;
use std::path::PathBuf;
use std::process::{Command, Stdio};

pub const SYSTEMD_UNIT: &str = "orochi.service";

/// What `ps` says about a process: enough to tell the same process from a reused pid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcInfo {
    pub pid: u32,
    /// `ps -o lstart=`, e.g. `Thu Nov 12 09:15:32 2026` (whitespace-normalised).
    pub started: String,
    /// The full command line.
    pub command: String,
}

/// Parse `ps -o lstart= -o command= -p <pid>` output. `lstart` is always five words (weekday,
/// month, day, time, year) on macOS and procps; the rest of the line is the command.
pub fn parse_ps(pid: u32, out: &str) -> Option<ProcInfo> {
    let line = out.lines().find(|l| !l.trim().is_empty())?;
    let mut words = line.split_whitespace();
    let started: Vec<&str> = words.by_ref().take(5).collect();
    if started.len() < 5 {
        return None;
    }
    let command = words.collect::<Vec<_>>().join(" ");
    if command.is_empty() {
        return None;
    }
    Some(ProcInfo {
        pid,
        started: started.join(" "),
        command,
    })
}

/// Does this command line look like an orochi daemon (`.../orochi daemon --foreground ...`)?
pub fn is_orochi_daemon(command: &str) -> bool {
    let mut args = command.split_whitespace();
    let Some(exe) = args.next() else { return false };
    let base = exe.rsplit('/').next().unwrap_or(exe);
    base.contains("orochi") && args.any(|a| a == "daemon")
}

/// May `now` (a fresh `ps` of the pid) be signalled, given what we saw before (`before`)?
/// Only when it is still the same orochi daemon process: same pid and start time.
pub fn safe_to_signal(before: &ProcInfo, now: Option<&ProcInfo>) -> bool {
    match now {
        Some(n) => {
            n.pid == before.pid && n.started == before.started && is_orochi_daemon(&n.command)
        }
        None => false,
    }
}

/// Where a stop stands after waiting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopState {
    /// The process is gone and nothing answers at the URL.
    Gone,
    /// The process we stopped is gone, but a daemon answers again (a supervisor such as
    /// launchd `KeepAlive` started a new one). `new_pid` is what that daemon reports.
    Restarted { new_pid: Option<u32> },
    /// The process we stopped is still running.
    Running,
}

/// Classify a stop. `old_alive`: the process we asked to stop is still the same live process
/// (`None` when we never knew it, e.g. a remote daemon). `api`: `None` when nothing answers,
/// else `Some(pid the daemon reports)` (`Some(None)` for a daemon too old to report it).
pub fn classify(
    old_pid: Option<u32>,
    old_alive: Option<bool>,
    api: Option<Option<u32>>,
) -> StopState {
    match (old_alive, api) {
        (Some(true), _) => StopState::Running,
        (_, None) => StopState::Gone,
        (Some(false), Some(new)) => StopState::Restarted { new_pid: new },
        // Remote / unknown process: judge by the pid the API reports.
        (None, Some(new)) => match (old_pid, new) {
            (Some(o), Some(n)) if o != n => StopState::Restarted { new_pid: Some(n) },
            _ => StopState::Running,
        },
    }
}

/// The service manager the daemon is installed under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Service {
    /// launchd agent `gui/<uid>/dev.orochi.daemon`; `loaded` when `launchctl print` knows it.
    Launchd { plist: PathBuf, loaded: bool },
    /// systemd user unit `orochi.service`; `active` when `systemctl --user is-active`.
    Systemd { unit: PathBuf, active: bool },
}

impl Service {
    /// Is the service manager currently in charge (it would restart or already runs it)?
    pub fn managing(&self) -> bool {
        match self {
            Service::Launchd { loaded, .. } => *loaded,
            Service::Systemd { active, .. } => *active,
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Service::Launchd { .. } => format!("launchd service {LAUNCHD_LABEL}"),
            Service::Systemd { .. } => format!("systemd user service {SYSTEMD_UNIT}"),
        }
    }

    /// The plist / unit file's text ("" when unreadable).
    pub fn unit_text(&self) -> String {
        let path = match self {
            Service::Launchd { plist, .. } => plist,
            Service::Systemd { unit, .. } => unit,
        };
        std::fs::read_to_string(path).unwrap_or_default()
    }
}

/// Does the service run the daemon we are talking about? Only when its pid is that daemon's.
pub fn service_owns(service_pid: Option<u32>, daemon_pid: Option<u32>) -> bool {
    service_pid.is_some() && service_pid == daemon_pid
}

/// An environment variable a generated plist (`<key>K</key> <string>V</string>`) or systemd
/// unit (`Environment="K=V"`) sets.
pub fn unit_env(text: &str, key: &str) -> Option<String> {
    let plist_key = format!("<key>{key}</key>");
    if let Some(i) = text.find(&plist_key) {
        let rest = &text[i + plist_key.len()..];
        let start = rest.find("<string>")? + "<string>".len();
        let end = rest[start..].find("</string>")? + start;
        return Some(
            rest[start..end]
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&amp;", "&"),
        );
    }
    let unit_key = format!("Environment=\"{key}=");
    let i = text.find(&unit_key)?;
    let rest = &text[i + unit_key.len()..];
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.extend(chars.next()),
            '"' => return Some(out),
            c => out.push(c),
        }
    }
    None
}

/// Is the installed service set up for this config (`OROCHI_CONFIG` / `--config`) and data
/// dir (`OROCHI_DATA_DIR`)? `orochi start --config other.toml` must not start the main one.
pub fn service_matches_env(unit: &str, config: Option<&str>, data_dir: Option<&str>) -> bool {
    unit_env(unit, "OROCHI_CONFIG").as_deref() == config
        && unit_env(unit, "OROCHI_DATA_DIR").as_deref() == data_dir
}

/// The main pid in `launchctl print gui/<uid>/<label>` output (`pid = 123`), if running.
pub fn parse_launchctl_pid(out: &str) -> Option<u32> {
    out.lines()
        .map(str::trim)
        .find_map(|l| l.strip_prefix("pid = "))
        .and_then(|p| p.trim().parse().ok())
}

/// `MainPID=123` from `systemctl --user show -p MainPID`; 0 means not running.
pub fn parse_systemd_pid(out: &str) -> Option<u32> {
    out.lines()
        .find_map(|l| l.trim().strip_prefix("MainPID="))
        .and_then(|p| p.trim().parse().ok())
        .filter(|p| *p != 0)
}

/// The message after a stop that a supervisor undid.
pub fn restarted_message(new_pid: Option<u32>, service: Option<&Service>) -> String {
    let who = new_pid.map_or(String::new(), |p| format!(" (now pid {p})"));
    match service {
        Some(s) => format!(
            "the daemon exited but {} started it again{who}; stop it with `orochi stop` (which unloads the service) or `{}`",
            s.describe(),
            stop_cmd(s)
        ),
        None => format!(
            "the daemon exited but something started it again{who} (a supervisor such as launchd KeepAlive or systemd Restart=); stop it through that supervisor"
        ),
    }
}

fn stop_cmd(s: &Service) -> String {
    match s {
        Service::Launchd { .. } => format!("launchctl bootout {}", launchd_target()),
        Service::Systemd { .. } => format!("systemctl --user stop {SYSTEMD_UNIT}"),
    }
}

// ---- IO ----

pub fn ps(pid: u32) -> Option<ProcInfo> {
    let out = Command::new("ps")
        .args(["-o", "lstart=", "-o", "command=", "-p", &pid.to_string()])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_ps(pid, &String::from_utf8_lossy(&out.stdout))
}

/// Is the process we saw before still the same live orochi daemon?
pub fn still_running(before: &ProcInfo) -> bool {
    safe_to_signal(before, ps(before.pid).as_ref())
}

/// Send `sig` (`TERM` / `KILL`) to `before.pid`, only after re-checking it is still the same
/// orochi daemon. Returns whether a signal was sent.
pub fn signal_verified(before: &ProcInfo, sig: &str) -> bool {
    if !still_running(before) {
        return false;
    }
    Command::new("kill")
        .args([&format!("-{sig}"), &before.pid.to_string()])
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn uid() -> Option<String> {
    let out = Command::new("id").arg("-u").output().ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

pub fn launchd_target() -> String {
    format!(
        "gui/{}/{LAUNCHD_LABEL}",
        uid().unwrap_or_else(|| "$(id -u)".into())
    )
}

fn quiet(cmd: &mut Command) -> Option<std::process::Output> {
    cmd.stdin(Stdio::null()).output().ok()
}

/// The installed service, if its unit file exists (see `orochi service install`).
pub fn detect() -> Option<Service> {
    let home = dirs::home_dir()?;
    if cfg!(target_os = "macos") {
        let plist = home
            .join("Library/LaunchAgents")
            .join(format!("{LAUNCHD_LABEL}.plist"));
        let loaded = quiet(Command::new("launchctl").args(["print", &launchd_target()]))
            .is_some_and(|o| o.status.success());
        (plist.exists() || loaded).then_some(Service::Launchd { plist, loaded })
    } else {
        let unit = home.join(".config/systemd/user").join(SYSTEMD_UNIT);
        let active =
            quiet(Command::new("systemctl").args(["--user", "is-active", "--quiet", SYSTEMD_UNIT]))
                .is_some_and(|o| o.status.success());
        (unit.exists() || active).then_some(Service::Systemd { unit, active })
    }
}

/// The pid the service manager runs, if any.
pub fn service_pid(s: &Service) -> Option<u32> {
    match s {
        Service::Launchd { .. } => {
            let o = quiet(Command::new("launchctl").args(["print", &launchd_target()]))?;
            parse_launchctl_pid(&String::from_utf8_lossy(&o.stdout))
        }
        Service::Systemd { .. } => {
            let o = quiet(Command::new("systemctl").args([
                "--user",
                "show",
                "-p",
                "MainPID",
                SYSTEMD_UNIT,
            ]))?;
            parse_systemd_pid(&String::from_utf8_lossy(&o.stdout))
        }
    }
}

fn run(cmd: &mut Command) -> anyhow::Result<()> {
    let o = cmd
        .stdin(Stdio::null())
        .output()
        .map_err(|e| anyhow::anyhow!("running {cmd:?}: {e}"))?;
    if o.status.success() {
        Ok(())
    } else {
        anyhow::bail!(
            "{cmd:?} failed: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        )
    }
}

/// Stop the service so its manager does not start it again: `launchctl bootout` (unloads the
/// agent; launchd sends SIGTERM) or `systemctl --user stop`.
pub fn service_stop(s: &Service) -> anyhow::Result<()> {
    match s {
        Service::Launchd { .. } => {
            run(Command::new("launchctl").args(["bootout", &launchd_target()]))
        }
        Service::Systemd { .. } => {
            run(Command::new("systemctl").args(["--user", "stop", SYSTEMD_UNIT]))
        }
    }
}

/// Start the service again: `launchctl bootstrap` (or `kickstart` when still loaded) /
/// `systemctl --user start`.
pub fn service_start(s: &Service) -> anyhow::Result<()> {
    match s {
        Service::Launchd { plist, loaded } => {
            if *loaded {
                run(Command::new("launchctl").args(["kickstart", &launchd_target()]))
            } else {
                let domain = format!("gui/{}", uid().unwrap_or_default());
                run(Command::new("launchctl")
                    .arg("bootstrap")
                    .arg(domain)
                    .arg(plist))
            }
        }
        Service::Systemd { .. } => {
            run(Command::new("systemctl").args(["--user", "start", SYSTEMD_UNIT]))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(pid: u32, started: &str, cmd: &str) -> ProcInfo {
        ProcInfo {
            pid,
            started: started.into(),
            command: cmd.into(),
        }
    }

    #[test]
    fn parses_ps_output() {
        let out = "Thu Nov  5 09:15:32 2026     /Users/me/.local/bin/orochi daemon --foreground\n";
        let p = parse_ps(42, out).unwrap();
        assert_eq!(p.started, "Thu Nov 5 09:15:32 2026");
        assert_eq!(p.command, "/Users/me/.local/bin/orochi daemon --foreground");
        assert!(parse_ps(42, "").is_none());
        assert!(parse_ps(42, "Thu Nov 5 09:15:32\n").is_none());
        assert!(parse_ps(42, "Thu Nov 5 09:15:32 2026\n").is_none());
    }

    #[test]
    fn recognises_daemon_command_lines() {
        assert!(is_orochi_daemon(
            "/usr/local/bin/orochi daemon --foreground"
        ));
        assert!(is_orochi_daemon(
            "./target/debug/orochi daemon --foreground --bind 127.0.0.1:7878"
        ));
        assert!(!is_orochi_daemon("/usr/local/bin/orochi tui"));
        assert!(!is_orochi_daemon("/usr/sbin/sshd daemon"));
        // "orochi" only in an argument does not count.
        assert!(!is_orochi_daemon("vim /tmp/orochi daemon"));
        assert!(!is_orochi_daemon(""));
    }

    #[test]
    fn only_signals_the_same_live_daemon() {
        let before = info(
            7,
            "Thu Nov 5 09:15:32 2026",
            "/bin/orochi daemon --foreground",
        );
        assert!(safe_to_signal(&before, Some(&before.clone())));
        // Exited.
        assert!(!safe_to_signal(&before, None));
        // Pid reused by something else.
        let other = info(7, "Thu Nov 5 10:00:00 2026", "/usr/bin/python3 x.py");
        assert!(!safe_to_signal(&before, Some(&other)));
        // Pid reused by another orochi daemon (e.g. launchd's restart got the same pid).
        let later = info(
            7,
            "Thu Nov 5 10:00:00 2026",
            "/bin/orochi daemon --foreground",
        );
        assert!(!safe_to_signal(&before, Some(&later)));
    }

    #[test]
    fn classifies_stop_outcomes() {
        // The reported case: old pid gone, launchd brought a new daemon up.
        assert_eq!(
            classify(Some(1), Some(false), Some(Some(2))),
            StopState::Restarted { new_pid: Some(2) }
        );
        assert_eq!(classify(Some(1), Some(false), None), StopState::Gone);
        assert_eq!(classify(Some(1), Some(true), None), StopState::Running);
        assert_eq!(
            classify(Some(1), Some(true), Some(Some(1))),
            StopState::Running
        );
        // Old daemon without a pid in /api/health.
        assert_eq!(
            classify(Some(1), Some(false), Some(None)),
            StopState::Restarted { new_pid: None }
        );
        // Remote: only the API to go by.
        assert_eq!(classify(Some(1), None, None), StopState::Gone);
        assert_eq!(classify(Some(1), None, Some(Some(1))), StopState::Running);
        assert_eq!(
            classify(Some(1), None, Some(Some(3))),
            StopState::Restarted { new_pid: Some(3) }
        );
        assert_eq!(classify(None, None, Some(None)), StopState::Running);
    }

    #[test]
    fn parses_service_pids() {
        let print = "gui/501/dev.orochi.daemon = {\n\tactive count = 1\n\tstate = running\n\tpid = 23362\n\timmediate reason = speculative\n}";
        assert_eq!(parse_launchctl_pid(print), Some(23362));
        assert_eq!(parse_launchctl_pid("state = not running\n"), None);
        assert_eq!(parse_systemd_pid("MainPID=812\n"), Some(812));
        assert_eq!(parse_systemd_pid("MainPID=0\n"), None);
        assert_eq!(parse_systemd_pid(""), None);
    }

    #[test]
    fn service_ownership_and_env() {
        assert!(service_owns(Some(5), Some(5)));
        assert!(!service_owns(Some(5), Some(6)));
        assert!(!service_owns(None, None));
        assert!(!service_owns(Some(5), None));

        let env = vec![
            ("PATH".to_string(), "/bin".to_string()),
            ("OROCHI_CONFIG".to_string(), "/c/a&b.toml".to_string()),
        ];
        let plist = crate::service::launchd_plist(
            std::path::Path::new("/bin/orochi"),
            &env,
            std::path::Path::new("/l"),
        );
        assert_eq!(
            unit_env(&plist, "OROCHI_CONFIG").as_deref(),
            Some("/c/a&b.toml")
        );
        assert_eq!(unit_env(&plist, "OROCHI_DATA_DIR"), None);
        assert!(service_matches_env(&plist, Some("/c/a&b.toml"), None));
        assert!(!service_matches_env(&plist, None, None));
        let unit = crate::service::systemd_unit(std::path::Path::new("/bin/orochi"), &env);
        assert_eq!(
            unit_env(&unit, "OROCHI_CONFIG").as_deref(),
            Some("/c/a&b.toml")
        );
        assert!(!service_matches_env(&unit, Some("/other.toml"), None));
        let plain = crate::service::systemd_unit(std::path::Path::new("/bin/orochi"), &[]);
        assert!(service_matches_env(&plain, None, None));
        assert!(!service_matches_env(&plain, None, Some("/tmp/d")));
    }

    #[test]
    fn restart_message_names_the_supervisor() {
        let s = Service::Launchd {
            plist: PathBuf::from("/x.plist"),
            loaded: true,
        };
        let m = restarted_message(Some(9), Some(&s));
        assert!(m.contains("launchd service dev.orochi.daemon"), "{m}");
        assert!(m.contains("now pid 9"), "{m}");
        assert!(restarted_message(None, None).contains("supervisor"));
        assert!(s.managing());
        assert!(!Service::Systemd {
            unit: PathBuf::from("/u"),
            active: false
        }
        .managing());
    }
}
