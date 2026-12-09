//! `GET /api/tasks/:id/terminal`: the task's terminal over a WebSocket (see `crate::terminal`).
//!
//! Server to client: a text `{"type":"ready",...}` first, then binary frames of terminal output
//! (the replay of recent output, then live output), and a text `{"type":"exit","code":N}` when
//! the shell ends. Client to server: binary (or text that is not a control message) is input;
//! text `{"type":"resize","cols":C,"rows":R}` sets the window size.

use crate::client_sessions::Caller;
use crate::state::AppState;
use crate::terminal::{Term, DEFAULT_COLS, DEFAULT_ROWS};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use axum::Extension;
use orochi_core::TaskId;
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Control {
    Resize { cols: u16, rows: u16 },
}

fn size(q: &HashMap<String, String>, k: &str, default: u16) -> u16 {
    q.get(k)
        .and_then(|v| v.parse::<u16>().ok())
        .filter(|v| (1..=1000).contains(v))
        .unwrap_or(default)
}

pub async fn terminal(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    ws: WebSocketUpgrade,
) -> Response {
    let id = TaskId(id);
    let (cols, rows) = (
        size(&q, "cols", DEFAULT_COLS),
        size(&q, "rows", DEFAULT_ROWS),
    );
    // Start (or find) it before upgrading, so a refusal is a plain HTTP error.
    let (term, fresh) = match s.open_terminal(&id, cols, rows).await {
        Ok(x) => x,
        Err(e) => return e.into_response(),
    };
    let session = caller.session_id().map(str::to_string);
    ws.on_upgrade(move |sock| stream(s, sock, session, term, fresh, cols, rows))
}

async fn send_json(sock: &mut WebSocket, v: serde_json::Value) -> bool {
    sock.send(Message::text(v.to_string())).await.is_ok()
}

async fn stream(
    s: Arc<AppState>,
    mut sock: WebSocket,
    session: Option<String>,
    term: Arc<Term>,
    fresh: bool,
    cols: u16,
    rows: u16,
) {
    let mut stop = s.shutdown.subscribe();
    let mut revoked_rx = session
        .as_ref()
        .map(|_| s.client_sessions.subscribe_revoked());
    if session
        .as_deref()
        .is_some_and(|id| !s.client_sessions.exists(id))
    {
        return;
    }
    let (replay, mut rx) = term.attach();
    let mut exited = term.exited();
    let ready = json!({
        "type": "ready",
        "cwd": term.cwd.display().to_string(),
        "pid": term.pid,
        "new": fresh,
    });
    if !send_json(&mut sock, ready).await {
        return;
    }
    if !replay.is_empty() && sock.send(Message::binary(replay)).await.is_err() {
        return;
    }
    if fresh {
        term.resize(cols, rows);
    } else {
        // This client's size, and a redraw for whatever full-screen program runs.
        term.redraw(cols, rows);
    }
    let code = loop {
        tokio::select! {
            out = rx.recv() => match out {
                Ok(data) => {
                    if sock.send(Message::binary(data.to_vec())).await.is_err() {
                        return;
                    }
                }
                // Fell behind: close; the client reconnects and gets the replay.
                Err(RecvError::Lagged(_)) => break None,
                Err(RecvError::Closed) => {
                    let code = *term.exited().borrow();
                    break Some(code.unwrap_or(-1));
                }
            },
            code = async { exited.wait_for(Option::is_some).await.map(|c| *c).ok().flatten() } => {
                let code = code.unwrap_or(-1);
                // What the shell printed last.
                while let Ok(data) = rx.try_recv() {
                    let _ = sock.send(Message::binary(data.to_vec())).await;
                }
                break Some(code);
            }
            _ = async { let _ = stop.wait_for(|v| *v).await; } => break None,
            _ = super::ws::revoked(&s, &mut revoked_rx, &session) => break None,
            msg = sock.recv() => match msg {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return,
                Some(Ok(Message::Binary(b))) => {
                    if term.write(&b).await.is_err() {
                        break None;
                    }
                }
                Some(Ok(Message::Text(t))) => match serde_json::from_str::<Control>(&t) {
                    Ok(Control::Resize { cols, rows }) => term.resize(cols, rows),
                    Err(_) => {
                        if term.write(t.as_bytes()).await.is_err() {
                            break None;
                        }
                    }
                },
                Some(Ok(_)) => {}
            },
        }
    };
    if let Some(code) = code {
        let _ = send_json(&mut sock, json!({"type": "exit", "code": code})).await;
    }
    let _ = sock.send(Message::Close(None)).await;
}
