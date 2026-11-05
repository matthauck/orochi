use orch_harness::claude::ClaudeConfig;
use orch_harness::tmux::{
    plan_send, session_name, AttachTarget, SendPlan, TmuxClaudeAdapter, TmuxClaudeConfig,
};
use orch_harness::SessionSpec;
use std::path::Path;

fn adapter() -> TmuxClaudeAdapter {
    TmuxClaudeAdapter::new(TmuxClaudeConfig::new(ClaudeConfig::new(
        "/usr/local/bin/orch",
        "http://127.0.0.1:7878",
        "/data/token",
    )))
}

#[test]
fn claude_args_for_interactive_mode() {
    let mut spec = SessionSpec::new("/slot", "sess1".into(), "task1".into());
    spec.model = Some("haiku".into());
    spec.append_system_prompt = Some("be brief".into());
    spec.permission_mode = "plan".into();
    spec.effort = Some("max".into());
    let a = adapter();
    let has = |args: &[String], w: &[&str]| args.windows(w.len()).any(|x| x == w);

    let fresh = a.build_args(
        &spec,
        "11111111-2222-4333-8444-555555555555",
        false,
        Path::new("/run/s.mcp.json"),
    );
    assert!(has(
        &fresh,
        &["--session-id", "11111111-2222-4333-8444-555555555555"]
    ));
    assert!(!fresh.contains(&"--resume".to_string()));
    assert!(has(&fresh, &["--permission-mode", "plan"]));
    assert!(has(&fresh, &["--mcp-config", "/run/s.mcp.json"]));
    assert!(has(&fresh, &["--model", "haiku"]));
    assert!(has(&fresh, &["--effort", "max"]));
    assert!(has(&fresh, &["--append-system-prompt", "be brief"]));
    for banned in [
        "-p",
        "--print",
        "--input-format",
        "--output-format",
        "--verbose",
        "--bare",
        "--permission-prompt-tool",
    ] {
        assert!(!fresh.contains(&banned.to_string()), "{banned}");
    }

    let resumed = a.build_args(&spec, "abc", true, Path::new("/run/s.mcp.json"));
    assert!(has(&resumed, &["--resume", "abc"]));
    assert!(!resumed.contains(&"--session-id".to_string()));
}

#[test]
fn hooks_route_permissions_and_snapshots() {
    let spec = SessionSpec::new("/slot", "sess1".into(), "task1".into());
    let h = adapter().hooks_settings(&spec);
    let perm = &h["hooks"]["PermissionRequest"][0]["hooks"][0];
    assert_eq!(
        perm["command"],
        "/usr/local/bin/orch hook-permission --session sess1 --daemon http://127.0.0.1:7878 --token-file /data/token"
    );
    assert!(
        perm["timeout"].as_u64().unwrap() >= 3600,
        "the user may take hours"
    );
    assert_eq!(
        h["hooks"]["Stop"][0]["hooks"][0]["command"],
        "/usr/local/bin/orch snapshot --task task1"
    );
}

#[test]
fn new_session_command() {
    let mut spec = SessionSpec::new("/slot dir", "sess1".into(), "task1".into());
    spec.env = vec![
        ("ORCH_SOCKET".into(), "/d/orch.sock".into()),
        ("PATH".into(), "/bin".into()),
    ];
    let a = adapter();
    let args = a.new_session_args_with(
        &spec,
        "orch-sess1",
        &["--append-system-prompt".into(), "it's fine".into()],
        &[],
    );
    assert_eq!(&args[..4], ["new-session", "-d", "-s", "orch-sess1"]);
    assert!(args.windows(2).any(|w| w == ["-c", "/slot dir"]));
    assert!(args
        .windows(2)
        .any(|w| w == ["-e", "ORCH_SOCKET=/d/orch.sock"]));
    let cmd = args.iter().find(|s| s.starts_with("exec ")).unwrap();
    assert_eq!(cmd, "exec claude --append-system-prompt 'it'\\''s fine'");
    assert!(args.windows(2).any(|w| w == ["remain-on-exit", "failed"]));

    // Inherited Claude-host vars are unset, except ones the session sets explicitly.
    let args = a.new_session_args_with(
        &spec,
        "orch-sess1",
        &[],
        &["CLAUDECODE".into(), "ORCH_SOCKET".into()],
    );
    let cmd = args.iter().find(|s| s.starts_with("exec ")).unwrap();
    assert_eq!(cmd, "exec env -u CLAUDECODE claude");
}

#[test]
fn send_plans() {
    assert_eq!(
        plan_send("hello world"),
        SendPlan::Literal("hello world".into())
    );
    assert_eq!(plan_send("hi\n"), SendPlan::Literal("hi".into()));
    assert_eq!(
        plan_send("-n --flag"),
        SendPlan::Literal("-n --flag".into())
    );
    assert!(matches!(plan_send("a\nb"), SendPlan::Paste(t) if t == "a\nb"));
    assert!(matches!(plan_send("a\r\nb"), SendPlan::Paste(t) if t == "a\nb"));
    assert!(
        matches!(plan_send("ends with;"), SendPlan::Paste(_)),
        "trailing ; is a tmux separator"
    );
    assert!(matches!(plan_send("tab\there"), SendPlan::Paste(_)));
    assert!(matches!(plan_send(&"x".repeat(1000)), SendPlan::Paste(_)));
}

#[test]
fn attach_target() {
    assert_eq!(session_name("01ABC"), "orch-01ABC");
    let t = AttachTarget::new("01ABC", None);
    assert_eq!(t.command("tmux"), "tmux attach-session -t orch-01ABC");
    assert_eq!(
        t.switch_argv("tmux"),
        ["tmux", "switch-client", "-t", "orch-01ABC"]
    );
    let t = AttachTarget::new("01ABC", Some("orch test"));
    assert_eq!(
        t.command("tmux"),
        "tmux -L 'orch test' attach-session -t orch-01ABC"
    );
}
