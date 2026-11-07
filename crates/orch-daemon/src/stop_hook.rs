//! `orch hook-stop-status`: a Claude Code `Stop` hook that enforces the `orch-status:` line.
//!
//! If the agent's final reply carries no status (see [`orch_core::classify_final_text`]), the hook
//! answers `{"decision":"block","reason":...}`; Claude then continues the same turn and writes the
//! line. Everything here is silent and fail-open: any problem means "allow".
//!
//! Choices: any of the four statuses (`needs_input`, `done`, `blocked`, `waiting`) satisfies the
//! hook. A final line ending in `?` already classifies as `needs_input`, so it is allowed
//! without a nudge. A payload with no assistant text at all (interrupted or tool-only turn) is
//! allowed too: there is nothing to classify. `stop_hook_active` (Claude is already continuing
//! because of a Stop hook) always allows, so the nudge happens at most once per turn.

use serde_json::{json, Value};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Env var orch sets for every session it spawns; the hook is a no-op without it.
pub const SESSION_ENV: &str = "ORCH_SESSION_ID";
/// Marker in the hook command, used to recognise orch's own entry in a settings file.
pub const HOOK_MARKER: &str = "hook-stop-status";

const NUDGE: &str = "Your final reply must end with exactly one last line: \
`orch-status: <needs_input|done|blocked|waiting> — <short reason>` (needs_input = you asked a \
question or want a go-ahead, done = work finished and ready for review, blocked = cannot continue \
without something outside your control, waiting = you did your part and are waiting on something \
external that finishes on its own, such as CI, a reviewer or a deploy). Reply with only that line; do not repeat your answer.";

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

/// The hook's stdout for `payload` (the Stop hook JSON), or `None` to allow silently.
/// `in_orch` is whether this is an orch-managed session; `read_transcript` loads the tail of
/// the transcript file when the payload has no `last_assistant_message`.
pub fn decide(
    payload: &str,
    in_orch: bool,
    read_transcript: impl FnOnce(&Path) -> Option<String>,
) -> Option<String> {
    if !in_orch {
        return None;
    }
    let v: Value = serde_json::from_str(payload).ok()?;
    if v["stop_hook_active"].as_bool() == Some(true) {
        return None;
    }
    let text = match v["last_assistant_message"].as_str() {
        Some(s) if !s.trim().is_empty() => s.to_string(),
        _ => {
            let path = v["transcript_path"].as_str()?;
            last_assistant_text(&read_transcript(Path::new(path))?)?
        }
    };
    if orch_core::classify_final_text(&text).is_some() {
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

/// Entry point for `orch hook-stop-status`: stdin in, decision on stdout, never an error.
pub fn hook_stop_status() {
    let mut payload = String::new();
    if std::io::stdin().read_to_string(&mut payload).is_err() {
        return;
    }
    let in_orch = std::env::var_os(SESSION_ENV).is_some_and(|v| !v.is_empty());
    if let Some(out) = decide(&payload, in_orch, read_tail) {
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
        v["decision"] == "block" && v["reason"].as_str().unwrap().contains("orch-status:")
    }
    fn msg(m: &str) -> String {
        json!({"last_assistant_message": m}).to_string()
    }
    fn assistant(text: &str) -> String {
        json!({"type":"assistant","message":{"content":[{"type":"text","text":text}]}}).to_string()
    }

    #[test]
    fn allows_when_not_in_orch_or_already_active() {
        assert!(decide(&msg("hi"), false, none).is_none());
        let p = json!({"stop_hook_active": true, "last_assistant_message": "hi"}).to_string();
        assert!(decide(&p, true, none).is_none());
    }

    #[test]
    fn explicit_status_line_allows() {
        assert!(decide(&msg("Did it.\norch-status: done — ok"), true, none).is_none());
        assert!(decide(&msg("x\n`orch-status: blocked`"), true, none).is_none());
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
            &msg("x\norch-status: maybe — y"),
            true,
            none
        )));
    }

    #[test]
    fn transcript_fallback() {
        let p = json!({"transcript_path": "/t.jsonl"}).to_string();
        let jsonl = [
            assistant("old\norch-status: done — a"),
            json!({"type":"user","message":{"content":"next"}}).to_string(),
            assistant("Finished."),
            json!({"type":"system","subtype":"x"}).to_string(),
        ]
        .join("\n");
        assert!(is_block(decide(&p, true, |_| Some(jsonl.clone()))));
        let ok = format!("{jsonl}\n{}", assistant("Q?"));
        assert!(decide(&p, true, |_| Some(ok.clone())).is_none());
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
