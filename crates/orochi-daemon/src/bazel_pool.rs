//! The shared Bazel pool (`docs/build-resources.md`, part 1): one local REAPI executor per host
//! (NativeLink), supervised here, that every task's Bazel uses, except in repos
//! whose `.orochi/repo.toml` sets `[bazel] pool = false`.
//!
//! Tasks of a repo that uses it get a `bazel` shim first on `PATH` and `OROCHI_BAZELRC` naming an rc
//! this module writes; the shim runs the next `bazel` on `PATH` with `--bazelrc=$OROCHI_BAZELRC`.
//! The executor starts the first time such a task needs it and stays up until the daemon stops
//! (restarted with backoff when it exits). Its files live in `<data_dir>/bazel-pool/`.

#[cfg(test)]
use crate::bazel_install::bin_dir;
use crate::bazel_install::{resolve_executor, NATIVELINK_VERSION};
use crate::state::AppState;
use orochi_core::bazel_pool::PoolMode;
use orochi_core::{BazelConfig, BazelPoolState, BazelPoolStatus, Event};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;

/// The shim's file name (and the command it stands in for).
const SHIM: &str = "bazel";
/// Restart backoff bounds.
const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(60);
/// How long a start may take before the executor counts as failed.
const READY_TIMEOUT: Duration = Duration::from_secs(30);

/// The pool's runtime state (one per daemon, in [`AppState`]).
#[derive(Default)]
pub(crate) struct PoolState {
    inner: Mutex<Inner>,
    /// Executors are started only in the real daemon ([`crate::run`]) and in tests that opt
    /// in, so ordinary tests never spawn one.
    enabled: AtomicBool,
    /// One install at a time.
    install_lock: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct Inner {
    /// Set by the runner while it is alive.
    state: Option<BazelPoolState>,
    message: Option<String>,
    /// `(public, worker)` ports of the running executor.
    ports: Option<(u16, u16)>,
    runner: Option<JoinHandle<()>>,
    /// Process group of the executor (it leads its own).
    pgid: Option<i32>,
    installing: bool,
    /// Repos seen to enable the pool, by id.
    repos: BTreeSet<String>,
}

fn lock(m: &Mutex<Inner>) -> std::sync::MutexGuard<'_, Inner> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// `<data_dir>/bazel-pool`.
pub(crate) fn pool_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("bazel-pool")
}

/// Directory holding the `bazel` shim (put first on `PATH`).
pub(crate) fn shim_dir(data_dir: &Path) -> PathBuf {
    pool_dir(data_dir).join("bin")
}

/// The rc the shim passes as `--bazelrc`.
pub(crate) fn rc_path(data_dir: &Path) -> PathBuf {
    pool_dir(data_dir).join("orochi.bazelrc")
}

/// The shim: run the next `bazel` on `PATH` (skipping this directory) with orochi's rc plus
/// this build's share of the host for whatever runs locally.
///
/// Each run writes `<rc dir>/run/<pid>.rc`: the rc's lines, then `--local_resources` set to
/// 1/n of the host's CPUs and of Bazel's default memory, where n counts the runs whose file is
/// there and whose shim is alive (itself included). With the pool serving, that only bounds
/// the actions that run locally; without it (off, not installed, down) it keeps parallel
/// builds from each planning for the whole machine. The file goes when the run ends.
pub(crate) fn shim_script() -> String {
    r##"#!/bin/sh
# Written by orochi (shared Bazel pool): runs the next `bazel` on PATH with orochi's rc.
self_dir=$(cd "$(dirname "$0")" 2>/dev/null && pwd -P)
real=
old_ifs=$IFS
IFS=:
for d in $PATH; do
  [ -n "$d" ] || continue
  [ -x "$d/bazel" ] && [ ! -d "$d/bazel" ] || continue
  [ "$(cd "$d" 2>/dev/null && pwd -P)" = "$self_dir" ] && continue
  real="$d/bazel"
  break
done
IFS=$old_ifs
if [ -z "$real" ]; then
  echo "orochi: no bazel on PATH besides this shim ($self_dir)" >&2
  exit 127
fi
case "$1" in
  --version|-h|--help) exec "$real" "$@" ;;
esac
if [ -z "$OROCHI_BAZELRC" ] || [ ! -r "$OROCHI_BAZELRC" ]; then
  exec "$real" "$@"
fi
run_dir="$(dirname "$OROCHI_BAZELRC")/run"
mine="$run_dir/$$.rc"
if ! mkdir -p "$run_dir" 2>/dev/null || ! cat "$OROCHI_BAZELRC" > "$mine" 2>/dev/null; then
  exec "$real" --bazelrc="$OROCHI_BAZELRC" "$@"
fi
trap 'rm -f "$mine"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
n=0
for f in "$run_dir"/*.rc; do
  [ -e "$f" ] || continue
  pid=${f##*/}
  pid=${pid%.rc}
  if kill -0 "$pid" 2>/dev/null; then
    n=$((n + 1))
  else
    rm -f "$f"
  fi
done
[ "$n" -ge 1 ] || n=1
cpu=$(awk "BEGIN { printf \"%.3f\", 1 / $n }")
mem=$(awk "BEGIN { printf \"%.3f\", 0.67 / $n }")
{
  echo "# this run's share: 1 of $n Bazel builds running through orochi"
  echo "build --local_resources=cpu=HOST_CPUS*$cpu"
  echo "build --local_resources=memory=HOST_RAM*$mem"
} >> "$mine"
"$real" --bazelrc="$mine" "$@"
"##
    .to_string()
}

/// The rc: the pool's flags when `endpoint` serves, and the Bazel server's limits either way.
pub(crate) fn rc_contents(endpoint: Option<&str>, cfg: &BazelConfig) -> String {
    let mut s = String::from(
        "# Written by orochi for the shared Bazel pool (docs/build-resources.md); rewritten as\n\
         # needed, do not edit. Flags on the command line still override these.\n",
    );
    match endpoint {
        Some(endpoint) => {
            s.push_str(&format!("build --remote_executor={endpoint}\n"));
            s.push_str("build --remote_download_minimal\n");
            // The pool limits concurrency, not each client.
            s.push_str(&format!("build --jobs={}\n", 4 * cfg.effective_slots()));
            s.push_str("build --remote_local_fallback\n");
        }
        None => s.push_str("# The pool is not serving: builds run locally, sized by the shim.\n"),
    }
    s.push_str(&format!(
        "startup --max_idle_secs={}\n",
        cfg.server_idle_secs
    ));
    let heap = cfg.server_heap.trim();
    if !heap.is_empty() {
        s.push_str(&format!("startup --host_jvm_args=-Xmx{heap}\n"));
    }
    s
}

/// Bazel's output user roots for `user`, where output bases live unless an rc moves them:
/// `~/Library/Caches/bazel` (Bazel 8+) and `/private/var/tmp` on macOS, the XDG cache on Linux.
pub(crate) fn output_user_roots(home: &Path, user: &str, xdg_cache: Option<&Path>) -> Vec<PathBuf> {
    let name = format!("_bazel_{user}");
    if cfg!(target_os = "macos") {
        vec![
            home.join("Library/Caches/bazel").join(&name),
            PathBuf::from("/private/var/tmp").join(&name),
        ]
    } else {
        let cache = xdg_cache
            .map(Path::to_path_buf)
            .unwrap_or_else(|| home.join(".cache"));
        vec![cache.join("bazel").join(&name)]
    }
}

/// The output bases under `roots` that belong to the workspace at `worktree`: those whose
/// `DO_NOT_BUILD_HERE` (which Bazel writes there) names it.
pub(crate) fn output_bases_for(roots: &[PathBuf], worktree: &Path) -> Vec<PathBuf> {
    let Ok(want) = std::fs::canonicalize(worktree) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        for e in entries.flatten() {
            let name = e.file_name();
            let hashed = name
                .to_str()
                .is_some_and(|n| n.len() == 32 && n.bytes().all(|b| b.is_ascii_hexdigit()));
            if !hashed || !e.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let Ok(ws) = std::fs::read_to_string(e.path().join("DO_NOT_BUILD_HERE")) else {
                continue;
            };
            if std::fs::canonicalize(ws.trim()).is_ok_and(|p| p == want) {
                found.push(e.path());
            }
        }
    }
    found
}

/// The pid of the Bazel server of `output_base`, if one runs: the pid it wrote, checked against
/// the process's command line (`--output_base=<it>`), so a reused pid is never taken for it.
fn output_base_server(output_base: &Path) -> Option<i32> {
    let pid: i32 = std::fs::read_to_string(output_base.join("server/server.pid.txt"))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    if pid <= 0 {
        return None;
    }
    let want = format!("--output_base={}", output_base.display());
    #[cfg(target_os = "linux")]
    let cmdline = std::fs::read(format!("/proc/{pid}/cmdline"))
        .ok()
        .map(|b| String::from_utf8_lossy(&b).replace('\0', " "))?;
    #[cfg(not(target_os = "linux"))]
    let cmdline = std::process::Command::new("ps")
        .args(["-ww", "-o", "command=", "-p", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())?;
    cmdline
        .split_whitespace()
        .any(|arg| arg == want)
        .then_some(pid)
}

/// Stop the Bazel server of `output_base`, if one runs, and delete the output base. Blocking.
pub(crate) fn remove_output_base(output_base: &Path) -> std::io::Result<()> {
    if let Some(pid) = output_base_server(output_base) {
        // SAFETY: kill with signal 0 only checks the process exists.
        let alive = || unsafe { libc::kill(pid, 0) } == 0;
        for (sig, wait) in [(libc::SIGTERM, 15), (libc::SIGKILL, 5)] {
            // SAFETY: kill only sends a signal, to this output base's own server.
            unsafe {
                libc::kill(pid, sig);
            }
            let deadline = Instant::now() + Duration::from_secs(wait);
            while alive() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
            if !alive() {
                break;
            }
        }
        if alive() {
            return Err(std::io::Error::other(format!(
                "its Bazel server (pid {pid}) did not exit"
            )));
        }
    }
    make_writable(output_base);
    std::fs::remove_dir_all(output_base)
}

/// Bazel leaves read-only directories in output bases; let their owner delete inside them.
/// Symlinks (into the workspace, among others) are not followed.
pub(crate) fn make_writable(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return;
    };
    if !meta.is_dir() {
        return;
    }
    let mode = meta.permissions().mode();
    if mode & 0o700 != 0o700 {
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode | 0o700));
    }
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                make_writable(&e.path());
            }
        }
    }
}

/// NativeLink's config: CAS + action cache + scheduler + one local worker, all on 127.0.0.1.
/// (JSON is valid JSON5, which NativeLink reads.)
pub(crate) fn executor_config(
    dir: &Path,
    public_port: u16,
    worker_port: u16,
    slots: u32,
    store_max_gb: u32,
) -> String {
    let d = |s: &str| dir.join(s).display().to_string();
    let store_bytes = u64::from(store_max_gb.max(1)) * 1_000_000_000;
    // The action cache holds small metadata; a twentieth of the store, at least 256 MB.
    let ac_bytes = (store_bytes / 20).max(256_000_000);
    let v = serde_json::json!({
        "stores": [
            { "name": "AC", "filesystem": {
                "content_path": d("store/ac"), "temp_path": d("store/ac-tmp"),
                "eviction_policy": { "max_bytes": ac_bytes } } },
            { "name": "CAS", "fast_slow": {
                "fast": { "filesystem": {
                    "content_path": d("store/cas"), "temp_path": d("store/cas-tmp"),
                    "eviction_policy": { "max_bytes": store_bytes } } },
                "slow": { "noop": {} } } },
        ],
        "schedulers": [
            { "name": "S", "simple": { "supported_platform_properties": { "OSFamily": "priority" } } }
        ],
        "workers": [ { "local": {
            "worker_api_endpoint": { "uri": format!("grpc://127.0.0.1:{worker_port}") },
            "cas_fast_slow_store": "CAS",
            "upload_action_result": { "ac_store": "AC" },
            "work_directory": d("work"),
            "max_inflight_tasks": slots,
            "platform_properties": { "OSFamily": { "values": [""] } },
        } } ],
        "servers": [
            { "name": "public",
              "listener": { "http": { "socket_address": format!("127.0.0.1:{public_port}") } },
              "services": {
                "cas": [ { "instance_name": "", "cas_store": "CAS" } ],
                "ac": [ { "instance_name": "", "ac_store": "AC" } ],
                "execution": [ { "instance_name": "", "cas_store": "CAS", "scheduler": "S" } ],
                "capabilities": [ { "instance_name": "", "remote_execution": { "scheduler": "S" } } ],
                "bytestream": [ { "instance_name": "", "cas_store": "CAS" } ],
              } },
            { "name": "workers",
              "listener": { "http": { "socket_address": format!("127.0.0.1:{worker_port}") } },
              "services": { "worker_api": { "scheduler": "S" }, "health": {} } },
        ],
    });
    serde_json::to_string_pretty(&v).unwrap_or_default()
}

/// Two free loopback ports (bound and released; the executor binds them right after).
fn free_ports() -> std::io::Result<(u16, u16)> {
    let a = std::net::TcpListener::bind("127.0.0.1:0")?;
    let b = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok((a.local_addr()?.port(), b.local_addr()?.port()))
}

/// `PATH` with `dir` first and any other copy of it removed.
pub(crate) fn prepend_path(dir: &Path, path: Option<&str>) -> String {
    let dir_s = dir.display().to_string();
    let mut parts = vec![dir_s.clone()];
    parts.extend(
        path.unwrap_or("")
            .split(':')
            .filter(|p| !p.is_empty() && *p != dir_s)
            .map(String::from),
    );
    parts.join(":")
}

/// Write `contents` to `path` unless it already holds exactly that (with `mode` on Unix).
fn write_if_changed(path: &Path, contents: &str, mode: u32) -> std::io::Result<()> {
    if std::fs::read_to_string(path).ok().as_deref() != Some(contents) {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, contents)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))?;
        }
        std::fs::rename(&tmp, path)?;
    }
    Ok(())
}

/// The last few non-empty lines of a log file, ANSI colours removed.
fn log_tail(path: &Path, lines: usize) -> String {
    let Ok(bytes) = std::fs::read(path) else {
        return String::new();
    };
    let start = bytes.len().saturating_sub(4096);
    let text = strip_ansi(&String::from_utf8_lossy(&bytes[start..]));
    let tail: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    tail[tail.len().saturating_sub(lines)..].join("\n")
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn mode_name(mode: &PoolMode) -> &'static str {
    match mode {
        PoolMode::Off => "off",
        PoolMode::Local => "local",
        PoolMode::Remote(_) => "remote",
    }
}

impl AppState {
    /// Let this daemon start executors (the real daemon; tests that exercise the pool).
    pub fn enable_bazel_pool(&self) {
        self.bazel_pool.enabled.store(true, Ordering::SeqCst);
    }

    pub(crate) fn base_path_var(base: Option<&[(String, String)]>) -> Option<String> {
        match base {
            Some(vars) => vars
                .iter()
                .find(|(k, _)| k == "PATH")
                .map(|(_, v)| v.clone()),
            None => std::env::var("PATH").ok(),
        }
    }

    /// The pool's status (`GET /api/bazel-pool`). Rescans repos for the opt-in.
    pub async fn bazel_pool_status(self: &Arc<Self>) -> BazelPoolStatus {
        if let Ok(repos) = self.store.list_repos().await {
            let on: BTreeSet<String> = repos
                .iter()
                .filter(|r| {
                    orochi_git::RepoConfig::load(&r.root_path)
                        .map(|c| c.bazel.pool)
                        .unwrap_or(false)
                })
                .map(|r| r.id.as_str().to_string())
                .collect();
            lock(&self.bazel_pool.inner).repos = on;
        }
        let base = self.user_env.get().await;
        let path = Self::base_path_var(base.as_deref().map(|v| &v[..]));
        self.pool_status_with(path.as_deref())
    }

    fn pool_status_with(&self, path_var: Option<&str>) -> BazelPoolStatus {
        let cfg = self.config().bazel.clone();
        let mode = cfg.mode();
        let exe = resolve_executor(&cfg.executor, &self.info.data_dir, path_var);
        let g = lock(&self.bazel_pool.inner);
        let (state, endpoint) = match &mode {
            PoolMode::Off => (BazelPoolState::Off, None),
            PoolMode::Remote(url) => (BazelPoolState::Running, Some(url.clone())),
            PoolMode::Local => {
                let endpoint = g.ports.map(|(p, _)| format!("grpc://127.0.0.1:{p}"));
                let state = if g.installing {
                    BazelPoolState::Installing
                } else if let Some(s) = g.state {
                    s
                } else if exe.is_some() {
                    BazelPoolState::Idle
                } else {
                    BazelPoolState::NotInstalled
                };
                (state, endpoint)
            }
        };
        BazelPoolStatus {
            mode: mode_name(&mode).into(),
            state,
            executor: exe.map(|p| p.display().to_string()),
            endpoint,
            slots: cfg.effective_slots(),
            repos: g.repos.iter().cloned().collect(),
            message: g.message.clone(),
            install_version: NATIVELINK_VERSION.into(),
        }
    }

    async fn publish_bazel_pool(self: &Arc<Self>) {
        let status = self.bazel_pool_status().await;
        self.publish(Event::BazelPool { status });
    }

    /// Variables for a process of a task in `repo` (`task_env`): the shim first on `PATH` and
    /// `OROCHI_BAZELRC`, when the repo enables the pool and the pool can serve. Starts the
    /// local executor on first use. Empty otherwise, so Bazel runs as it would without orochi.
    pub(crate) async fn bazel_env(
        self: &Arc<Self>,
        repo: Option<&orochi_core::Repo>,
        base: Option<&[(String, String)]>,
    ) -> Vec<(String, String)> {
        let Some(repo) = repo else {
            return Vec::new();
        };
        let enabled = orochi_git::RepoConfig::load(&repo.root_path)
            .map(|c| c.bazel.pool)
            .unwrap_or(false);
        if !enabled {
            return Vec::new();
        }
        let new_repo = lock(&self.bazel_pool.inner)
            .repos
            .insert(repo.id.as_str().to_string());
        let cfg = self.config().bazel.clone();
        let path_var = Self::base_path_var(base);
        let endpoint = match cfg.mode() {
            PoolMode::Off => None,
            PoolMode::Remote(url) => Some(url),
            PoolMode::Local => self.ensure_executor(&cfg, path_var.as_deref()),
        };
        if new_repo {
            self.publish(Event::BazelPool {
                status: self.pool_status_with(path_var.as_deref()),
            });
        }
        // Without an endpoint the shim still runs, so builds get their share of the host.
        let data_dir = &self.info.data_dir;
        let shim = shim_dir(data_dir).join(SHIM);
        // Marked as orochi's, so the memory gate's shims skip it when they look for the tool.
        let _ = write_if_changed(
            &shim_dir(data_dir).join(crate::build_gate::SHIM_MARKER),
            "",
            0o644,
        );
        let written = write_if_changed(&shim, &shim_script(), 0o755).and_then(|_| {
            write_if_changed(
                &rc_path(data_dir),
                &rc_contents(endpoint.as_deref(), &cfg),
                0o644,
            )
        });
        if let Err(e) = written {
            tracing::warn!(error = %e, "bazel pool: writing the shim or rc failed");
            return Vec::new();
        }
        vec![
            (
                "PATH".into(),
                prepend_path(&shim_dir(data_dir), path_var.as_deref()),
            ),
            (
                "OROCHI_BAZELRC".into(),
                rc_path(data_dir).display().to_string(),
            ),
        ]
    }

    /// The local executor's endpoint, starting it if it is not running. `None` when executors
    /// are disabled here or none is installed (the status says so).
    fn ensure_executor(
        self: &Arc<Self>,
        cfg: &BazelConfig,
        path_var: Option<&str>,
    ) -> Option<String> {
        if !self.bazel_pool.enabled.load(Ordering::SeqCst) {
            return None;
        }
        let data_dir = self.info.data_dir.clone();
        let exe = resolve_executor(&cfg.executor, &data_dir, path_var)?;
        let mut g = lock(&self.bazel_pool.inner);
        let alive = g.runner.as_ref().is_some_and(|h| !h.is_finished());
        if !alive {
            let ports = match g.ports.map(Ok).unwrap_or_else(free_ports) {
                Ok(p) => p,
                Err(e) => {
                    g.message = Some(format!("no free port for the executor: {e}"));
                    return None;
                }
            };
            g.ports = Some(ports);
            g.state = Some(BazelPoolState::Starting);
            g.message = None;
            let this = Arc::clone(self);
            g.runner = Some(tokio::spawn(this.run_executor(exe, cfg.clone())));
        }
        g.ports.map(|(p, _)| format!("grpc://127.0.0.1:{p}"))
    }

    fn set_pool_state(&self, state: BazelPoolState, message: Option<String>) {
        let mut g = lock(&self.bazel_pool.inner);
        g.state = Some(state);
        g.message = message;
    }

    /// Supervise the executor: start it, wait until it listens, restart it with backoff when it
    /// exits, until the daemon shuts down or the pool is restarted.
    async fn run_executor(self: Arc<Self>, exe: PathBuf, cfg: BazelConfig) {
        let dir = pool_dir(&self.info.data_dir);
        let log_path = dir.join("executor.log");
        let mut backoff = BACKOFF_MIN;
        loop {
            if self.shutting_down.load(Ordering::SeqCst) {
                return;
            }
            let Some((public, worker)) = lock(&self.bazel_pool.inner).ports else {
                return;
            };
            let config_path = dir.join("nativelink.json");
            let prepared = std::fs::create_dir_all(dir.join("work"))
                .and_then(|_| {
                    write_if_changed(
                        &config_path,
                        &executor_config(
                            &dir,
                            public,
                            worker,
                            cfg.effective_slots(),
                            cfg.store_max_gb,
                        ),
                        0o600,
                    )
                })
                .and_then(|_| std::fs::File::create(&log_path))
                .and_then(|log| Ok((log.try_clone()?, log)));
            let (out, err) = match prepared {
                Ok(f) => f,
                Err(e) => {
                    self.set_pool_state(
                        BazelPoolState::Failed,
                        Some(format!("preparing {}: {e}", dir.display())),
                    );
                    self.publish_bazel_pool().await;
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(BACKOFF_MAX);
                    continue;
                }
            };
            self.set_pool_state(BazelPoolState::Starting, None);
            self.publish_bazel_pool().await;
            let base = self.user_env.get().await;
            // In a cgroup scope of its own on Linux, so pooled actions are not the daemon's.
            let prefix = self.scope_prefix(crate::cgroups::ScopeKind::BazelPool, "executor");
            let mut cmd = orochi_harness::prefixed_command(&prefix, &exe);
            cmd.arg(&config_path)
                .current_dir(&dir)
                .stdin(std::process::Stdio::null())
                .stdout(out)
                .stderr(err)
                .env("NO_COLOR", "1")
                .kill_on_drop(true)
                .process_group(0);
            if let Some(vars) = base.as_deref() {
                cmd.env_clear()
                    .envs(vars.iter().cloned())
                    .env("NO_COLOR", "1");
            }
            let started = Instant::now();
            match cmd.spawn() {
                Err(e) => {
                    self.set_pool_state(
                        BazelPoolState::Failed,
                        Some(format!("could not start {}: {e}", exe.display())),
                    );
                }
                Ok(mut child) => {
                    lock(&self.bazel_pool.inner).pgid = child.id().map(|p| p as i32);
                    let ready = async {
                        let deadline = Instant::now() + READY_TIMEOUT;
                        while Instant::now() < deadline {
                            if tokio::net::TcpStream::connect(("127.0.0.1", public))
                                .await
                                .is_ok()
                            {
                                return true;
                            }
                            tokio::time::sleep(Duration::from_millis(100)).await;
                        }
                        false
                    };
                    let status = tokio::select! {
                        ok = ready => {
                            if ok {
                                self.set_pool_state(BazelPoolState::Running, None);
                                tracing::info!(port = public, "bazel pool: executor running");
                            } else {
                                self.set_pool_state(
                                    BazelPoolState::Starting,
                                    Some(format!("not listening on port {public} after {}s", READY_TIMEOUT.as_secs())),
                                );
                            }
                            self.publish_bazel_pool().await;
                            child.wait().await
                        }
                        st = child.wait() => st,
                    };
                    lock(&self.bazel_pool.inner).pgid = None;
                    if self.shutting_down.load(Ordering::SeqCst) {
                        return;
                    }
                    let why = match status {
                        Ok(s) => format!("executor exited ({s})"),
                        Err(e) => format!("waiting for the executor: {e}"),
                    };
                    let tail = log_tail(&log_path, 5);
                    let msg = if tail.is_empty() {
                        why
                    } else {
                        format!("{why}:\n{tail}")
                    };
                    tracing::warn!("bazel pool: {msg}");
                    self.set_pool_state(BazelPoolState::Failed, Some(msg));
                    // A port taken in the meantime is the likeliest reason a start fails
                    // fast: pick new ones (the rc follows on the next task spawn).
                    if started.elapsed() < Duration::from_secs(5) {
                        if let Ok(p) = free_ports() {
                            lock(&self.bazel_pool.inner).ports = Some(p);
                            let endpoint = format!("grpc://127.0.0.1:{}", p.0);
                            let _ = write_if_changed(
                                &rc_path(&self.info.data_dir),
                                &rc_contents(Some(&endpoint), &cfg),
                                0o644,
                            );
                        }
                    }
                }
            }
            self.publish_bazel_pool().await;
            if started.elapsed() > BACKOFF_MAX {
                backoff = BACKOFF_MIN;
            }
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(BACKOFF_MAX);
        }
    }

    /// Stop the executor (daemon shutdown, or `[bazel]` changed); the next task that needs it
    /// starts it again.
    pub(crate) async fn stop_bazel_pool(&self) {
        let (runner, pgid) = {
            let mut g = lock(&self.bazel_pool.inner);
            g.state = None;
            g.message = None;
            g.ports = None;
            (g.runner.take(), g.pgid.take())
        };
        if let Some(pgid) = pgid {
            // SAFETY: killpg only sends a signal; the group is the executor's own.
            unsafe {
                libc::killpg(pgid, libc::SIGTERM);
            }
        }
        if let Some(h) = runner {
            h.abort();
        }
    }

    /// A slot of `repo` is being released (its task is done): stop the Bazel server of its
    /// worktree and delete the output base, before the next task can lease the slot. Only for
    /// repos in the pool, whose output bases hold little but the server's state.
    pub(crate) async fn bazel_slot_released(&self, repo: &orochi_core::Repo, worktree: &Path) {
        let enabled = orochi_git::RepoConfig::load(&repo.root_path)
            .map(|c| c.bazel.pool)
            .unwrap_or(false);
        if !enabled {
            return;
        }
        let base = self.user_env.get().await;
        let var = |k: &str| match base.as_deref() {
            Some(vars) => vars.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()),
            None => std::env::var(k).ok(),
        };
        let (Some(home), Some(user)) = (var("HOME"), var("USER")) else {
            return;
        };
        let roots = output_user_roots(
            Path::new(&home),
            &user,
            var("XDG_CACHE_HOME").as_deref().map(Path::new),
        );
        let worktree = worktree.to_path_buf();
        let res = tokio::task::spawn_blocking(move || {
            output_bases_for(&roots, &worktree)
                .into_iter()
                .map(|ob| {
                    let r = remove_output_base(&ob);
                    (ob, r)
                })
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        for (ob, r) in res {
            match r {
                Ok(()) => {
                    tracing::info!(output_base = %ob.display(), "bazel: removed the output base of a released slot")
                }
                Err(e) => {
                    tracing::warn!(output_base = %ob.display(), error = %e, "bazel: removing the output base of a released slot")
                }
            }
        }
    }

    /// `[bazel]` changed on reload: restart the executor with the new settings.
    pub(crate) async fn bazel_config_changed(self: &Arc<Self>) {
        self.stop_bazel_pool().await;
        // Sessions that have the shim keep reading the rc: point it at what serves now (the
        // local executor's new port is written when a task next starts it).
        let cfg = self.config().bazel.clone();
        let endpoint = match cfg.mode() {
            PoolMode::Remote(url) => Some(url),
            PoolMode::Off | PoolMode::Local => None,
        };
        let rc = rc_path(&self.info.data_dir);
        if rc.exists() {
            let _ = write_if_changed(&rc, &rc_contents(endpoint.as_deref(), &cfg), 0o644);
        }
        self.publish_bazel_pool().await;
    }

    /// `POST /api/bazel-pool/install`: fetch the pinned prebuilt executor into `<data_dir>/bin`.
    pub(crate) async fn install_bazel_executor(
        self: &Arc<Self>,
    ) -> anyhow::Result<BazelPoolStatus> {
        let _one = self.bazel_pool.install_lock.lock().await;
        {
            let mut g = lock(&self.bazel_pool.inner);
            g.installing = true;
            g.message = Some(format!("installing NativeLink {NATIVELINK_VERSION}"));
        }
        self.publish_bazel_pool().await;
        let res = crate::bazel_install::install_prebuilt(
            &self.info.data_dir,
            NATIVELINK_VERSION,
            &crate::bazel_install::default_release_base(),
        )
        .await;
        {
            let mut g = lock(&self.bazel_pool.inner);
            g.installing = false;
            g.message = res.as_ref().err().map(|e| format!("install failed: {e:#}"));
        }
        self.publish_bazel_pool().await;
        match res {
            Ok(path) => {
                tracing::info!(path = %path.display(), "bazel pool: executor installed");
                Ok(self.bazel_pool_status().await)
            }
            Err(e) => Err(e),
        }
    }

    /// `GET /api/bazel-pool?refresh=true` (after `orochi install`): publish the fresh status.
    pub(crate) async fn refresh_bazel_pool(self: &Arc<Self>) -> BazelPoolStatus {
        let s = self.bazel_pool_status().await;
        self.publish(Event::BazelPool { status: s.clone() });
        s
    }
}

/// Add-on to the session system prompt in a Bazel repo that uses the pool ([`uses_pool`]).
/// Agents whose `bazel` was slow, queued or failing were seen to run `go test` instead, which
/// skips the pool, its cache and the memory gate.
pub(crate) const BAZEL_PROMPT: &str = "This repo builds with Bazel, and orochi routes every \
     `bazel` run through a shared build pool and memory gate. Build and test what Bazel builds \
     only with `bazel` (narrow the targets to go faster). Never go around it by running the \
     toolchain directly (`go test`, `go build`, `cargo`, `pytest`, …), even when `bazel` is \
     slow, queued or failing: fix the build, or report the failure and stop.";

/// Bazel's workspace marker files.
const WORKSPACE_FILES: [&str; 3] = ["MODULE.bazel", "WORKSPACE.bazel", "WORKSPACE"];

/// Whether sessions of the repo at `repo_root`, working in `cwd`, build with Bazel through the
/// pool: the repo does not opt out (`[bazel] pool = false`) and `cwd` or the shared main
/// checkout is a Bazel workspace.
pub(crate) fn uses_pool(repo_root: &Path, cwd: &Path) -> bool {
    let enabled = orochi_git::RepoConfig::load(repo_root)
        .map(|c| c.bazel.pool)
        .unwrap_or(false);
    let main = orochi_git::main_path(&repo_root.join("wt"));
    enabled
        && [cwd, main.as_path()]
            .iter()
            .any(|d| WORKSPACE_FILES.iter().any(|f| d.join(f).is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs a script this test just wrote. On Linux another test thread can fork while our
    /// write handle to the script is still open; until that child execs (closing it), exec of
    /// the script fails with ETXTBSY. Retry briefly instead of failing on that race.
    #[cfg(unix)]
    fn output_of_fresh_script(c: &mut std::process::Command) -> std::process::Output {
        for _ in 0..100 {
            match c.output() {
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                    std::thread::sleep(std::time::Duration::from_millis(10))
                }
                r => return r.unwrap(),
            }
        }
        c.output().unwrap()
    }

    #[test]
    fn uses_pool_needs_a_bazel_workspace_and_no_opt_out() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let main = orochi_git::main_path(&root.join("wt"));
        let slot = root.join("wt").join("01");
        std::fs::create_dir_all(&main).unwrap();
        std::fs::create_dir_all(&slot).unwrap();
        assert!(!uses_pool(root, &slot));
        std::fs::write(slot.join("MODULE.bazel"), "").unwrap();
        assert!(uses_pool(root, &slot));
        // From the clone root, the main checkout says.
        assert!(!uses_pool(root, root));
        std::fs::write(main.join("WORKSPACE"), "").unwrap();
        assert!(uses_pool(root, root));
        let mut cfg = orochi_git::RepoConfig::default();
        cfg.bazel.pool = false;
        cfg.save(root).unwrap();
        assert!(!uses_pool(root, &slot));
    }

    #[test]
    fn resolves_installed_then_path() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let on_path = dir.path().join("p");
        std::fs::create_dir_all(&on_path).unwrap();
        assert!(resolve_executor("nativelink", &data, Some(on_path.to_str().unwrap())).is_none());
        std::fs::write(on_path.join("nativelink"), "").unwrap();
        let path_var = format!("/nonexistent:{}", on_path.display());
        assert_eq!(
            resolve_executor("nativelink", &data, Some(&path_var)),
            Some(on_path.join("nativelink"))
        );
        std::fs::create_dir_all(bin_dir(&data)).unwrap();
        std::fs::write(bin_dir(&data).join("nativelink"), "").unwrap();
        assert_eq!(
            resolve_executor("nativelink", &data, Some(&path_var)),
            Some(bin_dir(&data).join("nativelink"))
        );
        let abs = on_path.join("nativelink");
        assert_eq!(
            resolve_executor(abs.to_str().unwrap(), &data, None),
            Some(abs)
        );
        assert!(resolve_executor("/no/such/exe", &data, None).is_none());
        assert!(resolve_executor("", &data, Some(&path_var)).is_none());
    }

    #[test]
    fn rc_has_the_pool_flags() {
        let mut cfg = BazelConfig {
            slots: 3,
            ..BazelConfig::default()
        };
        let rc = rc_contents(Some("grpc://127.0.0.1:4000"), &cfg);
        for line in [
            "build --remote_executor=grpc://127.0.0.1:4000",
            "build --remote_download_minimal",
            "build --jobs=12",
            "build --remote_local_fallback",
            "startup --max_idle_secs=300",
            "startup --host_jvm_args=-Xmx4g",
        ] {
            assert!(rc.lines().any(|l| l == line), "{line} missing in\n{rc}");
        }
        cfg.server_heap = String::new();
        assert!(!rc_contents(Some("grpc://x:1"), &cfg).contains("host_jvm_args"));
        // Not serving: only the server's limits.
        let local = rc_contents(None, &BazelConfig::default());
        assert!(
            !local.contains("remote_executor") && !local.contains("--jobs"),
            "{local}"
        );
        assert!(local.contains("startup --max_idle_secs=300"), "{local}");
    }

    #[test]
    fn executor_config_is_loopback_only_and_capped() {
        let cfg = executor_config(Path::new("/d/bazel-pool"), 5001, 5002, 7, 20);
        let v: serde_json::Value = serde_json::from_str(&cfg).unwrap();
        assert_eq!(v["workers"][0]["local"]["max_inflight_tasks"], 7);
        assert_eq!(
            v["servers"][0]["listener"]["http"]["socket_address"],
            "127.0.0.1:5001"
        );
        assert_eq!(
            v["servers"][1]["listener"]["http"]["socket_address"],
            "127.0.0.1:5002"
        );
        assert_eq!(
            v["workers"][0]["local"]["worker_api_endpoint"]["uri"],
            "grpc://127.0.0.1:5002"
        );
        assert_eq!(
            v["stores"][1]["fast_slow"]["fast"]["filesystem"]["eviction_policy"]["max_bytes"],
            20_000_000_000u64
        );
        assert_eq!(
            v["stores"][1]["fast_slow"]["fast"]["filesystem"]["content_path"],
            "/d/bazel-pool/store/cas"
        );
        assert!(!cfg.contains("0.0.0.0"));
    }

    #[test]
    fn path_prepends_once() {
        let d = Path::new("/data/bazel-pool/bin");
        assert_eq!(
            prepend_path(d, Some("/usr/bin:/bin")),
            "/data/bazel-pool/bin:/usr/bin:/bin"
        );
        assert_eq!(
            prepend_path(d, Some("/usr/bin:/data/bazel-pool/bin::/bin")),
            "/data/bazel-pool/bin:/usr/bin:/bin"
        );
        assert_eq!(prepend_path(d, None), "/data/bazel-pool/bin");
    }

    #[test]
    fn log_tail_strips_colour() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("l");
        std::fs::write(&p, "a\n\n\u{1b}[2mb\u{1b}[0m\nc\nd\n").unwrap();
        assert_eq!(log_tail(&p, 3), "b\nc\nd");
        assert_eq!(log_tail(&dir.path().join("none"), 3), "");
    }

    /// The shim runs the next `bazel` on PATH, skipping itself, with the rc first; `--version`
    /// goes through untouched.
    #[cfg(unix)]
    #[test]
    fn shim_runs_the_real_bazel_with_the_rc() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let shim_d = dir.path().join("shim");
        let real_d = dir.path().join("real");
        std::fs::create_dir_all(&shim_d).unwrap();
        std::fs::create_dir_all(&real_d).unwrap();
        let shim = shim_d.join("bazel");
        std::fs::write(&shim, shim_script()).unwrap();
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
        let real = real_d.join("bazel");
        std::fs::write(&real, "#!/bin/sh\necho \"real $*\"\n").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o755)).unwrap();
        let rc = dir.path().join("o.bazelrc");
        std::fs::write(&rc, "").unwrap();
        let path = format!("{}:{}:/usr/bin:/bin", shim_d.display(), real_d.display());
        let run = |args: &[&str], rc_env: Option<&Path>| {
            let mut c = std::process::Command::new(&shim);
            c.args(args).env("PATH", &path);
            match rc_env {
                Some(r) => c.env("OROCHI_BAZELRC", r),
                None => c.env_remove("OROCHI_BAZELRC"),
            };
            let out = output_of_fresh_script(&mut c);
            assert!(out.status.success(), "{out:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        };
        // This run's own rc next to the pool's (see `shim_adds_this_runs_share_and_cleans_up`).
        let out = run(&["build", "//:x"], Some(&rc));
        let run_rc = out
            .strip_prefix(&format!("real --bazelrc={}/run/", dir.path().display()))
            .unwrap_or_else(|| panic!("{out}"));
        assert!(run_rc.ends_with(".rc build //:x"), "{out}");
        assert_eq!(run(&["--version"], Some(&rc)), "real --version");
        assert_eq!(run(&["build"], None), "real build");
        // No real bazel: a clear error, not a loop.
        let out = output_of_fresh_script(
            std::process::Command::new(&shim)
                .env("PATH", format!("{}:/usr/bin:/bin", shim_d.display())),
        );
        assert_eq!(out.status.code(), Some(127));
    }

    #[test]
    fn output_bases_are_matched_by_their_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("wt");
        let other = dir.path().join("other");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let root = dir.path().join("_bazel_me");
        let mk = |name: &str, target: &Path| {
            let ob = root.join(name);
            std::fs::create_dir_all(&ob).unwrap();
            std::fs::write(ob.join("DO_NOT_BUILD_HERE"), target.display().to_string()).unwrap();
            ob
        };
        let mine = mk("0123456789abcdef0123456789abcdef", &ws);
        mk("fedcba9876543210fedcba9876543210", &other);
        // Not an output base name: left alone even if it names the workspace.
        mk("install", &ws);
        let found = output_bases_for(&[root.clone(), dir.path().join("missing")], &ws);
        assert_eq!(found, vec![mine.clone()]);

        // Read-only directories inside, and a symlink out to the workspace, which must survive.
        use std::os::unix::fs::PermissionsExt;
        let ro = mine.join("execroot/_main");
        std::fs::create_dir_all(&ro).unwrap();
        std::fs::write(ws.join("BUILD"), "x").unwrap();
        std::os::unix::fs::symlink(ws.join("BUILD"), ro.join("BUILD")).unwrap();
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555)).unwrap();
        std::fs::write(mine.join("lock"), "").unwrap();
        remove_output_base(&mine).unwrap();
        assert!(!mine.exists());
        assert_eq!(std::fs::read_to_string(ws.join("BUILD")).unwrap(), "x");
    }

    #[test]
    fn the_output_bases_server_is_stopped_and_no_other_process() {
        let dir = tempfile::tempdir().unwrap();
        let ob = dir.path().join("0123456789abcdef0123456789abcdef");
        std::fs::create_dir_all(ob.join("server")).unwrap();
        let spawn = |arg: String| {
            std::process::Command::new("python3")
                .args(["-I", "-c", "import time\ntime.sleep(60)"])
                .arg(arg)
                .spawn()
                .unwrap()
        };
        // An unrelated process under the recorded pid (a reused pid) is left alone.
        let mut other = spawn("--output_base=/elsewhere".into());
        std::fs::write(ob.join("server/server.pid.txt"), other.id().to_string()).unwrap();
        assert_eq!(output_base_server(&ob), None);
        // The stand-in server names this output base, like Bazel's.
        let server = spawn(format!("--output_base={}", ob.display()));
        std::fs::write(ob.join("server/server.pid.txt"), server.id().to_string()).unwrap();
        let start = Instant::now();
        while output_base_server(&ob).is_none() {
            assert!(start.elapsed() < Duration::from_secs(10), "server not seen");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(output_base_server(&ob), Some(server.id() as i32));
        // Reap it as soon as it exits: a real Bazel server is not our child, and a zombie
        // still counts as alive.
        let mut server = server;
        let reaper = std::thread::spawn(move || server.wait().unwrap());
        remove_output_base(&ob).unwrap();
        assert!(!ob.exists());
        assert!(!reaper.join().unwrap().success());
        assert!(
            other.try_wait().unwrap().is_none(),
            "the other process was hit"
        );
        other.kill().unwrap();
        other.wait().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn shim_adds_this_runs_share_and_cleans_up() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let shim_d = dir.path().join("shim");
        let real_d = dir.path().join("real");
        std::fs::create_dir_all(&shim_d).unwrap();
        std::fs::create_dir_all(&real_d).unwrap();
        let shim = shim_d.join("bazel");
        std::fs::write(&shim, shim_script()).unwrap();
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
        // The real bazel prints the rc it was given.
        let real = real_d.join("bazel");
        std::fs::write(&real, "#!/bin/sh\ncat \"${1#--bazelrc=}\"\n").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o755)).unwrap();
        let rc = dir.path().join("o.bazelrc");
        std::fs::write(&rc, "startup --max_idle_secs=9\n").unwrap();
        // Another build already running (this test process), and a stale entry.
        let run = dir.path().join("run");
        std::fs::create_dir_all(&run).unwrap();
        std::fs::write(run.join(format!("{}.rc", std::process::id())), "").unwrap();
        std::fs::write(run.join("999999.rc"), "").unwrap();
        let out = output_of_fresh_script(
            std::process::Command::new(&shim)
                .arg("build")
                .env(
                    "PATH",
                    format!("{}:{}:/usr/bin:/bin", shim_d.display(), real_d.display()),
                )
                .env("OROCHI_BAZELRC", &rc),
        );
        assert!(out.status.success(), "{out:?}");
        let got = String::from_utf8(out.stdout).unwrap();
        assert!(got.starts_with("startup --max_idle_secs=9\n"), "{got}");
        assert!(
            got.contains("build --local_resources=cpu=HOST_CPUS*0.500\n"),
            "{got}"
        );
        assert!(
            got.contains("build --local_resources=memory=HOST_RAM*0.335\n"),
            "{got}"
        );
        let left: Vec<_> = std::fs::read_dir(&run)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(left, vec![format!("{}.rc", std::process::id())]);
    }
}
