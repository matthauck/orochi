//! `stop_task` against a fake `claude` script: the task id from `task_started` is kept, the
//! control request is written to stdin, and an old CLI's unsupported-subtype error is remembered.

use futures::StreamExt;
use orochi_core::SubWorkEvent;
use orochi_harness::claude::{ClaudeAdapter, ClaudeConfig, StreamParser};
use orochi_harness::{Harness, HarnessError, HarnessEvent, SessionSpec};
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

const TASK_STARTED: &str = r#"{"type":"system","subtype":"task_started","task_id":"bx1f2","tool_use_id":"toolu_bg","description":"sleep","task_type":"local_bash","is_backgrounded":true}"#;
const OLD_CLI_ERROR: &str = r#"{"type":"control_response","response":{"subtype":"error","request_id":"orochi_stop_1","error":"Unsupported control request subtype: stop_task"}}"#;

#[test]
fn task_started_keeps_claudes_task_id() {
    let mut p = StreamParser::new(false);
    let evs = p.parse_line(TASK_STARTED);
    assert!(matches!(
        &evs[0],
        HarnessEvent::SubWork(SubWorkEvent::Started { id, backgrounded: true, .. }) if id == "toolu_bg"
    ));
    assert!(matches!(
        &evs[1],
        HarnessEvent::SubWork(SubWorkEvent::TaskRef { id, task_ref }) if id == "toolu_bg" && task_ref == "bx1f2"
    ));
}

/// Run a fake claude that logs each stdin line to `log` and, when `reply` is set, answers it.
async fn session(
    dir: &std::path::Path,
    reply: Option<&str>,
) -> Box<dyn orochi_harness::HarnessSession> {
    let log = dir.join("stdin.log");
    let bin = dir.join("fake-claude");
    let answer = reply
        .map(|r| format!("echo '{r}'"))
        .unwrap_or_else(|| ":".into());
    std::fs::write(
        &bin,
        format!(
            "#!/bin/sh\necho '{TASK_STARTED}'\nwhile read l; do echo \"$l\" >> '{}'; {answer}; done\n",
            log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut cfg = ClaudeConfig::new("orochi", "http://127.0.0.1:1", dir.join("token"));
    cfg.binary = bin;
    cfg.runtime_dir = dir.join("run");
    cfg.claude_config_dir = Some(dir.join("claude-config"));
    let cwd = dir.join("work");
    std::fs::create_dir_all(&cwd).unwrap();
    ClaudeAdapter::new(cfg)
        .start(SessionSpec::new(&cwd, "sess1".into(), "task1".into()))
        .await
        .unwrap()
}

#[tokio::test]
async fn stop_task_writes_the_control_request() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path(), None).await;
    let mut events = s.events();
    // The task id arrives with the stream.
    let mut got = false;
    while let Some(ev) = events.next().await {
        if matches!(ev, HarnessEvent::SubWork(SubWorkEvent::TaskRef { .. })) {
            got = true;
            break;
        }
    }
    assert!(got);
    s.stop_task("bx1f2").await.unwrap();
    s.shutdown().await.unwrap();
    let log = std::fs::read_to_string(dir.path().join("stdin.log")).unwrap();
    let v: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    assert_eq!(v["type"], "control_request");
    assert_eq!(v["request"]["subtype"], "stop_task");
    assert_eq!(v["request"]["task_id"], "bx1f2");
    assert!(v["request_id"]
        .as_str()
        .unwrap()
        .starts_with("orochi_stop_"));
}

#[tokio::test]
async fn an_old_cli_rejecting_stop_task_is_remembered() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = session(dir.path(), Some(OLD_CLI_ERROR)).await;
    let mut events = s.events();
    // Keep draining so the parser sees the error response.
    tokio::spawn(async move { while events.next().await.is_some() {} });
    s.stop_task("bx1f2").await.unwrap();
    let mut unsupported = false;
    for _ in 0..100 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if matches!(
            s.stop_task("bx1f2").await,
            Err(HarnessError::Unsupported(_))
        ) {
            unsupported = true;
            break;
        }
    }
    assert!(unsupported, "later stop_task calls fail as unsupported");
    s.shutdown().await.unwrap();
}
