//! HTTP + WebSocket API (see docs/api.md).

mod comments;
mod diff;
mod drafts;
mod internal;
mod misc;
mod prs;
mod repos;
mod tasks;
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
pub(crate) fn parse_body_or_empty<T: DeserializeOwned>(b: &Bytes) -> ApiResult<T> {
    if b.iter().all(u8::is_ascii_whitespace) || b.trim_ascii() == b"null" {
        return parse_body(&Bytes::from_static(b"{}"));
    }
    parse_body(b)
}

async fn health() -> Json<serde_json::Value> {
    Json(serde_json::json!({"ok": true, "version": env!("CARGO_PKG_VERSION")}))
}

/// `POST /api/shutdown`: graceful stop (what `orch stop` calls). Replies first, then the daemon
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

const NO_WEB: &str = "<!doctype html><meta charset=utf-8><title>orch</title>\
<body style=\"font-family:system-ui;max-width:40rem;margin:4rem auto;padding:0 1rem\">\
<h1>orch daemon is running</h1>\
<p>The web client has not been built. From the repo run <code>make web</code> (or just <code>make run</code>), \
or <code>cd web &amp;&amp; npm install &amp;&amp; npm run build</code>. After <code>make install</code> the assets live in \
<code>&lt;prefix&gt;/share/orch/web</code> and are found automatically; otherwise set <code>web_dir</code> in the config \
(or <code>ORCH_WEB_DIR</code>) to a built <code>dist</code> directory. <code>orch doctor</code> shows what was searched.</p>\
<p>The API is available under <code>/api</code> (see docs/api.md).</p></body>";

/// Serve the SPA build with `index.html` fallback; a hint page when it is missing.
async fn static_files(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let dir = state
        .info
        .web_dir
        .clone()
        .filter(|d| d.join("index.html").is_file());
    let Some(dir) = dir else {
        return (StatusCode::OK, Html(NO_WEB)).into_response();
    };
    // Missing hashed bundles must 404 (not return index.html as JS/CSS).
    if req.uri().path().starts_with("/assets/") {
        return match ServeDir::new(dir).oneshot(req).await {
            Ok(r) => r.into_response(),
            Err(e) => match e {},
        };
    }
    let index = dir.join("index.html");
    let svc = ServeDir::new(dir).fallback(ServeFile::new(index));
    match svc.oneshot(req).await {
        Ok(r) => r.into_response(),
        Err(e) => match e {},
    }
}

pub fn router(state: Arc<AppState>) -> Router {
    let protected = Router::new()
        // repos
        .route("/api/repos", get(repos::list).post(repos::add))
        .route("/api/repos/discover", post(repos::discover))
        .route("/api/repos/{id}/slots", get(repos::slots))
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
        .route("/api/tasks/{id}/interrupt", post(tasks::interrupt))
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
        .route("/api/tasks/{id}/diff", get(diff::diff))
        .route("/api/tasks/{id}/file", get(diff::file))
        .route(
            "/api/tasks/{id}/comments",
            get(comments::list).post(comments::create),
        )
        .route("/api/tasks/{id}/comments/send", post(comments::send))
        .route(
            "/api/tasks/{id}/comments/{cid}",
            axum::routing::patch(comments::patch).delete(comments::delete),
        )
        // permissions / inbox / usage
        .route("/api/permissions", get(misc::pending_permissions))
        .route("/api/permissions/{id}", post(misc::decide))
        .route("/api/inbox", get(misc::inbox))
        // M3: PRs, people, reports, forge
        .route("/api/prs", get(prs::list))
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
            "/api/prs/{forge}/{owner}/{repo}/{number}/task",
            post(prs::open_task),
        )
        .route("/api/people", get(prs::people))
        .route("/api/people/{login}", put(prs::put_person))
        .route("/api/reports/ignoring", get(prs::ignoring))
        .route("/api/forge/status", get(prs::forge_status))
        .route("/api/forge/poll", post(prs::forge_poll))
        // M4: drafts, rules
        .route("/api/drafts", get(drafts::list))
        .route("/api/drafts/{id}", get(drafts::get).patch(drafts::patch))
        .route("/api/drafts/{id}/approve", post(drafts::approve))
        .route("/api/drafts/{id}/discard", post(drafts::discard))
        .route("/api/tasks/{id}/drafts/push", post(drafts::task_push))
        .route("/api/tasks/{id}/drafts/open_pr", post(drafts::task_open_pr))
        .route("/api/rules", get(drafts::rules_list))
        .route("/api/rules/status", get(drafts::rules_status))
        .route("/api/rules/reload", post(drafts::rules_reload))
        .route("/api/rules/firings", get(drafts::rules_firings))
        .route("/api/rules/{name}", patch(drafts::rules_patch))
        .route("/api/shutdown", post(shutdown))
        .route("/api/usage", get(misc::usage))
        .route("/api/events", get(ws::events))
        // internal
        .route("/internal/permissions", post(internal::permissions))
        .route("/internal/snapshot", post(internal::snapshot))
        .route("/internal/enter-worktree", post(internal::enter_worktree))
        .route("/internal/exit-worktree", post(internal::exit_worktree))
        .route("/internal/drafts", post(drafts::internal_create))
        .route("/internal/comment-reply", post(internal::comment_reply))
        .route("/api/{*rest}", any(api_not_found))
        .layer(middleware::from_fn_with_state(state.clone(), require_token));
    Router::new()
        .route("/api/health", get(health))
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
