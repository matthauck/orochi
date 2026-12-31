//! Parse every captured fixture (no network, no claude binary).

use futures::StreamExt;
use orochi_harness::claude::StreamParser;
use orochi_harness::fake::{turns_from_jsonl, FakeHarness};
use orochi_harness::{Harness, HarnessEvent, SessionSpec, UserMessage};

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn parse(name: &str, partial: bool) -> Vec<HarnessEvent> {
    let mut p = StreamParser::new(partial);
    fixture(name)
        .lines()
        .flat_map(|l| p.parse_line(l))
        .collect()
}

fn text(evs: &[HarnessEvent]) -> String {
    evs.iter()
        .filter_map(|e| match e {
            HarnessEvent::AssistantText { delta } => Some(delta.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn init_lists_runnable_slash_commands_and_skills() {
    // Shape captured from claude 2.1.312 (lists shortened): terminal-only commands are dropped.
    let line = r#"{"type":"system","subtype":"init","session_id":"s1","model":"m","tools":[],"slash_commands":["hello","echo","compact","doctor"],"terminal_slash_commands":["doctor"],"skills":["hello"]}"#;
    let evs = StreamParser::new(false).parse_line(line);
    match &evs[0] {
        HarnessEvent::Init {
            slash_commands,
            skills,
            ..
        } => {
            assert_eq!(slash_commands, &["hello", "echo", "compact"]);
            assert_eq!(skills, &["hello"]);
        }
        e => panic!("{e:?}"),
    }
}

#[test]
fn simple_without_partials() {
    let evs = parse("simple.jsonl", false);
    assert!(
        matches!(&evs[0], HarnessEvent::Init { harness_id, model: Some(m), tools, .. }
        if harness_id == "19984c24-598f-429d-ab24-90cf089fcd37" && m.contains("haiku") && tools.is_empty())
    );
    assert_eq!(text(&evs), "Hello there, friend!");
    match evs.last().unwrap() {
        HarnessEvent::TurnEnd { stop_reason, usage } => {
            assert_eq!(stop_reason, "end_turn");
            assert_eq!(usage.output_tokens, 10);
            assert_eq!(usage.cache_creation_tokens, 36668);
            assert!((usage.cost_usd - 0.0073388).abs() < 1e-9);
        }
        e => panic!("expected TurnEnd, got {e:?}"),
    }
    // the replayed user message and the reply are only checkpoints (their uuids);
    // post_turn_summary is skipped; the rate_limit_event becomes the account's limit windows
    assert_eq!(evs.len(), 8);
    let marks: Vec<&str> = evs
        .iter()
        .filter_map(|e| match e {
            HarnessEvent::Checkpoint { uuid } => Some(uuid.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        marks,
        [
            "379fa858-dcd3-4617-a7e0-6468f6f5d202",
            "e65ce359-91dd-44ad-b39b-cabed029833a"
        ]
    );
    let limits = evs
        .iter()
        .find_map(|e| match e {
            HarnessEvent::RateLimits(l) => Some(l),
            _ => None,
        })
        .expect("a RateLimits event");
    let five = limits.five_hour.as_ref().unwrap();
    assert!((five.utilization - 0.16).abs() < 1e-9);
    assert_eq!(five.resets_at.timestamp(), 1793870400);
    let week = limits.seven_day.as_ref().unwrap();
    assert!((week.utilization - 0.15).abs() < 1e-9);
    assert!(!limits.using_overage);
}

#[test]
fn tool_and_followup_with_partials() {
    let evs = parse("tool_partial.jsonl", true);
    // Init once even though the CLI repeats it every turn.
    assert_eq!(
        evs.iter()
            .filter(|e| matches!(e, HarnessEvent::Init { .. }))
            .count(),
        1
    );
    let tu = evs.iter().find_map(|e| match e {
        HarnessEvent::ToolUse {
            id, name, input, ..
        } => Some((id, name, input)),
        _ => None,
    });
    let (id, name, input) = tu.expect("tool use");
    assert_eq!(name, "Bash");
    assert_eq!(input["command"], "echo orochi-ok");
    let tr = evs.iter().find_map(|e| match e {
        HarnessEvent::ToolResult {
            id, ok, summary, ..
        } => Some((id, *ok, summary)),
        _ => None,
    });
    let (rid, ok, summary) = tr.expect("tool result");
    assert_eq!(rid, id);
    assert!(ok);
    assert_eq!(summary, "orochi-ok");
    // three turns, text arrives as multiple deltas and is not duplicated by `assistant` blocks
    let ends: Vec<_> = evs
        .iter()
        .filter(|e| matches!(e, HarnessEvent::TurnEnd { .. }))
        .collect();
    assert_eq!(ends.len(), 3);
    let t = text(&evs);
    assert!(t.contains("The output is `orochi-ok`."));
    assert_eq!(t.matches("The output is").count(), 1);
    assert!(t.ends_with("Done"));
    // every block ends, and a text ends before the tool call that follows it in its message
    assert_eq!(
        evs.iter()
            .filter(|e| matches!(e, HarnessEvent::BlockEnd))
            .count(),
        5
    );
    // cost is a per-turn delta of the cumulative total
    let costs: Vec<f64> = evs
        .iter()
        .filter_map(|e| match e {
            HarnessEvent::TurnEnd { usage, .. } => Some(usage.cost_usd),
            _ => None,
        })
        .collect();
    assert!(
        (costs.iter().sum::<f64>() - 0.01012268).abs() < 1e-9,
        "{costs:?}"
    );
    assert!(costs.iter().all(|c| *c >= 0.0));
}

#[test]
fn partials_off_uses_assistant_blocks() {
    let evs = parse("tool_partial.jsonl", false);
    assert!(text(&evs).contains("The output is `orochi-ok`."));
}

#[test]
fn interrupt_ends_turn_without_error() {
    let evs = parse("interrupt.jsonl", true);
    assert!(!evs.iter().any(|e| matches!(e, HarnessEvent::Error { .. })));
    let reasons: Vec<&str> = evs
        .iter()
        .filter_map(|e| match e {
            HarnessEvent::TurnEnd { stop_reason, .. } => Some(stop_reason.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(reasons, ["aborted_streaming", "end_turn"]);
}

#[test]
fn interrupt_during_tool_is_not_an_error() {
    // The queued message that survives the interrupt runs as a second turn.
    let evs = parse("queued_interrupt_replay.jsonl", false);
    assert!(!evs.iter().any(|e| matches!(e, HarnessEvent::Error { .. })));
    let reasons: Vec<&str> = evs
        .iter()
        .filter_map(|e| match e {
            HarnessEvent::TurnEnd { stop_reason, .. } => Some(stop_reason.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(reasons, ["aborted_streaming", "end_turn"]);
}

#[test]
fn midturn_queued_message_is_one_turn() {
    let evs = parse("queued_midturn_replay.jsonl", false);
    let ends = evs
        .iter()
        .filter(|e| matches!(e, HarnessEvent::TurnEnd { .. }))
        .count();
    assert_eq!(ends, 1);
    assert!(text(&evs).contains("BANANA"));
}

#[test]
fn permission_flow_tool_results() {
    let evs = parse("permission_flow.jsonl", true);
    assert!(evs
        .iter()
        .any(|e| matches!(e, HarnessEvent::ToolUse { name, input, .. } if name == "Write" && input["content"] == "hi\n")));
    // a tool_result with is_error=true is surfaced as ok=false
    assert!(evs.iter().any(|e| matches!(e, HarnessEvent::ToolResult { ok: false, summary, .. } if summary.contains("Blocked"))));
    assert!(evs.iter().any(|e| matches!(e, HarnessEvent::ToolResult { ok: true, summary, .. } if summary.contains("File created"))));
    // Claude permissions go through MCP, never the stream
    assert!(!evs
        .iter()
        .any(|e| matches!(e, HarnessEvent::PermissionRequest { .. })));
}

#[test]
fn bad_resume_is_an_error() {
    let evs = parse("bad_resume.jsonl", true);
    assert!(
        matches!(&evs[0], HarnessEvent::Error { message } if message.contains("No conversation found"))
    );
    assert!(
        matches!(&evs[1], HarnessEvent::TurnEnd { stop_reason, .. } if stop_reason == "error_during_execution")
    );
}

#[test]
fn init_tools_are_listed() {
    let mut p = StreamParser::new(true);
    let evs = p.parse_line(r#"{"type":"system","subtype":"init","session_id":"s","model":"m","tools":["Bash","Read"]}"#);
    assert!(matches!(&evs[0], HarnessEvent::Init { tools, .. } if tools == &["Bash", "Read"]));
    assert!(p
        .parse_line(r#"{"type":"system","subtype":"init","session_id":"s"}"#)
        .is_empty());
}

#[test]
fn tolerates_garbage_and_unknown_types() {
    let mut p = StreamParser::new(true);
    assert!(p.parse_line("not json").is_empty());
    assert!(p.parse_line("").is_empty());
    assert!(p
        .parse_line(r#"{"type":"brand_new_thing","x":1}"#)
        .is_empty());
    assert!(p
        .parse_line(r#"{"type":"system","subtype":"future"}"#)
        .is_empty());
}

#[tokio::test]
async fn fake_harness_replays_fixture() {
    assert_eq!(turns_from_jsonl(&fixture("tool_partial.jsonl")).len(), 3);
    let fake = FakeHarness::from_jsonl(&fixture("simple.jsonl"));
    let mut spec = SessionSpec::new("/tmp", "s1".into(), "t1".into());
    spec.initial_prompt = Some("hi".into());
    let mut s = fake.start(spec).await.unwrap();
    assert_eq!(s.harness_id(), Some("fake-0"));
    let mut events = s.events();
    s.send(UserMessage::text("again")).await.unwrap(); // script exhausted -> default reply
    s.interrupt().await.unwrap();
    s.shutdown().await.unwrap();
    let all: Vec<_> = events.by_ref().collect().await;
    assert!(matches!(all[0], HarnessEvent::Init { .. }));
    assert!(matches!(
        all.last().unwrap(),
        HarnessEvent::Exited { code: Some(0) }
    ));
    assert_eq!(
        all.iter()
            .filter(|e| matches!(e, HarnessEvent::TurnEnd { .. }))
            .count(),
        3
    );
    assert_eq!(fake.sent(), ["hi", "again"]);
    assert_eq!(fake.interrupts(), 1);
}

fn thinking(evs: &[HarnessEvent]) -> Vec<&str> {
    evs.iter()
        .filter_map(|e| match e {
            HarnessEvent::Thinking { delta } => Some(delta.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn thinking_deltas_with_partials() {
    let evs = parse("thinking_partial.jsonl", true);
    // block start marker, two deltas, redacted marker; whole `assistant` thinking blocks and
    // signatures are ignored when deltas are consumed.
    assert_eq!(
        thinking(&evs),
        ["", "The user wants ", "a greeting.", ""],
        "{evs:?}"
    );
    assert_eq!(text(&evs), "Hi!");
    assert!(!format!("{evs:?}").contains("SECRET") && !format!("{evs:?}").contains("OPAQUE"));
}

#[test]
fn thinking_whole_blocks_without_partials() {
    let evs = parse("thinking_blocks.jsonl", false);
    assert_eq!(thinking(&evs), ["", "The user wants a greeting."]);
    assert_eq!(text(&evs), "Hi!");
    assert!(!format!("{evs:?}").contains("SECRET") && !format!("{evs:?}").contains("OPAQUE"));
}

#[test]
fn recorded_empty_thinking_yields_only_a_marker() {
    // Real capture: the CLI withholds the reasoning text (`thinking: ""`).
    let evs = parse("tool_partial.jsonl", true);
    assert!(thinking(&evs).iter().all(|t| t.is_empty()));
    assert!(!thinking(&evs).is_empty());
}

#[test]
fn subagent_and_background_task() {
    use orochi_core::{SubWorkEvent as W, SubWorkKind, SubWorkStatus};
    let evs = parse("subagent_background.jsonl", false);
    let all: Vec<&W> = evs
        .iter()
        .filter_map(|e| match e {
            HarnessEvent::SubWork(w) => Some(w),
            _ => None,
        })
        .collect();
    // claude's own task ids ride along (internal handle for stop_task).
    let refs: Vec<(&str, &str)> = all
        .iter()
        .filter_map(|w| match w {
            W::TaskRef { id, task_ref } => Some((id.as_str(), task_ref.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        refs,
        vec![
            ("toolu_017JBy8hSBXofZw5B6Y72HuJ", "a5e0fe6797d59f055"),
            ("toolu_01DUGmxNvBbMd3XYh6Wq5TeE", "bb694d3i3")
        ]
    );
    let subs: Vec<&W> = all
        .into_iter()
        .filter(|w| !matches!(w, W::TaskRef { .. } | W::OutputFile { .. }))
        .collect();
    assert_eq!(subs.len(), 5, "{subs:?}");
    assert!(
        matches!(subs[0], W::Started { id, kind: SubWorkKind::Subagent, label, detail: Some(d), backgrounded: false }
        if id == "toolu_017JBy8hSBXofZw5B6Y72HuJ" && label == "Read a.txt and report contents" && d == "general-purpose")
    );
    // The background command comes from the Bash tool_use input, not the description.
    assert!(
        matches!(subs[1], W::Started { id, kind: SubWorkKind::Background, label, detail: Some(d), backgrounded: true }
        if id == "toolu_01DUGmxNvBbMd3XYh6Wq5TeE" && label == "Run delayed echo in background" && d == "sleep 15; echo bgdone")
    );
    assert!(
        matches!(subs[2], W::Progress { tool_uses: Some(1), current_tool: Some(t), .. } if t == "Read")
    );
    assert!(matches!(
        subs[3],
        W::Ended {
            status: SubWorkStatus::Done,
            ..
        }
    ));
    assert!(
        matches!(subs[4], W::Ended { id, status: SubWorkStatus::Done } if id == "toolu_01DUGmxNvBbMd3XYh6Wq5TeE")
    );

    // The subagent's own Read call is tagged with its parent, and its prompt/report never
    // become top-level output.
    let nested: Vec<_> = evs
        .iter()
        .filter(|e| matches!(e, HarnessEvent::ToolUse { parent: Some(p), .. } if p == "toolu_017JBy8hSBXofZw5B6Y72HuJ"))
        .collect();
    assert_eq!(nested.len(), 1);
    assert!(evs.iter().any(|e| matches!(e, HarnessEvent::ToolResult { parent: Some(_), summary, .. } if summary.contains("hi"))));
    // Two turns: "finished" (result arrives while the background task still runs), then the
    // unprompted continuation after the task notification.
    assert_eq!(
        evs.iter()
            .filter(|e| matches!(e, HarnessEvent::TurnEnd { .. }))
            .count(),
        2
    );
    let first_end = evs
        .iter()
        .position(|e| matches!(e, HarnessEvent::TurnEnd { .. }))
        .unwrap();
    let bg_end = evs.iter().position(|e| matches!(e, HarnessEvent::SubWork(W::Ended { id, .. }) if id == "toolu_01DUGmxNvBbMd3XYh6Wq5TeE")).unwrap();
    assert!(
        bg_end > first_end,
        "background task outlives the first turn"
    );
}

#[test]
fn background_subagent_and_failed_bash() {
    use orochi_core::{SubWorkEvent as W, SubWorkKind, SubWorkStatus};
    let evs = parse("background_agent_failed_bash.jsonl", false);
    let subs: Vec<&W> = evs
        .iter()
        .filter_map(|e| match e {
            HarnessEvent::SubWork(w) => Some(w),
            _ => None,
        })
        .collect();
    assert!(matches!(
        subs[0],
        W::Started {
            kind: SubWorkKind::Subagent,
            backgrounded: true,
            ..
        }
    ));
    assert!(subs.iter().any(|w| matches!(
        w,
        W::Ended {
            status: SubWorkStatus::Failed,
            ..
        }
    )));
    // The subagent's own foreground Bash (owned_by_subagent) is not tracked as background work.
    let starts = subs
        .iter()
        .filter(|w| matches!(w, W::Started { .. }))
        .count();
    assert_eq!(starts, 2, "{subs:?}");
    // Three results: the launch turn plus two unprompted continuation turns.
    assert_eq!(
        evs.iter()
            .filter(|e| matches!(e, HarnessEvent::TurnEnd { .. }))
            .count(),
        3
    );
}

/// A subagent's prose (its report "ok" here) comes as `SubagentText` under the Agent call,
/// never as the main conversation's `AssistantText`, with or without partial messages.
#[test]
fn subagent_text_stays_apart_from_the_main_reply() {
    for partial in [false, true] {
        let evs = parse("background_agent_failed_bash.jsonl", partial);
        let sub: Vec<(&str, &str, bool)> = evs
            .iter()
            .filter_map(|e| match e {
                HarnessEvent::SubagentText {
                    parent,
                    text,
                    thinking,
                } => Some((parent.as_str(), text.as_str(), *thinking)),
                _ => None,
            })
            .collect();
        assert_eq!(
            sub,
            vec![("toolu_01DRfGkCyj9QQFhuWwP75U38", "ok", false)],
            "partial={partial}"
        );
        assert!(
            !evs.iter().any(
                |e| matches!(e, HarnessEvent::AssistantText { delta } if delta.trim() == "ok")
            ),
            "partial={partial}"
        );
    }
}

/// A background Bash's launch ack names its output file (`<backgroundTaskId>.output`): reported
/// as `OutputFile` right after the ack's own result, for that call only.
#[test]
fn background_bash_ack_names_its_output_file() {
    use orochi_core::SubWorkEvent as W;
    for (fixture, id, path) in [
        (
            "subagent_background.jsonl",
            "toolu_01DUGmxNvBbMd3XYh6Wq5TeE",
            "/tmp/out/tasks/bb694d3i3.output",
        ),
        (
            "background_agent_failed_bash.jsonl",
            "toolu_01VbbhBKaypyW3MJvkFS3zi6",
            "/tmp/out/tasks/bjot5pjda.output",
        ),
    ] {
        let evs = parse(fixture, false);
        let files: Vec<(&str, &std::path::Path)> = evs
            .iter()
            .filter_map(|e| match e {
                HarnessEvent::SubWork(W::OutputFile { id, path }) => {
                    Some((id.as_str(), path.as_path()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(files, vec![(id, std::path::Path::new(path))], "{fixture}");
        let at = evs
            .iter()
            .position(|e| matches!(e, HarnessEvent::SubWork(W::OutputFile { .. })))
            .unwrap();
        assert!(
            matches!(&evs[at - 1], HarnessEvent::ToolResult { id: r, .. } if r == id),
            "{fixture}"
        );
    }
}

/// Only the file the ack names for its own task is accepted.
#[test]
fn background_output_file_is_checked() {
    use orochi_core::SubWorkEvent as W;
    let ack = |text: &str, task: &str| {
        let line = serde_json::json!({
            "type": "user",
            "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": text}]},
            "tool_use_result": {"stdout": "", "stderr": "", "backgroundTaskId": task},
        });
        StreamParser::new(false)
            .parse_line(&line.to_string())
            .into_iter()
            .find_map(|e| match e {
                HarnessEvent::SubWork(W::OutputFile { path, .. }) => Some(path),
                _ => None,
            })
    };
    let msg = |p: &str| {
        format!("Command running in background with ID: b1. Output is being written to: {p}. You will be notified when it completes.")
    };
    assert_eq!(
        ack(&msg("/tmp/x y/tasks/b1.output"), "b1"),
        Some("/tmp/x y/tasks/b1.output".into())
    );
    assert_eq!(ack(&msg("/tmp/tasks/b2.output"), "b1"), None); // another task's file
    assert_eq!(ack(&msg("tasks/b1.output"), "b1"), None); // relative
    assert_eq!(ack(&msg("/tmp/../etc/b1.output"), "b1"), None);
    assert_eq!(ack(&msg("/tmp/tasks/b1.output"), "../b1"), None);
    assert_eq!(
        ack("Command running in background with ID: b1.", "b1"),
        None
    );
}

fn contexts(evs: &[HarnessEvent]) -> Vec<(Option<u64>, Option<u64>)> {
    evs.iter()
        .filter_map(|e| match e {
            HarnessEvent::Context { tokens, window } => Some((*tokens, *window)),
            _ => None,
        })
        .collect()
}

/// Context = the latest top-level assistant message's input + cache creation + cache read
/// (25481 here), not the sum over the turn (`result.usage`); the window comes from
/// `result.modelUsage`. Repeated blocks of one message id are reported once.
#[test]
fn context_follows_last_assistant_message_and_result_window() {
    let evs = parse("usage_tool_turn.jsonl", false);
    assert_eq!(
        contexts(&evs),
        vec![
            (Some(2 + 14100 + 9013), None),
            (Some(2 + 2366 + 23113), None),
            (None, Some(1_000_000)),
        ]
    );
    // The window event precedes TurnEnd, whose usage is still the per-turn sum.
    assert!(matches!(
        evs.last(),
        Some(HarnessEvent::TurnEnd { usage, .. }) if usage.cache_read_tokens == 32126
    ));
}

/// `system/compact_boundary` reports the post-compaction size so the percentage drops at once.
#[test]
fn compact_boundary_resets_context() {
    let evs = parse("usage_compact.jsonl", false);
    let c = contexts(&evs);
    assert_eq!(c.first(), Some(&(Some(8207), None)));
}

fn costs(p: &mut StreamParser, lines: &[&str]) -> Vec<f64> {
    lines
        .iter()
        .flat_map(|l| p.parse_line(l))
        .filter_map(|e| match e {
            HarnessEvent::TurnEnd { usage, .. } => Some(usage.cost_usd),
            _ => None,
        })
        .collect()
}

fn result_line(total: Option<f64>) -> String {
    let total = total.map_or(String::new(), |t| format!(r#","total_cost_usd":{t}"#));
    format!(
        r#"{{"type":"result","subtype":"success","is_error":false,"stop_reason":"end_turn","usage":{{"input_tokens":1,"output_tokens":2}}{total}}}"#
    )
}

/// A `--resume`d claude restores the session's cumulative cost (observed with claude 2.1.3xx:
/// the resumed process's `cost-state` keeps the first process's `startTime` and its total is
/// the old total plus the new spending), so the first result after a resume must be measured
/// against the transcript's last `cost-state`, not 0.
#[test]
fn resumed_cost_is_a_delta_against_the_restored_total() {
    let mut p = StreamParser::new(false).with_cost_baseline(0.003);
    let got = costs(
        &mut p,
        &[&result_line(Some(0.063)), &result_line(Some(0.07))],
    );
    assert!((got[0] - 0.060).abs() < 1e-9, "{got:?}");
    assert!((got[1] - 0.007).abs() < 1e-9, "{got:?}");

    // Without a baseline the whole restored history is counted again (the old overcount).
    let mut p = StreamParser::new(false);
    let got = costs(&mut p, &[&result_line(Some(0.063))]);
    assert!((got[0] - 0.063).abs() < 1e-9);

    // A claude that did not restore anything counts from 0: below the baseline is all new.
    let mut p = StreamParser::new(false).with_cost_baseline(0.5);
    let got = costs(&mut p, &[&result_line(Some(0.01))]);
    assert!((got[0] - 0.01).abs() < 1e-9);
}

#[test]
fn result_without_total_keeps_the_baseline() {
    let mut p = StreamParser::new(false);
    let got = costs(
        &mut p,
        &[
            &result_line(Some(0.2)),
            &result_line(None),
            &result_line(Some(0.25)),
        ],
    );
    assert_eq!(got.len(), 3);
    assert!((got[0] - 0.2).abs() < 1e-9);
    assert_eq!(got[1], 0.0);
    assert!((got[2] - 0.05).abs() < 1e-9, "{got:?}");
}

/// Several results in one process (turns started by finished background work) are
/// cumulative too: an unchanged total adds nothing.
#[test]
fn repeated_results_are_not_summed_twice() {
    let mut p = StreamParser::new(false);
    let evs: Vec<HarnessEvent> = fixture("background_agent_failed_bash.jsonl")
        .lines()
        .flat_map(|l| p.parse_line(l))
        .collect();
    let total: f64 = evs
        .iter()
        .filter_map(|e| match e {
            HarnessEvent::TurnEnd { usage, .. } => Some(usage.cost_usd),
            _ => None,
        })
        .sum();
    assert!((total - 0.007898994999999999).abs() < 1e-12, "{total}");
}

/// Partial mode reads text from deltas, but a message that never streamed (here claude 2.1.322's
/// synthetic usage-limit notice, `model: "<synthetic>"`, no `stream_event` at all) still shows.
#[test]
fn unstreamed_assistant_text_is_kept_in_partial_mode() {
    let evs = parse("synthetic_unstreamed.jsonl", true);
    assert!(
        text(&evs).starts_with("You've hit your monthly spend limit"),
        "{evs:?}"
    );
    assert!(matches!(evs.last(), Some(HarnessEvent::TurnEnd { .. })));
}

/// The usage-limit notice is tagged (`api_error: "usage_limit_reached"`): one `UsageLimit`
/// with the reset from `api_error_params.rate_limit_info.resetsAt`, before the error.
#[test]
fn usage_limit_comes_from_the_api_error_fields() {
    let evs = parse("synthetic_unstreamed.jsonl", true);
    let limits: Vec<_> = evs
        .iter()
        .enumerate()
        .filter_map(|(i, e)| match e {
            HarnessEvent::UsageLimit { resets_at } => Some((i, *resets_at)),
            _ => None,
        })
        .collect();
    let [(at, resets_at)] = limits[..] else {
        panic!("{evs:?}")
    };
    assert_eq!(resets_at.map(|t| t.timestamp()), Some(1794604200));
    let err = evs
        .iter()
        .position(|e| matches!(e, HarnessEvent::Error { .. }))
        .expect("an Error");
    assert!(at < err);

    // Only the result is tagged: still reported, without a reset.
    let mut p = StreamParser::new(true);
    let evs = p.parse_line(
        r#"{"type":"result","subtype":"success","is_error":true,"api_error":"usage_limit_reached","result":"limit"}"#,
    );
    assert!(
        matches!(evs[0], HarnessEvent::UsageLimit { resets_at: None }),
        "{evs:?}"
    );
}

/// Streamed text is not repeated from the whole `assistant` blocks; text with only a streamed
/// prefix gets its remainder.
#[test]
fn whole_text_blocks_add_only_what_was_not_streamed() {
    for (name, want) in [
        ("tool_partial.jsonl", "The output is `orochi-ok`."),
        ("status_text_tool_text.jsonl", "I'm starting now.Clouds are"),
        ("status_tool_then_text.jsonl", "Clouds are"),
        ("status_stop_hook_nudge.jsonl", "Clouds are"),
    ] {
        let t = text(&parse(name, true));
        assert!(t.starts_with(want), "{name}: {t:?}");
        let whole = text(&parse(name, false));
        assert_eq!(t, whole, "{name}");
    }
    let mut p = StreamParser::new(true);
    let lines = [
        r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1"}},"parent_tool_use_id":null}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hello "}},"parent_tool_use_id":null,"api_message_id":"m1"}"#,
        r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"Hello world"}]},"parent_tool_use_id":null}"#,
        r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"Second block"}]},"parent_tool_use_id":null}"#,
    ];
    let evs: Vec<HarnessEvent> = lines.iter().flat_map(|l| p.parse_line(l)).collect();
    assert_eq!(text(&evs), "Hello worldSecond block");
}

/// A foreground Bash moved to the background (`background_tasks`, Ctrl+B): it is a
/// `ForegroundTask` while it runs in the foreground, then background sub-work with its task
/// ref and output file, and it ends with the notification.
#[test]
fn foreground_bash_moved_to_the_background() {
    use orochi_core::{SubWorkEvent as W, SubWorkKind, SubWorkStatus};
    const ID: &str = "toolu_01LZ5XedBHfHQML4LFwDCZvP";
    let evs = parse("background_moved.jsonl", false);
    let at = |f: &dyn Fn(&HarnessEvent) -> bool| evs.iter().position(f).unwrap();
    let fg = at(&|e| matches!(e, HarnessEvent::ForegroundTask { id } if id == ID));
    let started = at(&|e| {
        matches!(e, HarnessEvent::SubWork(W::Started { id, kind: SubWorkKind::Background, backgrounded: true, detail: Some(d), .. })
            if id == ID && d.contains("time.sleep(40)"))
    });
    let task_ref = at(
        &|e| matches!(e, HarnessEvent::SubWork(W::TaskRef { id, task_ref }) if id == ID && task_ref == "bboh2ark0"),
    );
    let file = at(&|e| {
        matches!(e, HarnessEvent::SubWork(W::OutputFile { id, path })
            if id == ID && path == std::path::Path::new("/tmp/out/tasks/bboh2ark0.output"))
    });
    let ended = at(
        &|e| matches!(e, HarnessEvent::SubWork(W::Ended { id, status: SubWorkStatus::Done }) if id == ID),
    );
    assert!(fg < started && started < task_ref && task_ref < file && file < ended);
    assert_eq!(
        evs.iter()
            .filter(|e| matches!(e, HarnessEvent::SubWork(W::Started { .. })))
            .count(),
        1
    );
}

/// Text followed by a tool call in one message ends at its own block, before the call's input
/// (which can take long to write) is complete.
#[test]
fn text_block_ends_before_the_tool_call_after_it() {
    let mut p = StreamParser::new(true);
    let lines = [
        r#"{"type":"stream_event","event":{"type":"message_start","message":{"id":"m1"}},"parent_tool_use_id":null}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Now the fix."}},"parent_tool_use_id":null}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_stop","index":0},"parent_tool_use_id":null}"#,
        r#"{"type":"stream_event","event":{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"t1","name":"Bash","input":{}}},"parent_tool_use_id":null}"#,
    ];
    let evs: Vec<HarnessEvent> = lines.iter().flat_map(|l| p.parse_line(l)).collect();
    assert!(
        matches!(
            evs[..],
            [HarnessEvent::AssistantText { .. }, HarnessEvent::BlockEnd]
        ),
        "{evs:?}"
    );
    // A subagent's blocks are not the main conversation's.
    let nested = r#"{"type":"stream_event","event":{"type":"content_block_stop","index":0},"parent_tool_use_id":"t0"}"#;
    assert!(p.parse_line(nested).is_empty());
}
