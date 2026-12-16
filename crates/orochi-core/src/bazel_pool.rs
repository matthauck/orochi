//! The shared Bazel pool (`docs/build-resources.md`, part 1): its `[bazel]` config section and
//! the status the daemon reports (`GET /api/bazel-pool`, `bazel_pool` event).

use serde::{Deserialize, Serialize};

/// `[bazel]` section: one local Bazel executor per host that every task's Bazel uses through
/// the Remote Execution API, in repos whose `.orochi/repo.toml` enables it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BazelConfig {
    /// `"off"`, `"local"` (orochi runs the executor) or the URL of an existing remote executor
    /// (`grpc://` or `grpcs://`), for which orochi only injects the flags.
    pub pool: String,
    /// Executor binary used when `pool = "local"`: a path, or a name looked up in
    /// `<data_dir>/bin` (where `orochi install` puts it) and then on `PATH`.
    pub executor: String,
    /// Actions the executor runs at once; 0 = the number of cores.
    pub slots: u32,
    /// Cap on the executor's content-addressed store, in GB (least recently used entries go).
    pub store_max_gb: u32,
    /// Bazel servers exit after this many idle seconds (`startup --max_idle_secs`).
    pub server_idle_secs: u64,
    /// Heap cap for each Bazel server (`startup --host_jvm_args=-Xmx<this>`), e.g. `"4g"`;
    /// empty leaves Bazel's default.
    pub server_heap: String,
}

impl Default for BazelConfig {
    fn default() -> Self {
        Self {
            pool: "local".into(),
            executor: "nativelink".into(),
            slots: 0,
            store_max_gb: 20,
            server_idle_secs: 300,
            server_heap: "4g".into(),
        }
    }
}

/// What `[bazel] pool` asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PoolMode {
    Off,
    Local,
    /// An existing executor at this URL.
    Remote(String),
}

impl BazelConfig {
    pub fn mode(&self) -> PoolMode {
        match self.pool.trim() {
            "" | "off" => PoolMode::Off,
            "local" => PoolMode::Local,
            url => PoolMode::Remote(url.to_string()),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if let PoolMode::Remote(url) = self.mode() {
            let ok = (url.starts_with("grpc://") || url.starts_with("grpcs://"))
                && !url.contains(char::is_whitespace);
            if !ok {
                return Err(format!(
                    "bazel.pool: expected \"off\", \"local\" or a grpc:// / grpcs:// URL, got {url:?}"
                ));
            }
        }
        let heap = self.server_heap.trim();
        if !heap.is_empty() && !valid_heap(heap) {
            return Err(format!(
                "bazel.server_heap: expected a JVM size like \"4g\" or \"512m\", got {heap:?}"
            ));
        }
        Ok(())
    }

    /// `slots`, or the number of cores when 0.
    pub fn effective_slots(&self) -> u32 {
        if self.slots > 0 {
            return self.slots;
        }
        std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(4)
    }
}

/// A JVM `-Xmx` size: digits with an optional k/m/g/t suffix.
fn valid_heap(s: &str) -> bool {
    let digits = s.trim_end_matches(['k', 'K', 'm', 'M', 'g', 'G', 't', 'T']);
    !digits.is_empty() && digits.len() + 1 >= s.len() && digits.bytes().all(|b| b.is_ascii_digit())
}

/// Where the pool stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BazelPoolState {
    /// `[bazel] pool = "off"`.
    Off,
    /// Local mode, but no executor binary was found: `orochi install` puts one in place.
    NotInstalled,
    /// Ready to start; it starts when a task in a repo that enables the pool first needs it.
    Idle,
    /// The executor process is starting (or restarting after a crash).
    Starting,
    /// Serving: the executor is up (local), or the remote URL is used as is.
    Running,
    /// It exited or could not start; `message` says why. It is retried with backoff.
    Failed,
    /// `orochi install` (or `POST /api/bazel-pool/install`) is fetching the executor.
    Installing,
}

/// `GET /api/bazel-pool`, `bazel_pool` event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BazelPoolStatus {
    /// `"off"`, `"local"` or `"remote"`.
    pub mode: String,
    pub state: BazelPoolState,
    /// The executor binary in use (local mode, when found).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor: Option<String>,
    /// What Bazel connects to: `grpc://127.0.0.1:<port>` locally, or the remote URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// Actions the local executor runs at once.
    pub slots: u32,
    /// Repos whose `.orochi/repo.toml` enables the pool (by id).
    #[serde(default)]
    pub repos: Vec<String>,
    /// Why it failed, or what an install is doing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The executor version `orochi install` fetches by default.
    pub install_version: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_and_validation() {
        let mut c = BazelConfig::default();
        assert_eq!(c.mode(), PoolMode::Local);
        c.pool = "off".into();
        assert_eq!(c.mode(), PoolMode::Off);
        c.pool = "grpcs://rbe.example.com:443".into();
        assert_eq!(
            c.mode(),
            PoolMode::Remote("grpcs://rbe.example.com:443".into())
        );
        assert!(c.validate().is_ok());
        c.pool = "http://nope".into();
        assert!(c.validate().is_err());
        c.pool = "local".into();
        for ok in ["4g", "512m", "2048M", "1T", ""] {
            c.server_heap = ok.into();
            assert!(c.validate().is_ok(), "{ok}");
        }
        for bad in ["g", "4gb", "-1g", "four"] {
            c.server_heap = bad.into();
            assert!(c.validate().is_err(), "{bad}");
        }
    }

    #[test]
    fn slots_default_to_cores() {
        let mut c = BazelConfig::default();
        assert!(c.effective_slots() >= 1);
        c.slots = 3;
        assert_eq!(c.effective_slots(), 3);
    }
}
