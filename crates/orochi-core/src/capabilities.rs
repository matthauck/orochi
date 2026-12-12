//! What a harness (agent backend) can do, so clients can hide what it cannot.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessCapabilities {
    /// Rewind / resume at a message.
    pub rewind: bool,
    pub fork: bool,
    /// Slash commands and skills.
    pub slash_commands: bool,
    /// Reports subagents / background tasks as sub-work.
    pub sub_work: bool,
    pub stop_task: bool,
    /// Move foreground work to the background (Ctrl+B).
    pub background: bool,
    /// The `plan` permission mode.
    pub plan_mode: bool,
    /// Effort levels the backend accepts (empty = no effort setting).
    pub efforts: Vec<String>,
    /// Reports plan rate limits / usage windows.
    pub rate_limits: bool,
    pub inline_images: bool,
    /// Permission modes the backend supports.
    pub permission_modes: Vec<String>,
}

impl HarnessCapabilities {
    /// Nothing supported; start from this for a minimal backend.
    pub fn none() -> Self {
        Self {
            rewind: false,
            fork: false,
            slash_commands: false,
            sub_work: false,
            stop_task: false,
            background: false,
            plan_mode: false,
            efforts: Vec::new(),
            rate_limits: false,
            inline_images: false,
            permission_modes: vec!["manual".into()],
        }
    }

    /// Everything the Claude Code stream-json adapter supports.
    pub fn claude() -> Self {
        Self {
            rewind: true,
            fork: true,
            slash_commands: true,
            sub_work: true,
            stop_task: true,
            background: true,
            plan_mode: true,
            efforts: crate::settings::EFFORTS
                .iter()
                .map(|s| s.to_string())
                .collect(),
            rate_limits: true,
            inline_images: true,
            permission_modes: crate::settings::PERMISSION_MODES
                .iter()
                .map(|s| s.to_string())
                .collect(),
        }
    }
}

impl Default for HarnessCapabilities {
    fn default() -> Self {
        Self::claude()
    }
}
