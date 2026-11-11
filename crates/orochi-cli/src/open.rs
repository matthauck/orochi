//! Opening the web UI in a browser. `OROCHI_NO_OPEN=1` suppresses launching (the URL is printed).

use std::process::{Command, Stdio};

/// True when `OROCHI_NO_OPEN` is set to anything but empty/0.
pub fn suppressed() -> bool {
    std::env::var("OROCHI_NO_OPEN")
        .map(|v| !v.is_empty() && v != "0")
        .unwrap_or(false)
}

/// Program used to open a URL on this platform.
pub fn opener() -> Option<&'static str> {
    if cfg!(target_os = "macos") {
        Some("open")
    } else if cfg!(target_os = "linux") {
        Some("xdg-open")
    } else {
        None
    }
}

/// Try to open `url` in the default browser. Returns whether a browser was launched.
pub fn open_url(url: &str) -> bool {
    if suppressed() {
        return false;
    }
    let Some(prog) = opener() else {
        return false;
    };
    Command::new(prog)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Chromium browsers that support `--app=<url>` (a window without tabs or address bar).
#[cfg(target_os = "macos")]
const APP_BROWSERS: &[&str] = &[
    "Google Chrome",
    "Microsoft Edge",
    "Brave Browser",
    "Chromium",
];
#[cfg(not(target_os = "macos"))]
const APP_BROWSERS: &[&str] = &[
    "google-chrome",
    "google-chrome-stable",
    "chromium",
    "chromium-browser",
    "microsoft-edge",
    "brave-browser",
];

/// Open `url` in a chromeless app window of the first installed Chromium browser.
/// Returns the browser used, or None (nothing launched) so the caller can fall back.
pub fn open_app(url: &str) -> Option<&'static str> {
    if suppressed() {
        return None;
    }
    let arg = format!("--app={url}");
    for &b in APP_BROWSERS {
        let launched = if cfg!(target_os = "macos") {
            let installed = ["/Applications", "~/Applications"].iter().any(|d| {
                let d = d.replacen('~', &std::env::var("HOME").unwrap_or_default(), 1);
                std::path::Path::new(&d).join(format!("{b}.app")).exists()
            });
            installed
                && Command::new("open")
                    .args(["-na", b, "--args", &arg])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false)
        } else {
            Command::new(b)
                .arg(&arg)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .is_ok()
        };
        if launched {
            return Some(b);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_open_env_is_respected() {
        // Single test touching this variable.
        std::env::set_var("OROCHI_NO_OPEN", "1");
        assert!(suppressed());
        assert!(!open_url("http://127.0.0.1:1/"));
        assert!(open_app("http://127.0.0.1:1/").is_none());
        std::env::set_var("OROCHI_NO_OPEN", "0");
        assert!(!suppressed());
        std::env::remove_var("OROCHI_NO_OPEN");
    }
}
