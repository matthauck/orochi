//! Edit `[pr_commands]` in `config.toml` from a client (`GET`/`PUT /api/config/pr_commands`).
//!
//! Only these five keys are writable. The file is edited with `toml_edit`, so comments,
//! ordering and every other key stay as they were; then the config is reloaded.

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use orochi_core::config::PrCommandsConfig;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;

/// The writable `[pr_commands]` keys.
pub const PR_COMMAND_KEYS: [&str; 5] =
    ["review", "re_review", "respond", "ci_finished", "conflicts"];

/// `PUT /api/config/pr_commands` body: the keys to change (absent = unchanged).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrCommandsPatch {
    pub review: Option<String>,
    pub re_review: Option<String>,
    pub respond: Option<String>,
    pub ci_finished: Option<String>,
    pub conflicts: Option<String>,
}

impl PrCommandsPatch {
    fn pairs(&self) -> Vec<(&'static str, &str)> {
        [
            ("review", &self.review),
            ("re_review", &self.re_review),
            ("respond", &self.respond),
            ("ci_finished", &self.ci_finished),
            ("conflicts", &self.conflicts),
        ]
        .into_iter()
        .filter_map(|(k, v)| v.as_deref().map(|v| (k, v)))
        .collect()
    }
}

/// The five values as running now, the defaults, and where they are stored.
#[derive(Debug, Clone, Serialize)]
pub struct PrCommandsView {
    pub review: String,
    pub re_review: String,
    pub respond: String,
    pub ci_finished: String,
    pub conflicts: String,
    pub defaults: PrCommandsDefaults,
    /// The config file a `PUT` edits; `null` when the daemon runs without one (then `PUT` is
    /// `409`).
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PrCommandsDefaults {
    pub review: String,
    pub re_review: String,
    pub respond: String,
    pub ci_finished: String,
    pub conflicts: String,
}

fn view_of(c: &PrCommandsConfig, path: Option<&Path>) -> PrCommandsView {
    let d = PrCommandsConfig::default();
    PrCommandsView {
        review: c.review.clone(),
        re_review: c.re_review.clone(),
        respond: c.respond.clone(),
        ci_finished: c.ci_finished.clone(),
        conflicts: c.conflicts.clone(),
        defaults: PrCommandsDefaults {
            review: d.review,
            re_review: d.re_review,
            respond: d.respond,
            ci_finished: d.ci_finished,
            conflicts: d.conflicts,
        },
        path: path.map(|p| p.display().to_string()),
    }
}

/// Set `[pr_commands] <key> = <value>` for each pair in a config file's text, keeping
/// everything else (comments, order, other keys). Creates the table when missing.
pub fn set_pr_commands(text: &str, pairs: &[(&str, &str)]) -> Result<String, String> {
    let mut doc: toml_edit::DocumentMut = text
        .parse()
        .map_err(|e| format!("config.toml does not parse: {e}"))?;
    let entry = doc
        .entry("pr_commands")
        .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()));
    let table = entry
        .as_table_like_mut()
        .ok_or_else(|| "`pr_commands` in config.toml is not a table".to_string())?;
    for (k, v) in pairs {
        match table.get_mut(k) {
            // Keep the key's position and its trailing comment.
            Some(item) if item.is_value() => {
                let decor = item.as_value().map(|v| v.decor().clone());
                let mut nv = toml_edit::Value::from(*v);
                if let Some(d) = decor {
                    *nv.decor_mut() = d;
                }
                *item = toml_edit::Item::Value(nv);
            }
            _ => {
                table.insert(k, toml_edit::value(*v));
            }
        }
    }
    Ok(doc.to_string())
}

/// Write `text` to `path` via a temporary file in the same directory and a rename, keeping the
/// file's permissions (0600 for a new file: it may hold secrets such as a webhook secret).
fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mode = std::fs::metadata(path)
        .map(|m| m.permissions().mode() & 0o777)
        .unwrap_or(0o600);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config.toml".into());
    // A name nobody can plant a file or link at in advance, and `create_new` never opens one
    // that is already there.
    let token = crate::auth::random_token();
    let tmp = dir.join(format!(
        ".{name}.orochi-{}.tmp",
        token.get(..16).unwrap_or(&token)
    ));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&tmp)?;
    f.write_all(text.as_bytes())
        .and_then(|()| f.set_permissions(std::fs::Permissions::from_mode(mode)))
        .and_then(|()| f.sync_all())
        .and_then(|()| std::fs::rename(&tmp, path))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}

impl AppState {
    /// `GET /api/config/pr_commands`.
    pub fn pr_commands_view(&self) -> PrCommandsView {
        let cfg = self.config();
        view_of(&cfg.pr_commands, cfg.source_path.as_deref())
    }

    /// `PUT /api/config/pr_commands`: validate, edit the config file, reload. A failed reload
    /// (the edited file does not validate) restores the old file.
    pub async fn set_pr_commands(
        self: &Arc<Self>,
        patch: PrCommandsPatch,
    ) -> ApiResult<(PrCommandsView, Vec<&'static str>)> {
        let pairs = patch.pairs();
        if pairs.is_empty() {
            return Err(ApiError::BadRequest(format!(
                "nothing to change; send any of: {}",
                PR_COMMAND_KEYS.join(", ")
            )));
        }
        for (k, v) in &pairs {
            crate::rules::check_static_prompt(v)
                .map_err(|e| ApiError::BadRequest(format!("{k}: {e}")))?;
            if v.contains('\n') {
                return Err(ApiError::BadRequest(format!(
                    "{k}: one line only (multi-line prompts belong in rules.toml prompt files)"
                )));
            }
        }
        let path = self.config().source_path.clone().ok_or_else(|| {
            ApiError::Conflict("the daemon was started without a config file to edit".into())
        })?;
        let _g = self.config_write_lock.lock().await;
        let old = match std::fs::read_to_string(&path) {
            Ok(s) => Some(s),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(ApiError::Internal(format!(
                    "reading {}: {e}",
                    path.display()
                )))
            }
        };
        let trimmed: Vec<(&str, &str)> = pairs.iter().map(|(k, v)| (*k, v.trim())).collect();
        let new = set_pr_commands(old.as_deref().unwrap_or(""), &trimmed)
            .map_err(ApiError::BadRequest)?;
        let io = |e: std::io::Error| ApiError::Internal(format!("writing {}: {e}", path.display()));
        write_atomic(&path, &new).map_err(io)?;
        match self.reload_config().await {
            Ok(restart) => {
                self.audit(
                    "pr_commands_set",
                    None,
                    serde_json::json!({ "keys": trimmed.iter().map(|(k, _)| *k).collect::<Vec<_>>() }),
                )
                .await;
                Ok((self.pr_commands_view(), restart))
            }
            Err(e) => {
                match &old {
                    Some(o) => write_atomic(&path, o).map_err(io)?,
                    None => {
                        let _ = std::fs::remove_file(&path);
                    }
                }
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_only_the_given_keys_and_keeps_the_rest() {
        let text = "# my config\nbind = \"127.0.0.1:7878\"  # keep me\n\n[pr_commands]\nreview = \"/review-pr\"  # mine\ndebounce_secs = 30\n\n[rules]\nmax_per_hour = 3\n";
        let out =
            set_pr_commands(text, &[("review", "Review this PR"), ("respond", "/fix")]).unwrap();
        assert!(out.starts_with("# my config\nbind = \"127.0.0.1:7878\"  # keep me\n"));
        assert!(
            out.contains("review = \"Review this PR\"  # mine\n"),
            "{out}"
        );
        assert!(out.contains("debounce_secs = 30"), "{out}");
        assert!(out.contains("respond = \"/fix\""), "{out}");
        assert!(out.contains("[rules]\nmax_per_hour = 3"), "{out}");
        let c = orochi_core::Config::from_toml(&out).unwrap();
        assert_eq!(c.pr_commands.review, "Review this PR");
        assert_eq!(c.pr_commands.respond, "/fix");
        assert_eq!(c.pr_commands.debounce_secs, 30);
        assert_eq!(c.rules.max_per_hour, 3);
    }

    #[test]
    fn creates_the_table_and_escapes_values() {
        let out = set_pr_commands("", &[("ci_finished", "CI \"done\" on this PR")]).unwrap();
        let c = orochi_core::Config::from_toml(&out).unwrap();
        assert_eq!(c.pr_commands.ci_finished, "CI \"done\" on this PR");
        assert!(set_pr_commands("pr_commands = 3", &[("review", "x")]).is_err());
        assert!(set_pr_commands("not toml [", &[("review", "x")]).is_err());
    }

    #[test]
    fn atomic_write_ignores_a_planted_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim");
        std::fs::write(&victim, "keep\n").unwrap();
        let p = dir.path().join("config.toml");
        let planted = dir
            .path()
            .join(format!(".config.toml.orochi-{}.tmp", std::process::id()));
        std::os::unix::fs::symlink(&victim, planted).unwrap();
        write_atomic(&p, "a = 1\n").unwrap();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep\n");
        assert!(std::fs::symlink_metadata(&p).unwrap().is_file());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "a = 1\n");
    }

    #[test]
    fn atomic_write_keeps_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.toml");
        write_atomic(&p, "a = 1\n").unwrap();
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_atomic(&p, "a = 2\n").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "a = 2\n");
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }
}
