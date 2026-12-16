//! Per-session cgroups on Linux (`docs/build-resources.md`, part 3).
//!
//! With a systemd user manager, every agent session, `!` command and task terminal starts
//! through `systemd-run --user --scope`, which puts it in a transient scope of its own under
//! `orochi-sessions.slice` and then execs it (same pid, same process group, same stdio):
//!
//! - equal `CPUWeight` / `IOWeight`: a session alone gets the whole machine, sessions under
//!   contention split it;
//! - `MemoryHigh` per session (`[limits] session_memory_high`): past it the kernel reclaims
//!   and swaps that session's memory instead of letting it starve the others;
//! - `MemoryMax` on the slice (`sessions_memory_max`): all sessions together never take the
//!   host down; the OOM killer acts inside the slice, never on the daemon.
//!
//! The shared Bazel executor gets a scope there too, so pooled build actions are not counted
//! against the daemon. Sessions are no longer in the daemon's own cgroup, so stopping the
//! daemon no longer takes them along: its shutdown stops their scopes, except those of
//! claude-tmux sessions, which are meant to outlive it.

use std::time::Duration;

use crate::state::{lock, AppState};

/// The slice every orochi scope goes under.
pub(crate) const SLICE: &str = "orochi-sessions.slice";
/// Scope name prefix of sessions that outlive the daemon (left running on shutdown).
const KEEP_PREFIX: &str = "orochi-tmux-";
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// What a scope is for; part of its unit name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScopeKind {
    /// An agent session the daemon stops on shutdown.
    Session,
    /// A claude-tmux session, which outlives the daemon.
    Tmux,
    /// A `!` command.
    Shell,
    /// A task terminal.
    Terminal,
    /// The shared Bazel executor.
    BazelPool,
}

impl ScopeKind {
    fn name(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Tmux => "tmux",
            Self::Shell => "shell",
            Self::Terminal => "terminal",
            Self::BazelPool => "bazel-pool",
        }
    }
}

/// How `systemd-run` behaves here, found by [`AppState::init_session_scopes`].
#[derive(Debug, Clone, PartialEq)]
pub struct ScopeSupport {
    /// The `systemd-run` to use (an absolute path once probed: sessions start from the login
    /// shell's environment, whose `PATH` may differ).
    pub systemd_run: String,
    /// The daemon's `XDG_RUNTIME_DIR` and `DBUS_SESSION_BUS_ADDRESS`, which `systemd-run --user`
    /// needs to reach the user manager, passed through `env` in case the login shell's
    /// environment lacks them.
    pub bus_env: Vec<(String, String)>,
    /// It takes `--expand-environment=no` (systemd 254+; newer ones expand `$VAR` in the
    /// command otherwise, which would mangle agents' arguments and `!` commands).
    pub no_expand_flag: bool,
}

#[derive(Default)]
pub(crate) struct ScopeState {
    support: std::sync::Mutex<Option<ScopeSupport>>,
}

/// The `systemd-run` argv that runs a command in scope `unit` with `memory_high`.
pub(crate) fn scope_argv(
    support: &ScopeSupport,
    unit: &str,
    memory_high: Option<&str>,
) -> Vec<String> {
    let mut a: Vec<String> = Vec::new();
    if !support.bus_env.is_empty() {
        a.push("/usr/bin/env".into());
        a.extend(support.bus_env.iter().map(|(k, v)| format!("{k}={v}")));
    }
    a.push(support.systemd_run.clone());
    a.extend(["--user", "--scope", "--quiet", "--collect"].map(String::from));
    if support.no_expand_flag {
        a.push("--expand-environment=no".into());
    }
    a.push(format!("--slice={SLICE}"));
    a.push(format!("--unit={unit}"));
    for p in ["CPUWeight=100", "IOWeight=100"] {
        a.extend(["-p".into(), p.into()]);
    }
    if let Some(m) = memory_high.map(str::trim).filter(|m| !m.is_empty()) {
        a.extend(["-p".into(), format!("MemoryHigh={m}")]);
    }
    a.push("--".into());
    a
}

/// A unit name for `kind` and `id`, unique (a session relaunched under the same id while its
/// old scope lingers, say with a Bazel server in it, must not collide).
pub(crate) fn unit_name(kind: ScopeKind, id: &str) -> String {
    let id: String = id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let n: u32 = rand::random();
    format!("orochi-{}-{id}-{n:08x}.scope", kind.name())
}

/// Whether `unit` (an orochi scope) is stopped with the daemon.
fn stopped_on_shutdown(unit: &str) -> bool {
    unit.starts_with("orochi-") && unit.ends_with(".scope") && !unit.starts_with(KEEP_PREFIX)
}

/// `SwapTotal` from `/proc/meminfo`, in kB.
fn swap_total_kb(meminfo: &str) -> Option<u64> {
    meminfo
        .lines()
        .find_map(|l| l.strip_prefix("SwapTotal:"))
        .and_then(|v| v.split_whitespace().next())
        .and_then(|n| n.parse().ok())
}

async fn run(args: &[&str]) -> Option<std::process::Output> {
    let mut c = tokio::process::Command::new(args[0]);
    c.args(&args[1..])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    tokio::time::timeout(PROBE_TIMEOUT, c.output())
        .await
        .ok()?
        .ok()
}

impl AppState {
    /// Linux, at daemon start: see whether transient user scopes work here, set the slice's
    /// memory cap, and warn once when there is no swap for `MemoryHigh` to push into.
    /// Elsewhere, or with `[limits] cgroups = false`, sessions start as before.
    pub(crate) async fn init_session_scopes(&self) {
        let cfg = self.config().limits.clone();
        if !cfg!(target_os = "linux") || !cfg.cgroups {
            *lock(&self.scopes.support) = None;
            return;
        }
        let support = probe().await;
        match &support {
            Ok(s) => {
                tracing::info!(?s, slice = SLICE, "sessions run in their own cgroup scopes");
                self.apply_slice_limits().await;
                let swap = std::fs::read_to_string("/proc/meminfo")
                    .ok()
                    .and_then(|m| swap_total_kb(&m));
                if swap == Some(0) {
                    tracing::warn!(
                        "no swap: a session over [limits] session_memory_high stalls instead of \
                         swapping; consider zram (e.g. the zram-generator or zram-tools package)"
                    );
                }
            }
            Err(why) => {
                tracing::warn!("sessions run without cgroup scopes ([limits] cgroups): {why}")
            }
        }
        *lock(&self.scopes.support) = support.ok();
    }

    /// `MemoryMax` on the slice, for this boot (`--runtime`).
    async fn apply_slice_limits(&self) {
        let max = self.config().limits.sessions_memory_max.trim().to_string();
        let value = if max.is_empty() { "infinity" } else { &max };
        let prop = format!("MemoryMax={value}");
        let out = run(&[
            "systemctl",
            "--user",
            "set-property",
            "--runtime",
            SLICE,
            &prop,
        ])
        .await;
        match out {
            Some(o) if o.status.success() => {}
            Some(o) => tracing::warn!(
                "could not set {prop} on {SLICE}: {}",
                String::from_utf8_lossy(&o.stderr).trim()
            ),
            None => tracing::warn!("could not set {prop} on {SLICE}: systemctl did not run"),
        }
    }

    /// `[limits]` changed on reload.
    pub(crate) async fn limits_config_changed(&self) {
        self.init_session_scopes().await;
    }

    /// The argv to start a `kind` process for `id` under (empty without scope support).
    pub(crate) fn scope_prefix(&self, kind: ScopeKind, id: &str) -> Vec<String> {
        let Some(support) = lock(&self.scopes.support).clone() else {
            return Vec::new();
        };
        let high = match kind {
            // The executor runs everyone's actions; the slice cap covers it.
            ScopeKind::BazelPool => None,
            _ => Some(self.config().limits.session_memory_high.clone()),
        };
        scope_argv(&support, &unit_name(kind, id), high.as_deref())
    }

    /// Daemon shutdown: stop the scopes of its sessions, `!` commands, terminals and executor
    /// (whatever they left running, a Bazel server say), but not claude-tmux sessions'.
    pub(crate) async fn stop_session_scopes(&self) {
        if lock(&self.scopes.support).is_none() {
            return;
        }
        let Some(out) = run(&[
            "systemctl",
            "--user",
            "list-units",
            "--type=scope",
            "--plain",
            "--no-legend",
            "--no-pager",
            "orochi-*",
        ])
        .await
        else {
            return;
        };
        let units: Vec<String> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| l.split_whitespace().next())
            .filter(|u| stopped_on_shutdown(u))
            .map(String::from)
            .collect();
        if units.is_empty() {
            return;
        }
        let mut args = vec!["systemctl", "--user", "stop", "--no-block"];
        args.extend(units.iter().map(String::as_str));
        if run(&args).await.is_none() {
            tracing::warn!(?units, "stopping session scopes failed");
        }
    }
}

/// `systemd-run` on the daemon's `PATH`.
fn find_systemd_run() -> Option<String> {
    use std::os::unix::fs::PermissionsExt;
    std::env::var("PATH").ok()?.split(':').find_map(|d| {
        let p = std::path::Path::new(d).join("systemd-run");
        let exec =
            std::fs::metadata(&p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
        exec.then(|| p.display().to_string())
    })
}

/// Whether `systemd-run --user --scope` works, and how to keep it from expanding `$VAR`.
async fn probe() -> Result<ScopeSupport, String> {
    let exe = find_systemd_run().ok_or("systemd-run not found on PATH")?;
    let bus_env: Vec<(String, String)> = ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"]
        .iter()
        .filter_map(|k| Some((k.to_string(), std::env::var(k).ok()?)))
        .collect();
    let support = |no_expand_flag| ScopeSupport {
        systemd_run: exe.clone(),
        bus_env: bus_env.clone(),
        no_expand_flag,
    };
    let base = [exe.as_str(), "--user", "--scope", "--quiet", "--collect"];
    let slice = format!("--slice={SLICE}");
    let mut with_flag: Vec<&str> = base.to_vec();
    with_flag.extend([
        "--expand-environment=no",
        &slice,
        "--",
        "printf",
        "%s",
        "$$",
    ]);
    match run(&with_flag).await {
        None => return Err("systemd-run did not run".into()),
        Some(o) if o.status.success() => {
            return if o.stdout == b"$$" {
                Ok(support(true))
            } else {
                Err("systemd-run changed the command's arguments".into())
            };
        }
        Some(_) => {}
    }
    // An older systemd without the flag: fine as long as it leaves arguments alone.
    let mut plain: Vec<&str> = base.to_vec();
    plain.extend([&slice, "--", "printf", "%s", "$$"]);
    match run(&plain).await {
        Some(o) if o.status.success() && o.stdout == b"$$" => Ok(support(false)),
        Some(o) if o.status.success() => {
            Err("systemd-run expands $VAR in commands and has no --expand-environment=no".into())
        }
        Some(o) => Err(String::from_utf8_lossy(&o.stderr).trim().to_string()),
        None => Err("systemd-run did not run".into()),
    }
}

impl AppState {
    /// Use `support` without probing (tests: a fake `systemd-run`).
    pub fn use_session_scopes(&self, support: Option<ScopeSupport>) {
        *lock(&self.scopes.support) = support;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argv_runs_the_command_in_a_weighted_scope() {
        let s = ScopeSupport {
            systemd_run: "systemd-run".into(),
            bus_env: Vec::new(),
            no_expand_flag: true,
        };
        let a = scope_argv(&s, "orochi-shell-x-1.scope", Some("25%"));
        assert_eq!(
            a.join(" "),
            "systemd-run --user --scope --quiet --collect --expand-environment=no \
             --slice=orochi-sessions.slice --unit=orochi-shell-x-1.scope -p CPUWeight=100 \
             -p IOWeight=100 -p MemoryHigh=25% --"
        );
        let old = ScopeSupport {
            systemd_run: "/usr/bin/systemd-run".into(),
            bus_env: vec![("XDG_RUNTIME_DIR".into(), "/run/user/1000".into())],
            no_expand_flag: false,
        };
        let a = scope_argv(&old, "u.scope", Some(""));
        assert!(
            !a.iter()
                .any(|x| x.contains("expand") || x.contains("MemoryHigh")),
            "{a:?}"
        );
        assert_eq!(a.last().map(String::as_str), Some("--"));
        // The bus variables reach systemd-run whatever the session's environment.
        assert_eq!(
            a[..3],
            [
                "/usr/bin/env",
                "XDG_RUNTIME_DIR=/run/user/1000",
                "/usr/bin/systemd-run"
            ]
        );
    }

    #[test]
    fn unit_names_are_unique_and_safe() {
        let a = unit_name(ScopeKind::Session, "01AB/c d");
        let b = unit_name(ScopeKind::Session, "01AB/c d");
        assert_ne!(a, b);
        assert!(
            a.starts_with("orochi-session-01AB_c_d-") && a.ends_with(".scope"),
            "{a}"
        );
        assert!(stopped_on_shutdown(&a));
        assert!(!stopped_on_shutdown(&unit_name(ScopeKind::Tmux, "x")));
        assert!(stopped_on_shutdown(&unit_name(ScopeKind::BazelPool, "x")));
        assert!(!stopped_on_shutdown("user-unit.scope"));
    }

    #[test]
    fn swap_is_read_from_meminfo() {
        let m = "MemTotal:  100 kB\nSwapTotal:       0 kB\nSwapFree: 0 kB\n";
        assert_eq!(swap_total_kb(m), Some(0));
        assert_eq!(swap_total_kb("SwapTotal: 9244536 kB"), Some(9244536));
        assert_eq!(swap_total_kb("nothing"), None);
    }
}
