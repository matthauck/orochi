//! Optional GitHub webhook ingest (`[webhook]`): a separate listener whose only route is
//! `POST /webhook/github`. Deliveries must carry a valid `X-Hub-Signature-256`; a valid delivery
//! only triggers a targeted re-poll of the PR it mentions (coalesced per PR, see
//! [`crate::refresh`]), so there is a single normalization path (the poller). Polling stays the
//! baseline. A delivery received again (a redelivery, or a captured one sent once more) is only
//! worth marking its PRs to be refetched lazily.

use crate::state::AppState;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::Router;
use hmac::{Hmac, KeyInit, Mac};
use serde_json::Value;
use sha2::Sha256;
use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type HmacSha256 = Hmac<Sha256>;

#[derive(Clone)]
struct Hook {
    state: Arc<AppState>,
    secret: Arc<Vec<u8>>,
    seen: Arc<Mutex<Seen>>,
}

/// How long a delivery is remembered.
const REPEAT_WINDOW: Duration = Duration::from_secs(3600);
/// Most deliveries remembered (the oldest is forgotten first).
const REPEAT_MAX: usize = 4096;

/// The signatures (so the bodies) of the deliveries acted on recently.
#[derive(Default)]
struct Seen {
    order: VecDeque<(Instant, Vec<u8>)>,
    set: HashSet<Vec<u8>>,
}

impl Seen {
    /// Whether the delivery signed `sig` was already seen; remembers it if not.
    fn repeated(&mut self, sig: Vec<u8>, now: Instant) -> bool {
        while self.order.len() >= REPEAT_MAX
            || self
                .order
                .front()
                .is_some_and(|(at, _)| now.saturating_duration_since(*at) >= REPEAT_WINDOW)
        {
            let Some((_, old)) = self.order.pop_front() else {
                break;
            };
            self.set.remove(&old);
        }
        if !self.set.insert(sig.clone()) {
            return true;
        }
        self.order.push_back((now, sig));
        false
    }
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// The signature bytes of a `sha256=<hex>` header.
fn signature(header: &str) -> Option<Vec<u8>> {
    unhex(header.trim().strip_prefix("sha256=")?)
}

/// Check a `sha256=<hex>` header against the HMAC-SHA256 of `body` (constant-time compare).
pub fn verify_signature(secret: &[u8], body: &[u8], header: &str) -> bool {
    let Some(sig) = signature(header) else {
        return false;
    };
    let Ok(mut mac) = HmacSha256::new_from_slice(secret) else {
        return false;
    };
    mac.update(body);
    mac.verify_slice(&sig).is_ok()
}

/// What a delivery refers to: forge host, repo and the PR numbers to refresh, plus the GitHub
/// event name and action (what kind of change it was; empty when unknown).
#[derive(Debug, PartialEq)]
pub struct Target {
    pub host: Option<String>,
    pub owner: String,
    pub repo: String,
    pub numbers: Vec<u64>,
    pub event: String,
    pub action: String,
    /// The same delivery was received before.
    pub repeated: bool,
}

/// Events that can change what the poller normalizes.
pub fn handled_event(event: &str) -> bool {
    matches!(
        event,
        "pull_request"
            | "pull_request_review"
            | "pull_request_review_comment"
            | "issue_comment"
            | "check_suite"
            | "check_run"
    )
}

/// Extract the PR(s) a payload is about. `None` = nothing to refresh (e.g. a comment on a plain
/// issue, or a check run on a fork PR where GitHub lists no pull requests).
pub fn target_of(event: &str, p: &Value) -> Option<Target> {
    let repo = &p["repository"];
    let (owner, name) = match (
        repo["owner"]["login"].as_str(),
        repo["name"].as_str(),
        repo["full_name"].as_str(),
    ) {
        (Some(o), Some(n), _) => (o.to_string(), n.to_string()),
        (_, _, Some(f)) => {
            let (o, n) = f.split_once('/')?;
            (o.to_string(), n.to_string())
        }
        _ => return None,
    };
    let numbers: Vec<u64> = match event {
        "pull_request" | "pull_request_review" | "pull_request_review_comment" => p["pull_request"]
            ["number"]
            .as_u64()
            .or_else(|| p["number"].as_u64())
            .into_iter()
            .collect(),
        "issue_comment" => {
            if p["issue"]["pull_request"].is_null() {
                vec![]
            } else {
                p["issue"]["number"].as_u64().into_iter().collect()
            }
        }
        "check_suite" | "check_run" => {
            let key = if event == "check_suite" {
                "check_suite"
            } else {
                "check_run"
            };
            p[key]["pull_requests"]
                .as_array()
                .map(|a| a.iter().filter_map(|x| x["number"].as_u64()).collect())
                .unwrap_or_default()
        }
        _ => vec![],
    };
    if numbers.is_empty() {
        return None;
    }
    let host = repo["html_url"]
        .as_str()
        .and_then(|u| u.split("://").nth(1))
        .and_then(|r| r.split('/').next())
        .map(str::to_string);
    Some(Target {
        host,
        owner,
        repo: name,
        numbers,
        event: event.to_string(),
        action: p["action"].as_str().unwrap_or("").to_string(),
        repeated: false,
    })
}

impl AppState {
    /// Which configured forge a delivery belongs to.
    fn webhook_forge(&self, host: Option<&str>) -> Option<String> {
        if let Some(f) = &self.config().webhook.forge {
            return self.forge_runtime(f).map(|r| r.cfg.id.clone());
        }
        let rts = self.forge_runtimes();
        if let Some(h) = host {
            if let Some(r) = rts.iter().find(|r| r.cfg.host.eq_ignore_ascii_case(h)) {
                return Some(r.cfg.id.clone());
            }
        }
        match rts.as_slice() {
            [only] => Some(only.cfg.id.clone()),
            _ => None,
        }
    }

    /// Queue a targeted re-poll per PR (coalesced: see [`crate::refresh`]).
    pub(crate) fn queue_webhook_refresh(self: &Arc<Self>, t: Target) -> usize {
        let Some(forge) = self.webhook_forge(t.host.as_deref()) else {
            tracing::warn!(repo = %format!("{}/{}", t.owner, t.repo), "webhook: no matching forge");
            return 0;
        };
        self.queue_forge_refresh(&forge, t)
    }
}

async fn github(
    State(h): State<Hook>,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, &'static str) {
    let sig = headers
        .get("x-hub-signature-256")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !verify_signature(&h.secret, &body, sig) {
        return (StatusCode::UNAUTHORIZED, "invalid signature");
    }
    let event = headers
        .get("x-github-event")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if event == "ping" {
        return (StatusCode::OK, "pong");
    }
    if !handled_event(event) {
        return (StatusCode::ACCEPTED, "ignored");
    }
    let Ok(payload) = serde_json::from_slice::<Value>(&body) else {
        return (StatusCode::BAD_REQUEST, "bad json");
    };
    match target_of(event, &payload) {
        Some(mut t) => {
            // Keyed by the signature's bytes, not the header: hex has more than one spelling.
            t.repeated = signature(sig)
                .is_some_and(|s| crate::state::lock(&h.seen).repeated(s, Instant::now()));
            h.state.queue_webhook_refresh(t);
            (StatusCode::ACCEPTED, "queued")
        }
        None => (StatusCode::ACCEPTED, "ignored"),
    }
}

/// The webhook router: `POST /webhook/github` and nothing else.
pub fn webhook_router(state: Arc<AppState>, secret: &str) -> Router {
    let hook = Hook {
        state,
        secret: Arc::new(secret.as_bytes().to_vec()),
        seen: Arc::default(),
    };
    Router::new()
        .route("/webhook/github", post(github))
        // The listener may face the internet and the body is read before the signature can be
        // checked: keep it small (only the PR it names is used) and the request short.
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .layer(axum::middleware::from_fn(time_limit))
        .with_state(hook)
}

/// Largest delivery accepted. GitHub's `pull_request` and review payloads are tens of KB.
const MAX_BODY: usize = 2 * 1024 * 1024;

/// How long one delivery (body included) may take before it is dropped with `408`.
const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

async fn time_limit(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    match tokio::time::timeout(REQUEST_TIMEOUT, next.run(req)).await {
        Ok(r) => r,
        Err(_) => (StatusCode::REQUEST_TIMEOUT, "request took too long").into_response(),
    }
}

/// Serve the webhook router until the state's shutdown flag flips.
pub async fn serve_webhook(
    state: Arc<AppState>,
    listener: tokio::net::TcpListener,
    secret: String,
) -> std::io::Result<()> {
    let mut stop = state.shutdown.subscribe();
    axum::serve(listener, webhook_router(state, &secret).into_make_service())
        .with_graceful_shutdown(async move {
            let _ = stop.wait_for(|v| *v).await;
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sign(secret: &str, body: &[u8]) -> String {
        let mut m = HmacSha256::new_from_slice(secret.as_bytes()).unwrap();
        m.update(body);
        let hex: String = m
            .finalize()
            .into_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        format!("sha256={hex}")
    }

    #[test]
    fn repeats_are_recognised_for_a_while() {
        let mut seen = Seen::default();
        let t0 = Instant::now();
        assert!(!seen.repeated(vec![1], t0));
        assert!(seen.repeated(vec![1], t0));
        assert!(!seen.repeated(vec![2], t0));
        assert!(!seen.repeated(vec![1], t0 + REPEAT_WINDOW));
        for i in 0..REPEAT_MAX as u32 {
            assert!(!seen.repeated(i.to_be_bytes().to_vec(), t0 + REPEAT_WINDOW));
        }
        assert_eq!(seen.order.len(), REPEAT_MAX);
        assert_eq!(seen.set.len(), REPEAT_MAX);
    }

    #[test]
    fn signature_checks() {
        let body = br#"{"a":1}"#;
        let good = sign("s3cret", body);
        assert!(verify_signature(b"s3cret", body, &good));
        assert!(!verify_signature(b"other", body, &good));
        assert!(!verify_signature(b"s3cret", b"{}", &good));
        assert!(!verify_signature(b"s3cret", body, ""));
        assert!(!verify_signature(b"s3cret", body, "sha256="));
        assert!(!verify_signature(b"s3cret", body, "sha256=zz"));
        assert!(!verify_signature(b"s3cret", body, &good["sha256=".len()..]));
        assert!(!verify_signature(b"s3cret", body, "sha1=abcd"));
    }

    fn repo() -> Value {
        json!({"name": "widgets", "full_name": "acme/widgets", "owner": {"login": "acme"},
               "html_url": "https://github.com/acme/widgets"})
    }

    #[test]
    fn payload_targets() {
        let t = |ev: &str, p: Value| target_of(ev, &p).map(|t| t.numbers);
        let r = repo();
        assert_eq!(
            t(
                "pull_request",
                json!({"action": "opened", "number": 5, "pull_request": {"number": 5}, "repository": r})
            ),
            Some(vec![5])
        );
        assert_eq!(
            t(
                "pull_request_review",
                json!({"pull_request": {"number": 6}, "repository": r})
            ),
            Some(vec![6])
        );
        assert_eq!(
            t(
                "pull_request_review_comment",
                json!({"pull_request": {"number": 7}, "repository": r})
            ),
            Some(vec![7])
        );
        assert_eq!(
            t(
                "issue_comment",
                json!({"issue": {"number": 8, "pull_request": {"url": "x"}}, "repository": r})
            ),
            Some(vec![8])
        );
        assert_eq!(
            t(
                "issue_comment",
                json!({"issue": {"number": 9}, "repository": r})
            ),
            None
        );
        assert_eq!(
            t(
                "check_suite",
                json!({"check_suite": {"pull_requests": [{"number": 1}, {"number": 2}]}, "repository": r})
            ),
            Some(vec![1, 2])
        );
        assert_eq!(
            t(
                "check_run",
                json!({"check_run": {"pull_requests": [{"number": 3}]}, "repository": r})
            ),
            Some(vec![3])
        );
        assert_eq!(
            t(
                "check_run",
                json!({"check_run": {"pull_requests": []}, "repository": r})
            ),
            None
        );
        let tg = target_of(
            "pull_request",
            &json!({"pull_request": {"number": 1}, "repository": r}),
        )
        .unwrap();
        assert_eq!(
            (tg.host.as_deref(), tg.owner.as_str(), tg.repo.as_str()),
            (Some("github.com"), "acme", "widgets")
        );
        assert!(!handled_event("push"));
    }
}
