//! The memory gate's wire types (`docs/build-resources.md`, part 4): builds that asked the
//! daemon before starting (`GET /api/builds`, `builds` event).

use serde::{Deserialize, Serialize};

use crate::{TaskId, Timestamp};

/// Where a gated build is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildState {
    /// Waiting for memory.
    Queued,
    Running,
    /// Stopped (`SIGSTOP`) under memory pressure.
    Paused,
}

/// The host's memory pressure as the gate sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MemoryPressure {
    #[default]
    Normal,
    Warn,
    Critical,
}

/// One gated build.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuildInfo {
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<TaskId>,
    /// `cargo`, `make`, `ninja` or `bazel`.
    pub tool: String,
    /// The command line, shortened.
    pub command: String,
    pub state: BuildState,
    /// Memory of its process tree now (resident; physical footprint on macOS).
    pub memory_bytes: u64,
    /// Expected peak, learned from earlier runs of the same command in the same repo
    /// (their median, at most half of RAM).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimate_bytes: Option<u64>,
    pub queued_at: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<Timestamp>,
}

/// `GET /api/builds` and the `builds` event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct BuildsStatus {
    /// Whether the gate is on (`[limits] gate`) and serving.
    pub enabled: bool,
    pub builds: Vec<BuildInfo>,
    pub total_memory_bytes: u64,
    pub available_memory_bytes: u64,
    /// Part of the available memory held for what running builds are still expected to need.
    #[serde(default)]
    pub reserved_memory_bytes: u64,
    /// Kept free besides (`[limits] gate_free_memory`).
    #[serde(default)]
    pub keep_free_memory_bytes: u64,
    pub pressure: MemoryPressure,
}
