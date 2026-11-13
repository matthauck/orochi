//! `!` shell commands: the user runs a command in a task's worktree from the message box. The
//! run is a transcript entry (`type: "shell_run"`) that the agent never sees unless the user
//! sends it ("Send to agent" puts [`send_text`] into the message box).

use crate::ids::ShellRunId;
use crate::Timestamp;
use serde::{Deserialize, Serialize};

/// Output kept per run by default (`[shell] max_output_bytes`).
pub const DEFAULT_OUTPUT_LIMIT: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellStatus {
    Running,
    /// The command finished on its own (`exit_code`, or `signal` when a signal ended it).
    Exited,
    /// Stopped by the user (or by the daemon shutting down / the task going away).
    Killed,
    /// Killed after `[shell] timeout_secs`.
    TimedOut,
}

impl ShellStatus {
    pub fn is_running(self) -> bool {
        self == ShellStatus::Running
    }
}

/// One `!` command run (transcript entry fields of `type: "shell_run"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShellRun {
    pub run_id: ShellRunId,
    pub command: String,
    /// Directory it ran in (the task's worktree).
    pub cwd: String,
    pub status: ShellStatus,
    pub started_at: Timestamp,
    #[serde(default)]
    pub finished_at: Option<Timestamp>,
    /// Exit code when the command exited normally.
    #[serde(default)]
    pub exit_code: Option<i32>,
    /// Signal number when a signal ended it.
    #[serde(default)]
    pub signal: Option<i32>,
    /// stdout and stderr interleaved as written. Capped: past the limit the head and tail are
    /// kept with a `… N bytes omitted …` line between them.
    #[serde(default)]
    pub output: String,
    /// Bytes of output written in all (UTF-8, including omitted ones).
    #[serde(default)]
    pub output_bytes: u64,
    /// Bytes left out of `output`.
    #[serde(default)]
    pub omitted_bytes: u64,
}

/// The line put where output was left out.
pub fn omitted_marker(n: u64) -> String {
    format!("\n… {n} bytes omitted …\n")
}

/// Largest index `<= i` that is a char boundary of `s`.
fn floor_boundary(s: &str, i: usize) -> usize {
    let mut i = i.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Smallest index `>= i` that is a char boundary of `s`.
pub fn ceil_boundary(s: &str, i: usize) -> usize {
    let mut i = i.min(s.len());
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

impl ShellRun {
    /// Apply a live `shell_output` chunk (`offset` = output bytes before `data`). A chunk the
    /// run already has is ignored; a gap (data the daemon or this client skipped) becomes an
    /// omitted marker. Keeps `output` within about `limit` bytes the way the daemon does.
    pub fn apply_chunk(&mut self, offset: u64, data: &str, output_bytes: u64, limit: usize) {
        if !self.status.is_running() || output_bytes <= self.output_bytes {
            return;
        }
        if offset < self.output_bytes {
            return; // overlaps what we have: the final entry will settle it
        }
        let gap = offset - self.output_bytes;
        if gap > 0 {
            self.output.push_str(&omitted_marker(gap));
            self.omitted_bytes += gap;
        }
        self.output.push_str(data);
        self.output_bytes = output_bytes;
        self.recap(limit);
    }

    /// Cut the middle of `output` once it is over twice `limit`: keep the head (up to the first
    /// marker, at most half the limit) and the last half of the limit.
    fn recap(&mut self, limit: usize) {
        if self.output.len() <= limit.saturating_mul(2) {
            return;
        }
        let half = (limit / 2).max(1);
        let head_end = match self.output.find("\n… ") {
            Some(i) if i <= half => i,
            _ => floor_boundary(&self.output, half),
        };
        let tail_start = ceil_boundary(&self.output, self.output.len() - half);
        if tail_start <= head_end {
            return;
        }
        let dropped = &self.output[head_end..tail_start];
        // Markers already in the dropped middle stand for bytes counted in omitted_bytes.
        let shown_dropped = strip_markers(dropped);
        let head = self.output[..head_end].to_string();
        let tail = self.output[tail_start..].to_string();
        self.omitted_bytes += shown_dropped as u64;
        let mut out = head;
        out.push_str(&omitted_marker(self.omitted_bytes));
        out.push_str(&tail);
        self.output = out;
    }
}

/// Bytes of real output in `s` (its text minus omitted markers).
fn strip_markers(s: &str) -> usize {
    let mut n = s.len();
    let mut rest = s;
    while let Some(i) = rest.find("\n… ") {
        let after = &rest[i + "\n… ".len()..];
        match after.find(" bytes omitted …\n") {
            Some(j) if after[..j].bytes().all(|b| b.is_ascii_digit()) && j > 0 => {
                let m = "\n… ".len() + j + " bytes omitted …\n".len();
                n -= m;
                rest = &rest[i + m..];
            }
            _ => rest = &rest[i + 1..],
        }
    }
    n
}

/// Accumulates a command's raw output: decodes UTF-8 across chunk boundaries (invalid bytes
/// become U+FFFD) and keeps the first and last `limit / 2` bytes.
#[derive(Debug, Clone)]
pub struct OutputBuffer {
    head_cap: usize,
    tail_cap: usize,
    head: String,
    /// Grows to twice `tail_cap` before being trimmed (amortized).
    tail: String,
    /// Once anything went to `tail`, nothing more goes to `head` (keeps the order).
    head_closed: bool,
    total: u64,
    /// An incomplete UTF-8 sequence at the end of the last chunk.
    pending: Vec<u8>,
}

impl OutputBuffer {
    pub fn new(limit: usize) -> Self {
        let limit = limit.max(2);
        Self {
            head_cap: limit / 2,
            tail_cap: limit - limit / 2,
            head: String::new(),
            tail: String::new(),
            head_closed: false,
            total: 0,
            pending: Vec::new(),
        }
    }

    /// Add raw bytes; returns the text decoded from them (what to stream to clients).
    pub fn push_bytes(&mut self, bytes: &[u8]) -> String {
        let mut buf = std::mem::take(&mut self.pending);
        buf.extend_from_slice(bytes);
        let mut out = String::new();
        let mut rest: &[u8] = &buf;
        loop {
            match std::str::from_utf8(rest) {
                Ok(s) => {
                    out.push_str(s);
                    break;
                }
                Err(e) => {
                    let (ok, bad) = rest.split_at(e.valid_up_to());
                    out.push_str(std::str::from_utf8(ok).unwrap_or_default());
                    match e.error_len() {
                        Some(n) => {
                            out.push('\u{FFFD}');
                            rest = &bad[n..];
                        }
                        None => {
                            self.pending = bad.to_vec();
                            break;
                        }
                    }
                }
            }
        }
        self.push_str(&out);
        out
    }

    /// Flush an incomplete trailing sequence (end of output); returns its text.
    pub fn finish(&mut self) -> String {
        if self.pending.is_empty() {
            return String::new();
        }
        self.pending.clear();
        let s = "\u{FFFD}".to_string();
        self.push_str(&s);
        s
    }

    fn push_str(&mut self, s: &str) {
        self.total += s.len() as u64;
        let mut s = s;
        if !self.head_closed {
            let room = self.head_cap - self.head.len();
            if s.len() <= room {
                self.head.push_str(s);
                return;
            }
            let cut = floor_boundary(s, room);
            self.head.push_str(&s[..cut]);
            self.head_closed = true;
            s = &s[cut..];
        }
        self.tail.push_str(s);
        if self.tail.len() > self.tail_cap * 2 {
            let start = ceil_boundary(&self.tail, self.tail.len() - self.tail_cap);
            self.tail.drain(..start);
        }
    }

    /// Bytes of output so far.
    pub fn total(&self) -> u64 {
        self.total
    }

    fn shown_tail(&self) -> &str {
        let start = if self.tail.len() > self.tail_cap {
            ceil_boundary(&self.tail, self.tail.len() - self.tail_cap)
        } else {
            0
        };
        &self.tail[start..]
    }

    /// Bytes not in [`render`](Self::render).
    pub fn omitted(&self) -> u64 {
        self.total - (self.head.len() + self.shown_tail().len()) as u64
    }

    /// The kept output: head, a marker when bytes were omitted, tail.
    pub fn render(&self) -> String {
        let omitted = self.omitted();
        let tail = self.shown_tail();
        let mut out = String::with_capacity(self.head.len() + tail.len() + 40);
        out.push_str(&self.head);
        if omitted > 0 {
            out.push_str(&omitted_marker(omitted));
        }
        out.push_str(tail);
        out
    }
}

/// How a finished run ended, for humans: `exit 0`, `exit 3`, `killed`, `timed out`,
/// `signal 9`, `running`.
pub fn status_text(run: &ShellRun) -> String {
    match run.status {
        ShellStatus::Running => "running".into(),
        ShellStatus::Killed => "killed".into(),
        ShellStatus::TimedOut => "timed out".into(),
        ShellStatus::Exited => match (run.exit_code, run.signal) {
            (Some(c), _) => format!("exit {c}"),
            (None, Some(s)) => format!("signal {s}"),
            (None, None) => "exited".into(),
        },
    }
}

/// What "Send to agent" puts in the message: a fenced block with `$ <command>`, the output and
/// how it ended. The fence is longer than any backtick run inside.
pub fn send_text(run: &ShellRun) -> String {
    let body = run.output.trim_end_matches(['\n', '\r']);
    let mut longest = 0;
    let mut cur = 0;
    for c in body.chars().chain(run.command.chars()) {
        if c == '`' {
            cur += 1;
            longest = longest.max(cur);
        } else {
            cur = 0;
        }
    }
    let fence = "`".repeat((longest + 1).max(3));
    let mut out = format!("{fence}console\n$ {}\n", run.command);
    if !body.is_empty() {
        out.push_str(body);
        out.push('\n');
    }
    out.push_str(&format!("[{}]\n{fence}", status_text(run)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(output: &str) -> ShellRun {
        ShellRun {
            run_id: ShellRunId::from("R1"),
            command: "echo hi".into(),
            cwd: "/w".into(),
            status: ShellStatus::Running,
            started_at: crate::now(),
            finished_at: None,
            exit_code: None,
            signal: None,
            output: output.into(),
            output_bytes: output.len() as u64,
            omitted_bytes: 0,
        }
    }

    #[test]
    fn json_shape() {
        let r = run("hi\n");
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["status"], "running");
        assert_eq!(v["run_id"], "R1");
        assert!(v["exit_code"].is_null());
        let back: ShellRun = serde_json::from_value(v).unwrap();
        assert_eq!(back, r);
    }

    #[test]
    fn buffer_keeps_head_and_tail() {
        let mut b = OutputBuffer::new(10);
        b.push_bytes(b"abc");
        assert_eq!((b.render(), b.omitted()), ("abc".to_string(), 0));
        b.push_bytes(b"defgh");
        b.push_bytes(b"ijklmnopqrstuvwxyz");
        assert_eq!(b.total(), 26);
        assert_eq!(b.omitted(), 16);
        assert_eq!(b.render(), format!("abcde{}vwxyz", omitted_marker(16)));
        // Many more small pushes keep it bounded and in order.
        for _ in 0..100 {
            b.push_bytes(b"0123456789");
        }
        assert_eq!(b.render(), format!("abcde{}56789", omitted_marker(1016)));
    }

    #[test]
    fn buffer_decodes_utf8_across_chunks() {
        let mut b = OutputBuffer::new(1000);
        let s = "héllo ✓".as_bytes();
        let (a, c) = s.split_at(2); // inside 'é'
        assert_eq!(b.push_bytes(a), "h");
        assert_eq!(b.push_bytes(c), "éllo ✓");
        assert_eq!(b.push_bytes(&[0xff, b'x']), "\u{FFFD}x");
        assert_eq!(b.push_bytes(&[0xe2, 0x9c]), "");
        assert_eq!(b.finish(), "\u{FFFD}");
        assert_eq!(b.render(), "héllo ✓\u{FFFD}x\u{FFFD}");
    }

    #[test]
    fn buffer_head_respects_char_boundaries() {
        let mut b = OutputBuffer::new(6);
        b.push_bytes("ééééé".as_bytes()); // 10 bytes; head and tail caps 3 -> one 'é' each
        assert_eq!(b.render(), format!("é{}é", omitted_marker(6)));
    }

    #[test]
    fn chunks_append_skip_duplicates_and_mark_gaps() {
        let mut r = run("ab");
        r.apply_chunk(0, "ab", 2, 100); // already have it
        assert_eq!(r.output, "ab");
        r.apply_chunk(2, "cd", 4, 100);
        assert_eq!((r.output.as_str(), r.output_bytes), ("abcd", 4));
        r.apply_chunk(10, "xy", 12, 100);
        assert_eq!(r.output, format!("abcd{}xy", omitted_marker(6)));
        assert_eq!((r.output_bytes, r.omitted_bytes), (12, 6));
        r.status = ShellStatus::Exited;
        r.apply_chunk(12, "zz", 14, 100);
        assert_eq!(r.output_bytes, 12);
    }

    #[test]
    fn chunks_are_capped_like_the_daemon() {
        let mut r = run("");
        let mut off = 0u64;
        for _ in 0..50 {
            r.apply_chunk(off, "0123456789", off + 10, 20);
            off += 10;
        }
        assert!(r.output.len() <= 40 + 40, "{}", r.output);
        assert!(r.output.starts_with("0123456789"));
        assert!(r.output.ends_with("789"));
        let shown = r.output.len() - omitted_marker(r.omitted_bytes).len();
        assert_eq!(shown as u64 + r.omitted_bytes, 500);
    }

    #[test]
    fn send_text_fences_and_status() {
        let mut r = run("hi\nerr\n");
        r.command = "echo hi; echo err >&2; exit 3".into();
        r.status = ShellStatus::Exited;
        r.exit_code = Some(3);
        assert_eq!(
            send_text(&r),
            "```console\n$ echo hi; echo err >&2; exit 3\nhi\nerr\n[exit 3]\n```"
        );
        r.output = "a ```` b".into();
        r.status = ShellStatus::TimedOut;
        assert!(send_text(&r).starts_with("`````console\n"));
        assert!(send_text(&r).ends_with("[timed out]\n`````"));
        r.output.clear();
        r.status = ShellStatus::Killed;
        assert_eq!(
            send_text(&r),
            "```console\n$ echo hi; echo err >&2; exit 3\n[killed]\n```"
        );
    }
}
