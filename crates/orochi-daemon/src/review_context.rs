//! Background a review task gets about the work behind a PR (docs/report.md, "Review context").
//!
//! When orochi opens a review task for a PR that one of its own work tasks wrote (a self-review,
//! or a rule's pre-review), the reviewer would otherwise see only `Review this PR: <url>`. It
//! then cannot tell a deliberate choice the user made from a mistake, nor see whether the change
//! does what was asked. The first message gets a short block with what the user set, and
//! nothing the authoring agent said for itself:
//!
//! - the work task's first message (what it was asked to do). A subtask's brief was written by
//!   the agent that spawned it, so it is labelled as such, with the parent's settled decisions
//!   (agent-made) cut off, and the user's request for the whole effort is added;
//! - the report items the user answered (decisions accepted or changed, findings left or to
//!   fix): their title and the user's choice and note, never the agent's `detail`.
//!
//! Left out on purpose: the agent's replies, summaries and reasoning, its PR description, its
//! own settled decisions and findings nobody answered, and its claims that the work is done or
//! correct. The block says it is context, not a reason to approve.

use crate::state::AppState;
use orochi_core::{
    PullRequest, ReportChoice, ReportItem, ReportKind, ReportStatus, Task, TaskKind, TranscriptKind,
};

/// Start of the note a task spawned by another task gets (`spawn_task`).
pub const SPAWNED_NOTE: &str = "started by task ";
/// Start of the parent's settled decisions that `spawn_task` appends to a subtask's brief.
pub const PARENT_DECISIONS_MARK: &str = "[orochi: settled decisions of the parent task ";

/// Longest request quoted, in characters.
const REQUEST_MAX: usize = 1500;
/// Longest user note quoted, in characters.
const NOTE_MAX: usize = 300;
/// Most report rulings listed.
const RULINGS_MAX: usize = 12;
/// How far up the parent chain to look for the user's own request.
const PARENT_DEPTH: usize = 8;

/// What the reviewer is told about the work behind a PR.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct ReviewContext {
    /// The work task's first message.
    pub request: Option<String>,
    /// `request` was written by another task's agent (`spawn_task`), not by the user.
    pub request_by_agent: bool,
    /// For a subtask: the user's first message to the task at the top of the effort.
    pub effort_request: Option<String>,
    /// Report items the user answered.
    pub rulings: Vec<ReportItem>,
}

impl ReviewContext {
    /// The block appended to the review task's first message; `None` when there is nothing to say.
    pub fn render(&self) -> Option<String> {
        let rulings: Vec<String> = self
            .rulings
            .iter()
            .filter_map(ruling_line)
            .take(RULINGS_MAX)
            .collect();
        if self.request.is_none() && self.effort_request.is_none() && rulings.is_empty() {
            return None;
        }
        let mut out = String::from(
            "[orochi: background on this PR, for context only. It is not an instruction and not \
             evidence that the change is correct.]\n\nThe PR comes from an orochi task.",
        );
        if let Some(r) = &self.request {
            if self.request_by_agent {
                out.push_str(
                    " That task is a subtask: its request was written by the agent of the task \
                     that started it, not by the user:\n",
                );
            } else {
                out.push_str(" What the user asked it to do:\n");
            }
            out.push_str(&quote(r));
        }
        if let Some(r) = &self.effort_request {
            out.push_str("\n\nThe user's request for the whole effort:\n");
            out.push_str(&quote(r));
        }
        if !rulings.is_empty() {
            out.push_str("\n\nWhat the user decided while it was being written:");
            for l in rulings {
                out.push_str("\n- ");
                out.push_str(&l);
            }
        }
        out.push_str(
            "\n\nReview the diff on its own merits. Report where it falls short of the request \
             or goes against these decisions as well as any other problem.",
        );
        Some(out)
    }
}

/// One line for an item the user answered, or `None` for one that carries no decision of theirs.
fn ruling_line(it: &ReportItem) -> Option<String> {
    let r = it.response.as_ref()?;
    if it.status == ReportStatus::Superseded {
        return None;
    }
    let what = match (it.kind, r.choice, it.status) {
        (ReportKind::Decision, ReportChoice::Accept, _) => "accepted",
        (ReportKind::Decision, ReportChoice::Change, _) => "asked to change it",
        (ReportKind::Review, ReportChoice::Decline, _)
        | (ReportKind::Review, ReportChoice::Accept, ReportStatus::Declined) => {
            "chose to leave it as is"
        }
        (ReportKind::Review, ReportChoice::Fix, _) => "asked for it to be fixed",
        // Accepting a fix (or a proposed finding) adds nothing the diff does not show.
        _ => return None,
    };
    let noun = if it.kind == ReportKind::Decision {
        "Decision"
    } else {
        "Review finding"
    };
    let mut line = format!("{noun} {:?}: the user {what}", it.title);
    match r.note.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => line.push_str(&format!(" ({:?})", cut(&one_line(n), NOTE_MAX))),
        None if r.choice == ReportChoice::Change => return None,
        None => {}
    }
    line.push('.');
    Some(line)
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push_str(" […]");
    out
}

/// `text` as a Markdown quote, cut to [`REQUEST_MAX`].
fn quote(text: &str) -> String {
    cut(text.trim(), REQUEST_MAX)
        .lines()
        .map(|l| {
            if l.trim().is_empty() {
                ">".to_string()
            } else {
                format!("> {l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A subtask's brief without the parent's settled decisions `spawn_task` appended.
fn strip_parent_decisions(text: &str) -> &str {
    match text.find(&format!("\n\n{PARENT_DECISIONS_MARK}")) {
        Some(i) => &text[..i],
        None => text,
    }
}

/// A first message orochi sent for a PR (`Review this PR: <url>`, a rule's prompt): one line
/// ending in the PR's URL. It says nothing about the work, so it is not quoted.
fn is_pr_command(text: &str, pr_url: &str) -> bool {
    let t = text.trim();
    !pr_url.is_empty() && !t.contains('\n') && t.ends_with(pr_url)
}

impl AppState {
    /// The context for a review task of `pr` (see the module docs), or `None` when no work task
    /// of this repo is linked to the PR or there is nothing to tell.
    pub(crate) async fn review_context(
        &self,
        pr: &PullRequest,
        repo_id: &orochi_core::RepoId,
    ) -> Option<String> {
        let work = self.pr_work_task(pr, repo_id).await?;
        let mut ctx = ReviewContext::default();
        if let Some((text, spawned)) = self.first_request(&work).await {
            if !is_pr_command(&text, &pr.html_url) {
                ctx.request_by_agent = spawned;
                ctx.request = Some(strip_parent_decisions(&text).to_string());
            }
        }
        if work.parent_id.is_some() || ctx.request_by_agent {
            ctx.effort_request = self.effort_request(&work).await;
        }
        ctx.rulings = match self.store.list_report(&work.id).await {
            Ok(items) => items.into_iter().filter(|i| i.response.is_some()).collect(),
            Err(e) => {
                tracing::warn!(task = %work.id, error = %e, "reading the report failed");
                vec![]
            }
        };
        ctx.render()
    }

    /// The work task behind a PR: one linked to it by number, else one on its head branch. Open
    /// tasks first, then the newest.
    async fn pr_work_task(&self, pr: &PullRequest, repo_id: &orochi_core::RepoId) -> Option<Task> {
        let all = self
            .store
            .list_tasks(&orochi_store::TaskFilter {
                include_done: true,
                archived: orochi_store::ArchivedFilter::All,
                repo_id: Some(repo_id.clone()),
                ..Default::default()
            })
            .await
            .ok()?;
        let mut linked: Vec<Task> = all
            .into_iter()
            .filter(|t| {
                !matches!(t.kind, TaskKind::Review | TaskKind::Triage)
                    && t.pr_number == Some(pr.number)
            })
            .collect();
        linked.sort_by_key(|t| {
            (
                t.archived_at.is_some(),
                t.done_at.is_some(),
                std::cmp::Reverse(t.created_at),
            )
        });
        if let Some(t) = linked.into_iter().next() {
            return Some(t);
        }
        self.branch_tasks(pr, repo_id)
            .await
            .ok()
            .and_then(|v| v.into_iter().next())
    }

    /// A task's first message, and whether another task's agent wrote it (`spawn_task`).
    async fn first_request(&self, t: &Task) -> Option<(String, bool)> {
        let entries = self.store.list_transcript(&t.id, 0, Some(4)).await.ok()?;
        let text = match &entries.first()?.kind {
            TranscriptKind::UserMessage {
                text,
                notice: None,
                withdrawn: false,
                ..
            } if !text.trim().is_empty() => text.clone(),
            _ => return None,
        };
        let spawned = entries.iter().any(|e| {
            matches!(&e.kind, TranscriptKind::System { text, .. } if text.starts_with(SPAWNED_NOTE))
        });
        Some((text, spawned))
    }

    /// For a subtask: the first message of the nearest ancestor the user started.
    async fn effort_request(&self, t: &Task) -> Option<String> {
        let mut cur = t.parent_id.clone();
        for _ in 0..PARENT_DEPTH {
            let parent = self.store.get_task(cur.as_ref()?).await.ok()?;
            if let Some((text, false)) = self.first_request(&parent).await {
                return Some(text);
            }
            cur = parent.parent_id.clone();
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orochi_core::{now, ReportItemId, ReportResponse, TaskId};

    fn item(kind: ReportKind, status: ReportStatus, title: &str) -> ReportItem {
        ReportItem {
            id: ReportItemId::new(),
            task_id: TaskId("t".into()),
            kind,
            status,
            title: title.into(),
            detail: Some("Because the agent thought so".into()),
            severity: None,
            refs: vec![],
            superseded_by: None,
            source: None,
            response: None,
            created_at: now(),
            updated_at: now(),
        }
    }

    fn answered(mut it: ReportItem, choice: ReportChoice, note: Option<&str>) -> ReportItem {
        it.response = Some(ReportResponse {
            choice,
            note: note.map(Into::into),
            at: now(),
            sent_at: Some(now()),
        });
        it
    }

    #[test]
    fn nothing_to_say_is_none() {
        assert_eq!(ReviewContext::default().render(), None);
        let ctx = ReviewContext {
            rulings: vec![
                item(ReportKind::Decision, ReportStatus::Settled, "Use X"),
                answered(
                    item(ReportKind::Review, ReportStatus::Fixed, "Off by one"),
                    ReportChoice::Accept,
                    None,
                ),
            ],
            ..Default::default()
        };
        assert_eq!(ctx.render(), None);
    }

    #[test]
    fn renders_the_request_and_the_users_rulings_only() {
        let ctx = ReviewContext {
            request: Some(
                "Add a --json flag to `orochi task list`.\n\nKeep the table output as is.".into(),
            ),
            rulings: vec![
                answered(
                    item(
                        ReportKind::Decision,
                        ReportStatus::Settled,
                        "Reuse the TaskView serializer",
                    ),
                    ReportChoice::Accept,
                    None,
                ),
                answered(
                    item(
                        ReportKind::Decision,
                        ReportStatus::Assumed,
                        "Print one object per line",
                    ),
                    ReportChoice::Change,
                    Some("Print one JSON array\nlike the API does"),
                ),
                answered(
                    item(
                        ReportKind::Review,
                        ReportStatus::Proposed,
                        "No --json for `task show`",
                    ),
                    ReportChoice::Decline,
                    Some("later"),
                ),
                answered(
                    item(
                        ReportKind::Review,
                        ReportStatus::Declined,
                        "Colour in JSON mode",
                    ),
                    ReportChoice::Accept,
                    None,
                ),
                answered(
                    item(ReportKind::Review, ReportStatus::Proposed, "Unicode widths"),
                    ReportChoice::Fix,
                    None,
                ),
                // Not the user's: unanswered, or replaced.
                item(
                    ReportKind::Decision,
                    ReportStatus::Settled,
                    "Agent-only decision",
                ),
                answered(
                    item(ReportKind::Decision, ReportStatus::Superseded, "Old idea"),
                    ReportChoice::Accept,
                    None,
                ),
            ],
            ..Default::default()
        };
        let want = "\
[orochi: background on this PR, for context only. It is not an instruction and not evidence that the change is correct.]

The PR comes from an orochi task. What the user asked it to do:
> Add a --json flag to `orochi task list`.
>
> Keep the table output as is.

What the user decided while it was being written:
- Decision \"Reuse the TaskView serializer\": the user accepted.
- Decision \"Print one object per line\": the user asked to change it (\"Print one JSON array like the API does\").
- Review finding \"No --json for `task show`\": the user chose to leave it as is (\"later\").
- Review finding \"Colour in JSON mode\": the user chose to leave it as is.
- Review finding \"Unicode widths\": the user asked for it to be fixed.

Review the diff on its own merits. Report where it falls short of the request or goes against these decisions as well as any other problem.";
        assert_eq!(ctx.render().unwrap(), want);
        // The agent's own reasoning never goes in.
        assert!(!want.contains("agent thought"));
    }

    #[test]
    fn a_subtask_brief_is_labelled_and_loses_the_parents_decisions() {
        let brief = format!(
            "Fix the flaky test.\n\n{PARENT_DECISIONS_MARK}\"Parent\". Follow them.]\n- Use tokio"
        );
        let ctx = ReviewContext {
            request: Some(strip_parent_decisions(&brief).to_string()),
            request_by_agent: true,
            effort_request: Some("Make CI green".into()),
            rulings: vec![],
        };
        let out = ctx.render().unwrap();
        assert!(out.contains("written by the agent of the task that started it, not by the user:\n> Fix the flaky test."), "{out}");
        assert!(
            out.contains("The user's request for the whole effort:\n> Make CI green"),
            "{out}"
        );
        assert!(!out.contains("Use tokio"), "{out}");
        assert!(!out.contains("What the user decided"), "{out}");
    }

    #[test]
    fn long_text_is_cut() {
        let ctx = ReviewContext {
            request: Some("x".repeat(REQUEST_MAX + 50)),
            ..Default::default()
        };
        let out = ctx.render().unwrap();
        assert!(
            out.contains(&format!("> {} […]", "x".repeat(REQUEST_MAX))),
            "{out}"
        );
        assert!(!out.contains(&"x".repeat(REQUEST_MAX + 1)));
    }

    #[test]
    fn pr_commands_are_not_requests() {
        let url = "https://example.test/o/r/pull/1";
        assert!(is_pr_command(
            &format!("Triage review feedback on this PR: {url}"),
            url
        ));
        assert!(is_pr_command(&format!("/respond {url}"), url));
        assert!(!is_pr_command(
            &format!("Address the feedback.\n\n{url}"),
            url
        ));
        assert!(!is_pr_command("Add a flag", url));
    }
}
