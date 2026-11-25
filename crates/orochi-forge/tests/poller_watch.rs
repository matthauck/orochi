use chrono::Utc;
use orochi_forge::fake::{sample_pr, FakeForge};
use orochi_forge::{PollState, Poller, PrRef};
use std::sync::Arc;

#[tokio::test]
async fn watched_authors_are_searched() {
    let forge = FakeForge::new("me");
    forge.set_pr(sample_pr(PrRef::new("o", "r", 1), "alice", Utc::now()));
    forge.set_pr(sample_pr(PrRef::new("o", "r", 2), "bob", Utc::now()));
    let mut poller = Poller::new(Arc::new(forge), "me", PollState::default());
    // Not involved with either: nothing is discovered.
    let r = poller.poll().await.unwrap();
    assert!(r.updated.is_empty());
    // Watching alice discovers her PR only.
    poller.watched_authors = vec!["Alice".into()];
    let r = poller.poll().await.unwrap();
    assert_eq!(r.updated.len(), 1);
    assert_eq!(r.updated[0].pr.number, 1);
}

#[tokio::test]
async fn poll_pr_refetches_one_pr_and_skips_unchanged() {
    let forge = FakeForge::new("me");
    let pr = PrRef::new("o", "r", 1);
    forge.set_pr(sample_pr(pr.clone(), "me", Utc::now()));
    let mut poller = Poller::new(Arc::new(forge.clone()), "me", PollState::default());
    // Unknown PR: baseline, no events.
    let r = poller.poll_pr(&pr).await.unwrap();
    assert_eq!(r.updated.len(), 1);
    assert!(r.events.is_empty());
    // Nothing changed: nothing to apply.
    assert!(poller.poll_pr(&pr).await.unwrap().updated.is_empty());
    // A change yields a normalized event through the same diff path.
    forge.update_pr(&pr, |d| {
        d.head_sha = "newsha".into();
        d.updated_at = Utc::now() + chrono::Duration::minutes(1);
    });
    let r = poller.poll_pr(&pr).await.unwrap();
    assert_eq!(r.updated.len(), 1);
    assert!(!r.events.is_empty(), "{:?}", r.events);
}

#[tokio::test]
async fn only_direct_involvement_is_listed_and_dropouts_are_dropped() {
    let forge = FakeForge::new("me");
    let now = Utc::now();
    let team = PrRef::new("o", "r", 4);
    forge.set_pr(sample_pr(PrRef::new("o", "r", 1), "me", now));
    let mut d = sample_pr(PrRef::new("o", "r", 2), "bob", now);
    d.assignees = vec!["me".into()];
    forge.set_pr(d);
    let mut d = sample_pr(PrRef::new("o", "r", 3), "bob", now);
    d.requested_reviewers = vec!["me".into()];
    forge.set_pr(d);
    let mut d = sample_pr(team.clone(), "bob", now);
    d.requested_teams = vec!["owners".into()];
    forge.set_pr(d);
    let mut d = sample_pr(PrRef::new("o", "r", 5), "bob", now);
    d.body = "cc @me".into();
    forge.set_pr(d);

    let mut poller = Poller::new(Arc::new(forge.clone()), "me", PollState::default());
    let r = poller.poll().await.unwrap();
    let mut got: Vec<u64> = r.updated.iter().map(|d| d.pr.number).collect();
    got.sort();
    // Mentioned-only (5) is not listed; team requests (4) are.
    assert_eq!(got, vec![1, 2, 3, 4]);

    // Once the team request is gone, the still-open PR is dropped from state.
    forge.update_pr(&team, |d| d.requested_teams.clear());
    let r = poller.poll().await.unwrap();
    assert_eq!(r.dropped, vec![team.clone()]);
    assert!(!poller.state.seen.contains_key(&team));
}

#[tokio::test]
async fn a_deleted_pr_or_repo_is_forgotten_not_retried() {
    let forge = FakeForge::new("me");
    let pr = PrRef::new("o", "gone-repo", 1);
    forge.set_pr(sample_pr(pr.clone(), "me", Utc::now()));
    let mut poller = Poller::new(Arc::new(forge.clone()), "me", PollState::default());
    assert_eq!(poller.poll().await.unwrap().updated.len(), 1);

    // The repo is deleted: no search finds it and its fetch is a 404.
    forge.remove_pr(&pr);
    let r = poller.poll().await.unwrap();
    assert_eq!(r.gone, vec![pr.clone()]);
    assert!(r.errors.is_empty(), "{:?}", r.errors);
    assert!(!poller.state.seen.contains_key(&pr));
    // Not fetched again.
    let r = poller.poll().await.unwrap();
    assert!(r.gone.is_empty() && r.errors.is_empty());
}

#[test]
fn not_found_errors_are_recognised() {
    use orochi_forge::ForgeError;
    let st = |status| ForgeError::Status {
        status,
        url: "u".into(),
        body: String::new(),
    };
    assert!(st(404).is_not_found());
    assert!(st(410).is_not_found());
    assert!(!st(500).is_not_found());
    assert!(ForgeError::Graphql(
        r#"[{"type":"NOT_FOUND","message":"Could not resolve to a Repository with the name 'o/r'."}]"#.into()
    )
    .is_not_found());
    assert!(!ForgeError::Graphql("boom".into()).is_not_found());
}

/// A failed job re-run green (or a check finishing) does not bump the PR's `updated_at`: the
/// poller must still pick up the new checks of open PRs whose CI was pending or red.
#[tokio::test]
async fn unsettled_ci_is_rechecked_without_an_updated_at_bump() {
    use orochi_forge::{ChecksConclusion, ForgeEvent};
    let forge = FakeForge::new("me");
    let pr = PrRef::new("o", "r", 1);
    let mut d = sample_pr(pr.clone(), "me", Utc::now());
    d.checks.total = 1;
    d.checks.failed = 1;
    d.checks.conclusion = ChecksConclusion::Failure;
    forge.set_pr(d);
    let mut poller = Poller::new(Arc::new(forge.clone()), "me", PollState::default());
    assert_eq!(poller.poll().await.unwrap().updated.len(), 1);
    // Unchanged: nothing applied.
    assert!(poller.poll().await.unwrap().updated.is_empty());
    forge.update_pr(&pr, |d| {
        d.checks.failed = 0;
        d.checks.passed = 1;
        d.checks.conclusion = ChecksConclusion::Success;
    });
    let r = poller.poll().await.unwrap();
    assert_eq!(r.updated.len(), 1);
    assert_eq!(r.updated[0].checks.conclusion, ChecksConclusion::Success);
    assert!(
        r.events.iter().any(|e| matches!(
            e,
            ForgeEvent::ChecksCompleted {
                conclusion: ChecksConclusion::Success,
                ..
            }
        )),
        "{:?}",
        r.events
    );
    // Green is settled: no more checks requests for it.
    let before = orochi_forge::Forge::api_calls(&forge).requests;
    assert!(poller.poll().await.unwrap().updated.is_empty());
    let searches_and_notifications = orochi_forge::Forge::api_calls(&forge).requests - before;
    forge.update_pr(&pr, |d| d.checks.conclusion = ChecksConclusion::Failure);
    assert!(poller.poll().await.unwrap().updated.is_empty());
    assert_eq!(
        orochi_forge::Forge::api_calls(&forge).requests - before,
        2 * searches_and_notifications
    );
}

/// A conflict from the base branch moving (or GitHub finishing its mergeability computation)
/// does not bump the PR's `updated_at`: my open PRs are refetched every `mergeable_recheck`.
#[tokio::test]
async fn my_open_prs_recheck_mergeability_without_an_updated_at_bump() {
    let forge = FakeForge::new("me");
    let pr = PrRef::new("o", "r", 1);
    let mut d = sample_pr(pr.clone(), "me", Utc::now());
    d.mergeable = Some(true);
    d.mergeable_state = Some("clean".into());
    forge.set_pr(d);
    let mut poller = Poller::new(Arc::new(forge.clone()), "me", PollState::default());
    assert_eq!(poller.poll().await.unwrap().updated.len(), 1);
    forge.update_pr(&pr, |d| {
        d.mergeable = Some(false);
        d.mergeable_state = Some("dirty".into());
    });
    // Fetched just now: not due yet.
    assert!(poller.poll().await.unwrap().updated.is_empty());
    poller.mergeable_recheck = chrono::Duration::zero();
    let r = poller.poll().await.unwrap();
    assert_eq!(r.updated.len(), 1);
    assert_eq!(r.updated[0].mergeable, Some(false));
    assert_eq!(
        poller.state.seen[&pr].mergeable_state.as_deref(),
        Some("dirty")
    );
}

#[tokio::test]
async fn watched_prs_stay_and_are_refetched_only_when_they_move() {
    let forge = FakeForge::new("me");
    let pr = PrRef::new("o", "r", 7);
    forge.set_pr(sample_pr(pr.clone(), "bob", Utc::now())); // no search matches it
    let mut poller = Poller::new(Arc::new(forge.clone()), "me", PollState::default());
    poller.watched.insert(pr.clone());
    // First sight: fetched, kept.
    let r = poller.poll().await.unwrap();
    assert_eq!(r.updated.len(), 1);
    assert!(r.dropped.is_empty());
    // Unchanged: only the cheap check, no refetch, still not dropped.
    let r = poller.poll().await.unwrap();
    assert!(r.updated.is_empty() && r.dropped.is_empty(), "{r:?}");
    // It moves: refetched.
    forge.update_pr(&pr, |d| {
        d.title = "new".into();
        d.updated_at = Utc::now() + chrono::Duration::minutes(1);
    });
    let r = poller.poll().await.unwrap();
    assert_eq!(r.updated.len(), 1);
    assert_eq!(r.updated[0].title, "new");
    // Unwatched: the next cycle drops it.
    poller.watched.clear();
    let r = poller.poll().await.unwrap();
    assert_eq!(r.dropped, vec![pr.clone()]);
}

#[tokio::test]
async fn a_merged_pr_is_never_refetched() {
    use orochi_forge::{Forge, PrState};
    let forge = FakeForge::new("me");
    let pr = PrRef::new("o", "r", 8);
    forge.set_pr(sample_pr(pr.clone(), "me", Utc::now()));
    let mut poller = Poller::new(Arc::new(forge.clone()), "me", PollState::default());
    poller.poll().await.unwrap();
    forge.update_pr(&pr, |d| d.state = PrState::Merged);
    let r = poller.poll().await.unwrap();
    assert_eq!(r.updated[0].state, PrState::Merged);
    // Later activity on it (a comment, a webhook) does not bring the poller back.
    forge.update_pr(&pr, |d| {
        d.title = "after".into();
        d.updated_at = Utc::now() + chrono::Duration::minutes(1);
    });
    let before = forge.api_calls().requests;
    assert!(poller.poll_pr(&pr).await.unwrap().updated.is_empty());
    let r = poller.poll().await.unwrap();
    assert!(r.updated.is_empty(), "{r:?}");
    // The cycle's searches and notifications ran, but no detail fetch for the merged PR.
    let cycle = orochi_forge::PrQuery::ALL.len() as u64 + 1;
    assert_eq!(forge.api_calls().requests - before, cycle);
}
