//! orochi permission modes -> Codex thread settings.

use crate::types::{HarnessError, Result};

/// What a permission mode means for a Codex thread (`thread/start` / `thread/resume`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PermissionProfile {
    /// `approvalPolicy`: `untrusted`, `on-request` or `never`.
    pub approval_policy: &'static str,
    /// `sandbox`: `read-only`, `workspace-write` or `danger-full-access`.
    pub sandbox: &'static str,
    /// `approvalsReviewer`: `user` or `auto_review` (Codex's risk-reviewing subagent).
    pub reviewer: &'static str,
    /// Answer `item/fileChange/requestApproval` for paths inside the session's cwd with
    /// "accept" instead of asking.
    pub auto_accept_edits: bool,
    /// Answer `item/commandExecution/requestApproval` without asking when the command is
    /// read-only or the user's Claude `Bash` allow rules cover it (see `cmdpolicy`).
    pub auto_commands: bool,
}

/// Map `SessionSpec::permission_mode` to a [`PermissionProfile`]. `plan` (and any unknown
/// mode) is `Unsupported`: Codex has no plan mode orochi can drive.
pub fn permission_profile(mode: &str) -> Result<PermissionProfile> {
    let p = |approval_policy, sandbox, reviewer, auto_accept_edits| PermissionProfile {
        approval_policy,
        sandbox,
        reviewer,
        auto_accept_edits,
        auto_commands: matches!(mode, "manual" | "default" | "acceptEdits"),
    };
    match mode {
        // `untrusted` asks before anything but known-safe reads; `on-request` would let the
        // sandbox run (and write) inside the workspace silently, which is not "manual".
        "manual" | "default" => Ok(p("untrusted", "workspace-write", "user", false)),
        "acceptEdits" => Ok(p("on-request", "workspace-write", "user", true)),
        "auto" => Ok(p("on-request", "workspace-write", "auto_review", false)),
        "dontAsk" => Ok(p("never", "workspace-write", "user", false)),
        "bypassPermissions" => Ok(p("never", "danger-full-access", "user", false)),
        "plan" => Err(HarnessError::Unsupported(
            "codex has no plan permission mode".into(),
        )),
        other => Err(HarnessError::Unsupported(format!(
            "unknown permission mode `{other}` for codex"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(mode: &str) -> (&'static str, &'static str, &'static str, bool) {
        let p = permission_profile(mode).unwrap();
        (
            p.approval_policy,
            p.sandbox,
            p.reviewer,
            p.auto_accept_edits,
        )
    }

    #[test]
    fn modes_map() {
        assert_eq!(t("manual"), ("untrusted", "workspace-write", "user", false));
        assert_eq!(t("default"), t("manual"));
        assert_eq!(
            t("acceptEdits"),
            ("on-request", "workspace-write", "user", true)
        );
        assert_eq!(
            t("auto"),
            ("on-request", "workspace-write", "auto_review", false)
        );
        assert_eq!(t("dontAsk"), ("never", "workspace-write", "user", false));
        assert_eq!(
            t("bypassPermissions"),
            ("never", "danger-full-access", "user", false)
        );
    }

    #[test]
    fn only_manual_and_accept_edits_auto_approve_safe_commands() {
        for (m, want) in [
            ("manual", true),
            ("default", true),
            ("acceptEdits", true),
            ("auto", false),
            ("dontAsk", false),
            ("bypassPermissions", false),
        ] {
            assert_eq!(permission_profile(m).unwrap().auto_commands, want, "{m}");
        }
    }

    #[test]
    fn plan_and_unknown_are_unsupported() {
        for m in ["plan", "whatever"] {
            assert!(matches!(
                permission_profile(m),
                Err(HarnessError::Unsupported(_))
            ));
        }
    }
}
