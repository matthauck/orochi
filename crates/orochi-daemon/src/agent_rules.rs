//! Per-repo agent rules: my own extra instructions for every agent working in a repo, kept by
//! orochi (not in the repo's git) at `<clone root>/.orochi/AGENTS.md` and edited in the repos
//! view (`GET`/`PUT /api/repos/:id/agent-rules`) or any editor. They are appended to each
//! session's system prompt when it starts or resumes, so an edit reaches the next session, not
//! one already running. The agent reads them with the `get_repo_rules` MCP tool and changes them
//! with `set_repo_rules` (asks permission), which must name the `revision` it read: a write
//! against rules that changed since is refused, so it never overwrites text it has not seen.

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use orochi_core::Repo;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

/// Serialises read-check-write of the rules files (the user and agents may write at once).
static WRITE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Revision of a rules text: the first 12 hex digits of its SHA-256 (`""` has one too).
pub fn revision(text: &str) -> String {
    let d = Sha256::digest(text.as_bytes());
    d.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// Largest rules file accepted.
pub const MAX_BYTES: usize = 64 * 1024;

pub fn rules_path(repo: &Repo) -> PathBuf {
    repo.root_path.join(".orochi").join("AGENTS.md")
}

/// The rules text, `""` when there is none.
pub async fn read_rules(repo: &Repo) -> String {
    match tokio::fs::read_to_string(rules_path(repo)).await {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            tracing::warn!(repo = %repo.id, error = %e, "reading the repo's agent rules failed");
            String::new()
        }
    }
}

/// Replace the rules; blank text removes the file.
async fn write_rules(repo: &Repo, text: &str) -> ApiResult<()> {
    if text.len() > MAX_BYTES {
        return Err(ApiError::BadRequest(format!(
            "agent rules are limited to {} KiB",
            MAX_BYTES / 1024
        )));
    }
    let path = rules_path(repo);
    if text.trim().is_empty() {
        return match tokio::fs::remove_file(&path).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(ApiError::internal(e)),
        };
    }
    if let Some(dir) = path.parent() {
        tokio::fs::create_dir_all(dir)
            .await
            .map_err(ApiError::internal)?;
    }
    let tmp = path.with_extension("md.tmp");
    let mut body = text.trim_end().to_string();
    body.push('\n');
    tokio::fs::write(&tmp, body)
        .await
        .map_err(ApiError::internal)?;
    tokio::fs::rename(&tmp, &path)
        .await
        .map_err(ApiError::internal)
}

pub async fn rules_json(repo: &Repo) -> ApiResult<Value> {
    let text = read_rules(repo).await;
    Ok(json!({"revision": revision(&text), "text": text, "path": rules_path(repo)}))
}

impl AppState {
    /// Replace `repo`'s rules (blank removes them) if they are still at `expected` (`None`: no
    /// check). `by` = `user` / `agent`, for the audit log. Returns [`rules_json`].
    pub(crate) async fn set_agent_rules(
        &self,
        repo: &Repo,
        text: &str,
        expected: Option<&str>,
        by: &str,
    ) -> ApiResult<Value> {
        {
            let _guard = WRITE_LOCK.lock().await;
            if let Some(want) = expected {
                let now = revision(&read_rules(repo).await);
                if want.trim() != now {
                    return Err(ApiError::Conflict(format!(
                        "the rules changed since revision {want} (now {now}); read them again \
                         and apply your change to the current text"
                    )));
                }
            }
            write_rules(repo, text).await?;
        }
        self.audit(
            "agent_rules_changed",
            Some(repo.id.as_str()),
            json!({"bytes": text.trim().len(), "by": by}),
        )
        .await;
        rules_json(repo).await
    }
}

/// The system prompt section for `text`, `None` when blank.
pub fn prompt_section(text: &str) -> Option<String> {
    let t = text.trim();
    (!t.is_empty()).then(|| {
        format!(
            "## Repository rules from the user\n\nThe user set these rules for every agent \
             working in this repository (kept by orochi, outside the repo). Follow them like \
             the repo's own CLAUDE.md / AGENTS.md:\n\n{t}"
        )
    })
}

/// The most of one `CLAUDE.md` file a Codex prompt carries.
const CLAUDE_MD_MAX_BYTES: usize = 32 * 1024;

/// The instruction files Claude Code loads by itself and Codex never sees, as a section of a
/// Codex session's developer instructions: the user's `<home>/.claude/CLAUDE.md`, and
/// `CLAUDE.md` / `CLAUDE.local.md` of the clone root and, when the session works in one, of its
/// slot (`slot`; `None` for an untrusted checkout, which is someone else's code). Missing files
/// are skipped, a file whose text repeats an earlier one is too, each is cut at
/// [`CLAUDE_MD_MAX_BYTES`]. `None` when no file has text. Read at every start or resume.
pub async fn claude_md_section(
    home: Option<&std::path::Path>,
    root: &std::path::Path,
    slot: Option<&std::path::Path>,
) -> Option<String> {
    let mut paths: Vec<PathBuf> = Vec::new();
    if let Some(h) = home {
        paths.push(h.join(".claude").join("CLAUDE.md"));
    }
    for dir in std::iter::once(root).chain(slot) {
        for name in ["CLAUDE.md", "CLAUDE.local.md"] {
            paths.push(dir.join(name));
        }
    }
    let mut seen: Vec<String> = Vec::new();
    let mut out = String::new();
    for p in paths {
        let Ok(text) = tokio::fs::read(&p).await else {
            continue;
        };
        let mut text = String::from_utf8_lossy(&text).trim().to_string();
        if text.is_empty() || seen.contains(&text) {
            continue;
        }
        seen.push(text.clone());
        if text.len() > CLAUDE_MD_MAX_BYTES {
            let mut cut = CLAUDE_MD_MAX_BYTES;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text.truncate(cut);
            text.push_str("\n[truncated: the file is longer; read it for the rest]");
        }
        out.push_str(&format!("\n### {}\n\n{text}\n", p.display()));
    }
    (!out.is_empty()).then(|| {
        format!(
            "## Instructions from the user's CLAUDE.md files (follow them like AGENTS.md)\n\n\
             Claude Code loads these files by itself; you do not, so they are given here.{out}"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn claude_md_files_are_listed_deduplicated_and_skipped_when_missing() {
        let t = tempfile::tempdir().unwrap();
        let (home, root, slot) = (
            t.path().join("h"),
            t.path().join("r"),
            t.path().join("r/wt/00"),
        );
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::create_dir_all(&slot).unwrap();
        // No file at all.
        assert_eq!(
            claude_md_section(Some(&home), &root, Some(&slot)).await,
            None
        );
        std::fs::write(home.join(".claude/CLAUDE.md"), "be kind\n").unwrap();
        std::fs::write(root.join("CLAUDE.md"), "repo rules").unwrap();
        std::fs::write(root.join("CLAUDE.local.md"), "never touch org X").unwrap();
        // The slot's copy of the committed file is the same text: listed once.
        std::fs::write(slot.join("CLAUDE.md"), "repo rules\n").unwrap();
        std::fs::write(slot.join("CLAUDE.local.md"), "slot only").unwrap();
        let s = claude_md_section(Some(&home), &root, Some(&slot))
            .await
            .unwrap();
        assert!(s.starts_with("## Instructions from the user's CLAUDE.md files"));
        for want in ["be kind", "never touch org X", "slot only"] {
            assert!(s.contains(want), "{want}");
        }
        assert_eq!(s.matches("repo rules").count(), 1);
        assert!(s.contains(&format!("### {}", root.join("CLAUDE.md").display())));
        // An untrusted checkout: its files are not given, the clone root's and the user's are.
        let s = claude_md_section(Some(&home), &root, None).await.unwrap();
        assert!(s.contains("never touch org X") && s.contains("be kind"));
        assert!(!s.contains("slot only"));
        // No home: only the repo's.
        let s = claude_md_section(None, &root, None).await.unwrap();
        assert!(!s.contains("be kind"));
    }

    #[tokio::test]
    async fn a_long_file_is_cut_with_a_note() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(
            t.path().join("CLAUDE.md"),
            "x".repeat(CLAUDE_MD_MAX_BYTES + 10),
        )
        .unwrap();
        let s = claude_md_section(None, t.path(), None).await.unwrap();
        assert!(s.contains("[truncated"));
        assert!(s.len() < CLAUDE_MD_MAX_BYTES + 400);
    }

    #[test]
    fn a_blank_text_adds_no_section() {
        assert_eq!(prompt_section("  \n"), None);
        let s = prompt_section("Always run `make lint`.\n").unwrap();
        assert!(s.starts_with("## Repository rules from the user"));
        assert!(s.ends_with("Always run `make lint`."));
    }
}
