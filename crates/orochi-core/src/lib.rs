//! orochi-core: domain types, the task status state machine, event/transcript wire types and config.
//!
//! Everything here is pure (no IO except config file parsing helpers) so every other
//! crate and the web client contract (docs/api.md) can depend on it.

pub mod bazel_pool;
pub mod build_gate;
pub mod capabilities;
pub mod claude_auth;
pub mod codex_auth;
pub mod comment;
pub mod completions;
pub mod config;
pub mod event;
pub mod ids;
pub mod jobserver;
pub mod keys;
pub mod limits;
pub mod model;
pub mod models;
pub mod peer;
pub mod pr;
pub mod profiles;
mod redact;
pub mod report;
pub mod resource_limits;
pub mod rule;
pub mod settings;
pub mod shell;
pub mod status;
pub mod subwork;
pub mod task_status;
pub mod transcript;

pub use bazel_pool::{BazelConfig, BazelPoolState, BazelPoolStatus};
pub use build_gate::{BuildInfo, BuildState, BuildsStatus, MemoryPressure};
pub use capabilities::HarnessCapabilities;
pub use claude_auth::{ClaudeAuthStatus, ClaudeLoginFlow, ClaudeLoginState};
pub use codex_auth::{CodexAuthStatus, CodexLoginFlow, CodexLoginState};
pub use comment::{Comment, CommentAnchor, CommentAuthor, CommentSide, CommentStatus};
pub use completions::{CompletionItem, CompletionSource, Completions, InitCommands};
pub use config::Config;
pub use event::{Event, StartPhase};
pub use ids::*;
pub use jobserver::JobserverConfig;
pub use keys::{KeyState, KeyStatus};
pub use limits::{LimitWindow, PlanLimits};
pub use model::*;
pub use models::{vendor_of, ModelCatalog, ModelInfo, Vendor};
pub use peer::peer_name;
pub use pr::*;
pub use redact::redact_url_userinfo;
pub use report::{
    ReportChoice, ReportItem, ReportKind, ReportResponse, ReportSeverity, ReportSource,
    ReportStatus,
};
pub use resource_limits::LimitsConfig;
pub use rule::*;
pub use settings::{EffectiveSettings, Resolved, SettingSource};
pub use shell::{OutputBuffer, ShellRun, ShellStatus};
pub use status::{
    classify_final_text, last_pr_number_in_text, parse_status_line, pr_links_in_text,
    split_status_line, streaming_visible, AgentStatus,
};
pub use subwork::{
    SubWork, SubWorkActivity, SubWorkEvent, SubWorkKind, SubWorkStatus, SubWorkTracker,
};
pub use task_status::{PrFacts, Shipped, StatusInputs, TaskStatus};
pub use transcript::{
    normalize_spans, rewound, AttachmentRef, FromTask, Notice, RestoredMessage, RewindRestore,
    TextSpan, TranscriptEntry, TranscriptKind, WithdrawReason,
};

/// All timestamps are UTC, serialized as RFC 3339 strings.
pub type Timestamp = chrono::DateTime<chrono::Utc>;

/// Current time helper.
pub fn now() -> Timestamp {
    chrono::Utc::now()
}
