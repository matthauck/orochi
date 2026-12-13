//! The user's login-shell environment (`[env] login_shell`).
//!
//! A daemon started by launchd/systemd (or from a non-login shell) lacks what the user's
//! shell rc files set up: `PATH` additions, version-manager shims, tokens exported in
//! `~/.zshrc`, ... Agent sessions and `!` commands should behave as if launched from the
//! user's terminal, so the daemon runs `$SHELL -l -i -c` once, captures `env -0` bracketed by
//! random markers (so rc-file noise on stdout is ignored), drops terminal/session-specific
//! variables, and caches the result as the base environment for spawns.
//!
//! The value is resolved in the background at startup, refreshed on config reload and, when
//! older than [`TTL`], asynchronously at the next use. Only the very first use waits, and at
//! most [`RESOLVE_TIMEOUT`]. On failure the daemon's own environment is used (`None`).

use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::AsyncReadExt;
use tokio::sync::watch;

/// Longest a resolve may take before the shell is killed.
pub const RESOLVE_TIMEOUT: Duration = Duration::from_secs(10);
/// A cached environment older than this is refreshed (in the background) at the next use.
pub const TTL: Duration = Duration::from_secs(10 * 60);

/// A resolved environment, in the order the shell printed it.
pub type EnvVars = Arc<Vec<(String, String)>>;

/// Variables that describe the user's terminal or shell session rather than their setup.
const DROP: &[&str] = &[
    "PWD",
    "OLDPWD",
    "SHLVL",
    "_",
    "TERM",
    "COLORTERM",
    "COLUMNS",
    "LINES",
    "TERM_SESSION_ID",
    "SHELL_SESSION_ID",
    "WINDOWID",
    "TMUX",
    "TMUX_PANE",
    "STY",
    "SSH_TTY",
    "GPG_TTY",
    "PS1",
    "PS2",
    "PS3",
    "PS4",
    "PROMPT",
    "RPROMPT",
    "PROMPT_COMMAND",
    "ZDOTDIR_SESSION",
];

/// Prefixes of terminal-emulator and session-specific variables.
const DROP_PREFIXES: &[&str] = &[
    "TERM_PROGRAM",
    "LC_TERMINAL",
    "ITERM_",
    "VSCODE_",
    "WEZTERM_",
    "KITTY_",
    "GHOSTTY_",
    "ALACRITTY_",
    "KONSOLE_",
    "VTE_",
    "WT_",
    "BASH_FUNC_",
];

fn valid_key(k: &str) -> bool {
    let mut chars = k.chars();
    matches!(chars.next(), Some(c) if c == '_' || c.is_ascii_alphabetic())
        && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

/// Whether `key` is kept in the base environment.
pub fn keep_var(key: &str) -> bool {
    valid_key(key) && !DROP.contains(&key) && !DROP_PREFIXES.iter().any(|p| key.starts_with(p))
}

/// Parse the `env -0` dump between `start` and `end` in `out`, dropping invalid and
/// terminal/session-specific variables. `None` when the markers are missing.
pub fn parse_env_dump(out: &[u8], start: &str, end: &str) -> Option<Vec<(String, String)>> {
    let from = find(out, start.as_bytes())? + start.len();
    let len = find(&out[from..], end.as_bytes())?;
    let mut vars: Vec<(String, String)> = Vec::new();
    for item in out[from..from + len].split(|b| *b == 0) {
        let Ok(item) = std::str::from_utf8(item) else {
            continue;
        };
        let Some((k, v)) = item.split_once('=') else {
            continue;
        };
        if !keep_var(k) {
            continue;
        }
        match vars.iter_mut().find(|(ek, _)| ek == k) {
            Some(e) => e.1 = v.to_string(),
            None => vars.push((k.to_string(), v.to_string())),
        }
    }
    Some(vars)
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// The user's shell: `$SHELL`, else `/bin/sh`.
pub fn default_shell() -> String {
    std::env::var("SHELL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "/bin/sh".into())
}

/// Run `shell -l -i -c` and capture its environment.
pub async fn resolve(shell: &str, timeout: Duration) -> Result<Vec<(String, String)>, String> {
    let tag = crate::auth::random_token();
    let start = format!("__OROCHI_ENV_START_{}__", &tag[..16]);
    let end = format!("__OROCHI_ENV_END_{}__", &tag[..16]);
    let script = format!("printf '%s' '{start}'; env -0; printf '%s' '{end}'");
    let mut cmd = tokio::process::Command::new(shell);
    cmd.args(["-l", "-i", "-c", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if let Some(home) = std::env::var_os("HOME") {
        cmd.current_dir(home);
    }
    // SAFETY: setsid(2) is async-signal-safe and touches no memory of the parent. It detaches
    // the shell from any controlling terminal so `-i` cannot grab or stop on one.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().map_err(|e| format!("starting {shell}: {e}"))?;
    let pgid = child.id().map_or(0, |p| p as i32);
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "no stdout pipe".to_string())?;
    let mut out = Vec::new();
    let read = async {
        // The markers bracket the dump, so stop reading once the end marker arrives: a
        // process the rc files left in the background may hold the pipe open.
        let mut chunk = [0u8; 16 * 1024];
        loop {
            let n = stdout.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&chunk[..n]);
            if find(&out, end.as_bytes()).is_some() {
                break;
            }
        }
        Ok::<_, std::io::Error>(())
    };
    let res = tokio::time::timeout(timeout, read).await;
    kill_group(pgid);
    let _ = child.wait().await;
    match res {
        Err(_) => return Err(format!("{shell} -l -i took longer than {timeout:?}")),
        Ok(Err(e)) => return Err(format!("reading {shell} output: {e}")),
        Ok(Ok(())) => {}
    }
    parse_env_dump(&out, &start, &end)
        .ok_or_else(|| format!("{shell} -l -i did not print its environment"))
}

fn kill_group(pgid: i32) {
    if pgid > 0 {
        // SAFETY: kill(2) has no memory-safety preconditions; the shell leads its own group.
        unsafe {
            libc::kill(-pgid, libc::SIGKILL);
        }
    }
}

#[derive(Default)]
struct Inner {
    /// Set by the daemon at startup; until then (and in tests that don't opt in) [`get`]
    /// returns `None` and nothing is resolved.
    active: bool,
    enabled: bool,
    shell: String,
    cached: Option<(Instant, EnvVars)>,
    failed_at: Option<Instant>,
    in_flight: bool,
}

/// The cached login-shell environment.
pub struct UserEnv {
    inner: Mutex<Inner>,
    /// Bumped whenever a resolve finishes.
    done: watch::Sender<u64>,
}

impl Default for UserEnv {
    fn default() -> Self {
        Self::new()
    }
}

impl UserEnv {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                shell: default_shell(),
                ..Inner::default()
            }),
            done: watch::channel(0).0,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The shell `!` commands run in and the environment is resolved from.
    pub fn shell(&self) -> String {
        self.lock().shell.clone()
    }

    /// Use another shell (tests). Drops the cached environment.
    pub fn set_shell(&self, shell: impl Into<String>) {
        let mut g = self.lock();
        g.shell = shell.into();
        g.cached = None;
        g.failed_at = None;
    }

    /// Test hook: use `vars` as the base environment of every spawn (as if resolved now), so a
    /// test's shells do not read the user's real home and profile.
    #[doc(hidden)]
    pub fn set_env_for_test(&self, vars: Vec<(String, String)>) {
        let mut g = self.lock();
        g.active = true;
        g.enabled = true;
        g.cached = Some((Instant::now(), Arc::new(vars)));
        g.failed_at = None;
    }

    /// Start using the login-shell environment (`login_shell` from the config) and resolve it
    /// in the background.
    pub fn activate(self: &Arc<Self>, login_shell: bool) {
        self.lock().active = true;
        self.set_enabled(login_shell);
    }

    /// Apply `[env] login_shell` after a config reload: re-resolve when on, forget when off.
    /// No-op until [`activate`](Self::activate).
    pub fn set_enabled(self: &Arc<Self>, login_shell: bool) {
        {
            let mut g = self.lock();
            if !g.active {
                return;
            }
            g.enabled = login_shell;
            if !login_shell {
                g.cached = None;
                g.failed_at = None;
                return;
            }
        }
        self.refresh();
    }

    /// Resolve again in the background (unless a resolve is already running).
    pub fn refresh(self: &Arc<Self>) {
        let shell = {
            let mut g = self.lock();
            if !g.active || !g.enabled || g.in_flight {
                return;
            }
            g.in_flight = true;
            g.shell.clone()
        };
        let this = self.clone();
        tokio::spawn(async move {
            let res = resolve(&shell, RESOLVE_TIMEOUT).await;
            {
                let mut g = this.lock();
                g.in_flight = false;
                // A reload may have turned it off, or a test swapped the shell, meanwhile.
                if g.enabled && g.shell == shell {
                    match res {
                        Ok(vars) => {
                            tracing::debug!(%shell, vars = vars.len(), "resolved login-shell environment");
                            g.cached = Some((Instant::now(), Arc::new(vars)));
                            g.failed_at = None;
                        }
                        Err(e) => {
                            tracing::warn!(
                                error = %e,
                                "could not resolve the login-shell environment; using the daemon's own \
                                 (set [env] login_shell = false to stop trying)"
                            );
                            g.failed_at = Some(Instant::now());
                        }
                    }
                }
            }
            this.done.send_modify(|n| *n += 1);
        });
    }

    /// The base environment for a spawn, or `None` to inherit the daemon's. Waits (up to the
    /// resolve timeout) only when nothing was resolved or attempted yet.
    pub async fn get(self: &Arc<Self>) -> Option<EnvVars> {
        let mut rx = {
            let g = self.lock();
            if !g.active || !g.enabled {
                return None;
            }
            let stale = |at: Instant| at.elapsed() > TTL;
            if let Some((at, env)) = &g.cached {
                let (at, env) = (*at, env.clone());
                drop(g);
                if stale(at) {
                    self.refresh();
                }
                return Some(env);
            }
            if let Some(at) = g.failed_at {
                drop(g);
                if stale(at) {
                    self.refresh();
                }
                return None;
            }
            self.done.subscribe()
        };
        self.refresh();
        let wait = async {
            loop {
                if rx.changed().await.is_err() {
                    return;
                }
                let g = self.lock();
                if g.cached.is_some() || g.failed_at.is_some() || !g.in_flight {
                    return;
                }
            }
        };
        let _ = tokio::time::timeout(RESOLVE_TIMEOUT + Duration::from_secs(1), wait).await;
        let g = self.lock();
        if !g.enabled {
            return None;
        }
        g.cached.as_ref().map(|(_, env)| env.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dump(noise_before: &str, vars: &[&str], noise_after: &str) -> Vec<u8> {
        let mut out = noise_before.as_bytes().to_vec();
        out.extend_from_slice(b"<S>");
        for v in vars {
            out.extend_from_slice(v.as_bytes());
            out.push(0);
        }
        out.extend_from_slice(b"<E>");
        out.extend_from_slice(noise_after.as_bytes());
        out
    }

    #[test]
    fn parses_the_dump_between_markers_and_ignores_rc_noise() {
        let out = dump(
            "Welcome!\nPATH=/evil\0",
            &[
                "PATH=/opt/bin:/usr/bin",
                "MULTI=line one\nline two",
                "EQ=a=b",
                "EMPTY=",
            ],
            "bye\0X=1\0",
        );
        let vars = parse_env_dump(&out, "<S>", "<E>").unwrap();
        assert_eq!(
            vars,
            vec![
                ("PATH".into(), "/opt/bin:/usr/bin".into()),
                ("MULTI".into(), "line one\nline two".into()),
                ("EQ".into(), "a=b".into()),
                ("EMPTY".into(), "".into()),
            ]
        );
    }

    #[test]
    fn missing_markers_is_a_failure() {
        assert!(parse_env_dump(b"PATH=/x\0", "<S>", "<E>").is_none());
        assert!(parse_env_dump(b"<S>PATH=/x\0", "<S>", "<E>").is_none());
        assert_eq!(parse_env_dump(b"<S><E>", "<S>", "<E>"), Some(vec![]));
    }

    #[test]
    fn drops_terminal_and_session_vars_and_invalid_entries() {
        let out = dump(
            "",
            &[
                "PWD=/home/u",
                "OLDPWD=/",
                "SHLVL=2",
                "_=/usr/bin/env",
                "TERM=xterm-256color",
                "TERM_SESSION_ID=w0t0p0",
                "TERM_PROGRAM=iTerm.app",
                "TERM_PROGRAM_VERSION=3.5",
                "ITERM_SESSION_ID=x",
                "TMUX=/tmp/tmux",
                "VSCODE_PID=1",
                "LC_TERMINAL=iTerm2",
                "BASH_FUNC_foo%%=() { :; }",
                "1BAD=x",
                "no equals sign",
                "=novalue",
                "HOME=/home/u",
                "GOPATH=/home/u/go",
                "LANG=en_US.UTF-8",
                "HOME=/home/u2",
            ],
            "",
        );
        let vars = parse_env_dump(&out, "<S>", "<E>").unwrap();
        assert_eq!(
            vars,
            vec![
                ("HOME".into(), "/home/u2".into()),
                ("GOPATH".into(), "/home/u/go".into()),
                ("LANG".into(), "en_US.UTF-8".into()),
            ]
        );
    }

    #[test]
    fn skips_non_utf8_entries() {
        let mut out = b"<S>A=1\0B=\xff\xfe\0C=3\0<E>".to_vec();
        out.push(b'\n');
        let vars = parse_env_dump(&out, "<S>", "<E>").unwrap();
        assert_eq!(
            vars,
            vec![("A".into(), "1".into()), ("C".into(), "3".into())]
        );
    }

    #[tokio::test]
    async fn resolves_from_a_shell_and_ignores_its_noise() {
        let dir = tempfile::tempdir().unwrap();
        let sh = dir.path().join("fakesh");
        std::fs::write(
            &sh,
            "#!/bin/sh\n\
             # Called as: fakesh -l -i -c SCRIPT\n\
             echo 'rc noise on stdout'\n\
             echo 'rc noise on stderr' >&2\n\
             export FAKE_LOGIN_VAR=hello\n\
             export TERM_SESSION_ID=dropme\n\
             exec /bin/sh -c \"$4\"\n",
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let vars = resolve(sh.to_str().unwrap(), Duration::from_secs(5))
            .await
            .unwrap();
        assert!(vars.contains(&("FAKE_LOGIN_VAR".into(), "hello".into())));
        assert!(!vars
            .iter()
            .any(|(k, _)| k == "TERM_SESSION_ID" || k == "PWD"));
    }

    #[tokio::test]
    async fn a_shell_that_hangs_times_out() {
        let dir = tempfile::tempdir().unwrap();
        let sh = dir.path().join("hangsh");
        std::fs::write(&sh, "#!/bin/sh\nsleep 30\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let t0 = Instant::now();
        let err = resolve(sh.to_str().unwrap(), Duration::from_millis(300))
            .await
            .unwrap_err();
        assert!(err.contains("took longer"), "{err}");
        assert!(t0.elapsed() < Duration::from_secs(5));
    }
}
