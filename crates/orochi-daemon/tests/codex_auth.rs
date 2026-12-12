//! `/api/codex/auth`: status and the sign-in flow against a fake `codex app-server` script
//! (no real codex, no real login, nothing outside the temp dir).

use orochi_core::Config;
use orochi_daemon::{AppState, DaemonInfo};
use orochi_harness::fake::FakeHarness;
use orochi_store::Store;
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;

const TOKEN: &str = "testtoken";

/// Answers `initialize`, `account/read` (signed in once the `signed_in` file exists),
/// `account/login/start` (signs in 300ms later and says so) and `account/login/cancel`.
const FAKE: &str = r#"#!/usr/bin/env python3
import json, os, sys, threading, time
here = os.path.dirname(os.path.abspath(__file__))
flag = os.path.join(here, "signed_in")
out = threading.Lock()
def send(m):
    with out:
        sys.stdout.write(json.dumps(m) + "\n"); sys.stdout.flush()
for line in sys.stdin:
    r = json.loads(line)
    m, i = r.get("method"), r.get("id")
    if i is None: continue
    if m == "initialize": send({"id": i, "result": {}})
    elif m == "account/read":
        acct = {"type": "chatgpt", "email": "me@example.com", "planType": "plus"} if os.path.exists(flag) else None
        send({"id": i, "result": {"account": acct, "requiresOpenaiAuth": True}})
    elif m == "account/login/start":
        if r["params"]["type"] == "chatgptDeviceCode":
            send({"id": i, "result": {"type": "chatgptDeviceCode", "loginId": "L1", "userCode": "ABCD-1234", "verificationUrl": "https://auth.example/device"}})
        else:
            send({"id": i, "result": {"type": "chatgpt", "loginId": "L1", "authUrl": "https://auth.example/browser"}})
        def done():
            time.sleep(0.3)
            if not os.path.exists(os.path.join(here, "hold")):
                open(flag, "w").close()
                send({"method": "account/login/completed", "params": {"loginId": "L1", "success": True, "error": None}})
        threading.Thread(target=done, daemon=True).start()
    elif m == "account/login/cancel": send({"id": i, "result": {"status": "canceled"}})
    else: send({"id": i, "result": {"data": []}})
"#;

struct Env {
    tmp: tempfile::TempDir,
    base: String,
    http: reqwest::Client,
}

async fn setup(with_codex: bool) -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("codex");
    std::fs::write(&bin, FAKE).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let config = Config {
        repos_root: tmp.path().join("src"),
        data_dir: Some(tmp.path().join("data")),
        codex_bin: if with_codex {
            bin.display().to_string()
        } else {
            "/no/such/codex".into()
        },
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
    tokio::spawn(orochi_daemon::serve_tcp(state, listener));
    Env {
        tmp,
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
        (
            st,
            serde_json::from_slice(&r.bytes().await.unwrap()).unwrap_or(Value::Null),
        )
    }
}

#[tokio::test]
async fn status_then_a_device_code_sign_in() {
    let e = setup(true).await;
    let (st, s) = e.req("GET", "/api/codex/auth", None).await;
    assert_eq!(st, 200, "{s}");
    assert_eq!(
        (s["available"].clone(), s["logged_in"].clone()),
        (json!(true), json!(false))
    );

    let (st, s) = e.req("POST", "/api/codex/auth/login", None).await;
    assert_eq!(st, 200, "{s}");
    let login = &s["login"];
    assert_eq!(login["state"], "awaiting_sign_in");
    assert_eq!(login["url"], "https://auth.example/device");
    assert_eq!(login["user_code"], "ABCD-1234");
    assert_eq!(login["method"], "device_code");

    // Codex reports the sign-in done: the flow succeeds and the account is read again.
    let mut last = Value::Null;
    for _ in 0..100 {
        let (_, s) = e.req("GET", "/api/codex/auth?refresh=true", None).await;
        last = s;
        if last["logged_in"] == true && last["login"]["state"] == "succeeded" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(last["logged_in"], true, "{last}");
    assert_eq!(last["login"]["state"], "succeeded", "{last}");
    assert_eq!(last["auth_method"], "chatgpt");
    assert_eq!(last["email"], "me@example.com");
    assert_eq!(last["plan"], "plus");
    // Nothing outside the temp dir was touched.
    assert!(e.tmp.path().join("signed_in").exists());
}

#[tokio::test]
async fn browser_method_cancel_and_unavailable() {
    let e = setup(true).await;
    // Keep the fake from finishing: the flow stays open until cancelled.
    std::fs::write(e.tmp.path().join("hold"), "").unwrap();
    let (st, s) = e
        .req(
            "POST",
            "/api/codex/auth/login",
            Some(json!({"method": "browser"})),
        )
        .await;
    assert_eq!(st, 200, "{s}");
    assert_eq!(s["login"]["url"], "https://auth.example/browser");
    assert_eq!(s["login"]["method"], "browser");
    assert!(s["login"]["user_code"].is_null());
    let (st, s) = e.req("DELETE", "/api/codex/auth/login", None).await;
    assert_eq!(st, 200);
    assert!(s["login"].is_null(), "{s}");
    let (st, _) = e
        .req(
            "POST",
            "/api/codex/auth/login",
            Some(json!({"method": "carrier-pigeon"})),
        )
        .await;
    assert_eq!(st, 400);

    let e = setup(false).await;
    let (_, s) = e.req("GET", "/api/codex/auth", None).await;
    assert_eq!(s["available"], false);
    let (st, _) = e.req("POST", "/api/codex/auth/login", None).await;
    assert_eq!(st, 404);
}
