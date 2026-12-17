use orochi_forge::*;

fn t(s: &str) -> orochi_core::Timestamp {
    s.parse().unwrap()
}

fn base() -> PrDetail {
    PrDetail {
        pr: PrRef::new("acme", "widgets", 42),
        title: "x".into(),
        author: "octocat".into(),
        head_sha: "sha1".into(),
        updated_at: t("2026-11-03T12:00:00Z"),
        ..PrDetail::default()
    }
}

fn review(id: u64, author: &str, state: ReviewState) -> Review {
    Review {
        id,
        author: author.into(),
        state,
        ..Review::default()
    }
}

#[test]
fn first_sight_only_emits_review_requested() {
    let mut d = base();
    assert!(diff_to_events(None, &d, "me").is_empty());
    d.requested_reviewers = vec!["Me".into()];
    d.reviews.push(review(1, "x", ReviewState::Approved));
    assert_eq!(
        diff_to_events(None, &d, "me"),
        vec![ForgeEvent::ReviewRequested { pr: d.pr.clone() }]
    );
}

#[test]
fn review_requested_transition() {
    let prev = base();
    let mut next = base();
    next.requested_reviewers = vec!["me".into()];
    let ev = diff_to_events(Some(&prev), &next, "me");
    assert_eq!(
        ev,
        vec![ForgeEvent::ReviewRequested {
            pr: next.pr.clone()
        }]
    );
    // Already requested -> no repeat.
    assert!(diff_to_events(Some(&next), &next, "me").is_empty());
}

#[test]
fn changes_requested_review_and_its_inline_comments() {
    let prev = base();
    let mut next = base();
    next.reviews
        .push(review(5, "rev", ReviewState::ChangesRequested));
    next.threads.push(ReviewThread {
        id: "t".into(),
        path: "a.rs".into(),
        comments: vec![ThreadComment {
            id: 70,
            author: "rev".into(),
            review_id: Some(5),
            ..ThreadComment::default()
        }],
        ..ReviewThread::default()
    });
    let ev = diff_to_events(Some(&prev), &next, "octocat");
    assert_eq!(
        ev,
        vec![ForgeEvent::ReviewSubmitted {
            pr: next.pr.clone(),
            state: ReviewState::ChangesRequested,
            author: "rev".into(),
            review_id: 5
        }]
    );
}

#[test]
fn comments_by_others_fire_own_do_not() {
    let prev = base();
    let mut next = base();
    next.comments.push(IssueComment {
        id: 1,
        author: "other".into(),
        ..IssueComment::default()
    });
    next.comments.push(IssueComment {
        id: 2,
        author: "ME".into(),
        ..IssueComment::default()
    });
    next.reviews.push(review(9, "me", ReviewState::Approved));
    let ev = diff_to_events(Some(&prev), &next, "me");
    assert_eq!(ev.len(), 1);
    assert!(
        matches!(&ev[0], ForgeEvent::CommentAdded { author, inline: false, .. } if author == "other")
    );
}

#[test]
fn ci_failure_after_push() {
    let mut prev = base();
    prev.checks = ChecksSummary {
        total: 2,
        pending: 2,
        conclusion: ChecksConclusion::Pending,
        ..Default::default()
    };
    let mut next = prev.clone();
    next.checks = ChecksSummary {
        total: 2,
        passed: 1,
        failed: 1,
        conclusion: ChecksConclusion::Failure,
        ..Default::default()
    };
    let ev = diff_to_events(Some(&prev), &next, "me");
    assert_eq!(
        ev,
        vec![ForgeEvent::ChecksCompleted {
            pr: next.pr.clone(),
            conclusion: ChecksConclusion::Failure,
            head_sha: "sha1".into()
        }]
    );
    // Unchanged terminal state does not re-fire.
    assert!(diff_to_events(Some(&next), &next, "me").is_empty());
    // New push with checks that already finished (same conclusion) still fires for the new sha.
    let mut pushed = next.clone();
    pushed.head_sha = "sha2".into();
    let ev = diff_to_events(Some(&next), &pushed, "me");
    assert!(matches!(ev[0], ForgeEvent::PushedToPr { .. }));
    assert!(matches!(ev[1], ForgeEvent::ChecksCompleted { .. }));
}

#[test]
fn merged_and_closed() {
    let prev = base();
    let mut merged = base();
    merged.state = PrState::Merged;
    assert_eq!(
        diff_to_events(Some(&prev), &merged, "me"),
        vec![ForgeEvent::PrMerged {
            pr: prev.pr.clone()
        }]
    );
    let mut closed = base();
    closed.state = PrState::Closed;
    assert_eq!(
        diff_to_events(Some(&prev), &closed, "me"),
        vec![ForgeEvent::PrClosed {
            pr: prev.pr.clone()
        }]
    );
    // Closed then merged afterwards (rare) still reports the merge.
    assert_eq!(
        diff_to_events(Some(&closed), &merged, "me"),
        vec![ForgeEvent::PrMerged {
            pr: prev.pr.clone()
        }]
    );
    assert!(diff_to_events(Some(&merged), &merged, "me").is_empty());
}

#[test]
fn roles() {
    let mut d = base();
    assert_eq!(my_role(&d, "octocat"), MyRole::Author);
    assert_eq!(my_role(&d, "me"), MyRole::Watching);
    d.body = "cc @me please".into();
    assert_eq!(my_role(&d, "me"), MyRole::Mentioned);
    d.body = "cc @mention-bot".into();
    assert_eq!(my_role(&d, "me"), MyRole::Watching);
    d.comments.push(IssueComment {
        id: 1,
        author: "z".into(),
        body: "ping @Me".into(),
        ..IssueComment::default()
    });
    assert_eq!(my_role(&d, "me"), MyRole::Mentioned);
    d.reviews.push(review(1, "me", ReviewState::Commented));
    assert_eq!(my_role(&d, "me"), MyRole::Reviewer);
}

#[test]
fn event_names_match_rule_vocabulary() {
    let pr = base().pr;
    assert_eq!(ForgeEvent::PrMerged { pr: pr.clone() }.name(), "PrMerged");
    let j = serde_json::to_value(ForgeEvent::PrClosed { pr }).unwrap();
    assert_eq!(j["type"], "pr_closed");
}

#[test]
fn merge_conflict_fires_when_an_open_pr_starts_conflicting() {
    let mut prev = base();
    prev.mergeable = Some(true);
    let mut next = base();
    next.mergeable = Some(false);
    next.mergeable_state = Some("dirty".into());
    assert_eq!(
        diff_to_events(Some(&prev), &next, "me"),
        vec![ForgeEvent::MergeConflict {
            pr: next.pr.clone(),
            head_sha: "sha1".into(),
        }]
    );
    // Still conflicting, or GitHub still computing: no repeat.
    assert!(diff_to_events(Some(&next), &next, "me").is_empty());
    let mut unknown = base();
    unknown.mergeable = None;
    assert!(diff_to_events(Some(&next), &unknown, "me").is_empty());
    // First sight never fires it; neither does a closed PR.
    assert!(diff_to_events(None, &next, "me").is_empty());
    let mut closed = next.clone();
    closed.state = PrState::Closed;
    assert_eq!(
        diff_to_events(Some(&prev), &closed, "me"),
        vec![ForgeEvent::PrClosed {
            pr: next.pr.clone()
        }]
    );
    assert_eq!(
        serde_json::to_value(&diff_to_events(Some(&prev), &next, "me")[0]).unwrap()["type"],
        "merge_conflict"
    );
}
