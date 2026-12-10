//! The repo's own skills and slash commands for sessions that start at the clone root.
//!
//! Claude Code reads project skills (`.claude/skills/*/SKILL.md`) and commands
//! (`.claude/commands/**/*.md`) once, at startup, from the directory the session starts in, and
//! does not look again after `EnterWorktree`. A plain task starts at the clone root, which is
//! not a checkout, so it never saw the repo's skills. orochi links each top-level entry of
//! `wt/main/.claude/skills` and `wt/main/.claude/commands` into the root's `.claude/` (relative
//! symlinks, so a moved clone keeps working), so a session gets the default branch's skills.
//! A skill only on the task's own branch is still not loaded.
//!
//! Only orochi's own links (those pointing into `wt/main/.claude/<kind>/`) are ever changed or
//! removed; a real file or another link the user put there is left alone and wins over the
//! repo's entry of the same name.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const KINDS: [&str; 2] = ["skills", "commands"];

/// Bring `<root>/.claude/{skills,commands}` in line with `wt/main`. Best effort: failures are
/// logged, never fatal.
pub(crate) fn sync(root: &Path) {
    let main = orochi_git::main_path(&root.join("wt"));
    let Ok(main_rel) = main.strip_prefix(root) else {
        return;
    };
    for kind in KINDS {
        if let Err(e) = sync_kind(root, main_rel, kind) {
            tracing::warn!(root = %root.display(), kind, error = %e,
                "could not link the repo's skills at the clone root");
        }
    }
}

fn sync_kind(root: &Path, main_rel: &Path, kind: &str) -> std::io::Result<()> {
    let src = root.join(main_rel).join(".claude").join(kind);
    let dst = root.join(".claude").join(kind);
    // From `<root>/.claude/<kind>/<name>`, `../..` is the root.
    let prefix = Path::new("../..").join(main_rel).join(".claude").join(kind);
    let wanted: BTreeSet<String> = match std::fs::read_dir(&src) {
        Ok(rd) => rd
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| !n.starts_with('.'))
            .collect(),
        Err(_) => BTreeSet::new(),
    };
    // Drop our links that no longer match an entry in wt/main.
    if let Ok(rd) = std::fs::read_dir(&dst) {
        for e in rd.flatten() {
            let path = e.path();
            let Some(target) = own_link(&path, &prefix) else {
                continue;
            };
            let name = e.file_name().into_string().unwrap_or_default();
            if !wanted.contains(&name) || target != prefix.join(&name) {
                std::fs::remove_file(&path)?;
            }
        }
    }
    if wanted.is_empty() {
        // Leave nothing behind: an empty folder orochi made goes too (a user's own stays).
        let _ = std::fs::remove_dir(&dst);
        return Ok(());
    }
    std::fs::create_dir_all(&dst)?;
    for name in wanted {
        let link = dst.join(&name);
        if std::fs::symlink_metadata(&link).is_ok() {
            continue; // ours and current, or the user's own
        }
        symlink(&prefix.join(&name), &link)?;
    }
    Ok(())
}

/// The target of `path` when it is a link orochi made (pointing below `prefix`).
fn own_link(path: &Path, prefix: &Path) -> Option<PathBuf> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_symlink() {
        return None;
    }
    let target = std::fs::read_link(path).ok()?;
    target.starts_with(prefix).then_some(target)
}

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(not(unix))]
fn symlink(_target: &Path, _link: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn skill(root: &Path, name: &str) {
        let d = root.join("wt/main/.claude/skills").join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("SKILL.md"), "---\nname: x\n---\n").unwrap();
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.file_name().into_string().unwrap())
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }

    #[test]
    fn links_main_skills_and_commands_at_the_root() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        skill(root, "deploy");
        skill(root, ".hidden");
        let cmds = root.join("wt/main/.claude/commands/ops");
        std::fs::create_dir_all(&cmds).unwrap();
        std::fs::write(cmds.join("restart.md"), "hi").unwrap();

        sync(root);

        assert_eq!(names(&root.join(".claude/skills")), vec!["deploy"]);
        let link = root.join(".claude/skills/deploy");
        assert_eq!(
            std::fs::read_link(&link).unwrap(),
            Path::new("../../wt/main/.claude/skills/deploy")
        );
        assert!(link.join("SKILL.md").is_file());
        assert!(root.join(".claude/commands/ops/restart.md").is_file());

        // Idempotent.
        sync(root);
        assert_eq!(names(&root.join(".claude/skills")), vec!["deploy"]);
    }

    #[test]
    fn removes_stale_links_and_keeps_the_users_own() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        skill(root, "deploy");
        skill(root, "mine");
        let own = root.join(".claude/skills/mine");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("SKILL.md"), "user").unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        symlink(elsewhere.path(), &root.join(".claude/skills/linked")).unwrap();

        sync(root);
        assert_eq!(
            names(&root.join(".claude/skills")),
            vec!["deploy", "linked", "mine"]
        );
        assert_eq!(
            std::fs::read_to_string(own.join("SKILL.md")).unwrap(),
            "user"
        );

        std::fs::remove_dir_all(root.join("wt/main/.claude/skills/deploy")).unwrap();
        sync(root);
        assert_eq!(names(&root.join(".claude/skills")), vec!["linked", "mine"]);
    }

    #[test]
    fn nothing_to_link_leaves_no_folder() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        skill(root, "deploy");
        sync(root);
        std::fs::remove_dir_all(root.join("wt/main/.claude/skills")).unwrap();
        sync(root);
        assert!(!root.join(".claude/skills").exists());
        assert!(!root.join(".claude/commands").exists());
    }
}
