use orochi_harness::claude::ClaudeConfig;
use orochi_harness::tmux::{
    plan_send, session_name, AttachTarget, SendPlan, TmuxClaudeAdapter, TmuxClaudeConfig,
};
use orochi_harness::SessionSpec;
use std::path::Path;

fn adapter() -> TmuxClaudeAdapter {
    TmuxClaudeAdapter::new(TmuxClaudeConfig::new(ClaudeConfig::new(
        "/usr/local/bin/orochi",
        "http://127.0.0.1:7878",
    )))
}

#[test]
fn claude_args_for_interactive_mode() {
    let mut spec = SessionSpec::new("/slot", "sess1".into(), "task1".into());
    spec.token_file = Some("/data/token".into());
    spec.model = Some("haiku".into());
    spec.append_system_prompt = Some("be brief".into());
    spec.permission_mode = "plan".into();
    spec.effort = Some("max".into());
    spec.name = Some("orochi-k3v9qz".into());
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
    assert!(has(&fresh, &["--name", "orochi-k3v9qz"]));
    let prompt_file = std::env::temp_dir()
        .join("orochi-harness")
        .join("sess1.system-prompt.md");
    assert!(has(
        &fresh,
        &["--append-system-prompt-file", prompt_file.to_str().unwrap()]
    ));
    assert!(!fresh.iter().any(|a| a == "be brief"));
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
    let mut spec = SessionSpec::new("/slot", "sess1".into(), "task1".into());
    spec.token_file = Some("/data/token".into());
    let h = adapter().hooks_settings(&spec);
    let perm = &h["hooks"]["PermissionRequest"][0]["hooks"][0];
    assert_eq!(
        perm["command"],
        "/usr/local/bin/orochi hook-permission --session sess1 --daemon http://127.0.0.1:7878 --token-file /data/token"
    );
    assert!(
        perm["timeout"].as_u64().unwrap() >= 3600,
        "the user may take hours"
    );
    assert_eq!(
        h["hooks"]["Stop"][0]["hooks"][0]["command"],
        "/usr/local/bin/orochi snapshot --task task1 --token-file /data/token"
    );
}

#[test]
fn hooks_carry_the_sessions_edit_deny_rules() {
    let mut spec = SessionSpec::new("/src/proj/wt/00", "sess1".into(), "task1".into());
    spec.edit_protected_paths = vec!["/src/proj/.bare/**".into()];
    let h = adapter().hooks_settings(&spec);
    assert_eq!(
        h["permissions"]["deny"],
        serde_json::json!(["Edit(//src/proj/.bare/**)"])
    );
}

#[test]
fn new_session_command() {
    let mut spec = SessionSpec::new("/slot dir", "sess1".into(), "task1".into());
    spec.env = vec![
        ("OROCHI_SOCKET".into(), "/d/orochi.sock".into()),
        ("PATH".into(), "/bin".into()),
    ];
    let a = adapter();
    let args = a.new_session_args_with(
        &spec,
        "orochi-sess1",
        &["--append-system-prompt".into(), "it's fine".into()],
        &[],
        Path::new("/run/s.env"),
    );
    assert_eq!(&args[..4], ["new-session", "-d", "-s", "orochi-sess1"]);
    assert!(args.windows(2).any(|w| w == ["-c", "/slot dir"]));
    // The environment never appears in argv.
    assert!(!args
        .iter()
        .any(|a| a == "-e" || a.contains("OROCHI_SOCKET")));
    let cmd = args.iter().find(|s| s.starts_with("exec ")).unwrap();
    assert_eq!(
        cmd,
        "exec sh -c '. \"$0\"; rm -f \"$0\"; exec \"$@\"' /run/s.env claude --append-system-prompt 'it'\\''s fine'"
    );
    assert!(args.windows(2).any(|w| w == ["remain-on-exit", "failed"]));

    // Inherited Claude-host vars are unset, except ones the session sets explicitly.
    let args = a.new_session_args_with(
        &spec,
        "orochi-sess1",
        &[],
        &["CLAUDECODE".into(), "OROCHI_SOCKET".into()],
        Path::new("/run/s.env"),
    );
    let cmd = args.iter().find(|s| s.starts_with("exec ")).unwrap();
    assert!(
        cmd.ends_with("/run/s.env env -u CLAUDECODE claude"),
        "{cmd}"
    );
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
    assert_eq!(session_name("01ABC"), "orochi-01ABC");
    let t = AttachTarget::new("01ABC", None);
    assert_eq!(t.command("tmux"), "tmux attach-session -t orochi-01ABC");
    assert_eq!(
        t.switch_argv("tmux"),
        ["tmux", "switch-client", "-t", "orochi-01ABC"]
    );
    let t = AttachTarget::new("01ABC", Some("orochi test"));
    assert_eq!(
        t.command("tmux"),
        "tmux -L 'orochi test' attach-session -t orochi-01ABC"
    );
}

#[test]
fn login_shell_environment_is_the_base_under_orochi_vars() {
    let mut spec = SessionSpec::new("/slot", "sess1".into(), "task1".into());
    spec.token_file = Some("/data/token".into());
    spec.env = vec![("OROCHI_SOCKET".into(), "/d/orochi.sock".into())];
    spec.base_env = Some(std::sync::Arc::new(vec![
        ("PATH".into(), "/opt/bin:/usr/bin".into()),
        ("OROCHI_SOCKET".into(), "/stale".into()),
        ("GOPATH".into(), "/go".into()),
        ("CLAUDECODE".into(), "1".into()),
    ]));
    let env = TmuxClaudeAdapter::session_env(&spec, &["CLAUDECODE".into()]);
    let script = TmuxClaudeAdapter::env_script(&env);
    assert_eq!(
        script,
        "export PATH='/opt/bin:/usr/bin'\nexport GOPATH='/go'\nexport OROCHI_SOCKET='/d/orochi.sock'\n"
    );
}

#[test]
fn env_script_quotes_values_and_skips_bad_names() {
    let env = vec![
        ("GH_TOKEN".to_string(), "it's a\nsecret".to_string()),
        ("bad-name".to_string(), "x".to_string()),
        ("1X".to_string(), "x".to_string()),
    ];
    assert_eq!(
        TmuxClaudeAdapter::env_script(&env),
        "export GH_TOKEN='it'\\''s a\nsecret'\n"
    );
}

#[test]
fn untrusted_workspace_marks_the_tmux_session() {
    let mut spec = SessionSpec::new("/slot", "sess1".into(), "task1".into());
    let a = adapter();
    let args =
        |spec: &SessionSpec| a.new_session_args_with(spec, "s", &[], &[], Path::new("/run/e.env"));
    assert!(!args(&spec).iter().any(|x| x == "@orochi_untrusted"));
    spec.untrusted_workspace = true;
    let marked = args(&spec);
    assert!(marked
        .windows(3)
        .any(|w| w == ["s", "@orochi_untrusted", "1"]));
}

#[test]
fn untrusted_workspace_loads_only_user_settings() {
    let mut spec = SessionSpec::new("/slot", "sess1".into(), "task1".into());
    let mcp = Path::new("/run/s.mcp.json");
    let has = |args: &[String], w: &[&str]| args.windows(w.len()).any(|x| x == w);
    let own = adapter().build_args(&spec, "abc", false, mcp);
    assert!(!own.iter().any(|a| a == "--setting-sources"));
    assert!(!own.iter().any(|a| a == "--strict-mcp-config"));
    spec.untrusted_workspace = true;
    for resume in [false, true] {
        let args = adapter().build_args(&spec, "abc", resume, mcp);
        assert!(has(&args, &["--setting-sources", "user"]), "{resume}");
        assert!(args.iter().any(|a| a == "--strict-mcp-config"));
        assert!(has(&args, &["--mcp-config", "/run/s.mcp.json"]));
        assert!(args.iter().any(|a| a == "--settings"));
    }
}
