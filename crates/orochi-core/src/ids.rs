//! ULID-string identifiers. Each is a transparent newtype over `String` so they
//! serialize as plain strings and sort by creation time.

use serde::{Deserialize, Serialize};
use std::fmt;

macro_rules! id_type {
    ($(#[$m:meta])* $name:ident) => {
        $(#[$m])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            /// Generate a fresh ULID-based id.
            pub fn new() -> Self {
                Self(ulid::Ulid::generate().to_string())
            }
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
        impl From<String> for $name {
            fn from(s: String) -> Self {
                Self(s)
            }
        }
        impl From<&str> for $name {
            fn from(s: &str) -> Self {
                Self(s.to_string())
            }
        }
        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }
    };
}

id_type!(/// Repo identifier.
    RepoId);
id_type!(/// Worktree slot identifier.
    SlotId);
id_type!(/// Task identifier.
    TaskId);
id_type!(/// Session identifier (orochi's, not the harness's).
    SessionId);
id_type!(/// Pending permission request identifier.
    PermissionId);
id_type!(/// Inbox item identifier.
    InboxId);
id_type!(/// Line comment identifier.
    CommentId);
id_type!(/// A `!` shell command run in a task's worktree.
    ShellRunId);
id_type!(/// An item of a task's report (docs/report.md).
    ReportItemId);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_serialize_as_strings() {
        let a = TaskId::new();
        let b = TaskId::new();
        assert_ne!(a, b);
        let j = serde_json::to_string(&a).unwrap();
        assert!(j.starts_with('"'));
        let back: TaskId = serde_json::from_str(&j).unwrap();
        assert_eq!(a, back);
    }
}
