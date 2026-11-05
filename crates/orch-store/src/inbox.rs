use crate::pr::PrFilter;
use crate::tasks::TaskFilter;
use crate::{Result, Store};
use orch_core::{
    author_rank, now, snooze_active, AgentState, InboxGroup, InboxId, InboxItem, InboxKind,
    PermissionId, PrState, Timestamp, Turn,
};

impl Store {
    /// Everything that wants my attention, grouped and ordered (docs/api-m3.md "Inbox"):
    /// `agent_needs_me` (one item per pending permission plus one per `turn == me` task without
    /// pending permissions), then `my_prs`, `review_requests`, `watching`. Snoozed items are
    /// excluded. Groups keep display order; `agent_needs_me` and `my_prs` sort by `since`
    /// ascending, `review_requests` and `watching` by author rank then `since` ascending.
    pub async fn inbox(&self) -> Result<Vec<InboxItem>> {
        let at = now();
        let mut items = self.task_inbox_items(at).await?;
        items.extend(self.pr_inbox_items(at).await?);
        let rank = |i: &InboxItem| match i.group {
            InboxGroup::ReviewRequests | InboxGroup::Watching => author_rank(&i.author_tags),
            _ => 0,
        };
        items.sort_by(|a, b| {
            a.group
                .cmp(&b.group)
                .then(rank(a).cmp(&rank(b)))
                .then(a.since.cmp(&b.since))
        });
        Ok(items)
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
            items.push(base(
                InboxId(v.task.id.0.clone()),
                kind,
                None,
                v.task.title.clone(),
                since,
            ));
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
        let mut items = Vec::new();
        for p in prs {
            let tags = people
                .get(&p.author.to_ascii_lowercase())
                .cloned()
                .unwrap_or_default();
            let Some(group) = p.group(&tags) else {
                continue;
            };
            if p.snoozed(at) {
                continue;
            }
            let (kind, since) = match group {
                InboxGroup::MyPrs => (InboxKind::PrActivity, p.attention_since),
                InboxGroup::ReviewRequests => (InboxKind::ReviewRequest, p.attention_since),
                _ => (InboxKind::Watching, Some(p.last_activity)),
            };
            let key = p.key();
            items.push(InboxItem {
                id: InboxId(format!(
                    "pr:{}:{}/{}#{}",
                    key.forge, key.owner, key.repo, key.number
                )),
                kind,
                task_id: None,
                permission_id: None,
                title: format!("{}/{}#{}: {}", p.owner, p.repo, p.number, p.title),
                since: since.unwrap_or(p.last_activity),
                snoozed_until: p.snoozed_until,
                group,
                reason: Some(p.reason(group).to_string()),
                author: Some(p.author.clone()),
                author_tags: tags,
                pr: Some(key),
            });
        }
        Ok(items)
    }
}
