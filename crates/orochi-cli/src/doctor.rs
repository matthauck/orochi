//! `orochi doctor`: local, network-free environment checks with a fix hint per failure.

use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    /// Optional feature missing; does not fail the run.
    Warn,
    Fail,
}

#[derive(Debug, Clone)]
pub struct Check {
    pub level: Level,
    pub name: &'static str,
    pub detail: String,
    pub hint: Option<String>,
}

impl Check {
    pub fn ok(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            level: Level::Ok,
            name,
            detail: detail.into(),
            hint: None,
        }
    }
    pub fn warn(name: &'static str, detail: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            level: Level::Warn,
            name,
            detail: detail.into(),
            hint: Some(hint.into()),
        }
    }
    pub fn fail(name: &'static str, detail: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            level: Level::Fail,
            name,
            detail: detail.into(),
            hint: Some(hint.into()),
        }
    }

    pub fn render(&self) -> String {
        let mark = match self.level {
            Level::Ok => "\u{2713}",
            Level::Warn => "-",
            Level::Fail => "\u{2717}",
        };
        let mut s = format!("{mark} {:<14} {}", self.name, self.detail);
        if self.level != Level::Ok {
            if let Some(h) = &self.hint {
                s.push_str(&format!("\n    fix: {h}"));
            }
        }
        s
    }
}

/// Find `bin` on PATH (or use it directly when it contains a slash).
pub fn which(bin: &str) -> Option<PathBuf> {
    if bin.contains('/') {
        let p = PathBuf::from(bin);
        return p.is_file().then_some(p);
    }
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|d| d.join(bin))
            .find(|p| p.is_file())
    })
}

/// Parse `major.minor.patch` out of text like `2.1.4 (Claude Code)` or `git version 2.43.0`.
pub fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    text.split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .filter(|t| t.contains('.'))
        .find_map(|tok| {
            let mut it = tok.trim_matches('.').split('.').map(|n| n.parse::<u32>());
            match (it.next(), it.next(), it.next()) {
                (Some(Ok(a)), Some(Ok(b)), c) => Some((a, b, c.and_then(Result::ok).unwrap_or(0))),
                _ => None,
            }
        })
}

fn run_version(bin: &Path, arg: &str) -> Option<String> {
    let out = Command::new(bin).arg(arg).output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn check_git() -> Check {
    match which("git") {
        Some(p) => Check::ok(
            "git",
            run_version(&p, "--version").unwrap_or_else(|| p.display().to_string()),
        ),
        None => Check::fail("git", "not found on PATH", "install git"),
    }
}

pub fn check_claude(bin: &str) -> Check {
    let Some(p) = which(bin) else {
        return Check::fail(
            "claude",
            format!("`{bin}` not found on PATH"),
            "install Claude Code (https://claude.com/claude-code), run `claude` once to log in, or set `claude_bin` in the config",
        );
    };
    let text = run_version(&p, "--version").unwrap_or_default();
    match parse_version(&text) {
        Some((a, b, _)) if (a, b) >= (2, 1) => Check::ok("claude", text),
        Some(_) => Check::fail(
            "claude",
            format!("{text} is too old (need >= 2.1)"),
            "update Claude Code (`claude update`)",
        ),
        None => Check::warn(
            "claude",
            format!("found {} but could not read its version", p.display()),
            "make sure `claude --version` works",
        ),
    }
}

/// What `check_codex` found out about the binary (split from the process calls so the
/// verdicts are testable).
pub struct CodexProbe {
    pub bin: Option<PathBuf>,
    pub version: Option<String>,
    /// `codex login status`: whether it exited 0, and what it said.
    pub login: Option<(bool, String)>,
}

/// Run `codex --version` and `codex login status` (both local; no network).
pub fn probe_codex(bin: Option<PathBuf>) -> CodexProbe {
    let version = bin.as_deref().and_then(|b| run_version(b, "--version"));
    let login = bin.as_deref().and_then(|b| {
        let out = Command::new(b).args(["login", "status"]).output().ok()?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        Some((out.status.success(), text.trim().to_string()))
    });
    CodexProbe {
        bin,
        version,
        login,
    }
}

/// Codex is optional: it runs OpenAI models. Missing or logged out is a warning.
pub fn check_codex(p: &CodexProbe) -> Check {
    let Some(bin) = &p.bin else {
        return Check::warn(
            "codex",
            "not found (optional, for OpenAI models)",
            "install the ChatGPT desktop app or Codex CLI (`codex` on PATH), or set `codex_bin` in the config",
        );
    };
    let version = p
        .version
        .clone()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| bin.display().to_string());
    match &p.login {
        Some((true, text)) => Check::ok(
            "codex",
            format!("{version}; {}", text.lines().next().unwrap_or("logged in")),
        ),
        Some((false, _)) => Check::warn(
            "codex",
            format!("{version}; not logged in"),
            "run `codex login`",
        ),
        None => Check::warn(
            "codex",
            format!(
                "found {} but `codex login status` did not run",
                bin.display()
            ),
            "make sure `codex login status` works",
        ),
    }
}

pub fn check_tmux(bin: &str) -> Check {
    match which(bin) {
        Some(_) => Check::ok("tmux", "found (needed only for the claude-tmux harness)"),
        None => Check::warn(
            "tmux",
            "not found (optional)",
            "install tmux only if you want the interactive `claude-tmux` harness",
        ),
    }
}

/// GitHub auth presence without any network call: `gh` installed, or a token in the environment.
/// Only matters for the PR inbox.
pub fn check_github(home: Option<&Path>) -> Check {
    let env_token = ["GH_TOKEN", "GITHUB_TOKEN"]
        .iter()
        .any(|k| std::env::var(k).map(|v| !v.is_empty()).unwrap_or(false));
    if env_token {
        return Check::ok("github auth", "GH_TOKEN / GITHUB_TOKEN is set");
    }
    let hosts = home.map(|h| h.join(".config/gh/hosts.yml"));
    let has_gh = which("gh").is_some();
    let logged_in = hosts.as_deref().map(Path::is_file).unwrap_or(false);
    match (has_gh, logged_in) {
        (true, true) => Check::ok("github auth", "gh is installed and has a login"),
        (true, false) => Check::warn(
            "github auth",
            "gh found but not logged in (optional, PR inbox only)",
            "run `gh auth login`, or export GH_TOKEN",
        ),
        _ => Check::warn(
            "github auth",
            "no gh and no GH_TOKEN (optional, PR inbox only)",
            "install gh and run `gh auth login`, or export GH_TOKEN",
        ),
    }
}

/// The shared Bazel pool (`[bazel]`): whether its executor is installed. Never fails the run;
/// the pool is used only in repos that enable it.
pub fn check_bazel_pool(
    cfg: &orochi_core::BazelConfig,
    data_dir: &Path,
    path_var: Option<&str>,
) -> Check {
    use orochi_core::bazel_pool::PoolMode;
    match cfg.mode() {
        PoolMode::Off => Check::ok("bazel pool", "off"),
        PoolMode::Remote(url) => Check::ok("bazel pool", format!("remote executor {url}")),
        PoolMode::Local => match orochi_daemon::bazel_install::resolve_executor(
            &cfg.executor,
            data_dir,
            path_var,
        ) {
            Some(p) => Check::ok("bazel pool", format!("executor {}", p.display())),
            None => Check::warn(
                "bazel pool",
                format!("executor `{}` not installed (optional)", cfg.executor),
                "run `orochi install` if a repo enables `[bazel] pool` (docs/build-resources.md)",
            ),
        },
    }
}

/// `[limits] cgroups` (Linux only): `systemd-run` for per-session scopes, and swap for
/// `MemoryHigh` to push into. `swap_kb` is `SwapTotal` from /proc/meminfo.
pub fn check_session_scopes(
    cfg: &orochi_core::LimitsConfig,
    linux: bool,
    systemd_run: Option<&Path>,
    swap_kb: Option<u64>,
) -> Check {
    const NAME: &str = "session cgroups";
    if !linux {
        return Check::ok(NAME, "not on this OS (Linux only)");
    }
    if !cfg.cgroups {
        return Check::ok(NAME, "off ([limits] cgroups = false)");
    }
    if systemd_run.is_none() {
        return Check::warn(
            NAME,
            "systemd-run not found: sessions share the daemon's cgroup",
            "install systemd, or set `[limits] cgroups = false` (docs/build-resources.md)",
        );
    }
    if swap_kb == Some(0) {
        return Check::warn(
            NAME,
            "no swap: a session over its memory limit stalls instead of swapping",
            "enable zram (e.g. the zram-generator or zram-tools package) or a swap file",
        );
    }
    Check::ok(
        NAME,
        format!(
            "per-session scopes in orochi-sessions.slice (MemoryHigh {}, slice MemoryMax {})",
            or_none(&cfg.session_memory_high),
            or_none(&cfg.sessions_memory_max)
        ),
    )
}

fn or_none(v: &str) -> &str {
    if v.trim().is_empty() {
        "none"
    } else {
        v
    }
}

pub fn check_web(dir: Option<&Path>) -> Check {
    match dir {
        Some(d) if d.join("index.html").is_file() => {
            Check::ok("web assets", d.display().to_string())
        }
        _ => Check::fail(
            "web assets",
            "not found",
            "from the repo run `make web` (or `make run`); after `make install` they are found automatically",
        ),
    }
}

pub fn check_config(path: &Path, parse: Result<(), String>) -> Check {
    match parse {
        Ok(()) if path.is_file() => Check::ok("config", path.display().to_string()),
        Ok(()) => Check::ok(
            "config",
            format!(
                "{} (absent, using defaults; `orochi init` writes a starter)",
                path.display()
            ),
        ),
        Err(e) => Check::fail(
            "config",
            format!("{}: {e}", path.display()),
            "fix the TOML syntax or key named above",
        ),
    }
}

pub fn check_daemon(url: &str, running: bool) -> Check {
    if running {
        Check::ok("daemon", format!("running at {url}"))
    } else {
        Check::warn(
            "daemon",
            format!("not reachable at {url}"),
            "start it with `make run` (from the repo) or `orochi daemon`",
        )
    }
}

/// Print all checks; returns true when none failed.
pub fn report(checks: &[Check]) -> bool {
    for c in checks {
        println!("{}", c.render());
    }
    !checks.iter().any(|c| c.level == Level::Fail)
}

#[cfg(test)]
mod tests {

    #[test]
    fn session_scopes_need_systemd_run_and_swap() {
        use super::*;
        let cfg = orochi_core::LimitsConfig::default();
        let sr = Path::new("/usr/bin/systemd-run");
        assert!(matches!(
            check_session_scopes(&cfg, false, None, None).level,
            Level::Ok
        ));
        assert!(matches!(
            check_session_scopes(&cfg, true, None, Some(1)).level,
            Level::Warn
        ));
        assert!(matches!(
            check_session_scopes(&cfg, true, Some(sr), Some(0)).level,
            Level::Warn
        ));
        let ok = check_session_scopes(&cfg, true, Some(sr), Some(1024));
        assert!(matches!(ok.level, Level::Ok), "{}", ok.detail);
        let off = orochi_core::LimitsConfig {
            cgroups: false,
            ..cfg
        };
        assert!(matches!(
            check_session_scopes(&off, true, None, Some(0)).level,
            Level::Ok
        ));
    }
    use super::*;

    #[test]
    fn bazel_pool_is_optional() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = orochi_core::BazelConfig::default();
        let missing = check_bazel_pool(&cfg, dir.path(), Some("/nonexistent"));
        assert_eq!(missing.level, Level::Warn);
        assert!(missing.hint.unwrap().contains("orochi install"));
        let bin = orochi_daemon::bazel_install::bin_dir(dir.path());
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("nativelink"), "").unwrap();
        let found = check_bazel_pool(&cfg, dir.path(), None);
        assert_eq!(found.level, Level::Ok);
        assert!(found.detail.contains("nativelink"));
        cfg.pool = "off".into();
        assert_eq!(check_bazel_pool(&cfg, dir.path(), None).detail, "off");
    }

    #[test]
    fn versions_parse() {
        assert_eq!(parse_version("2.1.4 (Claude Code)"), Some((2, 1, 4)));
        assert_eq!(parse_version("git version 2.43.0"), Some((2, 43, 0)));
        assert_eq!(parse_version("2.0"), Some((2, 0, 0)));
        assert_eq!(parse_version("nothing"), None);
    }

    #[test]
    fn codex_is_optional_and_reports_its_login() {
        let probe = |bin: Option<&str>, version: Option<&str>, login: Option<(bool, &str)>| {
            check_codex(&CodexProbe {
                bin: bin.map(PathBuf::from),
                version: version.map(String::from),
                login: login.map(|(ok, t)| (ok, t.to_string())),
            })
        };
        let missing = probe(None, None, None);
        assert_eq!(missing.level, Level::Warn);
        assert!(missing.detail.contains("not found"));
        let ok = probe(
            Some("/c"),
            Some("codex-cli 0.177.1"),
            Some((true, "Logged in using ChatGPT")),
        );
        assert_eq!(ok.level, Level::Ok);
        assert!(ok.detail.contains("0.177.1") && ok.detail.contains("Logged in using ChatGPT"));
        let out = probe(
            Some("/c"),
            Some("codex-cli 0.177.1"),
            Some((false, "Not logged in")),
        );
        assert_eq!(out.level, Level::Warn);
        assert!(out.detail.contains("not logged in"));
        assert_eq!(probe(Some("/c"), None, None).level, Level::Warn);
    }

    #[test]
    fn web_check_needs_index() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(check_web(Some(d.path())).level, Level::Fail);
        std::fs::write(d.path().join("index.html"), "x").unwrap();
        assert_eq!(check_web(Some(d.path())).level, Level::Ok);
    }

    #[test]
    fn render_includes_hint_only_when_not_ok() {
        assert!(Check::fail("x", "bad", "do y")
            .render()
            .contains("fix: do y"));
        assert!(!Check::ok("x", "fine").render().contains("fix"));
    }
}
