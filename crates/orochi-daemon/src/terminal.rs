//! The task's terminal: one interactive login shell per task, in its worktree (or the repo's
//! main checkout while the task has none), on a pseudo-terminal the daemon holds.
//!
//! Started lazily, by the first client that opens the Terminal tab (`GET /api/tasks/:id/terminal`,
//! a WebSocket). It outlives that connection: closing the tab or the window leaves the shell
//! running, and the next connection gets the recent output replayed. It ends when the shell
//! exits, when the task is archived (which asks first while anything but the shell runs on it),
//! and when the daemon stops.
//!
//! Only the user reaches it. There is no tmux (or any other) socket an agent could attach to: the
//! pty master lives in the daemon, and the endpoint is under `/api/*`, which the agent token does
//! not open (and the Unix socket refuses processes descended from an agent session).

use crate::error::{ApiError, ApiResult};
use crate::state::{lock, AppState};
use orochi_core::{Task, TaskId};
use serde::Serialize;
use std::collections::VecDeque;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::unix::AsyncFd;
use tokio::sync::{broadcast, watch};

/// Output kept for replay when a client (re)connects.
const REPLAY_BYTES: usize = 512 * 1024;
/// SIGHUP, then SIGKILL after this long.
const KILL_GRACE: Duration = Duration::from_secs(2);
/// Output chunks a client may fall behind by before it is dropped (it reconnects and replays).
const CHANNEL: usize = 1024;
pub const DEFAULT_COLS: u16 = 100;
pub const DEFAULT_ROWS: u16 = 30;
/// Most terminals open at once. Each is a shell and a pty (macOS has 511 of those in all), and
/// they stay open when their clients disconnect.
pub(crate) const MAX_TERMINALS: usize = 100;

/// A process running on a task's terminal besides its shell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TerminalProcess {
    pub pid: i32,
    pub command: String,
}

/// A task's terminal (in `AppState::terminals`).
pub(crate) struct Term {
    pub task_id: TaskId,
    /// The shell's pid (also its process group and session).
    pub pid: i32,
    /// Its tty, as `ps -t` takes it (`ttys012`, `pts/3`).
    tty: String,
    pub cwd: PathBuf,
    /// It was started without an SSH agent.
    untrusted: bool,
    master: Arc<AsyncFd<OwnedFd>>,
    out: Mutex<Replay>,
    tx: broadcast::Sender<Arc<[u8]>>,
    /// `Some(exit code)` once the shell is gone (`-1`: killed by a signal).
    exited: watch::Receiver<Option<i32>>,
}

/// Recent output, trimmed at the front to [`REPLAY_BYTES`].
#[derive(Default)]
struct Replay {
    buf: VecDeque<u8>,
}

impl Replay {
    fn push(&mut self, data: &[u8]) {
        self.buf.extend(data);
        if self.buf.len() > REPLAY_BYTES {
            let mut cut = self.buf.len() - REPLAY_BYTES;
            // Start the replay at a line start, so it does not begin inside an escape sequence
            // (mostly; a full-screen program redraws on the resize that follows anyway).
            if let Some(nl) = self.buf.iter().skip(cut).position(|&b| b == b'\n') {
                cut += nl + 1;
            }
            self.buf.drain(..cut);
        }
    }

    fn snapshot(&self) -> Vec<u8> {
        self.buf.iter().copied().collect()
    }
}

impl Term {
    /// Subscribe to live output, with the output so far (taken atomically with the
    /// subscription, so nothing is missed or sent twice).
    pub fn attach(&self) -> (Vec<u8>, broadcast::Receiver<Arc<[u8]>>) {
        let g = lock(&self.out);
        (g.snapshot(), self.tx.subscribe())
    }

    pub fn exited(&self) -> watch::Receiver<Option<i32>> {
        self.exited.clone()
    }

    /// Write user input to the shell.
    pub async fn write(&self, mut data: &[u8]) -> std::io::Result<()> {
        while !data.is_empty() {
            let mut guard = self.master.writable().await?;
            match guard.try_io(|fd| {
                // SAFETY: writes from a valid slice to an fd we own.
                let n = unsafe { libc::write(fd.as_raw_fd(), data.as_ptr().cast(), data.len()) };
                if n < 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(n as usize)
                }
            }) {
                Ok(Ok(n)) => data = &data[n..],
                Ok(Err(e)) => return Err(e),
                Err(_would_block) => continue,
            }
        }
        Ok(())
    }

    /// Set the window size (the kernel sends SIGWINCH to the foreground job when it changes).
    pub fn resize(&self, cols: u16, rows: u16) {
        set_size(self.master.get_ref().as_raw_fd(), cols, rows);
    }

    /// Make full-screen programs redraw (after a replay): change the size and change it back.
    pub fn redraw(&self, cols: u16, rows: u16) {
        let fd = self.master.get_ref().as_raw_fd();
        set_size(fd, cols, rows.saturating_sub(1).max(1));
        set_size(fd, cols, rows);
    }

    /// What runs on the terminal besides the shell: foreground commands, background jobs.
    pub async fn processes(&self) -> Vec<TerminalProcess> {
        if self.exited.borrow().is_some() {
            return Vec::new();
        }
        tty_processes(&self.tty)
            .await
            .into_iter()
            .filter(|p| p.pid != self.pid)
            .collect()
    }

    /// SIGHUP everything on the terminal, SIGKILL what is left after a grace period, and wait
    /// for the shell to be gone.
    async fn kill(&self) {
        let mut exited = self.exited.clone();
        if exited.borrow().is_some() {
            return;
        }
        let others = self.processes().await;
        signal(-self.pid, libc::SIGHUP);
        signal(self.pid, libc::SIGHUP);
        for p in &others {
            signal(p.pid, libc::SIGHUP);
            signal(p.pid, libc::SIGCONT);
        }
        let gone = async {
            let _ = exited.wait_for(Option::is_some).await;
        };
        if tokio::time::timeout(KILL_GRACE, gone).await.is_err() {
            signal(-self.pid, libc::SIGKILL);
            signal(self.pid, libc::SIGKILL);
        }
        for p in tty_processes(&self.tty).await {
            signal(p.pid, libc::SIGKILL);
        }
        let mut exited = self.exited.clone();
        let _ = tokio::time::timeout(KILL_GRACE, exited.wait_for(Option::is_some)).await;
    }
}

fn signal(pid: i32, sig: libc::c_int) {
    if pid != 0 && pid != -1 {
        // SAFETY: kill(2) has no memory-safety preconditions.
        unsafe {
            libc::kill(pid, sig);
        }
    }
}

fn set_size(fd: RawFd, cols: u16, rows: u16) {
    let ws = libc::winsize {
        ws_row: rows.max(1),
        ws_col: cols.max(1),
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCSWINSZ reads a winsize we own.
    unsafe {
        libc::ioctl(fd, libc::TIOCSWINSZ as _, &ws);
    }
}

/// `ps -t <tty>`: the processes whose controlling terminal it is.
async fn tty_processes(tty: &str) -> Vec<TerminalProcess> {
    let out = tokio::process::Command::new("ps")
        .args(["-t", tty, "-o", "pid=,command="])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .await;
    let Ok(out) = out else { return Vec::new() };
    parse_ps(&String::from_utf8_lossy(&out.stdout))
}

fn parse_ps(s: &str) -> Vec<TerminalProcess> {
    s.lines()
        .filter_map(|l| {
            let l = l.trim_start();
            let (pid, cmd) = l.split_once(char::is_whitespace).unwrap_or((l, ""));
            Some(TerminalProcess {
                pid: pid.parse().ok()?,
                command: cmd.trim().to_string(),
            })
        })
        .collect()
}

/// Serialises `ttyname(3)`, which returns a static buffer.
static TTYNAME: Mutex<()> = Mutex::new(());

/// A new pty: (master, slave, slave's name for `ps -t`).
fn open_pty(cols: u16, rows: u16) -> std::io::Result<(OwnedFd, OwnedFd, String)> {
    let mut master: libc::c_int = -1;
    let mut slave: libc::c_int = -1;
    let mut ws = libc::winsize {
        ws_row: rows.max(1),
        ws_col: cols.max(1),
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: openpty writes two fds; name and termios are optional (null).
    let r = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            // A raw pointer: Linux takes `*const winsize`, macOS `*mut`.
            &raw mut ws,
        )
    };
    if r != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: openpty returned two fresh fds that nothing else owns.
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    for fd in [master.as_raw_fd(), slave.as_raw_fd()] {
        // SAFETY: fcntl on fds we own.
        unsafe {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
    }
    // SAFETY: as above.
    unsafe {
        let fl = libc::fcntl(master.as_raw_fd(), libc::F_GETFL);
        libc::fcntl(master.as_raw_fd(), libc::F_SETFL, fl | libc::O_NONBLOCK);
    }
    let name = {
        let _g = lock(&TTYNAME);
        // SAFETY: ttyname returns null or a NUL-terminated static buffer, read before unlocking.
        unsafe {
            let p = libc::ttyname(slave.as_raw_fd());
            if p.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    };
    let tty = name.strip_prefix("/dev/").unwrap_or(&name).to_string();
    Ok((master, slave, tty))
}

fn spawn_shell(
    shell: &str,
    cwd: &Path,
    slave: &OwnedFd,
    base_env: Option<&[(String, String)]>,
    env: &[(String, String)],
    prefix: &[String],
) -> std::io::Result<tokio::process::Child> {
    // Under `prefix` (its cgroup scope, [`crate::cgroups`]), which execs the shell in place.
    let mut cmd = orochi_harness::prefixed_command(prefix, Path::new(shell));
    if let Some(base) = base_env {
        cmd.env_clear().envs(base.iter().map(|(k, v)| (k, v)));
    }
    cmd.arg("-l")
        .current_dir(cwd)
        .stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave.try_clone()?))
        .envs(env.iter().map(|(k, v)| (k, v)))
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .env("TERM_PROGRAM", "orochi")
        .env_remove("TERM_PROGRAM_VERSION")
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        // The shell is the user's, not an agent session's: hooks and the CLI read these as
        // "this process is that session", even when inherited from the daemon's environment.
        .env_remove("OROCHI_SESSION_ID")
        .env_remove("OROCHI_SOCKET")
        .env_remove("OROCHI_DAEMON_URL")
        .env("PWD", cwd);
    // SAFETY: setsid(2) and ioctl(TIOCSCTTY) are async-signal-safe and touch no parent memory.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            // stdin is the pty slave by now: make it the controlling terminal.
            if libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.spawn()
}

impl AppState {
    /// Directory the terminal starts in: the task's worktree, else the repo's main checkout.
    async fn terminal_cwd(&self, task: &Task) -> ApiResult<PathBuf> {
        if let Some(slot) = self.store.slot_for_task(&task.id).await? {
            if slot.path.is_dir() {
                return Ok(slot.path);
            }
            return Err(ApiError::Conflict(format!(
                "the task's worktree {} does not exist",
                slot.path.display()
            )));
        }
        if self.store.starting_phase(&task.id).is_some() {
            return Err(ApiError::Conflict(
                "the task's worktree is not ready yet; try again in a moment".into(),
            ));
        }
        let repo = self.store.get_repo(&task.repo_id).await?;
        if repo.root_path.is_dir() {
            return Ok(repo.root_path);
        }
        Err(ApiError::Conflict(format!(
            "the repo's checkout {} does not exist",
            repo.root_path.display()
        )))
    }

    /// The task's live terminal, if it has one.
    pub(crate) fn terminal(&self, task_id: &TaskId) -> Option<Arc<Term>> {
        lock(&self.terminals)
            .get(task_id)
            .filter(|t| t.exited.borrow().is_none())
            .cloned()
    }

    /// The task's terminal, started now if it has none. `bool`: it was just started.
    pub(crate) async fn open_terminal(
        self: &Arc<Self>,
        task_id: &TaskId,
        cols: u16,
        rows: u16,
    ) -> ApiResult<(Arc<Term>, bool)> {
        if !self.config().shell.enabled {
            return Err(ApiError::Conflict(
                "the terminal is disabled ([shell] enabled = false)".into(),
            ));
        }
        if self.shutting_down.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(ApiError::Conflict("the daemon is shutting down".into()));
        }
        // One start at a time per daemon, so two tabs opening at once share one shell.
        let _starting = self.terminal_start.lock().await;
        if let Some(t) = self.terminal(task_id) {
            return Ok((t, false));
        }
        let task = self.task_not_done(task_id).await?;
        let limit = self
            .terminal_limit
            .load(std::sync::atomic::Ordering::Relaxed);
        if self.open_terminal_count() >= limit {
            return Err(ApiError::Conflict(format!(
                "{limit} terminals are already open; close one (exit its shell) or archive its task"
            )));
        }
        let cwd = self.terminal_cwd(&task).await?;
        let shell = self.user_env.shell();
        let base = self.user_env.get().await;
        let repo = self.store.get_repo(&task.repo_id).await.ok();
        let untrusted = self.untrusted(&task).await.is_some();
        let env = self
            .task_env(
                task_id,
                repo.as_ref(),
                base.as_deref().map(|v| &v[..]),
                untrusted,
            )
            .await;
        let internal =
            |e: std::io::Error| ApiError::Internal(format!("could not start {shell}: {e}"));
        let (master, slave, tty) = open_pty(cols, rows).map_err(internal)?;
        let prefix = self.scope_prefix(crate::cgroups::ScopeKind::Terminal, task_id.as_str());
        let mut child = spawn_shell(
            &shell,
            &cwd,
            &slave,
            base.as_deref().map(|v| &v[..]),
            &env,
            &prefix,
        )
        .map_err(internal)?;
        drop(slave);
        let pid = child.id().map_or(0, |p| p as i32);
        // SAFETY: the OwnedFd is a valid fd that only this AsyncFd uses and closes.
        let master =
            Arc::new(unsafe { AsyncFd::register(master) }.map_err(|e| internal(e.into()))?);
        let (tx, _) = broadcast::channel(CHANNEL);
        let (exit_tx, exit_rx) = watch::channel(None);
        let term = Arc::new(Term {
            task_id: task_id.clone(),
            pid,
            tty,
            cwd: cwd.clone(),
            untrusted,
            master: master.clone(),
            out: Mutex::new(Replay::default()),
            tx,
            exited: exit_rx,
        });
        lock(&self.terminals).insert(task_id.clone(), term.clone());
        tracing::info!(task = %task_id, pid, tty = %term.tty, cwd = %cwd.display(), "terminal started");

        // Reader: pty output to the replay buffer and the clients.
        let reader = {
            let term = term.clone();
            tokio::spawn(async move {
                let mut chunk = vec![0u8; 16 * 1024];
                loop {
                    let Ok(mut guard) = term.master.readable().await else {
                        break;
                    };
                    let r = guard.try_io(|fd| {
                        // SAFETY: reads into a buffer we own, at most its length.
                        let n = unsafe {
                            libc::read(fd.as_raw_fd(), chunk.as_mut_ptr().cast(), chunk.len())
                        };
                        if n < 0 {
                            Err(std::io::Error::last_os_error())
                        } else {
                            Ok(n as usize)
                        }
                    });
                    match r {
                        Err(_would_block) => continue,
                        // EOF, or EIO once every slave fd is closed.
                        Ok(Ok(0)) | Ok(Err(_)) => break,
                        Ok(Ok(n)) => {
                            let data: Arc<[u8]> = Arc::from(&chunk[..n]);
                            let mut g = lock(&term.out);
                            g.push(&data);
                            let _ = term.tx.send(data);
                        }
                    }
                }
            })
        };

        // Waiter: the shell's exit ends the terminal (whatever it left on the tty goes too).
        let this = self.clone();
        let t2 = term.clone();
        tokio::spawn(async move {
            let code = match child.wait().await {
                Ok(st) => st.code().unwrap_or(-1),
                Err(_) => -1,
            };
            for p in tty_processes(&t2.tty).await {
                signal(p.pid, libc::SIGHUP);
            }
            // Let the reader drain what the shell printed last.
            let _ = tokio::time::timeout(Duration::from_millis(300), reader).await;
            let _ = exit_tx.send(Some(code));
            {
                let mut g = lock(&this.terminals);
                if g.get(&t2.task_id).is_some_and(|t| Arc::ptr_eq(t, &t2)) {
                    g.remove(&t2.task_id);
                }
            }
            tracing::info!(task = %t2.task_id, code, "terminal exited");
        });
        Ok((term, true))
    }

    /// What runs on the task's terminal besides the shell (empty without a terminal).
    pub(crate) async fn terminal_processes(&self, task_id: &TaskId) -> Vec<TerminalProcess> {
        match self.terminal(task_id) {
            Some(t) => t.processes().await,
            None => Vec::new(),
        }
    }

    /// `409 terminal_busy` when anything runs on the terminal of one of `tasks` (besides its
    /// shell), unless `kill` says to stop it.
    pub(crate) async fn check_terminals(&self, tasks: &[&Task], kill: bool) -> ApiResult<()> {
        if kill {
            return Ok(());
        }
        let mut busy = Vec::new();
        for t in tasks {
            let ps = self.terminal_processes(&t.id).await;
            if !ps.is_empty() {
                let cmds: Vec<&str> = ps.iter().map(|p| p.command.as_str()).collect();
                busy.push(format!("{:?}: {}", t.title, cmds.join(", ")));
            }
        }
        if busy.is_empty() {
            Ok(())
        } else {
            Err(ApiError::TerminalBusy(format!(
                "still running in the task's terminal: {}",
                busy.join("; ")
            )))
        }
    }

    /// Stop the task's terminal (the task is finishing; its worktree goes back to the pool).
    pub(crate) async fn close_terminal(&self, task_id: &TaskId) {
        let t = lock(&self.terminals).remove(task_id);
        if let Some(t) = t {
            tracing::info!(task = %task_id, "closing terminal");
            t.kill().await;
        }
    }

    /// Close the task's terminal if it was started with an SSH agent.
    pub(crate) async fn close_trusted_terminal(&self, task_id: &TaskId) {
        // Not while one is starting: it may have been judged before the task turned untrusted.
        let _starting = self.terminal_start.lock().await;
        if self.terminal(task_id).is_some_and(|t| !t.untrusted) {
            self.close_terminal(task_id).await;
        }
    }

    /// Terminals running now (diagnostics, tests).
    pub fn open_terminal_count(&self) -> usize {
        lock(&self.terminals).len()
    }

    /// Daemon shutdown: hang up every terminal.
    pub(crate) fn hang_up_terminals(&self) {
        for t in lock(&self.terminals).values() {
            signal(-t.pid, libc::SIGHUP);
            signal(t.pid, libc::SIGHUP);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ps_output() {
        let ps = parse_ps("  123 -zsh\n 4567 cargo test --workspace\n\nbad line\n");
        assert_eq!(
            ps,
            vec![
                TerminalProcess {
                    pid: 123,
                    command: "-zsh".into()
                },
                TerminalProcess {
                    pid: 4567,
                    command: "cargo test --workspace".into()
                },
            ]
        );
    }

    #[test]
    fn replay_keeps_the_tail_from_a_line_start() {
        let mut r = Replay::default();
        r.push(&vec![b'a'; REPLAY_BYTES - 10]);
        r.push(b"\nline two\n");
        r.push(b"tail");
        let s = r.snapshot();
        assert!(s.len() <= REPLAY_BYTES);
        assert_eq!(s, b"line two\ntail");
    }
}
