//! `orochi hook-stop-status`: a Claude Code `Stop` hook that enforces the end-of-turn verdict.
//!
//! The agent ends its final reply with an `orochi-status:` line (see
//! [`orochi_core::classify_final_text`]); sessions started before the line came back may call the
//! `mcp__orochi__set_status` MCP tool instead. If the current turn has neither, the hook answers
//! `{"decision":"block","reason":...}`; Claude then continues the same turn and writes the line.
//! Everything here is silent and fail-open: any problem means "allow".
//!
//! Choices: the current turn is the transcript after the last real user message (tool results
//! are `user` entries too, but carry only `tool_result` blocks); a `set_status` `tool_use` in it
//! allows, so the transcript tail is read even when the payload has `last_assistant_message`
//! (unreadable: fall back to checking that message alone). Any of the four statuses satisfies
//! the line fallback. A final line ending in `?` already classifies as `needs_input`, so it is
//! allowed without a nudge. A payload with no assistant text at all (interrupted or tool-only
//! turn) is allowed too: there is nothing to classify. `stop_hook_active` (Claude is already
//! continuing because of a Stop hook) always allows, so the nudge happens at most once per turn.

use serde_json::{json, Value};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Env var orochi sets for every session it spawns; the hook is a no-op without it.
pub const SESSION_ENV: &str = "OROCHI_SESSION_ID";
/// Marker in the hook command, used to recognise orochi's own entry in a settings file.
pub const HOOK_MARKER: &str = "hook-stop-status";

/// Full name of the MCP tool sessions started before the status line came back report with.
pub const SET_STATUS_TOOL: &str = "mcp__orochi__set_status";

const NUDGE: &str = "Your reply did not end with the status line. If you have not written your \
answer to the user as reply text yet, write it now. Then end with one last line, exactly: \
`orochi-status: <status> — <short reason>` (needs_input = you cannot continue until the \
user answers a question or gives a go-ahead, done = work finished and ready for review, idle = \
nothing pending: you answered or explained something, or handed work off, blocked = cannot continue without \
something outside your control, waiting = you did your part and are waiting on something \
external that finishes on its own, such as CI, a reviewer or a deploy).";

/// Most of a transcript file we look at (its tail).
const TAIL_BYTES: u64 = 1 << 20;

/// Text of the last assistant message that has any text in a transcript JSONL string.
pub fn last_assistant_text(jsonl: &str) -> Option<String> {
    jsonl.lines().rev().find_map(|line| {
        let v: Value = serde_json::from_str(line).ok()?;
        if v["type"] != "assistant" {
            return None;
        }
        let text = match &v["message"]["content"] {
            Value::String(s) => s.clone(),
            Value::Array(blocks) => blocks
                .iter()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => return None,
        };
        (!text.trim().is_empty()).then_some(text)
    })
}

/// Whether a `user` transcript entry is a real user message (text), not a tool result or an
/// injected meta message.
fn is_real_user_message(v: &Value) -> bool {
    if v["type"] != "user" || v["isMeta"].as_bool() == Some(true) {
        return false;
    }
    match &v["message"]["content"] {
        Value::String(s) => !s.trim().is_empty(),
        Value::Array(blocks) => blocks.iter().any(|b| b["type"] != "tool_result"),
        _ => false,
    }
}

/// Whether the current turn (after the last real user message) of a transcript JSONL string
/// contains an assistant call of the `set_status` tool.
pub fn turn_has_set_status(jsonl: &str) -> bool {
    for line in jsonl.lines().rev() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if is_real_user_message(&v) {
            return false;
        }
        if v["type"] == "assistant"
            && v["message"]["content"].as_array().is_some_and(|bs| {
                bs.iter()
                    .any(|b| b["type"] == "tool_use" && b["name"] == SET_STATUS_TOOL)
            })
        {
            return true;
        }
    }
    false
}

/// The hook's stdout for `payload` (the Stop hook JSON), or `None` to allow silently.
/// `in_orochi` is whether this is an orochi-managed session; `read_transcript` loads the tail of
/// the transcript file.
pub fn decide(
    payload: &str,
    in_orochi: bool,
    read_transcript: impl FnOnce(&Path) -> Option<String>,
) -> Option<String> {
    if !in_orochi {
        return None;
    }
    let v: Value = serde_json::from_str(payload).ok()?;
    if v["stop_hook_active"].as_bool() == Some(true) {
        return None;
    }
    let jsonl = v["transcript_path"]
        .as_str()
        .and_then(|p| read_transcript(Path::new(p)));
    if jsonl.as_deref().is_some_and(turn_has_set_status) {
        return None;
    }
    let text = match v["last_assistant_message"].as_str() {
        Some(s) if !s.trim().is_empty() => s.to_string(),
        _ => last_assistant_text(&jsonl?)?,
    };
    if orochi_core::classify_final_text(&text).is_some() {
        return None;
    }
    Some(json!({"decision": "block", "reason": NUDGE}).to_string())
}

/// Read at most the last [`TAIL_BYTES`] of a file (starting on a line boundary).
pub fn read_tail(path: &Path) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let start = len.saturating_sub(TAIL_BYTES);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    let s = String::from_utf8_lossy(&buf).into_owned();
    if start > 0 {
        s.split_once('\n').map(|(_, r)| r.to_string())
    } else {
        Some(s)
    }
}

/// Entry point for `orochi hook-stop-status`: stdin in, decision on stdout, never an error.
pub fn hook_stop_status() {
    let mut payload = String::new();
    if std::io::stdin().read_to_string(&mut payload).is_err() {
        return;
    }
    let in_orochi = std::env::var_os(SESSION_ENV).is_some_and(|v| !v.is_empty());
    if let Some(out) = decide(&payload, in_orochi, read_tail) {
        println!("{out}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: &Path) -> Option<String> {
        None
    }
    fn is_block(out: Option<String>) -> bool {
        let Some(out) = out else { return false };
        let v: Value = serde_json::from_str(&out).unwrap();
        v["decision"] == "block" && v["reason"].as_str().unwrap().contains("orochi-status:")
    }
    fn msg(m: &str) -> String {
        json!({"last_assistant_message": m}).to_string()
    }
    fn assistant(text: &str) -> String {
        json!({"type":"assistant","message":{"content":[{"type":"text","text":text}]}}).to_string()
    }

    #[test]
    fn allows_when_not_in_orochi_or_already_active() {
        assert!(decide(&msg("hi"), false, none).is_none());
        let p = json!({"stop_hook_active": true, "last_assistant_message": "hi"}).to_string();
        assert!(decide(&p, true, none).is_none());
    }

    #[test]
    fn explicit_status_line_allows() {
        assert!(decide(&msg("Did it.\norochi-status: done — ok"), true, none).is_none());
        assert!(decide(&msg("x\n`orochi-status: blocked`"), true, none).is_none());
    }

    #[test]
    fn trailing_question_allows() {
        assert!(decide(&msg("Which one do you want?"), true, none).is_none());
    }

    #[test]
    fn missing_status_blocks() {
        assert!(is_block(decide(&msg("All finished."), true, none)));
        // An unknown status is not a status.
        assert!(is_block(decide(
            &msg("x\norochi-status: maybe — y"),
            true,
            none
        )));
    }

    #[test]
    fn transcript_fallback() {
        let p = json!({"transcript_path": "/t.jsonl"}).to_string();
        let jsonl = [
            assistant("old\norochi-status: done — a"),
            json!({"type":"user","message":{"content":"next"}}).to_string(),
            assistant("Finished."),
            json!({"type":"system","subtype":"x"}).to_string(),
        ]
        .join("\n");
        assert!(is_block(decide(&p, true, |_| Some(jsonl.clone()))));
        let ok = format!("{jsonl}\n{}", assistant("Q?"));
        assert!(decide(&p, true, |_| Some(ok.clone())).is_none());
    }

    fn tool_use(name: &str) -> String {
        json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":name,"input":{}}]}})
            .to_string()
    }
    fn tool_result() -> String {
        json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t","content":"ok"}]}})
            .to_string()
    }
    fn user(text: &str) -> String {
        json!({"type":"user","message":{"content":text}}).to_string()
    }

    #[test]
    fn set_status_tool_call_in_current_turn_allows() {
        let p = json!({"transcript_path": "/t.jsonl", "last_assistant_message": "All finished."})
            .to_string();
        let jsonl = [
            user("go"),
            tool_use("Bash"),
            tool_result(),
            tool_use(SET_STATUS_TOOL),
            tool_result(),
            assistant("All finished."),
        ]
        .join("\n");
        assert!(decide(&p, true, |_| Some(jsonl.clone())).is_none());
    }

    #[test]
    fn set_status_in_a_previous_turn_blocks() {
        let p = json!({"transcript_path": "/t.jsonl", "last_assistant_message": "Finished."})
            .to_string();
        let jsonl = [
            user("first"),
            tool_use(SET_STATUS_TOOL),
            tool_result(),
            assistant("Done."),
            user("second"),
            tool_use("Bash"),
            tool_result(),
            assistant("Finished."),
        ]
        .join("\n");
        assert!(is_block(decide(&p, true, |_| Some(jsonl.clone()))));
        // A user message made of text blocks is a real one too.
        let blocks =
            json!({"type":"user","message":{"content":[{"type":"text","text":"hi"}]}}).to_string();
        let j2 = [tool_use(SET_STATUS_TOOL), blocks, assistant("Finished.")].join("\n");
        assert!(is_block(decide(&p, true, |_| Some(j2.clone()))));
    }

    #[test]
    fn line_still_allows_with_a_transcript_without_the_tool() {
        let p = json!({"transcript_path": "/t.jsonl",
            "last_assistant_message": "Did it.\norochi-status: done — ok"})
        .to_string();
        let jsonl = [user("go"), assistant("Did it.\norochi-status: done — ok")].join("\n");
        assert!(decide(&p, true, |_| Some(jsonl.clone())).is_none());
    }

    #[test]
    fn unreadable_transcript_falls_back_to_the_message() {
        let p = json!({"transcript_path": "/t.jsonl", "last_assistant_message": "Finished."})
            .to_string();
        assert!(is_block(decide(&p, true, none)));
    }

    #[test]
    fn bad_input_allows() {
        assert!(decide("not json", true, none).is_none());
        assert!(decide("{}", true, none).is_none());
        assert!(decide(r#"{"transcript_path":"/nope"}"#, true, none).is_none());
        let empty = json!({"transcript_path": "/t", "last_assistant_message": " "}).to_string();
        assert!(decide(&empty, true, |_| Some("garbage\n{}".into())).is_none());
    }

    #[test]
    fn last_text_skips_tool_only_messages() {
        let j = [
            assistant("hello"),
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"x"}]}})
                .to_string(),
        ]
        .join("\n");
        assert_eq!(last_assistant_text(&j).as_deref(), Some("hello"));
    }

    #[test]
    fn read_tail_reads_file_and_missing_is_none() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("t.jsonl");
        std::fs::write(&p, "a\nb\n").unwrap();
        assert_eq!(read_tail(&p).as_deref(), Some("a\nb\n"));
        assert!(read_tail(&d.path().join("missing")).is_none());
    }
}
