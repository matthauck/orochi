//! The memory gate (`docs/build-resources.md`, part 4), on macOS and Linux.
//!
//! Task sessions get `cargo`, `make`, `ninja` and `bazel` shims first on `PATH`. For a heavy
//! command (a cargo build, check or test, a make or ninja run, a Bazel build or test) they run
//! `orochi gate --tool <tool> -- <real tool> <args>` ([`run_client`]), which asks the daemon over
//! `<data_dir>/gate.sock` before starting:
//!
//! - **Admission.** Builds queue first-come. The first in line starts when, after its expected
//!   peak memory and what running builds are still expected to grow by, at least
//!   `[limits] gate_free_memory` stays free; a build with nothing else running always starts.
//!   The waiting build prints `orochi: waiting for memory (…)`.
//! - **Learned estimates.** While a build runs the daemon samples its process tree's memory every
//!   second; its peak is kept per repo, tool and subcommand (`<data_dir>/build-gate/
//!   estimates.json`, last five runs), and the largest of those is the next run's estimate.
//! - **Pause.** Under critical memory pressure with two or more builds running, the most
//!   recently started one is stopped (`SIGSTOP` to its tree) and continued once pressure is
//!   back to normal (one step every few seconds). The build prints that it is paused.
//!
//! A build ends when its client disconnects (it exited, or was killed); a paused one is
//! continued first. Nested tools (make run by a cargo build script) are not gated again
//! (`OROCHI_GATED`), and without the daemon a shim just runs the tool.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use orochi_core::{BuildInfo, BuildState, BuildsStatus, Event, MemoryPressure, TaskId};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use crate::memory::{self, MemSnapshot};
use crate::state::{lock, AppState};

/// Tools the gate shims stand in for.
pub(crate) const TOOLS: [&str; 4] = ["cargo", "make", "ninja", "bazel"];
/// Assumed peak of a command never seen before.
const DEFAULT_ESTIMATE: u64 = 1 << 30;
const SAMPLE_EVERY: Duration = Duration::from_secs(1);
/// Between two pauses or resumes.
const PAUSE_COOLDOWN: Duration = Duration::from_secs(5);
/// Peaks kept per command.
const KEEP_PEAKS: usize = 5;
/// The marker the shims skip directories by, so none runs another orochi shim as the tool.
pub(crate) const SHIM_MARKER: &str = ".orochi-shims";

/// First line a client sends.
#[derive(Debug, Serialize, Deserialize)]
pub struct GateRequest {
    pub v: u32,
    #[serde(default)]
    pub task: Option<String>,
    pub tool: String,
    #[serde(default)]
    pub args: Vec<String>,
}

/// A line from the client after admission.
#[derive(Debug, Serialize, Deserialize)]
struct ClientLine {
    pid: Option<i32>,
}

/// A line from the daemon.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct GateReply {
    /// Still waiting: builds ahead, memory free and needed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued: Option<QueuedInfo>,
    /// Go.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admit: Option<u64>,
    /// The build was paused (true) or continued (false).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueuedInfo {
    pub ahead: usize,
    pub free_bytes: u64,
    pub need_bytes: u64,
}

struct Build {
    info: BuildInfo,
    key: String,
    pid: Option<i32>,
    started: Option<Instant>,
    peak: u64,
    tx: mpsc::UnboundedSender<GateReply>,
    last_queued: Option<QueuedInfo>,
}

#[derive(Default)]
struct Inner {
    next_id: u64,
    builds: BTreeMap<u64, Build>,
    /// Recent peaks by `repo|tool|subcommand`.
    estimates: HashMap<String, Vec<u64>>,
    last_action: Option<Instant>,
    mem: MemSnapshot,
}

/// The gate's state in [`AppState`].
#[derive(Default)]
pub(crate) struct GateState {
    inner: Mutex<Inner>,
    /// Set while the socket is served.
    socket: Mutex<Option<PathBuf>>,
    orochi_bin: Mutex<Option<PathBuf>>,
    /// Host memory for tests, instead of the real numbers.
    mem_override: Mutex<Option<MemSnapshot>>,
}

fn gate_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("build-gate")
}

/// Directory of the gate's shims (first on `PATH`).
pub(crate) fn shim_dir(data_dir: &Path) -> PathBuf {
    gate_dir(data_dir).join("bin")
}

/// The estimate key's subcommand: the first argument that is not an option (or `+toolchain`).
fn subcommand(args: &[String]) -> String {
    args.iter()
        .find(|a| !a.starts_with('-') && !a.starts_with('+') && !a.contains('='))
        .cloned()
        .unwrap_or_default()
}

/// `tool args…`, shortened for display.
fn summary(tool: &str, args: &[String]) -> String {
    let mut s = std::iter::once(tool)
        .chain(args.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ");
    if s.chars().count() > 120 {
        s = s.chars().take(119).collect::<String>() + "…";
    }
    s
}

/// The shim each gated tool's name points at. It finds the next real tool on `PATH` (skipping
/// orochi's shim directories), and runs it through `orochi gate` for heavy commands.
pub(crate) fn shim_script() -> String {
    r##"#!/bin/sh
# Written by orochi (memory gate, docs/build-resources.md): runs the next real tool on PATH,
# through `orochi gate` for builds, which waits while memory is short.
tool=${0##*/}
real=
old_ifs=$IFS
IFS=:
for d in $PATH; do
  [ -n "$d" ] || continue
  [ -e "$d/.orochi-shims" ] && continue
  [ -x "$d/$tool" ] && [ ! -d "$d/$tool" ] || continue
  real="$d/$tool"
  break
done
IFS=$old_ifs
if [ -z "$real" ]; then
  echo "orochi: no $tool on PATH besides orochi's shims" >&2
  exit 127
fi
if [ -n "$OROCHI_GATED" ] || [ ! -S "$OROCHI_GATE_SOCKET" ] || [ ! -x "$OROCHI_GATE_BIN" ]; then
  exec "$real" "$@"
fi
sub=
for a in "$@"; do
  case "$a" in
    -*|+*) ;;
    *) sub=$a; break ;;
  esac
done
gate=
case "$tool" in
  cargo)
    case "$sub" in
      build|b|check|c|test|t|bench|run|r|clippy|doc|d|install|rustc|nextest|llvm-cov|miri) gate=1 ;;
    esac ;;
  bazel)
    case "$sub" in
      build|test|run|coverage) gate=1 ;;
    esac ;;
  make|ninja)
    gate=1
    for a in "$@"; do
      case "$a" in
        --version|-v|--help|-h|-t|-n|--dry-run|-q|--question) gate= ;;
      esac
    done ;;
esac
if [ -z "$gate" ]; then
  exec "$real" "$@"
fi
exec "$OROCHI_GATE_BIN" gate --tool "$tool" -- "$real" "$@"
"##
    .to_string()
}

impl Inner {
    fn estimate(&self, key: &str) -> Option<u64> {
        self.estimates
            .get(key)
            .and_then(|v| v.iter().copied().max())
    }

    fn status(&self, enabled: bool) -> BuildsStatus {
        BuildsStatus {
            enabled,
            builds: self.builds.values().map(|b| b.info.clone()).collect(),
            total_memory_bytes: self.mem.total,
            available_memory_bytes: self.mem.available,
            pressure: self.mem.pressure,
        }
    }

    /// Admit from the head of the queue while memory allows. True if anything changed state.
    fn admit(&mut self, margin: u64) -> bool {
        let mut changed = false;
        let queued: Vec<u64> = self
            .builds
            .values()
            .filter(|b| b.info.state == BuildState::Queued)
            .map(|b| b.info.id)
            .collect();
        let mut blocked = false;
        for (pos, id) in queued.iter().enumerate() {
            let running: Vec<(u64, u64)> = self
                .builds
                .values()
                .filter(|b| b.info.state != BuildState::Queued)
                .map(|b| {
                    (
                        b.info.estimate_bytes.unwrap_or(DEFAULT_ESTIMATE),
                        b.info.memory_bytes,
                    )
                })
                .collect();
            // What running builds are still expected to grow by.
            let reserved: u64 = running
                .iter()
                .map(|(est, now)| est.saturating_sub(*now))
                .sum();
            let Some(b) = self.builds.get_mut(id) else {
                continue;
            };
            let need = b.info.estimate_bytes.unwrap_or(DEFAULT_ESTIMATE);
            let fits = self.mem.pressure != MemoryPressure::Critical
                && self.mem.available >= reserved + need + margin;
            if !blocked && (running.is_empty() || fits) {
                b.info.state = BuildState::Running;
                b.started = Some(Instant::now());
                b.info.started_at = Some(chrono::Utc::now());
                let _ = b.tx.send(GateReply {
                    admit: Some(b.info.id),
                    ..Default::default()
                });
                changed = true;
                continue;
            }
            // First-come: nothing behind a waiting build starts before it.
            blocked = true;
            let q = QueuedInfo {
                ahead: pos,
                free_bytes: self.mem.available.saturating_sub(reserved),
                need_bytes: need + margin,
            };
            let moved = b.last_queued.as_ref().is_none_or(|l| l.ahead != q.ahead);
            if moved {
                let _ = b.tx.send(GateReply {
                    queued: Some(q.clone()),
                    ..Default::default()
                });
                b.last_queued = Some(q);
            }
        }
        changed
    }

    /// Pause the newest running build under critical pressure, or continue the oldest paused
    /// one once it eases. True if anything changed state.
    fn pause_or_resume(&mut self, margin: u64, now: Instant) -> bool {
        if self
            .last_action
            .is_some_and(|t| now.duration_since(t) < PAUSE_COOLDOWN)
        {
            return false;
        }
        let running: Vec<(u64, Instant, i32)> = self
            .builds
            .values()
            .filter(|b| b.info.state == BuildState::Running)
            .filter_map(|b| Some((b.info.id, b.started?, b.pid?)))
            .collect();
        let paused: Vec<(u64, Instant, i32)> = self
            .builds
            .values()
            .filter(|b| b.info.state == BuildState::Paused)
            .filter_map(|b| Some((b.info.id, b.started?, b.pid?)))
            .collect();
        let target = if self.mem.pressure == MemoryPressure::Critical && running.len() >= 2 {
            running.iter().max_by_key(|r| r.1).map(|r| (r.0, r.2, true))
        } else if !paused.is_empty()
            && (running.is_empty()
                || (self.mem.pressure == MemoryPressure::Normal && self.mem.available >= margin))
        {
            paused.iter().min_by_key(|r| r.1).map(|r| (r.0, r.2, false))
        } else {
            None
        };
        let Some((id, pid, stop)) = target else {
            return false;
        };
        memory::signal_tree(pid, stop);
        if let Some(b) = self.builds.get_mut(&id) {
            b.info.state = if stop {
                BuildState::Paused
            } else {
                BuildState::Running
            };
            let _ = b.tx.send(GateReply {
                paused: Some(stop),
                ..Default::default()
            });
            tracing::info!(build = %b.info.command, task = ?b.info.task_id, paused = stop,
                available = self.mem.available, "memory gate: build {}",
                if stop { "paused" } else { "continued" });
        }
        self.last_action = Some(now);
        true
    }
}

impl AppState {
    /// Serve the gate on `<data_dir>/gate.sock` and write its shims; `orochi_bin` is the
    /// binary the shims run `gate` with. Called by [`crate::run`] (and tests).
    pub async fn start_build_gate(self: &Arc<Self>, orochi_bin: PathBuf) -> anyhow::Result<()> {
        let data_dir = self.info.data_dir.clone();
        let dir = shim_dir(&data_dir);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(SHIM_MARKER), "")?;
        let script = shim_script();
        for tool in TOOLS {
            write_exec(&dir.join(tool), &script)?;
        }
        let estimates = load_estimates(&gate_dir(&data_dir));
        lock(&self.gate.inner).estimates = estimates;
        let sock = data_dir.join("gate.sock");
        let _ = std::fs::remove_file(&sock);
        let listener = tokio::net::UnixListener::bind(&sock)?;
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600))?;
        }
        *lock(&self.gate.orochi_bin) = Some(orochi_bin);
        *lock(&self.gate.socket) = Some(sock);
        let me = self.clone();
        tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, _)) => {
                        let me = me.clone();
                        tokio::spawn(async move { me.serve_gate_client(stream).await });
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "memory gate: accept failed");
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                }
            }
        });
        let me = self.clone();
        tokio::spawn(async move { me.gate_monitor().await });
        Ok(())
    }

    /// Host memory for tests (instead of the real numbers); `None` goes back to them.
    pub fn set_gate_memory(&self, mem: Option<MemSnapshot>) {
        *lock(&self.gate.mem_override) = mem;
    }

    fn gate_memory(&self) -> MemSnapshot {
        lock(&self.gate.mem_override)
            .as_ref()
            .copied()
            .unwrap_or_else(memory::snapshot)
    }

    fn gate_margin(&self, total: u64) -> u64 {
        orochi_core::resource_limits::memory_limit_bytes(
            &self.config().limits.gate_free_memory,
            total,
        )
        .unwrap_or(0)
    }

    /// The env for a task's processes: the shims first on `PATH` (in `env`'s `PATH` if it set
    /// one, else the base one), the socket and the orochi binary.
    pub(crate) fn gate_env(
        &self,
        base: Option<&[(String, String)]>,
        env: &mut Vec<(String, String)>,
    ) {
        if !self.config().limits.gate {
            return;
        }
        let (Some(sock), Some(bin)) = (
            lock(&self.gate.socket).clone(),
            lock(&self.gate.orochi_bin).clone(),
        ) else {
            return;
        };
        let path = env
            .iter()
            .find(|(k, _)| k == "PATH")
            .map(|(_, v)| v.clone())
            .or_else(|| Self::base_path_var(base));
        let path = insert_after_shims(&shim_dir(&self.info.data_dir), path.as_deref());
        env.retain(|(k, _)| k != "PATH");
        env.push(("PATH".into(), path));
        env.push(("OROCHI_GATE_SOCKET".into(), sock.display().to_string()));
        env.push(("OROCHI_GATE_BIN".into(), bin.display().to_string()));
    }

    /// `GET /api/builds`.
    pub(crate) fn builds_status(&self) -> BuildsStatus {
        let enabled = self.config().limits.gate && lock(&self.gate.socket).is_some();
        let mut g = lock(&self.gate.inner);
        g.mem = self.gate_memory();
        g.status(enabled)
    }

    fn publish_builds(&self) {
        let status = self.builds_status();
        self.publish(Event::Builds { status });
    }

    /// Admit what fits now; publish if anything changed.
    fn gate_admit(&self) {
        let mem = self.gate_memory();
        let margin = self.gate_margin(mem.total);
        let changed = {
            let mut g = lock(&self.gate.inner);
            g.mem = mem;
            g.admit(margin)
        };
        if changed {
            self.publish_builds();
        }
    }

    async fn serve_gate_client(self: Arc<Self>, stream: tokio::net::UnixStream) {
        let (rd, mut wr) = stream.into_split();
        let mut lines = BufReader::new(rd).lines();
        let req: GateRequest = match lines.next_line().await {
            Ok(Some(l)) => match serde_json::from_str(&l) {
                Ok(r) => r,
                Err(e) => {
                    tracing::debug!(error = %e, "memory gate: bad request");
                    return;
                }
            },
            _ => return,
        };
        let task = req.task.filter(|t| !t.is_empty()).map(TaskId);
        let repo = match &task {
            Some(t) => self
                .store
                .get_task(t)
                .await
                .ok()
                .map(|t| t.repo_id.as_str().to_string()),
            None => None,
        };
        let key = format!(
            "{}|{}|{}",
            repo.as_deref().unwrap_or("?"),
            req.tool,
            subcommand(&req.args)
        );
        let (tx, mut rx) = mpsc::unbounded_channel::<GateReply>();
        let id = {
            let mut g = lock(&self.gate.inner);
            g.next_id += 1;
            let id = g.next_id;
            let estimate = g.estimate(&key);
            g.builds.insert(
                id,
                Build {
                    info: BuildInfo {
                        id,
                        task_id: task.clone(),
                        tool: req.tool.clone(),
                        command: summary(&req.tool, &req.args),
                        state: BuildState::Queued,
                        memory_bytes: 0,
                        estimate_bytes: estimate,
                        queued_at: chrono::Utc::now(),
                        started_at: None,
                    },
                    key,
                    pid: None,
                    started: None,
                    peak: 0,
                    tx,
                    last_queued: None,
                },
            );
            id
        };
        self.gate_admit();
        self.publish_builds();
        loop {
            tokio::select! {
                msg = rx.recv() => {
                    let Some(msg) = msg else { break };
                    let Ok(mut line) = serde_json::to_string(&msg) else { continue };
                    line.push('\n');
                    if wr.write_all(line.as_bytes()).await.is_err() {
                        break;
                    }
                }
                line = lines.next_line() => match line {
                    Ok(Some(l)) => {
                        if let Ok(ClientLine { pid: Some(pid) }) = serde_json::from_str(&l) {
                            if let Some(b) = lock(&self.gate.inner).builds.get_mut(&id) {
                                b.pid = Some(pid);
                            }
                        }
                    }
                    // The client exited (or was killed): the build is over.
                    _ => break,
                }
            }
        }
        self.end_build(id);
    }

    /// A build's client went away: continue it if paused, learn its peak, admit the next.
    fn end_build(&self, id: u64) {
        let ended = lock(&self.gate.inner).builds.remove(&id);
        let Some(b) = ended else {
            return;
        };
        if b.info.state == BuildState::Paused {
            if let Some(pid) = b.pid {
                memory::signal_tree(pid, false);
            }
        }
        if b.peak > 0 {
            let save = {
                let mut g = lock(&self.gate.inner);
                let peaks = g.estimates.entry(b.key.clone()).or_default();
                peaks.push(b.peak);
                if peaks.len() > KEEP_PEAKS {
                    peaks.remove(0);
                }
                g.estimates.clone()
            };
            if let Err(e) = save_estimates(&gate_dir(&self.info.data_dir), &save) {
                tracing::debug!(error = %e, "memory gate: saving estimates");
            }
        }
        self.gate_admit();
        self.publish_builds();
    }

    /// Every second while builds exist: sample their memory, admit, pause or continue.
    async fn gate_monitor(self: Arc<Self>) {
        let mut tick = tokio::time::interval(SAMPLE_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            if self.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            let pids: Vec<(u64, i32)> = lock(&self.gate.inner)
                .builds
                .values()
                .filter_map(|b| Some((b.info.id, b.pid?)))
                .collect();
            if lock(&self.gate.inner).builds.is_empty() {
                continue;
            }
            let sampled = tokio::task::spawn_blocking(move || {
                pids.into_iter()
                    .map(|(id, pid)| (id, memory::tree_memory(pid)))
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default();
            let mem = self.gate_memory();
            let margin = self.gate_margin(mem.total);
            let pause = self.config().limits.pause_on_pressure;
            let changed = {
                let mut g = lock(&self.gate.inner);
                g.mem = mem;
                for (id, bytes) in sampled {
                    if let Some(b) = g.builds.get_mut(&id) {
                        b.info.memory_bytes = bytes;
                        b.peak = b.peak.max(bytes);
                    }
                }
                let admitted = g.admit(margin);
                let paused = pause && g.pause_or_resume(margin, Instant::now());
                admitted || paused
            };
            if changed {
                self.publish_builds();
            }
        }
    }

    /// Daemon shutdown: continue every paused build, so none is left stopped.
    pub(crate) fn release_paused_builds(&self) {
        let g = lock(&self.gate.inner);
        for b in g.builds.values() {
            if let (BuildState::Paused, Some(pid)) = (b.info.state, b.pid) {
                memory::signal_tree(pid, false);
            }
        }
    }
}

/// `PATH` with `dir` after any leading orochi shim directories (the Bazel pool's, which runs
/// the next `bazel`: this one, which gates it), and nowhere else.
fn insert_after_shims(dir: &Path, path: Option<&str>) -> String {
    let dir_s = dir.display().to_string();
    let mut parts: Vec<String> = path
        .unwrap_or("")
        .split(':')
        .filter(|p| !p.is_empty() && *p != dir_s)
        .map(String::from)
        .collect();
    let at = parts
        .iter()
        .position(|p| !Path::new(p).join(SHIM_MARKER).exists())
        .unwrap_or(parts.len());
    parts.insert(at, dir_s);
    parts.join(":")
}

fn write_exec(path: &Path, contents: &str) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if std::fs::read_to_string(path).ok().as_deref() != Some(contents) {
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, contents)?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
        std::fs::rename(&tmp, path)?;
    }
    Ok(())
}

fn load_estimates(dir: &Path) -> HashMap<String, Vec<u64>> {
    std::fs::read(dir.join("estimates.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_estimates(dir: &Path, est: &HashMap<String, Vec<u64>>) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join("estimates.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(est)?)?;
    std::fs::rename(tmp, dir.join("estimates.json"))
}

fn human(bytes: u64) -> String {
    let gb = bytes as f64 / (1u64 << 30) as f64;
    if gb >= 1.0 {
        format!("{gb:.1} GB")
    } else {
        format!("{} MB", bytes >> 20)
    }
}

/// `orochi gate --tool <tool> -- <command…>`: wait for the daemon's go (when it is reachable at
/// `socket`), run the command, and return its exit code.
pub async fn run_client(socket: Option<PathBuf>, tool: String, cmd: Vec<OsString>) -> i32 {
    use tokio::signal::unix::{signal, SignalKind};
    let Some((program, args)) = cmd.split_first() else {
        eprintln!("usage: orochi gate --tool <tool> -- <command> [args…]");
        return 2;
    };
    let stream = match &socket {
        Some(p) => tokio::time::timeout(Duration::from_secs(2), tokio::net::UnixStream::connect(p))
            .await
            .ok()
            .and_then(Result::ok),
        None => None,
    };
    let mut conn = None;
    if let Some(stream) = stream {
        let (rd, mut wr) = stream.into_split();
        let req = GateRequest {
            v: 1,
            task: std::env::var("OROCHI_TASK_ID").ok(),
            tool: tool.clone(),
            args: args
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect(),
        };
        let mut lines = BufReader::new(rd).lines();
        let sent = match serde_json::to_string(&req) {
            Ok(l) => wr.write_all(format!("{l}\n").as_bytes()).await.is_ok(),
            Err(_) => false,
        };
        if sent {
            let (Ok(mut int), Ok(mut term)) = (
                signal(SignalKind::interrupt()),
                signal(SignalKind::terminate()),
            ) else {
                return 1;
            };
            let mut waited = false;
            loop {
                tokio::select! {
                    line = lines.next_line() => {
                        let reply: Option<GateReply> = match line {
                            Ok(Some(l)) => serde_json::from_str(&l).ok(),
                            // The daemon went away: run without it.
                            _ => break,
                        };
                        let Some(reply) = reply else { continue };
                        if let Some(q) = reply.queued {
                            waited = true;
                            eprintln!(
                                "orochi: waiting for memory ({} build{} ahead; {} free, this needs about {})",
                                q.ahead,
                                if q.ahead == 1 { "" } else { "s" },
                                human(q.free_bytes),
                                human(q.need_bytes)
                            );
                        }
                        if reply.admit.is_some() {
                            if waited {
                                eprintln!("orochi: memory available, starting {tool}");
                            }
                            conn = Some((lines, wr));
                            break;
                        }
                    }
                    _ = int.recv() => return 130,
                    _ = term.recv() => return 143,
                }
            }
        }
    }
    let mut child = match tokio::process::Command::new(program)
        .args(args)
        .env("OROCHI_GATED", "1")
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("orochi: could not run {}: {e}", program.to_string_lossy());
            return 127;
        }
    };
    let pid = child.id().map(|p| p as i32);
    let (mut lines, mut wr) = match conn {
        Some((l, mut w)) => {
            if let Some(pid) = pid {
                let _ = w.write_all(format!("{{\"pid\":{pid}}}\n").as_bytes()).await;
            }
            (Some(l), Some(w))
        }
        None => (None, None),
    };
    let (Ok(mut int), Ok(mut term), Ok(mut hup)) = (
        signal(SignalKind::interrupt()),
        signal(SignalKind::terminate()),
        signal(SignalKind::hangup()),
    ) else {
        return 1;
    };
    // A signal for the build: pass it on (a terminal's Ctrl-C reaches the build directly, so
    // SIGINT is not), and continue the build if it is paused so it can act on it.
    let pass = |sig: Option<i32>| {
        if let Some(p) = pid {
            if let Some(sig) = sig {
                // SAFETY: kill only sends a signal, to our own child.
                unsafe {
                    libc::kill(p, sig);
                }
            }
            memory::signal_tree(p, false);
        }
    };
    loop {
        tokio::select! {
            st = child.wait() => {
                drop(wr.take());
                return match st {
                    Ok(s) => {
                        use std::os::unix::process::ExitStatusExt;
                        s.code().or_else(|| s.signal().map(|n| 128 + n)).unwrap_or(1)
                    }
                    Err(_) => 1,
                };
            }
            line = async {
                match lines.as_mut() {
                    Some(l) => l.next_line().await,
                    None => std::future::pending().await,
                }
            } => {
                match line {
                    Ok(Some(l)) => {
                        if let Ok(GateReply { paused: Some(p), .. }) = serde_json::from_str(&l) {
                            if p {
                                eprintln!("orochi: {tool} paused: memory is critically low; it continues when memory frees up");
                            } else {
                                eprintln!("orochi: {tool} continues");
                            }
                        }
                    }
                    _ => lines = None,
                }
            }
            _ = int.recv() => pass(None),
            _ = term.recv() => pass(Some(libc::SIGTERM)),
            _ = hup.recv() => pass(Some(libc::SIGHUP)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(
        id: u64,
        state: BuildState,
        mem: u64,
        est: Option<u64>,
    ) -> (Build, mpsc::UnboundedReceiver<GateReply>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (
            Build {
                info: BuildInfo {
                    id,
                    task_id: None,
                    tool: "cargo".into(),
                    command: "cargo build".into(),
                    state,
                    memory_bytes: mem,
                    estimate_bytes: est,
                    queued_at: chrono::Utc::now(),
                    started_at: None,
                },
                key: "k".into(),
                pid: None,
                started: (state != BuildState::Queued).then(Instant::now),
                peak: 0,
                tx,
                last_queued: None,
            },
            rx,
        )
    }

    const GB: u64 = 1 << 30;

    fn inner(avail: u64) -> Inner {
        Inner {
            mem: MemSnapshot {
                total: 16 * GB,
                available: avail,
                pressure: MemoryPressure::Normal,
            },
            ..Default::default()
        }
    }

    #[test]
    fn a_lone_build_always_starts() {
        let mut g = inner(0);
        let (b, mut rx) = build(1, BuildState::Queued, 0, Some(8 * GB));
        g.builds.insert(1, b);
        assert!(g.admit(2 * GB));
        assert_eq!(rx.try_recv().unwrap().admit, Some(1));
        assert_eq!(g.builds[&1].info.state, BuildState::Running);
    }

    #[test]
    fn builds_wait_first_come_until_their_peak_fits() {
        let mut g = inner(6 * GB);
        // Running: expected to reach 4 GB, at 1 GB now: 3 GB more to come.
        let (r, _rr) = build(1, BuildState::Running, GB, Some(4 * GB));
        // Next needs 2 GB, then a small one behind it.
        let (a, mut ra) = build(2, BuildState::Queued, 0, Some(2 * GB));
        let (s, mut rs) = build(3, BuildState::Queued, 0, Some(GB / 10));
        g.builds.insert(1, r);
        g.builds.insert(2, a);
        g.builds.insert(3, s);
        // 6 free - 3 reserved = 3 < 2 needed + 2 margin: both wait, the small one too.
        assert!(!g.admit(2 * GB));
        let q = ra.try_recv().unwrap().queued.unwrap();
        assert_eq!((q.ahead, q.free_bytes, q.need_bytes), (0, 3 * GB, 4 * GB));
        assert_eq!(rs.try_recv().unwrap().queued.unwrap().ahead, 1);
        // No repeat while nothing moves.
        assert!(!g.admit(2 * GB));
        assert!(ra.try_recv().is_err());
        // The running build reached its peak: 6 - 0 reserved >= 4: the first goes; the small
        // one fits after it too (6 - 2 reserved >= 0.1 + 2).
        g.builds.get_mut(&1).unwrap().info.memory_bytes = 4 * GB;
        assert!(g.admit(2 * GB));
        assert_eq!(ra.try_recv().unwrap().admit, Some(2));
        assert_eq!(rs.try_recv().unwrap().admit, Some(3));
    }

    #[test]
    fn nothing_starts_under_critical_pressure_but_a_lone_build() {
        let mut g = inner(10 * GB);
        g.mem.pressure = MemoryPressure::Critical;
        let (r, _rr) = build(1, BuildState::Running, GB, Some(GB));
        let (a, mut ra) = build(2, BuildState::Queued, 0, Some(GB));
        g.builds.insert(1, r);
        g.builds.insert(2, a);
        assert!(!g.admit(0));
        assert!(ra.try_recv().unwrap().queued.is_some());
    }

    #[test]
    fn the_newest_build_pauses_under_pressure_and_continues_after() {
        // Two real processes to stop and continue.
        let mut kids: Vec<std::process::Child> = (0..2)
            .map(|_| {
                std::process::Command::new("sleep")
                    .arg("30")
                    .spawn()
                    .unwrap()
            })
            .collect();
        let mut g = inner(GB / 2);
        g.mem.pressure = MemoryPressure::Critical;
        let (mut a, _ra) = build(1, BuildState::Running, GB, None);
        let (mut b, mut rb) = build(2, BuildState::Running, GB, None);
        a.pid = Some(kids[0].id() as i32);
        b.pid = Some(kids[1].id() as i32);
        a.started = Some(Instant::now() - Duration::from_secs(10));
        g.builds.insert(1, a);
        g.builds.insert(2, b);
        let t0 = Instant::now();
        assert!(g.pause_or_resume(GB, t0));
        assert_eq!(g.builds[&2].info.state, BuildState::Paused);
        assert_eq!(rb.try_recv().unwrap().paused, Some(true));
        // Only one running now: nothing more to pause; and a cooldown between steps.
        assert!(!g.pause_or_resume(GB, t0 + PAUSE_COOLDOWN));
        g.mem = MemSnapshot {
            total: 16 * GB,
            available: 8 * GB,
            pressure: MemoryPressure::Normal,
        };
        assert!(!g.pause_or_resume(GB, t0 + Duration::from_secs(1)));
        assert!(g.pause_or_resume(GB, t0 + PAUSE_COOLDOWN));
        assert_eq!(g.builds[&2].info.state, BuildState::Running);
        assert_eq!(rb.try_recv().unwrap().paused, Some(false));
        for k in &mut kids {
            let _ = k.kill();
            let _ = k.wait();
        }
    }

    #[test]
    fn the_gate_goes_after_other_orochi_shims() {
        let dir = tempfile::tempdir().unwrap();
        let pool = dir.path().join("pool");
        std::fs::create_dir_all(&pool).unwrap();
        std::fs::write(pool.join(SHIM_MARKER), "").unwrap();
        let gate = dir.path().join("gate");
        let p = pool.display().to_string();
        let g = gate.display().to_string();
        assert_eq!(
            insert_after_shims(&gate, Some(&format!("{p}:/usr/bin:{g}:/bin"))),
            format!("{p}:{g}:/usr/bin:/bin")
        );
        assert_eq!(
            insert_after_shims(&gate, Some("/usr/bin")),
            format!("{g}:/usr/bin")
        );
        assert_eq!(insert_after_shims(&gate, None), g);
    }

    #[test]
    fn subcommands_and_summaries() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            subcommand(&a(&["+nightly", "-q", "build", "--release"])),
            "build"
        );
        assert_eq!(subcommand(&a(&["-j4", "CC=gcc", "all"])), "all");
        assert_eq!(subcommand(&a(&[])), "");
        let long = a(&["x"; 100]);
        assert!(summary("make", &long).chars().count() <= 120);
    }

    #[cfg(unix)]
    #[test]
    fn shims_gate_builds_and_pass_light_commands_through() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let shims = dir.path().join("shims");
        let other_shims = dir.path().join("other-shims");
        let real = dir.path().join("real");
        for d in [&shims, &other_shims, &real] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(shims.join(SHIM_MARKER), "").unwrap();
        std::fs::write(other_shims.join(SHIM_MARKER), "").unwrap();
        let exec = |p: PathBuf, body: &str| {
            std::fs::write(&p, body).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        for t in TOOLS {
            exec(shims.join(t), &shim_script());
            // Another orochi shim dir earlier on PATH must be skipped, not run as the tool.
            exec(other_shims.join(t), "#!/bin/sh\necho WRONG\n");
            exec(real.join(t), &format!("#!/bin/sh\necho \"real {t} $*\"\n"));
        }
        let fake_orochi = dir.path().join("orochi");
        exec(fake_orochi.clone(), "#!/bin/sh\necho \"$*\"\n");
        // A socket path that exists as a socket.
        let sock = dir.path().join("g.sock");
        let _l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let path = format!(
            "{}:{}:{}:/usr/bin:/bin",
            shims.display(),
            other_shims.display(),
            real.display()
        );
        let run = |tool: &str, args: &[&str], gated: bool| {
            let mut c = std::process::Command::new(shims.join(tool));
            c.args(args)
                .env("PATH", &path)
                .env("OROCHI_GATE_SOCKET", &sock)
                .env("OROCHI_GATE_BIN", &fake_orochi);
            if gated {
                c.env("OROCHI_GATED", "1");
            } else {
                c.env_remove("OROCHI_GATED");
            }
            let out = c.output().unwrap();
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        };
        let r = |t: &str| real.join(t).display().to_string();
        assert_eq!(
            run("cargo", &["build", "--release"], false),
            format!("gate --tool cargo -- {} build --release", r("cargo"))
        );
        assert_eq!(run("cargo", &["fmt"], false), "real cargo fmt");
        assert_eq!(run("cargo", &["--version"], false), "real cargo --version");
        assert_eq!(run("cargo", &["build"], true), "real cargo build");
        assert_eq!(
            run("make", &["-j8", "all"], false),
            format!("gate --tool make -- {} -j8 all", r("make"))
        );
        assert_eq!(run("make", &["--version"], false), "real make --version");
        assert_eq!(
            run("ninja", &["-t", "targets"], false),
            "real ninja -t targets"
        );
        assert_eq!(
            run("bazel", &["--bazelrc=x", "test", "//..."], false),
            format!("gate --tool bazel -- {} --bazelrc=x test //...", r("bazel"))
        );
        assert_eq!(run("bazel", &["info"], false), "real bazel info");
    }
}
