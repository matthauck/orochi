//! Subscription (Pro/Max) usage limits: the rolling five-hour and weekly windows claude reports
//! on its `rate_limit_event`s. Account-wide, not per task (`GET /api/usage` `limits`, the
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
}

/// The latest limits snapshot. A window is `None` until claude has reported it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanLimits {
    #[serde(default)]
    pub five_hour: Option<LimitWindow>,
    #[serde(default)]
    pub seven_day: Option<LimitWindow>,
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
        self.using_overage = newer.using_overage;
        self.updated_at = newer.updated_at;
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
        }
    }

    #[test]
    fn merge_replaces_reported_windows_and_keeps_the_rest() {
        let t = crate::now();
        let mut a = PlanLimits {
            five_hour: Some(win(0.1, 100)),
            seven_day: Some(win(0.2, 200)),
            using_overage: false,
            updated_at: t,
        };
        let b = PlanLimits {
            five_hour: Some(win(0.3, 300)),
            seven_day: None,
            using_overage: true,
            updated_at: t,
        };
        a.merge(&b);
        assert_eq!(a.five_hour.as_ref().unwrap().utilization, 0.3);
        assert_eq!(a.seven_day.as_ref().unwrap().utilization, 0.2);
        assert!(a.using_overage);
    }
}
