//! `ci_status` (MCP tool, `POST /internal/ci-status`): the CI state of the session's own PR,
//! optionally waiting for it to settle, so an agent that just pushed can act on the result in the
//! same turn instead of ending it and waiting for a wake-up message.
//!
//! Reads the mirrored PR detail (the forge poller and octobot hints keep it fresh) and, while
//! waiting, nudges a targeted refresh of the PR every [`NUDGE_EVERY`] so a missed hint cannot
//! stall the wait until the next full poll.

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use crate::webhook::Target;
use orochi_core::{PrKey, SessionId, TaskId};
use orochi_forge::{CheckStatus, ChecksConclusion, PrDetail, PrState};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The longest a single call may wait.
pub const MAX_WAIT: Duration = Duration::from_secs(1800);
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
    /// count as settled.
    pub async fn ci_status(
        self: &Arc<Self>,
        session_id: &SessionId,
        wait: Duration,
        sha: Option<&str>,
    ) -> ApiResult<Value> {
        let session = self.store.get_session(session_id).await?;
        let task = self.store.get_task(&session.task_id).await?;
        let number = task.pr_number.ok_or_else(|| {
            ApiError::Conflict("this task has no pull request yet; push and open one first".into())
        })?;
        let repo = self.store.get_repo(&task.repo_id).await?;
        let (owner, name) = repo
            .full_name
            .as_deref()
            .and_then(|f| f.split_once('/'))
            .ok_or_else(|| ApiError::Conflict("the task's repo has no owner/name".into()))?;
        let forge = repo
            .forge_id
            .clone()
            .or_else(|| self.forge_runtimes().first().map(|f| f.cfg.id.clone()))
            .ok_or_else(|| ApiError::Conflict("no forge is configured".into()))?;
        let key = PrKey::new(&forge, owner, name, number);

        let wait = wait.min(MAX_WAIT);
        // While held open the task shows "waiting on CI" (cleared on any exit, even when the
        // request is dropped because the agent was stopped).
        let blocked = (!wait.is_zero()).then(|| WaitingOnCi::new(self, &task.id));
        if blocked.is_some() {
            self.emit_task_updated_quiet(&task.id).await;
        }
        let start = Instant::now();
        let mut last_nudge: Option<Instant> = None;
        loop {
            let detail = self.mirrored_pr(&key).await?;
            let waited = start.elapsed();
            let out_of_time = waited >= wait;
            if let Some(d) = &detail {
                let (settled, on_sha) = settled(d, sha, waited, out_of_time);
                if settled || out_of_time {
                    return Ok(render(d, settled, on_sha, waited));
                }
            } else if waited >= wait.max(MIRROR_GRACE) {
                return Err(ApiError::NotFound(
                    "orochi has not mirrored this PR yet; try again shortly".into(),
                ));
            }
            if last_nudge.is_none_or(|t| t.elapsed() >= NUDGE_EVERY) {
                last_nudge = Some(Instant::now());
                // A PR that is not mirrored yet is fetched like one that was just opened;
                // hints about other PRs we do not track are dropped.
                let (event, action) = if detail.is_some() {
                    ("check_suite", "completed")
                } else {
                    ("pull_request", "opened")
                };
                if let Some(rt) = self.forge_runtime(&forge) {
                    self.queue_forge_refresh(
                        &forge,
                        Target {
                            host: Some(rt.cfg.host.clone()),
                            owner: owner.to_string(),
                            repo: name.to_string(),
                            numbers: vec![number],
                            event: event.into(),
                            action: action.into(),
                        },
                    );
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
                let mut v = match self.mirrored_pr(&key).await? {
                    Some(d) => render(&d, false, true, start.elapsed()),
                    None => json!({"settled": false}),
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

    async fn mirrored_pr(&self, key: &PrKey) -> ApiResult<Option<PrDetail>> {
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

/// Whether the checks of `d` have settled, and whether `d` is the commit the caller pushed.
fn settled(d: &PrDetail, sha: Option<&str>, waited: Duration, out_of_time: bool) -> (bool, bool) {
    let on_sha = sha.is_none_or(|s| !s.trim().is_empty() && d.head_sha.starts_with(s.trim()));
    let c = d.checks.conclusion;
    let settled = d.state != PrState::Open
        || (on_sha
            && (c.is_terminal()
                || (c == ChecksConclusion::None && (waited >= NO_CHECKS_GRACE || out_of_time))));
    (settled, on_sha)
}

fn render(d: &PrDetail, settled: bool, on_sha: bool, waited: Duration) -> Value {
    let c = &d.checks;
    let state = match c.conclusion {
        ChecksConclusion::None => "none",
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
            "orochi has not seen that commit on the PR yet (it has {}); call again shortly.",
            d.head_sha.chars().take(8).collect::<String>()
        )
    } else if !settled {
        format!(
            "CI is still running ({} of {} checks pending). Call again to keep waiting.",
            c.pending, c.total
        )
    } else {
        match c.conclusion {
            ChecksConclusion::Success => format!("CI passed ({} checks).", c.total),
            ChecksConclusion::Failure => format!(
                "CI failed: {}. Read the failing check's log (`gh run view --log-failed`, or its \
                 url) and fix it.",
                c.failed_names.join(", ")
            ),
            _ => "The PR has no checks.".to_string(),
        }
    };
    json!({
        "pr": format!("{}/{}#{}", d.pr.owner, d.pr.repo, d.pr.number),
        "head_sha": d.head_sha,
        "pr_state": d.state,
        "ci": state,
        "settled": settled,
        "total": c.total,
        "passed": c.passed,
        "failed": c.failed,
        "pending": c.pending,
        "failed_checks": failed,
        "waited_secs": waited.as_secs(),
        "message": message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use orochi_forge::{CheckItem, PrRef};

    fn detail(c: ChecksConclusion, sha: &str) -> PrDetail {
        let mut d =
            orochi_forge::fake::sample_pr(PrRef::new("o", "r", 1), "me", chrono::Utc::now());
        d.head_sha = sha.into();
        d.checks.conclusion = c;
        d
    }
    const S: Duration = Duration::from_secs(1);

    #[test]
    fn settles_on_a_terminal_result_for_the_pushed_commit_only() {
        let ok = detail(ChecksConclusion::Success, "abc1234");
        assert_eq!(settled(&ok, None, S, false), (true, true));
        assert_eq!(settled(&ok, Some("abc12"), S, false), (true, true));
        // The mirror still has the previous head: its green result is not ours.
        assert_eq!(settled(&ok, Some("ffff"), S, false), (false, false));
        assert_eq!(settled(&ok, Some(" "), S, false), (false, false));
        let pending = detail(ChecksConclusion::Pending, "abc1234");
        assert_eq!(settled(&pending, None, S, false), (false, true));
        assert_eq!(settled(&pending, None, S, true), (false, true));
        assert!(settled(&detail(ChecksConclusion::Failure, "a"), None, S, false).0);
    }

    #[test]
    fn no_checks_settles_only_after_the_grace_period_or_the_wait() {
        let none = detail(ChecksConclusion::None, "abc");
        assert!(!settled(&none, None, S, false).0);
        assert!(settled(&none, None, NO_CHECKS_GRACE, false).0);
        assert!(settled(&none, None, S, true).0);
    }

    #[test]
    fn a_closed_pr_is_settled() {
        let mut d = detail(ChecksConclusion::Pending, "abc");
        d.state = PrState::Merged;
        assert!(settled(&d, None, S, false).0);
        assert_eq!(render(&d, true, true, S)["message"], "The PR is merged.");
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
        let v = render(&d, true, true, S);
        assert_eq!(v["ci"], "failure");
        assert_eq!(v["settled"], true);
        assert_eq!(v["failed_checks"].as_array().unwrap().len(), 1);
        assert_eq!(v["failed_checks"][0]["url"], "https://ci/1");
        assert!(v["message"].as_str().unwrap().contains("lint"));
        let wrong = render(&d, false, false, S);
        assert!(wrong["message"]
            .as_str()
            .unwrap()
            .contains("not seen that commit"));
    }
}
