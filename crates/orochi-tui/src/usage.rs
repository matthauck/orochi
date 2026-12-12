//! Context meter and cost for the task header (mirrors `web/src/lib/usage.ts`).

use crate::model::Tone;
use orochi_core::event::TaskUsage;

/// Context fill above which the figure turns yellow / red.
pub const WARN_PCT: f64 = 80.0;
pub const ERR_PCT: f64 = 95.0;

/// `842`, `84.1k`, `1.2M`.
pub fn fmt_tokens(n: u64) -> String {
    let unit = |v: f64, s: &str| {
        if v >= 100.0 {
            format!("{}{s}", v.round())
        } else {
            let r = (v * 10.0).round() / 10.0;
            format!("{r}{s}")
        }
    };
    if n >= 999_950 {
        unit(n as f64 / 1_000_000.0, "M")
    } else if n >= 1000 {
        unit(n as f64 / 1000.0, "k")
    } else {
        n.to_string()
    }
}

/// `$0.42`, `<$0.01`, `$322`; `None` when nothing was spent.
pub fn fmt_cost(usd: f64) -> Option<String> {
    if usd.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        None
    } else if usd < 0.01 {
        Some("<$0.01".into())
    } else if usd >= 100.0 {
        Some(format!("${}", usd.round()))
    } else {
        Some(format!("${usd:.2}"))
    }
}

pub fn level(pct: f64) -> Tone {
    if pct > ERR_PCT {
        Tone::Err
    } else if pct > WARN_PCT {
        Tone::Warn
    } else {
        Tone::Dim
    }
}

/// A window's length as a label: `5h`, `weekly`, `monthly`, else `Nd` / `Nh` / `Nm`.
pub fn duration_label(mins: u64) -> String {
    match mins {
        300 => "5h".into(),
        10080 => "weekly".into(),
        m if (28 * 1440..=31 * 1440).contains(&m) => "monthly".into(),
        m if m % 1440 == 0 => format!("{}d", m / 1440),
        m if m % 60 == 0 => format!("{}h", m / 60),
        m => format!("{m}m"),
    }
}

/// `2h05m`, `3d4h`, `45m`, `<1m`, `now`.
fn until(mins: i64) -> String {
    match mins {
        m if m < 0 => "now".into(),
        0 => "<1m".into(),
        m if m >= 1440 => format!("{}d{}h", m / 1440, m % 1440 / 60),
        m if m >= 60 => format!("{}h{:02}m", m / 60, m % 60),
        m => format!("{m}m"),
    }
}

/// One chip per reported window, shortest first, like the web gauge: `5h 42% ↻2h05m`,
/// `weekly 10% ↻3d4h`, `monthly 40% ↻16d12h` (a window past its reset reads 0%). The tone
/// grades the used share.
pub fn limit_chips(
    l: &orochi_core::PlanLimits,
    now: orochi_core::Timestamp,
) -> Vec<(String, Tone)> {
    let slot = |w: &Option<orochi_core::LimitWindow>, label: &str| {
        w.clone().map(|w| (label.to_string(), 0u64, w))
    };
    let mut all: Vec<(String, u64, orochi_core::LimitWindow)> =
        [slot(&l.five_hour, "5h"), slot(&l.seven_day, "weekly")]
            .into_iter()
            .flatten()
            .collect();
    for w in &l.windows {
        let label = w
            .duration_mins
            .map(duration_label)
            .unwrap_or_else(|| "usage".into());
        all.push((label, w.duration_mins.unwrap_or(u64::MAX), w.clone()));
    }
    // Claude's slots keep their order (5h, weekly: both sort first by duration 0 stably);
    // codex's windows go by length.
    all.sort_by_key(|(_, d, _)| *d);
    all.into_iter()
        .map(|(label, _, w)| {
            if w.resets_at <= now {
                return (format!("{label} 0%"), Tone::Dim);
            }
            let pct = (w.utilization * 100.0).round().clamp(0.0, 100.0);
            let mins = (w.resets_at - now).num_minutes();
            (format!("{label} {pct:.0}% ↻{}", until(mins)), level(pct))
        })
        .collect()
}

/// `ctx 42%` (or the token count when the window is unknown; `~` when it is assumed), with the
/// tone for its fill. `None` before the first reply.
pub fn context_chip(u: &TaskUsage) -> Option<(String, Tone)> {
    let tokens = u.context_tokens?;
    Some(match u.context_pct {
        Some(p) => {
            let p_txt = if p >= 10.0 {
                format!("{}", p.round())
            } else {
                format!("{}", (p * 10.0).round() / 10.0)
            };
            let tilde = if u.context_window_assumed { "~" } else { "" };
            (format!("ctx {tilde}{p_txt}%"), level(p))
        }
        None => (format!("ctx {}", fmt_tokens(tokens)), Tone::Dim),
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn limit_chips_label_windows_by_length() {
        use orochi_core::{LimitWindow, PlanLimits};
        let now = orochi_core::now();
        let w = |u: f64, mins: u64, in_mins: i64| LimitWindow {
            utilization: u,
            resets_at: now + chrono::Duration::minutes(in_mins),
            status: "allowed".into(),
            duration_mins: Some(mins),
        };
        let l = PlanLimits {
            five_hour: None,
            seven_day: None,
            windows: vec![
                w(0.4, 43200, 16 * 1440 + 12 * 60),
                w(0.9, 300, 125),
                w(0.1, 10080, -5),
            ],
            using_overage: false,
            updated_at: now,
        };
        let chips = limit_chips(&l, now);
        assert_eq!(
            chips,
            [
                ("5h 90% ↻2h05m".to_string(), Tone::Warn),
                ("weekly 0%".to_string(), Tone::Dim),
                ("monthly 40% ↻16d12h".to_string(), Tone::Dim),
            ]
        );
        assert_eq!(duration_label(4320), "3d");
        assert_eq!(duration_label(45), "45m");
    }

    use super::*;

    fn usage(tokens: Option<u64>, pct: Option<f64>, cost: f64) -> TaskUsage {
        TaskUsage {
            context_tokens: tokens,
            context_window: pct.map(|_| 200_000),
            context_pct: pct,
            cost_usd: cost,
            ..TaskUsage::default()
        }
    }

    #[test]
    fn formats_tokens_and_cost() {
        assert_eq!(fmt_tokens(842), "842");
        assert_eq!(fmt_tokens(84_100), "84.1k");
        assert_eq!(fmt_tokens(200_000), "200k");
        assert_eq!(fmt_tokens(1_250_000), "1.3M");
        assert_eq!(fmt_cost(0.0), None);
        assert_eq!(fmt_cost(0.004).as_deref(), Some("<$0.01"));
        assert_eq!(fmt_cost(0.424).as_deref(), Some("$0.42"));
        assert_eq!(fmt_cost(321.9).as_deref(), Some("$322"));
    }

    #[test]
    fn context_chip_thresholds() {
        assert_eq!(context_chip(&usage(None, None, 0.0)), None);
        let c = |p| context_chip(&usage(Some(1), Some(p), 0.0)).unwrap();
        assert_eq!(c(42.1), ("ctx 42%".to_string(), Tone::Dim));
        assert_eq!(c(80.0).1, Tone::Dim);
        assert_eq!(c(80.1).1, Tone::Warn);
        assert_eq!(c(95.1), ("ctx 95%".to_string(), Tone::Err));
        assert_eq!(c(4.26).0, "ctx 4.3%");
        assert_eq!(
            context_chip(&usage(Some(84_100), None, 0.0)).unwrap().0,
            "ctx 84.1k"
        );
        let mut u = usage(Some(1), Some(50.0), 0.0);
        u.context_window_assumed = true;
        assert_eq!(context_chip(&u).unwrap().0, "ctx ~50%");
    }
}
