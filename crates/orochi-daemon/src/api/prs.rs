//! M3 endpoints: PRs, people, ignoring report, forge status/poll (docs/api-m3.md).

use super::{parse_body, parse_body_or_empty};
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use orochi_core::{
    now, snooze_active, ForgeStatus, InboxGroup, Person, PersonTag, PrKey, PrRole, PrState, PrView,
    RepoId, TaskKind, TeamView, Timestamp,
};
use orochi_store::{PrFilter, StoreError};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

fn parse_key(forge: String, owner: String, repo: String, number: String) -> ApiResult<PrKey> {
    let number = number
        .parse::<u64>()
        .map_err(|_| ApiError::BadRequest(format!("bad PR number {number:?}")))?;
    Ok(PrKey::new(forge, owner, repo, number))
}

fn enum_param<T: DeserializeOwned>(q: &HashMap<String, String>, k: &str) -> ApiResult<Option<T>> {
    match q.get(k).filter(|v| !v.is_empty()) {
        Some(v) => serde_json::from_value(Value::String(v.clone()))
            .map(Some)
            .map_err(|_| ApiError::BadRequest(format!("bad {k} {v:?}"))),
        None => Ok(None),
    }
}

pub async fn list(
    State(s): State<Arc<AppState>>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Vec<PrView>>> {
    let group: Option<InboxGroup> = enum_param(&q, "group")?;
    let role: Option<PrRole> = enum_param(&q, "role")?;
    let state = match q.get("state").map(String::as_str) {
        None | Some("") | Some("open") => Some(PrState::Open),
        Some("all") => None,
        Some(other) => Some(
            serde_json::from_value::<PrState>(Value::String(other.to_string()))
                .map_err(|_| ApiError::BadRequest(format!("bad state {other:?}")))?,
        ),
    };
    let snoozed = match q.get("snoozed").map(String::as_str) {
        None | Some("") => None,
        Some(m @ ("exclude" | "only")) => Some(m == "only"),
        Some(o) => return Err(ApiError::BadRequest(format!("bad snoozed {o:?}"))),
    };
    let repo_id = q
        .get("repo_id")
        .filter(|r| !r.is_empty())
        .map(|r| RepoId(r.clone()));
    let author = q.get("author").filter(|a| !a.is_empty());
    let prs = s
        .store
        .list_prs(&PrFilter {
            forge: q.get("forge").filter(|f| !f.is_empty()).cloned(),
            state,
        })
        .await?;
    let mut views = s.pr_views(prs).await?;
    views.retain(|v| {
        group.is_none_or(|g| v.group == Some(g))
            && role.is_none_or(|r| v.pr.my_role == r)
            && snoozed.is_none_or(|only| v.snoozed == only)
            && repo_id
                .as_ref()
                .is_none_or(|r| v.repo_id.as_ref() == Some(r))
            && author.is_none_or(|a| v.pr.author.eq_ignore_ascii_case(a))
    });
    Ok(Json(views))
}

pub async fn detail(
    State(s): State<Arc<AppState>>,
    Path((forge, owner, repo, number)): Path<(String, String, String, String)>,
) -> ApiResult<Json<Value>> {
    let key = parse_key(forge, owner, repo, number)?;
    // A PR whose change hints were deferred (dirty) is refetched now that someone looks at it.
    // The refresh runs on its own task (never cancelled half-applied); after a few seconds the
    // stored state is served and the fresh one follows as `pr_updated`.
    if s.store.pr_dirty(&key).await.unwrap_or(false) {
        let st = s.clone();
        let pr = orochi_forge::PrRef::new(&key.owner, &key.repo, key.number);
        let forge = key.forge.clone();
        let job = tokio::spawn(orochi_forge::api_log::scope(
            "ui: open a dirty PR",
            async move { st.refresh_pr(&forge, pr).await },
        ));
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), job).await;
    }
    detail_value(&s, &key).await.map(Json)
}

async fn detail_value(s: &AppState, key: &PrKey) -> ApiResult<Value> {
    let key = key.clone();
    let row = s.store.get_pr_row(&key).await?;
    let view = s.pr_view(row.pr).await?;
    let events = s.store.list_forge_events(&key, 50).await?;
    let mut v = serde_json::to_value(&view).map_err(ApiError::internal)?;
    v["detail"] = row.detail;
    v["events"] = events
        .into_iter()
        .map(|e| json!({"id": e.id, "at": e.at, "kind": e.kind, "event": e.event}))
        .collect();
    Ok(v)
}

/// Most files a PR diff response carries; the rest are reported via `truncated`.
const MAX_DIFF_FILES: usize = 300;

/// `GET /api/prs/:forge/:owner/:repo/:number/diff`: the PR's changed files as structured diffs
/// (same file shape as a task diff). Fetched from the forge on demand and cached per head sha.
pub async fn diff(
    State(s): State<Arc<AppState>>,
    Path((forge, owner, repo, number)): Path<(String, String, String, String)>,
) -> ApiResult<Json<Value>> {
    let key = parse_key(forge, owner, repo, number)?;
    let pr = s.store.get_pr(&key).await?;
    let rt = s
        .forge_runtime(&key.forge)
        .ok_or_else(|| ApiError::NotFound(format!("forge {} not found", key.forge)))?;
    if rt.cfg.is_excluded(&key.owner) {
        return Err(ApiError::NotFound(format!("pr {key} not found")));
    }
    let pref = orochi_forge::PrRef::new(&key.owner, &key.repo, key.number);
    if let Some((sha, v)) = crate::state::lock(&rt.files_cache).get(&pref) {
        if *sha == pr.head_sha {
            return Ok(Json((**v).clone()));
        }
    }
    let client = s.forge_client(&key.forge).await?;
    let files = orochi_forge::api_log::scope("ui: PR files", client.pr_files(&pref))
        .await
        .map_err(|e| ApiError::Upstream(e.to_string()))?;
    let truncated = files.len() > MAX_DIFF_FILES;
    let diffs: Vec<orochi_git::FileDiff> = files
        .iter()
        .take(MAX_DIFF_FILES)
        .map(|f| {
            let status = match f.status.as_str() {
                "added" | "copied" => orochi_git::FileStatus::Added,
                "removed" => orochi_git::FileStatus::Deleted,
                "renamed" => orochi_git::FileStatus::Renamed,
                _ => orochi_git::FileStatus::Modified,
            };
            orochi_git::file_diff_from_patch(
                &f.path,
                f.old_path.as_deref(),
                status,
                f.patch.as_deref(),
                f.additions,
                f.deletions,
            )
        })
        .collect();
    let total_files = files.len() as u32;
    let body = Arc::new(json!({
        "forge": key.forge, "owner": key.owner, "repo": key.repo, "number": key.number,
        "head_sha": pr.head_sha, "base_ref": pr.base_ref, "head_ref": pr.head_ref,
        "stats": {
            "files": total_files,
            "additions": files.iter().map(|f| f.additions).sum::<u32>(),
            "deletions": files.iter().map(|f| f.deletions).sum::<u32>(),
        },
        "truncated": truncated,
        "files": diffs,
    }));
    crate::state::lock(&rt.files_cache).insert(pref, (pr.head_sha, body.clone()));
    Ok(Json((*body).clone()))
}

/// `POST .../refresh`: re-fetch this one PR from the forge now (same path as a webhook).
pub async fn refresh(
    State(s): State<Arc<AppState>>,
    Path((forge, owner, repo, number)): Path<(String, String, String, String)>,
) -> ApiResult<Json<Value>> {
    let key = parse_key(forge, owner, repo, number)?;
    s.store.get_pr(&key).await?;
    let pr = orochi_forge::PrRef::new(&key.owner, &key.repo, key.number);
    orochi_forge::api_log::scope("ui: refresh PR", s.refresh_pr(&key.forge, pr)).await;
    if let Some(rt) = s.forge_runtime(&key.forge) {
        crate::state::lock(&rt.files_cache).clear();
    }
    detail_value(&s, &key).await.map(Json)
}

pub async fn seen(
    State(s): State<Arc<AppState>>,
    Path((forge, owner, repo, number)): Path<(String, String, String, String)>,
) -> ApiResult<Json<PrView>> {
    let key = parse_key(forge, owner, repo, number)?;
    let pr = s.store.set_pr_seen(&key, Some(now())).await?;
    Ok(Json(s.emit_pr_changed(pr).await?))
}

/// `DELETE .../seen`: mark unread (clears `last_seen`).
pub async fn unseen(
    State(s): State<Arc<AppState>>,
    Path((forge, owner, repo, number)): Path<(String, String, String, String)>,
) -> ApiResult<Json<PrView>> {
    let key = parse_key(forge, owner, repo, number)?;
    let pr = s.store.set_pr_seen(&key, None).await?;
    Ok(Json(s.emit_pr_changed(pr).await?))
}

#[derive(Deserialize, Default)]
pub struct SnoozeReq {
    pub until: Option<Timestamp>,
    pub until_activity: Option<bool>,
}

/// Validate a snooze request: at least a future `until` or `until_activity`.
pub fn check_snooze(req: &SnoozeReq) -> ApiResult<(Option<Timestamp>, bool)> {
    let until_activity = req.until_activity.unwrap_or(false);
    if req.until.is_none() && !until_activity {
        return Err(ApiError::BadRequest(
            "snooze needs `until` or `until_activity: true`".into(),
        ));
    }
    if let Some(u) = req.until {
        if !snooze_active(Some(u), false, now()) {
            return Err(ApiError::BadRequest("`until` must be in the future".into()));
        }
    }
    Ok((req.until, until_activity))
}

pub async fn snooze(
    State(s): State<Arc<AppState>>,
    Path((forge, owner, repo, number)): Path<(String, String, String, String)>,
    body: Bytes,
) -> ApiResult<Json<PrView>> {
    let key = parse_key(forge, owner, repo, number)?;
    let req: SnoozeReq = parse_body(&body)?;
    let (until, until_activity) = check_snooze(&req)?;
    let pr = s.store.set_pr_snooze(&key, until, until_activity).await?;
    Ok(Json(s.emit_pr_changed(pr).await?))
}

pub async fn unsnooze(
    State(s): State<Arc<AppState>>,
    Path((forge, owner, repo, number)): Path<(String, String, String, String)>,
) -> ApiResult<Json<PrView>> {
    let key = parse_key(forge, owner, repo, number)?;
    let pr = s.store.set_pr_snooze(&key, None, false).await?;
    Ok(Json(s.emit_pr_changed(pr).await?))
}

#[derive(Deserialize)]
pub struct WatchLinkReq {
    pub url: String,
}

/// `POST /api/prs/watch` with `{"url": "https://<host>/<owner>/<repo>/pull/<n>"}` (or
/// `"owner/repo#n"` with a single forge): fetch the PR if it is not mirrored yet and watch it
/// for [`orochi_core::WATCH_DAYS`] days.
pub async fn watch_link(State(s): State<Arc<AppState>>, body: Bytes) -> ApiResult<Json<PrView>> {
    let req: WatchLinkReq = parse_body(&body)?;
    let link = orochi_core::parse_pr_link(&req.url)
        .ok_or_else(|| ApiError::BadRequest(format!("not a PR link: {:?}", req.url)))?;
    let rts = s.forge_runtimes();
    let rt = match &link.host {
        Some(h) => rts
            .iter()
            .find(|r| r.cfg.host.eq_ignore_ascii_case(h))
            .cloned(),
        None => match rts.as_slice() {
            [only] => Some(only.clone()),
            _ => None,
        },
    }
    .ok_or_else(|| {
        ApiError::BadRequest(match &link.host {
            Some(h) => format!("no forge is configured for {h}"),
            None => "give the full PR URL (more than one forge is configured)".into(),
        })
    })?;
    if rt.cfg.is_excluded(&link.owner) {
        return Err(ApiError::BadRequest(format!(
            "{} is excluded on this forge (exclude_owners)",
            link.owner
        )));
    }
    let key = PrKey::new(&rt.cfg.id, &link.owner, &link.repo, link.number);
    if s.store.pr_details(Some(&key)).await?.is_empty() {
        let pr = orochi_forge::PrRef::new(&link.owner, &link.repo, link.number);
        orochi_forge::api_log::scope("ui: watch PR", s.fetch_pr_now(&rt.cfg.id, pr)).await;
        if s.store.pr_details(Some(&key)).await?.is_empty() {
            return Err(ApiError::BadRequest(format!(
                "could not fetch {key} from {} (see the daemon log)",
                rt.cfg.host
            )));
        }
    }
    start_watch(&s, &key).await
}

async fn start_watch(s: &Arc<AppState>, key: &PrKey) -> ApiResult<Json<PrView>> {
    let until = now() + chrono::Duration::days(orochi_core::WATCH_DAYS);
    let pr = s
        .store
        .set_pr_watch(key, Some(until), Some(orochi_core::WatchReason::Manual))
        .await?;
    s.log_tracking(
        &pr.key(),
        "pr_watched",
        &pr.title,
        json!({"reason": "manual", "until": until}),
    )
    .await;
    Ok(Json(s.emit_pr_changed(pr).await?))
}

/// `POST .../watch`: watch a mirrored PR for [`orochi_core::WATCH_DAYS`] days. `DELETE`
/// stops (the next poll forgets it unless a search still matches it).
pub async fn watch(
    State(s): State<Arc<AppState>>,
    Path((forge, owner, repo, number)): Path<(String, String, String, String)>,
) -> ApiResult<Json<PrView>> {
    let key = parse_key(forge, owner, repo, number)?;
    start_watch(&s, &key).await
}

pub async fn unwatch(
    State(s): State<Arc<AppState>>,
    Path((forge, owner, repo, number)): Path<(String, String, String, String)>,
) -> ApiResult<Json<PrView>> {
    let key = parse_key(forge, owner, repo, number)?;
    let pr = s.store.set_pr_watch(&key, None, None).await?;
    s.log_tracking(&pr.key(), "pr_unwatched", &pr.title, json!({}))
        .await;
    Ok(Json(s.emit_pr_changed(pr).await?))
}

#[derive(Deserialize, Default)]
pub struct RemoveReviewRequestReq {
    #[serde(default)]
    pub me: Option<bool>,
    #[serde(default)]
    pub team: Option<String>,
}

/// `POST .../review-request/remove` with `{"me": true}` or `{"team": "<slug>"}`: drop my
/// personal (or one of my teams') review request on the forge, then re-poll the PR.
pub async fn remove_review_request(
    State(s): State<Arc<AppState>>,
    Path((forge, owner, repo, number)): Path<(String, String, String, String)>,
    body: Bytes,
) -> ApiResult<Json<PrView>> {
    let key = parse_key(forge, owner, repo, number)?;
    let req: RemoveReviewRequestReq = parse_body(&body)?;
    let me = req.me.unwrap_or(false);
    let team = req.team.as_deref().map(str::trim).filter(|t| !t.is_empty());
    if me == team.is_some() {
        return Err(ApiError::BadRequest(
            "give exactly one of `me: true` or `team: \"<slug>\"`".into(),
        ));
    }
    let pr = s.store.get_pr(&key).await?;
    let rt = s
        .forge_runtime(&key.forge)
        .ok_or_else(|| ApiError::NotFound(format!("forge {} not found", key.forge)))?;
    if rt.cfg.is_excluded(&key.owner) {
        return Err(ApiError::NotFound(format!("pr {key} not found")));
    }
    let (users, teams, event) = if me {
        if !pr.review_requested {
            return Err(ApiError::Conflict(
                "a review is not requested of you personally".into(),
            ));
        }
        let login = rt
            .status()
            .me
            .ok_or_else(|| ApiError::Conflict("forge login is not known yet".into()))?;
        let ev = json!({"type": "review_request_removed", "user": login});
        (vec![login], vec![], ev)
    } else {
        let want = team.unwrap_or_default();
        let info = s.store.forge_team_info(&key.forge).await?;
        let mine = orochi_core::matching_teams(
            &key.owner,
            &pr.requested_teams,
            info.as_ref().map(|i| i.teams.as_slice()),
        );
        let slug = mine
            .iter()
            .find(|t| t.eq_ignore_ascii_case(want))
            .cloned()
            .ok_or_else(|| {
                ApiError::Conflict(format!(
                    "team {want:?} is not one of your teams with a requested review"
                ))
            })?;
        let ev = json!({"type": "review_request_removed", "team": slug});
        (vec![], vec![slug], ev)
    };
    let client = s.forge_client(&key.forge).await?;
    let pref = orochi_forge::PrRef::new(&key.owner, &key.repo, key.number);
    client
        .remove_review_request(&pref, &users, &teams)
        .await
        .map_err(|e| ApiError::Upstream(e.to_string()))?;
    s.store
        .append_forge_event(&key, "review_request_removed", &event)
        .await?;
    s.refresh_pr(&key.forge, pref).await;
    let pr = s.store.get_pr(&key).await?;
    Ok(Json(s.emit_pr_changed(pr).await?))
}

#[derive(Deserialize)]
struct OpenTaskReq {
    kind: TaskKind,
    prompt: Option<String>,
    /// Start the session without a first message (the user types it).
    #[serde(default)]
    blank: bool,
}

pub async fn open_task(
    State(s): State<Arc<AppState>>,
    axum::Extension(caller): axum::Extension<crate::client_sessions::Caller>,
    Path((forge, owner, repo, number)): Path<(String, String, String, String)>,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<orochi_core::event::TaskView>)> {
    let key = parse_key(forge, owner, repo, number)?;
    let req: OpenTaskReq = parse_body(&body)?;
    if !matches!(req.kind, TaskKind::Review | TaskKind::Work) {
        return Err(ApiError::BadRequest(
            "kind must be `review` or `work`".into(),
        ));
    }
    use crate::forge::PrTaskPrompt;
    let prompt = match (req.blank, req.prompt) {
        (true, Some(p)) if !p.trim().is_empty() => {
            return Err(ApiError::BadRequest(
                "`blank` starts without a first message; drop `prompt` or `blank`".into(),
            ))
        }
        (true, _) => PrTaskPrompt::Blank,
        (false, Some(p)) => {
            super::sessions::check_mobile_text(&caller, &p)?;
            PrTaskPrompt::Text(p)
        }
        (false, None) => PrTaskPrompt::Default,
    };
    let mode = super::sessions::mobile_mode(&caller, None)?;
    let view = s
        .open_pr_task_with_mode(&key, req.kind, prompt, mode)
        .await?;
    Ok((StatusCode::CREATED, Json(view)))
}

// ---- people ----

pub async fn people(State(s): State<Arc<AppState>>) -> ApiResult<Json<Vec<Person>>> {
    Ok(Json(s.store.list_people().await?))
}

#[derive(Deserialize)]
struct TagsReq {
    tags: Vec<PersonTag>,
}

pub async fn put_person(
    State(s): State<Arc<AppState>>,
    Path(login): Path<String>,
    body: Bytes,
) -> ApiResult<Json<Person>> {
    let req: TagsReq = parse_body(&body)?;
    let person = s
        .store
        .set_person_tags(&login, &req.tags)
        .await
        .map_err(|e| match e {
            StoreError::Corrupt(m) => ApiError::BadRequest(m),
            other => other.into(),
        })?;
    s.refresh_author_prs(&person.login).await;
    Ok(Json(person))
}

// ---- reports ----

pub async fn ignoring(State(s): State<Arc<AppState>>) -> ApiResult<Json<Vec<Value>>> {
    let prs = s
        .store
        .list_prs(&PrFilter {
            state: Some(PrState::Open),
            ..Default::default()
        })
        .await?;
    let at = now();
    let mut entries: Vec<(Timestamp, PrView)> = s
        .pr_views(prs)
        .await?
        .into_iter()
        .filter(|v| v.pr.review_requested)
        .map(|v| (v.pr.attention_since.unwrap_or(v.pr.last_activity), v))
        .filter(|(since, v)| v.pr.last_seen.is_none_or(|seen| seen < *since))
        .collect();
    entries.sort_by_key(|(since, v)| (*since, v.pr.number));
    Ok(Json(
        entries
            .into_iter()
            .map(|(since, pr)| {
                json!({
                    "pr": pr,
                    "requested_since": since,
                    "age_secs": (at - since).num_seconds().max(0),
                })
            })
            .collect(),
    ))
}

// ---- teams ----

/// `GET /api/teams`: my teams (and their members) on every forge, minus excluded owners.
pub async fn teams(State(s): State<Arc<AppState>>) -> ApiResult<Json<Vec<TeamView>>> {
    let all = s.store.all_forge_team_info().await?;
    let mut out = Vec::new();
    for f in s.forge_runtimes() {
        let Some(info) = all.get(&f.cfg.id) else {
            continue;
        };
        for t in &info.teams {
            if f.cfg.is_excluded(&t.org) {
                continue;
            }
            let members = info
                .members
                .iter()
                .find(|m| {
                    m.org.eq_ignore_ascii_case(&t.org) && m.slug.eq_ignore_ascii_case(&t.slug)
                })
                .map(|m| m.logins.clone())
                .unwrap_or_default();
            out.push(TeamView {
                forge: f.cfg.id.clone(),
                org: t.org.clone(),
                slug: t.slug.clone(),
                members,
            });
        }
    }
    out.sort_by(|a, b| (&a.forge, &a.org, &a.slug).cmp(&(&b.forge, &b.org, &b.slug)));
    Ok(Json(out))
}

// ---- forge ----

pub async fn forge_status(State(s): State<Arc<AppState>>) -> Json<Vec<ForgeStatus>> {
    Json(s.forge_runtimes().iter().map(|f| f.status()).collect())
}

/// `GET /api/forge/events?limit=N&forge=ID`: the newest rows of the forge event log across all PRs.
pub async fn forge_events(
    State(s): State<Arc<AppState>>,
    Query(q): Query<HashMap<String, String>>,
) -> ApiResult<Json<Vec<Value>>> {
    let limit = match q.get("limit").filter(|l| !l.is_empty()) {
        Some(l) => l
            .parse::<u32>()
            .map_err(|_| ApiError::BadRequest(format!("bad limit {l:?}")))?
            .clamp(1, 500),
        None => 100,
    };
    let forge = q.get("forge").filter(|f| !f.is_empty());
    let rows = s
        .store
        .list_recent_forge_events(forge.map(String::as_str), limit)
        .await?;
    Ok(Json(
        rows.into_iter()
            .map(|e| {
                json!({
                    "id": e.row.id, "forge": e.row.pr.forge, "owner": e.row.pr.owner,
                    "repo": e.row.pr.repo, "number": e.row.pr.number, "kind": e.row.kind,
                    "at": e.row.at,
                    "title": e.title.or_else(|| e.row.event["title"].as_str().map(String::from)),
                    "event": e.row.event,
                })
            })
            .collect(),
    ))
}

#[derive(Deserialize, Default)]
struct PollReq {
    forge: Option<String>,
}

pub async fn forge_poll(
    State(s): State<Arc<AppState>>,
    body: Bytes,
) -> ApiResult<Json<Vec<ForgeStatus>>> {
    let req: PollReq = parse_body_or_empty(&body)?;
    let targets = match &req.forge {
        Some(id) => vec![s
            .forge_runtime(id)
            .ok_or_else(|| ApiError::NotFound(format!("forge {id} not found")))?],
        None => s.forge_runtimes(),
    };
    // A manual sync refetches every PR that matters, not only those whose `updated_at` moved.
    for rt in &targets {
        rt.force_resync();
    }
    let polls = futures::future::join_all(targets.iter().map(|rt| s.poll_forge(rt)));
    orochi_forge::api_log::scope("ui: manual poll", polls).await;
    Ok(Json(targets.iter().map(|f| f.status()).collect()))
}
