//! Daemon-supplied text on its way to the terminal. A title, a path or an error message can hold
//! any character, and control characters drive the terminal (escape sequences, overwritten or
//! forged lines). Human-readable output passes such text through here; `--json` output does not,
//! and stays exact. (The TUI needs no equivalent: ratatui drops control characters.)

use serde_json::Value;

/// `s` for a place inside one line of output: every control character (C0, DEL, C1, newlines
/// included) becomes U+FFFD.
pub fn line(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { '\u{FFFD}' } else { c })
        .collect()
}

/// Like [`line`], for a message that may span lines: newlines and tabs stay.
pub fn block(s: &str) -> String {
    s.replace("\r\n", "\n")
        .chars()
        .map(|c| match c {
            '\n' | '\t' => c,
            c if c.is_control() => '\u{FFFD}',
            c => c,
        })
        .collect()
}

/// [`line`] of a JSON field, or `or` when it is not a string.
pub fn field(v: &Value, or: &str) -> String {
    line(v.as_str().unwrap_or(or))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_characters_are_replaced() {
        let s = "a\x1b[31mb\x07c\x08d\re\nf\tg\x7fh\u{9b}i \u{e9}\u{1F600}";
        assert_eq!(
            line(s),
            "a\u{FFFD}[31mb\u{FFFD}c\u{FFFD}d\u{FFFD}e\u{FFFD}f\u{FFFD}g\u{FFFD}h\u{FFFD}i \u{e9}\u{1F600}"
        );
        assert_eq!(block("a\r\nb\tc\rd\x1b"), "a\nb\tc\u{FFFD}d\u{FFFD}");
        assert_eq!(field(&Value::from("x\x1b"), "?"), "x\u{FFFD}");
        assert_eq!(field(&Value::Null, "?"), "?");
    }
}
