//! Live, read-only smoke test against github.com using the local `gh` login.
//! Run with: cargo test -p orochi-forge --test live -- --ignored --nocapture
//!
//! It refuses to run unless `OROCHI_LIVE_EXCLUDE_OWNERS` is set: a comma-separated list of
//! owners/orgs it must never touch (`-` for none). They become `exclude_owners`, which adds
//! `-org:`/`-user:` qualifiers to every search and refuses their per-repo calls. Agents must not
//! run it at all (see CLAUDE.md).

use orochi_forge::*;

#[tokio::test]
#[ignore]
async fn lists_my_involved_prs_read_only() {
    let mut cfg = GitHubConfig::new("github.com");
    let excl = std::env::var("OROCHI_LIVE_EXCLUDE_OWNERS")
        .expect("set OROCHI_LIVE_EXCLUDE_OWNERS (comma-separated owners to never touch, or -)");
    cfg.exclude_owners = excl
        .split(',')
        .map(str::trim)
        .filter(|o| !o.is_empty() && *o != "-")
        .map(String::from)
        .collect();
    let f = GitHubForge::from_config(&cfg).await.expect("gh auth token");
    let me = f.current_user().await.unwrap();
    let prs = f.search_prs(PrQuery::Author).await.unwrap();
    println!("user={me} author:@me open PRs={}", prs.len());
    for p in prs.iter().take(10) {
        println!("  {} [{:?}] {} by {}", p.pr, p.state, p.title, p.author);
    }
    // Detail for the first PR we are allowed to read (SAML-protected orgs may 403).
    for p in prs.iter().take(5) {
        match f.pr_detail(&p.pr).await {
            Ok(d) => {
                println!(
                    "  detail {}: reviews={} threads={} checks={:?} role={:?}",
                    d.pr,
                    d.reviews.len(),
                    d.threads.len(),
                    d.checks.conclusion,
                    my_role(&d, &me)
                );
                break;
            }
            Err(e) => println!(
                "  detail {} skipped: {}",
                p.pr,
                e.to_string().lines().next().unwrap_or("")
            ),
        }
    }
    println!("rate limit: {:?}", f.rate_limit());
}
