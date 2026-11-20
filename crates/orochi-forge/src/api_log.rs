//! Who made each forge API request, and how often: a task-local "why" that callers set around
//! forge work ([`scope`]), a per-request `debug` line (target `orochi_forge::api`) and running
//! totals per (why, endpoint) that the daemon logs periodically ([`take`]).
//!
//! Endpoints are path templates (`GET /repos/:owner/:repo/pulls/:n`), so the totals and the
//! lines name no owners, repos or PR numbers and can be shared as they are.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Mutex, PoisonError};

tokio::task_local! {
    static WHY: String;
}

/// Run `f` with `why` as the reason for the requests it makes. Nested scopes chain
/// (`octobot hint > pr refresh`).
pub async fn scope<F: Future>(why: impl Into<String>, f: F) -> F::Output {
    let why = why.into();
    let full = WHY.try_with(|p| format!("{p} > {why}")).unwrap_or(why);
    WHY.scope(full, f).await
}

/// The reason in effect for the current task.
pub fn current() -> String {
    WHY.try_with(Clone::clone)
        .unwrap_or_else(|_| "unattributed".into())
}

/// Requests counted for one (why, endpoint).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    pub calls: u64,
    /// Of those, answered `304 Not Modified` (free against the rate limit on GitHub).
    pub not_modified: u64,
}

/// One row of [`take`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TallyRow {
    pub why: String,
    pub endpoint: String,
    pub tally: Tally,
}

static TALLY: Mutex<Option<HashMap<(String, String), Tally>>> = Mutex::new(None);

/// Count one request (`status` as answered; 0 when it failed before an answer).
pub fn record(method: &str, url: &str, status: u16) {
    let why = current();
    let endpoint = endpoint(method, url);
    tracing::debug!(target: "orochi_forge::api", %why, %endpoint, status, "forge api request");
    let mut g = TALLY.lock().unwrap_or_else(PoisonError::into_inner);
    let t = g
        .get_or_insert_with(HashMap::new)
        .entry((why, endpoint))
        .or_default();
    t.calls += 1;
    if status == 304 {
        t.not_modified += 1;
    }
}

/// The totals since the last call, most requests first; resets them.
pub fn take() -> Vec<TallyRow> {
    let map = TALLY
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
        .unwrap_or_default();
    let mut rows: Vec<TallyRow> = map
        .into_iter()
        .map(|((why, endpoint), tally)| TallyRow {
            why,
            endpoint,
            tally,
        })
        .collect();
    rows.sort_by(|a, b| {
        b.tally
            .calls
            .cmp(&a.tally.calls)
            .then_with(|| a.why.cmp(&b.why))
            .then_with(|| a.endpoint.cmp(&b.endpoint))
    });
    rows
}

/// `METHOD /path/template` of a request URL: owner and repo, numbers, SHAs, org, team and user
/// names become placeholders; the query is dropped.
pub fn endpoint(method: &str, url: &str) -> String {
    let path = url
        .split_once("://")
        .map_or(url, |(_, rest)| rest.find('/').map_or("", |i| &rest[i..]));
    let path = path.split(['?', '#']).next().unwrap_or("");
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let mut out = Vec::with_capacity(segs.len());
    let mut i = 0;
    while i < segs.len() {
        let s = segs[i];
        out.push(placeholder(s).unwrap_or(s).to_string());
        let names: &[&str] = match s {
            "repos" => &[":owner", ":repo"],
            "orgs" | "users" => &[":name"],
            "teams" if out.len() > 2 => &[":team"],
            _ => &[],
        };
        for n in names {
            if i + 1 < segs.len() {
                i += 1;
                out.push((*n).to_string());
            }
        }
        i += 1;
    }
    format!("{method} /{}", out.join("/"))
}

fn placeholder(s: &str) -> Option<&'static str> {
    if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) {
        Some(":n")
    } else if s.len() >= 7 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(":sha")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_are_templates_without_names() {
        let e = |u| endpoint("GET", u);
        assert_eq!(
            e("https://api.github.com/repos/acme/widget/pulls/12/reviews?per_page=100"),
            "GET /repos/:owner/:repo/pulls/:n/reviews"
        );
        assert_eq!(
            e("https://api.github.com/repos/acme/widget/commits/0123abcd9/check-runs"),
            "GET /repos/:owner/:repo/commits/:sha/check-runs"
        );
        assert_eq!(
            e("https://api.github.com/search/issues?q=x"),
            "GET /search/issues"
        );
        assert_eq!(
            e("https://ghe.example/api/v3/orgs/acme/teams/core/members"),
            "GET /api/v3/orgs/:name/teams/:team/members"
        );
        assert_eq!(e("https://api.github.com/user/teams"), "GET /user/teams");
    }

    #[tokio::test]
    async fn scopes_chain_and_requests_are_tallied_under_them() {
        take();
        scope("poll", async {
            record("GET", "https://h/search/issues?q=a", 200);
            scope("pr", async {
                record("GET", "https://h/repos/o/r/pulls/1", 304)
            })
            .await;
        })
        .await;
        record("GET", "https://h/search/issues?q=b", 200);
        let rows = take();
        let get = |why: &str| rows.iter().find(|r| r.why == why).map(|r| r.tally);
        assert_eq!(
            get("poll"),
            Some(Tally {
                calls: 1,
                not_modified: 0
            })
        );
        assert_eq!(
            get("poll > pr"),
            Some(Tally {
                calls: 1,
                not_modified: 1
            })
        );
        // (Other tests' requests may land here too: the totals are process-wide.)
        assert!(get("unattributed").is_some_and(|t| t.calls >= 1));
    }
}
