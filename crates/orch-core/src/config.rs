//! Daemon configuration (`~/.config/orch/config.toml`, override `ORCH_CONFIG`).
//! Data dir: `~/.local/share/orch` (override `ORCH_DATA_DIR`).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Bind address for HTTP/WS.
    pub bind: String,
    /// Root of the repo tree, e.g. `~/src`. Layout: `<root>/<host>/<owner>/<repo>/`.
    pub repos_root: PathBuf,
    /// Default worktree pool size per repo.
    pub pool_size: u32,
    /// Branch prefix, `<prefix>/<task-slug>`. Empty = no prefix.
    pub branch_prefix: String,
    /// Max concurrently running sessions.
    pub max_sessions: u32,
    /// Minutes before an idle session process is reaped.
    pub idle_reap_minutes: u32,
    /// Path to the `claude` binary.
    pub claude_bin: String,
    /// Default permission mode passed to claude.
    pub permission_mode: String,
    /// Per task-kind permission mode overrides (`work`, `review`, `triage`, `scratch`);
    /// kinds not listed use `permission_mode`.
    pub permission_modes: BTreeMap<String, String>,
    /// Optional default model.
    pub model: Option<String>,
    /// Days to keep snapshot refs after a task is done (0 = prune immediately).
    pub snapshot_retention_days: u32,
    /// Directory with the built web client to serve at `/` (optional).
    pub web_dir: Option<PathBuf>,
    /// Data dir override (normally derived from ORCH_DATA_DIR / default).
    pub data_dir: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:7878".into(),
            repos_root: home().join("src"),
            pool_size: 3,
            branch_prefix: String::new(),
            max_sessions: 6,
            idle_reap_minutes: 30,
            claude_bin: "claude".into(),
            permission_mode: "default".into(),
            permission_modes: BTreeMap::from([
                ("review".to_string(), "plan".to_string()),
                ("triage".to_string(), "plan".to_string()),
            ]),
            model: None,
            snapshot_retention_days: 7,
            web_dir: None,
            data_dir: None,
        }
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

impl Config {
    /// Parse from TOML text (missing keys take defaults).
    pub fn from_toml(s: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(s)
    }

    /// Config file path: `ORCH_CONFIG` or `~/.config/orch/config.toml`.
    pub fn default_path() -> PathBuf {
        std::env::var_os("ORCH_CONFIG")
            .map(PathBuf::from)
            .unwrap_or_else(|| home().join(".config/orch/config.toml"))
    }

    /// Load from a path; a missing file yields defaults.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        match std::fs::read_to_string(path) {
            Ok(s) => Ok(Self::from_toml(&s)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Data dir: config `data_dir`, else `ORCH_DATA_DIR`, else `~/.local/share/orch`.
    pub fn data_dir(&self) -> PathBuf {
        if let Some(p) = std::env::var_os("ORCH_DATA_DIR") {
            return PathBuf::from(p);
        }
        self.data_dir
            .clone()
            .unwrap_or_else(|| home().join(".local/share/orch"))
    }

    /// SQLite database path.
    pub fn db_path(&self) -> PathBuf {
        self.data_dir().join("orch.db")
    }

    /// Bearer token file path (0600).
    pub fn token_path(&self) -> PathBuf {
        self.data_dir().join("token")
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("config io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("config parse error: {0}")]
    Parse(#[from] toml::de::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_partial_toml() {
        let c = Config::from_toml("").unwrap();
        assert_eq!(c.bind, "127.0.0.1:7878");
        let c = Config::from_toml("pool_size = 5\nbind = \"0.0.0.0:1\"").unwrap();
        assert_eq!(c.pool_size, 5);
        assert_eq!(c.max_sessions, 6);
    }

    #[test]
    fn missing_file_gives_defaults() {
        let c = Config::load(Path::new("/nonexistent/orch.toml")).unwrap();
        assert_eq!(c, Config::default());
    }
}
