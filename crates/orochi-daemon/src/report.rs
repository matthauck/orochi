//! The task report (docs/report.md). The agent adds and updates items with the `report` MCP tool
//! (`POST /internal/report`); the user answers them (`PATCH /api/tasks/:id/report/:item`) and
//! sends every pending answer as one message (`POST /api/tasks/:id/report/send`).
//!
//! A subtask shares an item with its parent (`share_with_parent`): the parent's report gets a
//! linked row, a read-only copy that follows every later change of the original. The parent's
//! agent is told (`Notice::SubtaskShared`) the way it is told a subtask stopped: steered in while
//! it works, a turn of its own when it waits, else kept for its next message.

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use orochi_core::report::{
    compose_responses, REPORT_DETAIL_MAX, REPORT_NOTE_MAX, REPORT_REFS_MAX, REPORT_TITLE_MAX,
};
use orochi_core::{
    now, Event, ReportChoice, ReportItem, ReportItemId, ReportKind, ReportResponse, ReportSeverity,
    ReportSource, ReportStatus, SessionId, Task, TaskId,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;

/// Most items one `report` call may write.
const MAX_ITEMS_PER_CALL: usize = 30;
/// Longest ref, in characters.
const REF_MAX: usize = 200;

/// One item of a `report` call: new without `id`, else an update of that item.
#[derive(Debug, Default, Deserialize)]
pub struct ItemInput {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub severity: Option<String>,
    #[serde(default)]
    pub refs: Option<Vec<String>>,
    #[serde(default)]
    pub supersedes: Option<String>,
    #[serde(default)]
    pub share_with_parent: bool,
}

/// What `PATCH /api/tasks/:id/report/:item` changes.
#[derive(Debug, Default)]
pub struct ItemPatch {
    /// `Some(None)` clears a pending response.
    pub response: Option<Option<(ReportChoice, Option<String>)>>,
    pub status: Option<ReportStatus>,
}

#[derive(Debug)]
pub struct ReportSendOutcome {
    pub message_text: String,
    pub item_ids: Vec<ReportItemId>,
    pub queued: bool,
}

fn parse_kind(s: &str) -> Option<ReportKind> {
    serde_json::from_value(Value::String(s.trim().replace('-', "_"))).ok()
}

fn parse_status(s: &str) -> Option<ReportStatus> {
    serde_json::from_value(Value::String(s.trim().to_string())).ok()
}

fn statuses_of(kind: ReportKind) -> String {
    kind.statuses()
        .iter()
        .map(|s| s.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn check_title(t: &str) -> Result<String, String> {
    let t = t.trim();
    if t.is_empty() {
        return Err("title must not be blank".into());
    }
    if t.contains('\n') {
        return Err("title must be one line".into());
    }
    let n = t.chars().count();
    if n > REPORT_TITLE_MAX {
        return Err(format!(
            "title is {n} characters; keep it under {REPORT_TITLE_MAX}: the gist in one line, \
             with anything more in detail"
        ));
    }
    Ok(t.to_string())
}

fn check_detail(d: &str) -> Result<Option<String>, String> {
    let d = d.trim();
    let n = d.chars().count();
    if n > REPORT_DETAIL_MAX {
        return Err(format!(
            "detail is {n} characters; keep it under {REPORT_DETAIL_MAX}: one or two sentences"
        ));
    }
    Ok((!d.is_empty()).then(|| d.to_string()))
}

fn check_refs(refs: &[String]) -> Result<Vec<String>, String> {
    if refs.len() > REPORT_REFS_MAX {
        return Err(format!("at most {REPORT_REFS_MAX} refs"));
    }
    refs.iter()
        .map(|r| {
            let r = r.trim();
            if r.is_empty() || r.chars().count() > REF_MAX || r.contains('\n') {
                Err(format!(
                    "bad ref {r:?}: use path, path:line or path:start-end"
                ))
            } else {
                Ok(r.to_string())
            }
        })
        .collect()
}

/// A report in a few lines, for the agent (an empty `report` call).
/// An item id as the agent gives it: bare, or as the `[r:<id>]` handle messages use.
fn item_ref(s: &str) -> &str {
    let s = s.trim();
    s.strip_prefix("[r:")
        .and_then(|x| x.strip_suffix(']'))
        .map_or(s, str::trim)
}

fn compact(items: &[ReportItem], untrusted: &HashSet<TaskId>) -> String {
    if items.is_empty() {
        return "Your report is empty.".into();
    }
    let mut out = format!("Your report ({} items):", items.len());
    for it in items {
        out.push_str(&format!(
            "\n- {} {} {}: {}",
            it.id,
            it.kind.as_str(),
            it.status.as_str(),
            it.title
        ));
        if let Some(src) = &it.source {
            let from = if untrusted.contains(&src.task_id) {
                "untrusted subtask"
            } else {
                "subtask"
            };
            out.push_str(&format!(" (from {from} {:?}, read-only)", src.title));
        }
        if let Some(r) = &it.response {
            let state = if r.sent_at.is_some() {
                "sent"
            } else {
                "pending"
            };
            out.push_str(&format!(" [user: {} ({state})]", r.choice.as_str()));
        }
    }
    out
}

impl AppState {
    /// The `report` tool: validate every item first (nothing is written when one is invalid),
    /// then write them, supersede, update linked rows and share with the parent.
    pub(crate) async fn agent_report(
        self: &Arc<Self>,
        session_id: &SessionId,
        inputs: Vec<ItemInput>,
    ) -> ApiResult<Value> {
        let session = self.store.get_session(session_id).await?;
        let task = self.store.get_task(&session.task_id).await?;
        if inputs.is_empty() {
            let items = self.store.list_report(&task.id).await?;
            let untrusted = self.untrusted_sources(&items).await;
            return Ok(json!({"items": [], "message": compact(&items, &untrusted)}));
        }
        if inputs.len() > MAX_ITEMS_PER_CALL {
            return Err(ApiError::BadRequest(format!(
                "at most {MAX_ITEMS_PER_CALL} items per call"
            )));
        }
        let at = now();
        let mut planned: Vec<(ReportItem, bool, bool)> = Vec::new(); // (item, new, share)
        let mut supersede: Vec<(ReportItemId, ReportItemId)> = Vec::new(); // (new, old)
        for (n, input) in inputs.into_iter().enumerate() {
            let bad = |m: String| ApiError::BadRequest(format!("item {}: {m}", n + 1));
            let mut it = match input.id.as_deref().map(item_ref).filter(|s| !s.is_empty()) {
                Some(id) => {
                    let id = ReportItemId(id.to_string());
                    let it = match planned.iter().find(|(p, _, _)| p.id == id) {
                        Some((p, _, _)) => p.clone(),
                        None => self
                            .store
                            .get_report_item(&task.id, &id)
                            .await
                            .map_err(|_| bad(format!("no item {id} in your report")))?,
                    };
                    if it.source.is_some() {
                        return Err(bad(format!(
                            "item {id} is linked from a subtask; only that subtask updates it"
                        )));
                    }
                    if let Some(k) = input.kind.as_deref() {
                        if parse_kind(k) != Some(it.kind) {
                            return Err(bad("an item's kind cannot change".into()));
                        }
                    }
                    it
                }
                None => {
                    let kind = input
                        .kind
                        .as_deref()
                        .ok_or_else(|| bad("a new item needs kind, status and title".into()))?;
                    let kind = parse_kind(kind).ok_or_else(|| {
                        bad(format!(
                            "unknown kind {kind:?} (review, decision or follow_up)"
                        ))
                    })?;
                    if input.status.is_none() || input.title.is_none() {
                        return Err(bad("a new item needs kind, status and title".into()));
                    }
                    ReportItem {
                        id: ReportItemId::new(),
                        task_id: task.id.clone(),
                        kind,
                        status: kind.statuses()[0],
                        title: String::new(),
                        detail: None,
                        severity: None,
                        refs: vec![],
                        superseded_by: None,
                        source: None,
                        response: None,
                        // Items of one call keep their order (the report sorts by creation).
                        created_at: at + chrono::Duration::microseconds(n as i64),
                        updated_at: at,
                    }
                }
            };
            let is_new = it.title.is_empty();
            if let Some(s) = input.status.as_deref() {
                let st = parse_status(s)
                    .filter(|st| it.kind.statuses().contains(st))
                    .ok_or_else(|| {
                        let hint = if s.trim() == "held" {
                            " (`held` is gone: `proposed` if not done and waiting for the user, \
                             `assumed` if done on your best guess)"
                        } else {
                            ""
                        };
                        bad(format!(
                            "status {s:?} is not one of a {}'s: {}{hint}",
                            it.kind.as_str(),
                            statuses_of(it.kind)
                        ))
                    })?;
                it.status = st;
            }
            if let Some(t) = input.title.as_deref() {
                it.title = check_title(t).map_err(bad)?;
            }
            if let Some(d) = input.detail.as_deref() {
                it.detail = check_detail(d).map_err(bad)?;
            }
            if let Some(sev) = input.severity.as_deref().map(str::trim) {
                if sev.is_empty() {
                    it.severity = None;
                } else {
                    if it.kind != ReportKind::Review {
                        return Err(bad("severity is for review items only".into()));
                    }
                    it.severity = Some(
                        serde_json::from_value::<ReportSeverity>(Value::String(sev.into()))
                            .map_err(|_| {
                                bad(format!("unknown severity {sev:?} (important or minor)"))
                            })?,
                    );
                }
            }
            if let Some(refs) = &input.refs {
                it.refs = check_refs(refs).map_err(bad)?;
            }
            if let Some(old) = input.supersedes.as_deref().map(item_ref) {
                if it.kind != ReportKind::Decision {
                    return Err(bad("only a decision supersedes another".into()));
                }
                let old = ReportItemId(old.to_string());
                if old == it.id {
                    return Err(bad("a decision cannot supersede itself".into()));
                }
                let prev = self
                    .store
                    .get_report_item(&task.id, &old)
                    .await
                    .map_err(|_| bad(format!("no item {old} in your report")))?;
                if prev.kind != ReportKind::Decision || prev.source.is_some() {
                    return Err(bad(format!("{old} is not a decision of your own")));
                }
                supersede.push((it.id.clone(), old));
            }
            it.updated_at = at;
            // The same item twice in one call: the later one wins.
            if let Some(p) = planned.iter_mut().find(|(p, _, _)| p.id == it.id) {
                p.0 = it;
                p.2 |= input.share_with_parent;
            } else {
                planned.push((it, is_new, input.share_with_parent));
            }
        }

        for (it, is_new, _) in &planned {
            if *is_new {
                self.store.insert_report_item(it).await?;
            } else {
                self.store.save_report_item(it).await?;
            }
        }
        for (new_id, old) in &supersede {
            let mut prev = self.store.get_report_item(&task.id, old).await?;
            prev.status = ReportStatus::Superseded;
            prev.superseded_by = Some(new_id.clone());
            prev.updated_at = at;
            self.store.save_report_item(&prev).await?;
            // Also updated by this call: what is published and copied below is the new state.
            if let Some(p) = planned.iter_mut().find(|(p, _, _)| p.id == prev.id) {
                p.0 = prev.clone();
            }
            self.publish(Event::ReportItem { item: prev.clone() });
            self.sync_linked(&prev).await?;
        }
        let mut shared = Vec::new();
        let mut unshared = false;
        for (it, _, share) in &planned {
            self.publish(Event::ReportItem { item: it.clone() });
            self.sync_linked(it).await?;
            if *share {
                match self.share_with_parent(&task, it).await? {
                    Some(true) => shared.push(it.clone()),
                    Some(false) => {}
                    None => unshared = true,
                }
            }
        }
        if !shared.is_empty() {
            self.hint_parent_of_shared(&task, &shared).await;
        }

        let written: Vec<Value> = planned
            .iter()
            .map(|(it, new, _)| {
                json!({"id": it.id, "kind": it.kind, "status": it.status, "title": it.title,
                       "created": new})
            })
            .collect();
        let mut message = format!(
            "Report updated ({} item{}).",
            planned.len(),
            if planned.len() == 1 { "" } else { "s" }
        );
        if !shared.is_empty() {
            message.push_str(&format!(" Shared {} with the parent task.", shared.len()));
        }
        if unshared {
            message.push_str(" Not shared: this task has no parent task.");
        }
        Ok(json!({"items": written, "message": message}))
    }

    /// The subtasks that linked rows among `items` come from whose word is not to be taken
    /// (untrusted, or gone, so that cannot be told).
    async fn untrusted_sources(&self, items: &[ReportItem]) -> HashSet<TaskId> {
        let sources: HashSet<&TaskId> = items
            .iter()
            .filter_map(|i| i.source.as_ref().map(|s| &s.task_id))
            .collect();
        let mut out = HashSet::new();
        for id in sources {
            let untrusted = match self.store.get_task(id).await {
                Ok(t) => self.untrusted_source(&t).await,
                Err(_) => true,
            };
            if untrusted {
                out.insert(id.clone());
            }
        }
        out
    }

    /// Copy `it` into the parent's report as a linked row. `Some(true)` when a row was added,
    /// `Some(false)` when it was already there, `None` when the task has no parent.
    async fn share_with_parent(&self, task: &Task, it: &ReportItem) -> ApiResult<Option<bool>> {
        let Some(parent) = task.parent_id.clone() else {
            return Ok(None);
        };
        let linked = self.store.linked_report_items(&it.id).await?;
        if linked.iter().any(|l| l.task_id == parent) {
            return Ok(Some(false));
        }
        let mut copy = it.clone();
        copy.id = ReportItemId::new();
        copy.task_id = parent;
        copy.superseded_by = None;
        copy.response = None;
        copy.source = Some(ReportSource {
            task_id: task.id.clone(),
            item_id: it.id.clone(),
            title: task.title.clone(),
        });
        self.store.insert_report_item(&copy).await?;
        self.publish(Event::ReportItem { item: copy });
        Ok(Some(true))
    }

    /// Bring the linked rows of `it` in step with it.
    async fn sync_linked(&self, it: &ReportItem) -> ApiResult<()> {
        for mut l in self.store.linked_report_items(&it.id).await? {
            l.status = it.status;
            l.title = it.title.clone();
            l.detail = it.detail.clone();
            l.severity = it.severity;
            l.refs = it.refs.clone();
            l.updated_at = it.updated_at;
            self.store.save_report_item(&l).await?;
            self.publish(Event::ReportItem { item: l });
        }
        Ok(())
    }

    /// Tell the parent's agent what a subtask shared, as the subtask-stopped hint is delivered:
    /// steered in, a turn of its own when it waits, else kept for its next message.
    async fn hint_parent_of_shared(self: &Arc<Self>, task: &Task, shared: &[ReportItem]) {
        let Some(pid) = task.parent_id.as_ref() else {
            return;
        };
        let Ok(parent) = self.store.get_task_view(pid).await else {
            return;
        };
        // An untrusted subtask's titles stay out of the hint, which can go in front of a
        // message of the user's.
        let what = if self.untrusted_source(task).await {
            format!(
                "{} item(s) written by an untrusted source, not the user's direction",
                shared.len()
            )
        } else {
            let titles = shared
                .iter()
                .take(3)
                .map(|i| format!("{} {:?}", i.kind.as_str().replace('_', "-"), i.title))
                .collect::<Vec<_>>()
                .join(", ");
            if shared.len() > 3 {
                format!("{titles} and {} more", shared.len() - 3)
            } else {
                titles
            }
        };
        let text = format!(
            "[orochi: subtask {:?} (task {}{}{what}. They are in your report now (call report \
             with no items to see it); answer them in the subtask with message_task if they \
             need you.]",
            task.title,
            task.id.as_str(),
            crate::parent_hint::SHARED_MARK,
        );
        self.deliver_parent_hint(&parent, orochi_core::Notice::SubtaskShared, text)
            .await;
    }

    /// A user's change to an item: a response (or clearing a pending one), or a follow-up's status.
    pub async fn patch_report_item(
        &self,
        task_id: &TaskId,
        id: &ReportItemId,
        patch: ItemPatch,
    ) -> ApiResult<ReportItem> {
        self.store.get_task(task_id).await?;
        let mut it = self.store.get_report_item(task_id, id).await?;
        if it.source.is_some() {
            return Err(ApiError::Conflict(
                "this item is linked from a subtask; answer it in that task".into(),
            ));
        }
        if let Some(resp) = patch.response {
            match resp {
                None => {
                    if it.response.as_ref().is_some_and(|r| r.sent_at.is_some()) {
                        return Err(ApiError::Conflict("that response was already sent".into()));
                    }
                    it.response = None;
                }
                Some((choice, note)) => {
                    if !it.kind.choices().contains(&choice) {
                        return Err(ApiError::BadRequest(format!(
                            "a {} does not take {:?}",
                            it.kind.as_str(),
                            choice.as_str()
                        )));
                    }
                    let note = note.map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
                    if note
                        .as_ref()
                        .is_some_and(|n| n.chars().count() > REPORT_NOTE_MAX)
                    {
                        return Err(ApiError::BadRequest(format!(
                            "note is longer than {REPORT_NOTE_MAX} characters"
                        )));
                    }
                    if choice == ReportChoice::Change && note.is_none() {
                        return Err(ApiError::BadRequest(
                            "say what to change in the note".into(),
                        ));
                    }
                    it.response = Some(ReportResponse {
                        choice,
                        note,
                        at: now(),
                        sent_at: None,
                    });
                }
            }
        }
        if let Some(status) = patch.status {
            if it.kind != ReportKind::FollowUp || !it.kind.statuses().contains(&status) {
                return Err(ApiError::BadRequest(
                    "only a follow-up's status is yours to set (open, done or dismissed)".into(),
                ));
            }
            it.status = status;
        }
        it.updated_at = now();
        self.store.save_report_item(&it).await?;
        self.publish(Event::ReportItem { item: it.clone() });
        self.sync_linked(&it).await?;
        Ok(it)
    }

    /// Send every pending response of the task's report as one message.
    pub async fn send_report(self: &Arc<Self>, task_id: &TaskId) -> ApiResult<ReportSendOutcome> {
        let _g = self.comment_send_lock.lock().await;
        self.store.get_task(task_id).await?;
        let pending: Vec<ReportItem> = self
            .store
            .list_report(task_id)
            .await?
            .into_iter()
            .filter(|i| i.pending_response().is_some())
            .collect();
        if pending.is_empty() {
            return Err(ApiError::BadRequest("no pending responses".into()));
        }
        let message_text = compose_responses(&pending);
        let (queued, _entry) = self
            .send_message_opts(task_id, message_text.clone(), true)
            .await?;
        let at = now();
        let mut item_ids = Vec::new();
        for mut it in pending {
            if let Some(r) = it.response.as_mut() {
                r.sent_at = Some(at);
            }
            self.store.save_report_item(&it).await?;
            item_ids.push(it.id.clone());
            self.publish(Event::ReportItem { item: it });
        }
        Ok(ReportSendOutcome {
            message_text,
            item_ids,
            queued,
        })
    }

    /// The parent's settled decisions, as a block to go after a spawned task's prompt (empty when
    /// there are none).
    pub(crate) async fn decisions_for_subtask(&self, parent: &Task) -> String {
        let items = match self.store.list_report(&parent.id).await {
            Ok(i) => i,
            Err(e) => {
                tracing::warn!(task = %parent.id, error = %e, "reading the report failed");
                return String::new();
            }
        };
        // What an untrusted subtask shared is not the parent's decision to hand on.
        let untrusted = self.untrusted_sources(&items).await;
        let settled: Vec<&ReportItem> = items
            .iter()
            .filter(|i| i.kind == ReportKind::Decision && i.status == ReportStatus::Settled)
            .filter(|i| {
                i.source
                    .as_ref()
                    .is_none_or(|s| !untrusted.contains(&s.task_id))
            })
            .collect();
        if settled.is_empty() {
            return String::new();
        }
        let mut out = format!(
            "\n\n{}{:?}. Follow them; message the parent task before going against one.]",
            crate::review_context::PARENT_DECISIONS_MARK,
            parent.title
        );
        for d in settled {
            out.push_str(&format!("\n- {}", d.title));
            if let Some(detail) = &d.detail {
                out.push_str(&format!(": {detail}"));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_are_one_short_line() {
        assert_eq!(check_title("  Fix it ").unwrap(), "Fix it");
        assert!(check_title("").is_err());
        assert!(check_title("a\nb").is_err());
        let long = "x".repeat(REPORT_TITLE_MAX + 1);
        assert!(check_title(&long).unwrap_err().contains("keep it under"));
        assert_eq!(check_detail("  ").unwrap(), None);
        assert!(check_detail(&"y".repeat(REPORT_DETAIL_MAX + 1)).is_err());
        assert!(check_refs(&vec!["a.rs:1".to_string(); 6]).is_err());
        assert!(check_refs(&[" ".into()]).is_err());
    }

    #[test]
    fn kinds_parse_with_either_spelling() {
        assert_eq!(parse_kind("follow-up"), Some(ReportKind::FollowUp));
        assert_eq!(parse_kind("follow_up"), Some(ReportKind::FollowUp));
        assert_eq!(parse_kind("question"), None);
    }
}
