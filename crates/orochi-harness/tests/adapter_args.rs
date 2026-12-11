use orochi_harness::claude::{parse_version, ClaudeAdapter, ClaudeConfig};
use orochi_harness::SessionSpec;
use std::path::Path;

fn adapter() -> ClaudeAdapter {
    ClaudeAdapter::new(ClaudeConfig::new(
        "/usr/local/bin/orochi",
        "http://127.0.0.1:7878",
    ))
}

#[test]
fn args_pin_required_flags() {
    let mut spec = SessionSpec::new("/slot", "sess1".into(), "task1".into());
    spec.token_file = Some("/data/token".into());
    spec.model = Some("haiku".into());
    spec.effort = Some("low".into());
    spec.append_system_prompt = Some("be brief".into());
    spec.add_dirs = vec!["/data/attachments/task1".into()];
    let args = adapter().build_args(&spec, Some("abc"), Path::new("/run/sess1.mcp.json"));
    let has = |a: &[&str]| args.windows(a.len()).any(|w| w == a);
    assert!(has(&["--add-dir", "/data/attachments/task1"]));
    assert!(has(&["--input-format", "stream-json"]));
    assert!(has(&["--output-format", "stream-json"]));
    assert!(has(&["--permission-prompt-tool", "mcp__orochi__approve"]));
    assert!(has(&["--mcp-config", "/run/sess1.mcp.json"]));
    assert!(has(&["--resume", "abc"]));
    assert!(has(&[
        "--allowedTools",
        "mcp__orochi__comment_reply,mcp__orochi__ci_status,mcp__orochi__todo_write,mcp__orochi__set_base_branch,mcp__orochi__set_parent,mcp__orochi__get_repo_rules,mcp__orochi__archive_task,mcp__orochi__list_tasks,EnterWorktree,ExitWorktree"
    ]));
    assert!(
        !args.iter().any(|a| a == "--name"),
        "no --name unless the spec has one"
    );
    let mut named = spec.clone();
    named.name = Some("orochi-k3v9qz".into());
    let args = adapter().build_args(&named, None, Path::new("/run/sess1.mcp.json"));
    assert!(args.windows(2).any(|w| w == ["--name", "orochi-k3v9qz"]));
    assert!(
        !args
            .iter()
            .any(|a| a.contains("mcp__orochi__approve,") || a.ends_with(",mcp__orochi__approve")),
        "approve must not be pre-allowed"
    );
    assert!(has(&["--model", "haiku"]));
    assert!(has(&["--effort", "low"]));
    let prompt_file = std::env::temp_dir()
        .join("orochi-harness")
        .join("sess1.system-prompt.md");
    assert!(has(&[
        "--append-system-prompt-file",
        prompt_file.to_str().unwrap()
    ]));
    assert!(
        !args
            .iter()
            .any(|a| a == "be brief" || a == "--append-system-prompt"),
        "the prompt text stays off the command line"
    );
    assert!(has(&["--permission-mode", "manual"]));
    assert!(args.contains(&"--verbose".to_string()));
    assert!(args.contains(&"--include-partial-messages".to_string()));
    assert!(!args.contains(&"--bare".to_string()));
}

#[test]
fn fork_flags_go_with_resume_only() {
    let mut spec = SessionSpec::new("/slot", "sess1".into(), "task1".into());
    spec.token_file = Some("/data/token".into());
    let mcp = Path::new("/run/sess1.mcp.json");
    let plain = adapter().build_args(&spec, Some("abc"), mcp);
    assert!(!plain.iter().any(|a| a.starts_with("--fork-session")));
    assert!(!plain.iter().any(|a| a == "--resume-session-at"));
    spec.fork_session = true;
    spec.resume_at = Some("u-7".into());
    let args = adapter().build_args(&spec, Some("abc"), mcp);
    let has = |a: &[&str]| args.windows(a.len()).any(|w| w == a);
    assert!(has(&["--resume", "abc", "--fork-session"]));
    assert!(has(&["--resume-session-at", "u-7"]));
    // Without a session to resume there is nothing to fork.
    let fresh = adapter().build_args(&spec, None, mcp);
    assert!(!fresh.iter().any(|a| a == "--fork-session"));
}

#[test]
fn mcp_config_and_hooks() {
    let mut spec = SessionSpec::new("/slot", "sess1".into(), "task1".into());
    spec.token_file = Some("/data/token".into());
    let mcp = adapter().mcp_config_json(&spec);
    assert_eq!(
        mcp["mcpServers"]["orochi"]["command"],
        "/usr/local/bin/orochi"
    );
    // Questions and permissions wait on me far longer than Claude's 30-minute idle limit.
    assert!(mcp["mcpServers"]["orochi"]["timeout"].as_u64().unwrap() >= 24 * 3600 * 1000);
    assert_eq!(
        mcp["mcpServers"]["orochi"]["args"],
        serde_json::json!([
            "mcp-approve",
            "--session",
            "sess1",
            "--daemon",
            "http://127.0.0.1:7878",
            "--token-file",
            "/data/token"
        ])
    );
    let hooks = adapter().hooks_settings(&spec);
    assert_eq!(
        hooks["hooks"]["Stop"][0]["hooks"][0]["command"],
        "/usr/local/bin/orochi snapshot --task task1 --token-file /data/token"
    );
    assert!(hooks["hooks"]["PostToolUse"][0]["hooks"][0]["command"].is_string());
}

#[test]
fn version_parsing() {
    assert_eq!(parse_version("2.1.312 (Claude Code)"), Some((2, 1, 312)));
    assert_eq!(parse_version("garbage"), None);
}

#[test]
fn hooks_settings_installs_the_drain_pre_tool_use_hook() {
    let mut spec = SessionSpec::new("/slot", "sess1".into(), "task1".into());
    spec.token_file = Some("/data/token".into());
    let hooks = adapter().hooks_settings(&spec);
    let pre = &hooks["hooks"]["PreToolUse"][0];
    assert_eq!(pre["matcher"], "Task|Agent|Bash");
    let cmd = pre["hooks"][0]["command"].as_str().unwrap();
    assert!(
        cmd.starts_with("/usr/local/bin/orochi hook-pre-tool-use --session sess1"),
        "{cmd}"
    );
    assert!(cmd.contains("--daemon http://127.0.0.1:7878"), "{cmd}");
    assert!(cmd.contains("--token-file /data/token"), "{cmd}");
}

#[test]
fn protected_paths_become_read_and_edit_deny_rules() {
    let mut spec = SessionSpec::new("/slot", "sess1".into(), "task1".into());
    spec.token_file = Some("/data/token".into());
    assert_eq!(
        adapter().hooks_settings(&spec)["permissions"]["deny"],
        serde_json::json!([])
    );
    let mut cfg = ClaudeConfig::new("/usr/local/bin/orochi", "http://127.0.0.1:7878");
    cfg.protected_paths = vec![
        "/data/token".into(),
        "/cfg/**".into(),
        "relative/ignored".into(),
    ];
    let hooks = ClaudeAdapter::new(cfg).hooks_settings(&spec);
    assert_eq!(
        hooks["permissions"]["deny"],
        serde_json::json!([
            "Read(//data/token)",
            "Edit(//data/token)",
            "Read(//cfg/**)",
            "Edit(//cfg/**)"
        ])
    );
}

#[test]
fn untrusted_workspace_loads_only_user_settings() {
    let mut spec = SessionSpec::new("/slot", "sess1".into(), "task1".into());
    let mcp = Path::new("/run/sess1.mcp.json");
    let has = |args: &[String], w: &[&str]| args.windows(w.len()).any(|x| x == w);
    let own = adapter().build_args(&spec, None, mcp);
    assert!(!own.iter().any(|a| a == "--setting-sources"));
    assert!(!own.iter().any(|a| a == "--strict-mcp-config"));
    spec.untrusted_workspace = true;
    for resume in [None, Some("abc")] {
        let args = adapter().build_args(&spec, resume, mcp);
        assert!(has(&args, &["--setting-sources", "user"]), "{resume:?}");
        assert!(args.iter().any(|a| a == "--strict-mcp-config"));
        // orochi's own MCP server and hooks still come in.
        assert!(has(&args, &["--mcp-config", "/run/sess1.mcp.json"]));
        assert!(args.iter().any(|a| a == "--settings"));
    }
}

#[test]
fn edit_protected_paths_become_edit_only_deny_rules() {
    let mut spec = SessionSpec::new("/src/proj/wt/00", "sess1".into(), "task1".into());
    spec.edit_protected_paths = vec![
        "/src/proj/.orochi/**".into(),
        "/src/proj/wt/*/.git".into(),
        "relative/ignored".into(),
    ];
    let mut cfg = ClaudeConfig::new("/usr/local/bin/orochi", "http://127.0.0.1:7878");
    cfg.protected_paths = vec!["/cfg/**".into()];
    let hooks = ClaudeAdapter::new(cfg).hooks_settings(&spec);
    assert_eq!(
        hooks["permissions"]["deny"],
        serde_json::json!([
            "Read(//cfg/**)",
            "Edit(//cfg/**)",
            "Edit(//src/proj/.orochi/**)",
            "Edit(//src/proj/wt/*/.git)"
        ])
    );
}
