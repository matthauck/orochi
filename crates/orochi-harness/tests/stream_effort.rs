//! The stream-json adapter reports claude's effort from the session transcript on disk.

use futures::StreamExt;
use orochi_harness::claude::{ClaudeAdapter, ClaudeConfig};
use orochi_harness::tmux::transcript::transcript_path;
use orochi_harness::{Harness, HarnessEvent, SessionSpec};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const SESSION: &str = "19984c24-598f-429d-ab24-90cf089fcd37";

fn fixture(name: &str) -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name),
    )
    .unwrap()
}

/// Run a fake `claude` that replays `simple.jsonl`; `transcript` (if any) is written under the
/// injected config dir. Returns the effort levels reported.
async fn efforts(transcript: Option<&str>) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let config_dir = dir.path().join("claude-config");
    let cwd = dir.path().join("work");
    std::fs::create_dir_all(&cwd).unwrap();
    if let Some(t) = transcript {
        let p = transcript_path(&config_dir, &cwd, SESSION);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, t).unwrap();
    }
    let replay = dir.path().join("replay.jsonl");
    std::fs::write(&replay, fixture("simple.jsonl")).unwrap();
    let bin = dir.path().join("fake-claude");
    std::fs::write(&bin, format!("#!/bin/sh\ncat '{}'\n", replay.display())).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut cfg = ClaudeConfig::new("orochi", "http://127.0.0.1:1", dir.path().join("token"));
    cfg.binary = bin;
    cfg.runtime_dir = dir.path().join("run");
    cfg.claude_config_dir = Some(config_dir);
    let spec = SessionSpec::new(&cwd, "sess1".into(), "task1".into());
    let mut s = ClaudeAdapter::new(cfg).start(spec).await.unwrap();
    let evs: Vec<HarnessEvent> = s.events().collect().await;
    s.shutdown().await.unwrap();
    evs.into_iter()
        .filter_map(|e| match e {
            HarnessEvent::Effort { level } => Some(level),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn effort_comes_from_the_session_transcript() {
    let t = fixture("tmux_plain_turn.jsonl");
    assert_eq!(efforts(Some(&t)).await, ["medium"]);
}

#[tokio::test]
async fn the_latest_assistant_entry_wins() {
    // A resumed session's transcript holds the earlier run first: take the newest effort.
    let first = fixture("tmux_plain_turn.jsonl");
    let later = first
        .lines()
        .filter(|l| l.contains("\"type\": \"assistant\"") && l.contains("\"effort\": \"medium\""))
        .map(|l| l.replace("\"effort\": \"medium\"", "\"effort\": \"high\""))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!later.is_empty());
    let t = format!("{first}\n{later}\n");
    assert_eq!(efforts(Some(&t)).await, ["high"]);
}

#[tokio::test]
async fn missing_transcript_reports_nothing() {
    assert!(efforts(None).await.is_empty());
}
