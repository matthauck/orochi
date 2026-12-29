//! `ci_status` (MCP tool, `POST /internal/ci-status`): the CI state of the session's own PR,
//! optionally waiting for it to settle, so an agent that just pushed can act on the result in the
//! same turn instead of ending it and waiting for a wake-up message.
//!
//! Reads the mirrored PR detail. While the forge's octobot stream is connected its hints keep
//! that fresh, so the wait only watches the store (and refreshes the PR at the forge's own
//! `poll_interval_secs`, no more often). Without the stream, it requests a targeted refresh of
//! the PR every [`NUDGE_EVERY`] instead of waiting for the next full poll. A PR not
//! mirrored yet is fetched by number once either way: hints only refresh PRs orochi already
//! has.
//!
//! The PR is the task's linked one, or the one the caller names (`pr`), e.g. in the upstream repo
//! of a fork before the task is linked to it. Naming the PR of the task's branch links it.

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use crate::webhook::Target;
use orochi_core::{PrKey, Repo, SessionId, Task, TaskId, TaskPr};
use orochi_forge::{CheckItem, CheckStatus, ChecksConclusion, PrDetail, PrRef, PrState};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The longest a single call may wait: 6 h, GitHub Actions' limit for one job, since some builds
/// take hours. A message from the user releases a held call early.
pub const MAX_WAIT: Duration = Duration::from_secs(6 * 60 * 60);
/// How often the stored detail is re-read while waiting.
const POLL_EVERY: Duration = Duration::from_secs(3);
/// How often a forge refresh of the PR is requested while waiting.
const NUDGE_EVERY: Duration = Duration::from_secs(30);
/// A PR orochi does not mirror yet (just opened) gets this long to be fetched, even when the
/// caller does not wait: the hint that triggers its fetch is debounced for up to ~15 s.
const MIRROR_GRACE: Duration = Duration::from_secs(45);
/// "No checks" right after a push may only mean CI has not registered yet: wait this long
/// (within the caller's own wait) before believing it.
const NO_CHECKS_GRACE: Duration = Duration::from_secs(60);

impl AppState {
    /// The CI state of the PR of `session`'s task. With `wait` > 0, blocks until the checks
    /// settle (success or failure) or the wait ends. `sha`, when given, is the commit just
    /// pushed: results for any other head (the mirror may not have seen the push yet) do not
    /// count as settled. `expect` names checks that must exist (and finish) before a passing
    /// result counts: right after a push, a fast check can pass before slower workflows have
    /// registered their runs. `pr` names the PR instead of the task's linked one
    /// ([`Self::named_pr`]).
    pub async fn ci_status(
        self: &Arc<Self>,
        session_id: &SessionId,
        wait: Duration,
        sha: Option<&str>,
        expect: &[String],
        pr: Option<&str>,
    ) -> ApiResult<Value> {
        let session = self.store.get_session(session_id).await?;
        let task = self.store.get_task(&session.task_id).await?;
        let wait = wait.min(MAX_WAIT);
        let start = Instant::now();
        let repo = self.store.get_repo(&task.repo_id).await?;
        let (forge, pr) = match pr.map(str::trim).filter(|p| !p.is_empty()) {
            // Boxed: these futures are large, and inline they overflow a debug build's stack.
            Some(link) => Box::pin(self.link_named_pr(&task, &repo, link)).await?,
            None => Box::pin(self.linked_pr(&task, &repo, wait)).await?,
        };
        let (owner, name, number) = (pr.owner.as_str(), pr.repo.as_str(), pr.number);
        // The turn-end catch-up is about the linked PR: a result for another one is not its.
        let is_linked = self
            .store
            .get_task(&task.id)
            .await?
            .pr()
            .is_some_and(|l| l.is(repo.full_name.as_deref(), &pr.full_repo(), number));
        let key = PrKey::new(&forge, owner, name, number);

        // A message released an earlier wait in this turn and the agent has not moved on yet:
        // claude hands it the message at the next tool boundary, so holding again would keep
        // it from reading it.
        let unread = !wait.is_zero() && crate::state::lock(&self.ci_released).contains(&task.id);
        let wait = if unread { Duration::ZERO } else { wait };
        // While held open the task shows "waiting on CI" (cleared on any exit, even when the
        // request is dropped because the agent was stopped).
        let blocked = (!wait.is_zero()).then(|| WaitingOnCi::new(self, &task.id));
        if blocked.is_some() {
            self.emit_task_updated_quiet(&task.id).await;
        }
        let mut last_nudge: Option<Instant> = None;
        let mut refetched = false;
        let mut refetched_empty = false;
        // The head the mirror shows, and since when this call has seen it: the grace before
        // "no checks" is believed runs from there, not from the call's start.
        let mut head = HeadWatch::default();
        // Without `sha`: the commit to wait for, worked out once per mirrored head.
        let mut implied: Option<(String, Option<String>)> = None;
        loop {
            let detail = self.mirrored_pr(&key).await?;
            let waited = start.elapsed();
            let out_of_time = waited >= wait;
            if let Some(d) = &detail {
                let seen = head.seen(&d.head_sha);
                if sha.is_none() && implied.as_ref().is_none_or(|(h, _)| *h != d.head_sha) {
                    implied = Some((d.head_sha.clone(), pushed_head(&repo, d).await));
                }
                let sha = sha.or(implied.as_ref().and_then(|(_, w)| w.as_deref()));
                let (settled, on_sha) = settled(d, sha, expect, seen);
                // The mirror may predate a re-run of the failed check (no hint came for it):
                // read the PR from the forge once before reporting a failure.
                if settled && d.checks.failed > 0 && !refetched {
                    refetched = true;
                    let pr = orochi_forge::PrRef::new(owner, name, number);
                    let fetch =
                        orochi_forge::api_log::scope("ci_status", self.fetch_pr_now(&forge, pr));
                    let _ = tokio::time::timeout(Duration::from_secs(20), fetch).await;
                    continue;
                }
                // No checks in the mirror: it may only be behind (a poll or hint came late, and a
                // call that does not wait never nudges it). Read the PR from the forge once
                // before reporting that CI has none.
                if d.checks.conclusion == ChecksConclusion::None && !refetched_empty {
                    refetched_empty = true;
                    let pr = orochi_forge::PrRef::new(owner, name, number);
                    let fetch =
                        orochi_forge::api_log::scope("ci_status", self.fetch_pr_now(&forge, pr));
                    let _ = tokio::time::timeout(Duration::from_secs(20), fetch).await;
                    continue;
                }
                if settled || out_of_time {
                    if settled && on_sha && is_linked {
                        crate::state::lock(&self.ci_reported)
                            .insert(task.id.clone(), d.head_sha.clone());
                    }
                    let mut v = render(d, settled, on_sha, sha, expect, waited);
                    if unread && !settled {
                        v["interrupted"] = json!(true);
                        v["message"] = json!(
                            "Not waiting: the user sent you a message you have not answered yet \
                             (you will read it next). Deal with it, then call ci_status again."
                        );
                    }
                    return Ok(v);
                }
            } else if waited >= wait.max(MIRROR_GRACE) {
                let host = self
                    .forge_runtime(&forge)
                    .map(|rt| rt.cfg.host.clone())
                    .unwrap_or_default();
                return Err(ApiError::NotFound(format!(
                    "orochi has not mirrored PR #{number} after {}s: forge {forge:?} ({host}) \
                     did not return it. If the PR is on another host, configure a forge for it; \
                     otherwise try again shortly",
                    waited.as_secs()
                )));
            }
            // With octobot connected its hints keep the PR fresh: refresh it no more often
            // than the forge polls anyway (`poll_interval_secs`; 0 = never).
            let octobot = self.forge_runtime(&forge).and_then(|rt| {
                rt.octobot_live
                    .load(Ordering::Relaxed)
                    .then_some(rt.cfg.poll_interval_secs)
            });
            if nudge_due(octobot, detail.is_some(), last_nudge.map(|t| t.elapsed())) {
                last_nudge = Some(Instant::now());
                match &detail {
                    // Mirrored: refetch it like a finished check suite (coalesced with hints).
                    Some(_) => {
                        if let Some(rt) = self.forge_runtime(&forge) {
                            self.queue_forge_refresh(
                                &forge,
                                Target {
                                    host: Some(rt.cfg.host.clone()),
                                    owner: owner.to_string(),
                                    repo: name.to_string(),
                                    numbers: vec![number],
                                    // Refreshes like a finished check suite would (an
                                    // unknown event always refreshes); named for the API log.
                                    event: "ci_status wait".into(),
                                    action: String::new(),
                                    repeated: false,
                                },
                            );
                        }
                    }
                    // Not mirrored: fetch it by number. A hint (octobot's included) would only
                    // start a full poll, whose searches lag behind new PRs and miss ones that do
                    // not involve the user (pushed under another identity).
                    None => {
                        let state = self.clone();
                        let (forge, pr) =
                            (forge.clone(), orochi_forge::PrRef::new(owner, name, number));
                        tokio::spawn(orochi_forge::api_log::scope("ci_status", async move {
                            state.fetch_pr_now(&forge, pr).await
                        }));
                    }
                }
            }
            let nap = POLL_EVERY.min(wait.saturating_sub(waited).max(Duration::from_millis(200)));
            let released = match &blocked {
                Some(b) => tokio::select! {
                    _ = tokio::time::sleep(nap) => false,
                    _ = b.released.notified() => true,
                },
                None => {
                    tokio::time::sleep(nap).await;
                    false
                }
            };
            if released {
                // A user message is on its way to the agent: hand control back so it can read
                // it. CI keeps running; the agent can call this again.
                let waited = start.elapsed();
                let mut v = match self.mirrored_pr(&key).await? {
                    Some(d) => {
                        let seen = head.seen(&d.head_sha);
                        let sha = sha.or(implied
                            .as_ref()
                            .filter(|(h, _)| *h == d.head_sha)
                            .and_then(|(_, w)| w.as_deref()));
                        let (settled, on_sha) = settled(&d, sha, expect, seen);
                        render(&d, settled, on_sha, sha, expect, waited)
                    }
                    None => json!({"settled": false, "waiting_for_sha": sha}),
                };
                v["interrupted"] = json!(true);
                v["message"] = json!(
                    "Released early: the user sent you a message (you will read it next). CI \
                     was not finished; call ci_status again when you have dealt with it."
                );
                return Ok(v);
            }
        }
    }

    /// The task's own PR and the forge that mirrors it.
    async fn linked_pr(
        self: &Arc<Self>,
        task: &Task,
        repo: &Repo,
        wait: Duration,
    ) -> ApiResult<(String, PrRef)> {
        // The agent may have moved to another branch (and PR) since the link was made at the
        // last turn end, e.g. landing a second PR in one turn: follow the branch now so the
        // answer is about the PR it just pushed, not the old one.
        let mut linked = task.pr();
        if linked.is_some() {
            if let Err(e) = self.follow_branch(&task.id).await {
                tracing::debug!(task = %task.id, error = %e, "ci_status: following the branch failed");
            }
            linked = self.store.get_task(&task.id).await?.pr();
        }
        let linked = match linked {
            Some(l) => l,
            None => self.await_task_pr(&task.id, wait).await?.ok_or_else(|| {
                ApiError::Conflict(
                    "this task has no pull request yet; push and open one first (if you just \
                     opened it, call again shortly). If the PR is in another repo (this one is \
                     a fork), name it with `pr`"
                        .into(),
                )
            })?,
        };
        let pr = crate::branches::pr_ref(repo, &linked)
            .ok_or_else(|| ApiError::Conflict("the task's repo has no owner/name".into()))?;
        let forge = self.ci_forge(repo, &pr.owner)?;
        Ok((forge, pr))
    }

    /// [`Self::named_pr`], mirrored, and linked to the task when it is its branch's PR.
    async fn link_named_pr(
        self: &Arc<Self>,
        task: &Task,
        repo: &Repo,
        link: &str,
    ) -> ApiResult<(String, PrRef)> {
        let (forge, pr) = self.named_pr(repo, link).await?;
        let key = PrKey::new(&forge, &pr.owner, &pr.repo, pr.number);
        if self.mirrored_pr(&key).await?.is_none() {
            let fetch = Box::pin(self.fetch_pr_now(&forge, pr.clone()));
            let fetch = orochi_forge::api_log::scope("ci_status", fetch);
            let _ = tokio::time::timeout(Duration::from_secs(20), fetch).await;
        }
        if let Err(e) = Box::pin(self.follow_branch(&task.id)).await {
            tracing::debug!(task = %task.id, error = %e, "ci_status: following the branch failed");
        }
        Ok((forge, pr))
    }

    /// The PR `link` (URL or `owner/repo#n`) names, and the forge that mirrors it. It must
    /// belong to the task's repo: a PR of it, or one of another repo on the same forge (the
    /// upstream of a fork) whose head is in it. Anything else is refused before it is mirrored,
    /// so an agent cannot fill the inbox with PRs that are not the user's.
    pub(crate) async fn named_pr(&self, repo: &Repo, link: &str) -> ApiResult<(String, PrRef)> {
        let link = orochi_core::parse_pr_link(link).ok_or_else(|| {
            ApiError::BadRequest(format!(
                "{link:?} is not a pull request: give its URL or `owner/repo#number`"
            ))
        })?;
        let full = repo
            .full_name
            .as_deref()
            .ok_or_else(|| ApiError::Conflict("the task's repo has no owner/name".into()))?;
        let forge = self.ci_forge(repo, &link.owner)?;
        let rt = self
            .forge_runtime(&forge)
            .ok_or_else(|| ApiError::NotFound(format!("forge {forge} is not configured")))?;
        if let Some(host) = link.host.filter(|h| !h.eq_ignore_ascii_case(&rt.cfg.host)) {
            return Err(ApiError::Conflict(format!(
                "the PR is on {host}, but this task's repo is on forge {forge:?} ({})",
                rt.cfg.host
            )));
        }
        let pr = PrRef::new(link.owner, link.repo, link.number);
        if pr.full_repo().eq_ignore_ascii_case(full) {
            return Ok((forge, pr));
        }
        let key = PrKey::new(&forge, &pr.owner, &pr.repo, pr.number);
        let detail = match self.mirrored_pr(&key).await? {
            Some(d) => d,
            None => {
                let client = self.forge_client(&forge).await?;
                orochi_forge::api_log::scope("ci_status", client.pr_detail(&pr))
                    .await
                    .map_err(|e| ApiError::Upstream(format!("reading {pr} failed: {e}")))?
            }
        };
        if !detail
            .head_repo
            .as_deref()
            .is_some_and(|h| h.eq_ignore_ascii_case(full))
        {
            return Err(ApiError::Conflict(format!(
                "{pr} does not come from this task's repo ({full}): its head is in {}. Only PRs \
                 opened from {full} or in it can be watched",
                detail.head_repo.as_deref().unwrap_or("a deleted repo")
            )));
        }
        // The forge's own spelling of owner and repo.
        Ok((forge, detail.pr))
    }

    /// The id of the forge that mirrors the PRs of `repo` and of its upstream; `owner` is the owner
    /// of the PR's repo (it may be excluded). It is the repo's own forge, else the one serving its
    /// remote's host. Without one the PR is never mirrored, so waiting would only run out the
    /// clock: say which forge is missing and how to check CI instead.
    pub(crate) fn ci_forge(&self, repo: &Repo, owner: &str) -> ApiResult<String> {
        if let Some(rt) = repo
            .forge_id
            .as_deref()
            .and_then(|id| self.forge_runtime(id))
        {
            if !rt.cfg.is_excluded(owner) {
                return Ok(rt.cfg.id.clone());
            }
        } else if let Some(rt) = self
            .forge_for_repo(repo)
            .filter(|rt| !rt.cfg.is_excluded(owner))
        {
            return Ok(rt.cfg.id.clone());
        }
        let host = orochi_git::parse_remote_url(&repo.remote_url)
            .map(|s| s.host)
            .unwrap_or_else(|_| repo.remote_url.clone());
        let why = match self.forge_runtimes().as_slice() {
            [] => "no forge is configured".to_string(),
            rts => match rts.iter().find(|r| r.cfg.is_excluded(owner)) {
                Some(rt) => format!("forge {:?} excludes owner {owner:?}", rt.cfg.id),
                None => format!("no configured forge serves {host}"),
            },
        };
        Err(ApiError::Conflict(format!(
            "{why}, so orochi does not mirror this PR and cannot report its CI; check it with \
             the forge's own tools instead (e.g. `gh pr checks`)"
        )))
    }

    /// The task has no PR linked yet; the agent may have just opened one (links are made at
    /// turn end). Follow the task's branch now, fetching a PR the agent's output names, and
    /// keep trying for up to `wait` (capped at [`MIRROR_GRACE`]; one try when not waiting).
    async fn await_task_pr(
        self: &Arc<Self>,
        task: &TaskId,
        wait: Duration,
    ) -> ApiResult<Option<TaskPr>> {
        let start = Instant::now();
        let mut fetched: Option<TaskPr> = None;
        loop {
            match self.follow_branch(task).await {
                Ok(Some(pr)) if fetched.as_ref() != Some(&pr) => {
                    fetched = Some(pr.clone());
                    orochi_forge::api_log::scope("ci_status", self.link_created_pr(task, pr)).await;
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::debug!(%task, error = %e, "ci_status: following the branch failed")
                }
            }
            if let Some(pr) = self.store.get_task(task).await?.pr() {
                return Ok(Some(pr));
            }
            if start.elapsed() + POLL_EVERY > wait.min(MIRROR_GRACE) {
                return Ok(None);
            }
            tokio::time::sleep(POLL_EVERY).await;
        }
    }

    /// A work task ended its turn `waiting`: if its PR's CI has already finished on the head
    /// the agent did not hear about, replay `ChecksCompleted` to the rules so the "resume after
    /// CI finishes" wake still comes. The event may have fired while the turn ran (the verdict
    /// is cleared then, so a rule's `agent_status = waiting` did not match), or the mirror may
    /// lag: the PR is fetched first, which fires the event itself when it moved. A rule fires
    /// at most once per PR, event and head (its dedupe), so this never wakes the agent twice.
    pub(crate) async fn catch_up_ci_finished(self: Arc<Self>, tid: TaskId) {
        if let Err(e) = self.catch_up_ci_finished_inner(&tid).await {
            tracing::debug!(%tid, error = %e, "ci catch-up skipped");
        }
    }

    async fn catch_up_ci_finished_inner(self: &Arc<Self>, tid: &TaskId) -> ApiResult<()> {
        let task = self.store.get_task(tid).await?;
        let Some(linked) = task
            .pr()
            .filter(|_| task.kind == orochi_core::TaskKind::Work)
        else {
            return Ok(());
        };
        let repo = self.store.get_repo(&task.repo_id).await?;
        let Some(pr) = crate::branches::pr_ref(&repo, &linked) else {
            return Ok(());
        };
        let forge = self.ci_forge(&repo, &pr.owner)?;
        let key = PrKey::new(&forge, &pr.owner, &pr.repo, pr.number);
        let fetch = orochi_forge::api_log::scope("ci catch-up", self.fetch_pr_now(&forge, pr));
        let _ = tokio::time::timeout(Duration::from_secs(20), fetch).await;
        let (Some(d), Some(row)) = (
            self.mirrored_pr(&key).await?,
            self.store.find_pr(&key).await?,
        ) else {
            return Ok(());
        };
        if d.state != PrState::Open || !d.checks.conclusion.is_terminal() {
            return Ok(());
        }
        if crate::state::lock(&self.ci_reported).get(tid) == Some(&d.head_sha) {
            return Ok(());
        }
        // Still waiting? A message may have started another turn meanwhile.
        if self.store.get_task_view(tid).await?.agent_status
            != Some(orochi_core::AgentStatus::Waiting)
        {
            return Ok(());
        }
        let Some(me) = self.forge_runtime(&forge).and_then(|rt| rt.status().me) else {
            return Ok(());
        };
        tracing::info!(%tid, pr = %row.key(), head = %d.head_sha,
            "turn ended waiting on finished CI; replaying ChecksCompleted to the rules");
        self.feed_rules(crate::rule_engine::ForgeNote {
            key: row.key(),
            event: orochi_forge::ForgeEvent::ChecksCompleted {
                pr: d.pr.clone(),
                conclusion: d.checks.conclusion,
                head_sha: d.head_sha.clone(),
            },
            role: row.my_role,
            detail: d,
            me,
        });
        Ok(())
    }

    pub(crate) async fn mirrored_pr(&self, key: &PrKey) -> ApiResult<Option<PrDetail>> {
        // The lookup ignores the case of owner and repo (the task's repo name may differ from
        // the forge's), so the stored key may not equal `key`.
        let m = self.store.pr_details(Some(key)).await?;
        Ok(m.into_values()
            .next()
            .and_then(|v| serde_json::from_value::<PrDetail>(v).ok()))
    }
}

/// Marks a task as blocked on CI for as long as it lives.
struct WaitingOnCi {
    state: Arc<AppState>,
    task: TaskId,
    /// Notified when a user message arrives for the task.
    released: Arc<tokio::sync::Notify>,
}

impl WaitingOnCi {
    fn new(state: &Arc<AppState>, task: &TaskId) -> Self {
        state.store.set_waiting_on(task, Some("ci"));
        let released = Arc::new(tokio::sync::Notify::new());
        crate::state::lock(&state.ci_waits).insert(task.clone(), released.clone());
        Self {
            state: state.clone(),
            task: task.clone(),
            released,
        }
    }
}

impl Drop for WaitingOnCi {
    fn drop(&mut self) {
        self.state.store.set_waiting_on(&self.task, None);
        crate::state::lock(&self.state.ci_waits).remove(&self.task);
        let (state, task) = (self.state.clone(), self.task.clone());
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move { state.emit_task_updated_quiet(&task).await });
        }
    }
}

/// The entries of `expect` that match no check of `d` yet. An entry matches a check's name
/// ignoring case; one ending in `*` matches names starting with the rest.
fn missing_checks<'a>(d: &PrDetail, expect: &'a [String]) -> Vec<&'a str> {
    expect
        .iter()
        .map(|e| e.trim())
        .filter(|e| !e.is_empty())
        .filter(|e| {
            let e = e.to_lowercase();
            !d.checks.items.iter().any(|i| {
                let name = i.name.to_lowercase();
                match e.strip_suffix('*') {
                    Some(prefix) => name.starts_with(prefix),
                    None => name == e,
                }
            })
        })
        .collect()
}

/// Whether `expect` names at least one check and every check it names has run and none
/// failed (at least one passed): the checks the caller cares about are done, so others still
/// running (a slow code scan, say) are not waited for.
fn expected_passed(d: &PrDetail, expect: &[String]) -> bool {
    let wanted: Vec<String> = expect
        .iter()
        .map(|e| e.trim().to_lowercase())
        .filter(|e| !e.is_empty())
        .collect();
    if wanted.is_empty() || !missing_checks(d, expect).is_empty() {
        return false;
    }
    let matched: Vec<&CheckItem> = d
        .checks
        .items
        .iter()
        .filter(|i| {
            let name = i.name.to_lowercase();
            wanted.iter().any(|e| match e.strip_suffix('*') {
                Some(prefix) => name.starts_with(prefix),
                None => name == *e,
            })
        })
        .collect();
    matched
        .iter()
        .all(|i| matches!(i.status, CheckStatus::Passed | CheckStatus::Skipped))
        && matched.iter().any(|i| i.status == CheckStatus::Passed)
}

/// The PR head a wait has seen, and since when.
#[derive(Default)]
struct HeadWatch(Option<(String, Instant)>);

impl HeadWatch {
    /// How long `head` has been the mirrored head during this call (zero when it just changed).
    fn seen(&mut self, head: &str) -> Duration {
        match &self.0 {
            Some((h, t)) if h == head => t.elapsed(),
            _ => {
                self.0 = Some((head.to_string(), Instant::now()));
                Duration::ZERO
            }
        }
    }
}

/// For a call without `sha`: the commit last pushed to the PR's branch from this clone
/// (`refs/remotes/origin/<branch>` in the bare repo, which a push updates), when the mirror
/// still shows an older one. "Older" means a commit this clone has and its branch has moved on
/// from; a head the clone has never seen was pushed by someone else, so the mirror is trusted.
/// `None` when the mirror is current, the head is in a fork, or git cannot tell.
async fn pushed_head(repo: &Repo, d: &PrDetail) -> Option<String> {
    if let (Some(h), Some(f)) = (d.head_repo.as_deref(), repo.full_name.as_deref()) {
        if !h.eq_ignore_ascii_case(f) {
            return None;
        }
    }
    let bare = &repo.bare_path;
    let refname = format!("refs/remotes/origin/{}", d.head_ref);
    let local = orochi_git::ref_commit(bare, &refname).await.ok()??;
    if local == d.head_sha {
        return None;
    }
    let known = orochi_git::resolve_commit_sha(bare, &d.head_sha)
        .await
        .ok()?
        .is_some();
    known.then_some(local)
}

/// Whether the checks of `d` have settled, and whether `d` is the commit the caller pushed.
/// `seen`: how long `d`'s head has been in view, for the grace before "no checks" counts.
fn settled(d: &PrDetail, sha: Option<&str>, expect: &[String], seen: Duration) -> (bool, bool) {
    let on_sha = sha.is_none_or(|s| !s.trim().is_empty() && d.head_sha.starts_with(s.trim()));
    let c = d.checks.conclusion;
    // Checks the caller expects that have not registered yet: a pass is not final, and "no
    // checks" is not believed however long it lasts.
    let complete = missing_checks(d, expect).is_empty();
    // A failed check settles it even while others still run: the fix need not wait for them.
    let settled = d.state != PrState::Open
        || (on_sha
            && (d.checks.failed > 0
                || expected_passed(d, expect)
                || (complete
                    && (c.is_terminal()
                        || (c == ChecksConclusion::None && seen >= NO_CHECKS_GRACE)))));
    (settled, on_sha)
}

fn render(
    d: &PrDetail,
    settled: bool,
    on_sha: bool,
    sha: Option<&str>,
    expect: &[String],
    waited: Duration,
) -> Value {
    let c = &d.checks;
    let missing = missing_checks(d, expect);
    let failing = c.conclusion == ChecksConclusion::Pending && c.failed > 0;
    // The expected checks passed while others still run: that is the answer.
    let expected_only = settled
        && c.conclusion == ChecksConclusion::Pending
        && !failing
        && expected_passed(d, expect);
    let state = match c.conclusion {
        ChecksConclusion::None => "none",
        ChecksConclusion::Pending if failing => "failure",
        ChecksConclusion::Pending if expected_only => "success",
        ChecksConclusion::Pending => "pending",
        ChecksConclusion::Success => "success",
        ChecksConclusion::Failure => "failure",
    };
    let failed: Vec<Value> = c
        .items
        .iter()
        .filter(|i| i.status == CheckStatus::Failed)
        .map(|i| json!({"name": i.name, "detail": i.detail, "url": i.url}))
        .collect();
    let message = if d.state == PrState::Merged {
        "The PR is merged.".to_string()
    } else if d.state != PrState::Open {
        "The PR is closed.".to_string()
    } else if !on_sha {
        format!(
            "orochi has not seen commit {} on the PR yet (it has {}); call again shortly.",
            sha.unwrap_or("").trim(),
            d.head_sha.chars().take(8).collect::<String>()
        )
    } else if failing {
        format!(
            "CI is failing: {} ({} of {} checks still running). Read the failing check's log \
             (`gh run view --log-failed`, or its url) and fix it; no need to wait for the rest.",
            c.failed_names.join(", "),
            c.pending,
            c.total
        )
    } else if expected_only {
        let running: Vec<&str> = c
            .items
            .iter()
            .filter(|i| i.status == CheckStatus::Pending)
            .map(|i| i.name.as_str())
            .collect();
        format!(
            "CI passed: every expected check passed. Not waiting for the {} other check(s) still \
             running ({}); they do not gate this PR.",
            running.len(),
            running.join(", ")
        )
    } else if !settled
        && (!missing.is_empty() || c.conclusion == ChecksConclusion::None)
        && orochi_core::pr::pr_has_conflicts(d.mergeable, d.mergeable_state.as_deref())
    {
        // GitHub runs no `pull_request` workflows on a PR that conflicts with its base: the
        // checks will not start, so waiting for them is not "waiting".
        "The PR has merge conflicts with its base, so its CI will not start: rebase onto the \
         base branch and push, then call again."
            .to_string()
    } else if !settled && !missing.is_empty() {
        format!(
            "Waiting for expected checks that have not started yet: {} ({} of {} started checks \
             pending). Call again to keep waiting.",
            missing.join(", "),
            c.pending,
            c.total
        )
    } else if !settled && c.conclusion == ChecksConclusion::None {
        "No checks have registered on this commit yet: CI may not have started. Call again with \
         `wait_secs` (60 or more to be sure the PR has none) and `expect_checks`."
            .to_string()
    } else if !settled {
        format!(
            "CI is still running ({} of {} checks pending). Call again to keep waiting.",
            c.pending, c.total
        )
    } else {
        // Without `expect_checks` a pass (or "no checks") may be only the checks that had
        // registered by then: say so, since agents tend to take it as final.
        let unchecked = if expect.iter().all(|e| e.trim().is_empty()) {
            " No `expect_checks` given, so checks that had not started yet are not counted: if \
             the PR has more, call again with `expect_checks` naming the ones that gate it."
        } else {
            ""
        };
        match c.conclusion {
            ChecksConclusion::Success => format!("CI passed ({} checks).{unchecked}", c.total),
            ChecksConclusion::Failure => format!(
                "CI failed: {}. Read the failing check's log (`gh run view --log-failed`, or its \
                 url) and fix it.",
                c.failed_names.join(", ")
            ),
            _ => format!("The PR has no checks.{unchecked}"),
        }
    };
    json!({
        "pr": format!("{}/{}#{}", d.pr.owner, d.pr.repo, d.pr.number),
        "head_sha": d.head_sha,
        // The commit the caller asked about (`sha`); results for another head do not settle.
        "waiting_for_sha": sha,
        "on_sha": on_sha,
        "pr_state": d.state,
        "ci": state,
        "settled": settled,
        "total": c.total,
        "passed": c.passed,
        "failed": c.failed,
        "pending": c.pending,
        "failed_checks": failed,
        "missing_checks": missing,
        // Every check by name, so a later call can pass them as `expect_checks`.
        "checks": c.items.iter().map(|i| json!({"name": i.name, "status": i.status})).collect::<Vec<_>>(),
        "waited_secs": waited.as_secs(),
        "message": message,
    })
}

/// Whether the wait should ask the forge for the PR now (`since_last`: time since it last did).
/// `octobot`: the forge's `poll_interval_secs` while its octobot stream is connected. Its hints
/// keep a mirrored PR fresh, so the PR is refreshed no more often than the forge polls (never
/// when polling is manual); a PR the mirror lacks is fetched once at the start. Without octobot,
/// the PR is refreshed at once and then every [`NUDGE_EVERY`].
fn nudge_due(octobot: Option<u64>, mirrored: bool, since_last: Option<Duration>) -> bool {
    match (octobot, since_last) {
        (None, None) => true,
        (None, Some(t)) => t >= NUDGE_EVERY,
        (Some(_), None) if !mirrored => true,
        (Some(0), _) => false,
        (Some(secs), since) => since.unwrap_or_default() >= Duration::from_secs(secs),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orochi_forge::CheckItem;

    fn detail(c: ChecksConclusion, sha: &str) -> PrDetail {
        let mut d =
            orochi_forge::fake::sample_pr(PrRef::new("o", "r", 1), "me", chrono::Utc::now());
        d.head_sha = sha.into();
        d.checks.conclusion = c;
        d
    }
    const S: Duration = Duration::from_secs(1);

    #[test]
    fn octobot_hints_replace_polling_except_for_an_unmirrored_pr() {
        let later = Some(NUDGE_EVERY);
        let soon = Some(NUDGE_EVERY - S);
        let poll = Some(900);
        let at_poll = Some(Duration::from_secs(900));
        // octobot connected: a mirrored PR is left to its hints; one it lacks is fetched once.
        assert!(!nudge_due(poll, true, None));
        assert!(!nudge_due(poll, true, later));
        assert!(nudge_due(poll, false, None));
        assert!(!nudge_due(poll, false, later));
        // ... and refreshed no more often than the forge polls (never when it polls manually).
        assert!(nudge_due(poll, true, at_poll));
        assert!(nudge_due(poll, false, at_poll));
        assert!(!nudge_due(Some(0), true, at_poll));
        assert!(!nudge_due(Some(0), true, None));
        assert!(nudge_due(Some(0), false, None));
        // Not connected: refresh at once, then every NUDGE_EVERY.
        for mirrored in [true, false] {
            assert!(nudge_due(None, mirrored, None));
            assert!(!nudge_due(None, mirrored, soon));
            assert!(nudge_due(None, mirrored, later));
        }
    }

    #[test]
    fn settles_on_a_terminal_result_for_the_pushed_commit_only() {
        let ok = detail(ChecksConclusion::Success, "abc1234");
        assert_eq!(settled(&ok, None, &[], S), (true, true));
        assert_eq!(settled(&ok, Some("abc12"), &[], S), (true, true));
        // The mirror still has the previous head: its green result is not ours.
        assert_eq!(settled(&ok, Some("ffff"), &[], S), (false, false));
        assert_eq!(settled(&ok, Some(" "), &[], S), (false, false));
        let pending = detail(ChecksConclusion::Pending, "abc1234");
        assert_eq!(settled(&pending, None, &[], S), (false, true));
        assert_eq!(settled(&pending, None, &[], S), (false, true));
        assert!(settled(&detail(ChecksConclusion::Failure, "a"), None, &[], S).0);
    }

    #[test]
    fn the_first_failed_check_settles_while_others_still_run() {
        let mut d = detail(ChecksConclusion::Pending, "abc1234");
        d.checks.total = 3;
        d.checks.pending = 2;
        d.checks.failed = 1;
        d.checks.failed_names = vec!["lint".into()];
        assert_eq!(settled(&d, Some("abc"), &[], S), (true, true));
        // Not for an older head's failure.
        assert_eq!(settled(&d, Some("ffff"), &[], S), (false, false));
        let v = render(&d, true, true, None, &[], S);
        assert_eq!(v["ci"], "failure");
        assert!(v["message"]
            .as_str()
            .unwrap()
            .contains("2 of 3 checks still running"));
    }

    #[test]
    fn no_checks_settles_only_after_the_grace_period() {
        let none = detail(ChecksConclusion::None, "abc");
        assert!(!settled(&none, None, &[], S).0);
        assert!(settled(&none, None, &[], NO_CHECKS_GRACE).0);
    }

    #[test]
    fn a_closed_pr_is_settled() {
        let mut d = detail(ChecksConclusion::Pending, "abc");
        d.state = PrState::Merged;
        assert!(settled(&d, None, &[], S).0);
        assert_eq!(
            render(&d, true, true, None, &[], S)["message"],
            "The PR is merged."
        );
    }

    #[test]
    fn render_lists_the_failed_checks_with_links() {
        let mut d = detail(ChecksConclusion::Failure, "abc1234");
        d.checks.total = 2;
        d.checks.failed = 1;
        d.checks.passed = 1;
        d.checks.failed_names = vec!["lint".into()];
        d.checks.items = vec![
            CheckItem {
                name: "lint".into(),
                status: CheckStatus::Failed,
                detail: "failure".into(),
                url: Some("https://ci/1".into()),
            },
            CheckItem {
                name: "build".into(),
                status: CheckStatus::Passed,
                ..Default::default()
            },
        ];
        let v = render(&d, true, true, None, &[], S);
        assert_eq!(v["ci"], "failure");
        assert_eq!(v["settled"], true);
        assert_eq!(v["failed_checks"].as_array().unwrap().len(), 1);
        assert_eq!(v["failed_checks"][0]["url"], "https://ci/1");
        assert!(v["message"].as_str().unwrap().contains("lint"));
        let wrong = render(&d, false, false, Some("ffff"), &[], S);
        assert!(wrong["message"]
            .as_str()
            .unwrap()
            .contains("not seen commit ffff"));
        assert_eq!(wrong["waiting_for_sha"], "ffff");
        assert_eq!(wrong["on_sha"], false);
    }

    #[test]
    fn expected_checks_hold_a_pass_until_they_exist() {
        let mut d = detail(ChecksConclusion::Success, "abc1234");
        d.checks.total = 1;
        d.checks.passed = 1;
        d.checks.items = vec![CheckItem {
            name: "lint".into(),
            status: CheckStatus::Passed,
            ..Default::default()
        }];
        let expect = vec!["LINT".to_string(), "build*".to_string()];
        // `build (ubuntu)` has not registered: lint's pass is not the answer yet.
        assert_eq!(settled(&d, Some("abc"), &expect, S), (false, true));
        let v = render(&d, false, true, None, &expect, S);
        assert_eq!(v["missing_checks"], json!(["build*"]));
        assert!(v["message"]
            .as_str()
            .unwrap()
            .contains("not started yet: build*"));
        // Nor does running out of time turn the missing check into a pass.
        assert!(!settled(&d, Some("abc"), &expect, S).0);
        d.checks.items.push(CheckItem {
            name: "build (ubuntu)".into(),
            status: CheckStatus::Pending,
            ..Default::default()
        });
        d.checks.conclusion = ChecksConclusion::Pending;
        assert!(!settled(&d, Some("abc"), &expect, S).0);
        d.checks.conclusion = ChecksConclusion::Success;
        assert_eq!(settled(&d, Some("abc"), &expect, S), (true, true));
        assert_eq!(
            render(&d, true, true, None, &expect, S)["missing_checks"],
            json!([])
        );
    }

    #[test]
    fn expected_checks_passing_settle_without_waiting_for_the_rest() {
        let mut d = detail(ChecksConclusion::Pending, "abc");
        let item = |name: &str, status| CheckItem {
            name: name.into(),
            status,
            ..Default::default()
        };
        d.checks.items = vec![
            item("Service", CheckStatus::Passed),
            item("Web", CheckStatus::Pending),
            item("CodeQL", CheckStatus::Pending),
        ];
        d.checks.total = 3;
        d.checks.passed = 1;
        d.checks.pending = 2;
        let expect = vec!["service".to_string(), "Web".to_string()];
        assert!(!settled(&d, None, &expect, S).0);
        d.checks.items[1].status = CheckStatus::Passed;
        d.checks.passed = 2;
        d.checks.pending = 1;
        assert!(settled(&d, None, &expect, S).0);
        let v = render(&d, true, true, None, &expect, S);
        assert_eq!(v["ci"], "success", "{v}");
        assert!(v["message"].as_str().unwrap().contains("CodeQL"), "{v}");
        // Without `expect_checks` it still waits for everything.
        assert!(!settled(&d, None, &[], S).0);
        assert!(!v["message"]
            .as_str()
            .unwrap()
            .contains("No `expect_checks`"));
        // A skipped expected check alone is not a pass.
        d.checks.items[0].status = CheckStatus::Skipped;
        d.checks.items[1].status = CheckStatus::Skipped;
        assert!(!settled(&d, None, &expect, S).0);
    }

    #[test]
    fn expected_checks_do_not_delay_a_failure_or_believe_no_checks() {
        let mut d = detail(ChecksConclusion::Pending, "abc");
        d.checks.failed = 1;
        let expect = vec!["build".to_string()];
        assert!(settled(&d, None, &expect, S).0);
        let none = detail(ChecksConclusion::None, "abc");
        assert!(!settled(&none, None, &expect, NO_CHECKS_GRACE).0);
        // Blank entries expect nothing.
        assert!(settled(&none, None, &[" ".to_string()], NO_CHECKS_GRACE).0);
    }

    #[test]
    fn checks_that_cannot_start_on_a_conflicting_pr_say_so() {
        let mut d = detail(ChecksConclusion::None, "abc");
        let expect = vec!["Service".to_string(), "Web".to_string()];
        let v = render(&d, false, true, None, &expect, S);
        assert!(v["message"]
            .as_str()
            .unwrap()
            .contains("not started yet: Service, Web"));
        d.mergeable = Some(false);
        let v = render(&d, false, true, None, &expect, S);
        assert!(
            v["message"].as_str().unwrap().contains("merge conflicts"),
            "{v}"
        );
    }

    #[test]
    fn head_watch_restarts_the_clock_when_the_head_changes() {
        let mut h = HeadWatch::default();
        assert_eq!(h.seen("a"), Duration::ZERO);
        std::thread::sleep(Duration::from_millis(5));
        assert!(h.seen("a") > Duration::ZERO);
        assert_eq!(h.seen("b"), Duration::ZERO);
    }

    #[tokio::test]
    async fn without_sha_a_stale_mirror_waits_for_the_pushed_commit() {
        let dir = tempfile::tempdir().unwrap();
        let bare = dir.path().join(".bare");
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&bare)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        };
        std::fs::create_dir_all(&bare).unwrap();
        git(&["init", "--bare", "-q"]);
        let tree = git(&["hash-object", "-t", "tree", "-w", "--stdin"]);
        let old = git(&["commit-tree", &tree, "-m", "old"]);
        let new = git(&["commit-tree", &tree, "-m", "new"]);
        git(&["update-ref", "refs/remotes/origin/feat", &new]);
        let repo = Repo {
            id: "r".into(),
            name: "r".into(),
            full_name: Some("o/r".into()),
            root_path: dir.path().into(),
            bare_path: bare.clone(),
            remote_url: String::new(),
            default_branch: "main".into(),
            forge_id: None,
            pool_size: 1,
            created_at: chrono::Utc::now(),
            clone: None,
        };
        let mut d = detail(ChecksConclusion::Success, &old);
        d.head_ref = "feat".into();
        d.head_repo = Some("O/R".into());
        // The mirror still shows the commit the push replaced: wait for the pushed one.
        assert_eq!(pushed_head(&repo, &d).await.as_deref(), Some(new.as_str()));
        // It caught up.
        d.head_sha = new.clone();
        assert_eq!(pushed_head(&repo, &d).await, None);
        // A head this clone never had came from someone else's push: trust the mirror.
        d.head_sha = "0123456789abcdef0123456789abcdef01234567".into();
        assert_eq!(pushed_head(&repo, &d).await, None);
        // A fork's branch is not this clone's.
        d.head_sha = old;
        d.head_repo = Some("fork/r".into());
        assert_eq!(pushed_head(&repo, &d).await, None);
    }

    #[test]
    fn unsettled_no_checks_is_not_reported_as_running_or_final() {
        let none = detail(ChecksConclusion::None, "abc");
        let (settled, on_sha) = (settled(&none, None, &[], S), true);
        assert!(!settled.0);
        let v = render(&none, settled.0, on_sha, None, &[], S);
        assert_eq!(v["ci"], "none");
        assert_eq!(v["settled"], false);
        let m = v["message"].as_str().unwrap();
        assert!(m.contains("No checks have registered"), "{m}");
        assert!(!m.contains("still running"), "{m}");
    }

    #[test]
    fn a_pass_without_expected_checks_says_more_may_come() {
        let hint = "No `expect_checks` given";
        let msg = |d: &PrDetail, expect: &[String]| {
            render(d, true, true, None, expect, S)["message"]
                .as_str()
                .unwrap()
                .to_string()
        };
        let pass = detail(ChecksConclusion::Success, "abc");
        assert!(msg(&pass, &[]).contains(hint));
        assert!(msg(&detail(ChecksConclusion::None, "abc"), &[]).contains(hint));
        assert!(!msg(&pass, &["lint".to_string()]).contains(hint));
        assert!(!msg(&detail(ChecksConclusion::Failure, "abc"), &[]).contains(hint));
    }
}
