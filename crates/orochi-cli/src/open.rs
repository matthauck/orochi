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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_open_env_is_respected() {
        // Single test touching this variable.
        std::env::set_var("OROCHI_NO_OPEN", "1");
        assert!(suppressed());
        assert!(!open_url("http://127.0.0.1:1/"));
        std::env::set_var("OROCHI_NO_OPEN", "0");
        assert!(!suppressed());
        std::env::remove_var("OROCHI_NO_OPEN");
    }
}
