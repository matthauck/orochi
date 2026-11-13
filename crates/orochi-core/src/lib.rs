//! orochi-core: domain types, turn derivation, event/transcript wire types and config.
//!
//! Everything here is pure (no IO except config file parsing helpers) so every other
//! crate and the web client contract (docs/api.md) can depend on it.

pub mod comment;
pub mod completions;
pub mod config;
pub mod event;
pub mod ids;
pub mod model;
pub mod pr;
pub mod profiles;
pub mod rule;
pub mod settings;
pub mod shell;
pub mod status;
pub mod subwork;
pub mod transcript;
pub mod turn;

pub use comment::{Comment, CommentAnchor, CommentAuthor, CommentSide, CommentStatus};
pub use completions::{CompletionItem, CompletionSource, Completions, InitCommands};
pub use config::Config;
pub use event::{Event, StartPhase};
pub use ids::*;
pub use model::*;
pub use pr::*;
pub use rule::*;
pub use settings::{EffectiveSettings, Resolved, SettingSource};
pub use shell::{OutputBuffer, ShellRun, ShellStatus};
pub use status::{
    classify_final_text, last_pr_number_in_text, parse_status_line, AgentStatus, ShipState,
};
pub use subwork::{
    SubWork, SubWorkActivity, SubWorkEvent, SubWorkKind, SubWorkStatus, SubWorkTracker,
};
pub use transcript::{
    normalize_spans, AttachmentRef, RestoredMessage, TextSpan, TranscriptEntry, TranscriptKind,
    WithdrawReason,
};
pub use turn::{derive_turn, TurnInputs};

/// All timestamps are UTC, serialized as RFC 3339 strings.
pub type Timestamp = chrono::DateTime<chrono::Utc>;

/// Current time helper.
pub fn now() -> Timestamp {
    chrono::Utc::now()
}
