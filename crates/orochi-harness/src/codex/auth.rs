//! The host's Codex login through a throwaway `codex app-server`: `account/read` for the
//! status, `account/login/start` (+ the `account/login/completed` notification) for a sign-in
//! driven from a client. Never touches anything but what those requests do.

use crate::types::{HarnessError, Result};
use serde_json::{json, Value};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};

/// Who `codex` is signed in as (`account/read`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Account {
    pub logged_in: bool,
    /// `chatgpt`, `api_key`, ... (`account.type`); `None` when signed out.
    pub auth_method: Option<String>,
    pub email: Option<String>,
    pub plan: Option<String>,
}

/// How a sign-in is done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginMethod {
    /// A code to enter at a URL (works from any browser, on any device).
    DeviceCode,
    /// A URL whose redirect lands on the host's own localhost (a browser on the host).
    Browser,
}

/// What the user has to do: open `url` (and enter `user_code`, for a device code).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginPrompt {
    pub login_id: String,
    pub url: String,
    pub user_code: Option<String>,
}

/// A running `codex app-server`, spoken to line by line.
struct Rpc {
    child: Child,
    stdin: ChildStdin,
    lines: tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    next_id: u64,
}

impl Rpc {
    async fn spawn(
        bin: &Path,
        env: &[(String, String)],
        base: Option<&[(String, String)]>,
    ) -> Result<Self> {
        let mut cmd = Command::new(bin);
        let remove = match base {
            Some(base) => {
                cmd.env_clear();
                cmd.envs(base.iter().map(|(k, v)| (k, v)));
                crate::hostenv::host_vars_to_remove(base.iter().cloned())
            }
            None => crate::hostenv::current_host_vars_to_remove(),
        };
        for k in remove {
            cmd.env_remove(k);
        }
        let mut child = cmd
            .arg("app-server")
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .process_group(0)
            .spawn()
            .map_err(|source| HarnessError::Spawn {
                binary: bin.display().to_string(),
                source,
            })?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(HarnessError::Other("codex app-server has no stdio".into()));
        };
        let mut rpc = Rpc {
            child,
            stdin,
            lines: BufReader::new(stdout).lines(),
            next_id: 0,
        };
        rpc.call(
            "initialize",
            json!({
                "clientInfo": {"name": "orochi", "title": null, "version": env!("CARGO_PKG_VERSION")},
                "capabilities": {"experimentalApi": true, "requestAttestation": false},
            }),
        )
        .await?;
        rpc.write(json!({"method": "initialized"})).await?;
        Ok(rpc)
    }

    async fn write(&mut self, v: Value) -> Result<()> {
        let io = |e: std::io::Error| HarnessError::Other(format!("codex app-server: {e}"));
        self.stdin
            .write_all(format!("{v}\n").as_bytes())
            .await
            .map_err(io)?;
        self.stdin.flush().await.map_err(io)
    }

    /// The next JSON line from the server.
    async fn read(&mut self) -> Result<Value> {
        loop {
            let line = self
                .lines
                .next_line()
                .await
                .map_err(|e| HarnessError::Other(format!("codex app-server: {e}")))?
                .ok_or_else(|| HarnessError::Other("codex app-server exited".into()))?;
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                return Ok(v);
            }
        }
    }

    /// A request and its `result`; notifications before the answer are skipped.
    async fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        self.write(json!({"id": id, "method": method, "params": params}))
            .await?;
        loop {
            let msg = self.read().await?;
            if msg.get("method").is_some() || msg["id"].as_u64() != Some(id) {
                continue;
            }
            if let Some(e) = msg.get("error") {
                return Err(HarnessError::Other(format!(
                    "{method}: {}",
                    e["message"].as_str().unwrap_or("request failed")
                )));
            }
            return Ok(msg["result"].clone());
        }
    }
}

fn timed<T>(
    what: &str,
    d: Duration,
    f: impl std::future::Future<Output = Result<T>>,
) -> impl std::future::Future<Output = Result<T>> {
    let what = what.to_string();
    async move {
        tokio::time::timeout(d, f)
            .await
            .map_err(|_| HarnessError::Other(format!("{what} timed out")))?
    }
}

/// `account/read`: whether `codex` is signed in, and as whom. `env` is added to the process's
/// environment (a test's `CODEX_HOME`); `base` replaces it when given (the user's login env).
pub async fn read_account(
    bin: &Path,
    env: &[(String, String)],
    base: Option<&[(String, String)]>,
    timeout: Duration,
) -> Result<Account> {
    timed("account/read", timeout, async {
        let mut rpc = Rpc::spawn(bin, env, base).await?;
        let r = rpc
            .call("account/read", json!({"refreshToken": false}))
            .await?;
        Ok(account_of(&r))
    })
    .await
}

fn account_of(r: &Value) -> Account {
    let a = &r["account"];
    let Some(kind) = a["type"].as_str() else {
        return Account::default();
    };
    Account {
        logged_in: true,
        auth_method: Some(
            match kind {
                "apiKey" => "api_key",
                "chatgpt" => "chatgpt",
                other => other,
            }
            .to_string(),
        ),
        email: a["email"].as_str().map(String::from),
        plan: a["planType"].as_str().map(String::from),
    }
}

/// A sign-in in progress: the app-server that owns it stays alive until it is dropped
/// (which cancels the sign-in) or finishes.
pub struct LoginSession {
    rpc: Rpc,
    login_id: String,
}

/// `account/login/start` for a ChatGPT sign-in; returns what to show the user and the
/// session to wait on.
pub async fn start_login(
    bin: &Path,
    env: &[(String, String)],
    base: Option<&[(String, String)]>,
    method: LoginMethod,
    timeout: Duration,
) -> Result<(LoginPrompt, LoginSession)> {
    timed("account/login/start", timeout, async {
        let mut rpc = Rpc::spawn(bin, env, base).await?;
        let kind = match method {
            LoginMethod::DeviceCode => "chatgptDeviceCode",
            LoginMethod::Browser => "chatgpt",
        };
        let r = rpc
            .call("account/login/start", json!({"type": kind}))
            .await?;
        let login_id = r["loginId"].as_str().unwrap_or_default().to_string();
        let url = r["verificationUrl"]
            .as_str()
            .or_else(|| r["authUrl"].as_str())
            .ok_or_else(|| HarnessError::Other("account/login/start: no sign-in URL".into()))?
            .to_string();
        let prompt = LoginPrompt {
            login_id: login_id.clone(),
            url,
            user_code: r["userCode"].as_str().map(String::from),
        };
        Ok((prompt, LoginSession { rpc, login_id }))
    })
    .await
}

impl LoginSession {
    /// Wait for `account/login/completed` (up to `timeout`): `Ok(())` when the user signed in,
    /// `Err(reason)` when it failed, was cancelled or timed out.
    pub async fn wait_completed(&mut self, timeout: Duration) -> std::result::Result<(), String> {
        let wait = async {
            loop {
                let msg = self.rpc.read().await.map_err(|e| e.to_string())?;
                if msg["method"] != "account/login/completed" {
                    continue;
                }
                let p = &msg["params"];
                // Another login's completion is not ours (loginId is null for some flows).
                if p["loginId"].as_str().is_some_and(|l| l != self.login_id) {
                    continue;
                }
                return if p["success"].as_bool().unwrap_or(false) {
                    Ok(())
                } else {
                    Err(p["error"]
                        .as_str()
                        .unwrap_or("the sign-in failed")
                        .to_string())
                };
            }
        };
        tokio::time::timeout(timeout, wait)
            .await
            .map_err(|_| "the sign-in timed out".to_string())?
    }

    /// Stop the sign-in (`account/login/cancel`) and the server.
    pub async fn cancel(mut self) {
        let _ = self
            .rpc
            .call("account/login/cancel", json!({"loginId": self.login_id}))
            .await;
        let _ = self.rpc.child.kill().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_of_reads_the_account_response() {
        let a = account_of(
            &json!({"account": {"type": "chatgpt", "email": "a@b.c", "planType": "plus"}, "requiresOpenaiAuth": true}),
        );
        assert_eq!(
            a,
            Account {
                logged_in: true,
                auth_method: Some("chatgpt".into()),
                email: Some("a@b.c".into()),
                plan: Some("plus".into())
            }
        );
        assert_eq!(
            account_of(&json!({"account": {"type": "apiKey"}}))
                .auth_method
                .as_deref(),
            Some("api_key")
        );
        assert!(!account_of(&json!({"account": null, "requiresOpenaiAuth": true})).logged_in);
    }
}
