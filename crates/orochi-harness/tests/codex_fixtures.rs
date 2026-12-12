//! Replays recorded `codex app-server` transcripts (tests/fixtures/codex) through the
//! translator and checks the resulting events.

use orochi_core::Decision;
use orochi_harness::codex::{Out, Translator, TurnState};
use orochi_harness::HarnessEvent;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

fn fixture(name: &str) -> Vec<Value> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/codex")
        .join(format!("{name}.jsonl"));
    std::fs::read_to_string(p)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|e| e["dir"] == "in")
        .map(|e| e["msg"].clone())
        .collect()
}

struct Run {
    events: Vec<HarnessEvent>,
    responses: Vec<(Value, Value)>,
    awaits: Vec<(
        Value,
        orochi_harness::codex::ApprovalKind,
        tokio::sync::oneshot::Receiver<Decision>,
    )>,
    turns: Arc<Mutex<TurnState>>,
}

fn replay(name: &str, cwd: &str, auto_accept_edits: bool) -> Run {
    replay_with(name, cwd, auto_accept_edits, None)
}

fn replay_with(
    name: &str,
    cwd: &str,
    auto_accept_edits: bool,
    policy: Option<orochi_harness::codex::cmdpolicy::CommandPolicy>,
) -> Run {
    let turns = Arc::new(Mutex::new(TurnState::default()));
    let mut tr = Translator::new(cwd.into(), auto_accept_edits, turns.clone());
    if let Some(p) = policy {
        tr = tr.with_command_policy(p);
    }
    let mut run = Run {
        events: vec![],
        responses: vec![],
        awaits: vec![],
        turns,
    };
    for m in fixture(name) {
        for o in tr.handle(&m) {
            match o {
                Out::Event(e) => run.events.push(e),
                Out::Respond { id, result } => run.responses.push((id, result)),
                Out::Reject { id, message, .. } => run.responses.push((id, message.into())),
                Out::Await { id, kind, rx, .. } => run.awaits.push((id, kind, rx)),
            }
        }
    }
    run
}

/// One short line per event.
fn shape(events: &[HarnessEvent]) -> Vec<String> {
    events
        .iter()
        .map(|e| match e {
            HarnessEvent::AssistantText { delta } => format!("text:{delta}"),
            HarnessEvent::Thinking { delta } => format!("thinking:{delta}"),
            HarnessEvent::ToolUse { id, name, .. } => format!("use:{name}:{}", &id[..4]),
            HarnessEvent::ToolResult { ok, summary, .. } => format!("result:{ok}:{summary:?}"),
            HarnessEvent::PermissionRequest { tool, .. } => format!("perm:{tool}"),
            HarnessEvent::Checkpoint { .. } => "checkpoint".into(),
            HarnessEvent::Context { tokens, window } => format!("context:{tokens:?}/{window:?}"),
            HarnessEvent::TurnEnd { stop_reason, usage } => format!(
                "turn_end:{stop_reason}:in={},out={},cache={}",
                usage.input_tokens, usage.output_tokens, usage.cache_read_tokens
            ),
            HarnessEvent::RateLimits(_) => "rate_limits".into(),
            HarnessEvent::Error { message } => format!("error:{message}"),
            other => format!("{other:?}"),
        })
        .collect()
}

#[test]
fn simple_ls_turn() {
    let r = replay("simple_ls", "/work/proj", false);
    assert_eq!(
        shape(&r.events),
        [
            "use:Bash:exec",
            "result:true:\"a.txt\\nb.md\\n\"",
            "context:Some(13414)/Some(258400)",
            "rate_limits",
            "text:a",
            "text:.txt",
            "text:\n",
            "text:b",
            "text:.md",
            "context:Some(13476)/Some(258400)",
            "rate_limits",
            "checkpoint",
            // 13414-10496 + 13476-10496 uncached input, 33 + 9 output, 2 x 10496 cached.
            "turn_end:end_turn:in=5898,out=42,cache=20992",
        ]
    );
    // The command is shown as the model ran it, not the `bash -lc` wrapper.
    let HarnessEvent::ToolUse { input, .. } = &r.events[0] else {
        panic!()
    };
    assert_eq!(input["command"], "ls");
    assert!(r.turns.lock().unwrap().active.is_none());
    assert!(r.turns.lock().unwrap().last_done.is_some());
    let HarnessEvent::RateLimits(l) = &r.events[3] else {
        panic!()
    };
    // The free plan's 30-day window keeps its real length.
    assert!(l.five_hour.is_none() && l.seven_day.is_none());
    assert_eq!(l.windows.len(), 1);
    assert_eq!(l.windows[0].duration_mins, Some(43200));
    assert_eq!(l.windows[0].status, "allowed");
}

#[tokio::test]
async fn command_approval_waits_for_the_decision() {
    let mut r = replay("approval_command", "/work/proj", false);
    let s = shape(&r.events);
    assert_eq!(s[0], "use:Bash:exec");
    assert_eq!(s[1], "perm:Bash");
    assert!(s.last().unwrap().starts_with("turn_end:end_turn"));
    assert!(r.responses.is_empty());
    let (id, kind, rx) = r.awaits.remove(0);
    assert_eq!(id, 0);
    let HarnessEvent::PermissionRequest { reply, input, .. } = &r.events[1] else {
        panic!()
    };
    assert_eq!(input["command"], "printf 'hello' > hello.txt");
    assert!(reply.send(Decision::Allow));
    assert_eq!(rx.await.unwrap(), Decision::Allow);
    assert_eq!(kind.response(Decision::Allow)["decision"], "accept");
    assert_eq!(kind.response(Decision::Deny)["decision"], "decline");
}

fn policy(dir: &std::path::Path) -> orochi_harness::codex::cmdpolicy::CommandPolicy {
    orochi_harness::codex::cmdpolicy::CommandPolicy {
        user_dir: dir.to_path_buf(),
        trusted: true,
    }
}

#[test]
fn a_read_only_command_approval_is_answered_without_a_prompt() {
    let d = tempfile::tempdir().unwrap();
    let r = replay_with(
        "approval_readonly",
        "/work/proj",
        false,
        Some(policy(d.path())),
    );
    let s = shape(&r.events);
    assert_eq!(
        s[0], "use:Bash:exec",
        "the call still shows in the transcript"
    );
    assert!(!s.iter().any(|l| l.starts_with("perm:")), "{s:?}");
    assert!(r.awaits.is_empty());
    assert_eq!(r.responses.len(), 1);
    assert_eq!(r.responses[0].0, 0);
    assert_eq!(r.responses[0].1["decision"], "accept");
}

#[test]
fn a_write_command_still_prompts_with_the_policy_on() {
    let d = tempfile::tempdir().unwrap();
    let r = replay_with(
        "approval_command",
        "/work/proj",
        false,
        Some(policy(d.path())),
    );
    assert_eq!(shape(&r.events)[1], "perm:Bash");
    assert!(r.responses.is_empty());
    assert_eq!(r.awaits.len(), 1);
}

#[test]
fn a_read_only_command_that_asks_for_more_than_the_sandbox_still_prompts() {
    let d = tempfile::tempdir().unwrap();
    let escalate = |key: &str, val: &str| {
        let t = std::fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/codex/approval_readonly.jsonl"),
        )
        .unwrap()
        .replace(
            "\"commandActions\"",
            &format!("\"{key}\":{val},\"commandActions\""),
        );
        let turns = Arc::new(Mutex::new(TurnState::default()));
        let mut tr = Translator::new("/work/proj".into(), false, turns)
            .with_command_policy(policy(d.path()));
        let mut prompted = false;
        for l in t.lines() {
            let e: Value = serde_json::from_str(l).unwrap();
            if e["dir"] != "in" {
                continue;
            }
            for o in tr.handle(&e["msg"]) {
                if matches!(o, Out::Await { .. }) {
                    prompted = true;
                }
            }
        }
        prompted
    };
    assert!(escalate("reason", "\"needs network\""));
    assert!(escalate(
        "additionalPermissions",
        "{\"network\":{\"enabled\":true}}"
    ));
    assert!(escalate("networkApprovalContext", "{\"host\":\"x\"}"));
    assert!(!escalate("reason", "null"));
}

#[test]
fn a_deny_rule_declines_without_a_prompt() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(
        d.path().join("settings.json"),
        r#"{"permissions":{"deny":["Bash(git status:*)"]}}"#,
    )
    .unwrap();
    let r = replay_with(
        "approval_readonly",
        "/work/proj",
        false,
        Some(policy(d.path())),
    );
    assert!(r.awaits.is_empty());
    assert_eq!(r.responses[0].1["decision"], "decline");
}

#[test]
fn file_change_approval_and_decline() {
    let r = replay("approval_filechange_declined", "/work/proj", false);
    let s = shape(&r.events);
    assert_eq!(&s[..2], ["use:Edit:exec", "perm:Edit"]);
    assert_eq!(s[2], "result:false:\"declined\"");
    let HarnessEvent::ToolUse { input, .. } = &r.events[0] else {
        panic!()
    };
    assert_eq!(input["file_path"], "/work/proj/notes.txt");
    assert_eq!(r.awaits.len(), 1);
}

#[test]
fn accept_edits_answers_in_cwd_file_changes_itself() {
    let r = replay("approval_filechange_declined", "/work/proj", true);
    assert_eq!(shape(&r.events)[0], "use:Edit:exec");
    assert!(!shape(&r.events).contains(&"perm:Edit".to_string()));
    assert!(r.awaits.is_empty());
    assert_eq!(r.responses.len(), 1);
    assert_eq!(r.responses[0].1["decision"], "accept");
    // Outside the cwd it still asks.
    let r = replay("approval_filechange_declined", "/elsewhere", true);
    assert!(shape(&r.events).contains(&"perm:Edit".to_string()));
}

#[test]
fn interrupted_turn_ends_as_aborted_streaming() {
    let r = replay("steer_interrupt", "/work/proj", false);
    let s = shape(&r.events);
    assert!(s.last().unwrap().starts_with("turn_end:aborted_streaming:"));
    assert!(!s.contains(&"checkpoint".to_string()));
}

#[test]
fn fork_resume_transcript_has_one_turn() {
    let r = replay("fork_resume", "/work/proj", false);
    assert!(shape(&r.events)
        .iter()
        .any(|s| s == "text:ok" || s.starts_with("text:")));
    assert_eq!(
        shape(&r.events)
            .iter()
            .filter(|s| s.starts_with("turn_end"))
            .count(),
        1
    );
}
