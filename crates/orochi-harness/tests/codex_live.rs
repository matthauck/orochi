//! Live test against the real `codex` (needs a logged-in install). Run with
//! `cargo test -p orochi-harness --test codex_live -- --ignored`. Uses a fresh temp dir.

use futures::StreamExt;
use orochi_core::{SessionId, TaskId};
use orochi_harness::codex::{discover_codex_bin, CodexAdapter, CodexConfig};
use orochi_harness::{Harness, HarnessEvent, SessionSpec, UserMessage};
use std::time::Duration;

#[tokio::test]
#[ignore = "needs a logged-in codex"]
async fn one_turn_against_real_codex() {
    let bin = discover_codex_bin().expect("codex not found");
    let dir = tempfile::tempdir().unwrap();
    let mut spec = SessionSpec::new(dir.path(), SessionId::new(), TaskId::new());
    spec.model = std::env::var("CODEX_LIVE_MODEL").ok();
    spec.effort = Some("low".into());
    let adapter = CodexAdapter::new(CodexConfig::new(bin));
    let mut s = adapter.start(spec).await.unwrap();
    let mut events = s.events();
    s.send(UserMessage::text("Reply with the single word ok."))
        .await
        .unwrap();
    let mut saw_init = false;
    let mut text = String::new();
    loop {
        let e = tokio::time::timeout(Duration::from_secs(120), events.next())
            .await
            .unwrap()
            .unwrap();
        match e {
            HarnessEvent::Init { .. } => saw_init = true,
            HarnessEvent::AssistantText { delta } => text.push_str(&delta),
            HarnessEvent::TurnEnd { .. } => break,
            HarnessEvent::Error { message } => panic!("{message}"),
            _ => {}
        }
    }
    assert!(saw_init);
    assert!(text.to_lowercase().contains("ok"), "{text}");
    s.shutdown().await.unwrap();
}
