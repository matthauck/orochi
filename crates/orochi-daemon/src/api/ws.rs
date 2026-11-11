use crate::state::AppState;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::Response;
use orochi_core::Event;
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;

pub async fn events(State(s): State<Arc<AppState>>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |sock| stream(s, sock))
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

async fn stream(s: Arc<AppState>, mut sock: WebSocket) {
    // Subscribe before `hello` so nothing published after it is missed.
    let mut rx = s.bus.subscribe();
    let mut stop = s.shutdown.subscribe();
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
            msg = sock.recv() => match msg {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                Some(Ok(_)) => {}
            },
        }
    }
    let _ = sock.send(Message::Close(None)).await;
}
