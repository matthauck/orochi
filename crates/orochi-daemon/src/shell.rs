//! `!` shell commands: the user runs a command in a task's worktree from the message box.
//!
//! The command runs as `$SHELL -c <command>` (fallback `/bin/sh`) with the daemon's environment
//! (the login shell's when resolved) plus the task env its agent session gets (`task_env`),
//! in a new session (no controlling terminal) with stdin on /dev/null, so anything that prompts
//! (sudo, git credentials) fails at once instead of hanging. stdout and stderr share one pipe,
//! so their output stays in order. The run is a `shell_run` transcript entry: live output goes
//! out as `shell_output` events (coalesced), the stored output is capped (head + tail), and the
//! agent never sees any of it. Runs do not touch the agent's session, turn or inbox state.

use crate::error::{ApiError, ApiResult};
use crate::state::{lock, AppState};
use orochi_core::shell::{ceil_boundary, OutputBuffer};
use orochi_core::{
    now, Event, ShellRun, ShellRunId, ShellStatus, Task, TaskId, TranscriptEntry, TranscriptKind,
};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::sync::watch;
use tokio::time::Instant;

/// Live output is sent at most this often.
const FLUSH_EVERY: Duration = Duration::from_millis(100);
/// At most this much output per `shell_output` event (a flood keeps only its latest part).
const MAX_CHUNK: usize = 64 * 1024;
/// SIGTERM, then SIGKILL after this long.
const KILL_GRACE: Duration = Duration::from_secs(2);
/// After the shell exits, processes it left behind may hold the output pipe open; they get
/// this long before they are killed.
const EOF_GRACE: Duration = Duration::from_millis(500);
const MAX_COMMAND_BYTES: usize = 64 * 1024;

/// A running command (in `AppState::shell_runs`).
pub(crate) struct ShellHandle {
    task_id: TaskId,
    /// Set to `true` to stop it.
    stop: watch::Sender<bool>,
    /// Process group (the shell's pid) once spawned, else 0.
    pgid: Arc<AtomicI32>,
    /// Closed when the run is finished and stored.
    done: watch::Receiver<()>,
    /// It was started without an SSH agent.
    untrusted: bool,
}

/// Send `sig` to the process group `pgid` (best effort).
fn signal_group(pgid: i32, sig: libc::c_int) {
    if pgid > 0 {
        // SAFETY: kill(2) has no memory-safety preconditions; a negative pid targets the
        // process group, which the child leads (it called setsid).
        unsafe {
            libc::kill(-pgid, sig);
        }
    }
}

fn spawn_shell(
    shell: &str,
    command: &str,
    cwd: &Path,
    base_env: Option<&[(String, String)]>,
    env: &[(String, String)],
    prefix: &[String],
) -> std::io::Result<(tokio::process::Child, tokio::net::unix::pipe::Receiver)> {
    let (tx, rx) = tokio::net::unix::pipe::pipe()?;
    let out = tx.into_blocking_fd()?;
    let err = out.try_clone()?;
    // Under `prefix` (its cgroup scope, [`crate::cgroups`]), which execs the shell in place.
    let mut cmd = orochi_harness::prefixed_command(prefix, Path::new(shell));
    if let Some(base) = base_env {
        cmd.env_clear().envs(base.iter().map(|(k, v)| (k, v)));
    }
    cmd.arg("-c")
        .arg(command)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("SUDO_ASKPASS")
        .kill_on_drop(true)
        .envs(env.iter().map(|(k, v)| (k, v)));
    // SAFETY: setsid(2) is async-signal-safe and touches no memory of the parent.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = cmd.spawn()?;
    // `cmd` holds our copies of the pipe's write end; drop them so EOF comes when the
    // command's processes are gone.
    drop(cmd);
    Ok((child, rx))
}

/// A running command's state in its driver task.
struct Live {
    task_id: TaskId,
    seq: u64,
    run: ShellRun,
    buf: OutputBuffer,
    /// Decoded output not sent yet, and the output offset it starts at.
    pending: String,
    pending_offset: u64,
    /// It runs without an SSH agent.
    untrusted: bool,
}

impl AppState {
    /// Directory a task's `!` commands run in: its worktree, or the shared main checkout its
    /// session works in. 409 while the task has neither.
    async fn shell_cwd(&self, task: &Task) -> ApiResult<PathBuf> {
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
        if self
            .store
            .latest_session_for_task(&task.id)
            .await?
            .is_some()
        {
            let repo = self.store.get_repo(&task.repo_id).await?;
            if repo.root_path.is_dir() {
                return Ok(repo.root_path);
            }
        }
        Err(ApiError::Conflict(
            "the task has no worktree yet, so there is nowhere to run the command".into(),
        ))
    }

    /// `POST /api/tasks/:id/shell`: start `command`; returns its transcript entry at once.
    pub async fn run_shell(
        self: &Arc<Self>,
        task_id: &TaskId,
        command: &str,
    ) -> ApiResult<TranscriptEntry> {
        if !self.config().shell.enabled {
            return Err(ApiError::Conflict(
                "shell commands are disabled ([shell] enabled = false)".into(),
            ));
        }
        let command = command.trim();
        if command.is_empty() {
            return Err(ApiError::BadRequest("command is empty".into()));
        }
        if command.len() > MAX_COMMAND_BYTES {
            return Err(ApiError::BadRequest(format!(
                "command is longer than {MAX_COMMAND_BYTES} bytes"
            )));
        }
        let task = self.task_not_done(task_id).await?;
        let cwd = self.shell_cwd(&task).await?;
        let untrusted = self.untrusted(&task).await.is_some();
        let cfg = self.config().shell.clone();
        let run = ShellRun {
            run_id: ShellRunId::new(),
            command: command.to_string(),
            cwd: cwd.display().to_string(),
            status: ShellStatus::Running,
            started_at: now(),
            finished_at: None,
            exit_code: None,
            signal: None,
            output: String::new(),
            output_bytes: 0,
            omitted_bytes: 0,
        };
        let entry = self.store.insert_shell_run(task_id, &run).await?;
        self.publish(Event::TranscriptAppended {
            entry: entry.clone(),
        });
        let (stop_tx, stop_rx) = watch::channel(false);
        let (done_tx, done_rx) = watch::channel(());
        let pgid = Arc::new(AtomicI32::new(0));
        lock(&self.shell_runs).insert(
            run.run_id.clone(),
            ShellHandle {
                task_id: task_id.clone(),
                stop: stop_tx,
                pgid: pgid.clone(),
                done: done_rx,
                untrusted,
            },
        );
        tracing::info!(task = %task_id, run = %run.run_id, cwd = %cwd.display(), "shell command started");
        let live = Live {
            task_id: task_id.clone(),
            seq: entry.seq,
            buf: OutputBuffer::new(cfg.max_output_bytes.max(1024) as usize),
            run,
            pending: String::new(),
            pending_offset: 0,
            untrusted,
        };
        let this = self.clone();
        let timeout = Duration::from_secs(cfg.timeout_secs.max(1));
        let repo = self.store.get_repo(&task.repo_id).await.ok();
        tokio::spawn(async move {
            let run_id = live.run.run_id.clone();
            this.drive_shell(live, cwd, timeout, stop_rx, pgid, repo)
                .await;
            lock(&this.shell_runs).remove(&run_id);
            drop(done_tx);
        });
        Ok(entry)
    }

    async fn drive_shell(
        self: &Arc<Self>,
        mut live: Live,
        cwd: PathBuf,
        timeout: Duration,
        mut stop_rx: watch::Receiver<bool>,
        pgid: Arc<AtomicI32>,
        repo: Option<orochi_core::Repo>,
    ) {
        let shell = self.user_env.shell();
        let base = self.user_env.get().await;
        // The same task env its agent session gets.
        let env = self
            .task_env(
                &live.task_id,
                repo.as_ref(),
                base.as_deref().map(|v| &v[..]),
                live.untrusted,
            )
            .await;
        let prefix = self.scope_prefix(crate::cgroups::ScopeKind::Shell, live.run.run_id.as_str());
        let spawned = spawn_shell(
            &shell,
            &live.run.command,
            &cwd,
            base.as_deref().map(|v| &v[..]),
            &env,
            &prefix,
        );
        let (mut child, mut rd) = match spawned {
            Ok(x) => x,
            Err(e) => {
                let msg = format!("orochi: could not start {shell}: {e}\n");
                live.buf.push_bytes(msg.as_bytes());
                live.run.exit_code = Some(127);
                self.finish_shell(live, ShellStatus::Exited).await;
                return;
            }
        };
        let pid = child.id().map_or(0, |p| p as i32);
        pgid.store(pid, Ordering::SeqCst);

        let far = Instant::now() + Duration::from_secs(365 * 24 * 3600);
        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);
        let mut tick = tokio::time::interval(FLUSH_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut chunk = vec![0u8; 16 * 1024];
        let mut eof = false;
        let mut exit: Option<std::process::ExitStatus> = None;
        let mut exited = false;
        let mut reason: Option<ShellStatus> = None;
        let mut stop_open = true;
        let mut escalate_at: Option<Instant> = None;
        let mut eof_by: Option<Instant> = None;
        while !(exited && eof) {
            tokio::select! {
                r = rd.read(&mut chunk), if !eof => match r {
                    Ok(0) | Err(_) => eof = true,
                    Ok(n) => {
                        if live.pending.is_empty() {
                            live.pending_offset = live.buf.total();
                        }
                        let s = live.buf.push_bytes(&chunk[..n]);
                        live.pending.push_str(&s);
                    }
                },
                st = child.wait(), if !exited => {
                    exited = true;
                    exit = st.ok();
                    eof_by = Some(Instant::now() + EOF_GRACE);
                }
                _ = tick.tick() => self.flush_shell(&mut live).await,
                _ = &mut deadline, if reason.is_none() && !exited => {
                    reason = Some(ShellStatus::TimedOut);
                    signal_group(pid, libc::SIGTERM);
                    escalate_at = Some(Instant::now() + KILL_GRACE);
                }
                r = stop_rx.changed(), if stop_open && reason.is_none() && !exited => {
                    if r.is_err() {
                        stop_open = false;
                    } else if *stop_rx.borrow() {
                        reason = Some(ShellStatus::Killed);
                        signal_group(pid, libc::SIGTERM);
                        escalate_at = Some(Instant::now() + KILL_GRACE);
                    }
                }
                _ = tokio::time::sleep_until(escalate_at.unwrap_or(far)), if escalate_at.is_some() => {
                    escalate_at = None;
                    signal_group(pid, libc::SIGKILL);
                }
                _ = tokio::time::sleep_until(eof_by.unwrap_or(far)), if eof_by.is_some() && !eof => {
                    // Background processes it started still hold the pipe: they go with it.
                    signal_group(pid, libc::SIGKILL);
                    eof = true;
                }
            }
        }
        if let Some(st) = exit {
            use std::os::unix::process::ExitStatusExt;
            live.run.exit_code = st.code();
            live.run.signal = st.signal();
        }
        self.finish_shell(live, reason.unwrap_or(ShellStatus::Exited))
            .await;
    }

    /// Store the output so far and send what clients have not seen.
    async fn flush_shell(&self, live: &mut Live) {
        if live.pending.is_empty() {
            return;
        }
        let run = &mut live.run;
        run.output = live.buf.render();
        run.output_bytes = live.buf.total();
        run.omitted_bytes = live.buf.omitted();
        if let Err(e) = self.store.update_shell_run(run).await {
            tracing::warn!(run = %run.run_id, error = %e, "storing shell output failed");
        }
        let pending = std::mem::take(&mut live.pending);
        let (offset, data) = if pending.len() > MAX_CHUNK {
            let start = ceil_boundary(&pending, pending.len() - MAX_CHUNK);
            (
                live.pending_offset + start as u64,
                pending[start..].to_string(),
            )
        } else {
            (live.pending_offset, pending)
        };
        self.publish(Event::ShellOutput {
            task_id: live.task_id.clone(),
            seq: live.seq,
            run_id: run.run_id.clone(),
            offset,
            data,
            output_bytes: run.output_bytes,
        });
    }

    async fn finish_shell(&self, mut live: Live, status: ShellStatus) {
        // Output not streamed yet is in the final entry.
        live.buf.finish();
        live.run.status = status;
        live.run.finished_at = Some(now());
        live.run.output = live.buf.render();
        live.run.output_bytes = live.buf.total();
        live.run.omitted_bytes = live.buf.omitted();
        if let Err(e) = self.store.update_shell_run(&live.run).await {
            tracing::warn!(run = %live.run.run_id, error = %e, "storing shell run failed");
        }
        tracing::info!(task = %live.task_id, run = %live.run.run_id, status = ?status,
            exit_code = ?live.run.exit_code, "shell command finished");
        let entry = match self
            .store
            .get_transcript_entry(&live.task_id, live.seq)
            .await
        {
            Ok(Some(e)) => e,
            _ => TranscriptEntry {
                seq: live.seq,
                task_id: live.task_id.clone(),
                session_id: None,
                ts: live.run.started_at,
                kind: TranscriptKind::ShellRun(live.run.clone()),
            },
        };
        self.publish(Event::TranscriptAppended { entry });
    }

    /// `POST /api/tasks/:id/shell/:run_id/kill`: stop a running command (SIGTERM to its process
    /// group, SIGKILL after a grace period) and return its entry once it ended. A finished
    /// run is returned as is.
    pub async fn kill_shell(
        &self,
        task_id: &TaskId,
        run_id: &ShellRunId,
    ) -> ApiResult<TranscriptEntry> {
        let done = {
            let g = lock(&self.shell_runs);
            g.get(run_id).filter(|h| &h.task_id == task_id).map(|h| {
                let _ = h.stop.send(true);
                h.done.clone()
            })
        };
        if let Some(mut done) = done {
            let wait = async { while done.changed().await.is_ok() {} };
            let _ = tokio::time::timeout(KILL_GRACE + Duration::from_secs(3), wait).await;
        }
        self.store
            .get_shell_run_entry(task_id, run_id)
            .await?
            .ok_or_else(|| ApiError::NotFound(format!("shell run {run_id} not found")))
    }

    /// Stop the task's running commands (the task is finishing; its worktree goes back to the
    /// pool).
    pub(crate) fn kill_task_shells(&self, task_id: &TaskId) {
        for h in lock(&self.shell_runs).values() {
            if &h.task_id == task_id {
                let _ = h.stop.send(true);
            }
        }
    }

    /// Stop the task's `!` commands that were started with an SSH agent.
    pub(crate) fn kill_trusted_shells(&self, task_id: &TaskId) {
        for h in lock(&self.shell_runs).values() {
            if &h.task_id == task_id && !h.untrusted {
                let _ = h.stop.send(true);
            }
        }
    }

    /// Daemon shutdown: SIGTERM every running command's process group right away (their rows
    /// stay `running` unless they finish in time; the next start marks them killed).
    pub(crate) fn kill_all_shells(&self) {
        for h in lock(&self.shell_runs).values() {
            let _ = h.stop.send(true);
            signal_group(h.pgid.load(Ordering::SeqCst), libc::SIGTERM);
        }
    }

    /// Startup: runs a previous daemon left `running` are dead; mark them killed.
    pub(crate) async fn finish_stale_shell_runs(&self) {
        match self.store.finish_stale_shell_runs().await {
            Ok(v) if !v.is_empty() => {
                tracing::info!(
                    n = v.len(),
                    "marked shell runs from before the restart killed"
                );
                for entry in v {
                    self.publish(Event::TranscriptAppended { entry });
                }
            }
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "could not finish stale shell runs"),
        }
    }
}
