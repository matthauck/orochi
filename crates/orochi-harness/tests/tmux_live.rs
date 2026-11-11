//! Live test: real interactive `claude` (haiku) in a real tmux server (dedicated socket).
//! Spends a few haiku tokens. Run with:
//! `cargo test -p orochi-harness --test tmux_live -- --ignored --nocapture`

use futures::StreamExt;
use orochi_harness::claude::ClaudeConfig;
use orochi_harness::tmux::{session_alive, TmuxClaudeAdapter, TmuxClaudeConfig};
use orochi_harness::{Harness, HarnessEvent, SessionSpec, UserMessage};
use std::time::Duration;

async fn next_turn(
    events: &mut (impl futures::Stream<Item = HarnessEvent> + Unpin),
) -> (String, String) {
    let mut text = String::new();
    let fut = async {
        while let Some(ev) = events.next().await {
            match ev {
                HarnessEvent::AssistantText { delta } => text.push_str(&delta),
                HarnessEvent::TurnEnd { stop_reason, .. } => return stop_reason,
                HarnessEvent::Error { message } => panic!("{message}"),
                HarnessEvent::Exited { .. } => panic!("exited early"),
                _ => {}
            }
        }
        panic!("event stream ended")
    };
    let stop = tokio::time::timeout(Duration::from_secs(120), fut)
        .await
        .expect("turn timed out");
    (stop, text)
}

#[tokio::test]
#[ignore = "runs the real claude CLI inside tmux"]
async fn live_haiku_in_tmux() {
    let dir = tempfile::tempdir().unwrap();
    let socket = format!("orochi-live-{}", std::process::id());
    let mut cfg = ClaudeConfig::new(
        "/nonexistent/orochi",
        "http://127.0.0.1:1",
        dir.path().join("token"),
    );
    cfg.runtime_dir = dir.path().join("run");
    let mut tcfg = TmuxClaudeConfig::new(cfg);
    tcfg.socket = Some(socket.clone());
    let adapter = TmuxClaudeAdapter::new(tcfg);
    println!("{}", adapter.check_tmux().await.unwrap());

    let work = dir.path().join("slot");
    std::fs::create_dir_all(&work).unwrap();
    let mut spec = SessionSpec::new(&work, "livetmux1".into(), "task1".into());
    spec.model = Some("haiku".into());
    spec.initial_prompt = Some("Reply with exactly the word: pong".into());
    let mut s = adapter.start(spec).await.unwrap();
    let harness_id = s.harness_id().unwrap().to_string();
    let mut events = s.events();
    assert!(matches!(
        events.next().await,
        Some(HarnessEvent::Init { harness_id: id, .. }) if id == harness_id
    ));
    assert!(session_alive(std::path::Path::new("tmux"), Some(&socket), "livetmux1").await);

    let (stop, text) = next_turn(&mut events).await;
    assert_eq!(stop, "end_turn");
    assert!(text.to_lowercase().contains("pong"), "{text}");

    // multi-line message goes through paste-buffer
    s.send(UserMessage::text(
        "The code word is kiwi.\nReply with exactly: noted",
    ))
    .await
    .unwrap();
    let (stop, text) = next_turn(&mut events).await;
    assert_eq!(stop, "end_turn");
    assert!(text.to_lowercase().contains("noted"), "{text}");

    s.shutdown().await.unwrap();
    let mut saw_exit = false;
    while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(10), events.next()).await {
        if matches!(ev, HarnessEvent::Exited { .. }) {
            saw_exit = true;
            break;
        }
    }
    assert!(saw_exit);
    assert!(!session_alive(std::path::Path::new("tmux"), Some(&socket), "livetmux1").await);

    // leave nothing behind: the dedicated tmux server and claude's project dir for the temp cwd
    let _ = std::process::Command::new("tmux")
        .args(["-L", &socket, "kill-server"])
        .status();
    let home = std::env::var("HOME").unwrap();
    let slug = orochi_harness::tmux::transcript::project_slug(&work);
    let _ = std::fs::remove_dir_all(format!("{home}/.claude/projects/{slug}"));
}
