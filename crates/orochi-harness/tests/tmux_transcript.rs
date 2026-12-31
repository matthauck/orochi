//! Interactive transcript -> HarnessEvent mapping, from real captures (no tokens spent).

use orochi_harness::tmux::transcript::{
    last_cost, project_slug, transcript_path, TranscriptParser,
};
use orochi_harness::HarnessEvent;
use std::path::Path;

fn fixture(name: &str) -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name),
    )
    .unwrap()
}

fn run(name: &str) -> Vec<HarnessEvent> {
    let mut p = TranscriptParser::new();
    let mut ev: Vec<HarnessEvent> = fixture(name)
        .lines()
        .flat_map(|l| p.parse_line(l))
        .collect();
    ev.extend(p.flush());
    ev
}

fn run_no_ctx(name: &str) -> Vec<HarnessEvent> {
    let mut ev = run(name);
    ev.retain(|e| {
        !matches!(
            e,
            HarnessEvent::Context { .. } | HarnessEvent::Effort { .. }
        )
    });
    ev
}

#[test]
fn context_is_the_latest_message_prompt_size_reported_once_per_message() {
    let ev = run("tmux_tool_turn.jsonl");
    let ctx: Vec<Option<u64>> = ev
        .iter()
        .filter_map(|e| match e {
            HarnessEvent::Context { tokens, window } => {
                assert_eq!(*window, None, "transcripts carry no window");
                Some(*tokens)
            }
            _ => None,
        })
        .collect();
    // Two API calls (tool_use, then the answer); never the sum, and no repeat per content block.
    assert_eq!(ctx.len(), 2, "{ev:?}");
    assert!(ctx[1] >= ctx[0]);
}

#[test]
fn plain_turn() {
    let ev = run_no_ctx("tmux_plain_turn.jsonl");
    assert_eq!(ev.len(), 3, "{ev:?}");
    assert!(
        matches!(&ev[0], HarnessEvent::AssistantText { delta } if delta == "pong\nsecond line")
    );
    assert!(matches!(&ev[1], HarnessEvent::BlockEnd));
    match &ev[2] {
        HarnessEvent::TurnEnd { stop_reason, usage } => {
            assert_eq!(stop_reason, "end_turn");
            assert!(usage.output_tokens > 0);
            assert!(
                usage.cost_usd > 0.0,
                "cost comes from the trailing cost-state line"
            );
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn tool_turn() {
    let ev = run_no_ctx("tmux_tool_turn.jsonl");
    let kinds: Vec<&str> = ev
        .iter()
        .map(|e| match e {
            HarnessEvent::ToolUse { .. } => "tool_use",
            HarnessEvent::ToolResult { .. } => "tool_result",
            HarnessEvent::AssistantText { .. } => "text",
            HarnessEvent::BlockEnd => "block_end",
            HarnessEvent::TurnEnd { .. } => "turn_end",
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert_eq!(
        kinds,
        ["tool_use", "tool_result", "text", "block_end", "turn_end"]
    );
    let HarnessEvent::ToolUse {
        id, name, input, ..
    } = &ev[0]
    else {
        unreachable!()
    };
    assert_eq!(name, "Write");
    assert_eq!(input["file_path"], "/work/slot/hello.txt");
    let HarnessEvent::ToolResult {
        id: rid,
        ok,
        summary,
        ..
    } = &ev[1]
    else {
        unreachable!()
    };
    assert_eq!(rid, id);
    assert!(*ok);
    assert!(summary.starts_with("File created"));
    let HarnessEvent::TurnEnd { usage, .. } = &ev[4] else {
        unreachable!()
    };
    // two API calls (tool_use, then the final answer): usage is summed per message id
    assert_eq!(usage.output_tokens, 91 + 5);
    assert_eq!(usage.input_tokens, 4);
}

#[test]
fn interrupt_is_an_aborted_turn_and_message_blocks_are_not_double_counted() {
    let ev = run("tmux_interrupt.jsonl");
    let texts = ev
        .iter()
        .filter(|e| matches!(e, HarnessEvent::AssistantText { .. }))
        .count();
    assert_eq!(texts, 1, "thinking blocks are skipped: {ev:?}");
    let ends: Vec<_> = ev
        .iter()
        .filter_map(|e| match e {
            HarnessEvent::TurnEnd { stop_reason, usage } => Some((stop_reason, usage)),
            _ => None,
        })
        .collect();
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0].0, "aborted_streaming");
    // thinking line + text line share one message id: counted once
    assert!(ends[0].1.output_tokens > 0);
}

#[test]
fn held_turn_end_is_released_by_flush_or_next_message() {
    let text = fixture("tmux_plain_turn.jsonl");
    let lines: Vec<&str> = text.lines().collect();
    let cut = lines
        .iter()
        .position(|l| l.contains("\"cost-state\""))
        .unwrap();
    let mut p = TranscriptParser::new();
    let mut ev = Vec::new();
    for l in &lines[..cut] {
        ev.extend(p.parse_line(l));
    }
    assert!(!ev.iter().any(|e| matches!(e, HarnessEvent::TurnEnd { .. })));
    let flushed = p.flush();
    assert!(matches!(&flushed[..], [HarnessEvent::TurnEnd { usage, .. }] if usage.cost_usd == 0.0));
    assert!(p.flush().is_empty());
}

#[test]
fn cost_is_a_delta_against_the_baseline() {
    let text = fixture("tmux_plain_turn.jsonl");
    let total = last_cost(&text);
    assert!(total > 0.0);
    let mut p = TranscriptParser::new().with_cost_baseline(total - 0.01);
    let ev: Vec<_> = text.lines().flat_map(|l| p.parse_line(l)).collect();
    let HarnessEvent::TurnEnd { usage, .. } = ev.last().unwrap() else {
        panic!()
    };
    assert!((usage.cost_usd - 0.01).abs() < 1e-9, "{}", usage.cost_usd);
}

#[test]
fn garbage_and_sidechains_are_ignored() {
    let mut p = TranscriptParser::new();
    assert!(p.parse_line("not json").is_empty());
    assert!(p.parse_line("").is_empty());
    let side = r#"{"type":"assistant","isSidechain":true,"message":{"id":"m","content":[{"type":"text","text":"x"}]}}"#;
    assert!(p.parse_line(side).is_empty());
    let api_err = r#"{"type":"assistant","isApiErrorMessage":true,"message":{"id":"m","content":[{"type":"text","text":"rate limited"}]}}"#;
    assert!(
        matches!(&p.parse_line(api_err)[..], [HarnessEvent::Error { message }] if message == "rate limited")
    );
}

/// The on-disk transcript tags a usage limit in camelCase (`apiError`, `apiErrorParams`).
#[test]
fn usage_limit_comes_from_the_api_error_fields() {
    let mut p = TranscriptParser::new();
    let line = r#"{"type":"assistant","isApiErrorMessage":true,"error":"rate_limit","apiErrorStatus":429,"apiError":"usage_limit_reached","apiErrorParams":{"rate_limit_info":{"status":"rejected","resetsAt":1793870400,"rateLimitType":"five_hour"}},"message":{"id":"m","content":[{"type":"text","text":"You've hit your monthly spend limit"}]}}"#;
    let evs = p.parse_line(line);
    assert!(
        matches!(
            &evs[..],
            [HarnessEvent::UsageLimit { resets_at: Some(t) }, HarnessEvent::Error { .. }]
                if t.timestamp() == 1793870400
        ),
        "{evs:?}"
    );
}

#[test]
fn slug_rule() {
    assert_eq!(
        project_slug(Path::new("/nonexistent/a.b/c_d")),
        "-nonexistent-a-b-c-d"
    );
    let p = transcript_path(
        Path::new("/home/u/.claude"),
        Path::new("/nonexistent/x"),
        "abc",
    );
    assert_eq!(
        p,
        Path::new("/home/u/.claude/projects/-nonexistent-x/abc.jsonl")
    );
}

#[test]
fn thinking_blocks_map_to_thinking_events() {
    let mut p = TranscriptParser::new();
    let line = r#"{"type":"assistant","isSidechain":false,"message":{"id":"m1","role":"assistant","stop_reason":null,"content":[{"type":"thinking","thinking":"pondering","signature":"SIG"},{"type":"redacted_thinking","data":"X"},{"type":"thinking","thinking":"","signature":"SIG"}]}}"#;
    let ev = p.parse_line(line);
    assert_eq!(ev.len(), 2, "{ev:?}");
    assert!(matches!(&ev[0], HarnessEvent::Thinking { delta } if delta == "pondering"));
    assert!(matches!(&ev[1], HarnessEvent::Thinking { delta } if delta.is_empty()));
}

#[test]
fn subagent_and_background_bash() {
    use orochi_core::{SubWorkEvent as W, SubWorkKind, SubWorkStatus};
    let ev = run("tmux_subwork.jsonl");
    let subs: Vec<&W> = ev
        .iter()
        .filter_map(|e| match e {
            HarnessEvent::SubWork(w) => Some(w),
            _ => None,
        })
        .collect();
    // Agent (foreground) start, Bash (background) start, Agent ends with its result, Bash ends
    // with the later task-notification.
    assert_eq!(subs.len(), 4, "{subs:?}");
    assert!(
        matches!(subs[0], W::Started { kind: SubWorkKind::Subagent, label, detail: Some(d), backgrounded: false, .. }
        if label == "Read a.txt and report contents" && d == "general-purpose")
    );
    assert!(
        matches!(subs[1], W::Started { kind: SubWorkKind::Background, detail: Some(d), backgrounded: true, .. }
        if d == "sleep 15; echo bgdone")
    );
    assert!(
        matches!(subs[2], W::Ended { id, status: SubWorkStatus::Done } if id.starts_with("toolu_017J"))
    );
    assert!(
        matches!(subs[3], W::Ended { id, status: SubWorkStatus::Done } if id.starts_with("toolu_01DU"))
    );
    // The background launch ack did not end the background task (the Ended came last).
    let pos = |w: &W| {
        ev.iter()
            .position(|e| matches!(e, HarnessEvent::SubWork(x) if x == w))
            .unwrap()
    };
    let bg_result = ev
        .iter()
        .position(
            |e| matches!(e, HarnessEvent::ToolResult { id, .. } if id.starts_with("toolu_01DU")),
        )
        .unwrap();
    assert!(pos(subs[3]) > bg_result);
    // Everything is a top-level (parent-less) call; no sidechain lines in the main file.
    assert!(ev.iter().all(|e| !matches!(
        e,
        HarnessEvent::ToolUse {
            parent: Some(_),
            ..
        }
    )));
}

#[test]
fn effort_is_reported_once_from_the_first_assistant_entry() {
    let ev = run("tmux_tool_turn.jsonl");
    let levels: Vec<&str> = ev
        .iter()
        .filter_map(|e| match e {
            HarnessEvent::Effort { level } => Some(level.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(levels, ["medium"], "{ev:?}");
    // Subwork fixture carries no effort field: nothing is guessed.
    let ev = run("tmux_subwork.jsonl");
    assert!(!ev.iter().any(|e| matches!(e, HarnessEvent::Effort { .. })));
}
