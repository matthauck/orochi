//! Live, read-only smoke test against github.com using the local `gh` login.
//! Run with: cargo test -p orch-forge --test live -- --ignored --nocapture
//!
//! WARNING: see the "Hard rule: live GitHub" section of CLAUDE.md. Never run anything against
//! the `example-org` org. This test always applies the default exclude list (`example-org`), which adds
//! `-org:example-org -user:example-org` to every search and refuses example-org per-repo calls. Agents must not
//! run it at all.

use orch_forge::*;

#[tokio::test]
#[ignore]
async fn lists_my_involved_prs_read_only() {
    let mut cfg = GitHubConfig::new("github.com");
    // Same default as `ForgeConfig::exclude_owners`; do not remove (CLAUDE.md hard rule).
    cfg.exclude_owners = vec!["example-org".into()];
    let f = GitHubForge::from_config(&cfg).await.expect("gh auth token");
    let me = f.current_user().await.unwrap();
    let prs = f.search_prs(PrQuery::Involves).await.unwrap();
    println!("user={me} involves:@me open PRs={}", prs.len());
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
