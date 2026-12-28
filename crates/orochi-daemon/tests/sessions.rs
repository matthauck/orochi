//! Client sessions and the mobile scope: real HTTP server, FakeHarness, tempdir git repo.

use orochi_core::Config;
use orochi_daemon::{AppState, DaemonInfo};
use orochi_harness::fake::FakeHarness;
use orochi_store::Store;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

const TOKEN: &str = "testtoken";

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
}

struct Env {
    _tmp: tempfile::TempDir,
    state: Arc<AppState>,
    addr: std::net::SocketAddr,
    base: String,
    http: reqwest::Client,
    remote: PathBuf,
}

async fn setup(f: impl FnOnce(&mut Config)) -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("origin").join("proj");
    std::fs::create_dir_all(&remote).unwrap();
    git(&remote, &["init", "-q", "-b", "main"]);
    std::fs::write(remote.join("README.md"), "# proj\n").unwrap();
    git(&remote, &["add", "-A"]);
    git(&remote, &["commit", "-q", "-m", "init"]);
    let mut config = Config {
        repos_root: tmp.path().join("src"),
        data_dir: Some(tmp.path().join("data")),
        pool_size: 1,
        branch_prefix: "tester".into(),
        ..Config::default()
    };
    f(&mut config);
    let store = Store::open_in_memory().await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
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
        addr,
        base,
        http: reqwest::Client::new(),
        remote,
    }
}

impl Env {
    async fn req(
        &self,
        token: &str,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> (u16, Value) {
        let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
        let mut rb = self
            .http
            .request(m, format!("{}{path}", self.base))
            .bearer_auth(token);
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        let r = rb.send().await.unwrap();
        let status = r.status().as_u16();
        let bytes = r.bytes().await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// Mint a session as the fixed full test session; returns `(id, token)`.
    /// Minting over HTTP needs the Local socket, so tests mint in-process.
    async fn mint(&self, client: &str, scope: &str) -> (String, String) {
        let token = orochi_daemon::auth::random_token();
        let scope = serde_json::from_value(json!(scope)).unwrap();
        let info = self.state.client_sessions.mint(&token, client, scope);
        (info.id, token)
    }

    async fn repo(&self) -> String {
        let (st, v) = self
            .req(
                TOKEN,
                "POST",
                "/api/repos",
                Some(json!({"remote_url": self.remote.display().to_string()})),
            )
            .await;
        assert_eq!(st, 202, "{v}");
        let id = v["repo"]["id"].as_str().unwrap().to_string();
        for _ in 0..400 {
            let (_, list) = self.req(TOKEN, "GET", "/api/repos", None).await;
            let r = list
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["id"] == id.as_str())
                .unwrap()
                .clone();
            if r["clone"].is_null() {
                return id;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("clone never finished");
    }
}

#[tokio::test]
async fn mint_list_revoke() {
    let e = setup(|_| {}).await;
    let (_d, sock) = serve_socket(&e).await;
    // A session token may not mint sessions; only the host's own user (the socket) does.
    assert_eq!(
        e.req(
            TOKEN,
            "POST",
            "/api/client-sessions",
            Some(json!({"client": "x"}))
        )
        .await
        .0,
        403
    );
    let (st, v) = unix(
        &sock,
        "POST",
        "/api/client-sessions",
        "",
        Some(json!({"client": "ios", "scope": "mobile"})),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(v["scope"], "mobile");
    assert_eq!(v["token"].as_str().unwrap().len(), 64);
    let (a_id, a_tok) = (v["id"].as_str().unwrap().to_string(), v["token"].clone());
    // Scope defaults to full; bad names are 400.
    let (st, v) = unix(
        &sock,
        "POST",
        "/api/client-sessions",
        "",
        Some(json!({"client": "mac"})),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(v["scope"], "full");
    for bad in [json!({"client": "a b"}), json!({"scope": "full"})] {
        let (st, _) = unix(&sock, "POST", "/api/client-sessions", "", Some(bad)).await;
        assert_eq!(st, 400);
    }

    let (st, list) = e.req(TOKEN, "GET", "/api/client-sessions", None).await;
    assert_eq!(st, 200);
    // The fixed test session ("test") is listed too.
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 3);
    assert!(list.iter().all(|s| s.get("token").is_none()
        && s["created_at"].is_string()
        && s["last_seen_at"].is_string()));

    // A full session can list too.
    let (_, full_tok) = e.mint("laptop", "full").await;
    let (st, _) = e.req(&full_tok, "GET", "/api/client-sessions", None).await;
    assert_eq!(st, 200);

    // Revoke by id: the token stops working; unknown id is 404.
    let a_tok = a_tok.as_str().unwrap();
    assert_eq!(e.req(a_tok, "GET", "/api/repos", None).await.0, 200);
    let (st, v) = e
        .req(
            TOKEN,
            "DELETE",
            &format!("/api/client-sessions/{a_id}"),
            None,
        )
        .await;
    assert_eq!((st, v["revoked"].clone()), (200, json!(1)));
    assert_eq!(e.req(a_tok, "GET", "/api/repos", None).await.0, 401);
    let (st, _) = e
        .req(
            TOKEN,
            "DELETE",
            &format!("/api/client-sessions/{a_id}"),
            None,
        )
        .await;
    assert_eq!(st, 404);

    // Revoke by client.
    let (_, t1) = e.mint("phone", "mobile").await;
    let (_, t2) = e.mint("phone", "mobile").await;
    let (st, v) = e
        .req(TOKEN, "DELETE", "/api/client-sessions?client=phone", None)
        .await;
    assert_eq!((st, v["revoked"].clone()), (200, json!(2)));
    for t in [t1, t2] {
        assert_eq!(e.req(&t, "GET", "/api/repos", None).await.0, 401);
    }
    assert_eq!(
        e.req(TOKEN, "DELETE", "/api/client-sessions", None).await.0,
        400
    );
}

#[tokio::test]
async fn session_token_works_on_api_but_not_internal() {
    let e = setup(|_| {}).await;
    let (_, tok) = e.mint("mac", "full").await;
    assert_eq!(e.req(&tok, "GET", "/api/repos", None).await.0, 200);
    assert_eq!(e.req(&tok, "GET", "/internal/drain", None).await.0, 401);
    assert_eq!(e.req("nope", "GET", "/api/repos", None).await.0, 401);
    // /internal takes the agent token only.
    let agent = e
        .state
        .mint_agent_token_for_test(&"S-test".to_string().into());
    assert_eq!(e.req(&agent, "GET", "/internal/drain", None).await.0, 200);
    assert_eq!(e.req(&agent, "GET", "/api/repos", None).await.0, 401);
    // Never persisted: only the registry knows it, and there is no token file at all.
    assert!(!e._tmp.path().join("data").join("token").exists());
}

#[tokio::test]
async fn whoami_reports_the_caller() {
    let e = setup(|_| {}).await;
    let (st, v) = e.req(TOKEN, "GET", "/api/whoami", None).await;
    assert_eq!(st, 200);
    assert_eq!(
        v,
        json!({"client": "test", "scope": "full", "credential": "session"})
    );
    let (_, tok) = e.mint("ios", "mobile").await;
    let (_, v) = e.req(&tok, "GET", "/api/whoami", None).await;
    assert_eq!(
        v,
        json!({"client": "ios", "scope": "mobile", "credential": "session"})
    );
    assert_eq!(e.req("bad", "GET", "/api/whoami", None).await.0, 401);
}

#[tokio::test]
async fn mobile_is_denied_the_dangerous_routes() {
    let e = setup(|_| {}).await;
    let (_, tok) = e.mint("ios", "mobile").await;
    let cases: [(&str, &str, Option<Value>); 15] = [
        ("POST", "/api/claude/auth/login", Some(json!({}))),
        (
            "POST",
            "/api/claude/auth/login/code",
            Some(json!({"code": "a#b"})),
        ),
        (
            "POST",
            "/api/tasks/T1/shell",
            Some(json!({"command": "ls"})),
        ),
        ("POST", "/api/tasks/T1/shell/R1/kill", None),
        ("GET", "/api/tasks/T1/attach", None),
        ("GET", "/api/client-sessions", None),
        ("POST", "/api/client-sessions", Some(json!({"client": "x"}))),
        ("POST", "/api/repos", Some(json!({"remote_url": "x"}))),
        ("DELETE", "/api/repos/R1", None),
        ("POST", "/api/rules/reload", None),
        ("POST", "/api/config/reload", None),
        ("POST", "/api/shutdown", None),
        ("POST", "/api/drain", None),
        ("POST", "/api/worktrees/prune", None),
        ("POST", "/api/worktrees/prune?dry_run=true", None),
    ];
    for (m, p, b) in cases {
        let (st, v) = e.req(&tok, m, p, b).await;
        assert_eq!(st, 403, "{m} {p}: {v}");
        assert_eq!(v["error"]["code"], "forbidden");
        assert!(
            v["error"]["message"]
                .as_str()
                .unwrap()
                .starts_with("not allowed for a mobile client ("),
            "{v}"
        );
    }
    // Reads stay open, including pending permissions.
    for p in ["/api/permissions", "/api/repos", "/api/tasks", "/api/drain"] {
        assert_eq!(e.req(&tok, "GET", p, None).await.0, 200, "{p}");
    }
}

/// A mobile client may answer or skip an `AskUserQuestion`, but not decide a tool permission.
#[tokio::test]
async fn mobile_answers_questions_but_not_permissions() {
    let e = setup(|_| {}).await;
    let repo = e.repo().await;
    let (_, tok) = e.mint("ios", "mobile").await;
    let (st, v) = e
        .req(
            TOKEN,
            "POST",
            "/api/tasks",
            Some(json!({"repo_id": repo, "prompt": "ask me"})),
        )
        .await;
    assert_eq!(st, 201, "{v}");
    let tid = orochi_core::TaskId(v["id"].as_str().unwrap().to_string());
    let mut session = None;
    for _ in 0..200 {
        session = e.state.store.latest_session_for_task(&tid).await.unwrap();
        if session.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let sid = session.expect("no session").id;
    let ask = |tool: &str, input: Value| {
        let (http, base) = (e.http.clone(), e.base.clone());
        let body = json!({"session_id": sid, "tool_name": tool, "input": input});
        let agent = e.state.session_token_for_test(&sid);
        tokio::spawn(async move {
            http.post(format!("{base}/internal/permissions"))
                .bearer_auth(agent)
                .json(&body)
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        })
    };
    let pending_id = |tool: &'static str| {
        let (e, tok) = (&e, &tok);
        async move {
            for _ in 0..200 {
                let (_, list) = e.req(tok, "GET", "/api/permissions", None).await;
                let found = list.as_array().and_then(|a| {
                    a.iter()
                        .find(|p| p["tool"] == tool)
                        .and_then(|p| p["id"].as_str().map(String::from))
                });
                if let Some(id) = found {
                    return id;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("no pending {tool}");
        }
    };
    let question = json!({"questions": [{"question": "Which target?", "header": "Target",
        "multiSelect": false, "options": [{"label": "A", "description": ""}, {"label": "B", "description": ""}]}]});

    // A tool permission: every decision is refused, and it stays pending.
    let bash = ask("Bash", json!({"command": "ls"}));
    let pid = pending_id("Bash").await;
    for body in [json!({"decision": "allow"}), json!({"decision": "deny"})] {
        let (st, v) = e
            .req(&tok, "POST", &format!("/api/permissions/{pid}"), Some(body))
            .await;
        assert_eq!(st, 403, "{v}");
        assert_eq!(v["error"]["code"], "forbidden");
    }
    assert!(!bash.is_finished());
    let (st, _) = e
        .req(
            TOKEN,
            "POST",
            &format!("/api/permissions/{pid}"),
            Some(json!({"decision": "deny"})),
        )
        .await;
    assert_eq!(st, 200);
    bash.await.unwrap();

    // A question: a bare allow is refused, answers go through.
    let pending = ask("AskUserQuestion", question.clone());
    let pid = pending_id("AskUserQuestion").await;
    let path = format!("/api/permissions/{pid}");
    let (st, _) = e
        .req(&tok, "POST", &path, Some(json!({"decision": "allow"})))
        .await;
    assert_eq!(st, 403);
    let answers = json!({"Which target?": "B"});
    let (st, v) = e
        .req(
            &tok,
            "POST",
            &path,
            Some(json!({"decision": "allow", "answers": answers})),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    let res = tokio::time::timeout(Duration::from_secs(5), pending)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(res["behavior"], "allow");
    assert_eq!(res["updatedInput"]["answers"], answers);

    // Skipping a question is a deny, which is fine too.
    let pending = ask("AskUserQuestion", question);
    let pid = pending_id("AskUserQuestion").await;
    let (st, _) = e
        .req(
            &tok,
            "POST",
            &format!("/api/permissions/{pid}"),
            Some(json!({"decision": "deny"})),
        )
        .await;
    assert_eq!(st, 200);
    let res = tokio::time::timeout(Duration::from_secs(5), pending)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(res["behavior"], "deny");

    // An unknown id is a 404, as for any caller.
    let (st, _) = e
        .req(
            &tok,
            "POST",
            "/api/permissions/P1",
            Some(json!({"decision": "deny"})),
        )
        .await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn mobile_tasks_run_under_auto() {
    let e = setup(|_| {}).await;
    let repo = e.repo().await;
    let (_, tok) = e.mint("ios", "mobile").await;
    let (st, v) = e
        .req(
            &tok,
            "POST",
            "/api/tasks",
            Some(json!({"repo_id": repo, "prompt": "hi"})),
        )
        .await;
    assert_eq!(st, 201, "{v}");
    assert_eq!(v["permission_mode"], "auto", "{v}");
    let id = v["id"].as_str().unwrap().to_string();
    let (st, v) = e
        .req(
            &tok,
            "POST",
            "/api/tasks",
            Some(json!({"repo_id": repo, "prompt": "hi", "permission_mode": "manual"})),
        )
        .await;
    assert_eq!(st, 403, "{v}");
    let (st, _) = e
        .req(
            &tok,
            "POST",
            "/api/tasks",
            Some(json!({"repo_id": repo, "prompt": "hi", "permission_mode": "auto"})),
        )
        .await;
    assert_eq!(st, 201);

    // PATCH: permission_mode is refused, a title is fine.
    let (st, _) = e
        .req(
            &tok,
            "PATCH",
            &format!("/api/tasks/{id}"),
            Some(json!({"permission_mode": "manual"})),
        )
        .await;
    assert_eq!(st, 403);
    let (st, v) = e
        .req(
            &tok,
            "PATCH",
            &format!("/api/tasks/{id}"),
            Some(json!({"title": "renamed"})),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["title"], "renamed");

    // A full client may still pick any mode.
    let (st, v) = e
        .req(
            TOKEN,
            "POST",
            "/api/tasks",
            Some(json!({"repo_id": repo, "prompt": "hi", "permission_mode": "manual"})),
        )
        .await;
    assert_eq!(st, 201, "{v}");
}

/// A `claude-tmux` task types prompts into Claude's TUI, where `!` is a bash-mode command and
/// some slash commands edit permissions; a mobile client may send neither (any harness).
#[tokio::test]
async fn mobile_cannot_send_shell_or_config_commands_as_prompts() {
    let e = setup(|_| {}).await;
    let repo = e.repo().await;
    let (_, tok) = e.mint("ios", "mobile").await;
    for prompt in ["!rm -rf ~", "  /permissions"] {
        let (st, v) = e
            .req(
                &tok,
                "POST",
                "/api/tasks",
                Some(json!({"repo_id": repo, "prompt": prompt})),
            )
            .await;
        assert_eq!(st, 403, "{prompt}: {v}");
    }
    let (st, v) = e
        .req(
            &tok,
            "POST",
            "/api/tasks",
            Some(json!({"repo_id": repo, "prompt": "/review-pr please"})),
        )
        .await;
    assert_eq!(st, 201, "{v}");
    let id = v["id"].as_str().unwrap().to_string();
    let path = format!("/api/tasks/{id}/messages");
    let (st, v) = e
        .req(
            &tok,
            "POST",
            &path,
            Some(json!({"text": "!cat ~/.ssh/id_rsa"})),
        )
        .await;
    assert_eq!(st, 403, "{v}");
    let (st, v) = e
        .req(&tok, "POST", &path, Some(json!({"text": "/hooks"})))
        .await;
    assert_eq!(st, 403, "{v}");
    // A full client is unaffected.
    let (st, v) = e
        .req(TOKEN, "POST", &path, Some(json!({"text": "!ls"})))
        .await;
    assert_eq!(st, 202, "{v}");
}

#[tokio::test]
async fn mobile_cannot_prompt_a_bypass_task() {
    let e = setup(|c| c.allow_bypass_permissions = true).await;
    let repo = e.repo().await;
    let (_, tok) = e.mint("ios", "mobile").await;
    let (st, v) = e
        .req(
            TOKEN,
            "POST",
            "/api/tasks",
            Some(json!({"repo_id": repo, "prompt": "hi", "permission_mode": "bypassPermissions"})),
        )
        .await;
    assert_eq!(st, 201, "{v}");
    let id = v["id"].as_str().unwrap().to_string();
    for (p, b) in [
        (format!("/api/tasks/{id}/messages"), json!({"text": "x"})),
        (format!("/api/tasks/{id}/messages/1/steer"), json!({})),
        (format!("/api/tasks/{id}/comments/send"), json!({})),
    ] {
        let (st, v) = e.req(&tok, "POST", &p, Some(b)).await;
        assert_eq!(st, 403, "{p}: {v}");
    }
    // A full session is not restricted.
    let (st, _) = e
        .req(
            TOKEN,
            "POST",
            &format!("/api/tasks/{id}/messages"),
            Some(json!({"text": "x"})),
        )
        .await;
    assert_eq!(st, 202);
}

/// A mobile client may only prompt a task running `auto` or `plan`; anything else (including
/// the unset default) is refused. A full session is unaffected.
#[tokio::test]
async fn mobile_prompts_only_auto_or_plan_tasks() {
    let e = setup(|_| {}).await;
    let repo = e.repo().await;
    let (_, tok) = e.mint("ios", "mobile").await;
    for (mode, ok) in [
        (Some("auto"), true),
        (Some("plan"), true),
        (Some("acceptEdits"), false),
        (Some("default"), false),
        // Unset: the configured default (auto here) decides.
        (None, true),
    ] {
        let mut body = json!({"repo_id": repo, "prompt": "hi"});
        if let Some(m) = mode {
            body["permission_mode"] = json!(m);
        }
        let (st, v) = e.req(TOKEN, "POST", "/api/tasks", Some(body)).await;
        assert_eq!(st, 201, "{v}");
        let id = v["id"].as_str().unwrap().to_string();
        for (p, b) in [
            (format!("/api/tasks/{id}/messages"), json!({"text": "x"})),
            (format!("/api/tasks/{id}/messages/1/steer"), json!({})),
            (format!("/api/tasks/{id}/comments/send"), json!({})),
        ] {
            let (st, v) = e.req(&tok, "POST", &p, Some(b)).await;
            if ok && !p.ends_with("/steer") {
                assert_ne!(st, 403, "{mode:?} {p}: {v}");
            } else if !ok {
                assert_eq!(st, 403, "{mode:?} {p}: {v}");
                assert!(v["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("permission mode"));
            }
        }
        // A full session is not restricted.
        let (st, v) = e
            .req(
                TOKEN,
                "POST",
                &format!("/api/tasks/{id}/messages"),
                Some(json!({"text": "x"})),
            )
            .await;
        assert_eq!(st, 202, "{mode:?}: {v}");
    }
}

/// Forced archives, branch deletion, task deletion and file-restoring rewinds are for the host.
#[tokio::test]
async fn mobile_cannot_force_delete_or_restore_files() {
    let e = setup(|_| {}).await;
    let repo = e.repo().await;
    let (_, tok) = e.mint("ios", "mobile").await;
    let (st, v) = e
        .req(
            TOKEN,
            "POST",
            "/api/tasks",
            Some(json!({"repo_id": repo, "prompt": "hi", "permission_mode": "auto"})),
        )
        .await;
    assert_eq!(st, 201, "{v}");
    let id = v["id"].as_str().unwrap().to_string();
    let denied: [(&str, String, Value); 9] = [
        (
            "POST",
            format!("/api/tasks/{id}/archive"),
            json!({"force": true}),
        ),
        (
            "POST",
            format!("/api/tasks/{id}/archive"),
            json!({"branch": "delete"}),
        ),
        (
            "POST",
            format!("/api/tasks/{id}/archive?force=true"),
            json!({}),
        ),
        (
            "POST",
            format!("/api/tasks/{id}/archive?branch=delete"),
            json!({}),
        ),
        (
            "POST",
            format!("/api/tasks/{id}/done"),
            json!({"force": true}),
        ),
        (
            "POST",
            format!("/api/tasks/{id}/done?branch=delete"),
            json!({}),
        ),
        ("DELETE", format!("/api/tasks/{id}"), json!(null)),
        ("POST", format!("/api/tasks/{id}/rewind"), json!({"seq": 1})),
        (
            "POST",
            format!("/api/tasks/{id}/rewind"),
            json!({"seq": 1, "restore": "code"}),
        ),
    ];
    for (m, p, b) in denied {
        let body = (!b.is_null()).then_some(b);
        let (st, v) = e.req(&tok, m, &p, body).await;
        assert_eq!(st, 403, "{m} {p}: {v}");
        assert!(
            v["error"]["message"]
                .as_str()
                .unwrap()
                .starts_with("not allowed for a mobile client ("),
            "{v}"
        );
    }
    // Not refused as mobile: a conversation-only rewind, a dry-run delete, archive_done.
    let (st, v) = e
        .req(
            &tok,
            "POST",
            &format!("/api/tasks/{id}/rewind"),
            Some(json!({"seq": 1, "restore": "conversation"})),
        )
        .await;
    assert_ne!(st, 403, "{v}");
    let (st, v) = e
        .req(
            &tok,
            "DELETE",
            &format!("/api/tasks/{id}?dry_run=true"),
            None,
        )
        .await;
    assert_ne!(st, 403, "{v}");
    let (st, v) = e.req(&tok, "POST", "/api/tasks/archive_done", None).await;
    assert_eq!(st, 200, "{v}");
    // A full session may force, and a plain mobile archive works.
    let (st, v) = e
        .req(
            TOKEN,
            "POST",
            &format!("/api/tasks/{id}/archive"),
            Some(json!({"force": true, "branch": "delete"})),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = e
        .req(TOKEN, "DELETE", &format!("/api/tasks/{id}"), None)
        .await;
    assert_eq!(st, 200, "{v}");
}

#[tokio::test]
async fn options_for_mobile_list_only_auto() {
    let e = setup(|_| {}).await;
    let (_, tok) = e.mint("ios", "mobile").await;
    let (st, v) = e.req(&tok, "GET", "/api/options", None).await;
    assert_eq!(st, 200);
    let modes = v["permission_modes"].as_array().unwrap();
    assert_eq!(modes.len(), 1);
    assert_eq!(modes[0]["id"], "auto");
    for k in v["defaults"].as_object().unwrap().values() {
        assert_eq!(k["permission_mode"]["value"], "auto");
    }
    let (_, full) = e.req(TOKEN, "GET", "/api/options", None).await;
    assert!(full["permission_modes"].as_array().unwrap().len() > 1);
}

async fn ws_connect(
    addr: std::net::SocketAddr,
    token: &str,
) -> tokio::io::BufReader<tokio::net::TcpStream> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "GET /api/events?token={token} HTTP/1.1\r\nHost: {addr}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut r = tokio::io::BufReader::new(s);
    let mut status = String::new();
    r.read_line(&mut status).await.unwrap();
    assert!(status.contains("101"), "handshake failed: {status}");
    loop {
        let mut l = String::new();
        r.read_line(&mut l).await.unwrap();
        if l == "\r\n" {
            break;
        }
    }
    r
}

/// Read frames until a close frame or EOF; true if the socket ended.
async fn ws_closes(r: &mut tokio::io::BufReader<tokio::net::TcpStream>) -> bool {
    use tokio::io::AsyncReadExt;
    loop {
        let mut h = [0u8; 2];
        if r.read_exact(&mut h).await.is_err() {
            return true;
        }
        let opcode = h[0] & 0x0f;
        let mut len = u64::from(h[1] & 0x7f);
        if len == 126 {
            match r.read_u16().await {
                Ok(n) => len = u64::from(n),
                Err(_) => return true,
            }
        } else if len == 127 {
            match r.read_u64().await {
                Ok(n) => len = n,
                Err(_) => return true,
            }
        }
        let mut payload = vec![0u8; len as usize];
        if r.read_exact(&mut payload).await.is_err() {
            return true;
        }
        if opcode == 8 {
            return true;
        }
    }
}

#[tokio::test]
async fn revoking_closes_the_websocket() {
    let e = setup(|_| {}).await;
    let (id, tok) = e.mint("ios", "mobile").await;
    let (_, other) = e.mint("mac", "full").await;
    let mut ws = ws_connect(e.addr, &tok).await;
    let mut ws_other = ws_connect(e.addr, &other).await;
    // hello frames arrive first.
    let (st, _) = e
        .req(TOKEN, "DELETE", &format!("/api/client-sessions/{id}"), None)
        .await;
    assert_eq!(st, 200);
    let closed = tokio::time::timeout(Duration::from_secs(5), ws_closes(&mut ws)).await;
    assert_eq!(closed, Ok(true));
    // The other client's socket is still open.
    let still = tokio::time::timeout(Duration::from_millis(300), ws_closes(&mut ws_other)).await;
    assert!(still.is_err(), "unrelated socket was closed");
    // The other client's session and the fixed test one remain.
    assert_eq!(e.state.client_sessions.list().len(), 2);
}

/// Serve the router on a Unix socket in a short temp dir; returns the socket path.
async fn serve_socket(e: &Env) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::Builder::new()
        .prefix("orochi-t")
        .tempdir_in("/tmp")
        .unwrap();
    let path = dir.path().join("s.sock");
    let l = tokio::net::UnixListener::bind(&path).unwrap();
    tokio::spawn(orochi_daemon::serve_unix(e.state.clone(), l));
    (dir, path)
}

async fn unix(
    sock: &std::path::Path,
    method: &str,
    path: &str,
    token: &str,
    b: Option<Value>,
) -> (u16, Value) {
    let (st, body) = orochi_daemon::client::unix_request(sock, method, path, token, b.as_ref())
        .await
        .unwrap();
    (st, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

#[tokio::test]
async fn socket_peer_of_our_user_is_local_without_a_token() {
    let e = setup(|_| {}).await;
    let (_d, sock) = serve_socket(&e).await;
    let (st, v) = unix(&sock, "GET", "/api/whoami", "", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(
        v,
        json!({"client": null, "scope": "full", "credential": "local"})
    );
    assert_eq!(unix(&sock, "GET", "/api/repos", "", None).await.0, 200);
    // A wrong token is not rescued by the socket.
    assert_eq!(unix(&sock, "GET", "/api/repos", "nope", None).await.0, 401);
}

#[tokio::test]
async fn tcp_without_a_token_is_unauthorized() {
    let e = setup(|_| {}).await;
    let r = e
        .http
        .get(format!("{}/api/whoami", e.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    let r = e
        .http
        .post(format!("{}/api/client-sessions", e.base))
        .json(&json!({"client": "x"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
}

#[tokio::test]
async fn minting_over_the_socket_gives_a_token_for_tcp() {
    let e = setup(|_| {}).await;
    let (_d, sock) = serve_socket(&e).await;
    let (st, v) = unix(
        &sock,
        "POST",
        "/api/client-sessions",
        "",
        Some(json!({"client": "tui@box", "scope": "full"})),
    )
    .await;
    assert_eq!(st, 201, "{v}");
    let tok = v["token"].as_str().unwrap().to_string();
    assert_eq!(e.req(&tok, "GET", "/api/repos", None).await.0, 200);
}

#[tokio::test]
async fn local_does_not_open_internal() {
    let e = setup(|_| {}).await;
    let (_d, sock) = serve_socket(&e).await;
    assert_eq!(unix(&sock, "GET", "/internal/drain", "", None).await.0, 401);
    let agent = e
        .state
        .mint_agent_token_for_test(&"S-test".to_string().into());
    assert_eq!(
        unix(&sock, "GET", "/internal/drain", &agent, None).await.0,
        200
    );
}

#[tokio::test]
async fn login_code_is_single_use_and_full_only() {
    let e = setup(|_| {}).await;
    let (st, v) = e
        .req(
            TOKEN,
            "POST",
            "/api/login-codes",
            Some(json!({"client": "browser@h"})),
        )
        .await;
    assert_eq!(st, 201, "{v}");
    assert_eq!(v["expires_in"], 60);
    let code = v["code"].as_str().unwrap().to_string();
    // No token needed to redeem; the session is full and works.
    let (st, v) = e
        .req("", "POST", "/api/login", Some(json!({"code": code})))
        .await;
    assert_eq!(st, 201, "{v}");
    assert_eq!(v["scope"], "full");
    assert_eq!(v["client"], "browser@h");
    let tok = v["token"].as_str().unwrap().to_string();
    assert_eq!(e.req(&tok, "GET", "/api/whoami", None).await.0, 200);
    // A second use, and a made-up code, are refused.
    for c in [code.as_str(), "nope"] {
        let (st, _) = e
            .req("", "POST", "/api/login", Some(json!({"code": c})))
            .await;
        assert_eq!(st, 401);
    }
    // A bad client name is 400; a mobile session may not mint codes, a full one may.
    let (st, _) = e
        .req(
            TOKEN,
            "POST",
            "/api/login-codes",
            Some(json!({"client": "a b"})),
        )
        .await;
    assert_eq!(st, 400);
    let (_, mobile) = e.mint("ios", "mobile").await;
    let (st, _) = e
        .req(
            &mobile,
            "POST",
            "/api/login-codes",
            Some(json!({"client": "x"})),
        )
        .await;
    assert_eq!(st, 403);
    // No token at all cannot mint either.
    let (st, _) = e
        .req("", "POST", "/api/login-codes", Some(json!({"client": "x"})))
        .await;
    assert_eq!(st, 401);
}

/// A login code stops working when the session that asked for it is revoked.
#[tokio::test]
async fn login_code_dies_with_the_session_that_issued_it() {
    let e = setup(|_| {}).await;
    let code_from = |token: String| {
        let e = &e;
        async move {
            let (st, v) = e
                .req(
                    &token,
                    "POST",
                    "/api/login-codes",
                    Some(json!({"client": "browser@h"})),
                )
                .await;
            assert_eq!(st, 201, "{v}");
            v["code"].as_str().unwrap().to_string()
        }
    };
    let (id, by_id) = e.mint("laptop", "full").await;
    let (_, by_client) = e.mint("tablet", "full").await;
    let codes = [code_from(by_id).await, code_from(by_client).await];
    for path in [
        format!("/api/client-sessions/{id}"),
        "/api/client-sessions?client=tablet".into(),
    ] {
        let (st, v) = e.req(TOKEN, "DELETE", &path, None).await;
        assert_eq!(st, 200, "{v}");
    }
    for code in codes {
        let (st, v) = e
            .req("", "POST", "/api/login", Some(json!({"code": code})))
            .await;
        assert_eq!(st, 401, "{v}");
    }
}

#[tokio::test]
async fn host_allowlist_and_security_headers() {
    let e = setup(|c| c.allowed_hosts = vec!["orochi.lan".into()]).await;
    let get = |host: &'static str| {
        let url = format!("{}/api/health", e.base);
        let http = e.http.clone();
        async move {
            http.get(url)
                .header("host", host)
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        }
    };
    assert_eq!(get("localhost:5555").await, 200);
    assert_eq!(get("[::1]:5555").await, 200);
    assert_eq!(get("orochi.lan:7878").await, 200);
    assert_eq!(get("evil.example").await, 421);
    assert_eq!(get("evil.example:7878").await, 421);
    // Pages carry the security headers.
    let r = e.http.get(format!("{}/", e.base)).send().await.unwrap();
    let h = r.headers();
    assert!(h["content-security-policy"]
        .to_str()
        .unwrap()
        .contains("default-src 'none'"));
    assert_eq!(h["x-content-type-options"], "nosniff");
    assert_eq!(h["referrer-policy"], "no-referrer");
}

#[tokio::test]
async fn token_free_socket_access_from_an_agent_process_is_refused() {
    let e = setup(|_| {}).await;
    let (_d, sock) = serve_socket(&e).await;
    // The daemon runs inside this test process, so registering our own pid makes us the
    // "agent": every socket connection we open descends from it.
    let me = std::process::id();
    e.state.register_agent_pid_for_test(me);
    let (st, v) = unix(&sock, "GET", "/api/repos", "", None).await;
    assert_eq!(st, 403, "{v}");
    assert_eq!(v["error"]["code"], "forbidden", "{v}");
    assert!(
        v.to_string().contains("without a token"),
        "message missing: {v}"
    );
    // A session token still works on the same socket.
    assert_eq!(unix(&sock, "GET", "/api/repos", TOKEN, None).await.0, 200);
    // The agent token still opens /internal.
    let agent = e
        .state
        .mint_agent_token_for_test(&"S-test".to_string().into());
    assert_eq!(
        unix(&sock, "GET", "/internal/drain", &agent, None).await.0,
        200
    );
    // Once the session is gone, token-free access is back.
    e.state.unregister_agent_pid_for_test(me);
    assert_eq!(unix(&sock, "GET", "/api/repos", "", None).await.0, 200);
}
