//! Pure normalization of PR state transitions into [`ForgeEvent`]s.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::types::{ChecksConclusion, MyRole, PrDetail, PrRef, PrState, ReviewState};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ForgeEvent {
    ReviewRequested {
        pr: PrRef,
    },
    ReviewSubmitted {
        pr: PrRef,
        state: ReviewState,
        author: String,
        review_id: u64,
    },
    CommentAdded {
        pr: PrRef,
        author: String,
        comment_id: u64,
        /// True for inline review-thread comments, false for conversation comments.
        inline: bool,
    },
    ChecksCompleted {
        pr: PrRef,
        conclusion: ChecksConclusion,
        head_sha: String,
    },
    PushedToPr {
        pr: PrRef,
        head_sha: String,
    },
    PrMerged {
        pr: PrRef,
    },
    PrClosed {
        pr: PrRef,
    },
    /// An open PR started conflicting with its base (GitHub `mergeable: false` or
    /// `mergeable_state: "dirty"`, see `orochi_core::pr::pr_has_conflicts`).
    MergeConflict {
        pr: PrRef,
        head_sha: String,
    },
}

impl ForgeEvent {
    pub fn pr(&self) -> &PrRef {
        match self {
            ForgeEvent::ReviewRequested { pr }
            | ForgeEvent::ReviewSubmitted { pr, .. }
            | ForgeEvent::CommentAdded { pr, .. }
            | ForgeEvent::ChecksCompleted { pr, .. }
            | ForgeEvent::PushedToPr { pr, .. }
            | ForgeEvent::PrMerged { pr }
            | ForgeEvent::PrClosed { pr }
            | ForgeEvent::MergeConflict { pr, .. } => pr,
        }
    }

    /// Event name as used by `rules.toml` (`on = "..."`).
    pub fn name(&self) -> &'static str {
        match self {
            ForgeEvent::ReviewRequested { .. } => "ReviewRequested",
            ForgeEvent::ReviewSubmitted { .. } => "ReviewSubmitted",
            ForgeEvent::CommentAdded { .. } => "CommentAdded",
            ForgeEvent::ChecksCompleted { .. } => "ChecksCompleted",
            ForgeEvent::PushedToPr { .. } => "PushedToPr",
            ForgeEvent::PrMerged { .. } => "PrMerged",
            ForgeEvent::PrClosed { .. } => "PrClosed",
            ForgeEvent::MergeConflict { .. } => "MergeConflict",
        }
    }
}

fn same_user(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// Derive the events implied by `prev -> next`, ignoring activity authored by `me`.
///
/// With no `prev` (first sight of the PR) only `ReviewRequested` can fire, so a freshly
/// discovered review request still reaches the rules without replaying history.
pub fn diff_to_events(prev: Option<&PrDetail>, next: &PrDetail, me: &str) -> Vec<ForgeEvent> {
    let pr = &next.pr;
    let mut out = Vec::new();
    let requested_now = next.requested_reviewers.iter().any(|r| same_user(r, me));

    let Some(prev) = prev else {
        if requested_now && next.state == PrState::Open {
            out.push(ForgeEvent::ReviewRequested { pr: pr.clone() });
        }
        return out;
    };

    if !prev.head_sha.is_empty() && prev.head_sha != next.head_sha {
        out.push(ForgeEvent::PushedToPr {
            pr: pr.clone(),
            head_sha: next.head_sha.clone(),
        });
    }

    let was_requested = prev.requested_reviewers.iter().any(|r| same_user(r, me));
    if requested_now && !was_requested {
        out.push(ForgeEvent::ReviewRequested { pr: pr.clone() });
    }

    let prev_reviews: HashSet<u64> = prev.reviews.iter().map(|r| r.id).collect();
    let mut new_review_ids = HashSet::new();
    for r in &next.reviews {
        if prev_reviews.contains(&r.id) || r.state == ReviewState::Pending {
            continue;
        }
        new_review_ids.insert(r.id);
        if same_user(&r.author, me) {
            continue;
        }
        out.push(ForgeEvent::ReviewSubmitted {
            pr: pr.clone(),
            state: r.state,
            author: r.author.clone(),
            review_id: r.id,
        });
    }

    let prev_comments: HashSet<u64> = prev.comments.iter().map(|c| c.id).collect();
    for c in &next.comments {
        if !prev_comments.contains(&c.id) && !same_user(&c.author, me) {
            out.push(ForgeEvent::CommentAdded {
                pr: pr.clone(),
                author: c.author.clone(),
                comment_id: c.id,
                inline: false,
            });
        }
    }

    let prev_thread_comments: HashSet<u64> = prev
        .threads
        .iter()
        .flat_map(|t| t.comments.iter().map(|c| c.id))
        .collect();
    for c in next.threads.iter().flat_map(|t| t.comments.iter()) {
        if prev_thread_comments.contains(&c.id) || same_user(&c.author, me) {
            continue;
        }
        // Inline comments that arrive with a new review are covered by ReviewSubmitted.
        if c.review_id.is_some_and(|id| new_review_ids.contains(&id)) {
            continue;
        }
        out.push(ForgeEvent::CommentAdded {
            pr: pr.clone(),
            author: c.author.clone(),
            comment_id: c.id,
            inline: true,
        });
    }

    let nc = next.checks.conclusion;
    if nc.is_terminal() && (prev.checks.conclusion != nc || prev.head_sha != next.head_sha) {
        out.push(ForgeEvent::ChecksCompleted {
            pr: pr.clone(),
            conclusion: nc,
            head_sha: next.head_sha.clone(),
        });
    }

    let conflicts =
        |d: &PrDetail| orochi_core::pr::pr_has_conflicts(d.mergeable, d.mergeable_state.as_deref());
    if next.state == PrState::Open && conflicts(next) && !conflicts(prev) {
        out.push(ForgeEvent::MergeConflict {
            pr: pr.clone(),
            head_sha: next.head_sha.clone(),
        });
    }

    match (prev.state, next.state) {
        (p, PrState::Merged) if p != PrState::Merged => {
            out.push(ForgeEvent::PrMerged { pr: pr.clone() })
        }
        (PrState::Open, PrState::Closed) => out.push(ForgeEvent::PrClosed { pr: pr.clone() }),
        _ => {}
    }
    out
}

/// Derive my relationship to a PR: author, requested/actual reviewer, assignee/@-mentioned, or just watching.
pub fn my_role(d: &PrDetail, me: &str) -> MyRole {
    if same_user(&d.author, me) {
        return MyRole::Author;
    }
    if d.requested_reviewers.iter().any(|r| same_user(r, me))
        || d.reviews.iter().any(|r| same_user(&r.author, me))
    {
        return MyRole::Reviewer;
    }
    if d.assignees.iter().any(|a| same_user(a, me)) {
        return MyRole::Mentioned;
    }
    let needle = format!("@{}", me.to_ascii_lowercase());
    let mentions = |body: &str| {
        let lower = body.to_ascii_lowercase();
        lower.match_indices(&needle).any(|(i, _)| {
            // Not a prefix of a longer login (`@mattx`).
            !lower[i + needle.len()..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        })
    };
    if mentions(&d.body)
        || d.comments.iter().any(|c| mentions(&c.body))
        || d.threads
            .iter()
            .flat_map(|t| &t.comments)
            .any(|c| mentions(&c.body))
    {
        return MyRole::Mentioned;
    }
    MyRole::Watching
}
