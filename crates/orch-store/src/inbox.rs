use crate::tasks::TaskFilter;
use crate::{Result, Store};
use orch_core::{now, AgentState, InboxId, InboxItem, InboxKind, PermissionId, Timestamp, Turn};

impl Store {
    /// "Needs me": one item per pending permission, plus one per `turn == me`
    /// task without pending permissions (error or finished turn). Snoozed items
    /// are excluded. Sorted by `since` ascending (waited longest first).
    pub async fn inbox(&self) -> Result<Vec<InboxItem>> {
        let at = now();
        let rows = self
            .view_rows(&TaskFilter {
                turn: Some(Turn::Me),
                ..Default::default()
            })
            .await?;
        let mut items = Vec::new();
        for r in rows {
            if r.snoozed_until.is_some_and(|s| s > at) {
                continue;
            }
            let v = r.view;
            if v.pending_permissions > 0 {
                for p in self.list_pending_permissions_for_task(&v.task.id).await? {
                    items.push(InboxItem {
                        id: InboxId(p.id.0.clone()),
                        kind: InboxKind::Permission,
                        task_id: Some(v.task.id.clone()),
                        permission_id: Some(PermissionId(p.id.0)),
                        title: format!("{}: permission to use {}", v.task.title, p.tool),
                        since: p.requested_at,
                        snoozed_until: r.snoozed_until,
                    });
                }
                continue;
            }
            let kind = if v.agent_state == Some(AgentState::Errored) {
                InboxKind::Error
            } else {
                InboxKind::TurnFinished
            };
            let since: Timestamp = v.waiting_since.unwrap_or(v.task.updated_at);
            items.push(InboxItem {
                id: InboxId(v.task.id.0.clone()),
                kind,
                task_id: Some(v.task.id.clone()),
                permission_id: None,
                title: v.task.title.clone(),
                since,
                snoozed_until: r.snoozed_until,
            });
        }
        items.sort_by_key(|i| i.since);
        Ok(items)
    }
}
