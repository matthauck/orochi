//! `PrView.signals`: facts derived from the stored forge detail so list rows can say why a PR
//! is in the inbox without fetching the detail (docs/api-inbox.md).

use orochi_core::{CiState, PrReason, PrSignals, PrState, PullRequest, ReviewDecision, Timestamp};
use orochi_forge::{PrDetail, ReviewState};
use std::collections::HashMap;

const MAX_FAILED_NAMES: usize = 5;

/// Latest decisive review per reviewer (display login, state), dismissals removing it.
fn decisive_reviews(d: &PrDetail) -> Vec<(String, ReviewState)> {
    let mut latest: HashMap<String, (String, ReviewState)> = HashMap::new();
    let mut reviews: Vec<_> = d.reviews.iter().collect();
    reviews.sort_by_key(|r| r.id);
    for r in reviews {
        let who = r.author.to_ascii_lowercase();
        match r.state {
            ReviewState::Approved | ReviewState::ChangesRequested => {
                latest.insert(who, (r.author.clone(), r.state));
            }
            ReviewState::Dismissed => {
                latest.remove(&who);
            }
            ReviewState::Commented | ReviewState::Pending => {}
        }
    }
    let mut out: Vec<_> = latest.into_values().collect();
    out.sort_by_key(|(who, _)| who.to_ascii_lowercase());
    out
}

/// Derive the signals of `pr` from its stored `detail`. `me` is the forge login: my own comments
/// never count as new. `detail` is `None` for a PR whose detail could not be read.
pub fn compute_signals(pr: &PullRequest, detail: Option<&PrDetail>, me: Option<&str>) -> PrSignals {
    let mut s = PrSignals::default();
    if let Some(d) = detail {
        s.labels = d.labels.clone();
        s.mergeable = d.mergeable;
        s.mergeable_state = d.mergeable_state.clone();
        s.merge_queued = d.merge_queued;
        s.checks_total = d.checks.total;
        s.checks_passed = d.checks.passed;
        s.checks_failed = d.checks.failed;
        s.checks_pending = d.checks.pending;
        s.failed_checks = d
            .checks
            .failed_names
            .iter()
            .take(MAX_FAILED_NAMES)
            .cloned()
            .collect();
        for (who, st) in decisive_reviews(d) {
            match st {
                ReviewState::Approved => s.approvals.push(who),
                ReviewState::ChangesRequested => s.changes_requested_by.push(who),
                _ => {}
            }
        }
        s.open_threads = d.threads.iter().filter(|t| !t.is_resolved).count() as u32;
        s.additions = d.additions;
        s.deletions = d.deletions;
        s.changed_files = d.changed_files;

        let is_me = |a: &str| me.is_some_and(|m| m.eq_ignore_ascii_case(a));
        // (when, author) of every comment and every review that says something.
        let mut events: Vec<(Option<Timestamp>, &str)> = Vec::new();
        events.extend(
            d.comments
                .iter()
                .map(|c| (Some(c.created_at), c.author.as_str())),
        );
        events.extend(
            d.threads
                .iter()
                .flat_map(|t| &t.comments)
                .map(|c| (Some(c.created_at), c.author.as_str())),
        );
        events.extend(
            d.reviews
                .iter()
                .filter(|r| !r.body.trim().is_empty() && r.state != ReviewState::Pending)
                .map(|r| (r.submitted_at, r.author.as_str())),
        );
        s.comment_count = events.len() as u32;
        s.new_comments = events
            .iter()
            .filter(|(_, a)| !is_me(a))
            .filter(|(at, _)| match (pr.last_seen, at) {
                (Some(seen), Some(at)) => *at > seen,
                (Some(_), None) => false,
                (None, _) => true,
            })
            .count() as u32;
    }

    let conflicts = orochi_core::pr::pr_has_conflicts(s.mergeable, s.mergeable_state.as_deref());
    let approved = pr.review_state == ReviewDecision::Approved;
    let mut r = Vec::new();
    if pr.review_state == ReviewDecision::ChangesRequested {
        r.push(PrReason::ChangesRequested);
    }
    if pr.ci_state == CiState::Failure {
        r.push(PrReason::CiFailed);
    }
    if pr.review_requested {
        r.push(PrReason::ReviewRequested);
    }
    if s.new_comments > 0 {
        r.push(PrReason::NewComments);
    }
    if conflicts {
        r.push(PrReason::Conflicts);
    }
    let blocked = matches!(
        s.mergeable_state.as_deref(),
        Some("blocked" | "behind" | "draft")
    );
    // Only a forge that has worked out mergeability says "ready": `mergeable` is null while
    // GitHub computes it, and a stale `true` is rechecked by the poller.
    let ready = approved
        && !pr.draft
        && s.mergeable == Some(true)
        && !conflicts
        && !blocked
        && matches!(pr.ci_state, CiState::Success | CiState::None);
    if s.merge_queued && pr.state == PrState::Open {
        r.push(PrReason::MergeQueued);
    } else if ready {
        r.push(PrReason::ReadyToMerge);
    } else if approved {
        r.push(PrReason::Approved);
    }
    if pr.ci_state == CiState::Pending {
        r.push(PrReason::CiPending);
    }
    // Merged and closed PRs have nothing left to do.
    if pr.state == PrState::Open {
        s.reasons = r;
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, Utc};
    use orochi_core::PrRole;
    use orochi_forge::{IssueComment, PrRef, Review, ReviewThread, ThreadComment};

    fn pr() -> PullRequest {
        let now = Utc::now();
        PullRequest {
            forge: "github".into(),
            owner: "o".into(),
            repo: "r".into(),
            number: 1,
            title: "t".into(),
            author: "me".into(),
            my_role: PrRole::Author,
            state: PrState::Open,
            draft: false,
            review_state: ReviewDecision::None,
            ci_state: CiState::None,
            review_requested: false,
            requested_teams: vec![],
            html_url: String::new(),
            head_sha: String::new(),
            head_ref: String::new(),
            base_ref: String::new(),
            last_activity: now,
            attention_since: None,
            last_seen: None,
            snoozed_until: None,
            snooze_until_activity: false,
            watch_until: None,
            watch_reason: None,
        }
    }

    fn comment(id: u64, who: &str, at: Timestamp) -> IssueComment {
        IssueComment {
            id,
            author: who.into(),
            body: "x".into(),
            created_at: at,
        }
    }

    fn detail() -> PrDetail {
        PrDetail {
            pr: PrRef::new("o", "r", 1),
            ..PrDetail::default()
        }
    }

    #[test]
    fn counts_new_comments_by_others_since_last_seen() {
        let now = Utc::now();
        let mut p = pr();
        p.last_seen = Some(now - Duration::hours(1));
        let mut d = detail();
        d.comments = vec![
            comment(1, "bob", now - Duration::hours(2)),
            comment(2, "bob", now - Duration::minutes(5)),
            comment(3, "ME", now - Duration::minutes(4)),
        ];
        d.threads = vec![ReviewThread {
            comments: vec![ThreadComment {
                id: 9,
                author: "carol".into(),
                body: "y".into(),
                created_at: now - Duration::minutes(3),
                review_id: None,
            }],
            ..ReviewThread::default()
        }];
        d.reviews = vec![Review {
            id: 1,
            author: "dave".into(),
            state: ReviewState::Approved,
            body: String::new(),
            submitted_at: Some(now - Duration::minutes(2)),
            commit_id: None,
        }];
        let s = compute_signals(&p, Some(&d), Some("me"));
        assert_eq!(s.comment_count, 4);
        // bob (5m) and carol; the empty approval and my own comment are excluded.
        assert_eq!(s.new_comments, 2);
        assert_eq!(s.approvals, vec!["dave"]);
        assert_eq!(s.open_threads, 1);
        assert!(s.reasons.contains(&PrReason::NewComments));
        // Never seen: everything by others counts.
        p.last_seen = None;
        assert_eq!(compute_signals(&p, Some(&d), Some("me")).new_comments, 3);
    }

    #[test]
    fn reasons_prioritise_and_detect_ready_to_merge() {
        let mut p = pr();
        p.review_state = ReviewDecision::Approved;
        p.ci_state = CiState::Success;
        let mut d = detail();
        d.mergeable = Some(true);
        d.mergeable_state = Some("clean".into());
        assert_eq!(
            compute_signals(&p, Some(&d), None).reasons,
            vec![PrReason::ReadyToMerge]
        );
        // Queued: no longer "ready to merge", it is already on its way.
        d.merge_queued = true;
        assert_eq!(
            compute_signals(&p, Some(&d), None).reasons,
            vec![PrReason::MergeQueued]
        );
        d.merge_queued = false;
        // Mergeability not computed yet: approved, not ready.
        d.mergeable = None;
        d.mergeable_state = Some("unknown".into());
        assert_eq!(
            compute_signals(&p, Some(&d), None).reasons,
            vec![PrReason::Approved]
        );
        d.mergeable = Some(false);
        d.mergeable_state = Some("dirty".into());
        assert_eq!(
            compute_signals(&p, Some(&d), None).reasons,
            vec![PrReason::Conflicts, PrReason::Approved]
        );
        p.review_state = ReviewDecision::ChangesRequested;
        p.ci_state = CiState::Failure;
        p.review_requested = true;
        assert_eq!(
            compute_signals(&p, Some(&d), None).reasons,
            vec![
                PrReason::ChangesRequested,
                PrReason::CiFailed,
                PrReason::ReviewRequested,
                PrReason::Conflicts
            ]
        );
        // Merged PRs have no reasons.
        let mut merged = p.clone();
        merged.state = PrState::Merged;
        assert!(compute_signals(&merged, Some(&d), None).reasons.is_empty());
        // No detail at all still yields the reasons derivable from the summary.
        assert_eq!(
            compute_signals(&p, None, None).reasons,
            vec![
                PrReason::ChangesRequested,
                PrReason::CiFailed,
                PrReason::ReviewRequested
            ]
        );
    }

    #[test]
    fn dismissed_reviews_do_not_count() {
        let mut d = detail();
        let rv = |id, who: &str, state| Review {
            id,
            author: who.into(),
            state,
            body: String::new(),
            submitted_at: None,
            commit_id: None,
        };
        d.reviews = vec![
            rv(1, "bob", ReviewState::ChangesRequested),
            rv(2, "bob", ReviewState::Dismissed),
            rv(3, "amy", ReviewState::Approved),
            rv(4, "cat", ReviewState::ChangesRequested),
        ];
        let s = compute_signals(&pr(), Some(&d), None);
        assert_eq!(s.approvals, vec!["amy"]);
        assert_eq!(s.changes_requested_by, vec!["cat"]);
    }
}
