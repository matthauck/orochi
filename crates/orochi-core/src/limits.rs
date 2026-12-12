//! Subscription (Pro/Max, ChatGPT) usage limits: the rolling five-hour and weekly windows claude
//! reports on its `rate_limit_event`s, and codex's own windows. Per vendor (one snapshot each),
//! account-wide, not per task (`GET /api/usage` `limits`, the
//! `plan_limits` event).

use crate::Timestamp;
use serde::{Deserialize, Serialize};

/// One rate-limit window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LimitWindow {
    /// Fraction of the window used, `0.0..=1.0`.
    pub utilization: f64,
    /// When the window resets.
    pub resets_at: Timestamp,
    /// As claude reports it: `allowed`, `allowed_warning`, `rejected`, ...
    pub status: String,
    /// Length of the window in minutes, when the vendor reports it (codex does; claude's two
    /// windows are known by slot). Clients label the window from it (`5h`, `weekly`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_mins: Option<u64>,
}

/// The latest limits snapshot. A window is `None` until claude has reported it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanLimits {
    #[serde(default)]
    pub five_hour: Option<LimitWindow>,
    #[serde(default)]
    pub seven_day: Option<LimitWindow>,
    /// Windows that fit neither slot, each with its own `duration_mins` (codex reports a
    /// primary and a secondary window of any length: 5 hours, weekly, monthly, ...). Every
    /// codex window lives here; claude's stay in the two slots.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<LimitWindow>,
    /// Running on paid overage credits rather than the plan's own allowance.
    #[serde(default)]
    pub using_overage: bool,
    /// When claude last reported (not when a window resets).
    pub updated_at: Timestamp,
}

impl PlanLimits {
    /// Fold a newer report in: windows it carries replace ours, the others are kept.
    pub fn merge(&mut self, newer: &PlanLimits) {
        if newer.five_hour.is_some() {
            self.five_hour = newer.five_hour.clone();
        }
        if newer.seven_day.is_some() {
            self.seven_day = newer.seven_day.clone();
        }
        // A snapshot lists every window it knows, so it replaces the list.
        if !newer.windows.is_empty() {
            self.windows = newer.windows.clone();
        }
        self.using_overage = newer.using_overage;
        self.updated_at = newer.updated_at;
    }

    /// When the plan lets work continue again, if a window is exhausted now: the latest
    /// `resets_at` (still in the future) among windows claude reports `rejected` or full.
    pub fn blocked_until(&self, now: Timestamp) -> Option<Timestamp> {
        [&self.five_hour, &self.seven_day]
            .into_iter()
            .flatten()
            .chain(self.windows.iter())
            .filter(|w| w.resets_at > now && (w.status == "rejected" || w.utilization >= 1.0))
            .map(|w| w.resets_at)
            .max()
    }
}

impl PlanLimits {
    /// When the next usage window opens: [`Self::blocked_until`] while a window is exhausted,
    /// else the soonest reset still ahead (usually the five-hour window's). `None` when no
    /// window with a future reset is known.
    pub fn next_reset(&self, now: Timestamp) -> Option<Timestamp> {
        self.blocked_until(now).or_else(|| {
            [&self.five_hour, &self.seven_day]
                .into_iter()
                .flatten()
                .chain(self.windows.iter())
                .map(|w| w.resets_at)
                .filter(|r| *r > now)
                .min()
        })
    }
}

/// Longest wait before orochi looks again at a task a usage limit stopped (the reset time it
/// knows may be stale or missing).
pub const LIMIT_RECHECK: chrono::Duration = chrono::Duration::minutes(30);

/// Slack after a window's reset before resuming, so the first request lands after it.
pub const LIMIT_GRACE: chrono::Duration = chrono::Duration::seconds(60);

/// Whether a claude turn error says the subscription usage limit stopped it (`Claude AI usage
/// limit reached|<unix secs>`, `5-hour limit reached ∙ resets 3pm`, `You've hit your limit ·
/// resets 3pm (America/New_York)`, `You've hit your monthly spend limit · ... · your 5-hour
/// limit resets 8:30pm (America/Los_Angeles)`, ...).
pub fn is_limit_error(message: &str) -> bool {
    let m = message.to_lowercase();
    m.contains("usage limit")
        || m.contains("spend limit")
        || (m.contains("hit your") && m.contains("limit"))
        || (m.contains("limit reached") && !m.contains("context"))
}

/// The reset time a `Claude AI usage limit reached|<unix secs>` error carries, if any.
pub fn limit_error_reset(message: &str) -> Option<Timestamp> {
    let (_, tail) = message.rsplit_once('|')?;
    let secs: i64 = tail.trim().parse().ok()?;
    chrono::DateTime::from_timestamp(secs, 0)
}

/// When to look again at a limit-stopped task: just after `reset` when that is known and
/// close, else at most [`LIMIT_RECHECK`] from `now`.
pub fn limit_check_at(reset: Option<Timestamp>, now: Timestamp) -> Timestamp {
    let cap = now + LIMIT_RECHECK;
    match reset {
        Some(r) => (r.max(now) + LIMIT_GRACE).min(cap),
        None => cap,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(u: f64, at: i64) -> LimitWindow {
        LimitWindow {
            utilization: u,
            resets_at: chrono::DateTime::from_timestamp(at, 0).unwrap(),
            status: "allowed".into(),
            duration_mins: None,
        }
    }

    #[test]
    fn next_reset_is_the_soonest_reset_unless_a_window_is_exhausted() {
        let now = chrono::DateTime::from_timestamp(50, 0).unwrap();
        let mut l = PlanLimits {
            five_hour: Some(win(0.8, 100)),
            seven_day: Some(win(0.2, 900)),
            windows: vec![],
            using_overage: false,
            updated_at: now,
        };
        assert_eq!(l.next_reset(now).unwrap().timestamp(), 100);
        l.seven_day = Some(win(1.0, 900));
        assert_eq!(l.next_reset(now).unwrap().timestamp(), 900);
        let none = PlanLimits {
            five_hour: Some(win(0.1, 10)),
            seven_day: None,
            windows: vec![],
            using_overage: false,
            updated_at: now,
        };
        assert_eq!(none.next_reset(now), None);
    }

    #[test]
    fn merge_replaces_reported_windows_and_keeps_the_rest() {
        let t = crate::now();
        let mut a = PlanLimits {
            five_hour: Some(win(0.1, 100)),
            seven_day: Some(win(0.2, 200)),
            windows: vec![],
            using_overage: false,
            updated_at: t,
        };
        let b = PlanLimits {
            five_hour: Some(win(0.3, 300)),
            seven_day: None,
            windows: vec![],
            using_overage: true,
            updated_at: t,
        };
        a.merge(&b);
        assert_eq!(a.five_hour.as_ref().unwrap().utilization, 0.3);
        assert_eq!(a.seven_day.as_ref().unwrap().utilization, 0.2);
        assert!(a.using_overage);
    }

    #[test]
    fn limit_errors_are_recognized() {
        assert!(is_limit_error("Claude AI usage limit reached|1759280400"));
        assert!(is_limit_error("5-hour limit reached ∙ resets 3pm"));
        assert!(is_limit_error(
            "You've hit your limit · resets 3pm (America/New_York)"
        ));
        assert!(is_limit_error(
            "You've hit your monthly spend limit · raise it at https://claude.ai/settings/usage \
             · your 5-hour limit resets 8:30pm (America/Los_Angeles)"
        ));
        assert!(is_limit_error("Weekly limit reached ∙ resets Oct 9, 10am"));
        assert!(!is_limit_error("Context limit reached; run /compact"));
        assert!(!is_limit_error("API Error: 500 Internal server error"));
        assert_eq!(
            limit_error_reset("Claude AI usage limit reached|1759280400").map(|t| t.timestamp()),
            Some(1759280400)
        );
        assert_eq!(limit_error_reset("5-hour limit reached"), None);
    }

    #[test]
    fn blocked_until_takes_the_latest_exhausted_future_window() {
        let now = chrono::DateTime::from_timestamp(1000, 0).unwrap();
        let mut rejected = win(0.4, 5000);
        rejected.status = "rejected".into();
        let l = PlanLimits {
            five_hour: Some(win(1.0, 2000)),
            seven_day: Some(rejected),
            windows: vec![],
            using_overage: false,
            updated_at: now,
        };
        assert_eq!(l.blocked_until(now).map(|t| t.timestamp()), Some(5000));
        // Past resets no longer block; a window with room never does.
        let later = chrono::DateTime::from_timestamp(6000, 0).unwrap();
        assert_eq!(l.blocked_until(later), None);
        let free = PlanLimits {
            five_hour: Some(win(0.5, 2000)),
            seven_day: None,
            windows: vec![],
            using_overage: false,
            updated_at: now,
        };
        assert_eq!(free.blocked_until(now), None);
    }

    #[test]
    fn check_time_is_just_after_a_near_reset_and_capped() {
        let now = chrono::DateTime::from_timestamp(1000, 0).unwrap();
        let near = chrono::DateTime::from_timestamp(1300, 0).unwrap();
        assert_eq!(limit_check_at(Some(near), now), near + LIMIT_GRACE);
        let far = now + chrono::Duration::hours(4);
        assert_eq!(limit_check_at(Some(far), now), now + LIMIT_RECHECK);
        assert_eq!(limit_check_at(None, now), now + LIMIT_RECHECK);
        let past = chrono::DateTime::from_timestamp(10, 0).unwrap();
        assert_eq!(limit_check_at(Some(past), now), now + LIMIT_GRACE);
    }
}
