//! Client sessions (`/api/client-sessions`, `/api/whoami`) and the mobile-scope guard.

use super::parse_body_or_empty;
use crate::client_sessions::{valid_client_name, Caller, Scope};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use axum::body::Bytes;
use axum::extract::{Query, Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use axum::{Extension, Json};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

/// Why a mobile client may not make this request (`None`: allowed by the blanket rules).
///
/// IMPORTANT: this is a deny list. Any new route that runs code on the host, decides a
/// permission, changes repos/config/daemon state or hands out credentials must be added here
/// (the handler-level checks cover the rest: permission modes, prompts on bypass tasks, and
/// `POST /api/permissions/:id`, which a mobile client may use only to answer or skip an
/// `AskUserQuestion`; see `misc::decide`).
///
/// `POST /api/claude/auth/login` and `/code` are denied: they can sign the host's `claude` in
/// to a different account (`POST /api/codex/auth/login` likewise). Cancelling a login in
/// progress stays allowed.
fn mobile_denied(method: &Method, path: &str) -> Option<&'static str> {
    let segs: Vec<&str> = path.trim_matches('/').split('/').collect();
    let write = !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
    match segs.as_slice() {
        ["internal", ..] => Some("internal endpoint"),
        ["api", "client-sessions", ..] => Some("client sessions"),
        ["api", "login-codes", ..] => Some("login codes"),
        ["api", "tasks", _, "shell"] if write => Some("shell"),
        ["api", "tasks", _, "shell", _, "kill"] if write => Some("shell"),
        ["api", "tasks", _, "attach"] => Some("terminal attach"),
        ["api", "tasks", _, "terminal", ..] => Some("terminal"),
        ["api", "repos", ..] if write => Some("repository administration"),
        ["api", "worktrees", ..] if write => Some("repository administration"),
        ["api", "rules", ..] if write => Some("rule administration"),
        ["api", "config", ..] if write => Some("config changes"),
        ["api", "claude", "auth", "login"] | ["api", "claude", "auth", "login", "code"]
            if write && *method == Method::POST =>
        {
            Some("signing the host's claude in to an account")
        }
        ["api", "codex", "auth", "login"] if write && *method == Method::POST => {
            Some("signing the host's codex in to an account")
        }
        ["api", "bazel-pool", ..] if write => Some("installing software on the host"),
        ["api", "shutdown"] => Some("daemon control"),
        ["api", "drain"] if write => Some("daemon control"),
        // A passphrase-guessing oracle for what may be the user's main ssh key; while it is
        // locked the forge just polls.
        ["api", "keys", "unlock"] => Some("unlocking an ssh key"),
        _ => None,
    }
}

/// Layered after `require_token`: applies the mobile deny list.
pub async fn mobile_guard(req: Request, next: Next) -> Result<Response, ApiError> {
    if let Some(c) = req.extensions().get::<Caller>() {
        if c.is_mobile() {
            if let Some(what) = mobile_denied(req.method(), req.uri().path()) {
                return Err(ApiError::mobile_denied(what));
            }
        }
    }
    Ok(next.run(req).await)
}

/// A mobile client may only name `auto` as a task's permission mode; `None` becomes `auto`.
/// Other callers get the request unchanged.
pub(crate) fn mobile_mode(caller: &Caller, requested: Option<String>) -> ApiResult<Option<String>> {
    if !caller.is_mobile() {
        return Ok(requested);
    }
    match requested {
        None => Ok(Some("auto".into())),
        Some(m) => match orochi_core::settings::normalize_permission_mode(&m) {
            Ok(n) if n == "auto" => Ok(Some(n)),
            Ok(_) => Err(ApiError::mobile_denied("a permission mode other than auto")),
            Err(e) => Err(ApiError::BadRequest(e)),
        },
    }
}

/// Claude TUI built-ins that change permissions, tools or config, or open an editor/shell. A
/// `claude-tmux` task types messages into the TUI, where these would run as commands (and `!`
/// as a bash-mode command with no permission check). Deny list; headless sessions ignore them.
const MOBILE_DENIED_SLASH: &[&str] = &[
    "add-dir",
    "agents",
    "allowed-tools",
    "config",
    "hooks",
    "ide",
    "install-github-app",
    "login",
    "logout",
    "mcp",
    "memory",
    "permissions",
    "plugin",
    "plugins",
    "sandbox",
    "settings",
    "statusline",
    "terminal-setup",
];

/// Why a mobile client may not send `text` as a prompt (`None`: fine). Applies to every harness,
/// since a task's harness can change between sessions.
pub(crate) fn mobile_text_denied(text: &str) -> Option<&'static str> {
    let t = text.trim_start();
    if t.starts_with('!') {
        return Some("a `!` shell command in a prompt");
    }
    let cmd = t.strip_prefix('/')?;
    let name = cmd.split(|c: char| c.is_whitespace()).next().unwrap_or("");
    MOBILE_DENIED_SLASH
        .contains(&name.to_ascii_lowercase().as_str())
        .then_some("that slash command")
}

/// [`mobile_text_denied`] as an API error, for mobile callers only.
pub(crate) fn check_mobile_text(caller: &Caller, text: &str) -> ApiResult<()> {
    match caller
        .is_mobile()
        .then(|| mobile_text_denied(text))
        .flatten()
    {
        Some(what) => Err(ApiError::mobile_denied(what)),
        None => Ok(()),
    }
}

/// A mobile client may only prompt a task whose effective permission mode is `auto` or `plan`
/// (so its agent runs under the auto-mode classifier or cannot act at all).
pub(crate) async fn check_mobile_prompt(
    s: &AppState,
    caller: &Caller,
    task: &orochi_core::TaskId,
) -> ApiResult<()> {
    if !caller.is_mobile() {
        return Ok(());
    }
    let t = s.store.get_task(task).await?;
    let e = s.config().effective_settings(
        t.kind,
        t.permission_mode.as_deref(),
        t.model.as_deref(),
        t.effort.as_deref(),
    );
    if !matches!(e.permission_mode.value.as_deref(), Some("auto" | "plan")) {
        return Err(ApiError::mobile_denied(
            "prompting a task whose permission mode is not auto or plan",
        ));
    }
    Ok(())
}

#[derive(Deserialize, Default)]
struct MintReq {
    client: Option<String>,
    #[serde(default)]
    scope: Scope,
}

/// `POST /api/client-sessions`: mint a session token (shown only in this response).
pub async fn mint(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    // Only the host's own user mints sessions (the CLI over the socket, and `orochi session new`
    // run over ssh): a session that minted others could outlive its own revocation through
    // them, or crowd a real client's sessions out of the per-client cap.
    if !matches!(caller.credential, crate::client_sessions::Credential::Local) {
        return Err(ApiError::Forbidden(
            "client sessions are minted on the daemon's host (orochi session new), not with a \
             session token"
                .into(),
        ));
    }
    let req: MintReq = parse_body_or_empty(&body)?;
    let client = req
        .client
        .ok_or_else(|| ApiError::BadRequest("`client` is required".into()))?;
    if !valid_client_name(&client) {
        return Err(ApiError::BadRequest(
            "invalid client name (allowed: A-Z a-z 0-9 . _ @ -, 1 to 64 characters)".into(),
        ));
    }
    let token = crate::auth::random_token();
    let info = s.client_sessions.mint(&token, &client, req.scope);
    s.audit(
        "client_session_minted",
        None,
        json!({"id": info.id, "client": info.client, "scope": info.scope}),
    )
    .await;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": info.id,
            "client": info.client,
            "scope": info.scope,
            "created_at": info.created_at,
            "token": token,
        })),
    ))
}

#[derive(Deserialize, Default)]
struct CodeReq {
    client: Option<String>,
}

/// `POST /api/login-codes`: a one-time code (valid 60 s) that `POST /api/login` turns into a
/// `full` session for `client`. Refused to `mobile` callers (see [`mobile_denied`]).
pub async fn mint_code(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    if caller.scope != Scope::Full {
        return Err(ApiError::mobile_denied("login codes"));
    }
    let req: CodeReq = parse_body_or_empty(&body)?;
    let client = req
        .client
        .ok_or_else(|| ApiError::BadRequest("`client` is required".into()))?;
    if !valid_client_name(&client) {
        return Err(ApiError::BadRequest(
            "invalid client name (allowed: A-Z a-z 0-9 . _ @ -, 1 to 64 characters)".into(),
        ));
    }
    let code = crate::auth::random_token();
    if !s
        .client_sessions
        .mint_code(&code, &client, Scope::Full, caller.session_id())
    {
        return Err(ApiError::Unauthorized("missing or invalid token".into()));
    }
    s.audit("login_code_minted", None, json!({"client": client}))
        .await;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "code": code,
            "client": client,
            "expires_in": crate::client_sessions::LOGIN_CODE_TTL.as_secs(),
        })),
    ))
}

#[derive(Deserialize)]
struct LoginReq {
    code: String,
}

/// `POST /api/login` (no token): redeem a login code for the session it was minted for. The
/// code is consumed whatever happens next.
pub async fn login(
    State(s): State<Arc<AppState>>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let req: LoginReq = super::parse_body(&body)?;
    let token = crate::auth::random_token();
    let Some(info) = s.client_sessions.redeem_code(req.code.trim(), &token) else {
        return Err(ApiError::Unauthorized(
            "invalid, used or expired login code".into(),
        ));
    };
    s.audit(
        "client_session_minted",
        None,
        json!({"id": info.id, "client": info.client, "scope": info.scope, "via": "login_code"}),
    )
    .await;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": info.id,
            "client": info.client,
            "scope": info.scope,
            "created_at": info.created_at,
            "token": token,
        })),
    ))
}

/// `GET /api/client-sessions`.
pub async fn list(
    State(s): State<Arc<AppState>>,
) -> Json<Vec<crate::client_sessions::SessionInfo>> {
    Json(s.client_sessions.list())
}

/// `DELETE /api/client-sessions/{id}`.
pub async fn revoke_id(
    State(s): State<Arc<AppState>>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> ApiResult<Json<Value>> {
    if !s.client_sessions.revoke_id(&id) {
        return Err(ApiError::NotFound("client session not found".into()));
    }
    s.audit("client_session_revoked", None, json!({"id": id}))
        .await;
    Ok(Json(json!({"revoked": 1})))
}

/// `DELETE /api/client-sessions?client=<name>`.
pub async fn revoke_client(
    State(s): State<Arc<AppState>>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    let client = q
        .get("client")
        .filter(|c| !c.is_empty())
        .ok_or_else(|| ApiError::BadRequest("`client` query parameter is required".into()))?;
    let n = s.client_sessions.revoke_client(client);
    s.audit(
        "client_session_revoked",
        None,
        json!({"client": client, "count": n}),
    )
    .await;
    Ok(Json(json!({"revoked": n})))
}

/// `GET /api/whoami`.
pub async fn whoami(Extension(c): Extension<Caller>) -> Json<Value> {
    Json(json!({
        "client": c.client,
        "scope": c.scope.as_str(),
        "credential": c.credential.as_str(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deny_list() {
        let d = |m: Method, p: &str| mobile_denied(&m, p).is_some();
        assert!(d(Method::POST, "/api/tasks/T1/shell"));
        assert!(d(Method::POST, "/api/tasks/T1/shell/R1/kill"));
        assert!(d(Method::GET, "/api/tasks/T1/attach"));
        assert!(d(Method::GET, "/api/tasks/T1/terminal"));
        // Decided in the handler: questions are fine, other permissions are not.
        assert!(!d(Method::POST, "/api/permissions/P1"));
        assert!(!d(Method::GET, "/api/permissions"));
        assert!(d(Method::DELETE, "/api/repos/R"));
        assert!(!d(Method::GET, "/api/repos"));
        assert!(d(Method::POST, "/api/worktrees/prune"));
        assert!(d(Method::PUT, "/api/config/pr_commands"));
        assert!(!d(Method::GET, "/api/config/pr_commands"));
        assert!(d(Method::GET, "/api/client-sessions"));
        assert!(d(Method::POST, "/api/login-codes"));
        assert!(d(Method::POST, "/api/shutdown"));
        assert!(d(Method::DELETE, "/api/drain"));
        assert!(!d(Method::GET, "/api/drain"));
        assert!(!d(Method::POST, "/api/tasks/T1/messages"));
        assert!(d(Method::POST, "/api/claude/auth/login"));
        assert!(d(Method::POST, "/api/claude/auth/login/code"));
        assert!(!d(Method::GET, "/api/claude/auth"));
        assert!(d(Method::POST, "/api/codex/auth/login"));
        assert!(!d(Method::DELETE, "/api/codex/auth/login"));
        assert!(d(Method::POST, "/api/bazel-pool/install"));
        assert!(!d(Method::GET, "/api/bazel-pool"));
        assert!(!d(Method::GET, "/api/codex/auth"));
        assert!(d(Method::POST, "/api/keys/unlock"));
        assert!(!d(Method::GET, "/api/keys"));
    }

    #[test]
    fn mobile_text() {
        assert!(mobile_text_denied("!rm -rf ~").is_some());
        assert!(mobile_text_denied("  \n!ls").is_some());
        assert!(mobile_text_denied("/permissions").is_some());
        assert!(mobile_text_denied("/Hooks add").is_some());
        assert!(mobile_text_denied("/memory").is_some());
        assert!(mobile_text_denied("/review-pr https://x/1").is_none());
        assert!(mobile_text_denied("/compact").is_none());
        assert!(mobile_text_denied("fix the bug! now").is_none());
        assert!(mobile_text_denied("").is_none());
    }
}
