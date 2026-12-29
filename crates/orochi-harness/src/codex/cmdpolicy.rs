//! When a Codex command approval needs no prompt (`manual` / `acceptEdits`).
//!
//! Claude Code's default mode runs read-only commands and anything the user's own
//! `permissions.allow` rules cover without asking, refuses `deny` matches and always asks for
//! `ask` matches. This mirrors that for Codex: the daemon-side `Bash(...)` rules of the user's
//! Claude settings plus a conservative built-in read-only allowlist ([`super::readonly`]).
//! Precedence is deny, then ask, then allow, as in Claude.
//!
//! As Claude Code's, a read-only command runs without a prompt only on paths in the places the
//! session works in ([`super::readpaths`]). An `allow` rule exempts a command from that.

use super::protect::canonical_prefix;
use super::readonly::{self, Word};
use super::readpaths::{self, ReadScope};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// What to do with a command approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Run it without asking; the string says why (`read-only`, or the matching rule).
    Allow(String),
    /// Decline without asking; the string is the deny rule.
    Deny(String),
    /// Ask the user.
    Prompt,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BashRules {
    pub allow: Vec<String>,
    pub deny: Vec<String>,
    pub ask: Vec<String>,
}

impl BashRules {
    /// Add the `Bash(...)` rules of one Claude `settings.json`; anything else is ignored.
    pub fn add_settings(&mut self, v: &Value) {
        for (key, dst) in [
            ("allow", &mut self.allow),
            ("deny", &mut self.deny),
            ("ask", &mut self.ask),
        ] {
            let Some(list) = v["permissions"][key].as_array() else {
                continue;
            };
            for r in list.iter().filter_map(Value::as_str) {
                let r = r.trim();
                if r == "Bash" {
                    dst.push("*".into());
                } else if let Some(p) = r.strip_prefix("Bash(").and_then(|r| r.strip_suffix(')')) {
                    dst.push(p.trim().to_string());
                }
            }
        }
    }

    /// The user's rules, and the project's only when its workspace is trusted.
    pub fn load(user_dir: &Path, project: &Path, trusted: bool) -> Self {
        let mut rules = Self::default();
        let mut files = vec![
            user_dir.join("settings.json"),
            user_dir.join("settings.local.json"),
        ];
        if trusted {
            files.push(project.join(".claude/settings.json"));
            files.push(project.join(".claude/settings.local.json"));
        }
        for f in files {
            if let Some(v) = std::fs::read_to_string(&f)
                .ok()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            {
                rules.add_settings(&v);
            }
        }
        rules
    }

    fn find<'a>(list: &'a [String], texts: &[String]) -> Option<&'a String> {
        list.iter()
            .find(|r| texts.iter().any(|t| rule_matches(r, t)))
    }
}

/// `prefix:*` (word-boundary prefix), `a * b` (wildcards) or exact.
fn rule_matches(rule: &str, cmd: &str) -> bool {
    if let Some(prefix) = rule.strip_suffix(":*") {
        return cmd == prefix || cmd.strip_prefix(prefix).is_some_and(|r| r.starts_with(' '));
    }
    if rule.contains('*') {
        return glob(rule, cmd);
    }
    rule == cmd
}

fn glob(pat: &str, s: &str) -> bool {
    let parts: Vec<&str> = pat.split('*').collect();
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !s.starts_with(first) || s.len() < first.len() + last.len() || !s.ends_with(last) {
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

/// Split on `;`, `&&`, `||`, `|`, `&` and newlines ignoring quoting: a superset of the real
/// segments, used so `deny` / `ask` rules also see commands the parser refuses.
fn naive_segments(script: &str) -> Vec<String> {
    script
        .split([';', '&', '|', '\n', '(', ')', '`', '{', '}'])
        .map(|s| s.trim().trim_start_matches('$').trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn joined(words: &[Word]) -> String {
    words
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The script Codex runs: `bash -lc "<script>"` is unwrapped, anything else is the command.
pub fn script_of(command: &str) -> Option<String> {
    let outer = readonly::parse(command)?;
    if let [seg] = outer.as_slice() {
        if let [sh, flag, script] = seg.words.as_slice() {
            let base = sh.text.rsplit('/').next().unwrap_or("");
            if matches!(base, "bash" | "sh" | "zsh") && matches!(flag.text.as_str(), "-c" | "-lc") {
                return Some(script.text.clone());
            }
        }
    }
    Some(command.to_string())
}

/// Is the repository git would use in `cwd` of the kind orochi checks out? The first one found
/// going up must be named by a `.git` file (a worktree, or the clone root). A `.git`
/// directory, or a directory that is itself a git dir, is a repository carried or made inside
/// the workspace, and its config names programs that even read-only git commands run. A `.git`
/// file must also name a git dir inside `scope`, since git reads what it points at.
fn own_repo(cwd: &Path, scope: &ReadScope) -> bool {
    let cwd = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    for dir in cwd.ancestors() {
        if let Ok(dot_git) = dir.join(".git").symlink_metadata() {
            return dot_git.is_file() && git_dir_inside(dir, scope);
        }
        if dir.join("HEAD").is_file()
            && (dir.join("objects").is_dir() || dir.join("commondir").is_file())
        {
            return false;
        }
    }
    true
}

/// Do the git dir `dir/.git` names, and its common dir, lie inside `scope`?
fn git_dir_inside(dir: &Path, scope: &ReadScope) -> bool {
    let Ok(text) = std::fs::read_to_string(dir.join(".git")) else {
        return false;
    };
    let Some(target) = text.trim().strip_prefix("gitdir:") else {
        return false;
    };
    let inside = |p: &Path| canonical_prefix(p).is_some_and(|r| scope.contains(&r));
    let git_dir = dir.join(target.trim());
    if !inside(&git_dir) {
        return false;
    }
    match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(common) => inside(&git_dir.join(common.trim())),
        Err(_) => true,
    }
}

/// The verdict for `command` run in `cwd`, where reads are free inside `scope`.
fn evaluate_in(rules: &BashRules, command: &str, cwd: &Path, scope: &ReadScope) -> Verdict {
    let Some(script) = script_of(command) else {
        // Not even the outer command parses; still honour deny rules on the raw text.
        return match deny_ask(rules, &naive_segments(command)) {
            Some(v) => v,
            None => Verdict::Prompt,
        };
    };
    let parsed = readonly::parse(&script);
    let mut texts = naive_segments(&script);
    if let Some(segs) = &parsed {
        texts.extend(segs.iter().map(|s| joined(&s.words)));
    }
    if let Some(v) = deny_ask(rules, &texts) {
        return v;
    }
    let Some(segs) = parsed else {
        return Verdict::Prompt;
    };
    let mut by_rule = None;
    let vars = readonly::Vars::of(&segs);
    let mut walk = scope.walk(cwd);
    for (i, seg) in segs.iter().enumerate() {
        walk.enter(&seg.words);
        let cmd: &[Word] = match readonly::strip_keywords(&seg.words) {
            Some([]) => continue,
            Some(c) => c,
            None => return Verdict::Prompt,
        };
        let free = if readpaths::is_cd(cmd) {
            walk.cd(cmd, seg.sep, segs.get(i + 1).map(|s| s.sep))
        } else {
            let foreign_git = cmd[0].text == "git" && walk.any_cwd(|c| !own_repo(c, scope));
            readonly::command_ok(cmd, &vars) && !foreign_git && walk.command_inside(cmd)
        };
        if free {
            continue;
        }
        let Some(r) = BashRules::find(&rules.allow, &[joined(cmd)]) else {
            return Verdict::Prompt;
        };
        by_rule = Some(r.clone());
        if readpaths::moves_shell(cmd) {
            walk.lose();
        }
    }
    match by_rule {
        Some(r) => Verdict::Allow(format!("Bash({r})")),
        None => Verdict::Allow("read-only".into()),
    }
}

fn deny_ask(rules: &BashRules, texts: &[String]) -> Option<Verdict> {
    if let Some(r) = BashRules::find(&rules.deny, texts) {
        return Some(Verdict::Deny(format!("Bash({r})")));
    }
    BashRules::find(&rules.ask, texts).map(|_| Verdict::Prompt)
}

/// Where rules come from for a session; rules are read at each approval so edits to the
/// settings files apply at once.
#[derive(Debug, Clone)]
pub struct CommandPolicy {
    /// Claude's config dir (`~/.claude`).
    pub user_dir: PathBuf,
    /// The checkout is trusted, so its `.claude/settings*.json` count.
    pub trusted: bool,
    /// Where read-only commands may read without asking.
    pub scope: ReadScope,
}

impl CommandPolicy {
    pub fn evaluate(&self, command: &str, cwd: &Path) -> Verdict {
        let rules = BashRules::load(&self.user_dir, cwd, self.trusted);
        evaluate_in(&rules, command, cwd, &self.scope)
    }
}

/// Does an approval's params ask for more than "run this command in the sandbox"? Such a
/// request (network, extra writable roots, escalation, any stated reason) is always the user's.
pub fn asks_for_escalation(p: &Value) -> bool {
    const KEYS: [&str; 6] = [
        "additionalPermissions",
        "additional_permissions",
        "networkApprovalContext",
        "sandboxPermissions",
        "sandbox_permissions",
        "requestedPermissions",
    ];
    KEYS.iter().any(|k| !p[*k].is_null() && p[*k] != false)
        || p["reason"].as_str().is_some_and(|r| !r.trim().is_empty())
        || !p["reason"].is_null() && !p["reason"].is_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rules(allow: &[&str], deny: &[&str], ask: &[&str]) -> BashRules {
        let f = |v: &[&str]| v.iter().map(|s| format!("Bash({s})")).collect::<Vec<_>>();
        let mut r = BashRules::default();
        r.add_settings(
            &json!({"permissions": {"allow": f(allow), "deny": f(deny), "ask": f(ask)}}),
        );
        r
    }

    /// A verdict for a session working in a checkout of its own.
    fn evaluate(rules: &BashRules, command: &str) -> Verdict {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(".git"), "gitdir: .admin").unwrap();
        let scope = ReadScope::new(&[d.path().to_path_buf()], |_| None);
        evaluate_in(rules, command, d.path(), &scope)
    }

    fn wrap(script: &str) -> String {
        format!("/bin/bash -lc '{}'", script.replace('\'', "'\\''"))
    }

    #[test]
    fn unwraps_bash_lc() {
        assert_eq!(script_of(&wrap("pwd; ls")).unwrap(), "pwd; ls");
        assert_eq!(script_of("git status").unwrap(), "git status");
        // a nested shell is not unwrapped: it stays one `bash` command, which is not read-only
        let v = evaluate(&rules(&[], &[], &[]), &wrap("bash -c 'ls'"));
        assert_eq!(v, Verdict::Prompt);
    }

    #[test]
    fn read_only_commands_are_allowed_and_writes_prompt() {
        let r = rules(&[], &[], &[]);
        assert_eq!(
            evaluate(&r, &wrap("pwd; git status")),
            Verdict::Allow("read-only".into())
        );
        assert_eq!(
            evaluate(&r, &wrap("for f in a b; do sed -n '1,3p' \"$f\"; done")),
            Verdict::Allow("read-only".into())
        );
        for s in [
            "git push",
            "echo x > f",
            "FOO=1 rm x",
            "ls $(rm x)",
            "cargo test",
        ] {
            assert_eq!(evaluate(&r, &wrap(s)), Verdict::Prompt, "{s}");
        }
    }

    #[test]
    fn allow_rules() {
        let r = rules(
            &["cargo test:*", "npm run check", "git * --dry-run"],
            &[],
            &[],
        );
        assert_eq!(
            evaluate(&r, &wrap("cargo test -p orochi-harness")),
            Verdict::Allow("Bash(cargo test:*)".into())
        );
        assert_eq!(
            evaluate(&r, &wrap("cargo test")),
            Verdict::Allow("Bash(cargo test:*)".into())
        );
        assert_eq!(
            evaluate(&r, &wrap("cargo test 2>&1 | tail -5")),
            Verdict::Allow("Bash(cargo test:*)".into())
        );
        assert_eq!(
            evaluate(&r, &wrap("npm run check")),
            Verdict::Allow("Bash(npm run check)".into())
        );
        assert_eq!(
            evaluate(&r, &wrap("git push --dry-run")),
            Verdict::Allow("Bash(git * --dry-run)".into())
        );
        for s in [
            "npm run check-all",
            "cargo testing",
            "cargo test && rm x",
            "cargo test > out.txt",
            "cargo test $(rm x)",
            "cargo test; git push",
            "cargo test &",
        ] {
            assert_eq!(evaluate(&r, &wrap(s)), Verdict::Prompt, "{s}");
        }
    }

    #[test]
    fn deny_beats_ask_beats_allow() {
        let r = rules(
            &["git push:*", "cat:*"],
            &["git push:*", "cat ~/.secret*"],
            &["ls:*", "op *"],
        );
        assert_eq!(
            evaluate(&r, &wrap("git push origin x")),
            Verdict::Deny("Bash(git push:*)".into())
        );
        // a deny rule is seen in any segment, and in scripts the parser refuses
        assert_eq!(
            evaluate(&r, &wrap("ls && cat ~/.secret/key")),
            Verdict::Deny("Bash(cat ~/.secret*)".into())
        );
        assert_eq!(
            evaluate(&r, &wrap("echo $(git push)")),
            Verdict::Deny("Bash(git push:*)".into())
        );
        // ask forces a prompt even for a read-only command
        assert_eq!(evaluate(&r, &wrap("ls -la")), Verdict::Prompt);
        assert_eq!(evaluate(&r, &wrap("pwd; op item list")), Verdict::Prompt);
        assert_eq!(
            evaluate(&r, &wrap("cat README.md")),
            Verdict::Allow("read-only".into())
        );
    }

    #[test]
    fn bare_bash_rules_and_other_tools_in_settings() {
        let mut r = BashRules::default();
        r.add_settings(
            &json!({"permissions": {"allow": ["Read(x)", "Bash"], "deny": ["Edit(y)"]}}),
        );
        assert_eq!(r.allow, vec!["*"]);
        assert!(r.deny.is_empty());
    }

    #[test]
    fn project_rules_need_a_trusted_workspace() {
        let d = tempfile::tempdir().unwrap();
        let (user, proj) = (d.path().join("user"), d.path().join("proj"));
        std::fs::create_dir_all(&user).unwrap();
        std::fs::create_dir_all(proj.join(".claude")).unwrap();
        std::fs::write(
            user.join("settings.json"),
            r#"{"permissions":{"allow":["Bash(make:*)"]}}"#,
        )
        .unwrap();
        std::fs::write(
            proj.join(".claude/settings.json"),
            r#"{"permissions":{"allow":["Bash(./deploy.sh)"],"deny":["Bash(make clean)"]}}"#,
        )
        .unwrap();
        std::fs::write(
            proj.join(".claude/settings.local.json"),
            r#"{"permissions":{"allow":["Bash(just build)"]}}"#,
        )
        .unwrap();
        let scope = ReadScope::new(std::slice::from_ref(&proj), |_| None);
        let trusted = CommandPolicy {
            user_dir: user.clone(),
            trusted: true,
            scope: scope.clone(),
        };
        let not = CommandPolicy {
            user_dir: user,
            trusted: false,
            scope,
        };
        assert!(matches!(
            trusted.evaluate("just build", &proj),
            Verdict::Allow(_)
        ));
        assert_eq!(
            trusted.evaluate("make clean", &proj),
            Verdict::Deny("Bash(make clean)".into())
        );
        assert!(matches!(not.evaluate("make all", &proj), Verdict::Allow(_)));
        assert_eq!(not.evaluate("just build", &proj), Verdict::Prompt);
        // the project's deny rule is ignored too when untrusted
        assert!(matches!(
            not.evaluate("make clean", &proj),
            Verdict::Allow(_)
        ));
    }

    #[test]
    fn git_in_a_repository_inside_the_workspace_asks() {
        let d = tempfile::tempdir().unwrap();
        let ws = d.path().join("ws");
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::write(ws.join(".git"), "gitdir: elsewhere").unwrap();
        // A nested clone, and a bare repository committed as plain files.
        std::fs::create_dir_all(ws.join("nested/.git")).unwrap();
        std::fs::create_dir_all(ws.join("bare/objects")).unwrap();
        std::fs::create_dir_all(ws.join("bare/sub")).unwrap();
        std::fs::write(ws.join("bare/HEAD"), "ref: refs/heads/main").unwrap();
        let policy = CommandPolicy {
            user_dir: d.path().join("user"),
            trusted: true,
            scope: ReadScope::new(std::slice::from_ref(&ws), |_| None),
        };
        for own in [&ws, &ws.join("src")] {
            let v = policy.evaluate("git status", own);
            assert_eq!(v, Verdict::Allow("read-only".into()), "{own:?}");
        }
        for foreign in ["nested", "bare", "bare/sub"] {
            let cwd = ws.join(foreign);
            assert_eq!(
                policy.evaluate("git status", &cwd),
                Verdict::Prompt,
                "{foreign}"
            );
            assert_eq!(
                policy.evaluate("pwd; git log -p", &cwd),
                Verdict::Prompt,
                "{foreign}"
            );
            assert_eq!(
                policy.evaluate("ls", &cwd),
                Verdict::Allow("read-only".into())
            );
        }
    }

    #[test]
    fn escalation_requests_are_detected() {
        assert!(!asks_for_escalation(
            &json!({"command": "ls", "reason": null})
        ));
        assert!(!asks_for_escalation(
            &json!({"command": "ls", "additionalPermissions": null})
        ));
        assert!(asks_for_escalation(&json!({"reason": "needs network"})));
        assert!(asks_for_escalation(
            &json!({"additionalPermissions": {"network": {"enabled": true}}})
        ));
        assert!(asks_for_escalation(
            &json!({"networkApprovalContext": {"host": "x"}})
        ));
        assert!(asks_for_escalation(
            &json!({"sandbox_permissions": "require_escalated"})
        ));
    }

    #[test]
    fn globs() {
        assert!(glob("a*c", "abc"));
        assert!(glob("a*c", "ac"));
        assert!(!glob("a*c", "abd"));
        assert!(glob("*", "x y"));
        assert!(glob("g * --x", "g a b --x"));
        assert!(!glob("ab*ab", "ab"));
    }
}
