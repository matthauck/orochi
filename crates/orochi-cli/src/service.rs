//! `orochi service install`: generate a launchd plist (macOS) or systemd user unit (Linux).

use std::path::{Path, PathBuf};

pub const LAUNCHD_LABEL: &str = "dev.orochi.daemon";

/// How long launchd lets the daemon stop its sessions before it kills it. Its default can be as
/// short as 5 seconds.
const EXIT_TIMEOUT_SECS: u32 = 30;

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Environment worth carrying into the service (launchd/systemd have a minimal PATH, and the
/// daemon needs `git` and `claude`).
pub fn service_env() -> Vec<(String, String)> {
    [
        "PATH",
        "HOME",
        "OROCHI_CONFIG",
        "OROCHI_DATA_DIR",
        "SSH_AUTH_SOCK",
    ]
    .iter()
    .filter_map(|k| std::env::var(k).ok().map(|v| (k.to_string(), v)))
    .collect()
}

pub fn launchd_plist(exe: &Path, env: &[(String, String)], log: &Path) -> String {
    let env_xml: String = env
        .iter()
        .map(|(k, v)| {
            format!(
                "    <key>{}</key>\n    <string>{}</string>\n",
                xml_escape(k),
                xml_escape(v)
            )
        })
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LAUNCHD_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>daemon</string>
    <string>--foreground</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict>
{env_xml}  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>ExitTimeOut</key>
  <integer>{EXIT_TIMEOUT_SECS}</integer>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"#,
        exe = xml_escape(&exe.display().to_string()),
        log = xml_escape(&log.display().to_string()),
    )
}

fn systemd_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

pub fn systemd_unit(exe: &Path, env: &[(String, String)]) -> String {
    let env_lines: String = env
        .iter()
        .map(|(k, v)| format!("Environment={}\n", systemd_quote(&format!("{k}={v}"))))
        .collect();
    format!(
        "[Unit]\nDescription=orochi agent workflow orchestrator\nAfter=network-online.target\n\n\
         [Service]\nExecStart={} daemon --foreground\nRestart=on-failure\nRestartSec=3\n{env_lines}\n\
         [Install]\nWantedBy=default.target\n",
        systemd_quote(&exe.display().to_string())
    )
}

/// Where the unit file goes and the command that loads it.
pub struct Plan {
    pub path: PathBuf,
    pub contents: String,
    pub load_cmd: String,
}

pub fn plan(exe: &Path, data_dir: &Path) -> anyhow::Result<Plan> {
    let home =
        dirs::home_dir().ok_or_else(|| anyhow::anyhow!("cannot determine home directory"))?;
    let env = service_env();
    if cfg!(target_os = "macos") {
        let path = home
            .join("Library/LaunchAgents")
            .join(format!("{LAUNCHD_LABEL}.plist"));
        let log = data_dir.join("daemon.log");
        Ok(Plan {
            contents: launchd_plist(exe, &env, &log),
            load_cmd: format!("launchctl bootstrap gui/$(id -u) {}", path.display()),
            path,
        })
    } else {
        let path = home.join(".config/systemd/user/orochi.service");
        Ok(Plan {
            contents: systemd_unit(exe, &env),
            load_cmd:
                "systemctl --user daemon-reload && systemctl --user enable --now orochi.service"
                    .to_string(),
            path,
        })
    }
}

/// Linux: a systemd user service stops when you log out and does not start at boot unless the
/// user lingers. On a remote dev box that is the whole point, so say how to turn it on.
pub fn linger_hint() -> Option<String> {
    if cfg!(target_os = "macos") {
        return None;
    }
    let user = std::env::var("USER").ok().filter(|u| !u.is_empty())?;
    let out = std::process::Command::new("loginctl")
        .args(["show-user", &user, "--property=Linger"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    linger_hint_for(&user, text.trim())
}

fn linger_hint_for(user: &str, show_user: &str) -> Option<String> {
    (show_user != "Linger=yes").then(|| {
        format!(
            "to keep it running after you log out (and start it at boot), enable lingering:\n  loginctl enable-linger {user}"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linger_hint_only_when_not_lingering() {
        assert!(linger_hint_for("me", "Linger=yes").is_none());
        let h = linger_hint_for("me", "Linger=no").unwrap();
        assert!(h.ends_with("loginctl enable-linger me"), "{h}");
        assert!(linger_hint_for("me", "").is_some());
    }

    #[test]
    fn plist_and_unit_contain_exec() {
        let env = vec![("PATH".to_string(), "/a:/b&c".to_string())];
        let p = launchd_plist(
            Path::new("/usr/local/bin/orochi"),
            &env,
            Path::new("/tmp/log"),
        );
        assert!(p.contains("<string>/usr/local/bin/orochi</string>"));
        assert!(p.contains("/a:/b&amp;c"));
        assert!(p.contains("--foreground"));
        assert!(p.contains("<key>ExitTimeOut</key>\n  <integer>30</integer>"));
        let u = systemd_unit(Path::new("/usr/local/bin/orochi"), &env);
        assert!(u.contains("ExecStart=\"/usr/local/bin/orochi\" daemon --foreground"));
        assert!(u.contains("Environment=\"PATH=/a:/b&c\""));
    }
}
