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
