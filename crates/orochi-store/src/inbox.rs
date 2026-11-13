use crate::pr::PrFilter;
use crate::tasks::TaskFilter;
use crate::{Result, Store};
use orochi_core::{
    author_rank, matching_teams, now, snooze_active, AgentState, InboxGroup, InboxId, InboxItem,
    InboxKind, PermissionId, PrKey, PrState, TaskId, Timestamp, Turn,
};
use std::collections::HashSet;

/// A live task linked to a PR: `tasks.pr_number` + the task's repo (`owner/name`).
struct PrTaskLink {
    full_name: String,
    forge_id: Option<String>,
    number: u64,
    task: TaskId,
}

fn link_matches(l: &PrTaskLink, key: &PrKey) -> bool {
    l.number == key.number
        && l.full_name == format!("{}/{}", key.owner, key.repo).to_ascii_lowercase()
        && l.forge_id.as_deref().is_none_or(|f| f == key.forge)
}

impl Store {
    /// Only things I must act on (docs/api-m3.md "Inbox"): `agent_needs_me` (one item per
    /// pending permission, plus one per task whose agent is waiting for input or errored and
    /// that has no pending permission), then `my_prs` (my open PRs with conflicts,
    /// failing CI, changes requested or an approval), then `review_requests` and `team_review_requests` (requested of one of my teams, not me; first "From your teammates" - author shares a team with me - then the rest). Idle/stopped tasks, other own PRs and
    /// watched PRs are not inbox items. Snoozed items are excluded. Draft PRs are included with
    /// `draft: true` (clients hide them unless the filter asks for `is:draft`). `agent_needs_me` sorts by
    /// `since` ascending, `review_requests` by author rank then `since` ascending.
    ///
    /// Dedupe: a `my_prs` / `review_requests` PR with a linked live task (see [`Store::task_for_pr`]) gets
    /// `task_id` set; if that task also has its own item(s) in the inbox, the PR row is dropped
    /// and the task item(s) carry `pr` and `reason = "review_requested"` instead.
    pub async fn inbox(&self) -> Result<Vec<InboxItem>> {
        let at = now();
        let mut items = self.task_inbox_items(at).await?;
        let prs = self.pr_inbox_items(at).await?;
        let with_items: HashSet<TaskId> = items.iter().filter_map(|i| i.task_id.clone()).collect();
        for pr in prs {
            let merged = matches!(
                pr.group,
                InboxGroup::MyPrs | InboxGroup::ReviewRequests | InboxGroup::TeamReviewRequests
            ) && pr.task_id.as_ref().is_some_and(|t| with_items.contains(t));
            if !merged {
                items.push(pr);
                continue;
            }
            for i in items.iter_mut().filter(|i| i.task_id == pr.task_id) {
                i.pr = pr.pr.clone();
                i.reason = pr.reason.clone();
            }
        }
        let rank = |i: &InboxItem| match i.group {
            InboxGroup::ReviewRequests | InboxGroup::TeamReviewRequests | InboxGroup::Watching => {
                author_rank(&i.author_tags)
            }
            _ => 0,
        };
        items.sort_by(|a, b| {
            a.group
                .cmp(&b.group)
                // "From your teammates" before "Team requests".
                .then(b.from_teammate.cmp(&a.from_teammate))
                .then(rank(a).cmp(&rank(b)))
                .then(a.since.cmp(&b.since))
        });
        Ok(items)
    }

    /// Live (not done, not archived) tasks that have a PR number, most recently updated first.
    async fn pr_task_links(&self) -> Result<Vec<PrTaskLink>> {
        let repos = self.list_repos().await?;
        let rows = self.view_rows(&TaskFilter::default()).await?;
        Ok(rows
            .into_iter()
            .filter_map(|r| {
                let t = r.view.task;
                let repo = repos.iter().find(|x| x.id == t.repo_id)?;
                Some(PrTaskLink {
                    full_name: repo.full_name.as_ref()?.to_ascii_lowercase(),
                    forge_id: repo.forge_id.clone(),
                    number: t.pr_number?,
                    task: t.id,
                })
            })
            .collect())
    }

    /// The PRs currently in the inbox (as [`Store::inbox`] lists them, before the task dedupe)
    /// with their group.
    pub async fn inbox_pr_keys(&self) -> Result<Vec<(PrKey, InboxGroup)>> {
        Ok(self
            .pr_inbox_items(now())
            .await?
            .into_iter()
            .filter_map(|i| Some((i.pr?, i.group)))
            .collect())
    }

    /// [`Store::inbox_pr_keys`] without drafts: the PRs the inbox shows by default (clients hide
    /// drafts unless the filter asks for `is:draft`). A draft marked ready "enters" the inbox.
    pub async fn shown_inbox_pr_keys(&self) -> Result<Vec<(PrKey, InboxGroup)>> {
        Ok(self
            .pr_inbox_items(now())
            .await?
            .into_iter()
            .filter(|i| !i.draft)
            .filter_map(|i| Some((i.pr?, i.group)))
            .collect())
    }

    /// Those of `keys` that a live task is linked to (see [`Store::task_for_pr`]).
    pub async fn prs_with_live_tasks(&self, keys: &[PrKey]) -> Result<HashSet<PrKey>> {
        let links = self.pr_task_links().await?;
        Ok(keys
            .iter()
            .filter(|k| links.iter().any(|l| link_matches(l, k)))
            .cloned()
            .collect())
    }

    /// The non-archived, non-done task linked to a PR (task repo `owner/name` and
    /// `pr_number` match; a repo with a `forge_id` must match the PR's forge). With several, the
    /// most recently updated one.
    pub async fn task_for_pr(&self, key: &PrKey) -> Result<Option<TaskId>> {
        Ok(self
            .pr_task_links()
            .await?
            .into_iter()
            .find(|l| link_matches(l, key))
            .map(|l| l.task))
    }

    async fn task_inbox_items(&self, at: Timestamp) -> Result<Vec<InboxItem>> {
        let rows = self
            .view_rows(&TaskFilter {
                turn: Some(Turn::Me),
                ..Default::default()
            })
            .await?;
        let mut items = Vec::new();
        for r in rows {
            if snooze_active(r.snoozed_until, r.snooze_until_activity, at) {
                continue;
            }
            let v = r.view;
            // Only things I must act on: a pending permission, a question, an error, or a
            // review with no findings whose PR waits for my approval. Other idle / stopped /
            // no-session tasks stay on the task list, not the inbox.
            let to_approve = v.ship_state == Some(orochi_core::ShipState::ReadyToApprove)
                && v.agent_status == Some(orochi_core::AgentStatus::Done)
                && matches!(
                    v.agent_state,
                    Some(AgentState::Idle) | Some(AgentState::Stopped)
                );
            if v.pending_permissions == 0
                && !to_approve
                && !matches!(
                    v.agent_state,
                    Some(AgentState::WaitingInput) | Some(AgentState::Errored)
                )
            {
                continue;
            }
            let base = |id: InboxId, kind, permission_id, title: String, since| InboxItem {
                id,
                kind,
                task_id: Some(v.task.id.clone()),
                permission_id,
                title,
                since,
                snoozed_until: r.snoozed_until,
                group: InboxGroup::AgentNeedsMe,
                pr: None,
                author: None,
                author_tags: vec![],
                reason: None,
                from_teammate: false,
                teams: vec![],
                draft: false,
            };
            if v.pending_permissions > 0 {
                for p in self.list_pending_permissions_for_task(&v.task.id).await? {
                    items.push(base(
                        InboxId(p.id.0.clone()),
                        InboxKind::Permission,
                        Some(PermissionId(p.id.0)),
                        format!("{}: permission to use {}", v.task.title, p.tool),
                        p.requested_at,
                    ));
                }
                continue;
            }
            let kind = if v.agent_state == Some(AgentState::Errored) {
                InboxKind::Error
            } else {
                InboxKind::TurnFinished
            };
            let since: Timestamp = v.waiting_since.unwrap_or(v.task.updated_at);
            let mut item = base(
                InboxId(v.task.id.0.clone()),
                kind,
                None,
                v.task.title.clone(),
                since,
            );
            if to_approve {
                item.reason = Some("ready_to_approve".into());
            }
            items.push(item);
        }
        Ok(items)
    }

    async fn pr_inbox_items(&self, at: Timestamp) -> Result<Vec<InboxItem>> {
        let prs = self
            .list_prs(&PrFilter {
                state: Some(PrState::Open),
                ..Default::default()
            })
            .await?;
        if prs.is_empty() {
            return Ok(vec![]);
        }
        let people = self.people_tags().await?;
        let links = self.pr_task_links().await?;
        let team_info = self.all_forge_team_info().await?;
        let conflicting = self.conflicting_prs().await?;
        let archived = self.archived_repo_prs().await?;
        let mut items = Vec::new();
        for p in prs {
            // A read-only (archived) repo: nothing to do about its PRs.
            if archived.contains(&p.key()) {
                continue;
            }
            let tags = people
                .get(&p.author.to_ascii_lowercase())
                .cloned()
                .unwrap_or_default();
            // My own PRs are inbox items while they need me (conflicts, failing CI, changes
            // requested, approved), whether or not I have looked; review requests (personal or
            // via one of my teams) too. Watched PRs stay on the PRs view.
            let mine = p.author_attention(conflicting.contains(&p.key()));
            let group = if mine.is_some() {
                InboxGroup::MyPrs
            } else {
                match p.group(&tags) {
                    Some(g @ (InboxGroup::ReviewRequests | InboxGroup::TeamReviewRequests)) => g,
                    _ => continue,
                }
            };
            // Drafts are not ready for review: they are returned flagged (`draft`), and clients
            // hide them unless the filter asks for drafts (`is:draft`).
            if p.snoozed(at) {
                continue;
            }
            let mut teams = Vec::new();
            let mut from_teammate = false;
            if group == InboxGroup::TeamReviewRequests {
                // Membership unknown (never fetched): every requested team is mine, nobody is
                // a teammate.
                let info = team_info.get(&p.forge);
                teams = matching_teams(
                    &p.owner,
                    &p.requested_teams,
                    info.map(|i| i.teams.as_slice()),
                );
                if teams.is_empty() {
                    continue;
                }
                from_teammate = info.is_some_and(|i| {
                    i.author_in_requested_team(&p.owner, &p.requested_teams, &p.author)
                });
            }
            let kind = if mine.is_some() {
                InboxKind::PrActivity
            } else {
                InboxKind::ReviewRequest
            };
            let since = p.attention_since;
            let key = p.key();
            let task_id = links
                .iter()
                .find(|l| link_matches(l, &key))
                .map(|l| l.task.clone());
            items.push(InboxItem {
                id: InboxId(format!(
                    "pr:{}:{}/{}#{}",
                    key.forge, key.owner, key.repo, key.number
                )),
                kind,
                task_id,
                permission_id: None,
                // The PR title alone; clients show `pr` (repo#number) on the meta line.
                title: p.title.clone(),
                since: since.unwrap_or(p.last_activity),
                snoozed_until: p.snoozed_until,
                group,
                reason: Some(mine.unwrap_or_else(|| p.reason(group)).to_string()),
                author: Some(p.author.clone()),
                author_tags: tags,
                pr: Some(key),
                from_teammate,
                teams,
                draft: p.draft,
            });
        }
        Ok(items)
    }
}
