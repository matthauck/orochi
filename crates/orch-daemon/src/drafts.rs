//! M4 drafts: the gate. Agents, rules and the `:push` / `:pr open` commands only ever create
//! drafts; `approve_draft` (reached only from the authenticated `POST /api/drafts/:id/approve`)
//! is the single place that posts to a forge or pushes a branch. Every approval and outward
//! action is audit-logged.

use crate::error::{ApiError, ApiResult};
use crate::state::{lock, AppState};
use orch_core::{
    now, Draft, DraftBody, DraftComment, DraftId, DraftKind, DraftSource, DraftStatus, Event,
    PrKey, ReviewVerdict, Task, TaskId,
};
use orch_forge::{DiffSide, DraftReview, DraftReviewComment, PrRef, PrSpec, ReviewEvent};
use orch_store::DraftFilter;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

pub use orch_harness::claude::DRAFT_TOOLS;

pub fn is_draft_tool(name: &str) -> bool {
    DRAFT_TOOLS.contains(&name)
}

const MAX_BODY: usize = 60_000;
const MAX_COMMENTS: usize = 200;

/// Request from an agent session (`POST /internal/drafts`).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentDraftReq {
    pub session_id: String,
    pub kind: DraftKind,
    /// `owner/repo#N` or `{owner, repo, number}`; defaults to the task's PR.
    pub pr: Option<Value>,
    pub event: Option<ReviewVerdict>,
    pub body: Option<String>,
    #[serde(default)]
    pub comments: Vec<DraftComment>,
    pub in_reply_to: Option<u64>,
    pub title: Option<String>,
    pub base: Option<String>,
    pub draft: Option<bool>,
}

/// Edits from `PATCH /api/drafts/:id`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DraftPatch {
    pub rev: Option<u32>,
    pub title: Option<String>,
    pub body: Option<String>,
    pub event: Option<ReviewVerdict>,
    pub comments: Option<Vec<DraftComment>>,
    pub commit_id: Option<String>,
    pub base: Option<String>,
    pub draft: Option<bool>,
}

/// Options for user-initiated open-PR drafts.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OpenPrOpts {
    pub title: Option<String>,
    pub body: Option<String>,
    pub base: Option<String>,
    pub draft: Option<bool>,
}

fn bad(m: impl Into<String>) -> ApiError {
    ApiError::BadRequest(m.into())
}

fn check_comments(c: &[DraftComment]) -> ApiResult<()> {
    if c.len() > MAX_COMMENTS {
        return Err(bad(format!("at most {MAX_COMMENTS} inline comments")));
    }
    for x in c {
        if x.path.trim().is_empty() || x.line == 0 || x.body.trim().is_empty() {
            return Err(bad("inline comments need a path, a line >= 1 and a body"));
        }
        if x.body.len() > MAX_BODY {
            return Err(bad("inline comment too long"));
        }
    }
    Ok(())
}

fn check_text(what: &str, s: &str) -> ApiResult<()> {
    if s.len() > MAX_BODY {
        return Err(bad(format!("{what} is too long")));
    }
    Ok(())
}

fn parse_pr_arg(v: &Value) -> ApiResult<(String, String, u64)> {
    if let Some(s) = v.as_str() {
        let (repo, n) = s
            .rsplit_once('#')
            .ok_or_else(|| bad("pr must be owner/repo#N"))?;
        let (o, r) = repo
            .split_once('/')
            .ok_or_else(|| bad("pr must be owner/repo#N"))?;
        let n = n.trim().parse::<u64>().map_err(|_| bad("bad PR number"))?;
        return Ok((o.to_string(), r.to_string(), n));
    }
    let o = v["owner"].as_str().ok_or_else(|| bad("pr.owner missing"))?;
    let r = v["repo"].as_str().ok_or_else(|| bad("pr.repo missing"))?;
    let n = v["number"]
        .as_u64()
        .ok_or_else(|| bad("pr.number missing"))?;
    Ok((o.to_string(), r.to_string(), n))
}

impl AppState {
    async fn publish_draft(&self, d: &Draft, created: bool) {
        let d = d.clone();
        self.publish(if created {
            Event::DraftCreated { draft: d }
        } else {
            Event::DraftUpdated { draft: d }
        });
        self.publish(Event::InboxChanged);
    }

    pub async fn create_draft(
        &self,
        body: DraftBody,
        task_id: Option<TaskId>,
        pr: Option<PrKey>,
        title: String,
        source: DraftSource,
        rule: Option<String>,
    ) -> ApiResult<Draft> {
        let at = now();
        let d = Draft {
            id: DraftId::new(),
            body,
            status: DraftStatus::Pending,
            rev: 1,
            task_id,
            pr,
            title,
            source,
            rule,
            created_at: at,
            updated_at: at,
            decided_at: None,
            error: None,
            result: None,
        };
        self.store.insert_draft(&d).await?;
        self.audit(
            "draft_created",
            Some(d.id.as_str()),
            json!({"kind": d.kind(), "source": d.source, "rule": d.rule, "task_id": d.task_id,
                   "pr": d.pr.as_ref().map(|p| p.to_string()), "title": d.title}),
        )
        .await;
        self.publish_draft(&d, true).await;
        Ok(d)
    }

    // ---- resolving context -------------------------------------------------------------------

    /// The PR a task's drafts may target.
    async fn resolve_draft_pr(&self, task: &Task, arg: Option<&Value>) -> ApiResult<PrKey> {
        let prs = self.store.list_prs(&Default::default()).await?;
        let find = |owner: &str, repo: &str, n: u64| {
            prs.iter()
                .find(|p| {
                    p.number == n
                        && p.owner.eq_ignore_ascii_case(owner)
                        && p.repo.eq_ignore_ascii_case(repo)
                })
                .map(|p| p.key())
        };
        let wanted = arg.map(parse_pr_arg).transpose()?;
        if let Some(n) = task.pr_number {
            let repo = self.store.get_repo(&task.repo_id).await?;
            let full = repo.full_name.unwrap_or_default();
            let (o, r) = full.split_once('/').unwrap_or(("", ""));
            let key = find(o, r, n).ok_or_else(|| {
                ApiError::NotFound(format!("PR {full}#{n} is not in the PR mirror"))
            })?;
            if let Some((wo, wr, wn)) = wanted {
                let same = wn == n
                    && wo.eq_ignore_ascii_case(&key.owner)
                    && wr.eq_ignore_ascii_case(&key.repo);
                if !same {
                    return Err(bad(format!(
                        "this task is linked to {key}; drafts may only target that PR"
                    )));
                }
            }
            return Ok(key);
        }
        let (o, r, n) =
            wanted.ok_or_else(|| bad("`pr` is required for tasks not linked to a PR"))?;
        find(&o, &r, n)
            .ok_or_else(|| ApiError::NotFound(format!("PR {o}/{r}#{n} is not in the PR mirror")))
    }

    async fn draft_source(&self, task_id: &TaskId) -> (DraftSource, Option<String>) {
        match self.rule_for_task(task_id).await {
            Some(r) => (DraftSource::Rule, Some(r)),
            None => (DraftSource::Agent, None),
        }
    }

    // ---- agent entry point -------------------------------------------------------------------

    /// Create a draft on behalf of an agent session. Nothing is sent anywhere.
    pub async fn agent_create_draft(self: &Arc<Self>, req: AgentDraftReq) -> ApiResult<Draft> {
        let session = self
            .store
            .get_session(&orch_core::SessionId(req.session_id.clone()))
            .await?;
        let task = self.task_not_done(&session.task_id).await?;
        let (source, rule) = self.draft_source(&task.id).await;
        match req.kind {
            DraftKind::Review => {
                let key = self.resolve_draft_pr(&task, req.pr.as_ref()).await?;
                let body = req.body.unwrap_or_default();
                check_text("review body", &body)?;
                check_comments(&req.comments)?;
                let event = req.event.unwrap_or(ReviewVerdict::Comment);
                if body.trim().is_empty() && req.comments.is_empty() {
                    return Err(bad("a review needs a body or inline comments"));
                }
                let head = self.store.get_pr(&key).await?.head_sha;
                self.create_draft(
                    DraftBody::Review {
                        event,
                        body,
                        comments: req.comments,
                        commit_id: Some(head).filter(|h| !h.is_empty()),
                    },
                    Some(task.id),
                    Some(key.clone()),
                    format!("Review of {key}"),
                    source,
                    rule,
                )
                .await
            }
            DraftKind::Reply => {
                let key = self.resolve_draft_pr(&task, req.pr.as_ref()).await?;
                let body = req.body.unwrap_or_default();
                check_text("reply", &body)?;
                if body.trim().is_empty() {
                    return Err(bad("reply body must not be empty"));
                }
                self.create_draft(
                    DraftBody::Reply {
                        body,
                        in_reply_to: req.in_reply_to,
                    },
                    Some(task.id),
                    Some(key.clone()),
                    format!("Reply on {key}"),
                    source,
                    rule,
                )
                .await
            }
            DraftKind::ResetSlot => Err(bad("reset_slot drafts are created by the daemon")),
            DraftKind::Push => self.push_draft_for_task(&task.id, source, rule).await,
            DraftKind::OpenPr => {
                let opts = OpenPrOpts {
                    title: req.title,
                    body: req.body,
                    base: req.base,
                    draft: req.draft,
                };
                self.open_pr_draft_for_task(&task.id, opts, source, rule)
                    .await
            }
        }
    }

    // ---- push / open_pr drafts (agent or user) -----------------------------------------------

    async fn task_pr_key(&self, task: &Task) -> Option<PrKey> {
        self.resolve_draft_pr(task, None)
            .await
            .ok()
            .filter(|_| task.pr_number.is_some())
    }

    /// Draft "push this task's branch to origin". Replaces a pending one for the same task.
    pub async fn push_draft_for_task(
        &self,
        task_id: &TaskId,
        source: DraftSource,
        rule: Option<String>,
    ) -> ApiResult<Draft> {
        let task = self.task_not_done(task_id).await?;
        let slot = self
            .store
            .slot_for_task(task_id)
            .await?
            .ok_or_else(|| ApiError::Conflict("task has no worktree yet".into()))?;
        let branch = task
            .branch
            .clone()
            .ok_or_else(|| ApiError::Conflict("task has no branch yet".into()))?;
        let repo = self.store.get_repo(&task.repo_id).await?;
        if branch == repo.default_branch {
            return Err(ApiError::Conflict(format!(
                "refusing to push the default branch {branch}"
            )));
        }
        let sum = orch_git::push_summary(&slot.path, &branch, &repo.default_branch).await?;
        if sum.ahead == 0 {
            return Err(ApiError::Conflict(format!(
                "nothing to push: {branch} has no commits beyond {}",
                sum.base
            )));
        }
        let body = DraftBody::Push {
            branch: branch.clone(),
            remote: "origin".into(),
            base: sum.base.clone(),
            head_sha: sum.head_sha.clone(),
            ahead: sum.ahead,
            commits: sum
                .commits
                .iter()
                .map(|c| orch_core::PushCommit {
                    sha: c.sha.clone(),
                    subject: c.subject.clone(),
                })
                .collect(),
            files: sum
                .files
                .iter()
                .map(|f| orch_core::PushFile {
                    path: f.path.clone(),
                    additions: f.additions,
                    deletions: f.deletions,
                })
                .collect(),
            additions: sum.additions,
            deletions: sum.deletions,
        };
        let title = format!(
            "Push {branch} ({} commit{})",
            sum.ahead,
            if sum.ahead == 1 { "" } else { "s" }
        );
        let pr = self.task_pr_key(&task).await;
        if let Some(existing) = self
            .store
            .pending_draft_for_task(task_id, DraftKind::Push)
            .await?
        {
            let d = self
                .store
                .update_draft_content(&existing.id, &title, &body, None)
                .await?;
            self.audit(
                "draft_edited",
                Some(d.id.as_str()),
                json!({"refreshed": true}),
            )
            .await;
            self.publish_draft(&d, false).await;
            return Ok(d);
        }
        self.create_draft(body, Some(task.id), pr, title, source, rule)
            .await
    }

    /// Draft "open a PR for this task's branch".
    pub async fn open_pr_draft_for_task(
        &self,
        task_id: &TaskId,
        opts: OpenPrOpts,
        source: DraftSource,
        rule: Option<String>,
    ) -> ApiResult<Draft> {
        let task = self.task_not_done(task_id).await?;
        let branch = task
            .branch
            .clone()
            .ok_or_else(|| ApiError::Conflict("task has no branch yet".into()))?;
        let repo = self.store.get_repo(&task.repo_id).await?;
        let full = repo
            .full_name
            .clone()
            .ok_or_else(|| ApiError::Conflict("repo has no owner/name; cannot open a PR".into()))?;
        let (owner, name) = full
            .split_once('/')
            .ok_or_else(|| ApiError::Conflict("repo has no owner/name".into()))?;
        if branch == repo.default_branch {
            return Err(ApiError::Conflict(
                "the task branch is the default branch".into(),
            ));
        }
        let title = opts.title.unwrap_or_else(|| task.title.clone());
        let body_text = opts.body.unwrap_or_default();
        check_text("title", &title)?;
        check_text("body", &body_text)?;
        if title.trim().is_empty() {
            return Err(bad("title must not be empty"));
        }
        let body = DraftBody::OpenPr {
            owner: owner.into(),
            repo: name.into(),
            title: title.clone(),
            body: body_text,
            head: branch,
            base: opts.base.unwrap_or_else(|| repo.default_branch.clone()),
            draft: opts.draft.unwrap_or(true),
        };
        let dtitle = format!("Open PR: {title}");
        if let Some(existing) = self
            .store
            .pending_draft_for_task(task_id, DraftKind::OpenPr)
            .await?
        {
            let d = self
                .store
                .update_draft_content(&existing.id, &dtitle, &body, None)
                .await?;
            self.audit(
                "draft_edited",
                Some(d.id.as_str()),
                json!({"refreshed": true}),
            )
            .await;
            self.publish_draft(&d, false).await;
            return Ok(d);
        }
        self.create_draft(body, Some(task.id), None, dtitle, source, rule)
            .await
    }

    // ---- editing / discarding ----------------------------------------------------------------

    pub async fn edit_draft(&self, id: &DraftId, p: DraftPatch) -> ApiResult<Draft> {
        let _g = self.draft_lock.lock().await;
        let cur = self.store.get_draft(id).await?;
        if cur.status != DraftStatus::Pending {
            return Err(ApiError::Conflict(format!(
                "draft {id} is no longer pending"
            )));
        }
        let mut title = cur.title.clone();
        let mut body = cur.body.clone();
        let not_for = |f: &str| {
            bad(format!(
                "`{f}` cannot be set on a {} draft",
                cur.kind().as_str()
            ))
        };
        match &mut body {
            DraftBody::Review {
                event,
                body: text,
                comments,
                commit_id,
            } => {
                if p.base.is_some() {
                    return Err(not_for("base"));
                }
                if p.draft.is_some() {
                    return Err(not_for("draft"));
                }
                if let Some(t) = p.title.as_ref() {
                    title = t.clone();
                }
                if let Some(t) = p.body {
                    check_text("body", &t)?;
                    *text = t;
                }
                if let Some(e) = p.event {
                    *event = e;
                }
                if let Some(c) = p.comments {
                    check_comments(&c)?;
                    *comments = c;
                }
                if let Some(c) = p.commit_id {
                    *commit_id = Some(c).filter(|c| !c.is_empty());
                }
                if text.trim().is_empty() && comments.is_empty() {
                    return Err(bad("a review needs a body or inline comments"));
                }
            }
            DraftBody::Reply { body: text, .. } => {
                for (f, set) in [
                    ("event", p.event.is_some()),
                    ("comments", p.comments.is_some()),
                    ("commit_id", p.commit_id.is_some()),
                    ("base", p.base.is_some()),
                    ("draft", p.draft.is_some()),
                ] {
                    if set {
                        return Err(not_for(f));
                    }
                }
                if let Some(t) = p.body {
                    check_text("body", &t)?;
                    if t.trim().is_empty() {
                        return Err(bad("reply body must not be empty"));
                    }
                    *text = t;
                }
                if let Some(t) = p.title {
                    title = t;
                }
            }
            DraftBody::OpenPr {
                title: t,
                body: text,
                base,
                draft,
                ..
            } => {
                for (f, set) in [
                    ("event", p.event.is_some()),
                    ("comments", p.comments.is_some()),
                    ("commit_id", p.commit_id.is_some()),
                ] {
                    if set {
                        return Err(not_for(f));
                    }
                }
                if let Some(x) = p.title {
                    if x.trim().is_empty() {
                        return Err(bad("title must not be empty"));
                    }
                    check_text("title", &x)?;
                    *t = x;
                }
                if let Some(x) = p.body {
                    check_text("body", &x)?;
                    *text = x;
                }
                if let Some(x) = p.base {
                    if x.trim().is_empty() {
                        return Err(bad("base must not be empty"));
                    }
                    *base = x;
                }
                if let Some(x) = p.draft {
                    *draft = x;
                }
                title = format!("Open PR: {t}");
            }
            DraftBody::Push { .. } | DraftBody::ResetSlot { .. } => {
                return Err(bad(format!(
                    "{} drafts cannot be edited; discard it or re-propose",
                    cur.kind().as_str()
                )));
            }
        }
        let d = self
            .store
            .update_draft_content(id, &title, &body, p.rev)
            .await?;
        self.audit("draft_edited", Some(d.id.as_str()), json!({"rev": d.rev}))
            .await;
        self.publish_draft(&d, false).await;
        Ok(d)
    }

    pub async fn discard_draft(self: &Arc<Self>, id: &DraftId) -> ApiResult<Draft> {
        let g = self.draft_lock.lock().await;
        let d = self.store.discard_draft(id).await?;
        self.audit(
            "draft_discarded",
            Some(d.id.as_str()),
            json!({"kind": d.kind(), "pr": d.pr.as_ref().map(|p| p.to_string())}),
        )
        .await;
        self.publish_draft(&d, false).await;
        drop(g);
        if let DraftBody::ResetSlot {
            repo_id,
            slot_id,
            head,
            uncommitted,
            unpushed,
            ..
        } = &d.body
        {
            // Remember what was declined, then re-evaluate the queue right away: another dirty
            // slot may be proposed, but not this one again until it changes.
            lock(&self.declined_resets).insert(
                slot_id.clone(),
                reset_fingerprint(head.as_deref(), uncommitted, unpushed),
            );
            self.dispatch_queue(&orch_core::RepoId::from(repo_id.clone()))
                .await;
        }
        Ok(d)
    }

    pub async fn list_drafts(&self, f: DraftFilter) -> ApiResult<Vec<Draft>> {
        Ok(self.store.list_drafts(&f).await?)
    }

    // ---- approval: the only outward path ------------------------------------------------------

    /// Execute a pending draft. `expect_rev` pins the revision the user looked at.
    pub async fn approve_draft(
        self: &Arc<Self>,
        id: &DraftId,
        expect_rev: Option<u32>,
    ) -> ApiResult<Draft> {
        let _g = self.draft_lock.lock().await;
        let d = self.store.begin_approval(id, expect_rev).await?;
        self.audit(
            "draft_approved",
            Some(d.id.as_str()),
            json!({"kind": d.kind(), "rev": d.rev, "task_id": d.task_id,
                   "pr": d.pr.as_ref().map(|p| p.to_string()), "title": d.title,
                   "payload": serde_json::to_value(&d).ok().map(|v| v["payload"].clone())}),
        )
        .await;
        match self.execute_draft(&d).await {
            Ok(result) => {
                self.audit(
                    "draft_outward",
                    Some(d.id.as_str()),
                    json!({"kind": d.kind(), "ok": true, "result": result}),
                )
                .await;
                let done = self.store.finish_approval(&d.id, &result).await?;
                self.publish_draft(&done, false).await;
                if let Some(t) = &done.task_id {
                    self.emit_task_updated_quiet(t).await;
                }
                Ok(done)
            }
            Err(e) => {
                self.audit(
                    "draft_outward",
                    Some(d.id.as_str()),
                    json!({"kind": d.kind(), "ok": false, "error": e.to_string()}),
                )
                .await;
                let back = self.store.fail_approval(&d.id, &e.to_string()).await?;
                self.publish_draft(&back, false).await;
                Err(e)
            }
        }
    }

    async fn execute_draft(self: &Arc<Self>, d: &Draft) -> ApiResult<Value> {
        let up = |e: orch_forge::ForgeError| ApiError::Upstream(e.to_string());
        match &d.body {
            DraftBody::Review {
                event,
                body,
                comments,
                commit_id,
            } => {
                let key =
                    d.pr.clone()
                        .ok_or_else(|| ApiError::Internal("review draft without PR".into()))?;
                let forge = self.forge_client(&key.forge).await?;
                let review = DraftReview {
                    event: match event {
                        ReviewVerdict::Comment => ReviewEvent::Comment,
                        ReviewVerdict::Approve => ReviewEvent::Approve,
                        ReviewVerdict::RequestChanges => ReviewEvent::RequestChanges,
                    },
                    body: body.clone(),
                    comments: comments
                        .iter()
                        .map(|c| DraftReviewComment {
                            path: c.path.clone(),
                            line: c.line,
                            side: match c.side {
                                orch_core::draft::CommentSideKind::Left => DiffSide::Left,
                                orch_core::draft::CommentSideKind::Right => DiffSide::Right,
                            },
                            body: c.body.clone(),
                        })
                        .collect(),
                    commit_id: commit_id.clone(),
                };
                forge
                    .post_review(&PrRef::new(&key.owner, &key.repo, key.number), review)
                    .await
                    .map_err(up)?;
                Ok(json!({"posted": "review", "pr": key.to_string(), "comments": comments.len()}))
            }
            DraftBody::Reply { body, in_reply_to } => {
                let key =
                    d.pr.clone()
                        .ok_or_else(|| ApiError::Internal("reply draft without PR".into()))?;
                let forge = self.forge_client(&key.forge).await?;
                forge
                    .post_reply(
                        &PrRef::new(&key.owner, &key.repo, key.number),
                        *in_reply_to,
                        body,
                    )
                    .await
                    .map_err(up)?;
                Ok(json!({"posted": "reply", "pr": key.to_string()}))
            }
            DraftBody::Push {
                branch,
                remote,
                head_sha,
                ..
            } => {
                let task_id = d
                    .task_id
                    .clone()
                    .ok_or_else(|| ApiError::Internal("push draft without task".into()))?;
                let task = self.task_not_done(&task_id).await?;
                let slot = self
                    .store
                    .slot_for_task(&task_id)
                    .await?
                    .ok_or_else(|| ApiError::Conflict("task has no worktree".into()))?;
                let repo = self.store.get_repo(&task.repo_id).await?;
                if *branch == repo.default_branch {
                    return Err(ApiError::Conflict(format!(
                        "refusing to push the default branch {branch}"
                    )));
                }
                let now_head = orch_git::branch_head(&slot.path, branch).await?;
                if now_head != *head_sha {
                    return Err(ApiError::Conflict(format!(
                        "{branch} moved since this draft was created ({} -> {}); propose the push again",
                        &head_sha[..head_sha.len().min(8)],
                        &now_head[..now_head.len().min(8)]
                    )));
                }
                orch_git::push_commit(&slot.path, remote, head_sha, branch)
                    .await
                    .map_err(|e| ApiError::Upstream(e.to_string()))?;
                Ok(json!({"pushed": {"remote": remote, "branch": branch, "sha": head_sha}}))
            }
            DraftBody::ResetSlot {
                repo_id, slot_id, ..
            } => self.execute_reset_slot(d, repo_id, slot_id).await,
            DraftBody::OpenPr {
                owner,
                repo,
                title,
                body,
                head,
                base,
                draft,
            } => {
                let task_id = d
                    .task_id
                    .clone()
                    .ok_or_else(|| ApiError::Internal("open_pr draft without task".into()))?;
                let task = self.store.get_task(&task_id).await?;
                let r = self.store.get_repo(&task.repo_id).await?;
                let forge_id = self.forge_id_for_repo(&r)?;
                let forge = self.forge_client(&forge_id).await?;
                let pr = forge
                    .open_pr(PrSpec {
                        owner: owner.clone(),
                        repo: repo.clone(),
                        title: title.clone(),
                        body: body.clone(),
                        head: head.clone(),
                        base: base.clone(),
                        draft: *draft,
                    })
                    .await
                    .map_err(up)?;
                let host = self
                    .forge_runtime(&forge_id)
                    .map(|f| f.cfg.host.clone())
                    .unwrap_or_default();
                Ok(
                    json!({"pr": {"owner": pr.owner, "repo": pr.repo, "number": pr.number},
                          "url": format!("https://{host}/{}/{}/pull/{}", pr.owner, pr.repo, pr.number)}),
                )
            }
        }
    }

    /// Which configured forge hosts this repo.
    fn forge_id_for_repo(&self, repo: &orch_core::Repo) -> ApiResult<String> {
        if let Some(f) = repo
            .forge_id
            .as_ref()
            .filter(|f| self.forge_runtime(f).is_some())
        {
            return Ok(f.clone());
        }
        let rts = self.forge_runtimes();
        if let Ok(spec) = orch_git::parse_remote_url(&repo.remote_url) {
            if let Some(rt) = rts
                .iter()
                .find(|f| f.cfg.host.eq_ignore_ascii_case(&spec.host))
            {
                return Ok(rt.cfg.id.clone());
            }
        }
        match rts.as_slice() {
            [only] => Ok(only.cfg.id.clone()),
            [] => Err(ApiError::Conflict("no forge is configured".into())),
            _ => Err(ApiError::Conflict(
                "cannot tell which forge hosts this repo".into(),
            )),
        }
    }
}

impl AppState {
    /// Propose resetting the oldest dirty slot of `repo_id` for the queued `task` (once per
    /// repo while a proposal is pending). Never resets anything itself.
    pub(crate) async fn propose_slot_reset(&self, repo_id: &orch_core::RepoId, task: &Task) {
        let slots = match self.store.list_slots(repo_id).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "dirty slot lookup failed");
                return;
            }
        };
        let mut dirty: Vec<_> = slots
            .into_iter()
            .filter(|s| s.state == orch_core::SlotState::Dirty && s.leased_task.is_none())
            .collect();
        // Longest since reset first (never-reset first), like `oldest_dirty_slot`.
        dirty.sort_by(|a, b| {
            (a.last_reset.is_some(), a.last_reset, &a.name).cmp(&(
                b.last_reset.is_some(),
                b.last_reset,
                &b.name,
            ))
        });
        // Skip slots the user already declined to reset, unless they changed since.
        let mut chosen = None;
        for s in dirty {
            let declined = lock(&self.declined_resets).get(s.id.as_str()).cloned();
            let status = orch_git::slot_status(&s.path).await.unwrap_or_default();
            let fp = reset_fingerprint(
                status.head.as_deref(),
                &status.uncommitted,
                &status.unpushed,
            );
            if declined.is_some_and(|d| d == fp) {
                continue;
            }
            lock(&self.declined_resets).remove(s.id.as_str());
            chosen = Some((s, status));
            break;
        }
        let Some((slot, status)) = chosen else {
            return;
        };
        let pending = match self
            .store
            .list_drafts(&orch_store::DraftFilter {
                status: Some(DraftStatus::Pending),
                kind: Some(DraftKind::ResetSlot),
                task_id: None,
            })
            .await
        {
            Ok(v) => v,
            Err(_) => return,
        };
        let exists = pending.iter().any(
            |d| matches!(&d.body, DraftBody::ResetSlot { repo_id: r, .. } if r == repo_id.as_str()),
        );
        if exists {
            return;
        }
        let mut parts = Vec::new();
        if !status.unpushed.is_empty() {
            parts.push(format!("{} unpushed commit(s)", status.unpushed.len()));
        }
        if !status.uncommitted.is_empty() {
            parts.push(format!("{} uncommitted file(s)", status.uncommitted.len()));
        }
        if parts.is_empty() {
            parts.push("failed release".to_string());
        }
        let summary = parts.join(", ");
        let title = format!(
            "Reset slot {} (dirty: {summary}) for task {}",
            slot.name, task.title
        );
        let body = DraftBody::ResetSlot {
            repo_id: repo_id.as_str().to_string(),
            slot_id: slot.id.as_str().to_string(),
            slot_name: slot.name.clone(),
            branch: status.branch,
            head: status.head,
            uncommitted: status.uncommitted,
            unpushed: status.unpushed,
            summary,
        };
        if let Err(e) = self
            .create_draft(
                body,
                Some(task.id.clone()),
                None,
                title,
                DraftSource::User,
                None,
            )
            .await
        {
            tracing::warn!(error = %e, "create reset_slot draft failed");
        }
    }

    async fn execute_reset_slot(
        self: &Arc<Self>,
        d: &Draft,
        repo_id: &str,
        slot_id: &str,
    ) -> ApiResult<Value> {
        let repo_id = orch_core::RepoId::from(repo_id.to_string());
        let _q = self.queue_lock.lock().await;
        let slot = self
            .store
            .get_slot(&orch_core::SlotId(slot_id.to_string()))
            .await?;
        if slot.state == orch_core::SlotState::Leased || slot.leased_task.is_some() {
            return Err(ApiError::Conflict(format!(
                "slot {} is in use; discard this draft",
                slot.name
            )));
        }
        // The draft's task if it is still queued, else the oldest queued task of the repo.
        let mut queued: Vec<Task> = self
            .store
            .list_tasks(&orch_store::TaskFilter {
                repo_id: Some(repo_id.clone()),
                ..Default::default()
            })
            .await?
            .into_iter()
            .filter(|t| t.slot_id.is_none())
            .collect();
        queued.sort_by_key(|t| (t.created_at, t.id.clone()));
        let task = queued
            .iter()
            .find(|t| Some(&t.id) == d.task_id.as_ref())
            .or_else(|| queued.first())
            .cloned()
            .ok_or_else(|| ApiError::Conflict("no queued task needs a slot".into()))?;
        let repo = self.store.get_repo(&repo_id).await?;
        let cfg = orch_git::RepoConfig::load(&repo.root_path).unwrap_or_default();
        orch_git::release_slot(&slot.path, &repo.default_branch, &cfg, true).await?;
        let leased = self
            .store
            .lease_reset_slot(&slot.id, &task.id)
            .await?
            .ok_or_else(|| ApiError::Conflict("slot was taken meanwhile".into()))?;
        self.launch_leased(task.clone(), leased).await;
        Ok(json!({"reset": {"slot": slot.name, "task_id": task.id}}))
    }
}

/// What a `reset_slot` proposal showed the user; equal fingerprints mean "nothing new".
fn reset_fingerprint(head: Option<&str>, uncommitted: &[String], unpushed: &[String]) -> String {
    format!(
        "{}\n{}\n{}",
        head.unwrap_or(""),
        uncommitted.join("\n"),
        unpushed.join("\n")
    )
}
