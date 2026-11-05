//! Parse every captured fixture (no network, no claude binary).

use futures::StreamExt;
use orch_harness::claude::StreamParser;
use orch_harness::fake::{turns_from_jsonl, FakeHarness};
use orch_harness::{Harness, HarnessEvent, SessionSpec, UserMessage};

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
fn simple_without_partials() {
    let evs = parse("simple.jsonl", false);
    assert!(
        matches!(&evs[0], HarnessEvent::Init { harness_id, model: Some(m), tools }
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
    // replayed user message, rate_limit_event and post_turn_summary are skipped
    assert_eq!(evs.len(), 3);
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
        HarnessEvent::ToolUse { id, name, input } => Some((id, name, input)),
        _ => None,
    });
    let (id, name, input) = tu.expect("tool use");
    assert_eq!(name, "Bash");
    assert_eq!(input["command"], "echo orch-ok");
    let tr = evs.iter().find_map(|e| match e {
        HarnessEvent::ToolResult { id, ok, summary } => Some((id, *ok, summary)),
        _ => None,
    });
    let (rid, ok, summary) = tr.expect("tool result");
    assert_eq!(rid, id);
    assert!(ok);
    assert_eq!(summary, "orch-ok");
    // three turns, text arrives as multiple deltas and is not duplicated by `assistant` blocks
    let ends: Vec<_> = evs
        .iter()
        .filter(|e| matches!(e, HarnessEvent::TurnEnd { .. }))
        .collect();
    assert_eq!(ends.len(), 3);
    let t = text(&evs);
    assert!(t.contains("The output is `orch-ok`."));
    assert_eq!(t.matches("The output is").count(), 1);
    assert!(t.ends_with("Done"));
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
    assert!(text(&evs).contains("The output is `orch-ok`."));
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
