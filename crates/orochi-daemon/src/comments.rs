//! M2 line comments: create / patch / send / re-evaluation (docs/api-m2.md).

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use orochi_core::comment::{
    compose_message, evaluate_comment, normalize_reactions, report_anchor, Comment, QUOTE_MAX_LINES,
};
use orochi_core::{
    now, CommentAnchor, CommentAuthor, CommentId, CommentSide, CommentStatus, Event, ReportItemId,
    SessionId, TaskId, TranscriptEntry,
};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

/// What a new comment is on: diff lines, or a report item (docs/report.md).
#[derive(Debug, Clone)]
pub enum CommentTarget {
    Lines {
        anchor: CommentAnchor,
        quote: Vec<String>,
    },
    ReportItem(ReportItemId),
}

#[derive(Debug, Clone)]
pub struct NewComment {
    pub target: CommentTarget,
    pub body: String,
    pub reply_to: Option<CommentId>,
}

#[derive(Debug, Clone, Default)]
pub struct CommentPatch {
    pub body: Option<String>,
    pub status: Option<CommentStatus>,
    /// Replaces the comment's reactions (any status).
    pub reactions: Option<Vec<String>>,
}

#[derive(Debug)]
pub struct SendOutcome {
    pub message_text: String,
    pub comment_ids: Vec<CommentId>,
    pub queued: bool,
    pub entry: TranscriptEntry,
}

impl AppState {
    pub async fn create_comment(&self, task_id: &TaskId, req: NewComment) -> ApiResult<Comment> {
        self.store.get_task(task_id).await?;
        if req.body.trim().is_empty() {
            return Err(ApiError::BadRequest("body must not be blank".into()));
        }
        let parent = match &req.reply_to {
            Some(r) => Some(self.store.get_comment(task_id, r).await?),
            None => None,
        };
        let (anchor, quote, report_item) = match req.target {
            CommentTarget::Lines { anchor: a, quote } => {
                if a.start_line < 1 {
                    return Err(ApiError::BadRequest("start_line must be >= 1".into()));
                }
                if a.end_line < a.start_line {
                    return Err(ApiError::BadRequest(
                        "end_line must be >= start_line".into(),
                    ));
                }
                if a.end_line - a.start_line >= QUOTE_MAX_LINES {
                    return Err(ApiError::BadRequest(format!(
                        "a comment can be on at most {QUOTE_MAX_LINES} lines; select fewer"
                    )));
                }
                if quote.len() != (a.end_line - a.start_line + 1) as usize {
                    return Err(ApiError::BadRequest(
                        "quote length must equal end_line - start_line + 1".into(),
                    ));
                }
                if parent.as_ref().is_some_and(|p| p.report_item.is_some()) {
                    return Err(ApiError::BadRequest(
                        "a reply to a comment on a report item is on that item: give report_item, not anchor"
                            .into(),
                    ));
                }
                (a, quote, None)
            }
            CommentTarget::ReportItem(item_id) => {
                let item = self.store.get_report_item(task_id, &item_id).await?;
                match &parent {
                    Some(p) if p.report_item.as_ref() != Some(&item_id) => {
                        return Err(ApiError::BadRequest(
                            "reply_to is a comment on something else".into(),
                        ));
                    }
                    // A reply keeps the thread's quote (the title when it started).
                    Some(p) => (report_anchor(), p.quote.clone(), Some(item_id)),
                    None => (report_anchor(), vec![item.title], Some(item_id)),
                }
            }
        };
        let computed = Comment::initial_computed(&anchor);
        let mut c = Comment {
            id: CommentId::new(),
            task_id: task_id.clone(),
            anchor,
            quote,
            body: req.body,
            status: CommentStatus::Pending,
            reply_to: req.reply_to,
            author: orochi_core::CommentAuthor::User,
            created_at: now(),
            sent_at: None,
            sent_in_turn: None,
            outdated: false,
            lines_changed_since_sent: false,
            current_start_line: None,
            current_end_line: None,
            report_item,
            reactions: vec![],
        };
        c.set_computed(computed);
        self.store.insert_comment(&c).await?;
        self.publish(Event::CommentCreated { comment: c.clone() });
        Ok(c)
    }

    pub async fn patch_comment(
        &self,
        task_id: &TaskId,
        id: &CommentId,
        patch: CommentPatch,
    ) -> ApiResult<Comment> {
        self.store.get_task(task_id).await?;
        let mut c = self.store.get_comment(task_id, id).await?;
        if let Some(rs) = &patch.reactions {
            c.reactions = normalize_reactions(rs).map_err(ApiError::BadRequest)?;
        }
        if let Some(body) = patch.body {
            if c.status != CommentStatus::Pending {
                return Err(ApiError::Conflict(
                    "body can only be edited while pending".into(),
                ));
            }
            if body.trim().is_empty() {
                return Err(ApiError::BadRequest("body must not be blank".into()));
            }
            c.body = body;
        }
        if let Some(status) = patch.status {
            match (c.status, status) {
                (CommentStatus::Pending, CommentStatus::Pending) => {}
                (CommentStatus::Pending | CommentStatus::Sent, CommentStatus::Resolved) => {
                    c.status = CommentStatus::Resolved;
                }
                (CommentStatus::Resolved, CommentStatus::Resolved) => {}
                (CommentStatus::Resolved, CommentStatus::Sent) => {
                    if c.sent_at.is_none() {
                        return Err(ApiError::Conflict(
                            "comment was never sent; cannot reopen as sent".into(),
                        ));
                    }
                    c.status = CommentStatus::Sent;
                }
                (CommentStatus::Sent, CommentStatus::Sent) => {}
                (_, CommentStatus::Sent) => {
                    return Err(ApiError::Conflict(
                        "use POST /comments/send to send pending comments".into(),
                    ));
                }
                (_, CommentStatus::Pending) => {
                    return Err(ApiError::Conflict(
                        "only a pending comment can be set to pending".into(),
                    ));
                }
            }
            // `lines_changed_since_sent` depends on status; recompute from the stored flags.
            let latest = self.store.latest_turn(task_id).await?.map_or(0, |t| t.n);
            c.lines_changed_since_sent = c.anchor.side == CommentSide::New
                && c.status != CommentStatus::Pending
                && c.sent_in_turn.is_some_and(|t| latest >= t)
                && c.outdated;
        }
        self.store.save_comment(&c).await?;
        self.publish(Event::CommentUpdated { comment: c.clone() });
        if let Some(status @ (CommentStatus::Resolved | CommentStatus::Sent)) = patch.status {
            self.propagate_thread_status(task_id, &c, status).await?;
        }
        Ok(c)
    }

    /// Resolving or reopening a comment applies to its whole thread (root and all replies).
    async fn propagate_thread_status(
        &self,
        task_id: &TaskId,
        changed: &Comment,
        status: CommentStatus,
    ) -> ApiResult<()> {
        let all = self.store.list_comments(task_id, None).await?;
        let parent_of: HashMap<&CommentId, Option<&CommentId>> =
            all.iter().map(|c| (&c.id, c.reply_to.as_ref())).collect();
        let root_of = |start: &CommentId| {
            let mut cur = start;
            // Bounded walk: guards against a (corrupt) reply cycle.
            for _ in 0..all.len() {
                match parent_of.get(cur) {
                    Some(Some(p)) => cur = p,
                    _ => break,
                }
            }
            cur.clone()
        };
        let root = root_of(&changed.id);
        let latest = self.store.latest_turn(task_id).await?.map_or(0, |t| t.n);
        for mut m in all.iter().cloned() {
            if m.id == changed.id || root_of(&m.id) != root {
                continue;
            }
            let next = match (m.status, status) {
                (CommentStatus::Resolved, CommentStatus::Resolved) => continue,
                (_, CommentStatus::Resolved) => CommentStatus::Resolved,
                (CommentStatus::Resolved, _) if m.sent_at.is_some() => CommentStatus::Sent,
                (CommentStatus::Resolved, _) => CommentStatus::Pending,
                _ => continue,
            };
            m.status = next;
            m.lines_changed_since_sent = m.anchor.side == CommentSide::New
                && m.status != CommentStatus::Pending
                && m.sent_in_turn.is_some_and(|t| latest >= t)
                && m.outdated;
            self.store.save_comment(&m).await?;
            self.publish(Event::CommentUpdated { comment: m });
        }
        Ok(())
    }

    pub async fn delete_comment(&self, task_id: &TaskId, id: &CommentId) -> ApiResult<()> {
        self.store.get_task(task_id).await?;
        let c = self.store.get_comment(task_id, id).await?;
        if c.status != CommentStatus::Pending {
            return Err(ApiError::Conflict(
                "only pending comments can be deleted; resolve it instead".into(),
            ));
        }
        self.store.delete_comment(task_id, id).await?;
        self.publish(Event::CommentDeleted {
            task_id: task_id.clone(),
            comment_id: id.clone(),
        });
        Ok(())
    }

    /// Compose the selected pending comments (default: all) into one message and deliver it
    /// like `POST /messages` with `steer`: mid-turn it goes to the agent right away (read at its
    /// next tool call) instead of waiting for the turn to end.
    pub async fn send_comments(
        self: &Arc<Self>,
        task_id: &TaskId,
        ids: Option<Vec<CommentId>>,
        note: Option<String>,
    ) -> ApiResult<SendOutcome> {
        let _g = self.comment_send_lock.lock().await;
        let task = self.store.get_task(task_id).await?;
        let pending = self
            .store
            .list_comments(task_id, Some(CommentStatus::Pending))
            .await?;
        let mut selected: Vec<Comment> = match ids {
            None => pending,
            Some(ids) => {
                let by_id: HashMap<&CommentId, &Comment> =
                    pending.iter().map(|c| (&c.id, c)).collect();
                let mut seen = HashSet::new();
                let mut out = Vec::new();
                for id in &ids {
                    let Some(c) = by_id.get(id) else {
                        return Err(ApiError::Conflict(format!(
                            "comment {id} is not a pending comment of this task"
                        )));
                    };
                    if seen.insert(id) {
                        out.push((*c).clone());
                    }
                }
                out
            }
        };
        if selected.is_empty() {
            return Err(ApiError::BadRequest("no pending comments".into()));
        }
        let message_text =
            compose_message(&mut selected, note.as_deref(), task.base_commit.as_deref());
        let turn_count = self.store.get_task_view(task_id).await?.turn_count;
        let (queued, entry) = self
            .send_message_opts(task_id, message_text.clone(), true)
            .await?;
        let at = now();
        for c in &mut selected {
            c.status = CommentStatus::Sent;
            c.sent_at = Some(at);
            c.sent_in_turn = Some(turn_count + 1);
            self.store.save_comment(c).await?;
        }
        let comment_ids: Vec<CommentId> = selected.iter().map(|c| c.id.clone()).collect();
        self.publish(Event::CommentsSent {
            task_id: task_id.clone(),
            comment_ids: comment_ids.clone(),
            comments: selected,
            message_text: message_text.clone(),
            queued,
        });
        Ok(SendOutcome {
            message_text,
            comment_ids,
            queued,
            entry,
        })
    }

    /// `comment_reply` MCP tool: the agent of `session_id` answers comment `parent_id` of its own
    /// task. The reply is a `sent` comment by the agent with the parent's anchor and quote;
    /// `resolve` also resolves the thread (the root comment). `NotFound` for a comment that is
    /// not of the session's task.
    pub async fn agent_comment_reply(
        &self,
        session_id: &SessionId,
        parent_id: &CommentId,
        body: String,
        resolve: bool,
    ) -> ApiResult<(Comment, bool)> {
        let session = self.store.get_session(session_id).await?;
        let task_id = session.task_id;
        let parent = self.store.get_comment(&task_id, parent_id).await?;
        if body.trim().is_empty() {
            return Err(ApiError::BadRequest("body must not be blank".into()));
        }
        let turn_count = self.store.get_task_view(&task_id).await?.turn_count;
        let mut reply = parent.clone();
        reply.id = CommentId::new();
        reply.body = body;
        reply.status = CommentStatus::Sent;
        reply.reply_to = Some(parent.id.clone());
        reply.author = CommentAuthor::Agent;
        reply.created_at = now();
        reply.sent_at = Some(reply.created_at);
        reply.sent_in_turn = Some(turn_count + 1);
        reply.lines_changed_since_sent = false;
        reply.reactions = vec![];
        self.store.insert_comment(&reply).await?;
        self.publish(Event::CommentCreated {
            comment: reply.clone(),
        });
        let mut resolved = false;
        if resolve {
            // The thread's root carries the resolved state.
            let mut root = parent;
            while let Some(p) = root.reply_to.clone() {
                match self.store.get_comment(&task_id, &p).await {
                    Ok(c) => root = c,
                    Err(_) => break,
                }
            }
            if root.status != CommentStatus::Resolved {
                root.status = CommentStatus::Resolved;
                self.store.save_comment(&root).await?;
                self.publish(Event::CommentUpdated {
                    comment: root.clone(),
                });
            }
            self.propagate_thread_status(&task_id, &root, CommentStatus::Resolved)
                .await?;
            resolved = true;
        }
        Ok((reply, resolved))
    }

    /// Re-anchor all comments of a task against the snapshot `commit` (turn `n`), emitting
    /// `comment_updated` for those whose computed fields changed. Best effort.
    pub(crate) async fn reevaluate_comments(
        &self,
        task_id: &TaskId,
        repo_dir: &Path,
        commit: &str,
        n: u32,
    ) {
        let comments = match self.store.list_comments(task_id, None).await {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(%task_id, error = %e, "list comments failed");
                return;
            }
        };
        let mut files: HashMap<String, Option<Option<String>>> = HashMap::new();
        for mut c in comments {
            // Old-side lines never move; a comment on a report item has no lines.
            if c.anchor.side == CommentSide::Old || c.report_item.is_some() {
                continue;
            }
            let entry = match files.get(&c.anchor.path) {
                Some(f) => f.clone(),
                None => {
                    let f = match orochi_git::show_file(repo_dir, commit, &c.anchor.path).await {
                        Ok(f) => Some(f),
                        Err(e) => {
                            tracing::warn!(%task_id, path = %c.anchor.path, error = %e, "git show failed");
                            None
                        }
                    };
                    files.insert(c.anchor.path.clone(), f.clone());
                    f
                }
            };
            let Some(file) = entry else { continue };
            let computed = evaluate_comment(&c, file.as_deref(), n);
            if computed == c.computed() {
                continue;
            }
            c.set_computed(computed);
            match self.store.save_comment(&c).await {
                Ok(()) => self.publish(Event::CommentUpdated { comment: c }),
                Err(e) => tracing::warn!(%task_id, error = %e, "save comment failed"),
            }
        }
    }
}
