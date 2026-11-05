//! Talking to the daemon: snapshot fetches, mutations (as effects), and the WebSocket event stream.

use crate::diff::{self, DiffData};
use crate::model::*;
use crate::update::{Effect, Msg, Snapshot};
use anyhow::{anyhow, Context};
use orch_core::event::TaskView;
use orch_core::*;
use orch_daemon::client::DaemonClient;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

/// How to reach the daemon.
#[derive(Debug, Clone)]
pub struct Connection {
    /// `http://127.0.0.1:7878`
    pub base: String,
    pub token: String,
    /// Unix socket, preferred when it exists.
    pub socket: Option<PathBuf>,
    /// Base URL for `w` deep links.
    pub web_base: String,
}

pub struct Env {
    pub conn: Connection,
    pub client: DaemonClient,
}

impl Env {
    pub fn new(conn: Connection) -> Arc<Self> {
        let client = DaemonClient::new(conn.base.clone(), conn.token.clone(), conn.socket.clone());
        Arc::new(Self { conn, client })
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> anyhow::Result<T> {
        let v = self
            .client
            .call("GET", path, None)
            .await
            .with_context(|| path.to_string())?;
        serde_json::from_value(v).with_context(|| format!("decoding {path}"))
    }

    async fn send(&self, method: &str, path: &str, body: Option<Value>) -> anyhow::Result<Value> {
        self.client.call(method, path, body).await
    }
}

pub async fn fetch_snapshot(env: &Env, include_done: bool) -> anyhow::Result<Snapshot> {
    let tasks_path = if include_done {
        "/api/tasks?include_done=true"
    } else {
        "/api/tasks"
    };
    let (tasks, repos, inbox, prs, drafts, permissions) = tokio::try_join!(
        env.get::<Vec<TaskView>>(tasks_path),
        env.get::<Vec<Repo>>("/api/repos"),
        env.get::<Vec<InboxItem>>("/api/inbox"),
        env.get::<Vec<PrView>>("/api/prs"),
        env.get::<Vec<Draft>>("/api/drafts"),
        env.get::<Vec<PendingPermission>>("/api/permissions"),
    )?;
    let mut slots = vec![];
    for r in &repos {
        if let Ok(s) = env
            .get::<Vec<Slot>>(&format!("/api/repos/{}/slots", r.id))
            .await
        {
            slots.extend(s);
        }
    }
    Ok(Snapshot {
        tasks,
        repos,
        slots,
        inbox,
        prs,
        drafts,
        permissions,
    })
}

fn pr_path(k: &PrKey) -> String {
    format!("/api/prs/{}/{}/{}/{}", k.forge, k.owner, k.repo, k.number)
}

fn snooze_body(choice: SnoozeChoice) -> Option<Value> {
    let in_hours =
        |h: i64| json!({"until": (orch_core::now() + chrono::Duration::hours(h)).to_rfc3339()});
    match choice {
        SnoozeChoice::Hour => Some(in_hours(1)),
        SnoozeChoice::FourHours => Some(in_hours(4)),
        SnoozeChoice::Tomorrow => {
            use chrono::{Local, TimeZone};
            let tomorrow = (Local::now() + chrono::Duration::days(1))
                .date_naive()
                .and_hms_opt(9, 0, 0)?;
            let local = Local.from_local_datetime(&tomorrow).earliest()?;
            Some(json!({"until": local.with_timezone(&chrono::Utc).to_rfc3339()}))
        }
        SnoozeChoice::UntilActivity => Some(json!({"until_activity": true})),
        SnoozeChoice::Clear => None,
    }
}

/// Run one effect against the daemon and return the resulting messages. `Quit`, `OpenHelix` and
/// `OpenUrl` are the caller's business (they touch the terminal / desktop) and yield nothing here.
pub async fn exec(env: &Env, fx: Effect) -> Vec<Msg> {
    match run(env, fx).await {
        Ok(v) => v,
        Err(e) => vec![Msg::Failure(format!("{e:#}"))],
    }
}

async fn run(env: &Env, fx: Effect) -> anyhow::Result<Vec<Msg>> {
    let note = |s: &str| Ok(vec![Msg::Notice(s.to_string())]);
    match fx {
        Effect::Refresh { include_done } => Ok(vec![Msg::Snapshot(Box::new(
            fetch_snapshot(env, include_done).await?,
        ))]),
        Effect::RefreshInbox => Ok(vec![Msg::InboxLoaded(env.get("/api/inbox").await?)]),
        Effect::LoadTranscript { task, after } => {
            let mut after = after;
            let mut all = vec![];
            loop {
                let v: Value = env
                    .get(&format!(
                        "/api/tasks/{task}/transcript?after={after}&limit=500"
                    ))
                    .await?;
                let entries: Vec<TranscriptEntry> = serde_json::from_value(v["entries"].clone())?;
                let n = entries.len();
                if let Some(l) = entries.last() {
                    after = l.seq;
                }
                all.extend(entries);
                if n < 500 {
                    break;
                }
            }
            Ok(vec![Msg::Transcript { task, entries: all }])
        }
        Effect::LoadDiff { task, mode } => {
            let (from, to) = mode.refs();
            let r: Result<DiffData, String> = match env
                .client
                .request(
                    "GET",
                    &format!("/api/tasks/{task}/diff?from={from}&to={to}"),
                    None,
                    None,
                )
                .await
            {
                Ok((200, v)) => {
                    serde_json::from_value(v).map_err(|e| format!("bad diff response: {e}"))
                }
                Ok((status, v)) => Err(v
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .map_or(format!("HTTP {status}"), str::to_string)),
                Err(e) => Err(format!("{e:#}")),
            };
            Ok(vec![Msg::Diff {
                task,
                mode,
                result: r,
            }])
        }
        Effect::RenderDelta {
            task,
            mode,
            data,
            width,
        } => {
            let render =
                tokio::task::spawn_blocking(move || diff::render_with_delta(&data, width)).await?;
            Ok(vec![Msg::DiffRendered { task, mode, render }])
        }
        Effect::Decide {
            id,
            allow,
            remember,
        } => {
            env.send(
                "POST",
                &format!("/api/permissions/{id}"),
                Some(json!({"decision": if allow {"allow"} else {"deny"}, "remember": remember})),
            )
            .await?;
            note(if allow { "approved" } else { "denied" })
        }
        Effect::SendMessage { task, text } => {
            let v = env
                .send(
                    "POST",
                    &format!("/api/tasks/{task}/messages"),
                    Some(json!({"text": text})),
                )
                .await?;
            note(if v["queued"].as_bool().unwrap_or(false) {
                "sent (queued as a steer)"
            } else {
                "sent"
            })
        }
        Effect::Interrupt(task) => {
            env.send("POST", &format!("/api/tasks/{task}/interrupt"), None)
                .await?;
            Ok(vec![])
        }
        Effect::Done { task, force } => {
            let (status, v) = env
                .client
                .request(
                    "POST",
                    &format!("/api/tasks/{task}/done"),
                    Some(json!({"force": force})),
                    None,
                )
                .await?;
            let msg = v
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            match status {
                200..=299 => note("marked done"),
                409 => Ok(vec![Msg::DoneConflict { task, message: msg }]),
                s => Err(anyhow!(
                    "{} (HTTP {s})",
                    if msg.is_empty() { "failed".into() } else { msg }
                )),
            }
        }
        Effect::CreateTask { repo_id, prompt } => {
            let v = env
                .send(
                    "POST",
                    "/api/tasks",
                    Some(json!({"repo_id": repo_id, "prompt": prompt})),
                )
                .await?;
            Ok(vec![Msg::TaskCreated(Box::new(serde_json::from_value(v)?))])
        }
        Effect::Snooze { target, choice } => {
            let base = match &target {
                Target::Task(id) => format!("/api/tasks/{id}/snooze"),
                Target::Pr(k) => format!("{}/snooze", pr_path(k)),
                Target::Draft(_) => return note("drafts can't be snoozed"),
            };
            match snooze_body(choice) {
                Some(b) => {
                    env.send("POST", &base, Some(b)).await?;
                    note("snoozed")
                }
                None => {
                    env.send("DELETE", &base, None).await?;
                    note("snooze cleared")
                }
            }
        }
        Effect::SetTags { login, tags } => {
            env.send(
                "PUT",
                &format!("/api/people/{login}"),
                Some(json!({"tags": tags})),
            )
            .await?;
            note(&format!("updated tags for @{login}"))
        }
        Effect::DraftApprove { id, rev } => {
            env.send(
                "POST",
                &format!("/api/drafts/{id}/approve"),
                Some(json!({"rev": rev})),
            )
            .await?;
            note("approved and sent")
        }
        Effect::DraftDiscard(id) => {
            env.send("POST", &format!("/api/drafts/{id}/discard"), None)
                .await?;
            note("draft discarded")
        }
        Effect::DraftPush(task) => {
            env.send("POST", &format!("/api/tasks/{task}/drafts/push"), None)
                .await?;
            note("push draft created (see Drafts)")
        }
        Effect::DraftOpenPr(task) => {
            env.send("POST", &format!("/api/tasks/{task}/drafts/open_pr"), None)
                .await?;
            note("PR draft created (see Drafts)")
        }
        Effect::PrTask { key, kind } => {
            let v = env
                .send(
                    "POST",
                    &format!("{}/task", pr_path(&key)),
                    Some(json!({"kind": kind})),
                )
                .await?;
            Ok(vec![Msg::TaskCreated(Box::new(serde_json::from_value(v)?))])
        }
        Effect::PrSeen(key) => {
            env.send("POST", &format!("{}/seen", pr_path(&key)), None)
                .await?;
            Ok(vec![])
        }
        Effect::PollForge => {
            env.client
                .request(
                    "POST",
                    "/api/forge/poll",
                    Some(json!({})),
                    Some(Duration::from_secs(60)),
                )
                .await?;
            note("forges polled")
        }
        Effect::Discover => {
            let v = env
                .send("POST", "/api/repos/discover", Some(json!({})))
                .await?;
            note(&format!(
                "discovered {} repo(s)",
                v["imported"].as_array().map_or(0, Vec::len)
            ))
        }
        Effect::MarkSeen(task) => {
            env.send("POST", &format!("/api/tasks/{task}/seen"), None)
                .await?;
            note("marked as seen")
        }
        Effect::Quit | Effect::OpenHelix(_) | Effect::OpenUrl(_) => Ok(vec![]),
    }
}

// ---- websocket ----

/// Keep a WebSocket to `/api/events` open (reconnecting forever) and forward events as messages.
pub fn spawn_events(env: Arc<Env>, tx: UnboundedSender<Msg>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let err = match events_once(&env, &tx).await {
                Ok(()) => "connection closed".to_string(),
                Err(e) => format!("{e:#}"),
            };
            if tx.send(Msg::Conn(Conn::Down(err))).is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    })
}

async fn events_once(env: &Env, tx: &UnboundedSender<Msg>) -> anyhow::Result<()> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::http::HeaderValue;
    let auth = HeaderValue::from_str(&format!("Bearer {}", env.conn.token))?;
    if let Some(sock) = env.conn.socket.as_ref().filter(|s| s.exists()) {
        if let Ok(stream) = tokio::net::UnixStream::connect(sock).await {
            let mut req = "ws://orch/api/events".into_client_request()?;
            req.headers_mut().insert("Authorization", auth);
            let (ws, _) = tokio_tungstenite::client_async(req, stream).await?;
            return pump(ws, tx).await;
        }
    }
    let url = format!("{}/api/events", env.conn.base.replacen("http", "ws", 1));
    let mut req = url.into_client_request()?;
    req.headers_mut().insert("Authorization", auth);
    let (ws, _) = tokio_tungstenite::connect_async(req).await?;
    pump(ws, tx).await
}

async fn pump<S>(
    mut ws: tokio_tungstenite::WebSocketStream<S>,
    tx: &UnboundedSender<Msg>,
) -> anyhow::Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    use futures::StreamExt;
    use tokio_tungstenite::tungstenite::Message;
    while let Some(msg) = ws.next().await {
        match msg? {
            Message::Text(t) => match serde_json::from_str::<Event>(&t) {
                Ok(ev) => {
                    if tx.send(Msg::Server(ev)).is_err() {
                        return Ok(());
                    }
                }
                Err(e) => tracing::debug!(error = %e, "ignoring unparseable event"),
            },
            Message::Close(_) => break,
            _ => {}
        }
    }
    Ok(())
}
