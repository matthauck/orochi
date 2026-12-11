//! Pre-accept Claude Code's workspace trust for orochi-managed slots.
//!
//! `claude -p` never shows the trust dialog; in an untrusted workspace it ignores the project's
//! `.claude/settings.json` permissions (and warns on stderr). A slot is a worktree orochi made
//! from a clone it manages, so it is trusted the way the tmux adapter accepts the dialog: by
//! setting `projects[<root>].hasTrustDialogAccepted` in Claude's global config
//! (`$CLAUDE_CONFIG_DIR/.claude.json`, else `~/.claude.json`).
//!
//! Claude keys a worktree's trust by its main repository's root: the parent of the git common
//! dir when that is `.git`, else the common dir itself (a bare `.bare` clone). The slot path is
//! trusted too. The file is only rewritten when a key is missing, atomically (temp file and
//! rename, keeping its mode), so a running claude rarely races it; a lost write is redone at
//! the next launch.

use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

/// Claude's global config file for a child with this environment (`env` first, then ours).
pub fn claude_json_path(env: &[(String, String)]) -> Option<PathBuf> {
    let get = |k: &str| {
        env.iter()
            .rev()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.clone())
            .or_else(|| std::env::var(k).ok())
            .filter(|v| !v.is_empty())
    };
    if let Some(d) = get("CLAUDE_CONFIG_DIR") {
        return Some(PathBuf::from(d).join(".claude.json"));
    }
    get("HOME").map(|h| PathBuf::from(h).join(".claude.json"))
}

/// The paths Claude checks trust for when started in `cwd`: the main repository root (see the
/// module docs) and `cwd` itself.
pub fn trust_roots(cwd: &Path) -> Vec<PathBuf> {
    let mut out = vec![cwd.to_path_buf()];
    // Same as `orochi_git::SAFE_GIT_ARGS`: no repo fsmonitor or hooks (this crate does not
    // depend on orochi-git).
    let common = std::process::Command::new("git")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .current_dir(cwd)
        .stderr(std::process::Stdio::null())
        .output();
    if let Ok(o) = common {
        let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
        if o.status.success() && !s.is_empty() {
            let dir = PathBuf::from(s);
            let root = if dir.file_name().is_some_and(|n| n == ".git") {
                dir.parent().map(Path::to_path_buf).unwrap_or(dir)
            } else {
                dir
            };
            if !out.contains(&root) {
                out.push(root);
            }
        }
    }
    out
}

/// Set `projects[p].hasTrustDialogAccepted = true` for each of `paths` in `doc`; true if
/// anything changed. `None` if `doc` is not an object (left alone).
pub fn mark_trusted(doc: &mut Value, paths: &[PathBuf]) -> Option<bool> {
    let root = doc.as_object_mut()?;
    let projects = root
        .entry("projects")
        .or_insert_with(|| Value::Object(Map::new()));
    let projects = projects.as_object_mut()?;
    let mut changed = false;
    for p in paths {
        let key = p.display().to_string();
        let entry = projects.entry(key).or_insert_with(|| json!({}));
        let Some(e) = entry.as_object_mut() else {
            continue;
        };
        if e.get("hasTrustDialogAccepted") != Some(&Value::Bool(true)) {
            e.insert("hasTrustDialogAccepted".into(), Value::Bool(true));
            changed = true;
        }
    }
    Some(changed)
}

/// Make sure `file` marks `paths` trusted. A missing file is created; an unreadable or
/// non-JSON one is left alone (an error).
pub fn ensure_trusted(file: &Path, paths: &[PathBuf]) -> std::io::Result<bool> {
    use std::io::{Error, ErrorKind};
    let (mut doc, mode) = match std::fs::read(file) {
        Ok(b) => {
            let v: Value = serde_json::from_slice(&b)
                .map_err(|e| Error::new(ErrorKind::InvalidData, e.to_string()))?;
            let mode = {
                use std::os::unix::fs::PermissionsExt;
                std::fs::metadata(file)?.permissions().mode() & 0o7777
            };
            (v, mode)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => (json!({}), 0o600),
        Err(e) => return Err(e),
    };
    match mark_trusted(&mut doc, paths) {
        Some(true) => {}
        Some(false) => return Ok(false),
        None => {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "not a JSON object".to_string(),
            ))
        }
    }
    let bytes = serde_json::to_vec_pretty(&doc).map_err(|e| Error::other(e.to_string()))?;
    let dir = file.parent().unwrap_or(Path::new("."));
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| ".claude.json".into());
    let tmp = dir.join(format!(".{name}.orochi-{}.tmp", std::process::id()));
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(mode)
            .open(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
    }
    if let Err(e) = std::fs::rename(&tmp, file) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(true)
}

/// [`trust_roots`] + [`ensure_trusted`] off the async runtime; failures are logged, never fatal.
pub async fn trust_workspace(cwd: PathBuf, env: Vec<(String, String)>) {
    let Some(file) = claude_json_path(&env) else {
        return;
    };
    let res = tokio::task::spawn_blocking(move || {
        let roots = trust_roots(&cwd);
        ensure_trusted(&file, &roots).map(|changed| (changed, roots, file))
    })
    .await;
    match res {
        Ok(Ok((true, roots, file))) => {
            tracing::info!(file = %file.display(), ?roots, "marked the workspace trusted for claude")
        }
        Ok(Ok(_)) => {}
        Ok(Err(e)) => tracing::warn!(error = %e, "could not mark the workspace trusted for claude"),
        Err(e) => tracing::warn!(error = %e, "trusting the workspace panicked"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    }

    #[test]
    fn config_path_prefers_claude_config_dir() {
        let env = vec![
            ("HOME".to_string(), "/h".to_string()),
            ("CLAUDE_CONFIG_DIR".to_string(), "/c".to_string()),
        ];
        assert_eq!(claude_json_path(&env), Some("/c/.claude.json".into()));
        let env = vec![
            ("HOME".to_string(), "/h".to_string()),
            ("CLAUDE_CONFIG_DIR".to_string(), String::new()),
        ];
        // An empty override in the child's env falls through (to ours or HOME).
        let p = claude_json_path(&env).unwrap();
        assert!(p.ends_with(".claude.json"));
    }

    #[test]
    fn marks_missing_keys_and_keeps_the_rest() {
        let mut doc = json!({"numStartups": 3, "projects": {
            "/a": {"hasTrustDialogAccepted": true, "allowedTools": ["x"]},
            "/b": {"history": [1]},
        }});
        let paths = vec![
            PathBuf::from("/a"),
            PathBuf::from("/b"),
            PathBuf::from("/c"),
        ];
        assert_eq!(mark_trusted(&mut doc, &paths), Some(true));
        assert_eq!(doc["numStartups"], 3);
        assert_eq!(doc["projects"]["/a"]["allowedTools"][0], "x");
        assert_eq!(doc["projects"]["/b"]["history"][0], 1);
        for p in ["/a", "/b", "/c"] {
            assert_eq!(doc["projects"][p]["hasTrustDialogAccepted"], true);
        }
        assert_eq!(mark_trusted(&mut doc, &paths), Some(false));
        assert_eq!(mark_trusted(&mut json!([1]), &paths), None);
    }

    #[test]
    fn rewrites_only_when_needed_and_never_clobbers_bad_json() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join(".claude.json");
        let paths = vec![PathBuf::from("/x")];
        // Missing file: created, private.
        assert!(ensure_trusted(&f, &paths).unwrap());
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&f).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        assert!(!ensure_trusted(&f, &paths).unwrap());
        std::fs::write(&f, b"{not json").unwrap();
        assert!(ensure_trusted(&f, &paths).is_err());
        assert_eq!(std::fs::read(&f).unwrap(), b"{not json");
        // No temp files left behind.
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(names.len(), 1);
    }

    #[test]
    fn a_bare_clone_worktree_is_keyed_by_the_bare_dir() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let src = root.join("src");
        std::fs::create_dir(&src).unwrap();
        git(&src, &["init", "-q", "-b", "main"]);
        git(
            &src,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "x",
            ],
        );
        // A plain repo: its root.
        assert_eq!(trust_roots(&src), vec![src.clone()]);
        // A bare clone with a worktree: the worktree and the bare dir.
        let bare = root.join("clone").join(".bare");
        git(
            &root,
            &[
                "clone",
                "-q",
                "--bare",
                src.to_str().unwrap(),
                bare.to_str().unwrap(),
            ],
        );
        let wt = root.join("clone").join("wt");
        git(
            &bare,
            &["worktree", "add", "-q", wt.to_str().unwrap(), "main"],
        );
        assert_eq!(trust_roots(&wt), vec![wt.clone(), bare.clone()]);
        // Not a repo: just the dir.
        let plain = root.join("plain");
        std::fs::create_dir(&plain).unwrap();
        assert_eq!(trust_roots(&plain), vec![plain.clone()]);
    }
}
