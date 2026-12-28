//! What keeps a Codex session out of the files orochi and git act on, and out of a checkout's
//! own Codex config. All of it is thread `config` (the `config` object of `thread/start`),
//! verified against `codex-cli 0.177.1` (see `CODEX_PROTOCOL.md`, "Security").
//!
//! * [`Protected`]: the session's protected paths as a matcher, used to refuse `fileChange`
//!   approvals that touch them.
//! * [`permission_profile_config`]: a named Codex permission profile that makes those paths
//!   read-only (or unreadable) inside the sandbox. A profile only applies when `thread/start`
//!   carries no `sandbox` field, so [`crate::codex::CodexAdapter::thread_params`] drops it.
//! * [`project_trust_config`]: `projects.<cwd>.trust_level = "untrusted"`, which makes Codex
//!   skip the checkout's `.codex/` layers (config, hooks, rules, MCP servers).
//! * [`orochi_mcp_server`]: orochi's MCP server entry (`mcp_servers.orochi`).

use crate::claude::PREALLOWED_TOOLS;
use crate::types::SessionSpec;
use serde_json::{json, Map, Value};
use std::path::{Component, Path, PathBuf};

/// Name of the permission profile orochi defines in the thread config.
pub const PROFILE_NAME: &str = "orochi";

/// Name of orochi's MCP server in Codex (tools show as `mcp__orochi__<tool>`, like in claude).
/// The tools only a Codex session gets (`orochi mcp-approve` lists them with this flag).
pub const WORKTREE_TOOLS: [&str; 2] = ["enter_worktree", "exit_worktree"];
/// The `mcp-approve` flag that turns them on.
pub const WORKTREE_TOOLS_FLAG: &str = "--worktree-tools";
pub const MCP_SERVER_NAME: &str = "orochi";

/// A call to an orochi MCP tool may take as long as the user needs (a permission, CI, an
/// archive approval): the same week claude's MCP timeout is.
pub const MCP_TOOL_TIMEOUT_SECS: u64 = 7 * 24 * 60 * 60;

/// Absolute gitignore-style patterns (`/a/.orochi/**`, `/a/.git`, `/a/wt/*/.git`,
/// `/a/orochi.db*`). A pattern covers the path it names and everything below it; `*` matches
/// within one path segment.
#[derive(Debug, Clone, Default)]
pub struct Protected {
    patterns: Vec<Vec<String>>,
}

impl Protected {
    pub fn new<'a>(patterns: impl IntoIterator<Item = &'a String>) -> Self {
        let patterns = patterns
            .into_iter()
            .filter(|p| p.starts_with('/'))
            .map(|p| segments(p.strip_suffix("/**").unwrap_or(p)))
            .collect();
        Self { patterns }
    }

    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }

    /// Whether `path` (absolute, or relative to `cwd`) is, or lies inside, a protected path.
    /// A symlink is looked through: the real location is checked too.
    pub fn matches(&self, cwd: &Path, path: &str) -> bool {
        if self.is_empty() || path.is_empty() {
            return false;
        }
        let abs = lexical(&cwd.join(path));
        let mut candidates = vec![abs.clone()];
        if let Some(real) = canonical_prefix(&abs) {
            if real != abs {
                candidates.push(real);
            }
        }
        candidates.iter().any(|c| {
            let segs: Vec<String> = c
                .components()
                .filter_map(|c| match c {
                    Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect();
            self.patterns.iter().any(|pat| {
                segs.len() >= pat.len() && pat.iter().zip(&segs).all(|(p, s)| seg_match(p, s))
            })
        })
    }
}

fn segments(p: &str) -> Vec<String> {
    p.split('/')
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

/// `pat` (with `*` wildcards) matches the whole of `s`.
fn seg_match(pat: &str, s: &str) -> bool {
    let parts: Vec<&str> = pat.split('*').collect();
    if parts.len() == 1 {
        return pat == s;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if s.len() < first.len() + last.len() || !s.starts_with(first) || !s.ends_with(last) {
        return false;
    }
    let mut rest = &s[first.len()..s.len() - last.len()];
    for mid in &parts[1..parts.len() - 1] {
        match rest.find(mid) {
            Some(i) => rest = &rest[i + mid.len()..],
            None => return false,
        }
    }
    true
}

/// `p` with `.` and `..` resolved without touching the disk.
fn lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            c => out.push(c.as_os_str()),
        }
    }
    out
}

/// The real path of `p`: its longest existing ancestor canonicalised, the rest appended. A
/// symlink whose target does not exist is followed too, since writing through it creates the
/// target. `None`: it cannot be told (a link loop, something there that cannot be resolved).
pub(crate) fn canonical_prefix(p: &Path) -> Option<PathBuf> {
    resolve(p, 0)
}

fn resolve(p: &Path, links: u32) -> Option<PathBuf> {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    let mut tail = Vec::new();
    let mut cur = p;
    loop {
        if let Ok(real) = std::fs::canonicalize(cur) {
            return Some(tail.iter().rev().fold(real, |acc, t| acc.join(t)));
        }
        match cur.symlink_metadata() {
            Ok(m) if m.file_type().is_symlink() && links < 40 => {
                let target = std::fs::read_link(cur).ok()?;
                let mut full = cur.parent()?.join(target);
                full.extend(tail.iter().rev());
                return resolve(&full, links + 1);
            }
            Err(e) if matches!(e.kind(), NotFound | NotADirectory) => {}
            _ => return None,
        }
        tail.push(cur.file_name()?.to_owned());
        cur = cur.parent()?;
    }
}

/// The paths a pattern names: `/**` and nothing else is a directory, `*` segments are
/// expanded against the disk (Codex accepts a glob only as `deny`, not as `read`). Without
/// `existing_only`, a `wt/*` or `worktrees/*` segment also names the slots the daemon may
/// create later, and a path without `*` is kept whether it exists or not; with it, only
/// paths on disk are returned.
fn expand(pattern: &str, existing_only: bool) -> Vec<PathBuf> {
    let base = pattern.strip_suffix("/**").unwrap_or(pattern);
    let mut cur = vec![PathBuf::from("/")];
    let mut prev = String::new();
    for seg in segments(base) {
        let mut next = Vec::new();
        // A worktree slot (`wt/NN`, `.bare/worktrees/NN`) is a directory. Anything else
        // there is not a slot: bubblewrap leaves an empty file at a path it failed to mount
        // over, and listing that as a slot breaks the sandbox again.
        let slot = matches!(prev.as_str(), "wt" | "worktrees");
        let not_a_slot = |p: &Path| slot && p.symlink_metadata().is_ok() && !p.is_dir();
        for dir in &cur {
            if !existing_only && seg == "*" && slot {
                // A worktree slot the daemon creates later (`wt/NN`, see `next_slot_name`)
                // is covered too: the profile is fixed at launch.
                next.extend(
                    (0..FUTURE_SLOTS)
                        .map(|n| dir.join(format!("{n:02}")))
                        .filter(|p| !not_a_slot(p)),
                );
            }
            if !seg.contains('*') {
                next.push(dir.join(&seg));
                continue;
            }
            if let Ok(rd) = std::fs::read_dir(dir) {
                next.extend(
                    rd.filter_map(|e| e.ok())
                        .filter(|e| seg_match(&seg, &e.file_name().to_string_lossy()))
                        .map(|e| e.path())
                        .filter(|p| !not_a_slot(p)),
                );
            }
        }
        cur = next;
        prev = seg;
    }
    if existing_only {
        cur.retain(|p| p.symlink_metadata().is_ok());
    }
    cur.sort();
    cur.dedup();
    cur
}

/// How many `wt/NN` slots a pattern with `wt/*` also lists when they do not exist yet.
const FUTURE_SLOTS: usize = 64;

/// Inputs of the permission profile.
pub struct ProfileSpec<'a> {
    /// Paths Codex may read but not write (the session's `edit_protected_paths`).
    pub read_only: &'a [String],
    /// Paths it may neither read nor write (the daemon's token files, database, config).
    pub deny: &'a [String],
    /// Extra directories to read (attachments).
    pub readable: &'a [PathBuf],
    /// Directories outside the cwd the sandbox lets commands write (the read-only and deny
    /// entries below still win inside them).
    pub writable: &'a [PathBuf],
    /// Commands may use the network.
    pub network: bool,
    /// The profile stands in for `danger-full-access`: everything writable.
    pub full_access: bool,
    /// List only paths that exist (Linux): Codex's bubblewrap sandbox masks a missing
    /// read-only path by mounting an empty file at its first missing component, which fails
    /// for paths under a slot that does not exist yet (`.bare/worktrees/41/gitdir`) and stops
    /// every command, `AGENTS.md` loading included. A slot made later is covered when the
    /// session moves into it: the adapter then restarts the thread with a fresh profile.
    pub existing_only: bool,
}

/// `{default_permissions, permissions}` for [`PROFILE_NAME`]: the `:workspace` profile (writes
/// inside the cwd and the temp dirs, reads anywhere, no network) or, with
/// [`ProfileSpec::full_access`], write access everywhere; either way with the protected paths
/// carved out, and the network on or off as [`ProfileSpec::network`] says. Paths that do not exist are listed too unless
/// [`ProfileSpec::existing_only`]: the sandbox then stops the agent creating them (a missing
/// `.orochi/`).
pub fn permission_profile_config(spec: &ProfileSpec<'_>) -> Map<String, Value> {
    let mut fs = Map::new();
    if spec.full_access {
        fs.insert(":root".into(), json!("write"));
    }
    let keep = |p: &Path| !spec.existing_only || p.symlink_metadata().is_ok();
    for d in spec.readable.iter().filter(|d| keep(d)) {
        fs.insert(d.display().to_string(), json!("read"));
    }
    // Codex keeps the git dir of the cwd's linked worktree (`.bare/worktrees/<slot>`) read-only
    // by itself, which makes `git commit` fail there; an explicit `write` entry lifts it.
    for d in spec.writable {
        // Only directories: Codex treats a writable path as a root and mounts inside it.
        for p in expand(&d.display().to_string(), spec.existing_only)
            .into_iter()
            .filter(|p| p.symlink_metadata().is_err() || p.is_dir())
        {
            fs.insert(p.display().to_string(), json!("write"));
        }
    }
    for pat in spec.read_only.iter().filter(|p| p.starts_with('/')) {
        for p in expand(pat, spec.existing_only) {
            fs.insert(p.display().to_string(), json!("read"));
        }
    }
    // Deny wins over a read of the same path, so it goes last.
    for pat in spec.deny.iter().filter(|p| p.starts_with('/')) {
        let base = pat.strip_suffix("/**").unwrap_or(pat);
        // A glob stays: Codex expands deny globs against the disk itself, on every platform.
        if base.contains('*') || keep(Path::new(base)) {
            fs.insert(base.to_string(), json!("deny"));
        }
    }
    let mut profile = Map::new();
    if !spec.full_access {
        profile.insert("extends".into(), json!(":workspace"));
    }
    // Said either way: a full-access profile extends nothing that would settle it.
    profile.insert("network".into(), json!({"enabled": spec.network}));
    profile.insert("filesystem".into(), Value::Object(fs));
    let mut cfg = Map::new();
    cfg.insert("default_permissions".into(), json!(PROFILE_NAME));
    cfg.insert(
        "permissions".into(),
        json!({ PROFILE_NAME: Value::Object(profile) }),
    );
    cfg
}

/// `projects.<cwd>` for a session, for the cwd as given and as resolved. `untrusted`: Codex
/// loads no project `.codex/` layer from the checkout (config, hooks, rules, MCP servers), even
/// when the user trusted that repository before. Left unsaid, Codex trusts any workspace it
/// is asked to write in, by adding it to the user's `~/.codex/config.toml`.
/// `projects.<cwd>` with the given `trust_level` (`trusted` or `untrusted`), as a session
/// override: it decides how Codex treats the project for this thread and, unlike the default,
/// leaves `~/.codex/config.toml` alone. A trusted task sets `trusted`: its project config
/// loads as before, and Codex does not add a `[projects."<worktree>"]` entry to the user's
/// config for every worktree slot.
pub fn project_trust_config(cwd: &Path, trust_level: &str) -> Map<String, Value> {
    let mut projects = Map::new();
    let mut add = |p: &Path| {
        projects.insert(p.display().to_string(), json!({"trust_level": trust_level}));
    };
    add(cwd);
    if let Ok(real) = std::fs::canonicalize(cwd) {
        add(&real);
    }
    let mut cfg = Map::new();
    cfg.insert("projects".into(), Value::Object(projects));
    cfg
}

/// The tool names of [`PREALLOWED_TOOLS`] without the `mcp__orochi__` prefix.
pub fn preallowed_orochi_tools() -> impl Iterator<Item = &'static str> {
    let prefix = format!("mcp__{MCP_SERVER_NAME}__");
    PREALLOWED_TOOLS
        .iter()
        .filter_map(move |t| t.strip_prefix(prefix.as_str()))
}

/// The `mcp_servers.orochi` entry: `orochi mcp-approve` for this session. The tools of
/// [`PREALLOWED_TOOLS`] never prompt; every other tool asks (`spawn_task`, `message_task`,
/// `archive_task`, `set_repo_rules`), which reaches the daemon as a permission request like claude's. The
/// `approve` tool is claude's permission hook and means nothing here.
pub fn orochi_mcp_server(
    orochi_binary: &Path,
    daemon_url: &str,
    token_file: &Path,
    spec: &SessionSpec,
) -> Value {
    // The worktree tools are Codex-only (Claude has its own `EnterWorktree`) and never prompt.
    let tools: Map<String, Value> = preallowed_orochi_tools()
        .chain(WORKTREE_TOOLS)
        .map(|t| (t.to_string(), json!({"approval_mode": "approve"})))
        .collect();
    json!({
        "command": orochi_binary.display().to_string(),
        "args": [
            "mcp-approve",
            "--session", spec.session_id.as_str(),
            "--daemon", daemon_url,
            "--token-file", token_file.display().to_string(),
            WORKTREE_TOOLS_FLAG,
        ],
        "default_tools_approval_mode": "prompt",
        "tools": Value::Object(tools),
        "disabled_tools": ["approve"],
        "tool_timeout_sec": MCP_TOOL_TIMEOUT_SECS,
        "startup_timeout_sec": 30,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pats(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn matches_the_path_and_what_is_below_it() {
        let p = pats(&[
            "/r/.orochi/**",
            "/r/.git",
            "/r/wt/*/.git",
            "/r/.claude/settings*.json",
        ]);
        let m = Protected::new(&p);
        let cwd = Path::new("/r/wt/01");
        assert!(m.matches(cwd, "/r/.orochi/repo.toml"));
        assert!(m.matches(cwd, "/r/.orochi"));
        assert!(m.matches(cwd, "../../.orochi/x/y"));
        assert!(m.matches(cwd, ".git"));
        assert!(m.matches(cwd, "/r/wt/02/.git"));
        assert!(m.matches(cwd, "/r/.claude/settings.local.json"));
        assert!(m.matches(cwd, "/r/.git/HEAD"));
        assert!(!m.matches(cwd, "/r/wt/01/src/main.rs"));
        assert!(!m.matches(cwd, "/r/wt/01/.gitignore"));
        assert!(!m.matches(cwd, "/r/.orochi2/x"));
        assert!(!m.matches(cwd, "/r/.claude/other.json"));
        assert!(!m.matches(cwd, ""));
    }

    #[test]
    fn a_symlink_into_a_protected_path_is_caught() {
        let t = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(t.path()).unwrap();
        std::fs::create_dir_all(root.join(".orochi")).unwrap();
        std::fs::create_dir_all(root.join("wt/01")).unwrap();
        std::os::unix::fs::symlink(root.join(".orochi"), root.join("wt/01/link")).unwrap();
        let p = pats(&[&format!("{}/.orochi/**", root.display())]);
        let m = Protected::new(&p);
        let cwd = root.join("wt/01");
        assert!(m.matches(&cwd, "link/repo.toml"));
        assert!(!m.matches(&cwd, "src/repo.toml"));
        // A link to a protected file that does not exist yet.
        std::os::unix::fs::symlink(root.join(".orochi/new"), root.join("wt/01/dangling")).unwrap();
        assert!(m.matches(&cwd, "dangling"));
    }

    #[test]
    fn relative_patterns_are_ignored() {
        let p = pats(&["Edit(x)", ".orochi/**"]);
        assert!(Protected::new(&p).is_empty());
    }

    #[test]
    fn profile_lists_existing_expansions_and_denies() {
        let t = tempfile::tempdir().unwrap();
        let r = std::fs::canonicalize(t.path()).unwrap();
        std::fs::create_dir_all(r.join("wt/01")).unwrap();
        std::fs::create_dir_all(r.join("wt/02")).unwrap();
        std::fs::write(r.join("wt/01/.git"), "gitdir: x").unwrap();
        let rd = pats(&[
            &format!("{}/.orochi/**", r.display()),
            &format!("{}/wt/*/.git", r.display()),
        ]);
        let deny = pats(&[
            &format!("{}/data/orochi.db*", r.display()),
            &format!("{}/data/run/**", r.display()),
        ]);
        let att = [PathBuf::from("/att")];
        let cfg = permission_profile_config(&ProfileSpec {
            read_only: &rd,
            deny: &deny,
            readable: &att,
            writable: &[],
            network: false,
            full_access: false,
            existing_only: false,
        });
        assert_eq!(cfg["default_permissions"], PROFILE_NAME);
        let prof = &cfg["permissions"][PROFILE_NAME];
        assert_eq!(prof["extends"], ":workspace");
        let fs = &prof["filesystem"];
        assert_eq!(fs[format!("{}/.orochi", r.display())], "read");
        assert_eq!(fs[format!("{}/wt/01/.git", r.display())], "read");
        // A worktree's missing pointer file is listed too: the agent cannot create one.
        assert_eq!(fs[format!("{}/wt/02/.git", r.display())], "read");
        assert_eq!(fs["/att"], "read");
        assert_eq!(fs[format!("{}/data/orochi.db*", r.display())], "deny");
        assert_eq!(fs[format!("{}/data/run", r.display())], "deny");
        assert!(fs.get(":root").is_none());
    }

    #[test]
    fn a_worktree_created_after_launch_has_its_git_pointer_protected() {
        let t = tempfile::tempdir().unwrap();
        let r = std::fs::canonicalize(t.path()).unwrap();
        std::fs::create_dir_all(r.join("wt/00")).unwrap();
        let rd = pats(&[&format!("{}/wt/*/.git", r.display())]);
        let cfg = permission_profile_config(&ProfileSpec {
            read_only: &rd,
            deny: &[],
            readable: &[],
            writable: &[],
            network: false,
            full_access: false,
            existing_only: false,
        });
        let fs = &cfg["permissions"][PROFILE_NAME]["filesystem"];
        // `wt/17` does not exist yet; the sandbox still keeps the agent from rewriting its `.git`.
        assert_eq!(fs[format!("{}/wt/17/.git", r.display())], "read");
        assert_eq!(fs[format!("{}/wt/00/.git", r.display())], "read");
    }

    #[test]
    fn the_worktree_tools_are_codex_only_and_never_prompt() {
        let spec = SessionSpec::new(
            "/w",
            orochi_core::SessionId::new(),
            orochi_core::TaskId::new(),
        );
        let v = orochi_mcp_server(Path::new("/b"), "http://x", Path::new("/t"), &spec);
        assert!(v["args"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a == WORKTREE_TOOLS_FLAG));
        for t in WORKTREE_TOOLS {
            assert_eq!(v["tools"][t]["approval_mode"], "approve", "{t}");
            assert!(!PREALLOWED_TOOLS.iter().any(|p| p.ends_with(t)));
        }
    }

    #[test]
    fn the_profile_can_open_the_network_and_a_writable_dir() {
        let wr = [
            PathBuf::from("/r/.bare"),
            PathBuf::from("/r/.bare/worktrees/*"),
        ];
        let rd = pats(&["/r/.bare/config"]);
        let cfg = permission_profile_config(&ProfileSpec {
            read_only: &rd,
            deny: &[],
            readable: &[],
            writable: &wr,
            network: true,
            full_access: false,
            existing_only: false,
        });
        let prof = &cfg["permissions"][PROFILE_NAME];
        assert_eq!(prof["network"]["enabled"], true);
        assert_eq!(prof["filesystem"]["/r/.bare"], "write");
        assert_eq!(prof["filesystem"]["/r/.bare/worktrees/03"], "write");
        assert_eq!(prof["filesystem"]["/r/.bare/worktrees/03"], "write");
        // The carve-out inside the writable dir stays read-only.
        assert_eq!(prof["filesystem"]["/r/.bare/config"], "read");
        let off = permission_profile_config(&ProfileSpec {
            read_only: &[],
            deny: &[],
            readable: &[],
            writable: &[],
            network: false,
            full_access: false,
            existing_only: false,
        });
        assert_eq!(
            off["permissions"][PROFILE_NAME]["network"]["enabled"],
            false
        );
    }

    #[test]
    fn worktree_config_files_of_future_slots_are_listed() {
        let t = tempfile::tempdir().unwrap();
        let r = std::fs::canonicalize(t.path()).unwrap();
        let rd = pats(&[&format!(
            "{}/.bare/worktrees/*/config.worktree",
            r.display()
        )]);
        let cfg = permission_profile_config(&ProfileSpec {
            read_only: &rd,
            deny: &[],
            readable: &[],
            writable: &[],
            network: false,
            full_access: false,
            existing_only: false,
        });
        let fs = &cfg["permissions"][PROFILE_NAME]["filesystem"];
        assert_eq!(
            fs[format!("{}/.bare/worktrees/05/config.worktree", r.display())],
            "read"
        );
    }

    #[test]
    fn existing_only_drops_missing_paths_but_keeps_deny_globs() {
        let t = tempfile::tempdir().unwrap();
        let r = std::fs::canonicalize(t.path()).unwrap();
        std::fs::create_dir_all(r.join(".bare/worktrees/00")).unwrap();
        std::fs::write(r.join("present.token"), "").unwrap();
        let p = |s: &str| format!("{}/{s}", r.display());
        let rd = vec![p(".bare/worktrees/*/gitdir"), p(".bare/worktrees/00")];
        let deny = vec![p("present.token"), p("gone.token"), p("db/orochi.db*")];
        let wr = [r.join(".bare/worktrees/*"), r.join("attach")];
        let cfg = permission_profile_config(&ProfileSpec {
            read_only: &rd,
            deny: &deny,
            readable: &[r.join("missing-attachments")],
            writable: &wr,
            network: false,
            full_access: false,
            existing_only: true,
        });
        let fs = cfg["permissions"][PROFILE_NAME]["filesystem"]
            .as_object()
            .unwrap();
        let keys: Vec<&str> = fs.keys().map(String::as_str).collect();
        let mut want = vec![
            p(".bare/worktrees/00"),
            p("present.token"),
            p("db/orochi.db*"),
        ];
        want.sort();
        let mut got: Vec<String> = keys.iter().map(|k| k.to_string()).collect();
        got.sort();
        assert_eq!(got, want);
        // The existing slot is read-only here: read entries come after write ones.
        assert_eq!(fs[&p(".bare/worktrees/00")], "read");
    }

    #[test]
    fn a_file_where_a_slot_would_be_is_not_a_slot() {
        // What a failed bubblewrap mount leaves behind: an empty file named like a slot.
        let t = tempfile::tempdir().unwrap();
        let r = std::fs::canonicalize(t.path()).unwrap();
        std::fs::create_dir_all(r.join(".bare/worktrees/00")).unwrap();
        std::fs::create_dir_all(r.join("wt/00")).unwrap();
        std::fs::write(r.join("wt/00/.git"), "gitdir: x").unwrap();
        std::fs::write(r.join(".bare/worktrees/41"), "").unwrap();
        std::fs::write(r.join("wt/41"), "").unwrap();
        let p = |s: &str| format!("{}/{s}", r.display());
        let rd = vec![p(".bare/worktrees/*/gitdir"), p("wt/*/.git")];
        let wr = [r.join(".bare/worktrees/*")];
        for existing_only in [true, false] {
            let cfg = permission_profile_config(&ProfileSpec {
                read_only: &rd,
                deny: &[],
                readable: &[],
                writable: &wr,
                network: false,
                full_access: false,
                existing_only,
            });
            let fs = &cfg["permissions"][PROFILE_NAME]["filesystem"];
            assert_eq!(fs[p(".bare/worktrees/00")], "write", "{existing_only}");
            assert_eq!(fs[p("wt/00/.git")], "read", "{existing_only}");
            for k in [
                ".bare/worktrees/41",
                ".bare/worktrees/41/gitdir",
                "wt/41/.git",
            ] {
                assert!(fs.get(p(k)).is_none(), "{k} listed ({existing_only})");
            }
        }
    }

    #[test]
    fn full_access_profile_is_everything_writable() {
        let rd = pats(&["/r/.orochi/**"]);
        let spec = |network| ProfileSpec {
            read_only: &rd,
            deny: &[],
            readable: &[],
            writable: &[],
            network,
            full_access: true,
            existing_only: false,
        };
        let off = permission_profile_config(&spec(false));
        assert_eq!(
            off["permissions"][PROFILE_NAME]["network"]["enabled"],
            false
        );
        let cfg = permission_profile_config(&spec(true));
        let prof = &cfg["permissions"][PROFILE_NAME];
        assert!(prof.get("extends").is_none());
        assert_eq!(prof["filesystem"][":root"], "write");
        assert_eq!(prof["filesystem"]["/r/.orochi"], "read");
        assert_eq!(prof["network"]["enabled"], true);
    }

    #[test]
    fn untrusted_marks_the_cwd_and_its_real_path() {
        let t = tempfile::tempdir().unwrap();
        let cfg = project_trust_config(t.path(), "untrusted");
        let real = std::fs::canonicalize(t.path()).unwrap();
        for p in [t.path(), real.as_path()] {
            assert_eq!(
                cfg["projects"][p.display().to_string()]["trust_level"],
                "untrusted"
            );
        }
    }

    #[test]
    fn trusted_marks_the_cwd_trusted() {
        let cfg = project_trust_config(Path::new("/w/wt/01"), "trusted");
        assert_eq!(cfg["projects"]["/w/wt/01"]["trust_level"], "trusted");
    }

    #[test]
    fn orochi_mcp_server_approves_the_preallowed_tools_and_asks_for_the_rest() {
        let spec = SessionSpec::new(
            "/w",
            orochi_core::SessionId::new(),
            orochi_core::TaskId::new(),
        );
        let v = orochi_mcp_server(
            Path::new("/bin/orochi"),
            "http://127.0.0.1:1",
            Path::new("/run/t.token"),
            &spec,
        );
        assert_eq!(v["command"], "/bin/orochi");
        assert_eq!(v["args"][0], "mcp-approve");
        assert_eq!(v["args"][2], spec.session_id.as_str());
        assert_eq!(v["args"][6], "/run/t.token");
        assert_eq!(v["default_tools_approval_mode"], "prompt");
        for t in PREALLOWED_TOOLS {
            let name = t.strip_prefix("mcp__orochi__").unwrap();
            assert_eq!(v["tools"][name]["approval_mode"], "approve", "{name}");
        }
        for asks in [
            "spawn_task",
            "message_task",
            "archive_task",
            "set_repo_rules",
        ] {
            assert!(v["tools"].get(asks).is_none(), "{asks} must prompt");
        }
        assert_eq!(v["disabled_tools"], json!(["approve"]));
    }
}
