//! Structured diffs (shape matches `GET /api/tasks/:id/diff` in docs/api.md).

use crate::cmd::{run, run_bytes};
use crate::error::{GitError, Result};
use crate::snapshot::snapshot_tree;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// One side of a diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffSide {
    /// Any commit-ish (base sha, snapshot commit, `refs/orochi/<task>/<n>`...).
    Commit(String),
    /// The slot's current working tree, including untracked non-ignored files.
    Live,
}

impl DiffSide {
    pub fn commit(s: impl Into<String>) -> Self {
        DiffSide::Commit(s.into())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineKind {
    Add,
    Del,
    Ctx,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: LineKind,
    /// Line number on the old side (`None` for additions).
    pub old: Option<u32>,
    /// Line number on the new side (`None` for deletions).
    pub new: Option<u32>,
    /// Line text without trailing newline.
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hunk {
    pub old_start: u32,
    pub old_lines: u32,
    pub new_start: u32,
    pub new_lines: u32,
    /// Text after the second `@@` (function context); may be empty.
    pub header: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiff {
    /// Path on the new side (old path for deletions).
    pub path: String,
    /// Set only for renames.
    pub old_path: Option<String>,
    pub status: FileStatus,
    pub language: Option<String>,
    pub binary: bool,
    pub additions: u32,
    pub deletions: u32,
    /// Empty for binary files.
    pub hunks: Vec<Hunk>,
}

pub use orochi_core::DiffStats;

/// `from_commit`/`to_commit`/`stats`/`files` of the api.md diff response; the daemon adds
/// `task_id` and the symbolic `from`/`to` labels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diff {
    /// Resolved commit of the left side (a tree id if the left side was `Live`).
    pub from_commit: String,
    /// Resolved commit of the right side; `None` for the live working tree.
    pub to_commit: Option<String>,
    pub stats: DiffStats,
    pub files: Vec<FileDiff>,
}

/// Diff two sides in the given slot (or any repo dir that has the objects).
pub async fn diff(slot: &Path, from: &DiffSide, to: &DiffSide) -> Result<Diff> {
    let (from_spec, from_commit) = resolve(slot, from).await?;
    let (to_spec, to_commit) = resolve(slot, to).await?;
    let to_commit = match to {
        DiffSide::Live => None,
        DiffSide::Commit(_) => Some(to_commit),
    };
    let common = [
        "-c",
        "core.quotePath=false",
        "diff",
        "--patience",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "-M",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--unified=3",
    ];
    let mut raw_args = common.to_vec();
    raw_args.extend(["--name-status", "-z", &from_spec, &to_spec]);
    let raw = run_bytes(slot, &raw_args, &[]).await?;
    let mut patch_args = common.to_vec();
    patch_args.extend(["--patch", &from_spec, &to_spec]);
    let patch = run_bytes(slot, &patch_args, &[]).await?;
    let files = build_files(&raw, &String::from_utf8_lossy(&patch))?;
    let stats = DiffStats {
        files: files.len() as u32,
        additions: files.iter().map(|f| f.additions).sum(),
        deletions: files.iter().map(|f| f.deletions).sum(),
    };
    Ok(Diff {
        from_commit,
        to_commit,
        stats,
        files,
    })
}

/// Returns (tree-ish to hand to `git diff`, display id).
/// Lines `start..=end` (1-based, clamped) of `path` on one diff side, plus the file's total line
/// count. `path` must be relative and stay inside the tree. A missing file is an empty file.
pub async fn file_lines(
    dir: &Path,
    side: &DiffSide,
    path: &str,
    start: u32,
    end: u32,
) -> Result<(Vec<String>, u32)> {
    use std::path::Component;
    let rel = Path::new(path);
    if path.is_empty()
        || path.contains('\0')
        || rel.components().any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(GitError::Parse(format!("bad path {path:?}")));
    }
    let bytes = match side {
        DiffSide::Live => {
            let full = dir.join(rel);
            // Refuse symlinks that leave the worktree.
            match (
                tokio::fs::canonicalize(&full).await,
                tokio::fs::canonicalize(dir).await,
            ) {
                (Ok(f), Ok(d)) if f.starts_with(&d) => {
                    check_size(tokio::fs::metadata(&f).await?.len(), path)?;
                    tokio::fs::read(&f).await?
                }
                (Ok(_), _) => return Err(GitError::Parse(format!("bad path {path:?}"))),
                _ => Vec::new(),
            }
        }
        DiffSide::Commit(c) => {
            let spec = format!("{c}:{path}");
            match run(dir, &["cat-file", "-s", &spec]).await {
                Ok(size) => {
                    check_size(size.trim().parse().unwrap_or(u64::MAX), path)?;
                    run_bytes(dir, &["show", &spec], &[])
                        .await
                        .unwrap_or_default()
                }
                // Not in that commit (an added or deleted file's other side).
                Err(_) => Vec::new(),
            }
        }
    };
    let text = String::from_utf8_lossy(&bytes);
    let all: Vec<&str> = text.lines().collect();
    let total = all.len() as u32;
    let start = start.max(1);
    let lines = if start > total || end < start {
        Vec::new()
    } else {
        all[(start - 1) as usize..end.min(total) as usize]
            .iter()
            .map(|l| (*l).to_string())
            .collect()
    };
    Ok((lines, total))
}

/// Largest file [`file_lines`] reads (the whole file is loaded to count its lines).
pub const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

fn check_size(len: u64, path: &str) -> Result<()> {
    if len > MAX_FILE_BYTES {
        return Err(GitError::Parse(format!(
            "{path} is too large to show ({len} bytes, limit {MAX_FILE_BYTES})"
        )));
    }
    Ok(())
}

async fn resolve(slot: &Path, side: &DiffSide) -> Result<(String, String)> {
    match side {
        DiffSide::Live => {
            let t = snapshot_tree(slot).await?;
            Ok((t.clone(), t))
        }
        DiffSide::Commit(c) => {
            let sha = run(slot, &["rev-parse", "--verify", &format!("{c}^{{commit}}")]).await?;
            Ok((sha.clone(), sha))
        }
    }
}

struct RawEntry {
    status: FileStatus,
    path: String,
    old_path: Option<String>,
}

fn parse_name_status_z(raw: &[u8]) -> Result<Vec<RawEntry>> {
    let mut toks = raw
        .split(|b| *b == 0)
        .map(|t| String::from_utf8_lossy(t).into_owned());
    let mut out = Vec::new();
    while let Some(meta) = toks.next() {
        if meta.is_empty() {
            continue;
        }
        let code = meta
            .chars()
            .next()
            .ok_or_else(|| GitError::Parse("empty name-status code".into()))?;
        let mut next = || {
            toks.next()
                .ok_or_else(|| GitError::Parse("truncated raw diff".into()))
        };
        out.push(match code {
            'A' => RawEntry {
                status: FileStatus::Added,
                path: next()?,
                old_path: None,
            },
            'D' => RawEntry {
                status: FileStatus::Deleted,
                path: next()?,
                old_path: None,
            },
            'R' | 'C' => {
                let old = next()?;
                let new = next()?;
                RawEntry {
                    status: if code == 'R' {
                        FileStatus::Renamed
                    } else {
                        FileStatus::Added
                    },
                    path: new,
                    old_path: if code == 'R' { Some(old) } else { None },
                }
            }
            _ => RawEntry {
                status: FileStatus::Modified,
                path: next()?,
                old_path: None,
            },
        });
    }
    Ok(out)
}

#[derive(Default)]
struct ParsedFile {
    binary: bool,
    hunks: Vec<Hunk>,
}

fn parse_hunk_header(line: &str) -> Option<Hunk> {
    // @@ -a[,b] +c[,d] @@ header
    let rest = line.strip_prefix("@@ -")?;
    let (ranges, header) = rest.split_once(" @@")?;
    let (old, new) = ranges.split_once(" +")?;
    let range = |s: &str| -> Option<(u32, u32)> {
        match s.split_once(',') {
            Some((a, b)) => Some((a.parse().ok()?, b.parse().ok()?)),
            None => Some((s.parse().ok()?, 1)),
        }
    };
    let (old_start, old_lines) = range(old)?;
    let (new_start, new_lines) = range(new)?;
    Some(Hunk {
        old_start,
        old_lines,
        new_start,
        new_lines,
        header: header.trim().to_string(),
        lines: vec![],
    })
}

/// Split a unified patch (as produced by `git diff --patch`) into per-file hunks, in order.
fn parse_patch(patch: &str) -> Vec<ParsedFile> {
    let mut files: Vec<ParsedFile> = Vec::new();
    let mut old_no = 0u32;
    let mut new_no = 0u32;
    for line in patch.split('\n') {
        // Content lines always start with ' ', '+', '-' or '\', so these markers are unambiguous.
        if line.starts_with("diff --git ") {
            files.push(ParsedFile::default());
            continue;
        }
        let Some(f) = files.last_mut() else { continue };
        if line.starts_with("@@ ") {
            if let Some(h) = parse_hunk_header(line) {
                old_no = h.old_start;
                new_no = h.new_start;
                f.hunks.push(h);
            }
            continue;
        }
        if let Some(h) = f.hunks.last_mut() {
            let mk = |kind, old, new, text: &str| DiffLine {
                kind,
                old,
                new,
                text: text.to_string(),
            };
            if let Some(t) = line.strip_prefix('+') {
                h.lines.push(mk(LineKind::Add, None, Some(new_no), t));
                new_no += 1;
            } else if let Some(t) = line.strip_prefix('-') {
                h.lines.push(mk(LineKind::Del, Some(old_no), None, t));
                old_no += 1;
            } else if let Some(t) = line.strip_prefix(' ') {
                h.lines
                    .push(mk(LineKind::Ctx, Some(old_no), Some(new_no), t));
                old_no += 1;
                new_no += 1;
            }
            // "\ No newline at end of file" and anything else: skipped.
        } else if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
            f.binary = true;
        }
    }
    files
}

/// A [`FileDiff`] from a forge-supplied per-file patch (hunks only, no `diff --git` header, as
/// GitHub's `pulls/:n/files` returns). `None` means the forge withheld the patch (binary or
/// too large): the file is reported as `binary` without hunks. Counts come from the hunks
/// when there are any, else from the forge's numbers.
pub fn file_diff_from_patch(
    path: &str,
    old_path: Option<&str>,
    status: FileStatus,
    patch: Option<&str>,
    additions: u32,
    deletions: u32,
) -> FileDiff {
    let (hunks, binary) = match patch.filter(|p| !p.is_empty()) {
        Some(p) => {
            let framed = format!("diff --git a/{path} b/{path}\n{p}");
            let hunks = parse_patch(&framed)
                .into_iter()
                .next()
                .map(|f| f.hunks)
                .unwrap_or_default();
            (hunks, false)
        }
        None => (Vec::new(), additions + deletions > 0),
    };
    let count = |k: LineKind| {
        hunks
            .iter()
            .flat_map(|h| &h.lines)
            .filter(|l| l.kind == k)
            .count() as u32
    };
    let (add, del) = if hunks.is_empty() {
        (additions, deletions)
    } else {
        (count(LineKind::Add), count(LineKind::Del))
    };
    FileDiff {
        language: language_for(path),
        additions: add,
        deletions: del,
        path: path.to_string(),
        old_path: old_path.map(str::to_string),
        status,
        binary,
        hunks,
    }
}

fn build_files(raw: &[u8], patch: &str) -> Result<Vec<FileDiff>> {
    let entries = parse_name_status_z(raw)?;
    let parsed = parse_patch(patch);
    if entries.len() != parsed.len() {
        return Err(GitError::Parse(format!(
            "raw/patch mismatch: {} vs {} files",
            entries.len(),
            parsed.len()
        )));
    }
    Ok(entries
        .into_iter()
        .zip(parsed)
        .map(|(e, p)| {
            let count = |k: LineKind| {
                p.hunks
                    .iter()
                    .flat_map(|h| &h.lines)
                    .filter(|l| l.kind == k)
                    .count() as u32
            };
            FileDiff {
                language: language_for(&e.path),
                additions: count(LineKind::Add),
                deletions: count(LineKind::Del),
                path: e.path,
                old_path: e.old_path,
                status: e.status,
                binary: p.binary,
                hunks: p.hunks,
            }
        })
        .collect())
}

/// Lowercase language hint from a path, for client-side highlighting.
pub fn language_for(path: &str) -> Option<String> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let lower = name.to_ascii_lowercase();
    let by_name = match lower.as_str() {
        "dockerfile" => Some("dockerfile"),
        "makefile" | "gnumakefile" => Some("makefile"),
        _ => None,
    };
    if let Some(l) = by_name {
        return Some(l.into());
    }
    let ext = lower.rsplit_once('.')?.1;
    let l = match ext {
        "rs" => "rust",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "jsx",
        "svelte" => "svelte",
        "md" | "markdown" => "markdown",
        "toml" => "toml",
        "json" | "jsonc" => "json",
        "yml" | "yaml" => "yaml",
        "py" => "python",
        "go" => "go",
        "sh" | "bash" | "zsh" => "shell",
        "html" | "htm" => "html",
        "css" => "css",
        "scss" => "scss",
        "sql" => "sql",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" => "cpp",
        "java" => "java",
        "kt" => "kotlin",
        "swift" => "swift",
        "rb" => "ruby",
        "lua" => "lua",
        "xml" => "xml",
        _ => return None,
    };
    Some(l.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hunk_header() {
        let h = parse_hunk_header("@@ -10,7 +10,14 @@ fn main() {").unwrap();
        assert_eq!(
            (h.old_start, h.old_lines, h.new_start, h.new_lines),
            (10, 7, 10, 14)
        );
        assert_eq!(h.header, "fn main() {");
        let h = parse_hunk_header("@@ -0,0 +1 @@").unwrap();
        assert_eq!((h.new_start, h.new_lines), (1, 1));
        assert_eq!(h.header, "");
    }

    #[test]
    fn forge_patch_to_file_diff() {
        let p = "@@ -1,3 +1,3 @@ fn a\n x\n-y\n+z\n w\n@@ -10 +10,2 @@\n k\n+n";
        let f = file_diff_from_patch("src/a.rs", None, FileStatus::Modified, Some(p), 9, 9);
        assert_eq!((f.additions, f.deletions, f.binary), (2, 1, false));
        assert_eq!(f.hunks.len(), 2);
        assert_eq!(f.hunks[0].header, "fn a");
        assert_eq!(f.hunks[1].lines[1].new, Some(11));
        assert_eq!(f.language.as_deref(), Some("rust"));
        // Withheld patch: counts come from the forge and the file is marked binary.
        let b = file_diff_from_patch("img.png", None, FileStatus::Added, None, 0, 0);
        assert!(!b.binary && b.hunks.is_empty());
        let big = file_diff_from_patch("big.json", None, FileStatus::Modified, None, 5000, 10);
        assert!(big.binary);
        assert_eq!((big.additions, big.deletions), (5000, 10));
    }

    #[test]
    fn patch_lines() {
        let p = "diff --git a/x b/x\nindex 1..2 100644\n--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@ ctx\n a\n-b\n+c\n\\ No newline at end of file\n";
        let f = parse_patch(p);
        assert_eq!(f.len(), 1);
        let l = &f[0].hunks[0].lines;
        assert_eq!(l.len(), 3);
        assert_eq!(
            (l[1].kind, l[1].old, l[1].new),
            (LineKind::Del, Some(2), None)
        );
        assert_eq!(
            (l[2].kind, l[2].old, l[2].new),
            (LineKind::Add, None, Some(2))
        );
    }

    #[test]
    fn languages() {
        assert_eq!(language_for("src/lib.rs").as_deref(), Some("rust"));
        assert_eq!(language_for("a/App.svelte").as_deref(), Some("svelte"));
        assert_eq!(language_for("Makefile").as_deref(), Some("makefile"));
        assert_eq!(language_for("LICENSE"), None);
    }

    #[test]
    fn json_shape() {
        let l = DiffLine {
            kind: LineKind::Add,
            old: None,
            new: Some(1),
            text: "x".into(),
        };
        assert_eq!(
            serde_json::to_string(&l).unwrap(),
            r#"{"kind":"add","old":null,"new":1,"text":"x"}"#
        );
    }
}
