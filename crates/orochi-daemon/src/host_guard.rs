//! `Host` allowlist for the TCP listener (a DNS-rebinding guard: a web page on another origin
//! that resolves its own name to 127.0.0.1 must not be able to talk to the API). Loopback names
//! on any port (SSH tunnels use other local ports), IP literals (a rebinding attack needs a
//! name), the bind host and `allowed_hosts` pass; anything else gets `421`. The Unix socket is not behind this.

use crate::state::AppState;
use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::sync::Arc;

/// The host part of a `Host` header value or an `allowed_hosts` entry: lowercase, port and
/// brackets dropped (`[::1]:80` -> `::1`, `Localhost:7878` -> `localhost`).
pub(crate) fn host_name(v: &str) -> String {
    let v = v.trim().to_ascii_lowercase();
    if let Some(rest) = v.strip_prefix('[') {
        return rest.split(']').next().unwrap_or("").to_string();
    }
    // A bare IPv6 literal has several colons and no port.
    if v.matches(':').count() > 1 {
        return v;
    }
    v.split(':').next().unwrap_or("").to_string()
}

fn is_loopback(h: &str) -> bool {
    matches!(h, "127.0.0.1" | "localhost" | "::1")
}

/// Whether `host` (a `Host` header value) may reach the TCP listener bound at `bind`.
pub(crate) fn host_allowed(host: &str, bind: &str, extra: &[String]) -> bool {
    let h = host_name(host);
    if h.is_empty() {
        return false;
    }
    // An IP literal cannot be a rebound name: the page that sent it was served from that IP.
    if is_loopback(&h) || h == host_name(bind) || h.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    extra.iter().any(|e| host_name(e) == h)
}

pub async fn require_host(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        // HTTP/2 carries it in the URI authority.
        .or_else(|| req.uri().authority().map(|a| a.as_str()))
        .unwrap_or("")
        .to_string();
    let cfg = state.config();
    if host_allowed(&host, &cfg.bind, &cfg.allowed_hosts) {
        return next.run(req).await;
    }
    tracing::warn!(host = %host, "refusing a request with an unexpected Host header (see allowed_hosts)");
    (
        StatusCode::MISDIRECTED_REQUEST,
        "unexpected Host header; add it to `allowed_hosts` in the orochi config",
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(host_name("Localhost:7878"), "localhost");
        assert_eq!(host_name("[::1]:80"), "::1");
        assert_eq!(host_name("[::1]"), "::1");
        assert_eq!(host_name("::1"), "::1");
        assert_eq!(host_name("127.0.0.1:1"), "127.0.0.1");
    }

    #[test]
    fn allowlist() {
        let b = "127.0.0.1:7878";
        let none: &[String] = &[];
        for h in [
            "127.0.0.1:7878",
            "127.0.0.1:40000",
            "localhost:1",
            "LOCALHOST",
            "[::1]:9",
            "[::1]",
        ] {
            assert!(host_allowed(h, b, none), "{h}");
        }
        for h in [
            "evil.example",
            "evil.example:7878",
            "",
            "localhost.evil.example",
        ] {
            assert!(!host_allowed(h, b, none), "{h}");
        }
        // The bind host and configured extras pass on any port.
        assert!(host_allowed("10.0.0.5:1", "10.0.0.5:7878", none));
        // IP literals pass: a rebinding attack needs a name.
        assert!(host_allowed("10.0.0.6", "10.0.0.5:7878", none));
        assert!(host_allowed("127.0.0.2:7878", b, none));
        assert!(host_allowed("[fd00::1]:7878", b, none));
        assert!(!host_allowed("orochi.lan", "10.0.0.5:7878", none));
        let extra = vec!["orochi.lan".to_string(), "Proxy.example:443".to_string()];
        assert!(host_allowed("orochi.lan:7878", "0.0.0.0:7878", &extra));
        assert!(host_allowed("proxy.example", "0.0.0.0:7878", &extra));
        assert!(!host_allowed("other.lan", "0.0.0.0:7878", &extra));
    }
}
