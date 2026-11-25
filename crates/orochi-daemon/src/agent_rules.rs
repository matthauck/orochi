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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blank_text_adds_no_section() {
        assert_eq!(prompt_section("  \n"), None);
        let s = prompt_section("Always run `make lint`.\n").unwrap();
        assert!(s.starts_with("## Repository rules from the user"));
        assert!(s.ends_with("Always run `make lint`."));
    }
}
