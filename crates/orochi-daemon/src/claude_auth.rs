//! The daemon host's Claude Code login, readable and renewable from any client
//! (`/api/claude/auth`), so an expired login can be fixed without being at the machine.
//!
//! The daemon runs `claude auth login` itself with piped stdio. With no terminal, `claude`
//! prints a sign-in URL whose last page shows a code, and reads that code from stdin. The URL
//! is handed to the client, which opens it in any browser (a phone is fine) and posts the code
//! back; the daemon writes it to the waiting `claude`, which stores the new credentials.
//!
//! One flow at a time: starting another (or cancelling) kills the previous `claude`. Flows are
//! in memory only and give up after [`FLOW_TIMEOUT`].
//!
//! `claude auth status` keeps saying "logged in" for a subscription login that has reached its
//! time limit: the credentials are still stored, only using them fails. So an agent turn that
//! fails to authenticate marks the login as rejected ([`AppState::claude_auth_rejected`]),
//! which reports it as signed out, and starts a login flow by itself so clients have a sign-in
//! URL ready. A login whose `loginExpiresAt` has passed is only reported as `expired`: agents
//! keep working on its last access token until that is refused.

use crate::state::{lock, AppState};
use orochi_core::{ClaudeAuthStatus, ClaudeLoginFlow, ClaudeLoginState, Event};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::{oneshot, watch};

/// A login flow nobody finished is killed after this long.
pub const FLOW_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// How long `POST /login` waits for `claude` to print the URL.
const URL_WAIT: Duration = Duration::from_secs(30);
/// How long `POST /login/code` waits for `claude` to exchange the code.
const VERIFY_WAIT: Duration = Duration::from_secs(60);
/// `claude auth status` is cached this long (unless a refresh is asked for).
const STATUS_TTL: Duration = Duration::from_secs(60);
const STATUS_TIMEOUT: Duration = Duration::from_secs(20);
/// Agent auth failures within this long of an automatic login start no other one.
const AUTO_LOGIN_GAP: Duration = Duration::from_secs(120);
/// Output kept from `claude auth login` (it prints a few lines).
const OUTPUT_CAP: usize = 64 * 1024;
const MAX_CODE_LEN: usize = 1024;

#[derive(Default)]
pub(crate) struct ClaudeAuthState {
    /// The last `claude auth status`, without `login`.
    cached: std::sync::Mutex<Option<(Instant, ClaudeAuthStatus)>>,
    flow: std::sync::Mutex<Option<FlowHandle>>,
    /// Set by an agent's auth failure; cleared by a sign-in.
    rejected: std::sync::Mutex<Option<Rejection>>,
    /// When a login flow was last started automatically.
    last_auto: std::sync::Mutex<Option<Instant>>,
}

struct Rejection {
    message: String,
    /// `login_expires_at` of the refused login (as last read). A different one later means
    /// the host was signed in again some other way (at the machine).
    expires_at: Option<String>,
}

struct FlowHandle {
    info: watch::Receiver<ClaudeLoginFlow>,
    code: Option<oneshot::Sender<String>>,
    /// Dropping it (cancel, replace) kills the flow's `claude`.
    _cancel: oneshot::Sender<()>,
}

#[derive(Debug, thiserror::Error)]
pub enum LoginError {
    #[error("no login in progress")]
    NoFlow,
    #[error("that login is no longer the current one; start a new one")]
    Stale,
    #[error("the login is not waiting for a code (it is {0})")]
    NotAwaitingCode(&'static str),
    #[error("{0}")]
    BadCode(&'static str),
    #[error("starting `{bin} auth login`: {err}")]
    Spawn { bin: String, err: std::io::Error },
}

fn state_name(s: ClaudeLoginState) -> &'static str {
    match s {
        ClaudeLoginState::Starting => "starting",
        ClaudeLoginState::AwaitingCode => "awaiting_code",
        ClaudeLoginState::Verifying => "verifying",
        ClaudeLoginState::Succeeded => "succeeded",
        ClaudeLoginState::Failed => "failed",
    }
}

/// The sign-in URL in `claude auth login` output (`If the browser didn't open, visit: <url>`).
pub fn find_login_url(out: &str) -> Option<String> {
    out.split_whitespace()
        .find(|w| w.starts_with("https://") && w.contains("oauth/authorize"))
        .map(str::to_string)
}

/// The line worth showing from `claude auth login` output when it ends: the last non-empty
/// one, without the prompt it was printed after.
pub fn last_message(out: &str) -> Option<String> {
    let line = out.lines().map(str::trim).rev().find(|l| !l.is_empty())?;
    let line = match line.rfind("prompted >") {
        Some(i) => line[i + "prompted >".len()..].trim(),
        None => line,
    };
    (!line.is_empty()).then(|| line.chars().take(500).collect())
}

/// Parse `claude auth status --json` (printed on stdout even when logged out, exit 1).
pub fn parse_status(out: &[u8]) -> Result<ClaudeAuthStatus, String> {
    let v: serde_json::Value = serde_json::from_slice(out.trim_ascii())
        .map_err(|e| format!("unexpected `claude auth status` output: {e}"))?;
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
    Ok(ClaudeAuthStatus {
        logged_in: v
            .get("loggedIn")
            .and_then(|x| x.as_bool())
            .ok_or("`claude auth status` printed no loggedIn")?,
        auth_method: s("authMethod"),
        email: s("email"),
        login_expires_at: s("loginExpiresAt"),
        ..Default::default()
    })
}

/// Apply what `claude auth status` does not say: a login past its `loginExpiresAt` is
/// `expired` (it may still work for a while), one an agent saw refused (`rejected`) is not
/// usable.
pub fn effective_status(
    mut s: ClaudeAuthStatus,
    rejected: Option<&str>,
    now: orochi_core::Timestamp,
) -> ClaudeAuthStatus {
    let past = s
        .login_expires_at
        .as_deref()
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .is_some_and(|t| t <= now);
    s.expired = s.logged_in && past;
    if let Some(m) = rejected {
        s.logged_in = false;
        s.rejected = Some(m.to_string());
    }
    s
}

/// A login code as pasted: trimmed, one token, printable ASCII, `<code>#<state>`. `claude`
/// answers a code without both halves with "Invalid code" and keeps waiting, which would leave
/// the flow stuck in `verifying`, so such a code is refused here. All digits is the code
/// the emailed sign-in link shows, before authorizing; it belongs in the browser.
fn clean_code(code: &str) -> Result<&str, LoginError> {
    let code = code.trim();
    if code.is_empty() {
        return Err(LoginError::BadCode("the code is empty"));
    }
    if code.len() > MAX_CODE_LEN {
        return Err(LoginError::BadCode("the code is too long"));
    }
    if !code.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(LoginError::BadCode(
            "the code must be a single line without spaces",
        ));
    }
    if code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(LoginError::BadCode(
            "that code only signs your browser in: enter it in the tab where you typed your \
             email, then authorize Claude Code there and paste the long code shown after that",
        ));
    }
    match code.split_once('#') {
        Some((a, b)) if !a.is_empty() && !b.is_empty() => Ok(code),
        _ => Err(LoginError::BadCode(
            "the code looks incomplete: copy all of the long code shown after you authorize \
             (it has a # in the middle)",
        )),
    }
}

impl AppState {
    /// A `claude` command with the environment agent sessions get.
    pub(crate) async fn claude_command(&self) -> Command {
        let mut cmd = Command::new(&self.config().claude_bin);
        let remove = match self.user_env.get().await {
            Some(base) => {
                cmd.env_clear();
                cmd.envs(base.iter().map(|(k, v)| (k, v)));
                orochi_harness::hostenv::host_vars_to_remove(base.iter().cloned())
            }
            None => orochi_harness::hostenv::current_host_vars_to_remove(),
        };
        for k in remove {
            cmd.env_remove(k);
        }
        if self.info.data_dir.is_dir() {
            cmd.current_dir(&self.info.data_dir);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .process_group(0);
        cmd
    }

    /// `GET /api/claude/auth`: the login status (cached for a minute unless `refresh`) and
    /// the current login flow.
    pub async fn claude_auth_status(&self, refresh: bool) -> ClaudeAuthStatus {
        let cached = lock(&self.claude_auth.cached)
            .as_ref()
            .filter(|(at, _)| !refresh && at.elapsed() < STATUS_TTL)
            .map(|(_, s)| s.clone());
        let status = match cached {
            Some(s) => s,
            None => {
                let s = self.read_claude_auth().await;
                *lock(&self.claude_auth.cached) = Some((Instant::now(), s.clone()));
                let mut rej = lock(&self.claude_auth.rejected);
                // Signed in again outside orochi: the refusal was about the old login.
                if s.error.is_none()
                    && rej
                        .as_ref()
                        .is_some_and(|r| r.expires_at != s.login_expires_at)
                {
                    *rej = None;
                }
                s
            }
        };
        let rejected = lock(&self.claude_auth.rejected)
            .as_ref()
            .map(|r| r.message.clone());
        let mut status = effective_status(status, rejected.as_deref(), orochi_core::now());
        status.login = self.current_login();
        status
    }

    /// An agent's turn failed to authenticate (`message`: claude's error). Report the login as
    /// signed out and start a login flow, unless one is running or was started just now (a
    /// refused login fails every task at once).
    pub async fn claude_auth_rejected(self: &Arc<Self>, message: &str) {
        // The expiry of the login that was refused, read fresh (a cached one may predate a
        // sign-in at the machine, which would then clear the rejection at once).
        lock(&self.claude_auth.cached).take();
        let current = self.read_claude_auth().await;
        *lock(&self.claude_auth.cached) = Some((Instant::now(), current.clone()));
        *lock(&self.claude_auth.rejected) = Some(Rejection {
            message: message.trim().chars().take(500).collect(),
            expires_at: current.login_expires_at.clone(),
        });
        tracing::warn!(message, "claude login refused");
        let busy = self.current_login().is_some_and(|f| !f.state.is_finished());
        let recent = lock(&self.claude_auth.last_auto)
            .replace(Instant::now())
            .is_some_and(|at| at.elapsed() < AUTO_LOGIN_GAP);
        if busy || recent {
            self.publish_claude_auth(false).await;
            return;
        }
        let console = current.auth_method.as_deref() == Some("console");
        tracing::info!(console, "starting a claude login after an auth failure");
        if let Err(e) = self.start_claude_login(console).await {
            tracing::warn!(error = %e, "automatic claude login failed to start");
            self.publish_claude_auth(false).await;
        }
    }

    async fn read_claude_auth(&self) -> ClaudeAuthStatus {
        let mut cmd = self.claude_command().await;
        cmd.args(["auth", "status", "--json"]);
        let res = tokio::time::timeout(STATUS_TIMEOUT, cmd.output()).await;
        let mut status = match res {
            Err(_) => Err("`claude auth status` timed out".to_string()),
            Ok(Err(e)) => Err(format!("running `claude auth status`: {e}")),
            Ok(Ok(out)) => parse_status(&out.stdout).map_err(|e| {
                let err = String::from_utf8_lossy(&out.stderr);
                match err.trim() {
                    "" => e,
                    msg => format!("{e} ({})", msg.chars().take(300).collect::<String>()),
                }
            }),
        }
        .unwrap_or_else(|error| ClaudeAuthStatus {
            error: Some(error),
            ..Default::default()
        });
        status.checked_at = Some(orochi_core::now());
        status
    }

    fn current_login(&self) -> Option<ClaudeLoginFlow> {
        lock(&self.claude_auth.flow)
            .as_ref()
            .map(|h| h.info.borrow().clone())
    }

    async fn publish_claude_auth(&self, refresh: bool) {
        let status = self.claude_auth_status(refresh).await;
        self.publish(Event::ClaudeAuth { status });
    }

    /// `POST /api/claude/auth/login`: start `claude auth login` (killing a flow already
    /// running) and wait until it prints the sign-in URL, fails, or [`URL_WAIT`] passes.
    pub async fn start_claude_login(
        self: &Arc<Self>,
        console: bool,
    ) -> Result<ClaudeAuthStatus, LoginError> {
        let mut cmd = self.claude_command().await;
        cmd.args(["auth", "login"]);
        if console {
            cmd.arg("--console");
        }
        // `claude auth login` always tries to open a browser on this host (`$BROWSER <url>`,
        // else `open` / `xdg-open`), even without a terminal. The user is elsewhere, so make
        // the opener `true`: nothing opens and the printed URL goes to the client instead.
        cmd.env("BROWSER", "true").stdin(Stdio::piped());
        let child = cmd.spawn().map_err(|err| LoginError::Spawn {
            bin: self.config().claude_bin.clone(),
            err,
        })?;
        let info = ClaudeLoginFlow {
            id: ulid::Ulid::generate().to_string(),
            state: ClaudeLoginState::Starting,
            url: None,
            message: None,
            console,
            started_at: orochi_core::now(),
        };
        let id = info.id.clone();
        let (info_tx, mut info_rx) = watch::channel(info);
        let (code_tx, code_rx) = oneshot::channel();
        let (cancel_tx, cancel_rx) = oneshot::channel();
        // Replacing the handle drops the old flow's cancel sender, which kills its `claude`.
        *lock(&self.claude_auth.flow) = Some(FlowHandle {
            info: info_rx.clone(),
            code: Some(code_tx),
            _cancel: cancel_tx,
        });
        tracing::info!(flow = %id, console, "claude login started");
        tokio::spawn(drive_login(
            Arc::downgrade(self),
            child,
            info_tx,
            code_rx,
            cancel_rx,
        ));
        self.publish_claude_auth(false).await;
        let _ = tokio::time::timeout(
            URL_WAIT,
            info_rx.wait_for(|f| f.state != ClaudeLoginState::Starting),
        )
        .await;
        Ok(self.claude_auth_status(false).await)
    }

    /// `POST /api/claude/auth/login/code`: hand the code to the waiting `claude` and wait for
    /// it to finish (or [`VERIFY_WAIT`]). `id`, when given, must be the current flow's.
    pub async fn submit_claude_login_code(
        &self,
        id: Option<&str>,
        code: &str,
    ) -> Result<ClaudeAuthStatus, LoginError> {
        let code = clean_code(code)?.to_string();
        let mut rx = {
            let mut g = lock(&self.claude_auth.flow);
            let h = g.as_mut().ok_or(LoginError::NoFlow)?;
            let cur = h.info.borrow().clone();
            if id.is_some_and(|id| id != cur.id) {
                return Err(LoginError::Stale);
            }
            if cur.state != ClaudeLoginState::AwaitingCode {
                return Err(LoginError::NotAwaitingCode(state_name(cur.state)));
            }
            let tx = h
                .code
                .take()
                .ok_or(LoginError::NotAwaitingCode("verifying"))?;
            if tx.send(code).is_err() {
                return Err(LoginError::NotAwaitingCode("finished"));
            }
            h.info.clone()
        };
        let _ = tokio::time::timeout(VERIFY_WAIT, rx.wait_for(|f| f.state.is_finished())).await;
        Ok(self.claude_auth_status(false).await)
    }

    /// `DELETE /api/claude/auth/login`: kill the flow (if any) and forget it.
    pub async fn cancel_claude_login(&self) -> ClaudeAuthStatus {
        let had = lock(&self.claude_auth.flow).take().is_some();
        if had {
            tracing::info!("claude login cancelled");
            self.publish_claude_auth(false).await;
        }
        self.claude_auth_status(false).await
    }
}

/// Own one `claude auth login` process: collect its output, find the URL, pass the code on,
/// and record how it ended.
async fn drive_login(
    state: std::sync::Weak<AppState>,
    mut child: Child,
    info: watch::Sender<ClaudeLoginFlow>,
    code_rx: oneshot::Receiver<String>,
    mut cancel_rx: oneshot::Receiver<()>,
) {
    let id = info.borrow().id.clone();
    let mut stdin = child.stdin.take();
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let mut out = String::new();
    let mut code_rx = Some(code_rx);
    let deadline = tokio::time::sleep(FLOW_TIMEOUT);
    tokio::pin!(deadline);
    let (mut b1, mut b2) = ([0u8; 4096], [0u8; 4096]);

    let notify = || {
        let (state, id) = (state.clone(), id.clone());
        async move {
            if let Some(st) = state.upgrade() {
                // A replaced or cancelled flow is not reported.
                if st.current_login().is_some_and(|f| f.id == id) {
                    st.publish_claude_auth(false).await;
                }
            }
        }
    };

    let ended: Result<std::process::ExitStatus, String> = loop {
        tokio::select! {
            n = read_some(&mut stdout, &mut b1) => {
                match n {
                    Some(n) => push_output(&mut out, &b1[..n]),
                    None => stdout = None,
                }
            }
            n = read_some(&mut stderr, &mut b2) => {
                match n {
                    Some(n) => push_output(&mut out, &b2[..n]),
                    None => stderr = None,
                }
            }
            code = recv_code(&mut code_rx) => {
                code_rx = None;
                let Ok(code) = code else { continue };
                let wrote = match stdin.as_mut() {
                    Some(w) => w.write_all(format!("{code}\n").as_bytes()).await.and(w.flush().await),
                    None => Err(std::io::Error::other("stdin closed")),
                };
                if let Err(e) = wrote {
                    break Err(format!("could not pass the code to claude: {e}"));
                }
                info.send_modify(|f| f.state = ClaudeLoginState::Verifying);
                notify().await;
                continue;
            }
            r = child.wait() => {
                // Drain what is left of the output before reporting.
                drain(&mut stdout, &mut out).await;
                drain(&mut stderr, &mut out).await;
                break r.map_err(|e| format!("waiting for claude: {e}"));
            }
            _ = &mut cancel_rx => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                tracing::info!(flow = %id, "claude login stopped");
                return;
            }
            _ = &mut deadline => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                break Err("the login timed out; start a new one".into());
            }
        }
        if info.borrow().state == ClaudeLoginState::Starting {
            if let Some(url) = find_login_url(&out) {
                info.send_modify(|f| {
                    f.state = ClaudeLoginState::AwaitingCode;
                    f.url = Some(url);
                });
                notify().await;
            }
        }
    };

    let (state_now, message) = match ended {
        Ok(st) if st.success() => (
            ClaudeLoginState::Succeeded,
            last_message(&out).or_else(|| Some("Login successful.".into())),
        ),
        Ok(st) => (
            ClaudeLoginState::Failed,
            last_message(&out).or_else(|| Some(format!("claude auth login exited with {st}"))),
        ),
        Err(e) => (ClaudeLoginState::Failed, Some(e)),
    };
    tracing::info!(flow = %id, state = state_name(state_now), ?message, "claude login ended");
    let st = state.upgrade();
    if let Some(st) = &st {
        if state_now == ClaudeLoginState::Succeeded {
            *lock(&st.claude_auth.rejected) = None;
        }
        // The stored login changed (or not): read it again before anyone waiting on the flow
        // sees it end, so their reply has the new status.
        st.claude_auth_status(true).await;
    }
    info.send_modify(|f| {
        f.state = state_now;
        f.message = message;
    });
    if let Some(st) = st {
        if st.current_login().is_some_and(|f| f.id == id) {
            st.publish_claude_auth(false).await;
        }
    }
}

async fn read_some<R: tokio::io::AsyncRead + Unpin>(
    r: &mut Option<R>,
    buf: &mut [u8],
) -> Option<usize> {
    match r {
        Some(r) => match r.read(buf).await {
            Ok(0) | Err(_) => None,
            Ok(n) => Some(n),
        },
        None => std::future::pending().await,
    }
}

async fn recv_code(
    rx: &mut Option<oneshot::Receiver<String>>,
) -> Result<String, oneshot::error::RecvError> {
    match rx {
        Some(rx) => rx.await,
        None => std::future::pending().await,
    }
}

async fn drain<R: tokio::io::AsyncRead + Unpin>(r: &mut Option<R>, out: &mut String) {
    let Some(r) = r.as_mut() else { return };
    let mut buf = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(2), r.read_to_end(&mut buf)).await;
    push_output(out, &buf);
}

fn push_output(out: &mut String, bytes: &[u8]) {
    if out.len() < OUTPUT_CAP {
        out.push_str(&String::from_utf8_lossy(bytes));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUT: &str = "Opening browser to sign in…\nIf the browser didn't open, visit: \
        https://claude.com/cai/oauth/authorize?code=true&client_id=x&state=y\n\
        Paste code here if prompted > ";

    #[test]
    fn finds_the_url_and_the_last_message() {
        assert_eq!(
            find_login_url(OUT).as_deref(),
            Some("https://claude.com/cai/oauth/authorize?code=true&client_id=x&state=y")
        );
        assert_eq!(find_login_url("Opening browser"), None);
        let failed = format!("{OUT}Login failed: That code wasn't accepted.\n");
        assert_eq!(
            last_message(&failed).as_deref(),
            Some("Login failed: That code wasn't accepted.")
        );
        assert_eq!(last_message(OUT), None);
        assert_eq!(last_message(""), None);
    }

    #[test]
    fn parses_status_json() {
        let s = parse_status(
            br#"{"loggedIn":true,"authMethod":"claude.ai","email":"a@b.c","loginExpiresAt":"2026-11-23T15:22:21.594Z"}"#,
        )
        .unwrap();
        assert!(s.logged_in);
        assert_eq!(s.auth_method.as_deref(), Some("claude.ai"));
        assert_eq!(s.email.as_deref(), Some("a@b.c"));
        let s =
            parse_status(b"{\"loggedIn\":false,\"authMethod\":\"none\",\"loginExpiresAt\":null}\n")
                .unwrap();
        assert!(!s.logged_in);
        assert_eq!(s.login_expires_at, None);
        assert!(parse_status(b"error: unknown command").is_err());
        assert!(parse_status(b"{}").is_err());
    }

    #[test]
    fn only_a_refused_login_counts_as_signed_out() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-23T12:00:00Z")
            .unwrap()
            .to_utc();
        let at = |t: &str| ClaudeAuthStatus {
            logged_in: true,
            auth_method: Some("claude.ai".into()),
            login_expires_at: Some(t.into()),
            ..Default::default()
        };
        let live = effective_status(at("2026-12-21T22:30:30.785Z"), None, now);
        assert!(live.logged_in);
        assert!(!live.expired);
        assert_eq!(live.rejected, None);
        let expired = effective_status(at("2026-11-23T11:59:59.000Z"), None, now);
        assert!(expired.logged_in && expired.expired);
        assert_eq!(expired.rejected, None);
        let both = effective_status(at("2026-11-23T11:59:59.000Z"), Some("Failed"), now);
        assert!(!both.logged_in && both.expired);
        let refused = effective_status(at("2026-12-21T22:30:30.785Z"), Some("Failed"), now);
        assert!(!refused.logged_in);
        assert_eq!(refused.rejected.as_deref(), Some("Failed"));
        // No or unparseable expiry: trust `loggedIn`.
        let mut none = at("x");
        assert!(effective_status(none.clone(), None, now).logged_in);
        none.login_expires_at = None;
        assert!(effective_status(none, None, now).logged_in);
    }

    #[test]
    fn codes_are_one_printable_token() {
        assert_eq!(clean_code("  abc#def\n").unwrap(), "abc#def");
        assert!(clean_code("").is_err());
        assert!(clean_code("abc").is_err());
        assert!(clean_code("abc#").is_err());
        assert!(clean_code("#abc").is_err());
        assert!(clean_code("a b").is_err());
        let email = clean_code(" 123456 ").unwrap_err().to_string();
        assert!(email.contains("signs your browser in"), "{email}");
        assert!(clean_code("a\nb").is_err());
        assert!(clean_code(&"x".repeat(MAX_CODE_LEN + 1)).is_err());
    }
}
