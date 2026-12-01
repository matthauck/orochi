//! Output of the agent's background jobs (backgrounded Bash): claude writes it to a file and names
//! that file in the job's launch ack (the harness reports it as `SubWorkEvent::OutputFile`). While
//! the job runs the daemon follows the file and publishes what is new as `background_output`
//! events; `GET /api/tasks/:id/activity/:subwork_id/output` gives the tail at any time.

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use orochi_core::{Event, TaskId};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

/// Most bytes one event carries; a burst beyond it keeps its newest part (clients show a skip).
const MAX_CHUNK: u64 = 64 * 1024;
/// Most bytes the output endpoint returns (the end of the file).
pub const MAX_TAIL: u64 = 256 * 1024;
const POLL: Duration = Duration::from_millis(300);

/// What a read gave: `data` is the text of bytes `offset..offset + consumed`.
#[derive(Debug, PartialEq)]
pub struct Chunk {
    pub offset: u64,
    pub consumed: u64,
    pub data: String,
}

/// Read `path` from `from` to its end, at most `max` bytes (the newest ones when there are more).
/// Starting past `from` skips UTF-8 continuation bytes; an incomplete character at the end is left
/// for the next read unless `last`. Invalid UTF-8 becomes U+FFFD.
pub async fn read_from(path: &Path, from: u64, max: u64, last: bool) -> std::io::Result<Chunk> {
    let mut f = tokio::fs::File::open(path).await?;
    let len = f.metadata().await?.len();
    // The file shrank (rewritten): start over.
    let from = if len < from { 0 } else { from };
    let start = from.max(len.saturating_sub(max));
    f.seek(std::io::SeekFrom::Start(start)).await?;
    let mut buf = Vec::with_capacity((len - start) as usize);
    f.take(len - start).read_to_end(&mut buf).await?;
    let mut lead = 0;
    if start > from {
        while lead < buf.len() && lead < 3 && (buf[lead] & 0xC0) == 0x80 {
            lead += 1;
        }
    }
    let body = &buf[lead..];
    let keep = if last {
        body.len()
    } else {
        complete_utf8_len(body)
    };
    Ok(Chunk {
        offset: start + lead as u64,
        consumed: keep as u64,
        data: String::from_utf8_lossy(&body[..keep]).into_owned(),
    })
}

/// Length of `b` without a trailing incomplete UTF-8 sequence.
fn complete_utf8_len(b: &[u8]) -> usize {
    let n = b.len();
    for back in 1..=3.min(n) {
        let c = b[n - back];
        if c & 0xC0 == 0x80 {
            continue; // continuation byte: look further back for the lead
        }
        let need = match c {
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF7 => 4,
            _ => return n,
        };
        return if back < need { n - back } else { n };
    }
    n
}

impl AppState {
    /// Follow a background job's output file while the job runs, publishing new output.
    pub fn follow_background_output(self: &Arc<Self>, task_id: TaskId, id: String, path: PathBuf) {
        let state = self.clone();
        tokio::spawn(async move {
            let mut at = 0u64;
            loop {
                let running = state.store.with_subwork(&task_id, |t| t.is_running(&id));
                match read_from(&path, at, MAX_CHUNK, !running).await {
                    Ok(c) if c.consumed > 0 || c.offset != at => {
                        at = c.offset + c.consumed;
                        if !c.data.is_empty() {
                            state.publish(Event::BackgroundOutput {
                                task_id: task_id.clone(),
                                id: id.clone(),
                                offset: c.offset,
                                data: c.data,
                                output_bytes: at,
                            });
                        }
                    }
                    Ok(_) => {}
                    // Not created yet, or already cleaned up: keep waiting while the job runs.
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => {
                        tracing::debug!(%task_id, %id, error = %e, "background output read failed");
                        return;
                    }
                }
                if !running {
                    return;
                }
                tokio::time::sleep(POLL).await;
            }
        });
    }

    /// The end of a background job's output (`GET /api/tasks/:id/activity/:subwork_id/output`).
    pub async fn background_output(
        &self,
        task_id: &TaskId,
        id: &str,
    ) -> ApiResult<serde_json::Value> {
        let (path, running) = self.store.with_subwork(task_id, |t| {
            (t.output_file(id).map(Path::to_path_buf), t.is_running(id))
        });
        let path = path.ok_or_else(|| {
            ApiError::NotFound(format!("no output recorded for background job {id}"))
        })?;
        match read_from(&path, 0, MAX_TAIL, !running).await {
            Ok(c) => Ok(serde_json::json!({
                "offset": c.offset,
                "data": c.data,
                "output_bytes": c.offset + c.consumed,
                "running": running,
            })),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(ApiError::NotFound(
                "the job's output file is gone".to_string(),
            )),
            Err(e) => Err(ApiError::Internal(format!("read output: {e}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reads_new_bytes_and_keeps_characters_whole() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("b1.output");
        // "é" is 2 bytes: the first read ends inside it.
        let mut bytes = b"ab".to_vec();
        bytes.push(0xC3);
        std::fs::write(&p, &bytes).unwrap();
        let c = read_from(&p, 0, MAX_CHUNK, false).await.unwrap();
        assert_eq!((c.offset, c.consumed, c.data.as_str()), (0, 2, "ab"));
        bytes.extend_from_slice(&[0xA9, b'!']);
        std::fs::write(&p, &bytes).unwrap();
        let c = read_from(&p, 2, MAX_CHUNK, false).await.unwrap();
        assert_eq!((c.offset, c.consumed, c.data.as_str()), (2, 3, "é!"));
        let c = read_from(&p, 5, MAX_CHUNK, false).await.unwrap();
        assert_eq!((c.consumed, c.data.as_str()), (0, ""));
    }

    #[tokio::test]
    async fn a_burst_keeps_its_newest_part_and_starts_on_a_character() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("b1.output");
        // 10 bytes: "x", then "é" (2 bytes) straddling the cut, then 7 "y".
        let mut bytes = b"x".to_vec();
        bytes.extend_from_slice("é".as_bytes());
        bytes.extend_from_slice(b"yyyyyyy");
        std::fs::write(&p, &bytes).unwrap();
        // Room for the last 8 bytes: the cut lands on é's second byte, which is skipped.
        let c = read_from(&p, 0, 8, false).await.unwrap();
        assert_eq!((c.offset, c.consumed, c.data.as_str()), (3, 7, "yyyyyyy"));
    }

    #[tokio::test]
    async fn the_last_read_takes_everything() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("b1.output");
        std::fs::write(&p, [b'a', 0xE2, 0x82]).unwrap();
        let c = read_from(&p, 0, MAX_CHUNK, true).await.unwrap();
        assert_eq!(c.consumed, 3);
        assert!(c.data.starts_with('a'));
    }

    #[test]
    fn complete_utf8_prefix() {
        assert_eq!(complete_utf8_len(b"abc"), 3);
        assert_eq!(complete_utf8_len("é".as_bytes()), 2);
        assert_eq!(complete_utf8_len(&[b'a', 0xE2, 0x82]), 1);
        assert_eq!(complete_utf8_len(&[0xF0, 0x9F, 0x98]), 0);
        assert_eq!(complete_utf8_len(&[0xF0, 0x9F, 0x98, 0x80]), 4);
    }
}
