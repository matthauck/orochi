//! `/api/claude/auth*` against a fake `claude` script (never the real one).

use orochi_core::Config;
use orochi_daemon::{AppState, DaemonInfo};
use orochi_harness::fake::FakeHarness;
use orochi_store::Store;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const TOKEN: &str = "testtoken";

/// Logged in once `loggedin` exists next to it; `auth login` accepts only `good#code`.
const FAKE_CLAUDE: &str = r#"#!/bin/sh
dir="$(dirname "$0")"
case "$1 $2" in
"auth status")
  if [ -f "$dir/loggedin" ]; then
    echo '{"loggedIn":true,"authMethod":"claude.ai","email":"t@example.com","loginExpiresAt":"2030-01-01T00:00:00Z"}'
    exit 0
  fi
  echo '{"loggedIn":false,"authMethod":"none","loginExpiresAt":null}'
  exit 1;;
"auth login")
  echo "$* BROWSER=$BROWSER" > "$dir/login-args"
  printf "Opening browser to sign in...\nIf the browser didn't open, visit: https://claude.example/oauth/authorize?state=s\nPaste code here if prompted > "
  read code
  if [ "$code" = "good#code" ]; then touch "$dir/loggedin"; echo "Login successful."; exit 0; fi
  echo "Login failed: That code wasn't accepted."
  exit 1;;
esac
exit 2
"#;

struct Env {
    _tmp: tempfile::TempDir,
    state: Arc<AppState>,
    bin: PathBuf,
    base: String,
    http: reqwest::Client,
}

async fn setup_with_bin(make_bin: bool) -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let bin_dir = tmp.path().join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let bin = bin_dir.join("claude");
    if make_bin {
        std::fs::write(&bin, FAKE_CLAUDE).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::create_dir_all(tmp.path().join("data")).unwrap();
    let config = Config {
        repos_root: tmp.path().join("src"),
        data_dir: Some(tmp.path().join("data")),
        claude_bin: bin.display().to_string(),
        ..Config::default()
    };
    let store = Store::open_in_memory().await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let info = DaemonInfo {
        data_dir: tmp.path().join("data"),
        socket_path: tmp.path().join("data/orochi.sock"),
        url: base.clone(),
        web_dir: None,
    };
    let state = AppState::with_session(
        config,
        store,
        Arc::new(FakeHarness::new()),
        TOKEN.to_string(),
        info,
    );
    tokio::spawn(orochi_daemon::serve_tcp(state.clone(), listener));
    Env {
        _tmp: tmp,
        state,
        bin,
        base,
        http: reqwest::Client::new(),
    }
}

impl Env {
    async fn req(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let mut rb = self
            .http
            .request(m, format!("{}{path}", self.base))
            .bearer_auth(TOKEN);
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        let r = rb.send().await.unwrap();
        let st = r.status().as_u16();
        let bytes = r.bytes().await.unwrap();
        (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    fn dir(&self) -> &Path {
        self.bin.parent().unwrap()
    }
}

#[tokio::test]
async fn login_with_a_bad_then_a_good_code() {
    let e = setup_with_bin(true).await;
    let (st, v) = e.req("GET", "/api/claude/auth", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["logged_in"], false, "{v}");
    assert_eq!(v["auth_method"], "none");
    assert!(v["error"].is_null(), "{v}");
    assert!(v["login"].is_null());

    // No flow yet.
    let (st, _) = e
        .req(
            "POST",
            "/api/claude/auth/login/code",
            Some(json!({"code": "a#b"})),
        )
        .await;
    assert_eq!(st, 404);

    let (st, v) = e.req("POST", "/api/claude/auth/login", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["login"]["state"], "awaiting_code", "{v}");
    assert_eq!(
        v["login"]["url"],
        "https://claude.example/oauth/authorize?state=s"
    );
    assert_eq!(v["login"]["console"], false);
    let id = v["login"]["id"].as_str().unwrap().to_string();

    let (st, v) = e
        .req(
            "POST",
            "/api/claude/auth/login/code",
            Some(json!({"code": "a b"})),
        )
        .await;
    assert_eq!(st, 400, "{v}");
    let (st, v) = e
        .req(
            "POST",
            "/api/claude/auth/login/code",
            Some(json!({"code": "bad#code", "id": id})),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["login"]["state"], "failed", "{v}");
    assert_eq!(
        v["login"]["message"],
        "Login failed: That code wasn't accepted."
    );
    assert_eq!(v["logged_in"], false);
    // A finished flow takes no more codes.
    let (st, _) = e
        .req(
            "POST",
            "/api/claude/auth/login/code",
            Some(json!({"code": "good#code"})),
        )
        .await;
    assert_eq!(st, 409);

    let (st, v) = e
        .req(
            "POST",
            "/api/claude/auth/login",
            Some(json!({"console": true})),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["login"]["state"], "awaiting_code", "{v}");
    assert_eq!(v["login"]["console"], true);
    let args = std::fs::read_to_string(e.dir().join("login-args")).unwrap();
    // `BROWSER=true`: `claude` must not open a browser on the daemon host.
    assert_eq!(args.trim(), "auth login --console BROWSER=true");
    // The old flow's id is stale now.
    let (st, _) = e
        .req(
            "POST",
            "/api/claude/auth/login/code",
            Some(json!({"code": "good#code", "id": id})),
        )
        .await;
    assert_eq!(st, 409);

    let (st, v) = e
        .req(
            "POST",
            "/api/claude/auth/login/code",
            Some(json!({"code": " good#code\n"})),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["login"]["state"], "succeeded", "{v}");
    assert_eq!(v["login"]["message"], "Login successful.");
    // The status was read again after the login.
    assert_eq!(v["logged_in"], true, "{v}");
    assert_eq!(v["email"], "t@example.com");
    assert_eq!(v["login_expires_at"], "2030-01-01T00:00:00Z");

    let (st, v) = e.req("DELETE", "/api/claude/auth/login", None).await;
    assert_eq!(st, 200, "{v}");
    assert!(v["login"].is_null(), "{v}");
    assert_eq!(v["logged_in"], true);
}

/// A subscription login past its time limit still reads as logged in; an agent's auth failure
/// reports it signed out and starts a login flow by itself (once, however many tasks fail).
#[tokio::test]
async fn an_agent_auth_failure_starts_a_login() {
    let e = setup_with_bin(true).await;
    std::fs::write(e.dir().join("loggedin"), "").unwrap();
    let (_, v) = e.req("GET", "/api/claude/auth", None).await;
    assert_eq!(v["logged_in"], true, "{v}");
    assert!(v["rejected"].is_null(), "{v}");

    let msg = "Failed to authenticate: this login reached its time limit and cannot be renewed.";
    e.state.claude_auth_rejected(msg).await;
    let (_, v) = e.req("GET", "/api/claude/auth", None).await;
    assert_eq!(v["logged_in"], false, "{v}");
    assert_eq!(v["rejected"], msg);
    assert_eq!(v["login"]["state"], "awaiting_code", "{v}");
    assert_eq!(v["login"]["console"], false);
    let id = v["login"]["id"].clone();
    // A refresh still trusts the refusal over `claude auth status`.
    let (_, v) = e.req("GET", "/api/claude/auth?refresh=true", None).await;
    assert_eq!(v["logged_in"], false, "{v}");

    // Another task failing does not replace the waiting flow.
    e.state.claude_auth_rejected(msg).await;
    let (_, v) = e.req("GET", "/api/claude/auth", None).await;
    assert_eq!(v["login"]["id"], id, "{v}");

    let (st, v) = e
        .req(
            "POST",
            "/api/claude/auth/login/code",
            Some(json!({"code": "good#code"})),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["login"]["state"], "succeeded", "{v}");
    assert_eq!(v["logged_in"], true, "{v}");
    assert!(v["rejected"].is_null(), "{v}");
}

#[tokio::test]
async fn cancel_stops_a_waiting_login() {
    let e = setup_with_bin(true).await;
    let (_, v) = e.req("POST", "/api/claude/auth/login", None).await;
    assert_eq!(v["login"]["state"], "awaiting_code", "{v}");
    let (st, v) = e.req("DELETE", "/api/claude/auth/login", None).await;
    assert_eq!(st, 200);
    assert!(v["login"].is_null(), "{v}");
    let (st, _) = e
        .req(
            "POST",
            "/api/claude/auth/login/code",
            Some(json!({"code": "good#code"})),
        )
        .await;
    assert_eq!(st, 404);
    assert!(!e.dir().join("loggedin").exists());
}

#[tokio::test]
async fn a_missing_claude_is_reported() {
    let e = setup_with_bin(false).await;
    let (st, v) = e.req("GET", "/api/claude/auth", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["logged_in"], false);
    assert!(
        v["error"].as_str().unwrap().contains("claude auth status"),
        "{v}"
    );
    let (st, v) = e.req("POST", "/api/claude/auth/login", None).await;
    assert_eq!(st, 500, "{v}");
}
