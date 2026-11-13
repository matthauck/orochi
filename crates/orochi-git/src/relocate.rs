//! Moving a whole repo layout (`.bare/` + `wt/*`) to another directory.
//!
//! The caller renames the directory; afterwards the absolute links between the bare repo and
//! its linked worktrees (`<wt>/.git` -> `.bare/worktrees/<n>`, `.bare/worktrees/<n>/gitdir` ->
//! `<wt>/.git`) point at the old place. [`repair_worktrees`] fixes both directions.

use crate::cmd::run;
use crate::error::Result;
use std::path::{Path, PathBuf};

/// The linked worktrees git has registered in `bare` (`worktrees/*/gitdir`), as worktree
/// directories, whether or not they exist. A relative `gitdir` (`worktree.useRelativePaths`) is
/// resolved against its `worktrees/<n>` directory. No git process.
pub fn registered_worktrees(bare: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(bare.join("worktrees")) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = rd
        .flatten()
        .filter_map(|e| {
            let meta = e.path();
            let text = std::fs::read_to_string(meta.join("gitdir")).ok()?;
            let p = PathBuf::from(text.trim());
            let p = if p.is_absolute() { p } else { meta.join(p) };
            // `<wt>/.git` -> `<wt>`.
            Some(match p.file_name() {
                Some(n) if n == ".git" => p.parent().map(Path::to_path_buf).unwrap_or(p),
                _ => p,
            })
        })
        .collect();
    out.sort();
    out
}

/// `path` re-rooted from `from` to `to` when it lies under `from` (or under its canonical form,
/// since git may record resolved paths: macOS `/var` is `/private/var`).
pub fn rebase_path(path: &Path, from: &Path, to: &Path) -> Option<PathBuf> {
    if let Ok(rest) = path.strip_prefix(from) {
        return Some(to.join(rest));
    }
    let canon = std::fs::canonicalize(from).ok()?;
    path.strip_prefix(&canon).ok().map(|rest| to.join(rest))
}

/// `git worktree repair <paths>` run in `bare`: after the bare repo and its worktrees were
/// moved, re-link each worktree at its new path in both directions. `paths` that do not exist
/// are skipped (git would fail on them).
pub async fn repair_worktrees(bare: &Path, paths: &[PathBuf]) -> Result<()> {
    let existing: Vec<String> = paths
        .iter()
        .filter(|p| p.exists())
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let mut args = vec!["worktree", "repair"];
    args.extend(existing.iter().map(String::as_str));
    run(bare, &args).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebase_path_re_roots_only_paths_under_from() {
        let from = Path::new("/nonexistent-orochi/a/b");
        let to = Path::new("/nonexistent-orochi/c");
        assert_eq!(
            rebase_path(Path::new("/nonexistent-orochi/a/b/wt/00"), from, to),
            Some(PathBuf::from("/nonexistent-orochi/c/wt/00"))
        );
        assert_eq!(
            rebase_path(Path::new("/nonexistent-orochi/a/bc/wt/00"), from, to),
            None
        );
    }

    #[test]
    fn registered_worktrees_reads_gitdir_files() {
        let tmp = tempfile::tempdir().unwrap();
        let bare = tmp.path().join(".bare");
        let meta = bare.join("worktrees").join("00");
        std::fs::create_dir_all(&meta).unwrap();
        std::fs::write(meta.join("gitdir"), "/x/wt/00/.git\n").unwrap();
        let rel = bare.join("worktrees").join("01");
        std::fs::create_dir_all(&rel).unwrap();
        std::fs::write(rel.join("gitdir"), "../../../wt/01/.git\n").unwrap();
        let got = registered_worktrees(&bare);
        assert_eq!(got.len(), 2);
        assert!(got.contains(&PathBuf::from("/x/wt/00")));
        assert!(got.contains(&rel.join("../../../wt/01")));
    }
}
