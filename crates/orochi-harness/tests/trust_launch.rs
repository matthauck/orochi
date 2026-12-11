//! The stream-json adapter pre-trusts the user's own workspaces, never an untrusted one.

use futures::StreamExt;
use orochi_harness::claude::{ClaudeAdapter, ClaudeConfig};
use orochi_harness::{Harness, SessionSpec};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Launch a fake `claude` in a fresh dir with `trust_workspaces` on; returns Claude's global
/// config file (which may not exist) and the workspace.
async fn launch(untrusted: bool) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let config_dir = dir.path().join("claude-config");
    std::fs::create_dir_all(&config_dir).unwrap();
    let cwd = dir.path().join("work");
    std::fs::create_dir_all(&cwd).unwrap();
    let replay = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/simple.jsonl");
    let bin = dir.path().join("fake-claude");
    std::fs::write(&bin, format!("#!/bin/sh\ncat '{}'\n", replay.display())).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut cfg = ClaudeConfig::new("orochi", "http://127.0.0.1:1", dir.path().join("token"));
    cfg.binary = bin;
    cfg.runtime_dir = dir.path().join("run");
    cfg.trust_workspaces = true;
    let mut spec = SessionSpec::new(&cwd, "sess1".into(), "task1".into());
    spec.env = vec![("CLAUDE_CONFIG_DIR".into(), config_dir.display().to_string())];
    spec.untrusted_workspace = untrusted;
    let mut s = ClaudeAdapter::new(cfg).start(spec).await.unwrap();
    let _: Vec<_> = s.events().collect().await;
    s.shutdown().await.unwrap();
    (dir, config_dir.join(".claude.json"), cwd)
}

#[tokio::test]
async fn own_workspace_is_trusted() {
    let (_dir, file, cwd) = launch(false).await;
    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    assert_eq!(
        doc["projects"][cwd.display().to_string()]["hasTrustDialogAccepted"],
        true
    );
}

#[tokio::test]
async fn untrusted_workspace_is_not_trusted() {
    let (_dir, file, _cwd) = launch(true).await;
    assert!(!file.exists(), "nothing written to Claude's global config");
}
