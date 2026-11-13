//! Skill / slash-command names for the message box (`GET /api/tasks/:id/completions`) and the
//! New task dialog (`GET /api/repos/:id/completions`, `GET /api/completions`).
//!
//! Source of truth is the `system/init` message of a session (`slash_commands`, `skills`; names
//! only). Descriptions are not in `init`, so they are read from the `SKILL.md` / command files in
//! `~/.claude` and the task's checkout (read-only). Before any session has started, the same
//! scan provides the names themselves.

use crate::error::ApiResult;
use crate::state::{lock, AppState};
use orochi_core::{CompletionItem, CompletionSource, Completions, InitCommands, RepoId, TaskId};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// A skill or command found on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    pub name: String,
    pub description: Option<String>,
    pub skill: bool,
}

/// First value of `key:` in a `---` front matter block (`>` / `|` block scalars use their first
/// line), trimmed and unquoted, cut to 200 chars.
pub(crate) fn front_matter(text: &str, key: &str) -> Option<String> {
    let mut lines = text.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    let prefix = format!("{key}:");
    let mut found = false;
    for line in lines {
        let t = line.trim();
        if t == "---" {
            return None;
        }
        if !found {
            if let Some(rest) = line.strip_prefix(&prefix) {
                let v = rest.trim();
                if v.is_empty() || v == ">" || v == "|" || v == ">-" || v == "|-" {
                    found = true;
                    continue;
                }
                return Some(clean(v));
            }
        } else if !t.is_empty() {
            return Some(clean(t));
        }
    }
    None
}

fn clean(v: &str) -> String {
    let v = v.trim().trim_matches(|c| c == '"' || c == '\'');
    let mut s: String = v.chars().take(200).collect();
    if v.chars().count() > 200 {
        s.push('…');
    }
    s
}

/// Read a bounded prefix of a file (front matter is at the top).
fn head(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut buf = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(4096)
        .read_to_end(&mut buf)
        .ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// Skills (`<dir>/skills/*/SKILL.md`) and commands (`<dir>/commands/**/*.md`, subdirectories
/// become `dir:name`) below a `.claude`-style directory.
pub(crate) fn scan_claude_dir(dir: &Path) -> Vec<Found> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir.join("skills")) {
        let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        paths.sort();
        for p in paths {
            let Some(text) = head(&p.join("SKILL.md")) else {
                continue;
            };
            let name = front_matter(&text, "name")
                .or_else(|| p.file_name().and_then(|n| n.to_str()).map(str::to_string));
            if let Some(name) = name {
                out.push(Found {
                    name,
                    description: front_matter(&text, "description"),
                    skill: true,
                });
            }
        }
    }
    scan_commands(&dir.join("commands"), "", 0, &mut out);
    out
}

fn scan_commands(dir: &Path, prefix: &str, depth: u8, out: &mut Vec<Found>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    paths.sort();
    for p in paths {
        let Some(fname) = p.file_name().and_then(|n| n.to_str()).map(str::to_string) else {
            continue;
        };
        if p.is_dir() {
            if depth < 3 {
                scan_commands(&p, &format!("{prefix}{fname}:"), depth + 1, out);
            }
        } else if let Some(stem) = fname.strip_suffix(".md") {
            let description = head(&p).and_then(|t| front_matter(&t, "description"));
            out.push(Found {
                name: format!("{prefix}{stem}"),
                description,
                skill: false,
            });
        }
    }
}

/// `$CLAUDE_CONFIG_DIR` or `~/.claude`.
fn env_claude_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        return Some(PathBuf::from(d));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".claude"))
}

/// Build the answer from the session's `init` lists (if any) and what is on disk. Pure.
pub(crate) fn assemble(
    init: Option<(&InitCommands, CompletionSource)>,
    found: &[Found],
) -> Completions {
    let desc: HashMap<&str, &str> = found
        .iter()
        .filter_map(|f| f.description.as_deref().map(|d| (f.name.as_str(), d)))
        .collect();
    let item = |name: &str| CompletionItem {
        name: name.to_string(),
        description: desc.get(name).map(|d| d.to_string()),
    };
    let visible = |n: &&str| !n.is_empty() && !n.starts_with('_');
    match init {
        Some((ic, source)) if !ic.is_empty() => {
            let skills: Vec<CompletionItem> = ic
                .skills
                .iter()
                .map(String::as_str)
                .filter(visible)
                .map(item)
                .collect();
            let commands = ic
                .slash_commands
                .iter()
                .filter(|c| !ic.skills.contains(c))
                .map(String::as_str)
                .filter(visible)
                .map(item)
                .collect();
            Completions {
                skills,
                commands,
                source,
            }
        }
        _ => {
            let mut skills: Vec<CompletionItem> = Vec::new();
            let mut commands: Vec<CompletionItem> = Vec::new();
            for f in found {
                let list = if f.skill { &mut skills } else { &mut commands };
                // Project entries come last and win over a user entry of the same name.
                list.retain(|i| i.name != f.name);
                list.push(CompletionItem {
                    name: f.name.clone(),
                    description: f.description.clone(),
                });
            }
            Completions {
                skills,
                commands,
                source: CompletionSource::Scan,
            }
        }
    }
}

impl AppState {
    /// Remember the names a session's `init` reported (per task, and per repo for tasks whose
    /// session has not started).
    pub(crate) async fn record_init_commands(&self, task_id: &TaskId, init: InitCommands) {
        if init.is_empty() {
            return;
        }
        if let Ok(task) = self.store.get_task(task_id).await {
            lock(&self.repo_commands).insert(task.repo_id, init.clone());
        }
        lock(&self.task_commands).insert(task_id.clone(), init);
    }

    /// The user's Claude config dir: the override set with [`AppState::set_claude_config_dir`]
    /// (tests), else `$CLAUDE_CONFIG_DIR` or `~/.claude`.
    pub(crate) fn user_claude_dir(&self) -> Option<PathBuf> {
        lock(&self.claude_config_dir)
            .clone()
            .or_else(env_claude_dir)
    }

    /// Override the Claude config dir that is scanned (tests must not read the real `~/.claude`).
    pub fn set_claude_config_dir(&self, dir: PathBuf) {
        *lock(&self.claude_config_dir) = Some(dir);
    }

    /// Read-only scan of the user's Claude config dir and, if given, a checkout's `.claude`
    /// (project entries come last and win).
    async fn scan(&self, project: Option<PathBuf>) -> Vec<Found> {
        let user = self.user_claude_dir();
        tokio::task::spawn_blocking(move || {
            let mut found = Vec::new();
            if let Some(d) = user {
                found.extend(scan_claude_dir(&d));
            }
            if let Some(p) = project {
                found.extend(scan_claude_dir(&p.join(".claude")));
            }
            found
        })
        .await
        .unwrap_or_default()
    }

    /// `GET /api/tasks/:id/completions`.
    pub async fn completions(&self, task_id: &TaskId) -> ApiResult<Completions> {
        let task = self.store.get_task(task_id).await?;
        let own = lock(&self.task_commands).get(task_id).cloned();
        let repo = lock(&self.repo_commands).get(&task.repo_id).cloned();
        let init = match (&own, &repo) {
            (Some(i), _) => Some((i.clone(), CompletionSource::Session)),
            (None, Some(i)) => Some((i.clone(), CompletionSource::Repo)),
            _ => None,
        };
        let project = match self.store.slot_for_task(task_id).await {
            Ok(Some(slot)) => Some(slot.path),
            _ => self.repo_checkout(&task.repo_id).await,
        };
        let found = self.scan(project).await;
        Ok(assemble(init.as_ref().map(|(i, s)| (i, *s)), &found))
    }

    /// `GET /api/repos/:id/completions`: for a task not created yet. The repo cache (the latest
    /// session `init` of any task in the repo), else the scan with a checkout of the repo.
    pub async fn repo_completions(&self, repo_id: &RepoId) -> ApiResult<Completions> {
        self.store.get_repo(repo_id).await?;
        let repo = lock(&self.repo_commands).get(repo_id).cloned();
        let init = repo.map(|i| (i, CompletionSource::Repo));
        let project = self.repo_checkout(repo_id).await;
        let found = self.scan(project).await;
        Ok(assemble(init.as_ref().map(|(i, s)| (i, *s)), &found))
    }

    /// `GET /api/completions`: no repo chosen yet; only the user's Claude config dir is scanned.
    pub async fn global_completions(&self) -> Completions {
        let found = self.scan(None).await;
        assemble(None, &found)
    }

    /// Any slot of the repo (there is no checkout of its own).
    async fn repo_checkout(&self, repo_id: &RepoId) -> Option<PathBuf> {
        self.store
            .list_slots(repo_id)
            .await
            .ok()
            .and_then(|s| s.into_iter().next())
            .map(|s| s.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn front_matter_forms() {
        assert_eq!(
            front_matter(
                "---\nname: a\ndescription: \"Do a thing\"\n---\nbody",
                "description"
            ),
            Some("Do a thing".into())
        );
        assert_eq!(
            front_matter(
                "---\ndescription: >\n  Folded text\n  more\n---\n",
                "description"
            ),
            Some("Folded text".into())
        );
        assert_eq!(
            front_matter("no front matter\ndescription: x", "description"),
            None
        );
        assert_eq!(
            front_matter("---\nname: a\n---\ndescription: x", "description"),
            None
        );
    }

    #[test]
    fn scan_reads_skills_and_commands() {
        let d = tempfile::tempdir().unwrap();
        let sk = d.path().join("skills/pirate");
        std::fs::create_dir_all(&sk).unwrap();
        std::fs::write(
            sk.join("SKILL.md"),
            "---\nname: pirate\ndescription: Talk like one\n---\n",
        )
        .unwrap();
        let nameless = d.path().join("skills/plain");
        std::fs::create_dir_all(&nameless).unwrap();
        std::fs::write(nameless.join("SKILL.md"), "just text").unwrap();
        std::fs::create_dir_all(d.path().join("commands/git")).unwrap();
        std::fs::write(
            d.path().join("commands/echo.md"),
            "---\ndescription: Echo\n---\n",
        )
        .unwrap();
        std::fs::write(d.path().join("commands/git/ship.md"), "ship it").unwrap();
        let f = scan_claude_dir(d.path());
        let names: Vec<(&str, bool)> = f.iter().map(|f| (f.name.as_str(), f.skill)).collect();
        assert_eq!(
            names,
            vec![
                ("pirate", true),
                ("plain", true),
                ("echo", false),
                ("git:ship", false)
            ]
        );
        assert_eq!(f[0].description.as_deref(), Some("Talk like one"));
        assert_eq!(f[3].description, None);
    }

    #[test]
    fn assemble_prefers_init_and_adds_descriptions() {
        let ic = InitCommands {
            slash_commands: vec![
                "pirate".into(),
                "echo".into(),
                "compact".into(),
                "__internal".into(),
            ],
            skills: vec!["pirate".into()],
        };
        let found = vec![Found {
            name: "pirate".into(),
            description: Some("Arr".into()),
            skill: true,
        }];
        let c = assemble(Some((&ic, CompletionSource::Session)), &found);
        assert_eq!(c.source, CompletionSource::Session);
        assert_eq!(
            c.skills,
            vec![CompletionItem {
                name: "pirate".into(),
                description: Some("Arr".into())
            }]
        );
        let cmds: Vec<&str> = c.commands.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(cmds, vec!["echo", "compact"]);
    }

    #[test]
    fn assemble_scan_when_no_init_and_project_wins() {
        let found = vec![
            Found {
                name: "x".into(),
                description: Some("user".into()),
                skill: true,
            },
            Found {
                name: "x".into(),
                description: Some("project".into()),
                skill: true,
            },
        ];
        let c = assemble(None, &found);
        assert_eq!(c.source, CompletionSource::Scan);
        assert_eq!(c.skills.len(), 1);
        assert_eq!(c.skills[0].description.as_deref(), Some("project"));
        let empty = assemble(
            Some((&InitCommands::default(), CompletionSource::Session)),
            &[],
        );
        assert_eq!(empty.source, CompletionSource::Scan);
    }
}
