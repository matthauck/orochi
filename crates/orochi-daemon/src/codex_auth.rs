//! The daemon host's Codex (ChatGPT) login, readable and renewable from any client
//! (`/api/codex/auth`), the counterpart of [`crate::claude_auth`].
//!
//! Status is `account/read` of a throwaway `codex app-server`. A sign-in is
//! `account/login/start` on one that stays alive until Codex reports
//! `account/login/completed` (the user signs in at the URL it returned), or the flow is
//! cancelled, replaced or gives up after [`FLOW_TIMEOUT`]. One flow at a time, in memory only.

use crate::state::{lock, AppState};
use orochi_core::{CodexAuthStatus, CodexLoginFlow, CodexLoginState, Event};
use orochi_harness::codex::auth::{self, LoginMethod};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, watch};

/// A sign-in nobody finished is dropped after this long.
pub const FLOW_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const START_WAIT: Duration = Duration::from_secs(30);
const STATUS_TTL: Duration = Duration::from_secs(60);
const STATUS_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Default)]
pub(crate) struct CodexAuthState {
    cached: std::sync::Mutex<Option<(Instant, CodexAuthStatus)>>,
    flow: std::sync::Mutex<Option<FlowHandle>>,
}

struct FlowHandle {
    info: watch::Receiver<CodexLoginFlow>,
    /// Dropping it (cancel, replace) ends the flow's app-server.
    _cancel: oneshot::Sender<()>,
}

#[derive(Debug, thiserror::Error)]
pub enum CodexLoginError {
    #[error("codex is not available on this host")]
    Unavailable,
    #[error("starting the sign-in: {0}")]
    Start(String),
}

impl AppState {
    fn codex_bin(&self) -> Option<std::path::PathBuf> {
        orochi_harness::codex::resolve_codex_bin(&self.config().codex_bin)
    }

    /// `GET /api/codex/auth`: the account (cached for a minute unless `refresh`) and the
    /// current sign-in flow.
    pub async fn codex_auth_status(&self, refresh: bool) -> CodexAuthStatus {
        let cached = lock(&self.codex_auth.cached)
            .as_ref()
            .filter(|(at, _)| !refresh && at.elapsed() < STATUS_TTL)
            .map(|(_, s)| s.clone());
        let mut status = match cached {
            Some(s) => s,
            None => {
                let s = self.read_codex_auth().await;
                *lock(&self.codex_auth.cached) = Some((Instant::now(), s.clone()));
                s
            }
        };
        status.login = self.current_codex_login();
        status
    }

    async fn read_codex_auth(&self) -> CodexAuthStatus {
        let mut s = CodexAuthStatus {
            checked_at: Some(orochi_core::now()),
            ..Default::default()
        };
        let Some(bin) = self.codex_bin() else {
            return s;
        };
        s.available = true;
        let base = self.user_env.get().await;
        match auth::read_account(
            &bin,
            &[],
            base.as_ref().map(|b| b.as_slice()),
            STATUS_TIMEOUT,
        )
        .await
        {
            Ok(a) => {
                s.logged_in = a.logged_in;
                s.auth_method = a.auth_method;
                s.email = a.email;
                s.plan = a.plan;
            }
            Err(e) => s.error = Some(e.to_string()),
        }
        s
    }

    fn current_codex_login(&self) -> Option<CodexLoginFlow> {
        lock(&self.codex_auth.flow)
            .as_ref()
            .map(|h| h.info.borrow().clone())
    }

    async fn publish_codex_auth(&self, refresh: bool) {
        let status = self.codex_auth_status(refresh).await;
        self.publish(Event::CodexAuth { status });
    }

    /// `POST /api/codex/auth/login`: start a ChatGPT sign-in (replacing a flow already running)
    /// and answer once Codex has the URL to open.
    pub async fn start_codex_login(
        self: &Arc<Self>,
        device_code: bool,
    ) -> Result<CodexAuthStatus, CodexLoginError> {
        let bin = self.codex_bin().ok_or(CodexLoginError::Unavailable)?;
        let method = if device_code {
            LoginMethod::DeviceCode
        } else {
            LoginMethod::Browser
        };
        let base = self.user_env.get().await;
        let (prompt, mut session) = auth::start_login(
            &bin,
            &[],
            base.as_ref().map(|b| b.as_slice()),
            method,
            START_WAIT,
        )
        .await
        .map_err(|e| CodexLoginError::Start(e.to_string()))?;
        let flow = CodexLoginFlow {
            id: ulid::Ulid::generate().to_string(),
            state: CodexLoginState::AwaitingSignIn,
            url: Some(prompt.url),
            user_code: prompt.user_code,
            message: None,
            method: if device_code {
                "device_code"
            } else {
                "browser"
            }
            .into(),
            started_at: orochi_core::now(),
        };
        let id = flow.id.clone();
        let (info_tx, info_rx) = watch::channel(flow);
        let (cancel_tx, mut cancel_rx) = oneshot::channel::<()>();
        // Replacing the handle drops the old flow's cancel sender, which ends its server.
        *lock(&self.codex_auth.flow) = Some(FlowHandle {
            info: info_rx,
            _cancel: cancel_tx,
        });
        tracing::info!(flow = %id, device_code, "codex login started");
        let state = Arc::downgrade(self);
        tokio::spawn(async move {
            let outcome = tokio::select! {
                r = session.wait_completed(FLOW_TIMEOUT) => Some(r),
                _ = &mut cancel_rx => None,
            };
            let Some(outcome) = outcome else {
                session.cancel().await;
                return;
            };
            info_tx.send_modify(|f| match &outcome {
                Ok(()) => {
                    f.state = CodexLoginState::Succeeded;
                    f.message = Some("Signed in.".into());
                }
                Err(e) => {
                    f.state = CodexLoginState::Failed;
                    f.message = Some(e.clone());
                }
            });
            if let Some(st) = state.upgrade() {
                // A replaced or cancelled flow is not reported.
                if st.current_codex_login().is_some_and(|f| f.id == id) {
                    st.publish_codex_auth(true).await;
                    if outcome.is_ok() {
                        // The models list needs the login: fetch it again.
                        crate::refresh_codex_models_now(&st).await;
                    }
                }
            }
        });
        self.publish_codex_auth(false).await;
        Ok(self.codex_auth_status(false).await)
    }

    /// `DELETE /api/codex/auth/login`: end the flow (if any) and forget it.
    pub async fn cancel_codex_login(&self) -> CodexAuthStatus {
        let had = lock(&self.codex_auth.flow).take().is_some();
        if had {
            tracing::info!("codex login cancelled");
            self.publish_codex_auth(false).await;
        }
        self.codex_auth_status(false).await
    }
}
