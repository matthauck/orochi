//! orochi-tui: the ratatui client. Pure modules (`keymap`, `fuzzy`, `model`, `update`, `diff`,
//! `review`, `transcript`, `layout`, `theme`, `ui`) are unit-tested; `api` and `term` do the IO.

pub mod api;
pub mod caps;
pub mod commands;
pub mod diff;
pub mod editdiff;
pub mod fuzzy;
pub mod keymap;
pub mod layout;
pub mod model;
pub mod overlay;
pub mod question;
pub mod review;
pub mod settings;
pub mod term;
pub mod theme;
pub mod transcript;
pub mod ui;
pub mod update;
pub mod usage;

pub use api::Connection;
pub use term::{dump, run, DumpOpts, Exit, RunOpts};
