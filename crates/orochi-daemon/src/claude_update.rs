//! Keep the `claude` CLI current (`claude_auto_update`, default on): run `claude update` when
//! the daemon starts and when its last session ends, so an update never swaps the binary under
//! a running agent. At most one run at a time and one per [`MIN_GAP`]; failures are logged.

use crate::state::{lock, AppState};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The shortest time between two update runs.
pub const MIN_GAP: Duration = Duration::from_secs(6 * 3600);
/// How long `claude update` may take (it downloads the new version).
const TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Default)]
pub(crate) struct UpdateState {
    /// Set by the real daemon ([`crate::run`]); tests leave it off.
    enabled: AtomicBool,
    running: AtomicBool,
    last: Mutex<Option<Instant>>,
}

/// Whether a run may start now, given the last one.
fn due(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|t| now.duration_since(t) >= MIN_GAP)
}

impl AppState {
    /// Allow [`Self::maybe_update_claude`] to run (only the real daemon does).
    pub(crate) fn enable_claude_updates(&self) {
        self.claude_update.enabled.store(true, Ordering::SeqCst);
    }

    /// Run `claude update` in the background if updates are on, no session is live, none ran
    /// in the last [`MIN_GAP`] and none is running. `why` is for the log.
    pub(crate) fn maybe_update_claude(self: &Arc<Self>, why: &'static str) {
        let u = &self.claude_update;
        if !u.enabled.load(Ordering::SeqCst)
            || !self.config().claude_auto_update
            || self.shutting_down.load(Ordering::SeqCst)
            || !lock(&self.sessions).is_empty()
        {
            return;
        }
        {
            let mut last = lock(&u.last);
            if !due(*last, Instant::now()) || u.running.swap(true, Ordering::SeqCst) {
                return;
            }
            *last = Some(Instant::now());
        }
        let state = self.clone();
        tokio::spawn(async move {
            state.run_claude_update(why).await;
            state.claude_update.running.store(false, Ordering::SeqCst);
        });
    }

    async fn run_claude_update(&self, why: &str) {
        let mut cmd = self.claude_command().await;
        cmd.arg("update");
        tracing::info!(why, "updating the claude CLI (`claude update`)");
        let out = match cmd.spawn() {
            Ok(child) => tokio::time::timeout(TIMEOUT, child.wait_with_output()).await,
            Err(e) => {
                tracing::warn!(error = %e, "claude update: could not start claude");
                return;
            }
        };
        match out {
            Ok(Ok(o)) => {
                let text = String::from_utf8_lossy(&o.stdout);
                let err = String::from_utf8_lossy(&o.stderr);
                let summary = text
                    .lines()
                    .chain(err.lines())
                    .map(str::trim)
                    .rfind(|l| !l.is_empty())
                    .unwrap_or("")
                    .to_string();
                if o.status.success() {
                    tracing::info!(result = %summary, "claude update finished");
                } else {
                    tracing::warn!(status = %o.status, result = %summary, "claude update failed");
                }
            }
            Ok(Err(e)) => tracing::warn!(error = %e, "claude update failed"),
            Err(_) => tracing::warn!("claude update timed out after {}s", TIMEOUT.as_secs()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_at_most_once_per_gap() {
        let now = Instant::now();
        assert!(due(None, now));
        assert!(!due(Some(now), now + Duration::from_secs(60)));
        assert!(due(Some(now), now + MIN_GAP));
    }
}
