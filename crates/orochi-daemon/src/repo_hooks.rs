//! `orochi hook-repo <event>`: runs a worktree's own Claude Code hooks for a session that started
//! at the clone root and then entered the worktree (EnterWorktree).
//!
//! Claude Code reads project settings once, from the directory the session started in. The clone
//! root is not a checkout, so a session started there never sees the repo's
//! `.claude/settings.json` hooks, even after it moves into a worktree that has them. orochi
//! registers this dispatcher in the clone root's `.claude/settings.local.json`, once per hook
//! event the default branch's `.claude/settings.json` (read from `wt/main`) uses. On each call it
//! finds the git checkout of the hook payload's `cwd`; when that is a checkout other than the
//! project dir, it runs that checkout's own `.claude/settings.json` hooks for the event, with
//! Claude's semantics: matcher, stdin payload, `CLAUDE_PROJECT_DIR`, exit 2 blocks with stderr.
//!
//! A checkout marked untrusted (a review task's PR head, see `orochi_git::Checkout`) never has
//! its hooks run.
//!
//! Choices: only `command` hooks run (prompt/agent/http hooks are skipped). Matchers support
//! exact names, `|` alternatives and `*` / `.*` wildcards, not full regexes. When several hooks
//! print to stdout, the first JSON object wins (it carries the decision), else the texts are
//! joined. Every failure is silent and allows.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Marker in the hook command, used to recognise orochi's own entry in a settings file.
pub const HOOK_MARKER: &str = "hook-repo";

/// Default timeout of one repo hook (Claude's own default).
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
/// Timeout of the dispatcher itself in settings: long enough for the slowest repo hook.
pub(crate) const DISPATCH_TIMEOUT_SECS: u64 = 600;

/// The payload field an event's matcher is checked against (`None`: the event has no matcher).
fn matcher_field(event: &str) -> Option<&'static str> {
    match event {
        "PreToolUse" | "PostToolUse" | "PostToolUseFailure" | "PermissionRequest" => {
            Some("tool_name")
        }
        "SessionStart" => Some("source"),
        "SessionEnd" => Some("reason"),
        "PreCompact" => Some("trigger"),
        "Notification" => Some("notification_type"),
        "SubagentStart" | "SubagentStop" => Some("agent_type"),
        _ => None,
    }
}

/// Does `matcher` match `value`? Empty / `*` match everything; `a|b` alternatives; `*` / `.*`
/// wildcards; anything else exactly.
pub(crate) fn matcher_matches(matcher: &str, value: &str) -> bool {
    let m = matcher.trim();
    if m.is_empty() || m == "*" || m == ".*" {
        return true;
    }
    m.split('|')
        .any(|alt| glob(&alt.trim().replace(".*", "*"), value))
}

fn glob(pat: &str, s: &str) -> bool {
    let parts: Vec<&str> = pat.split('*').collect();
    if parts.len() == 1 {
        return pat == s;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !s.starts_with(first) || s.len() < first.len() + last.len() || !s.ends_with(last) {
        return false;
    }
    let mut rest = &s[first.len()..s.len() - last.len()];
    for mid in &parts[1..parts.len() - 1] {
        match rest.find(mid) {
            Some(i) => rest = &rest[i + mid.len()..],
            None => return false,
        }
    }
    true
}

/// One repo hook to run.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RepoHook {
    pub command: String,
    pub timeout: Duration,
}

/// The `command` hooks of `settings` (a `.claude/settings.json` document) for `event` whose
/// matcher matches `payload`.
pub(crate) fn hooks_for(settings: &Value, event: &str, payload: &Value) -> Vec<RepoHook> {
    let Some(groups) = settings["hooks"][event].as_array() else {
        return Vec::new();
    };
    let value = matcher_field(event)
        .and_then(|f| payload[f].as_str())
        .unwrap_or("");
    groups
        .iter()
        .filter(|g| {
            matcher_field(event).is_none()
                || matcher_matches(g["matcher"].as_str().unwrap_or(""), value)
        })
        .filter_map(|g| g["hooks"].as_array())
        .flatten()
        .filter(|h| h["type"].as_str().unwrap_or("command") == "command")
        .filter_map(|h| {
            Some(RepoHook {
                command: h["command"].as_str()?.to_string(),
                timeout: h["timeout"]
                    .as_u64()
                    .map(Duration::from_secs)
                    .unwrap_or(DEFAULT_TIMEOUT),
            })
        })
        .collect()
}

/// Hook events a `.claude/settings.json` document uses.
pub(crate) fn events_in(settings: &Value) -> Vec<String> {
    settings["hooks"]
        .as_object()
        .map(|o| {
            o.iter()
                .filter(|(_, v)| v.as_array().is_some_and(|a| !a.is_empty()))
                .map(|(k, _)| k.clone())
                .collect()
        })
        .unwrap_or_default()
}

/// Read `<dir>/.claude/settings.json` (missing or invalid: `None`).
pub(crate) fn read_project_settings(dir: &Path) -> Option<Value> {
    let raw = std::fs::read_to_string(dir.join(".claude").join("settings.json")).ok()?;
    serde_json::from_str(&raw).ok()
}

/// The checkout whose hooks should run for a payload `cwd`, or `None` when that is the session's
/// project dir (Claude already ran its hooks) or not inside a checkout.
async fn target_checkout(cwd: &Path, project_dir: Option<&Path>) -> Option<PathBuf> {
    let out = tokio::process::Command::new("git")
        .args(orochi_git::SAFE_GIT_ARGS)
        .arg("-C")
        .arg(cwd)
        .args(["rev-parse", "--show-toplevel"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let top = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    if top.as_os_str().is_empty() {
        return None;
    }
    let same = |a: &Path, b: &Path| {
        a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
    };
    if project_dir.is_some_and(|p| same(&top, p)) {
        return None;
    }
    Some(top)
}

/// What one hook did.
struct Ran {
    code: i32,
    stdout: String,
    stderr: String,
}

async fn run_one(hook: &RepoHook, dir: &Path, payload: &str) -> Option<Ran> {
    use tokio::io::AsyncWriteExt;
    let mut child = tokio::process::Command::new("sh")
        .arg("-c")
        .arg(&hook.command)
        .current_dir(dir)
        .env("CLAUDE_PROJECT_DIR", dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(payload.as_bytes()).await;
    }
    let out = tokio::time::timeout(hook.timeout, child.wait_with_output())
        .await
        .ok()?
        .ok()?;
    Some(Ran {
        code: out.status.code().unwrap_or(1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

/// Result of dispatching an event: exit code, stdout, stderr.
#[derive(Debug, Default, PartialEq)]
pub struct Dispatched {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Run the hooks of the checkout around `payload.cwd` for `event`.
pub async fn dispatch(event: &str, payload: &str, project_dir: Option<&Path>) -> Dispatched {
    let Ok(v) = serde_json::from_str::<Value>(payload) else {
        return Dispatched::default();
    };
    let Some(cwd) = v["cwd"].as_str().filter(|c| !c.is_empty()) else {
        return Dispatched::default();
    };
    let Some(dir) = target_checkout(Path::new(cwd), project_dir).await else {
        return Dispatched::default();
    };
    // A PR head under review: its hooks are someone else's code.
    if orochi_git::is_untrusted_checkout(&dir).await {
        return Dispatched::default();
    }
    let Some(settings) = read_project_settings(&dir) else {
        return Dispatched::default();
    };
    let mut res = Dispatched::default();
    let mut texts = Vec::new();
    let mut json_out: Option<String> = None;
    for hook in hooks_for(&settings, event, &v) {
        let Some(ran) = run_one(&hook, &dir, payload).await else {
            continue;
        };
        if ran.code == 2 {
            return Dispatched {
                code: 2,
                stdout: String::new(),
                stderr: ran.stderr,
            };
        }
        if ran.code != 0 {
            if res.code == 0 {
                res.code = ran.code;
            }
            res.stderr.push_str(&ran.stderr);
            continue;
        }
        let out = ran.stdout.trim();
        if out.is_empty() {
            continue;
        }
        if serde_json::from_str::<Value>(out).is_ok_and(|j| j.is_object()) {
            json_out.get_or_insert_with(|| out.to_string());
        } else {
            texts.push(out.to_string());
        }
    }
    res.stdout = json_out.unwrap_or_else(|| texts.join("\n"));
    res
}

/// Entry point of `orochi hook-repo <event>`; returns the process exit code.
pub async fn hook_repo(event: &str) -> i32 {
    use std::io::{Read, Write};
    let mut payload = String::new();
    if std::io::stdin().read_to_string(&mut payload).is_err() {
        return 0;
    }
    let project = std::env::var_os("CLAUDE_PROJECT_DIR").map(PathBuf::from);
    let d = dispatch(event, &payload, project.as_deref()).await;
    if !d.stdout.is_empty() {
        println!("{}", d.stdout);
    }
    if !d.stderr.is_empty() {
        let _ = std::io::stderr().write_all(d.stderr.as_bytes());
    }
    d.code
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matchers() {
        assert!(matcher_matches("", "Bash"));
        assert!(matcher_matches("*", "Bash"));
        assert!(matcher_matches("Bash", "Bash"));
        assert!(!matcher_matches("Bash", "BashOutput"));
        assert!(matcher_matches("Edit|Write", "Write"));
        assert!(matcher_matches("mcp__.*", "mcp__orochi__set_status"));
        assert!(matcher_matches("Notebook.*", "NotebookEdit"));
        assert!(!matcher_matches("Notebook.*", "Edit"));
        assert!(matcher_matches(
            "mcp__*__set_status",
            "mcp__orochi__set_status"
        ));
    }

    #[test]
    fn picks_matching_command_hooks() {
        let s = json!({"hooks": {"PostToolUse": [
            {"matcher": "Edit|Write", "hooks": [{"type": "command", "command": "fmt", "timeout": 5}]},
            {"matcher": "Bash", "hooks": [{"type": "command", "command": "nope"}]},
            {"hooks": [{"type": "prompt", "prompt": "x"}, {"type": "command", "command": "all"}]},
        ], "Stop": [{"matcher": "ignored", "hooks": [{"type": "command", "command": "stop"}]}]}});
        let got = hooks_for(&s, "PostToolUse", &json!({"tool_name": "Edit"}));
        let cmds: Vec<_> = got.iter().map(|h| h.command.as_str()).collect();
        assert_eq!(cmds, ["fmt", "all"]);
        assert_eq!(got[0].timeout, Duration::from_secs(5));
        assert_eq!(got[1].timeout, DEFAULT_TIMEOUT);
        // Stop has no matcher: every group runs.
        assert_eq!(hooks_for(&s, "Stop", &json!({})).len(), 1);
        let mut ev = events_in(&s);
        ev.sort();
        assert_eq!(ev, ["PostToolUse", "Stop"]);
    }

    fn git(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    }

    #[tokio::test]
    async fn runs_the_worktree_hooks_only_outside_the_project_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let wt = tmp.path().join("wt");
        std::fs::create_dir_all(wt.join(".claude")).unwrap();
        std::fs::create_dir_all(wt.join("sub")).unwrap();
        git(&wt, &["init", "-q"]);
        let settings = json!({"hooks": {"PreToolUse": [
            {"matcher": "Bash", "hooks": [{"type": "command",
                "command": "cat > \"$CLAUDE_PROJECT_DIR/seen.json\"; echo '{\"ok\":true}'"}]},
            {"matcher": "Write", "hooks": [{"type": "command",
                "command": "echo no writes here >&2; exit 2"}]},
        ]}});
        std::fs::write(wt.join(".claude/settings.json"), settings.to_string()).unwrap();
        let root = tmp.path().join("root");
        std::fs::create_dir_all(&root).unwrap();

        let cwd = wt.join("sub").display().to_string();
        let bash = json!({"cwd": cwd, "tool_name": "Bash"}).to_string();
        let d = dispatch("PreToolUse", &bash, Some(&root)).await;
        assert_eq!(d.code, 0);
        assert_eq!(d.stdout, r#"{"ok":true}"#);
        let seen: Value =
            serde_json::from_str(&std::fs::read_to_string(wt.join("seen.json")).unwrap()).unwrap();
        assert_eq!(seen["tool_name"], "Bash");

        let write = json!({"cwd": cwd, "tool_name": "Write"}).to_string();
        let d = dispatch("PreToolUse", &write, Some(&root)).await;
        assert_eq!(d.code, 2);
        assert_eq!(d.stderr.trim(), "no writes here");

        // The session's own project: Claude already ran these hooks.
        let d = dispatch("PreToolUse", &write, Some(&wt)).await;
        assert_eq!(d, Dispatched::default());
        // Not a checkout: nothing.
        let outside = json!({"cwd": root.display().to_string(), "tool_name": "Write"});
        let d = dispatch("PreToolUse", &outside.to_string(), Some(&wt)).await;
        assert_eq!(d, Dispatched::default());

        // A PR head under review: its hooks never run.
        std::fs::remove_file(wt.join("seen.json")).unwrap();
        orochi_git::set_untrusted_checkout(&wt, true).await.unwrap();
        assert_eq!(
            dispatch("PreToolUse", &bash, Some(&root)).await,
            Dispatched::default()
        );
        assert_eq!(
            dispatch("PreToolUse", &write, Some(&root)).await,
            Dispatched::default()
        );
        assert!(!wt.join("seen.json").exists());
    }
}
