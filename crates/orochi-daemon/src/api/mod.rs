//! HTTP + WebSocket API (see docs/api.md).

mod bazel;
mod claude;
mod codex;
mod comments;
mod diff;
mod internal;
mod keys;
mod misc;
mod prs;
mod report;
mod repos;
mod rules;
mod sessions;
mod tasks;
mod terminal;
mod ws;

use crate::auth::require_token;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use axum::body::Bytes;
use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::middleware;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{any, get, patch, post, put};
use axum::{Json, Router};
use serde::de::DeserializeOwned;
use std::sync::Arc;
use tower::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};

/// Parse a JSON body leniently (empty body -> `T::default()`-style via `empty`), with our error shape.
pub(crate) fn parse_body<T: DeserializeOwned>(b: &Bytes) -> ApiResult<T> {
    serde_json::from_slice(b).map_err(|e| ApiError::BadRequest(format!("invalid JSON body: {e}")))
}

/// Like [`parse_body`] but an empty body is treated as `{}`.
/// Run `fut` as a task of its own and wait for it. Axum drops a handler's future when the
/// client disconnects; work that must not stop halfway (recording a message, then writing it
/// to the agent) goes through here so it finishes either way.
pub(crate) async fn detached<T: Send + 'static>(
    fut: impl std::future::Future<Output = ApiResult<T>> + Send + 'static,
) -> ApiResult<T> {
    tokio::spawn(fut)
        .await
        .map_err(|e| ApiError::Internal(format!("send task failed: {e}")))?
}

pub(crate) fn parse_body_or_empty<T: DeserializeOwned>(b: &Bytes) -> ApiResult<T> {
    if b.iter().all(u8::is_ascii_whitespace) || b.trim_ascii() == b"null" {
        return parse_body(&Bytes::from_static(b"{}"));
    }
    parse_body(b)
}

async fn health() -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "pid": std::process::id(),
    }))
}

/// `POST /api/shutdown`: graceful stop (what `orochi stop` calls). Replies first, then the daemon
/// shuts down exactly as on SIGTERM.
async fn shutdown(State(s): State<Arc<AppState>>) -> (StatusCode, Json<serde_json::Value>) {
    tracing::info!("shutdown requested through the API");
    s.stop_requested.notify_one();
    (
        StatusCode::ACCEPTED,
        Json(serde_json::json!({"ok": true, "pid": std::process::id()})),
    )
}

async fn api_not_found() -> ApiError {
    ApiError::NotFound("no such endpoint".into())
}

const NO_WEB: &str = "<!doctype html><meta charset=utf-8><title>orochi</title>\
<body style=\"font-family:system-ui;max-width:40rem;margin:4rem auto;padding:0 1rem\">\
<h1>orochi daemon is running</h1>\
<p>The web client has not been built. From the repo run <code>make web</code> (or just <code>make run</code>), \
or <code>cd web &amp;&amp; npm install &amp;&amp; npm run build</code>. After <code>make install</code> the assets live in \
<code>&lt;prefix&gt;/share/orochi/web</code> and are found automatically; otherwise set <code>web_dir</code> in the config \
(or <code>OROCHI_WEB_DIR</code>) to a built <code>dist</code> directory. <code>orochi doctor</code> shows what was searched.</p>\
<p>The API is available under <code>/api</code> (see docs/api.md).</p></body>";

/// A fingerprint of the served web build: size and mtime of `index.html` (it names the hashed
/// bundles, so it changes with every build).
pub(crate) fn web_build(state: &AppState) -> Option<String> {
    let dir = state.info.web_dir.as_ref()?;
    let m = std::fs::metadata(dir.join("index.html")).ok()?;
    let t = m
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis();
    Some(format!("{}-{t}", m.len()))
}

/// Hashed bundles never change; everything else must be revalidated so a reload picks up a
/// new build.
fn with_cache_headers(mut r: Response, immutable: bool) -> Response {
    let v = if immutable {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    r.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static(v),
    );
    r
}

/// `Content-Security-Policy` of the web client. The only inline script is the theme bootstrap in
/// `index.html`, allowed by hash (`{HASHES}`); styles need `'unsafe-inline'` for Svelte's style
/// attributes. The terminal (ghostty-web) compiles WebAssembly (`'wasm-unsafe-eval'`) that it
/// bundles as a `data:` URL and fetches (`connect-src data:`); without either it falls back to
/// `./ghostty-vt.wasm`, which the SPA answers with `index.html`.
const CSP: &str =
    "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'{HASHES}; style-src 'self' 'unsafe-inline'; \
img-src 'self' blob: data:; connect-src 'self' data: ws: wss:; font-src 'self'; manifest-src 'self'; \
worker-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; object-src 'none'";

/// `'sha256-...'` source expressions (each with a leading space) for every inline classic
/// `<script>` in `html`, so the policy follows whatever the build emitted.
fn inline_script_hashes(html: &str) -> String {
    use base64::Engine;
    use sha2::{Digest, Sha256};
    let lower = html.to_ascii_lowercase();
    let mut out = String::new();
    let mut at = 0;
    while let Some(i) = lower.get(at..).and_then(|r| r.find("<script")) {
        let open = at + i;
        let Some(gt) = lower.get(open..).and_then(|r| r.find('>')) else {
            break;
        };
        let tag_end = open + gt;
        let Some(close) = lower.get(tag_end..).and_then(|r| r.find("</script")) else {
            break;
        };
        let body_end = tag_end + close;
        let tag = lower.get(open..tag_end).unwrap_or("");
        if !tag.contains("src=") {
            if let Some(body) = html.get(tag_end + 1..body_end) {
                let h = Sha256::digest(body.as_bytes());
                out.push_str(&format!(
                    " 'sha256-{}'",
                    base64::engine::general_purpose::STANDARD.encode(h)
                ));
            }
        }
        at = body_end;
    }
    out
}

/// The CSP with the hashes of `index.html`'s inline scripts.
fn csp_for(dir: Option<&std::path::Path>) -> String {
    let hashes = dir
        .and_then(|d| std::fs::read_to_string(d.join("index.html")).ok())
        .map(|h| inline_script_hashes(&h))
        .unwrap_or_default();
    CSP.replace("{HASHES}", &hashes)
}

/// The security headers every page and asset of the web client carries.
fn with_security_headers(mut r: Response, csp: &str) -> Response {
    use axum::http::HeaderValue;
    let h = r.headers_mut();
    if let Ok(v) = HeaderValue::from_str(csp) {
        h.insert(header::CONTENT_SECURITY_POLICY, v);
    }
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    r
}

/// Serve the SPA build with `index.html` fallback; a hint page when it is missing. Every
/// response carries the security headers.
async fn static_files(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let dir = state
        .info
        .web_dir
        .clone()
        .filter(|d| d.join("index.html").is_file());
    // `index.html` is re-read per page so a rebuild is picked up; assets need no hashes.
    let csp = if req.uri().path().starts_with("/assets/") {
        csp_for(None)
    } else {
        csp_for(dir.as_deref())
    };
    with_security_headers(serve_static(dir, req).await, &csp)
}

async fn serve_static(dir: Option<std::path::PathBuf>, req: Request) -> Response {
    let Some(dir) = dir else {
        return (StatusCode::OK, Html(NO_WEB)).into_response();
    };
    // Missing hashed bundles must 404 (not return index.html as JS/CSS).
    if req.uri().path().starts_with("/assets/") {
        return match ServeDir::new(dir).oneshot(req).await {
            Ok(r) => {
                let r = r.into_response();
                let ok = r.status().is_success();
                with_cache_headers(r, ok)
            }
            Err(e) => match e {},
        };
    }
    let index = dir.join("index.html");
    let svc = ServeDir::new(dir).fallback(ServeFile::new(index));
    match svc.oneshot(req).await {
        Ok(r) => with_cache_headers(r.into_response(), false),
        Err(e) => match e {},
    }
}

pub fn router(state: Arc<AppState>) -> Router {
    let protected = Router::new()
        // repos
        .route("/api/repos", get(repos::list).post(repos::add))
        .route("/api/repos/{id}", axum::routing::delete(repos::remove))
        .route("/api/repos/discover", post(repos::discover))
        .route("/api/repos/{id}/move", post(repos::move_repo))
        .route("/api/repos/{id}/rename", post(repos::rename_repo))
        .route(
            "/api/repos/{id}/prune-branches",
            post(repos::prune_branches),
        )
        .route("/api/repos/{id}/slots", get(repos::slots))
        .route("/api/worktrees/prune", post(repos::prune_worktrees))
        .route("/api/repos/{id}/completions", get(repos::completions))
        .route("/api/repos/{id}/branches", get(repos::base_branches))
        .route(
            "/api/repos/{id}/agent-rules",
            get(repos::get_agent_rules).put(repos::put_agent_rules),
        )
        .route("/api/completions", get(repos::global_completions))
        // tasks
        .route("/api/tasks", get(tasks::list).post(tasks::create))
        .route("/api/options", get(tasks::options))
        .route("/api/tasks/archive_done", post(tasks::archive_done))
        .route(
            "/api/tasks/{id}",
            get(tasks::get)
                .patch(tasks::patch_settings)
                .delete(tasks::delete),
        )
        .route("/api/tasks/{id}/archive", post(tasks::archive))
        .route("/api/tasks/{id}/unarchive", post(tasks::unarchive))
        .route("/api/tasks/{id}/messages", post(tasks::message))
        .route(
            "/api/tasks/{id}/messages/{seq}",
            axum::routing::delete(tasks::withdraw_message),
        )
        .route(
            "/api/tasks/{id}/messages/{seq}/steer",
            post(tasks::steer_queued_message),
        )
        .route(
            "/api/attachments",
            post(tasks::upload_new_attachment).layer(axum::extract::DefaultBodyLimit::max(
                crate::attachments::MAX_ATTACHMENT_BYTES + 1024,
            )),
        )
        .route(
            "/api/tasks/{id}/attachments",
            post(tasks::upload_attachment).layer(axum::extract::DefaultBodyLimit::max(
                crate::attachments::MAX_ATTACHMENT_BYTES + 1024,
            )),
        )
        .route(
            "/api/tasks/{id}/attachments/{att}",
            get(tasks::get_attachment),
        )
        .route("/api/tasks/{id}/interrupt", post(tasks::interrupt))
        .route("/api/tasks/{id}/rewind", post(tasks::rewind))
        .route("/api/tasks/{id}/fork", post(tasks::fork))
        .route("/api/tasks/{id}/shell", post(tasks::shell_run))
        .route(
            "/api/tasks/{id}/shell/{run_id}/kill",
            post(tasks::shell_kill),
        )
        .route("/api/tasks/{id}/terminal", get(terminal::terminal))
        .route("/api/tasks/{id}/background", post(tasks::background))
        .route(
            "/api/tasks/{id}/activity/{subwork_id}/stop",
            post(tasks::stop_activity),
        )
        .route(
            "/api/tasks/{id}/activity/{subwork_id}/output",
            get(tasks::background_output),
        )
        .route("/api/tasks/{id}/completions", get(tasks::completions))
        .route("/api/tasks/{id}/attach", get(tasks::attach))
        .route("/api/tasks/{id}/done", post(tasks::done))
        .route("/api/tasks/{id}/seen", post(tasks::seen))
        .route(
            "/api/tasks/{id}/snooze",
            post(tasks::snooze).delete(tasks::unsnooze),
        )
        .route("/api/tasks/{id}/transcript", get(tasks::transcript))
        .route("/api/tasks/{id}/turns", get(tasks::turns))
        .route("/api/tasks/{id}/branches", get(tasks::branches))
        .route("/api/tasks/{id}/diff", get(diff::diff))
        .route("/api/tasks/{id}/file", get(diff::file))
        .route("/api/tasks/{id}/commits", get(diff::commits))
        .route(
            "/api/tasks/{id}/comments",
            get(comments::list).post(comments::create),
        )
        .route("/api/tasks/{id}/comments/send", post(comments::send))
        .route(
            "/api/tasks/{id}/comments/{cid}",
            axum::routing::patch(comments::patch).delete(comments::delete),
        )
        .route("/api/tasks/{id}/report", get(report::list))
        .route("/api/tasks/{id}/report/send", post(report::send))
        .route(
            "/api/tasks/{id}/report/{item}",
            axum::routing::patch(report::patch),
        )
        // permissions / inbox / usage
        .route("/api/permissions", get(misc::pending_permissions))
        .route("/api/permissions/{id}", post(misc::decide))
        .route("/api/inbox", get(misc::inbox))
        // M3: PRs, people, reports, forge
        .route("/api/prs", get(prs::list))
        .route("/api/prs/watch", post(prs::watch_link))
        .route("/api/prs/{forge}/{owner}/{repo}/{number}", get(prs::detail))
        .route(
            "/api/prs/{forge}/{owner}/{repo}/{number}/seen",
            post(prs::seen).delete(prs::unseen),
        )
        .route(
            "/api/prs/{forge}/{owner}/{repo}/{number}/diff",
            get(prs::diff),
        )
        .route(
            "/api/prs/{forge}/{owner}/{repo}/{number}/refresh",
            post(prs::refresh),
        )
        .route(
            "/api/prs/{forge}/{owner}/{repo}/{number}/snooze",
            post(prs::snooze).delete(prs::unsnooze),
        )
        .route(
            "/api/prs/{forge}/{owner}/{repo}/{number}/watch",
            post(prs::watch).delete(prs::unwatch),
        )
        .route(
            "/api/prs/{forge}/{owner}/{repo}/{number}/review-request/remove",
            post(prs::remove_review_request),
        )
        .route(
            "/api/prs/{forge}/{owner}/{repo}/{number}/task",
            post(prs::open_task),
        )
        .route("/api/teams", get(prs::teams))
        .route("/api/people", get(prs::people))
        .route("/api/people/{login}", put(prs::put_person))
        .route("/api/reports/ignoring", get(prs::ignoring))
        .route("/api/forge/status", get(prs::forge_status))
        .route("/api/forge/events", get(prs::forge_events))
        .route("/api/forge/poll", post(prs::forge_poll))
        // M4: rules
        .route("/api/rules", get(rules::rules_list))
        .route("/api/rules/status", get(rules::rules_status))
        .route("/api/rules/reload", post(rules::rules_reload))
        .route("/api/config/reload", post(rules::config_reload))
        .route(
            "/api/config/pr_commands",
            get(rules::pr_commands_get).put(rules::pr_commands_put),
        )
        .route("/api/rules/firings", get(rules::rules_firings))
        .route("/api/rules/{name}", patch(rules::rules_patch))
        .route("/api/subwork/running", get(misc::subwork_running))
        .route(
            "/api/drain",
            get(misc::drain_get)
                .post(misc::drain_start)
                .delete(misc::drain_stop),
        )
        .route("/api/shutdown", post(shutdown))
        .route("/api/usage", get(misc::usage))
        .route("/api/keys", get(keys::list))
        .route("/api/keys/unlock", post(keys::unlock))
        .route("/api/bazel-pool", get(bazel::status))
        .route("/api/builds", get(bazel::builds))
        .route("/api/bazel-pool/install", post(bazel::install))
        .route("/api/claude/auth", get(claude::status))
        .route(
            "/api/claude/auth/login",
            post(claude::login_start).delete(claude::login_cancel),
        )
        .route("/api/claude/auth/login/code", post(claude::login_code))
        .route("/api/codex/auth", get(codex::status))
        .route(
            "/api/codex/auth/login",
            post(codex::login_start).delete(codex::login_cancel),
        )
        .route("/api/events", get(ws::events))
        // client sessions
        .route(
            "/api/client-sessions",
            get(sessions::list)
                .post(sessions::mint)
                .delete(sessions::revoke_client),
        )
        .route(
            "/api/client-sessions/{id}",
            axum::routing::delete(sessions::revoke_id),
        )
        .route("/api/login-codes", post(sessions::mint_code))
        .route("/api/whoami", get(sessions::whoami))
        // internal
        .route("/internal/permissions", post(internal::permissions))
        .route("/internal/snapshot", post(internal::snapshot))
        .route("/internal/enter-worktree", post(internal::enter_worktree))
        .route("/internal/exit-worktree", post(internal::exit_worktree))
        .route(
            "/internal/worktree-tool/enter",
            post(internal::tool_enter_worktree),
        )
        .route(
            "/internal/worktree-tool/exit",
            post(internal::tool_exit_worktree),
        )
        .route("/internal/comment-reply", post(internal::comment_reply))
        .route("/internal/status", post(internal::status))
        .route("/internal/ci-status", post(internal::ci_status))
        .route("/internal/base-branch", post(internal::base_branch))
        .route("/internal/repo-rules", post(internal::repo_rules))
        .route("/internal/spawn-task", post(internal::spawn_task))
        .route("/internal/models", post(internal::models))
        .route("/internal/archive-task", post(internal::archive_task))
        .route("/internal/set-parent", post(internal::set_parent))
        .route("/internal/list-tasks", post(internal::list_tasks))
        .route("/internal/message-task", post(internal::message_task))
        .route("/internal/report", post(internal::report))
        .route("/internal/drain", get(internal::drain))
        .route("/api/{*rest}", any(api_not_found))
        // Inner of the two: runs after `require_token` has set the `Caller`.
        .layer(middleware::from_fn(sessions::mobile_guard))
        .layer(middleware::from_fn_with_state(state.clone(), require_token));
    Router::new()
        .route("/api/health", get(health))
        // Tokenless by design: the one-time code is the credential.
        .route("/api/login", post(sessions::login))
        .merge(protected)
        .fallback(static_files)
        .layer(
            tower_http::cors::CorsLayer::new()
                .allow_origin(tower_http::cors::AllowOrigin::predicate(|o, _| {
                    // Same-machine dev servers (vite) only.
                    o.to_str().is_ok_and(|s| {
                        s.starts_with("http://localhost:") || s.starts_with("http://127.0.0.1:")
                    })
                }))
                .allow_methods(tower_http::cors::Any)
                .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE]),
        )
        .with_state(state)
}

#[cfg(test)]
mod csp_tests {
    use super::*;

    #[test]
    fn hashes_inline_scripts_only() {
        let html = "<head><script>var a=1;</script><SCRIPT type=\"module\" src=\"/x.js\"></SCRIPT>\
<script> b </script></head>";
        let h = inline_script_hashes(html);
        assert_eq!(h.matches("'sha256-").count(), 2);
        assert!(h.starts_with(" 'sha256-"));
        assert_eq!(inline_script_hashes("<script src=\"a.js\"></script>"), "");
        assert_eq!(inline_script_hashes("no scripts"), "");
        assert_eq!(inline_script_hashes("<script>unterminated"), "");
    }

    #[test]
    fn policy_lists_the_hash() {
        let csp = CSP.replace("{HASHES}", " 'sha256-abc'");
        assert!(csp.contains("script-src 'self' 'wasm-unsafe-eval' 'sha256-abc';"));
        // The terminal's wasm: fetched from a data: URL, then compiled.
        assert!(csp.contains("connect-src 'self' data: "));
        assert!(csp.contains("frame-ancestors 'none'"));
    }
}
