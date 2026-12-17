//! Talking to the daemon: snapshot fetches, mutations (as effects), and the WebSocket event stream.

use crate::diff::{self, DiffData};
use crate::model::*;
use crate::update::{Effect, Msg, Snapshot};
use anyhow::{anyhow, Context};
use orochi_core::event::TaskView;
use orochi_core::*;
use orochi_daemon::client::DaemonClient;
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
    /// Session token for HTTP/TCP; empty for the local profile, which uses the socket.
    pub token: String,
    /// Unix socket, preferred when it exists.
    pub socket: Option<PathBuf>,
    /// Base URL for `w` deep links.
    pub web_base: String,
    /// Profile this connection belongs to (`local` for the daemon on this machine).
    pub profile: String,
    /// Every profile name, `profile` included (docs/remote.md).
    pub profiles: Vec<String>,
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

    /// A session token is in use (remote profile); the local socket needs none.
    pub fn has_token(&self) -> bool {
        !self.conn.token.is_empty()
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

pub async fn fetch_snapshot(
    env: &Env,
    include_done: bool,
    archived: bool,
) -> anyhow::Result<Snapshot> {
    let tasks_path = if archived {
        "/api/tasks?archived=all"
    } else if include_done {
        "/api/tasks?include_done=true"
    } else {
        "/api/tasks"
    };
    let (tasks, repos, inbox, prs, permissions) = tokio::try_join!(
        env.get::<Vec<TaskView>>(tasks_path),
        env.get::<Vec<Repo>>("/api/repos"),
        env.get::<Vec<InboxItem>>("/api/inbox"),
        env.get::<Vec<PrView>>("/api/prs?state=all"),
        env.get::<Vec<PendingPermission>>("/api/permissions"),
    )?;
    // Older daemons or a forge-less setup: the top bar just shows no sync state.
    let forges = env
        .get::<Vec<ForgeStatus>>("/api/forge/status")
        .await
        .unwrap_or_default();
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
        permissions,
        forges,
    })
}

/// Percent-encode a path segment (rule names contain spaces and punctuation).
fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn pr_path(k: &PrKey) -> String {
    format!("/api/prs/{}/{}/{}/{}", k.forge, k.owner, k.repo, k.number)
}

fn snooze_body(choice: SnoozeChoice) -> Option<Value> {
    let in_hours =
        |h: i64| json!({"until": (orochi_core::now() + chrono::Duration::hours(h)).to_rfc3339()});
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
        Err(e) => {
            let text = format!("{e:#}");
            let mut out = Vec::new();
            if env.has_token() && text.contains("(HTTP 401)") {
                out.push(Msg::Unauthorized);
            }
            out.push(Msg::Failure(text));
            out
        }
    }
}

async fn run(env: &Env, fx: Effect) -> anyhow::Result<Vec<Msg>> {
    let note = |s: &str| Ok(vec![Msg::Notice(s.to_string())]);
    match fx {
        Effect::Refresh {
            include_done,
            archived,
        } => Ok(vec![Msg::Snapshot(Box::new(
            fetch_snapshot(env, include_done, archived).await?,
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
        Effect::LoadDiff { task, mode, pin } => {
            let (from, to) = mode.refs_pinned(pin);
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
            let mut r = r;
            if let (DiffMode::Turn(n), Ok(data)) = (mode, &mut r) {
                // Best effort: label the turn with its prompt and stats.
                if let Ok((200, Value::Array(turns))) = env
                    .client
                    .request("GET", &format!("/api/tasks/{task}/turns"), None, None)
                    .await
                {
                    if let Some(t) = turns.iter().find(|t| t["n"].as_u64() == Some(u64::from(n))) {
                        let k = |f: &str| t["stats"][f].as_u64().map(|v| v as u32);
                        let stats = k("files")
                            .zip(k("additions"))
                            .zip(k("deletions"))
                            .map(|((f, a), d)| (f, a, d));
                        data.turn_info = Some(Box::new(diff::TurnInfo {
                            prompt: t["prompt"].as_str().map(str::to_string),
                            stats,
                        }));
                    }
                }
            }
            Ok(vec![Msg::Diff {
                task,
                mode,
                pin,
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
        Effect::Answer { id, answers } => {
            env.send(
                "POST",
                &format!("/api/permissions/{id}"),
                Some(json!({"decision": "allow", "answers": answers})),
            )
            .await?;
            note("answered")
        }
        Effect::Decide { id, allow } => {
            env.send(
                "POST",
                &format!("/api/permissions/{id}"),
                Some(json!({"decision": if allow {"allow"} else {"deny"}})),
            )
            .await?;
            note(if allow { "approved" } else { "denied" })
        }
        Effect::SendMessage { task, text, steer } => {
            let body = if steer {
                json!({"text": text, "steer": true})
            } else {
                json!({"text": text})
            };
            let v = env
                .send("POST", &format!("/api/tasks/{task}/messages"), Some(body))
                .await?;
            note(if v["entry"]["steered"].as_bool().unwrap_or(false) {
                "sent mid-turn"
            } else if v["queued"].as_bool().unwrap_or(false) {
                "queued; sent when the agent finishes"
            } else {
                "sent"
            })
        }
        Effect::RunShell { task, command } => {
            env.send(
                "POST",
                &format!("/api/tasks/{task}/shell"),
                Some(json!({"command": command})),
            )
            .await?;
            note("running in the worktree (not sent to the agent)")
        }
        Effect::KillShell { task, run_id } => {
            env.send(
                "POST",
                &format!("/api/tasks/{task}/shell/{run_id}/kill"),
                None,
            )
            .await?;
            note("shell command stopped")
        }
        Effect::Interrupt(task) => {
            let v = env
                .send(
                    "POST",
                    &format!("/api/tasks/{task}/interrupt"),
                    Some(json!({"snap_back": true})),
                )
                .await?;
            // Held messages, else an unanswered prompt the daemon rewound out of the conversation.
            let mut texts: Vec<String> = v["restored"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|r| r["text"].as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            if let Some(t) = v["snapped"]["text"].as_str() {
                texts.push(t.to_string());
            }
            Ok(vec![Msg::Restored { task, texts }])
        }
        Effect::Background(task) => {
            env.send("POST", &format!("/api/tasks/{task}/background"), None)
                .await?;
            note("moved to the background")
        }
        Effect::Rewind { task, seq, restore } => {
            let v = env
                .send(
                    "POST",
                    &format!("/api/tasks/{task}/rewind"),
                    Some(json!({"seq": seq, "restore": restore})),
                )
                .await?;
            let texts: Vec<String> = v["restored"]["text"]
                .as_str()
                .map(|t| vec![t.to_string()])
                .unwrap_or_default();
            let what = match restore {
                orochi_core::RewindRestore::Both => "rewound",
                orochi_core::RewindRestore::Conversation => "rewound the conversation",
                orochi_core::RewindRestore::Code => "restored the files",
            };
            Ok(vec![
                Msg::Restored { task, texts },
                Msg::Notice(what.into()),
            ])
        }
        Effect::Fork { task, seq } => {
            let v = env
                .send(
                    "POST",
                    &format!("/api/tasks/{task}/fork"),
                    Some(json!({"seq": seq})),
                )
                .await?;
            let t: orochi_core::event::TaskView =
                serde_json::from_value(v["task"].clone()).context("decoding forked task")?;
            let id = t.task.id.0.clone();
            let mut out = vec![Msg::TaskCreated(Box::new(t))];
            if let Some(text) = v["restored"]["text"].as_str() {
                out.push(Msg::Restored {
                    task: id,
                    texts: vec![text.to_string()],
                });
            }
            out.push(Msg::Notice("forked into a new task".into()));
            Ok(out)
        }
        Effect::SteerQueued { task, seqs } => {
            let mut done = 0;
            for seq in &seqs {
                match env
                    .send(
                        "POST",
                        &format!("/api/tasks/{task}/messages/{seq}/steer"),
                        None,
                    )
                    .await
                {
                    Ok(_) => done += 1,
                    Err(e) => {
                        // Typically 409: the turn ended and the message was delivered as the next one.
                        tracing::debug!(error = %e, "steer queued message failed");
                        break;
                    }
                }
            }
            note(if done == seqs.len() && done > 0 {
                "queued messages sent mid-turn"
            } else {
                "too late: some queued messages were no longer queued"
            })
        }
        Effect::Archive {
            task,
            force,
            branch,
            follow_ups,
        } => {
            let mut body = json!({"force": force});
            if let Some(b) = &branch {
                body["branch"] = json!(b);
            }
            if follow_ups {
                body["allow_open_follow_ups"] = json!(true);
            }
            let (status, v) = env
                .client
                .request(
                    "POST",
                    &format!("/api/tasks/{task}/archive"),
                    Some(body),
                    None,
                )
                .await?;
            let msg = v
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let code = v.pointer("/error/code").and_then(Value::as_str);
            match status {
                200..=299 => note("archived (unarchive from the archived list: g a, then U)"),
                409 if code == Some("branch_unmerged") => Ok(vec![Msg::ArchiveBranchUnmerged {
                    task,
                    message: msg,
                    force,
                    follow_ups,
                }]),
                409 if code == Some("open_follow_ups") => Ok(vec![Msg::ArchiveFollowUps {
                    task,
                    message: msg,
                    force,
                    branch,
                }]),
                409 => Ok(vec![Msg::ArchiveConflict {
                    task,
                    message: msg,
                    branch,
                    follow_ups,
                }]),
                s => Err(anyhow!(
                    "{} (HTTP {s})",
                    if msg.is_empty() { "failed".into() } else { msg }
                )),
            }
        }
        Effect::Unarchive(task) => {
            env.send("POST", &format!("/api/tasks/{task}/unarchive"), None)
                .await?;
            note("unarchived")
        }
        Effect::DeletePreview(task) => {
            let v = env
                .send("DELETE", &format!("/api/tasks/{task}?dry_run=true"), None)
                .await?;
            let s: orochi_core::TaskDeleteSummary =
                serde_json::from_value(v).context("decoding delete summary")?;
            Ok(vec![Msg::DeletePreview(Box::new(s))])
        }
        Effect::Delete(task) => {
            let v = env
                .send("DELETE", &format!("/api/tasks/{task}"), None)
                .await?;
            let s: orochi_core::TaskDeleteSummary =
                serde_json::from_value(v).context("decoding delete summary")?;
            note(&format!("deleted; {}", s.branch.describe()))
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
        Effect::LoadOptions => {
            // Older daemons have no /api/options: keep the built-in lists.
            Ok(match env.get::<Value>("/api/options").await {
                Ok(v) => vec![Msg::Options(v)],
                Err(_) => vec![],
            })
        }
        Effect::LoadCodexAuth => Ok(
            match env
                .get::<orochi_core::codex_auth::CodexAuthStatus>("/api/codex/auth")
                .await
            {
                Ok(v) => vec![Msg::CodexAuth(v)],
                Err(_) => vec![],
            },
        ),
        Effect::LoadUsage => Ok(match env.get::<Value>("/api/usage").await {
            Ok(v) => vec![Msg::Usage(v)],
            Err(_) => vec![],
        }),
        Effect::Rename { task, title, prev } => {
            match env
                .send(
                    "PATCH",
                    &format!("/api/tasks/{task}"),
                    Some(json!({ "title": title })),
                )
                .await
            {
                Ok(_) => note("renamed"),
                Err(e) => Ok(vec![Msg::RenameFailed {
                    task,
                    attempted: title,
                    prev,
                    message: format!("{e:#}"),
                }]),
            }
        }
        Effect::SetSetting { task, field, value } => {
            let v = env
                .send(
                    "PATCH",
                    &format!("/api/tasks/{task}"),
                    Some(json!({ field.patch_key(): value })),
                )
                .await?;
            let t: TaskView = serde_json::from_value(v)?;
            let d = crate::settings::header_chips(&t).unwrap_or_default();
            note(&format!("{d}; applies from the next turn"))
        }
        Effect::Snooze { target, choice } => {
            let base = match &target {
                Target::Task(id) => format!("/api/tasks/{id}/snooze"),
                Target::Pr(k) => format!("{}/snooze", pr_path(k)),
                Target::Rule(_) | Target::Firing(_) => return note("rules can't be snoozed"),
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
        Effect::RemoveReviewRequest { key, team } => {
            let body = match &team {
                Some(t) => json!({ "team": t }),
                None => json!({ "me": true }),
            };
            env.send(
                "POST",
                &format!("{}/review-request/remove", pr_path(&key)),
                Some(body),
            )
            .await?;
            note(&match team {
                Some(t) => format!("removed team/{t} from the review request"),
                None => "review declined".to_string(),
            })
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
        Effect::PrTask { key, kind, blank } => {
            let body = if blank {
                json!({"kind": kind, "blank": true})
            } else {
                json!({"kind": kind})
            };
            let v = env
                .send("POST", &format!("{}/task", pr_path(&key)), Some(body))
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
        Effect::AddRepo(url) => {
            env.send("POST", "/api/repos", Some(json!({ "remote_url": url })))
                .await?;
            note("repo added (cloning in the background)")
        }
        Effect::MarkSeen(task) => {
            env.send("POST", &format!("/api/tasks/{task}/seen"), None)
                .await?;
            note("marked as seen")
        }
        Effect::LoadComments { task } => {
            let list: Vec<Comment> = env.get(&format!("/api/tasks/{task}/comments")).await?;
            Ok(vec![Msg::Comments { task, list }])
        }
        Effect::CreateComment {
            task,
            anchor,
            quote,
            body,
            reply_to,
        } => {
            let v = env
                .send(
                    "POST",
                    &format!("/api/tasks/{task}/comments"),
                    Some(json!({"anchor": anchor, "quote": quote, "body": body, "reply_to": reply_to})),
                )
                .await?;
            let comment: Comment = serde_json::from_value(v)?;
            Ok(vec![
                Msg::Server(Event::CommentCreated { comment }),
                Msg::Notice("comment saved as pending (space c: tray)".into()),
            ])
        }
        Effect::UpdateComment {
            task,
            id,
            body,
            status,
        } => {
            let mut patch = serde_json::Map::new();
            if let Some(b) = body {
                patch.insert("body".into(), json!(b));
            }
            if let Some(s) = status {
                patch.insert("status".into(), json!(s));
            }
            let v = env
                .send(
                    "PATCH",
                    &format!("/api/tasks/{task}/comments/{id}"),
                    Some(Value::Object(patch)),
                )
                .await?;
            let comment: Comment = serde_json::from_value(v)?;
            Ok(vec![Msg::Server(Event::CommentUpdated { comment })])
        }
        Effect::DeleteComment { task, id } => {
            env.send("DELETE", &format!("/api/tasks/{task}/comments/{id}"), None)
                .await?;
            Ok(vec![
                Msg::Server(Event::CommentDeleted {
                    task_id: TaskId(task),
                    comment_id: CommentId(id),
                }),
                Msg::Notice("comment deleted".into()),
            ])
        }
        Effect::SendComments { task, ids, note } => {
            // The daemon composes the message (docs/api-m2.md); we only choose ids and the note.
            let all = ids.is_none();
            let mut body = serde_json::Map::new();
            if let Some(ids) = ids {
                body.insert("comment_ids".into(), json!(ids));
            }
            if !note.trim().is_empty() {
                body.insert("note".into(), json!(note.trim()));
            }
            let v = env
                .send(
                    "POST",
                    &format!("/api/tasks/{task}/comments/send"),
                    Some(Value::Object(body)),
                )
                .await?;
            let n = v["comment_ids"].as_array().map_or(0, Vec::len);
            let queued = v["queued"].as_bool().unwrap_or(false);
            let steered = v["entry"]["steered"].as_bool().unwrap_or(false);
            let mut out = vec![Msg::Notice(format!(
                "sent {n} comment{}{}",
                if n == 1 { "" } else { "s" },
                if steered {
                    " (sent mid-turn)"
                } else if queued {
                    " (queued)"
                } else {
                    ""
                }
            ))];
            if let Ok(entry) = serde_json::from_value::<TranscriptEntry>(v["entry"].clone()) {
                out.push(Msg::Transcript {
                    task: task.clone(),
                    entries: vec![entry],
                });
            }
            if let Ok(list) = env
                .get::<Vec<Comment>>(&format!("/api/tasks/{task}/comments"))
                .await
            {
                out.push(Msg::Comments {
                    task: task.clone(),
                    list,
                });
            }
            if all {
                out.push(Msg::NoteSent(task));
            }
            Ok(out)
        }
        Effect::LoadRules => {
            let (rules, status, firings) = tokio::try_join!(
                env.get::<Vec<RuleView>>("/api/rules"),
                env.get::<RulesStatus>("/api/rules/status"),
                env.get::<Vec<RuleFiring>>("/api/rules/firings?limit=50"),
            )?;
            Ok(vec![Msg::Rules {
                rules,
                status: Some(status),
                firings: Some(firings),
            }])
        }
        Effect::ReloadConfig => {
            let v = env.send("POST", "/api/config/reload", None).await?;
            let restart: Vec<&str> = v["restart_required"]
                .as_array()
                .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
                .unwrap_or_default();
            Ok(vec![Msg::Notice(if restart.is_empty() {
                "config reloaded".to_string()
            } else {
                format!(
                    "config reloaded; restart needed for: {}",
                    restart.join(", ")
                )
            })])
        }
        Effect::ReloadRules => {
            let v = env.send("POST", "/api/rules/reload", None).await?;
            let rules: Vec<RuleView> = serde_json::from_value(v["rules"].clone())?;
            let status: RulesStatus = serde_json::from_value(v)?;
            let notice = match &status.error {
                Some(e) => Msg::Failure(format!("reload failed, previous rules kept: {e}")),
                None => Msg::Notice(format!("reloaded {} rule(s)", rules.len())),
            };
            Ok(vec![
                Msg::Rules {
                    rules,
                    status: Some(status),
                    firings: None,
                },
                notice,
            ])
        }
        Effect::ToggleRule { name, enabled } => {
            let v = env
                .send(
                    "PATCH",
                    &format!("/api/rules/{}", url_encode(&name)),
                    Some(json!({"enabled": enabled})),
                )
                .await?;
            let rule: RuleView = serde_json::from_value(v)?;
            let msg = format!(
                "{} {}",
                rule.name,
                if rule.enabled { "enabled" } else { "disabled" }
            );
            Ok(vec![Msg::RuleUpdated(rule), Msg::Notice(msg)])
        }
        Effect::Quit
        | Effect::SwitchProfile(_)
        | Effect::OpenHelix(_)
        | Effect::OpenUrl(_)
        | Effect::DesktopNotify { .. }
        | Effect::SaveDesktopNotify(_) => Ok(vec![]),
    }
}

// ---- websocket ----

/// Keep a WebSocket to `/api/events` open (reconnecting forever) and forward events as messages.
pub fn spawn_events(env: Arc<Env>, tx: UnboundedSender<Msg>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let err = match events_once(&env, &tx).await {
                Ok(()) => "connection closed".to_string(),
                Err(e) => {
                    if env.has_token() && handshake_unauthorized(&e) {
                        let _ = tx.send(Msg::Unauthorized);
                    }
                    format!("{e:#}")
                }
            };
            if tx.send(Msg::Conn(Conn::Down(err))).is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    })
}

/// The WebSocket handshake was answered 401 (the daemon forgot our session).
fn handshake_unauthorized(e: &anyhow::Error) -> bool {
    use tokio_tungstenite::tungstenite::Error;
    matches!(
        e.downcast_ref::<Error>(),
        Some(Error::Http(r)) if r.status().as_u16() == 401
    )
}

async fn events_once(env: &Env, tx: &UnboundedSender<Msg>) -> anyhow::Result<()> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    use tokio_tungstenite::tungstenite::http::HeaderValue;
    // No token: the events WebSocket goes over the Unix socket, where the daemon identifies a
    // same-user peer itself (a remote profile always has a session token).
    let auth = (!env.conn.token.is_empty())
        .then(|| HeaderValue::from_str(&format!("Bearer {}", env.conn.token)))
        .transpose()?;
    if let Some(sock) = env.conn.socket.as_ref().filter(|s| s.exists()) {
        if let Ok(stream) = tokio::net::UnixStream::connect(sock).await {
            let mut req = "ws://orochi/api/events".into_client_request()?;
            if let Some(a) = auth {
                req.headers_mut().insert("Authorization", a);
            }
            let (ws, _) = tokio_tungstenite::client_async(req, stream).await?;
            return pump(ws, tx).await;
        }
    }
    let url = format!("{}/api/events", env.conn.base.replacen("http", "ws", 1));
    let mut req = url.into_client_request()?;
    if let Some(a) = auth {
        req.headers_mut().insert("Authorization", a);
    }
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

#[cfg(test)]
mod tests {
    use super::{handshake_unauthorized, url_encode};

    #[test]
    fn only_a_401_handshake_is_unauthorized() {
        use tokio_tungstenite::tungstenite::http::Response;
        use tokio_tungstenite::tungstenite::Error;
        let http = |code: u16| {
            anyhow::Error::new(Error::Http(Box::new(
                Response::builder().status(code).body(None).unwrap(),
            )))
        };
        assert!(handshake_unauthorized(&http(401)));
        assert!(!handshake_unauthorized(&http(502)));
        assert!(!handshake_unauthorized(&anyhow::anyhow!("401")));
    }

    #[test]
    fn rule_names_are_path_encoded() {
        assert_eq!(
            url_encode("pre-review watched authors"),
            "pre-review%20watched%20authors"
        );
        assert_eq!(url_encode("a/b?c#d"), "a%2Fb%3Fc%23d");
        assert_eq!(url_encode("é"), "%C3%A9");
    }
}
