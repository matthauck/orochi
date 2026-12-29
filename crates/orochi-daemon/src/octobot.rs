//! Octobot change hints (`[forge.octobot]`): a per-user accelerator on top of polling.
//!
//! octobot pushes thin `Change` hints; each one that names a PR triggers the same coalesced
//! targeted refresh as a webhook (`AppState::queue_forge_refresh`, see [`crate::refresh`]). The stream is not complete (team review requests, watched authors and repos octobot does not see are not
//! hinted), so polling stays the safety net: slow while the stream is connected, normal when it
//! is not, and one full poll on every (re)connect because changes may have been missed.

use crate::forge::ForgeRuntime;
use crate::state::AppState;
use crate::webhook::Target;
use futures::stream::BoxStream;
use futures::StreamExt;
use orochi_core::{now, KeyState, OctobotCause, OctobotState, OctobotStatus};
use orochi_octobot::{Change, DisconnectCause, Kind, LoadedKey, Settings, SignerSpec, Update};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

/// Sleep `d`; false if `stop` fired first.
async fn sleep_or_stop(d: Duration, stop: &watch::Receiver<bool>) -> bool {
    let mut stop = stop.clone();
    tokio::select! {
        _ = tokio::time::sleep(d) => true,
        _ = stop.wait_for(|v| *v) => false,
    }
}

/// Where octobot updates come from; tests inject a channel instead of a real stream.
pub type OctobotSource =
    Arc<dyn Fn(Settings) -> Result<BoxStream<'static, Update>, String> + Send + Sync>;

/// The real event stream (`orochi_octobot::subscribe`).
pub fn real_source() -> OctobotSource {
    Arc::new(|s| {
        orochi_octobot::subscribe(s)
            .map(|st| st.boxed())
            .map_err(|e| e.to_string())
    })
}

fn cause_of(c: DisconnectCause) -> OctobotCause {
    match c {
        DisconnectCause::Config => OctobotCause::Config,
        DisconnectCause::Unreachable => OctobotCause::Unreachable,
        DisconnectCause::Ended => OctobotCause::Ended,
    }
}

/// The PR (or issue) number, GitHub event name and action of a change worth refetching, if
/// any. octobot hints a push to a PR as `Push` with the PR's number, never as
/// `pull_request`/`synchronize`, so it is mapped to that; commit comments are not PR-visible.
fn refetchable(c: &Change) -> Option<(u64, &'static str, String)> {
    let (event, action) = match c.kind {
        Kind::PullRequest => ("pull_request", c.action.clone()),
        Kind::PullRequestReview => ("pull_request_review", c.action.clone()),
        Kind::PullRequestReviewComment => ("pull_request_review_comment", c.action.clone()),
        Kind::IssueComment => ("issue_comment", c.action.clone()),
        Kind::CheckRun => ("check_run", c.action.clone()),
        Kind::CheckSuite => ("check_suite", c.action.clone()),
        Kind::Push => ("pull_request", "synchronize".to_string()),
        Kind::CommitComment => return None,
    };
    c.number.map(|n| (n, event, action))
}

impl AppState {
    /// Run the octobot subscription of `rt` until shutdown.
    pub fn spawn_octobot(self: &Arc<Self>, rt: Arc<ForgeRuntime>, source: OctobotSource) {
        let state = self.clone();
        let stop = state.shutdown.subscribe();
        tokio::spawn(async move {
            let Some(ocfg) = rt.cfg.octobot.clone().filter(|o| o.enabled) else {
                return;
            };
            // A forge removed by a config reload stops its stream.
            let rt2 = rt.clone();
            let mut stop = stop.clone();
            let (tx, rx) = tokio::sync::watch::channel(false);
            tokio::spawn(async move {
                tokio::select! {
                    _ = rt2.retired() => {}
                    _ = stop.wait_for(|v| *v) => {}
                }
                let _ = tx.send(true);
            });
            let mut stop = rx;
            let username = match ocfg.username.clone().filter(|u| !u.trim().is_empty()) {
                Some(u) => u,
                None => {
                    let mut wait = Duration::from_secs(5);
                    loop {
                        match state.octobot_login(&rt).await {
                            Ok(me) => break me,
                            Err(e) => {
                                tracing::debug!(forge = %rt.cfg.id, error = %e,
                                    "octobot: waiting for the forge login");
                                state.set_octobot(&rt, |o| {
                                    o.last_error = Some(format!("waiting for forge login: {e}"));
                                });
                                if !sleep_or_stop(wait, &stop).await {
                                    return;
                                }
                                wait = (wait * 2).min(Duration::from_secs(300));
                            }
                        }
                    }
                }
            };
            let signer = match &ocfg.key_file {
                Some(f) => match state.octobot_key(&rt, f, &stop).await {
                    Some(k) => SignerSpec::Key(k),
                    None => return,
                },
                None => SignerSpec::Agent {
                    socket: ocfg
                        .ssh_auth_sock
                        .as_deref()
                        .map(orochi_octobot::expand_tilde),
                    key: ocfg.key.clone(),
                },
            };
            let settings = Settings {
                endpoint: ocfg.endpoint.clone(),
                username,
                signer,
            };
            let mut wait = Duration::from_secs(30);
            loop {
                match source(settings.clone()) {
                    Err(e) => {
                        state
                            .octobot_update(
                                &rt,
                                Update::Disconnected {
                                    cause: DisconnectCause::Config,
                                    error: e,
                                    retry_in: wait,
                                },
                            )
                            .await;
                        if !sleep_or_stop(wait, &stop).await {
                            return;
                        }
                        wait = (wait * 2).min(Duration::from_secs(300));
                    }
                    Ok(mut stream) => {
                        wait = Duration::from_secs(30);
                        loop {
                            let next = tokio::select! {
                                u = stream.next() => Some(u),
                                _ = stop.wait_for(|v| *v) => None,
                            };
                            match next {
                                None => return,
                                Some(Some(u)) => state.octobot_update(&rt, u).await,
                                Some(None) => break,
                            }
                        }
                        state
                            .octobot_update(
                                &rt,
                                Update::Disconnected {
                                    cause: DisconnectCause::Ended,
                                    error: "event stream closed".into(),
                                    retry_in: wait,
                                },
                            )
                            .await;
                        if !sleep_or_stop(wait, &stop).await {
                            return;
                        }
                    }
                }
            }
        });
    }

    /// Load `key_file` from the keyring, retrying while it is unusable and waiting (`locked`)
    /// while it is encrypted until a client unlocks it. `None` once `stop` fires.
    async fn octobot_key(
        self: &Arc<Self>,
        rt: &Arc<ForgeRuntime>,
        key_file: &str,
        stop: &watch::Receiver<bool>,
    ) -> Option<LoadedKey> {
        let user = format!("octobot:{}", rt.cfg.id);
        let mut wait = Duration::from_secs(30);
        loop {
            let st = self.load_key(key_file, &user).await;
            match st.state {
                KeyState::Unlocked => {
                    if let Some(k) = self.keys.key(key_file) {
                        return Some(LoadedKey::from_arc(k));
                    }
                }
                KeyState::Locked => {
                    self.set_octobot(rt, |o| {
                        if o.state != OctobotState::Locked {
                            o.since = Some(now());
                        }
                        o.state = OctobotState::Locked;
                        o.last_error = None;
                        o.last_cause = None;
                        o.retry_at = None;
                    });
                    let k = self.keys.wait_unlocked(key_file, stop).await?;
                    self.set_octobot(rt, |o| {
                        o.state = OctobotState::Connecting;
                        o.since = Some(now());
                    });
                    return Some(LoadedKey::from_arc(k));
                }
                KeyState::Unusable => {
                    self.octobot_update(
                        rt,
                        Update::Disconnected {
                            cause: DisconnectCause::Config,
                            error: st.error.unwrap_or_else(|| "key_file is unusable".into()),
                            retry_in: wait,
                        },
                    )
                    .await;
                    if !sleep_or_stop(wait, stop).await {
                        return None;
                    }
                    wait = (wait * 2).min(Duration::from_secs(300));
                }
            }
        }
    }

    /// My login on the forge, connecting if no poll has yet.
    async fn octobot_login(self: &Arc<Self>, rt: &Arc<ForgeRuntime>) -> Result<String, String> {
        if let Some(me) = rt.status().me {
            return Ok(me);
        }
        let mut conn = rt.conn.lock().await;
        self.ensure_conn(rt, &mut conn).await.map_err(|(m, _)| m)?;
        conn.as_ref()
            .map(|c| c.me.clone())
            .ok_or_else(|| "not connected".to_string())
    }

    fn set_octobot(&self, rt: &ForgeRuntime, f: impl FnOnce(&mut OctobotStatus)) {
        self.set_forge_status(rt, |s| {
            if let Some(o) = s.octobot.as_mut() {
                f(o);
            }
        });
    }

    /// Apply one update from the stream.
    pub(crate) async fn octobot_update(self: &Arc<Self>, rt: &Arc<ForgeRuntime>, u: Update) {
        match u {
            Update::Connected => {
                tracing::info!(forge = %rt.cfg.id, "octobot event stream connected");
                self.set_octobot(rt, |o| {
                    if o.state != OctobotState::Connected {
                        o.since = Some(now());
                    }
                    o.state = OctobotState::Connected;
                    o.last_error = None;
                    o.last_cause = None;
                    o.retry_at = None;
                });
                // Changes may have been missed: resync fully (refetching the PRs that matter
                // even where GitHub did not bump `updated_at`), then go to the slow cadence.
                rt.request_resync();
                orochi_forge::api_log::scope("octobot connected: resync poll", self.poll_forge(rt))
                    .await;
                rt.octobot_live.store(true, Ordering::SeqCst);
                rt.wake.notify_one();
            }
            Update::Disconnected {
                cause,
                error,
                retry_in,
            } => {
                let cause = cause_of(cause);
                let prev = rt
                    .status()
                    .octobot
                    .map(|o| (o.state, o.last_cause))
                    .unwrap_or((OctobotState::Connecting, None));
                let same = prev == (OctobotState::Disconnected, Some(cause));
                let retry_at = chrono::Duration::from_std(retry_in).ok().map(|d| now() + d);
                if cause == OctobotCause::Config {
                    // Needs the user's attention: say so once per transition, not per retry.
                    if !same {
                        tracing::warn!(forge = %rt.cfg.id, %error,
                            "octobot event stream needs fixing; polling at the normal interval");
                    }
                } else if prev.0 != OctobotState::Disconnected {
                    tracing::info!(forge = %rt.cfg.id, %error, retry_in = ?retry_in,
                        "octobot event stream disconnected");
                } else {
                    tracing::debug!(forge = %rt.cfg.id, %error, "octobot event stream still down");
                }
                self.set_octobot(rt, |o| {
                    if o.state != OctobotState::Disconnected {
                        o.since = Some(now());
                    }
                    o.state = OctobotState::Disconnected;
                    o.last_error = Some(error);
                    o.last_cause = Some(cause);
                    o.retry_at = retry_at;
                });
                // Back to the normal cadence; wake the loop only on the transition so a burst
                // of repeated Disconnected updates cannot cause repeated polls.
                if rt.octobot_live.swap(false, Ordering::SeqCst) {
                    rt.wake.notify_one();
                }
            }
            Update::Change(c) => {
                self.set_octobot(rt, |o| {
                    o.changes_received += 1;
                    o.last_change_at = Some(now());
                });
                let pr = match c.number {
                    Some(n) => format!("{}/{}#{n}", c.owner, c.repo),
                    None => format!("{}/{}", c.owner, c.repo),
                };
                let Some((number, event, action)) = refetchable(&c) else {
                    let why = match c.kind {
                        Kind::CommitComment => "not visible on a PR",
                        _ => "no PR number",
                    };
                    tracing::info!(forge = %rt.cfg.id, %pr, kind = ?c.kind, action = %c.action,
                        "octobot change ignored: {why}");
                    return;
                };
                tracing::info!(forge = %rt.cfg.id, %pr, kind = ?c.kind, action = %c.action,
                    "octobot change received");
                self.queue_forge_refresh(
                    &rt.cfg.id,
                    Target {
                        host: Some(rt.cfg.host.clone()),
                        owner: c.owner,
                        repo: c.repo,
                        numbers: vec![number],
                        event: event.to_string(),
                        action,
                        repeated: false,
                    },
                );
            }
        }
    }
}
