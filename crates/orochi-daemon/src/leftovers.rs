//! Agent processes a previous daemon left running.
//!
//! A daemon that stops cleanly takes its agents along. One that is killed (a crash, or launchd's
//! SIGKILL when a stop takes too long) does not: a `claude` in the middle of a turn, or with
//! background jobs, works on without it. Its agent token died with the daemon, so its
//! `message_task` calls and hooks fail, and the session resumed for the same task then works in
//! the same worktree next to it. So each launch records its root pid in
//! `<data_dir>/run/<session>.pid`, and startup stops what is still there before it resumes any
//! session.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const EXT: &str = "pid";

/// How long a leftover has to exit after SIGTERM before SIGKILL.
const TERM_WAIT: Duration = Duration::from_secs(2);

/// A running agent's pid file; removed when dropped, unless a relaunch of the session wrote its
/// own pid there meanwhile.
pub(crate) struct PidFile {
    path: PathBuf,
    pid: u32,
}

impl PidFile {
    /// Best effort: without the file, only the cleanup after a killed daemon is lost.
    pub(crate) fn write(run_dir: &Path, session: &str, pid: u32) -> Option<Self> {
        let path = run_dir.join(format!("{session}.{EXT}"));
        match crate::auth::write_token(&path, &pid.to_string()) {
            Ok(()) => Some(Self { path, pid }),
            Err(e) => {
                tracing::warn!(%session, error = %e, "could not record the agent's pid");
                None
            }
        }
    }
}

impl Drop for PidFile {
    fn drop(&mut self) {
        if read_pid(&self.path) == Some(self.pid) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn read_pid(path: &Path) -> Option<u32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// Whether `pid` is (still) the root process of `session`: the pid may have been reused since
/// it was written down, so its environment must name the session and it must lead its own
/// process group, as every agent is launched.
fn is_agent_of(pid: u32, session: &str) -> bool {
    let Ok(raw) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: getpgid only reads the process table.
    if raw <= 1 || pid == std::process::id() || unsafe { libc::getpgid(raw) } != raw {
        return false;
    }
    crate::peer::process_env(pid)
        .and_then(|env| crate::peer::env_value(&env, crate::peer::SESSION_ENV))
        .is_some_and(|s| s == session)
}

fn signal_group(pid: u32, sig: libc::c_int) {
    if let Ok(raw) = libc::pid_t::try_from(pid) {
        // SAFETY: killpg only sends a signal; `is_agent_of` checked whose group it is.
        unsafe {
            libc::killpg(raw, sig);
        }
    }
}

/// Stop the agents recorded in `run_dir` that still run. Only for startup, before this daemon
/// launches any session. Returns the sessions whose agent was stopped.
pub(crate) async fn stop_all(run_dir: &Path) -> Vec<String> {
    let Ok(dir) = std::fs::read_dir(run_dir) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for path in dir.flatten().map(|e| e.path()) {
        if path.extension().and_then(|e| e.to_str()) != Some(EXT) {
            continue;
        }
        if let (Some(session), Some(pid)) = (
            path.file_stem().and_then(|s| s.to_str()).map(String::from),
            read_pid(&path),
        ) {
            if is_agent_of(pid, &session) {
                tracing::warn!(%session, pid, "stopping an agent the previous daemon left running");
                signal_group(pid, libc::SIGTERM);
                found.push((session, pid));
            }
        }
        let _ = std::fs::remove_file(&path);
    }
    let deadline = Instant::now() + TERM_WAIT;
    let running = |found: &[(String, u32)]| found.iter().any(|(s, p)| is_agent_of(*p, s));
    while running(&found) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    for (session, pid) in &found {
        if is_agent_of(*pid, session) {
            tracing::warn!(%session, pid, "it did not exit; killing it");
            signal_group(*pid, libc::SIGKILL);
        }
    }
    found.into_iter().map(|(s, _)| s).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Child, Command, Stdio};

    /// Not a test: the process the tests below start. (macOS hides the environment of its own
    /// binaries such as `/bin/sleep`, so it has to be ours.)
    #[test]
    #[ignore = "helper process of the other tests"]
    fn stand_in_agent() {
        if std::env::var_os("OROCHI_TEST_STAND_IN").is_some() {
            std::thread::sleep(Duration::from_secs(60));
        }
    }

    fn stand_in(session: &str) -> Child {
        Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "leftovers::tests::stand_in_agent"])
            .env(crate::peer::SESSION_ENV, session)
            .env("OROCHI_TEST_STAND_IN", "1")
            .stdout(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap()
    }

    #[tokio::test]
    async fn stops_a_recorded_agent_that_still_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let mut child = stand_in("S1");
        // The daemon was killed: nothing dropped the file.
        std::mem::forget(PidFile::write(tmp.path(), "S1", child.id()).unwrap());
        // Reaped here as launchd/init would; a zombie would still count as there.
        let waiter = std::thread::spawn(move || child.wait().unwrap());
        assert_eq!(stop_all(tmp.path()).await, ["S1"]);
        assert_eq!(waiter.join().unwrap().signal(), Some(libc::SIGTERM));
        assert!(!tmp.path().join("S1.pid").exists());
        assert!(stop_all(tmp.path()).await.is_empty());
    }

    #[tokio::test]
    async fn leaves_a_process_that_reused_the_pid() {
        let tmp = tempfile::tempdir().unwrap();
        let mut child = stand_in("OTHER");
        std::mem::forget(PidFile::write(tmp.path(), "S1", child.id()).unwrap());
        assert!(stop_all(tmp.path()).await.is_empty());
        assert!(child.try_wait().unwrap().is_none());
        assert!(!tmp.path().join("S1.pid").exists());
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn the_file_goes_with_the_session_but_not_with_its_relaunch() {
        let tmp = tempfile::tempdir().unwrap();
        let first = PidFile::write(tmp.path(), "S1", 111_111).unwrap();
        let second = PidFile::write(tmp.path(), "S1", 222_222).unwrap();
        drop(first);
        assert!(tmp.path().join("S1.pid").exists());
        drop(second);
        assert!(!tmp.path().join("S1.pid").exists());
    }
}
