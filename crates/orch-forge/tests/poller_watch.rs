use chrono::Utc;
use orch_forge::fake::{sample_pr, FakeForge};
use orch_forge::{PollState, Poller, PrRef};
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
