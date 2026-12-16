//! The shared Bazel pool (`docs/build-resources.md`, part 1): one local REAPI executor per host
//! (NativeLink), supervised here, that every task's Bazel uses in repos whose
//! `.orochi/repo.toml` sets `[bazel] pool = true`.
//!
//! Tasks of such a repo get a `bazel` shim first on `PATH` and `OROCHI_BAZELRC` naming an rc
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

/// The shim: run the next `bazel` on `PATH` (skipping this directory) with orochi's rc.
pub(crate) fn shim_script() -> String {
    r#"#!/bin/sh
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
if [ -n "$OROCHI_BAZELRC" ] && [ -r "$OROCHI_BAZELRC" ]; then
  exec "$real" --bazelrc="$OROCHI_BAZELRC" "$@"
fi
exec "$real" "$@"
"#
    .to_string()
}

/// The rc for `endpoint` under `cfg`.
pub(crate) fn rc_contents(endpoint: &str, cfg: &BazelConfig) -> String {
    let mut s = String::from(
        "# Written by orochi for the shared Bazel pool (docs/build-resources.md); rewritten as\n\
         # needed, do not edit. Flags on the command line still override these.\n",
    );
    s.push_str(&format!("build --remote_executor={endpoint}\n"));
    s.push_str("build --remote_download_minimal\n");
    // The pool limits concurrency, not each client.
    s.push_str(&format!("build --jobs={}\n", 4 * cfg.effective_slots()));
    s.push_str("build --remote_local_fallback\n");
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
fn prepend_path(dir: &Path, path: Option<&str>) -> String {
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

    fn base_path_var(base: Option<&[(String, String)]>) -> Option<String> {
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
        let Some(endpoint) = endpoint else {
            return Vec::new();
        };
        let data_dir = &self.info.data_dir;
        let shim = shim_dir(data_dir).join(SHIM);
        let written = write_if_changed(&shim, &shim_script(), 0o755).and_then(|_| {
            write_if_changed(&rc_path(data_dir), &rc_contents(&endpoint, &cfg), 0o644)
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
            let mut cmd = tokio::process::Command::new(&exe);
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
                                &rc_contents(&endpoint, &cfg),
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

    /// `[bazel]` changed on reload: restart the executor with the new settings.
    pub(crate) async fn bazel_config_changed(self: &Arc<Self>) {
        self.stop_bazel_pool().await;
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

#[cfg(test)]
mod tests {
    use super::*;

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
        let rc = rc_contents("grpc://127.0.0.1:4000", &cfg);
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
        assert!(!rc_contents("grpc://x:1", &cfg).contains("host_jvm_args"));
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
            let out = c.output().unwrap();
            assert!(out.status.success(), "{out:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        };
        assert_eq!(
            run(&["build", "//:x"], Some(&rc)),
            format!("real --bazelrc={} build //:x", rc.display())
        );
        assert_eq!(run(&["--version"], Some(&rc)), "real --version");
        assert_eq!(run(&["build"], None), "real build");
        // No real bazel: a clear error, not a loop.
        let out = std::process::Command::new(&shim)
            .env("PATH", format!("{}:/usr/bin:/bin", shim_d.display()))
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(127));
    }
}
