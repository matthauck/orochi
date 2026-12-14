//! Drives the Codex adapter against a fake `codex app-server` (a python script replaying a
//! recorded transcript, see tests/fixtures/codex/fake_app_server.py). No network, no codex.

use futures::stream::BoxStream;
use futures::StreamExt;
use orochi_core::{Decision, SessionId, TaskId};
use orochi_harness::codex::{CodexAdapter, CodexConfig};
use orochi_harness::{Harness, HarnessError, HarnessEvent, SessionSpec, UserMessage};
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/codex")
}

struct Rig {
    spec: SessionSpec,
    log: PathBuf,
    adapter: CodexAdapter,
    _tmp: tempfile::TempDir,
}

fn rig(fixture: &str, mode: &str) -> Rig {
    let tmp = tempfile::tempdir().unwrap();
    let log = tmp.path().join("requests.jsonl");
    let mut spec = SessionSpec::new(tmp.path(), SessionId::new(), TaskId::new());
    spec.permission_mode = mode.into();
    spec.model = Some("gpt-test".into());
    spec.effort = Some("low".into());
    spec.append_system_prompt = Some("be terse".into());
    spec.env = vec![
        (
            "FAKE_CODEX_FIXTURE".into(),
            dir().join(format!("{fixture}.jsonl")).display().to_string(),
        ),
        ("FAKE_CODEX_LOG".into(), log.display().to_string()),
    ];
    let mut cfg = CodexConfig::new(dir().join("fake_app_server.py"));
    cfg.thread_config
        .insert("mcp_servers".into(), serde_json::json!({"orochi": {}}));
    cfg.shutdown_timeout = Duration::from_secs(5);
    Rig {
        spec,
        log,
        adapter: CodexAdapter::new(cfg),
        _tmp: tmp,
    }
}

impl Rig {
    fn requests(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn request(&self, method: &str) -> Value {
        self.requests()
            .into_iter()
            .find(|r| r["method"] == method)
            .unwrap_or_else(|| panic!("no {method} request"))
    }
}

async fn next(events: &mut BoxStream<'static, HarnessEvent>) -> HarnessEvent {
    tokio::time::timeout(Duration::from_secs(20), events.next())
        .await
        .expect("timed out waiting for an event")
        .expect("event stream ended")
}

async fn until<F: Fn(&HarnessEvent) -> bool>(
    events: &mut BoxStream<'static, HarnessEvent>,
    f: F,
) -> Vec<HarnessEvent> {
    let mut seen = Vec::new();
    loop {
        let e = next(events).await;
        let done = f(&e);
        seen.push(e);
        if done {
            return seen;
        }
    }
}

#[tokio::test]
async fn start_send_approve_turn_end_shutdown() {
    let r = rig("approval_command", "manual");
    let mut s = r.adapter.start(r.spec.clone()).await.unwrap();
    let mut events = s.events();

    let HarnessEvent::Init {
        harness_id, model, ..
    } = next(&mut events).await
    else {
        panic!("first event is Init");
    };
    assert_eq!(s.harness_id(), Some(harness_id.as_str()));
    assert_eq!(model.as_deref(), Some("gpt-6-luna"));
    let ts = r.request("thread/start");
    let p = &ts["params"];
    assert_eq!(p["approvalPolicy"], "untrusted");
    assert_eq!(p["sandbox"], "workspace-write");
    assert_eq!(p["approvalsReviewer"], "user");
    assert_eq!(p["developerInstructions"], "be terse");
    assert_eq!(p["model"], "gpt-test");
    assert_eq!(
        p["config"]["mcp_servers"],
        serde_json::json!({"orochi": {}})
    );
    assert_eq!(
        r.request("initialize")["params"]["clientInfo"]["name"],
        "orochi"
    );

    s.send(UserMessage::text("create hello.txt")).await.unwrap();
    let ev = until(&mut events, |e| {
        matches!(e, HarnessEvent::PermissionRequest { .. })
    })
    .await;
    let Some(HarnessEvent::PermissionRequest { reply, tool, .. }) = ev.last() else {
        panic!()
    };
    assert_eq!(tool, "Bash");
    // The turn must not finish before the decision: the fake waits for the answer.
    assert!(reply.send(Decision::Allow));
    let ev = until(&mut events, |e| matches!(e, HarnessEvent::TurnEnd { .. })).await;
    assert!(ev
        .iter()
        .any(|e| matches!(e, HarnessEvent::Checkpoint { .. })));

    let turn = r.request("turn/start");
    assert_eq!(turn["params"]["threadId"], harness_id.as_str());
    assert_eq!(turn["params"]["effort"], "low");
    assert_eq!(turn["params"]["model"], "gpt-test");
    assert_eq!(turn["params"]["input"][0]["text"], "create hello.txt");
    let answer = r
        .requests()
        .into_iter()
        .find(|m| m.get("method").is_none() && m["id"] == 0)
        .expect("the approval was answered");
    assert_eq!(answer["result"]["decision"], "accept");

    s.shutdown().await.unwrap();
    // The stream ends once the session (which holds a sender) is gone.
    drop(s);
    let rest: Vec<_> = tokio::time::timeout(Duration::from_secs(10), events.collect())
        .await
        .unwrap();
    assert!(
        matches!(rest.last(), Some(HarnessEvent::Exited { code: Some(0) })),
        "{rest:?}"
    );
}

#[tokio::test]
async fn a_signed_out_codex_says_to_sign_in() {
    // Recorded with an empty CODEX_HOME: thread/start works, the turn gets 401 from the API.
    let r = rig("signed_out", "manual");
    let mut s = r.adapter.start(r.spec.clone()).await.unwrap();
    let mut events = s.events();
    s.send(UserMessage::text("go")).await.unwrap();
    let ev = until(&mut events, |e| matches!(e, HarnessEvent::TurnEnd { .. })).await;
    let msgs: Vec<&String> = ev
        .iter()
        .filter_map(|e| match e {
            HarnessEvent::Error { message } => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(msgs.len(), 1, "{ev:?}");
    assert!(msgs[0].contains("Codex isn't signed in"), "{}", msgs[0]);
    assert!(msgs[0].contains("codex login"), "{}", msgs[0]);
    assert!(!msgs[0].contains("401"), "{}", msgs[0]);
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn deny_answers_decline() {
    let r = rig("approval_command", "manual");
    let mut s = r.adapter.start(r.spec.clone()).await.unwrap();
    let mut events = s.events();
    s.send(UserMessage::text("go")).await.unwrap();
    let ev = until(&mut events, |e| {
        matches!(e, HarnessEvent::PermissionRequest { .. })
    })
    .await;
    let Some(HarnessEvent::PermissionRequest { reply, .. }) = ev.last() else {
        panic!()
    };
    reply.send(Decision::Deny);
    until(&mut events, |e| matches!(e, HarnessEvent::TurnEnd { .. })).await;
    let answer = r
        .requests()
        .into_iter()
        .find(|m| m.get("method").is_none() && m["id"] == 0)
        .unwrap();
    assert_eq!(answer["result"]["decision"], "decline");
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn steer_then_interrupt() {
    let r = rig("steer_interrupt", "auto");
    let mut s = r.adapter.start(r.spec.clone()).await.unwrap();
    let mut events = s.events();
    until(&mut events, |e| matches!(e, HarnessEvent::Init { .. })).await;
    assert_eq!(
        r.request("thread/start")["params"]["approvalsReviewer"],
        "auto_review"
    );

    s.send(UserMessage::text("sleep 40")).await.unwrap();
    // A turn is running: the next message steers it instead of starting another.
    s.send(UserMessage::text("also say hi")).await.unwrap();
    let steer = r.request("turn/steer");
    assert_eq!(steer["params"]["input"][0]["text"], "also say hi");
    assert!(steer["params"]["expectedTurnId"].is_string());
    assert_eq!(
        r.requests()
            .iter()
            .filter(|m| m["method"] == "turn/start")
            .count(),
        1
    );

    s.interrupt().await.unwrap();
    assert!(r.request("turn/interrupt")["params"]["turnId"].is_string());
    let ev = until(&mut events, |e| matches!(e, HarnessEvent::TurnEnd { .. })).await;
    let Some(HarnessEvent::TurnEnd { stop_reason, .. }) = ev.last() else {
        panic!()
    };
    assert_eq!(stop_reason, "aborted_streaming");
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn compact_is_a_thread_request_not_a_turn() {
    let r = rig("simple_ls", "auto");
    let mut s = r.adapter.start(r.spec.clone()).await.unwrap();
    let mut events = s.events();
    let ev = until(&mut events, |e| matches!(e, HarnessEvent::Init { .. })).await;
    let Some(HarnessEvent::Init { slash_commands, .. }) = ev.last() else {
        panic!()
    };
    assert!(slash_commands.iter().any(|c| c == "compact"));
    s.send(UserMessage::text("/compact")).await.unwrap();
    let c = r.request("thread/compact/start");
    assert!(c["params"]["threadId"].is_string());
    assert!(!r.requests().iter().any(|m| m["method"] == "turn/start"));
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn resume_and_fork_pick_the_right_methods() {
    let r = rig("fork_resume", "acceptEdits");
    let s = r.adapter.resume(r.spec.clone(), "thr-old").await;
    let mut s = s.unwrap();
    let t = r.request("thread/resume");
    assert_eq!(t["params"]["threadId"], "thr-old");
    assert_eq!(t["params"]["approvalPolicy"], "on-request");
    s.shutdown().await.unwrap();

    let mut r = rig("fork_resume", "manual");
    r.spec.fork_session = true;
    r.spec.resume_at = Some("turn-9".into());
    let mut s = r.adapter.resume(r.spec.clone(), "thr-old").await.unwrap();
    let t = r.request("thread/fork");
    assert_eq!(t["params"]["threadId"], "thr-old");
    assert_eq!(t["params"]["lastTurnId"], "turn-9");
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn plan_mode_is_unsupported() {
    let r = rig("simple_ls", "plan");
    let e = r
        .adapter
        .start(r.spec.clone())
        .await
        .err()
        .expect("plan is refused");
    assert!(matches!(e, HarnessError::Unsupported(_)), "{e:?}");
    assert!(r.requests().is_empty(), "nothing was spawned");
}

#[tokio::test]
async fn stop_task_interrupts_the_subagent_thread() {
    use orochi_core::SubWorkEvent;
    let r = rig("subagent_interrupted", "auto");
    let mut s = r.adapter.start(r.spec.clone()).await.unwrap();
    assert!(r.adapter.capabilities().stop_task && r.adapter.capabilities().sub_work);
    let mut events = s.events();
    until(&mut events, |e| matches!(e, HarnessEvent::Init { .. })).await;
    s.send(UserMessage::text("spawn one")).await.unwrap();
    // The replay pauses before the recorded `turn/interrupt` of the child thread.
    let seen = until(
        &mut events,
        |e| matches!(e, HarnessEvent::ToolUse { name, parent: Some(_), .. } if name == "Bash"),
    )
    .await;
    let task_ref = seen
        .iter()
        .find_map(|e| match e {
            HarnessEvent::SubWork(SubWorkEvent::TaskRef { task_ref, .. }) => Some(task_ref.clone()),
            _ => None,
        })
        .expect("a task ref");
    s.stop_task(&task_ref).await.unwrap();
    let req = r
        .requests()
        .into_iter()
        .rfind(|m| m["method"] == "turn/interrupt")
        .expect("turn/interrupt");
    assert_eq!(req["params"]["threadId"], task_ref.as_str());
    assert!(req["params"]["turnId"].is_string());
    let ev = until(&mut events, |e| {
        matches!(
            e,
            HarnessEvent::ToolResult {
                ok: false,
                parent: None,
                ..
            }
        )
    })
    .await;
    assert!(ev
        .iter()
        .any(|e| matches!(e, HarnessEvent::SubWork(SubWorkEvent::Ended { .. }))));
    // Unknown / finished threads are a no-op.
    s.stop_task("no-such-thread").await.unwrap();
    s.shutdown().await.unwrap();
}

/// A clone in `rig`'s temp dir: `.bare/` with the slots of `slots` as linked worktrees
/// (`wt/<n>/.git` -> `.bare/worktrees/<n>`). Returns the canonical root.
fn clone_with_slots(r: &Rig, slots: &[&str]) -> PathBuf {
    let root = std::fs::canonicalize(&r.spec.cwd).unwrap();
    std::fs::create_dir_all(root.join(".orochi")).unwrap();
    for s in slots {
        add_slot(&root, s);
    }
    root
}

fn add_slot(root: &std::path::Path, slot: &str) {
    let admin = root.join(".bare/worktrees").join(slot);
    std::fs::create_dir_all(&admin).unwrap();
    std::fs::write(admin.join("gitdir"), "x").unwrap();
    let wt = root.join("wt").join(slot);
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::write(wt.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
}

/// A Codex rig whose session has the clone's protected paths, so its sandbox is a permission
/// profile, listing only paths that exist (as on Linux).
fn worktree_rig(slots: &[&str]) -> (Rig, PathBuf) {
    let mut r = rig("worktree_relaunch", "acceptEdits");
    let root = clone_with_slots(&r, slots);
    r.spec.cwd = root.clone();
    r.spec.edit_protected_paths = vec![
        format!("{}/.orochi/**", root.display()),
        format!("{}/wt/*/.git", root.display()),
        format!("{}/.bare/worktrees/*/gitdir", root.display()),
    ];
    r.spec.write_dirs = vec![root.join(".bare/worktrees/*"), root.join(".bare")];
    r.spec
        .env
        .push(("FAKE_CODEX_ROOT".into(), root.display().to_string()));
    let mut cfg = r.adapter.config().clone();
    cfg.existing_paths_only = true;
    r.adapter = CodexAdapter::new(cfg);
    (r, root)
}

fn filesystem(req: &Value) -> serde_json::Map<String, Value> {
    req["params"]["config"]["permissions"]["orochi"]["filesystem"]
        .as_object()
        .cloned()
        .unwrap()
}

#[tokio::test]
async fn existing_only_profiles_list_no_missing_paths() {
    let (r, root) = worktree_rig(&["00"]);
    let mut s = r.adapter.start(r.spec.clone()).await.unwrap();
    let fs = filesystem(&r.request("thread/start"));
    let has = |p: &str| fs.contains_key(&format!("{}/{p}", root.display()));
    assert!(has(".bare/worktrees/00"));
    assert!(has(".bare/worktrees/00/gitdir"));
    assert!(has("wt/00/.git"));
    assert!(has(".orochi"));
    // No slot that does not exist: bubblewrap cannot mount over a missing path.
    assert!(!has(".bare/worktrees/01"));
    assert!(!has(".bare/worktrees/01/gitdir"));
    assert!(!has("wt/01/.git"));
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn entering_a_slot_made_after_launch_restarts_codex_with_it_writable() {
    let (r, root) = worktree_rig(&["00"]);
    let mut s = r.adapter.start(r.spec.clone()).await.unwrap();
    let mut events = s.events();
    assert!(matches!(next(&mut events).await, HarnessEvent::Init { .. }));
    let first_pid = s.pid();

    // The agent enters a slot the daemon creates now.
    add_slot(&root, "05");
    s.send(UserMessage::text("enter a worktree")).await.unwrap();
    until(&mut events, |e| matches!(e, HarnessEvent::TurnEnd { .. })).await;

    s.send(UserMessage::text("commit")).await.unwrap();
    let ev = until(&mut events, |e| matches!(e, HarnessEvent::TurnEnd { .. })).await;
    // The same session goes on: no second Init, no exit of the replaced process.
    assert!(!ev.iter().any(|e| matches!(
        e,
        HarnessEvent::Init { .. } | HarnessEvent::Exited { .. } | HarnessEvent::Error { .. }
    )));
    assert_ne!(s.pid(), first_pid);
    assert_eq!(s.harness_id(), Some("thr-1"));

    let wt = root.join("wt/05").display().to_string();
    let resume = r.request("thread/resume");
    assert_eq!(resume["params"]["threadId"], "thr-1");
    assert_eq!(resume["params"]["cwd"], wt);
    let fs = filesystem(&resume);
    let slot = root.join(".bare/worktrees/05").display().to_string();
    assert_eq!(fs[&slot], "write");
    assert_eq!(fs[&format!("{slot}/gitdir")], "read");
    assert!(!filesystem(&r.request("thread/start")).contains_key(&slot));
    let turns: Vec<Value> = r
        .requests()
        .into_iter()
        .filter(|q| q["method"] == "turn/start")
        .collect();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[1]["params"]["cwd"], wt);
    assert_eq!(turns[1]["params"]["permissions"], "orochi");

    s.shutdown().await.unwrap();
    assert!(matches!(
        until(&mut events, |e| matches!(e, HarnessEvent::Exited { .. }))
            .await
            .last(),
        Some(HarnessEvent::Exited { .. })
    ));
}

#[tokio::test]
async fn entering_a_slot_the_profile_covers_keeps_the_process() {
    let (r, root) = worktree_rig(&["00", "05"]);
    let mut s = r.adapter.start(r.spec.clone()).await.unwrap();
    let mut events = s.events();
    assert!(matches!(next(&mut events).await, HarnessEvent::Init { .. }));
    let pid = s.pid();
    s.send(UserMessage::text("enter a worktree")).await.unwrap();
    until(&mut events, |e| matches!(e, HarnessEvent::TurnEnd { .. })).await;
    s.send(UserMessage::text("commit")).await.unwrap();
    until(&mut events, |e| matches!(e, HarnessEvent::TurnEnd { .. })).await;
    assert_eq!(s.pid(), pid);
    assert!(!r.requests().iter().any(|q| q["method"] == "thread/resume"));
    let last = r
        .requests()
        .into_iter()
        .rfind(|q| q["method"] == "turn/start")
        .unwrap();
    assert_eq!(
        last["params"]["cwd"],
        root.join("wt/05").display().to_string()
    );
    s.shutdown().await.unwrap();
}
