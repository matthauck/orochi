//! Rule firings and rule views (docs/api-m4.md).

use crate::ids::TaskId;
use crate::pr::PrKey;
use crate::Timestamp;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FiringOutcome {
    Fired,
    SkippedRateLimit,
    SkippedDedupe,
    SkippedCapacity,
    SkippedNoRepo,
    SkippedExistingTask,
    SkippedNoTask,
    SkippedBranchInUse,
    Failed,
}

impl FiringOutcome {
    pub fn is_fired(self) -> bool {
        self == FiringOutcome::Fired
    }
}

/// One row of the `rule_firings` log (`GET /api/rules/firings`, `rule_fired` event).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleFiring {
    pub id: i64,
    pub rule: String,
    /// Normalized event name, e.g. `ReviewRequested`.
    pub event: String,
    pub pr: Option<PrKey>,
    pub head_sha: Option<String>,
    pub outcome: FiringOutcome,
    /// `start_task` | `wake_task` | `notify` | `tag`.
    pub action: String,
    pub task_id: Option<TaskId>,
    pub detail: String,
    pub at: Timestamp,
}

/// A rule as served by `GET /api/rules`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleView {
    pub name: String,
    /// Effective: the override if any, else the file's value.
    pub enabled: bool,
    pub file_enabled: bool,
    pub overridden: bool,
    pub on: String,
    pub when: serde_json::Value,
    #[serde(rename = "do")]
    pub action: serde_json::Value,
    pub max_per_hour: u32,
    /// Quiet seconds before a matching event acts (0 = at once).
    #[serde(default)]
    pub debounce_secs: u64,
    /// Built in from `[pr_commands]` rather than read from `rules.toml`.
    #[serde(default)]
    pub builtin: bool,
    /// Set for rules that failed validation (they never fire).
    pub error: Option<String>,
    pub warnings: Vec<String>,
    pub fired_last_hour: u32,
    pub last_fired_at: Option<Timestamp>,
}
