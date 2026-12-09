use crate::client_sessions::Caller;
use crate::state::AppState;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::Response;
use axum::Extension;
use orochi_core::Event;
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;

pub async fn events(
    State(s): State<Arc<AppState>>,
    Extension(caller): Extension<Caller>,
    ws: WebSocketUpgrade,
) -> Response {
    let session = caller.session_id().map(str::to_string);
    ws.on_upgrade(move |sock| stream(s, sock, session))
}

/// Resolves when the session `id` is revoked (never, for no session).
pub(super) async fn revoked(
    s: &AppState,
    rx: &mut Option<tokio::sync::broadcast::Receiver<String>>,
    id: &Option<String>,
) {
    let (Some(rx), Some(id)) = (rx.as_mut(), id.as_ref()) else {
        return std::future::pending().await;
    };
    loop {
        match rx.recv().await {
            Ok(r) if r == *id => return,
            Ok(_) => {}
            // Missed some revocations: close if ours was among them.
            Err(RecvError::Lagged(_)) => {
                if !s.client_sessions.exists(id) {
                    return;
                }
            }
            Err(RecvError::Closed) => return std::future::pending().await,
        }
    }
}

async fn send(sock: &mut WebSocket, ev: &Event) -> bool {
    match serde_json::to_string(ev) {
        Ok(t) => sock.send(Message::text(t)).await.is_ok(),
        Err(e) => {
            tracing::warn!(error = %e, "serialize event failed");
            true
        }
    }
}

async fn stream(s: Arc<AppState>, mut sock: WebSocket, session: Option<String>) {
    // Subscribe before `hello` so nothing published after it is missed.
    let mut rx = s.bus.subscribe();
    let mut stop = s.shutdown.subscribe();
    let mut revoked_rx = session
        .as_ref()
        .map(|_| s.client_sessions.subscribe_revoked());
    // Revoked between authenticating and subscribing.
    if session
        .as_deref()
        .is_some_and(|id| !s.client_sessions.exists(id))
    {
        return;
    }
    let hello = Event::Hello {
        version: env!("CARGO_PKG_VERSION").to_string(),
        web_build: super::web_build(&s),
    };
    if !send(&mut sock, &hello).await {
        return;
    }
    loop {
        tokio::select! {
            ev = rx.recv() => match ev {
                Ok(ev) => {
                    if !send(&mut sock, &ev).await { break; }
                }
                // Slow consumer: drop it; the client refetches on reconnect.
                Err(RecvError::Lagged(_)) | Err(RecvError::Closed) => break,
            },
            _ = async { let _ = stop.wait_for(|v| *v).await; } => break,
            _ = revoked(&s, &mut revoked_rx, &session) => break,
            msg = sock.recv() => match msg {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                Some(Ok(_)) => {}
            },
        }
    }
    let _ = sock.send(Message::Close(None)).await;
}
