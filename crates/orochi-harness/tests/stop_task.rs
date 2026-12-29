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
    let mut cfg = ClaudeConfig::new("orochi", "http://127.0.0.1:1");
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

/// The appended system prompt goes to claude as a private file (`--append-system-prompt-file`),
/// not as argv text, and the file is removed once claude exits.
#[tokio::test]
async fn system_prompt_is_passed_as_a_private_file() {
    use orochi_harness::claude::write_system_prompt;
    let dir = tempfile::tempdir().unwrap();
    let seen = dir.path().join("seen.txt");
    let bin = dir.path().join("fake-claude");
    // Copy the file named after --append-system-prompt-file, record argv, then exit.
    std::fs::write(
        &bin,
        format!(
            "#!/bin/sh\nprev=\nfor a in \"$@\"; do\n  if [ \"$prev\" = --append-system-prompt-file ]; then cat \"$a\" > '{seen}'; fi\n  prev=\"$a\"\ndone\necho \"$@\" > '{args}'\n",
            seen = seen.display(),
            args = dir.path().join("args.txt").display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut cfg = ClaudeConfig::new("orochi", "http://127.0.0.1:1");
    cfg.binary = bin;
    cfg.runtime_dir = dir.path().join("run");
    cfg.claude_config_dir = Some(dir.path().join("claude-config"));
    let cwd = dir.path().join("work");
    std::fs::create_dir_all(&cwd).unwrap();
    let mut spec = SessionSpec::new(&cwd, "sess1".into(), "task1".into());
    spec.append_system_prompt = Some("a long system prompt\nwith lines".into());

    // The file is private.
    let path = write_system_prompt(&cfg, &spec).await.unwrap().unwrap();
    assert_eq!(path, cfg.system_prompt_path("sess1"));
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    let mut s = ClaudeAdapter::new(cfg).start(spec).await.unwrap();
    let mut events = s.events();
    while let Some(ev) = events.next().await {
        if matches!(ev, HarnessEvent::Exited { .. }) {
            break;
        }
    }
    assert_eq!(
        std::fs::read_to_string(&seen).unwrap(),
        "a long system prompt\nwith lines"
    );
    let args = std::fs::read_to_string(dir.path().join("args.txt")).unwrap();
    assert!(!args.contains("a long system prompt"));
    assert!(!path.exists(), "removed after claude exited");
}

/// launchd can kill a daemon 5 seconds after asking it to stop, which would leave an agent that
/// is still busy running without it.
#[tokio::test]
async fn shutdown_of_a_busy_agent_ends_before_launchd_kills_the_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("busy-claude");
    std::fs::write(
        &bin,
        format!("#!/bin/sh\ntrap '' TERM\necho '{TASK_STARTED}'\nwhile :; do sleep 0.1; done\n"),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut cfg = ClaudeConfig::new("orochi", "http://127.0.0.1:1");
    cfg.binary = bin;
    cfg.runtime_dir = dir.path().join("run");
    cfg.claude_config_dir = Some(dir.path().join("claude-config"));
    let mut s = ClaudeAdapter::new(cfg)
        .start(SessionSpec::new(dir.path(), "sess1".into(), "task1".into()))
        .await
        .unwrap();
    // Its trap is set once it has written something.
    assert!(s.events().next().await.is_some());
    let pid = s.pid().unwrap().to_string();
    let began = std::time::Instant::now();
    s.shutdown().await.unwrap();
    assert!(began.elapsed() < std::time::Duration::from_millis(4500));
    let alive = std::process::Command::new("kill")
        .args(["-0", &pid])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(!alive.success());
}
