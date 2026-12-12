//! File-edit tool inputs as small diffs (mirrors `web/src/lib/editpreview.ts`): Claude's
//! `Edit` / `MultiEdit` / `Write` and Codex's `Edit` with `changes: [{path, kind, diff}]`.

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Hunk {
    pub del: Vec<String>,
    pub add: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Edit,
    Write,
    Add,
    Delete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEdit {
    pub file: String,
    pub kind: Kind,
    pub moved_to: Option<String>,
    pub hunks: Vec<Hunk>,
}

impl FileEdit {
    pub fn added(&self) -> usize {
        self.hunks.iter().map(|h| h.add.len()).sum()
    }
    pub fn removed(&self) -> usize {
        self.hunks.iter().map(|h| h.del.len()).sum()
    }
}

fn lines(s: &str) -> Vec<String> {
    if s.is_empty() {
        return vec![];
    }
    s.strip_suffix('\n')
        .unwrap_or(s)
        .split('\n')
        .map(String::from)
        .collect()
}

/// Hunks of a unified diff: `-`/`+` runs; context lines and headers are dropped.
pub fn parse_unified(diff: &str) -> Vec<Hunk> {
    let mut hunks = Vec::new();
    let mut cur: Option<Hunk> = None;
    let mut seen_hunk = false;
    let mut close = |cur: &mut Option<Hunk>| {
        if let Some(h) = cur.take() {
            if !h.del.is_empty() || !h.add.is_empty() {
                hunks.push(h);
            }
        }
    };
    for l in diff.split('\n') {
        if l.starts_with("@@") {
            close(&mut cur);
            seen_hunk = true;
        } else if !seen_hunk
            && [
                "diff ",
                "index ",
                "--- ",
                "+++ ",
                "new file",
                "deleted file",
                "similarity",
                "rename ",
            ]
            .iter()
            .any(|p| l.starts_with(p))
        {
            continue;
        } else if let Some(t) = l.strip_prefix('+') {
            cur.get_or_insert_with(Hunk::default).add.push(t.into());
        } else if let Some(t) = l.strip_prefix('-') {
            if cur.as_ref().is_some_and(|h| !h.add.is_empty()) {
                close(&mut cur);
            }
            cur.get_or_insert_with(Hunk::default).del.push(t.into());
        } else {
            close(&mut cur);
        }
    }
    close(&mut cur);
    hunks
}

/// Every file a file-editing call changes; empty for any other call or an odd input.
pub fn file_edits(name: &str, input: &Value) -> Vec<FileEdit> {
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(String::from);
    if name == "Edit" {
        if let Some(changes) = input.get("changes").and_then(Value::as_array) {
            return changes
                .iter()
                .filter_map(|c| {
                    let file = s(c, "path")?;
                    let diff = s(c, "diff").unwrap_or_default();
                    let k = c.get("kind").unwrap_or(&Value::Null);
                    let (kind, hunks) = match k.get("type").and_then(Value::as_str) {
                        Some("add") => (
                            Kind::Add,
                            vec![Hunk {
                                del: vec![],
                                add: lines(&diff),
                            }],
                        ),
                        Some("delete") => (
                            Kind::Delete,
                            vec![Hunk {
                                del: lines(&diff),
                                add: vec![],
                            }],
                        ),
                        _ => (Kind::Edit, parse_unified(&diff)),
                    };
                    let moved_to = s(k, "move_path").filter(|m| !m.is_empty());
                    Some(FileEdit {
                        file,
                        kind,
                        moved_to,
                        hunks,
                    })
                })
                .collect();
        }
    }
    let Some(file) = s(input, "file_path").or_else(|| s(input, "notebook_path")) else {
        return vec![];
    };
    let one = |kind, hunks| {
        vec![FileEdit {
            file: file.clone(),
            kind,
            moved_to: None,
            hunks,
        }]
    };
    match name {
        "Edit" => match (s(input, "old_string"), s(input, "new_string")) {
            (Some(o), Some(n)) => one(
                Kind::Edit,
                vec![Hunk {
                    del: lines(&o),
                    add: lines(&n),
                }],
            ),
            _ => vec![],
        },
        "MultiEdit" => {
            let hunks: Vec<Hunk> = input
                .get("edits")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|e| {
                    Some(Hunk {
                        del: lines(&s(e, "old_string")?),
                        add: lines(&s(e, "new_string")?),
                    })
                })
                .collect();
            one(Kind::Edit, hunks)
        }
        "Write" => match s(input, "content") {
            Some(c) => one(
                Kind::Write,
                vec![Hunk {
                    del: vec![],
                    add: lines(&c),
                }],
            ),
            None => vec![],
        },
        _ => vec![],
    }
}

/// One-line summary: the first file, `+N more files` when Codex changed several.
pub fn summary(edits: &[FileEdit]) -> Option<String> {
    let first = edits.first()?;
    Some(match edits.len() {
        1 => first.file.clone(),
        n => format!(
            "{} +{} more file{}",
            first.file,
            n - 1,
            if n == 2 { "" } else { "s" }
        ),
    })
}

/// `(sign, text)` rows of a diff, `max` at most (a final `("", "… N more")` when cut); a file
/// header row is `("@", "path +a −d")`.
pub fn rows(edits: &[FileEdit], max: usize) -> Vec<(char, String)> {
    let mut out = Vec::new();
    let mut total = 0usize;
    for f in edits {
        let tag = match f.kind {
            Kind::Add => " (new file)",
            Kind::Delete => " (deleted)",
            _ => "",
        };
        let to = f
            .moved_to
            .as_ref()
            .map(|m| format!(" → {m}"))
            .unwrap_or_default();
        let head = format!("{}{to}{tag}  +{} −{}", f.file, f.added(), f.removed());
        let body: Vec<(char, String)> = f
            .hunks
            .iter()
            .enumerate()
            .flat_map(|(i, h)| {
                let sep = (i > 0).then(|| (' ', "⋯".to_string()));
                sep.into_iter()
                    .chain(h.del.iter().map(|l| ('-', l.clone())))
                    .chain(h.add.iter().map(|l| ('+', l.clone())))
            })
            .collect();
        for r in std::iter::once(('@', head)).chain(body) {
            total += 1;
            if out.len() < max {
                out.push(r);
            }
        }
    }
    if total > out.len() {
        out.push(('~', format!("… {} more lines", total - out.len())));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn codex() -> Value {
        json!({"file_path": "/w/n.txt", "changes": [
            {"path": "/w/n.txt", "kind": {"type": "add"}, "diff": "note\nmore\n"},
            {"path": "/w/a.rs", "kind": {"type": "update", "move_path": null},
             "diff": "@@ -1,3 +1,3 @@\n ctx\n-old\n+new\n ctx\n@@ -9 +9,2 @@\n-x\n+y\n+z\n"},
            {"path": "/w/g.rs", "kind": {"type": "delete"}, "diff": "bye\n"}]})
    }

    #[test]
    fn codex_changes_are_one_edit_per_file() {
        let e = file_edits("Edit", &codex());
        let got: Vec<_> = e
            .iter()
            .map(|f| (f.file.as_str(), f.kind, f.added(), f.removed()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("/w/n.txt", Kind::Add, 2, 0),
                ("/w/a.rs", Kind::Edit, 3, 2),
                ("/w/g.rs", Kind::Delete, 0, 1)
            ]
        );
        assert_eq!(e[1].hunks.len(), 2);
        assert_eq!(summary(&e).unwrap(), "/w/n.txt +2 more files");
    }

    #[test]
    fn claude_edits_still_work() {
        let e = file_edits(
            "Edit",
            &json!({"file_path": "/a", "old_string": "a\nb", "new_string": "c\n"}),
        );
        assert_eq!((e[0].removed(), e[0].added()), (2, 1));
        assert!(file_edits("Edit", &json!({"file_path": "/a"})).is_empty());
        assert!(file_edits("Bash", &json!({"command": "ls"})).is_empty());
    }

    #[test]
    fn rows_cap_with_a_remainder() {
        let r = rows(&file_edits("Edit", &codex()), 4);
        assert_eq!(r[0].0, '@');
        assert_eq!(r.len(), 5);
        assert_eq!(r[4].0, '~');
    }
}
