//! OpenAI API list prices, to put a dollar figure on Codex turns. Codex reports tokens only,
//! so this is an estimate at standard-tier API list prices (what the tokens would cost on an
//! API key), the same kind of figure claude reports. It is not what a ChatGPT plan is charged.
//!
//! Keep in step with <https://developers.openai.com/api/docs/pricing> (Standard tier, last
//! checked 2026-12-14). A model missing here gets no cost (`None`): tokens are still counted.

/// USD per 1M tokens: input, cached input, output.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rates {
    pub input: f64,
    pub cached: f64,
    pub output: f64,
}

/// Short-context rates, and the long-context ones (above [`LONG_CONTEXT_TOKENS`] input
/// tokens in one request) where the price list has them.
struct Price {
    model: &'static str,
    short: Rates,
    long: Option<Rates>,
}

/// Requests with more input tokens than this are billed at the long-context rates.
pub const LONG_CONTEXT_TOKENS: u64 = 272_000;

const fn r(input: f64, cached: f64, output: f64) -> Rates {
    Rates {
        input,
        cached,
        output,
    }
}

const fn p(model: &'static str, short: Rates, long: Rates) -> Price {
    Price {
        model,
        short,
        long: Some(long),
    }
}

const fn p_short(model: &'static str, short: Rates) -> Price {
    Price {
        model,
        short,
        long: None,
    }
}

#[rustfmt::skip]
const PRICES: &[Price] = &[
    p("gpt-6.3-astra", r(8.00, 0.40, 40.00), r(16.00, 0.80, 60.00)),
    p("gpt-6.2-astra", r(8.00, 0.40, 40.00), r(16.00, 0.80, 60.00)),
    p("gpt-6.2-sol",   r(2.00, 0.10, 10.00), r(4.00, 0.20, 15.00)),
    p("gpt-6.1-sol",   r(2.00, 0.10, 10.00), r(4.00, 0.20, 15.00)),
    p("gpt-6.1-terra", r(1.00, 0.05, 5.00),  r(2.00, 0.10, 7.50)),
    p("gpt-6-astra",   r(10.00, 1.00, 50.00), r(20.00, 2.00, 75.00)),
    p("gpt-6-sol",     r(2.00, 0.20, 10.00), r(4.00, 0.40, 15.00)),
    p("gpt-6-luna",    r(0.10, 0.01, 0.50),  r(0.20, 0.02, 0.75)),
    p("gpt-5.6-sol",   r(5.00, 0.50, 30.00), r(10.00, 1.00, 45.00)),
    p("gpt-5.6-terra", r(2.00, 0.20, 12.00), r(4.00, 0.40, 18.00)),
    p("gpt-5.6-luna",  r(0.20, 0.02, 1.20),  r(0.40, 0.04, 1.80)),
    p("gpt-5.5",       r(5.00, 0.50, 30.00), r(10.00, 1.00, 45.00)),
    p("gpt-5.4",       r(2.50, 0.25, 15.00), r(5.00, 0.50, 22.50)),
    p_short("gpt-5.4-mini",  r(0.75, 0.075, 4.50)),
    p_short("gpt-5.4-nano",  r(0.20, 0.02, 1.25)),
    p_short("gpt-5.3-codex", r(1.75, 0.175, 14.00)),
    p_short("gpt-5.2",       r(1.75, 0.175, 14.00)),
    p_short("gpt-5.1",       r(1.25, 0.125, 10.00)),
];

/// The rates for `model` on a request with `input_tokens` of input (cached included), or
/// `None` for a model the table does not price. A dated snapshot (`gpt-5.4-2026-03-05`)
/// is priced as its model.
pub fn rates(model: &str, input_tokens: u64) -> Option<Rates> {
    let model = model.trim();
    let price = PRICES
        .iter()
        .find(|p| p.model == model)
        .or_else(|| PRICES.iter().find(|p| p.model == undated(model)))?;
    Some(match price.long {
        Some(long) if input_tokens > LONG_CONTEXT_TOKENS => long,
        _ => price.short,
    })
}

/// `model` without a trailing `-YYYY-MM-DD` snapshot date.
fn undated(model: &str) -> &str {
    let b = model.as_bytes();
    let n = b.len();
    let dated = n > 11
        && b[n - 11] == b'-'
        && b[n - 6] == b'-'
        && b[n - 3] == b'-'
        && [n - 10, n - 9, n - 8, n - 7, n - 5, n - 4, n - 2, n - 1]
            .iter()
            .all(|&i| b[i].is_ascii_digit());
    if dated {
        &model[..n - 11]
    } else {
        model
    }
}

/// The list price of one request: `input` excludes the `cached` input tokens.
pub fn cost_usd(model: &str, input: u64, cached: u64, output: u64) -> Option<f64> {
    let r = rates(model, input + cached)?;
    let m = |tokens: u64, per_m: f64| tokens as f64 * per_m / 1_000_000.0;
    Some(m(input, r.input) + m(cached, r.cached) + m(output, r.output))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn prices_input_cached_and_output_separately() {
        // $2 / $0.20 / $12 per 1M.
        let c = cost_usd("gpt-5.6-terra", 100_000, 50_000, 10_000).unwrap();
        assert!(close(c, 0.2 + 0.01 + 0.12));
        // 300k input in all (fresh + cached): long-context rates, $4 / $0.40 / $18.
        let c = cost_usd("gpt-5.6-terra", 100_000, 200_000, 10_000).unwrap();
        assert!(close(c, 0.4 + 0.08 + 0.18));
    }

    #[test]
    fn long_context_starts_above_272k_input() {
        assert_eq!(rates("gpt-6-luna", 272_000).unwrap().input, 0.10);
        assert_eq!(rates("gpt-6-luna", 272_001).unwrap().input, 0.20);
        // No long-context column: the short rate holds.
        assert_eq!(rates("gpt-5.1", 1_000_000).unwrap().input, 1.25);
    }

    #[test]
    fn unknown_models_have_no_price_and_snapshots_price_as_their_model() {
        assert!(rates("gpt-reserve", 10).is_none());
        assert!(cost_usd("codex-auto-review", 1, 1, 1).is_none());
        assert_eq!(rates("gpt-5.4-2026-03-05", 10).unwrap().output, 15.0);
        // Not a date: no match rather than a wrong one.
        assert!(rates("gpt-5.4-pro", 10).is_none());
        assert_eq!(undated("gpt-5.4-mini"), "gpt-5.4-mini");
    }
}
