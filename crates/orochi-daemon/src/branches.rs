//! A task's linked PR follows the branch checked out in its worktree. The agent may switch
//! branches inside its slot and open several PRs; at each turn end the branch is recorded
//! (`task_branches`) and the task relinked to that branch's PR. `GET /api/tasks/:id/branches`
//! lists them all ("related branches / PRs").

use crate::error::ApiResult;
use crate::state::AppState;
use orochi_core::{
    now, PrState, PullRequest, Repo, Task, TaskId, TaskKind, TaskPr, Timestamp, TranscriptKind,
};
use serde::Serialize;
use std::path::Path;
use std::sync::Arc;

/// How many of a task's latest transcript entries are searched for the URL of a PR it opened.
const PR_HINT_ENTRIES: u64 = 2000;

/// One row of `GET /api/tasks/:id/branches`.
#[derive(Debug, Clone, Serialize)]
pub struct TaskBranchView {
    pub branch: String,
    pub pr_number: Option<u64>,
    /// `owner/name` when the PR is not in the task's own repo.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pr_repo: Option<String>,
    /// Checked out in the task's worktree now (or, without a worktree, the task's branch).
    pub current: bool,
    pub first_seen: Timestamp,
    pub last_seen: Timestamp,
    /// The mirrored PR, when the forge has synced it.
    pub pr: Option<BranchPr>,
}

/// The few PR fields the related list shows.
#[derive(Debug, Clone, Serialize)]
pub struct BranchPr {
    pub forge: String,
    pub owner: String,
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub state: PrState,
    pub draft: bool,
    pub html_url: String,
}

impl From<&PullRequest> for BranchPr {
    fn from(p: &PullRequest) -> Self {
        BranchPr {
            forge: p.forge.clone(),
            owner: p.owner.clone(),
            repo: p.repo.clone(),
            number: p.number,
            title: p.title.clone(),
            state: p.state,
            draft: p.draft,
            html_url: p.html_url.clone(),
        }
    }
}

/// Whether a task's PR follows its worktree's branch (review/triage tasks keep their PR).
fn follows_branch(t: &Task) -> bool {
    !matches!(t.kind, TaskKind::Review | TaskKind::Triage)
}

/// What ties a worktree's work to a PR: the branch checked out, the remote branch it tracks
/// (the agent may push under another name: `git push -u origin HEAD:other`) and its commit.
pub(crate) struct WorkHead {
    pub branch: String,
    pub upstream: Option<String>,
    pub sha: Option<String>,
}

impl WorkHead {
    pub(crate) async fn of(slot: &Path, branch: String) -> Self {
        let upstream = orochi_git::upstream_branch(slot)
            .await
            .ok()
            .flatten()
            .filter(|u| *u != branch);
        let sha = orochi_git::head_commit(slot)
            .await
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        WorkHead {
            branch,
            upstream,
            sha,
        }
    }

    /// Whether `p` is a PR of this work: its head is the branch (or the branch it pushes to),
    /// or, for an open PR, the very commit checked out.
    pub(crate) fn owns(&self, p: &PullRequest) -> bool {
        let by_name = !p.head_ref.is_empty()
            && (p.head_ref == self.branch || self.upstream.as_deref() == Some(p.head_ref.as_str()));
        let by_commit = p.state == PrState::Open
            && !p.head_sha.is_empty()
            && self.sha.as_deref() == Some(p.head_sha.as_str());
        by_name || by_commit
    }
}

/// The PR of `full_name` (`owner/repo`) in the transcript: the output of the latest call that
/// created a PR (`gh pr create`, a `create_pull_request` tool), else, with `any`, the latest
/// PR URL anywhere in tool output or the agent's text.
pub(crate) fn pr_in_transcript(
    entries: &[orochi_core::TranscriptEntry],
    full_name: &str,
    any: bool,
) -> Option<u64> {
    // Prefer the output of the call that created the PR: a URL elsewhere may be some other
    // PR the agent looked at.
    let created =
        created_outputs(entries).find_map(|s| orochi_core::last_pr_number_in_text(s, full_name));
    if created.is_some() || !any {
        return created;
    }
    entries.iter().rev().find_map(|e| match &e.kind {
        TranscriptKind::ToolResult { summary, .. } => {
            orochi_core::last_pr_number_in_text(summary, full_name)
        }
        TranscriptKind::AssistantText { text, .. } => {
            orochi_core::last_pr_number_in_text(text, full_name)
        }
        _ => None,
    })
}

/// The output of the calls that created a PR (`gh pr create`, a `create_pull_request` tool),
/// latest first.
fn created_outputs(entries: &[orochi_core::TranscriptEntry]) -> impl Iterator<Item = &str> {
    let creates: std::collections::HashSet<&str> = entries
        .iter()
        .filter_map(|e| match &e.kind {
            TranscriptKind::ToolUse {
                tool_use_id,
                name,
                input,
                ..
            } if name.to_ascii_lowercase().contains("create_pull_request")
                || input.to_string().contains("pr create") =>
            {
                Some(tool_use_id.as_str())
            }
            _ => None,
        })
        .collect();
    entries.iter().rev().filter_map(move |e| match &e.kind {
        TranscriptKind::ToolResult {
            tool_use_id,
            summary,
            ..
        } if creates.contains(tool_use_id.as_str()) => Some(summary.as_str()),
        _ => None,
    })
}

/// How a task of `repo` links to `p`.
pub(crate) fn link_to(repo: &Repo, p: &PullRequest) -> TaskPr {
    TaskPr::new(repo.full_name.as_deref(), &p.key().full_repo(), p.number)
}

/// `pr`, linked by a task of `repo`, as the forge names it.
pub(crate) fn pr_ref(repo: &Repo, pr: &TaskPr) -> Option<orochi_forge::PrRef> {
    let (owner, name) = pr.full_repo(repo.full_name.as_deref())?.split_once('/')?;
    Some(orochi_forge::PrRef::new(owner, name, pr.number))
}

impl AppState {
    /// Synced PRs that `head` owns ([`WorkHead::owns`]), in `repo` or opened from it to another
    /// repo (the upstream of a fork): open before merged, newest first. Closed (unmerged) PRs do
    /// not count.
    pub(crate) async fn synced_prs_for(&self, repo: &Repo, head: &WorkHead) -> Vec<PullRequest> {
        let Some(full) = repo.full_name.clone() else {
            return vec![];
        };
        let prs: Vec<PullRequest> = self
            .store
            .list_prs(&orochi_store::PrFilter {
                forge: repo.forge_id.clone(),
                state: None,
            })
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|p| p.state != PrState::Closed && head.owns(p))
            .collect();
        let mut linkable = Vec::new();
        for p in prs {
            if !p.key().full_repo().eq_ignore_ascii_case(&full) {
                if self.head_is_in(&p, &full).await {
                    linkable.push(p);
                }
                continue;
            }
            let same_commit = head.sha.as_deref() == Some(p.head_sha.as_str());
            if same_commit
                || self
                    .may_link_by_name(repo, p.number, &p.head_sha, head.sha.as_deref())
                    .await
            {
                linkable.push(p);
            }
        }
        let mut prs = linkable;
        prs.sort_by_key(|p| (p.state != PrState::Open, std::cmp::Reverse(p.last_activity)));
        prs
    }

    /// Whether the mirrored PR `p`'s head branch is in repo `full` (`owner/name`).
    pub(crate) async fn head_is_in(&self, p: &PullRequest, full: &str) -> bool {
        self.store.get_pr_row(&p.key()).await.is_ok_and(|row| {
            row.detail["head_repo"]
                .as_str()
                .is_some_and(|h| h.eq_ignore_ascii_case(full))
        })
    }

    /// A fork names its head branch as it likes, so a PR from someone else's fork belongs to a
    /// task by branch name only when `rev` (the task's branch or commit) holds the PR's own
    /// commits. Any other PR: true.
    pub(crate) async fn may_link_by_name(
        &self,
        repo: &Repo,
        number: u64,
        head_sha: &str,
        rev: Option<&str>,
    ) -> bool {
        match self.mirrored_head(repo, &number.into()).await {
            Ok(Some(crate::trust::PrHead::Fork(_))) => {}
            _ => return true,
        }
        let Some(rev) = rev else {
            return false;
        };
        orochi_git::carries_commit(&repo.bare_path, rev, head_sha, &repo.default_branch).await
    }

    /// The mirrored PR `pr`, linked by a task of `repo`, if synced.
    pub(crate) async fn repo_pr(&self, repo: &Repo, pr: &TaskPr) -> Option<PullRequest> {
        // Owner/repo compare case-insensitively (the registered name may differ in case).
        let own = repo.full_name.as_deref();
        self.store
            .list_prs(&orochi_store::PrFilter {
                forge: repo.forge_id.clone(),
                state: None,
            })
            .await
            .ok()?
            .into_iter()
            .find(|p| pr.is(own, &p.key().full_repo(), p.number))
    }

    /// Turn end: record the branch the task's worktree has checked out, and relink the task to
    /// that branch's PR (open, else merged; matched by branch, the branch it pushes to, or
    /// the commit). When the agent moved to another branch that has no PR yet, the old link
    /// is dropped (it stays in the related list). Review/triage tasks and tasks without a
    /// worktree are left alone; detached HEAD changes nothing.
    ///
    /// Returns a PR the agent created (its URL is in the output of `gh pr
    /// create`) that is not mirrored yet: the caller fetches it ([`Self::link_created_pr`]).
    pub(crate) async fn follow_branch(self: &Arc<Self>, tid: &TaskId) -> ApiResult<Option<TaskPr>> {
        let unsynced = Box::pin(self.relink_branch(tid)).await;
        // The branch it moved to may be someone else's PR.
        Box::pin(self.enforce_trust(tid)).await;
        unsynced
    }

    async fn relink_branch(&self, tid: &TaskId) -> ApiResult<Option<TaskPr>> {
        let store = &self.store;
        let task = store.get_task(tid).await?;
        if !follows_branch(&task) || task.done_at.is_some() {
            return Ok(None);
        }
        let Some(slot) = store.slot_for_task(tid).await? else {
            return Ok(None);
        };
        let Ok(Some(branch)) = orochi_git::current_branch(&slot.path).await else {
            return Ok(None);
        };
        let head = WorkHead::of(&slot.path, branch.clone()).await;
        let repo = store.get_repo(&task.repo_id).await?;
        let at = now();
        // The branch the task had before (and its PR), if it was never recorded.
        if let Some(old) = task.branch.as_deref().filter(|b| *b != branch) {
            store
                .record_task_branch(tid, old, task.pr().as_ref(), &task.created_at)
                .await?;
        }
        let linked = task.pr();
        let own = repo.full_name.as_deref();
        let is_linked = |p: &PullRequest| {
            linked
                .as_ref()
                .is_some_and(|l| l.is(own, &p.key().full_repo(), p.number))
        };
        // One branch can have a PR in its own repo and one upstream: keep the link while its PR
        // is open.
        let synced = self.synced_prs_for(&repo, &head).await;
        let found = synced
            .iter()
            .find(|p| p.state == PrState::Open && is_linked(p))
            .or(synced.first());
        let on_default = branch == repo.default_branch;
        let unsynced = match (found, &linked, on_default) {
            (None, None, false) => self.unsynced_created_pr(&task, &repo, &branch).await,
            _ => None,
        };
        let mut patch = orochi_store::TaskPatch::default();
        let mut relinked = None;
        if !on_default && task.branch.as_deref() != Some(branch.as_str()) {
            patch.branch = Some(Some(branch.clone()));
        }
        match found {
            Some(p) if !is_linked(p) => {
                patch.pr = Some(Some(link_to(&repo, p)));
                relinked = Some(Some(link_to(&repo, p)));
            }
            Some(_) => {}
            None if !on_default => {
                // Linked to a PR of another branch: the agent moved on; unlink. Only when the
                // linked PR is known to have another head (an unsynced PR keeps its link).
                if let Some(l) = &linked {
                    let moved = self
                        .repo_pr(&repo, l)
                        .await
                        .is_some_and(|p| !p.head_ref.is_empty() && !head.owns(&p));
                    if moved {
                        patch.pr = Some(None);
                        relinked = Some(None);
                    }
                }
            }
            None => {}
        }
        store
            .record_task_branch(tid, &branch, found.map(|p| link_to(&repo, p)).as_ref(), &at)
            .await?;
        if patch.branch.is_none() && patch.pr.is_none() {
            return Ok(unsynced);
        }
        store.update_task(tid, &patch).await?;
        if let Some(new) = relinked {
            tracing::info!(task = %tid, %branch, old = ?linked, new = ?new, "task PR follows its branch");
            // Both PRs' `task_ids` changed.
            for l in [linked, new].into_iter().flatten() {
                if let Some(p) = self.repo_pr(&repo, &l).await {
                    if let Ok(view) = self.pr_view(p).await {
                        self.publish(orochi_core::Event::PrUpdated { pr: view });
                    }
                }
            }
        }
        self.emit_task_updated_quiet(tid).await;
        Ok(unsynced)
    }

    /// The PR the agent created on this branch (from its transcript) when the mirror does not
    /// have it yet: one in `repo`, else one in another repo of its forge (a fork's PR goes to the
    /// upstream; whether it really comes from `repo` is checked when it is fetched). A PR some
    /// other branch of the task already recorded is not this one's.
    async fn unsynced_created_pr(&self, task: &Task, repo: &Repo, branch: &str) -> Option<TaskPr> {
        let full = repo.full_name.as_deref()?;
        let last = self.store.last_transcript_seq(&task.id).await.ok()?;
        let entries = self
            .store
            .list_transcript(&task.id, last.saturating_sub(PR_HINT_ENTRIES), None)
            .await
            .ok()?;
        let host = self.forge_for_repo(repo).map(|rt| rt.cfg.host.clone());
        let upstream = created_outputs(&entries).find_map(|s| {
            orochi_core::pr_links_in_text(s)
                .into_iter()
                .rev()
                .find(|l| {
                    l.host.is_some()
                        && l.host.as_deref() == host.as_deref()
                        && !format!("{}/{}", l.owner, l.repo).eq_ignore_ascii_case(full)
                })
        });
        let candidates = [
            pr_in_transcript(&entries, full, false).map(TaskPr::from),
            upstream.map(|l| TaskPr::new(Some(full), &format!("{}/{}", l.owner, l.repo), l.number)),
        ];
        let branches = self.store.task_branches(&task.id).await.ok()?;
        for l in candidates.into_iter().flatten() {
            let elsewhere = branches
                .iter()
                .any(|b| b.branch != branch && b.pr().as_ref() == Some(&l));
            if !elsewhere && self.repo_pr(repo, &l).await.is_none() {
                return Some(l);
            }
        }
        None
    }

    /// The agent created `pr` (its URL is in the agent's output) but the mirror does not have
    /// it yet (searches run on their own schedule and lag behind new PRs): fetch that PR now
    /// and follow the branch again, which links it. Without a forge for the repo the number
    /// is linked as is. A PR of another repo is only fetched when it was opened from this one.
    pub(crate) async fn link_created_pr(self: &Arc<Self>, tid: &TaskId, pr: TaskPr) {
        let Ok(task) = self.store.get_task(tid).await else {
            return;
        };
        let Ok(repo) = self.store.get_repo(&task.repo_id).await else {
            return;
        };
        if pr.repo.is_some() {
            match self.named_pr(&repo, &pr.to_string()).await {
                Ok((forge, pr)) => {
                    Box::pin(self.fetch_pr_now(&forge, pr)).await;
                    if let Err(e) = Box::pin(self.follow_branch(tid)).await {
                        tracing::debug!(task = %tid, error = %e, "following the task's branch failed");
                    }
                }
                Err(e) => tracing::debug!(task = %tid, %pr, error = %e, "not linking a PR"),
            }
            return;
        }
        let n = pr.number;
        let Some(pr) = pr_ref(&repo, &pr) else {
            return;
        };
        let forge = self.forge_for_repo(&repo);
        if let Some(rt) = &forge {
            self.fetch_pr_now(&rt.cfg.id, pr).await;
        }
        if let Err(e) = self.follow_branch(tid).await {
            tracing::debug!(task = %tid, error = %e, "following the task's branch failed");
        }
        if forge.is_some() {
            return;
        }
        let Ok(task) = self.store.get_task(tid).await else {
            return;
        };
        if task.pr_number.is_some() || task.done_at.is_some() {
            return;
        }
        let patch = orochi_store::TaskPatch {
            pr: Some(Some(n.into())),
            ..Default::default()
        };
        if let Err(e) = self.store.update_task(tid, &patch).await {
            tracing::warn!(task = %tid, error = %e, "linking the created PR failed");
            return;
        }
        if let Some(b) = task.branch.as_deref() {
            if let Err(e) = self
                .store
                .record_task_branch(tid, b, Some(&n.into()), &now())
                .await
            {
                tracing::warn!(task = %tid, error = %e, "recording the task branch failed");
            }
        }
        tracing::info!(task = %tid, pr = n, "linked the PR the agent created (no forge to check it)");
        self.emit_task_updated_quiet(tid).await;
        self.enforce_trust(tid).await;
    }

    /// `GET /api/tasks/:id/branches`.
    pub async fn task_branch_views(&self, tid: &TaskId) -> ApiResult<Vec<TaskBranchView>> {
        let task = self.store.get_task(tid).await?;
        let repo = self.store.get_repo(&task.repo_id).await?;
        let current = match self.store.slot_for_task(tid).await? {
            Some(slot) => orochi_git::current_branch(&slot.path)
                .await
                .ok()
                .flatten()
                .or(task.branch.clone()),
            None => task.branch.clone(),
        };
        let mut rows = self.store.task_branches(tid).await?;
        // A task that has not finished a turn since branches were recorded still has one.
        if let Some(b) = task.branch.as_deref() {
            if !rows.iter().any(|r| r.branch == b) {
                rows.push(orochi_core::TaskBranch {
                    branch: b.to_string(),
                    pr_number: task.pr_number,
                    pr_repo: task.pr_repo.clone(),
                    first_seen: task.created_at,
                    last_seen: task.updated_at,
                });
            }
        }
        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let is_current = current.as_deref() == Some(r.branch.as_str());
            // The current branch shows the task's own link (it may be newer than the row).
            let link = task.pr().filter(|_| is_current).or(r.pr());
            let pr = match &link {
                Some(l) => self.repo_pr(&repo, l).await.as_ref().map(BranchPr::from),
                None => None,
            };
            out.push(TaskBranchView {
                branch: r.branch,
                pr_number: link.as_ref().map(|l| l.number),
                pr_repo: link.and_then(|l| l.repo),
                current: is_current,
                first_seen: r.first_seen,
                last_seen: r.last_seen,
                pr,
            });
        }
        out.sort_by_key(|v| (!v.current, std::cmp::Reverse(v.last_seen)));
        Ok(out)
    }
}
