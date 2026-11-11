//! Live test against the real `claude` binary (spends a few haiku tokens).
//! Run with: cargo test -p orochi-harness --test live -- --ignored --nocapture

use futures::StreamExt;
use orochi_harness::claude::{ClaudeAdapter, ClaudeConfig};
use orochi_harness::{Harness, HarnessEvent, SessionSpec, UserMessage};

#[tokio::test]
#[ignore = "runs the real claude CLI"]
async fn live_haiku_roundtrip_and_resume() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = ClaudeConfig::new(
        "/nonexistent/orochi",
        "http://127.0.0.1:1",
        dir.path().join("token"),
    );
    cfg.runtime_dir = dir.path().join("run");
    let adapter = ClaudeAdapter::new(cfg);
    adapter.check_version().await.unwrap();

    let mut spec = SessionSpec::new(dir.path(), "live1".into(), "task1".into());
    spec.model = Some("haiku".into());
    spec.initial_prompt = Some("Reply with exactly the word: pong".into());
    let mut s = adapter.start(spec.clone()).await.unwrap();
    let mut events = s.events();
    let mut text = String::new();
    let mut harness_id = None;
    while let Some(ev) = events.next().await {
        match ev {
            HarnessEvent::Init { harness_id: id, .. } => harness_id = Some(id),
            HarnessEvent::AssistantText { delta } => text.push_str(&delta),
            HarnessEvent::TurnEnd { stop_reason, usage } => {
                assert_eq!(stop_reason, "end_turn");
                assert!(usage.output_tokens > 0);
                break;
            }
            HarnessEvent::Error { message } => panic!("{message}"),
            _ => {}
        }
    }
    assert!(text.to_lowercase().contains("pong"), "{text}");
    let id = harness_id.expect("init");
    assert_eq!(s.harness_id(), Some(id.as_str()));
    s.shutdown().await.unwrap();
    assert!(matches!(
        events.next().await,
        Some(HarnessEvent::Exited { .. })
    ));

    // resume and ask a follow-up
    let mut s = adapter.resume(spec, &id).await.unwrap();
    let mut events = s.events();
    s.send(UserMessage::text(
        "What single word did I ask you to reply with?",
    ))
    .await
    .unwrap();
    let mut text = String::new();
    while let Some(ev) = events.next().await {
        match ev {
            HarnessEvent::AssistantText { delta } => text.push_str(&delta),
            HarnessEvent::TurnEnd { .. } => break,
            HarnessEvent::Error { message } => panic!("{message}"),
            _ => {}
        }
    }
    assert!(text.to_lowercase().contains("pong"), "{text}");
    s.shutdown().await.unwrap();
}
