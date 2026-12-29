mod mock;

use std::sync::Arc;

use mock::{Mock, Reply};
use orochi_forge::*;

fn fx(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

fn forge(m: &Mock) -> GitHubForge {
    GitHubForge::with_urls(&m.base, format!("{}/graphql", m.base), "tok123").unwrap()
}

fn register_search(m: &Mock) {
    m.on(
        "GET",
        "/search/issues",
        Reply::json(&fx("search_page1.json"))
            .header("link", "<{BASE}/search/issues?q=x&page=2>; rel=\"next\", <{BASE}/search/issues?q=x&page=2>; rel=\"last\"")
            .etag("\"s1\""),
    );
    m.on(
        "GET",
        "/search/issues",
        Reply::json(&fx("search_page2.json")).when_query("page=2"),
    );
}

fn register_detail(m: &Mock) {
    m.on(
        "GET",
        "/repos/acme/widgets/pulls/42",
        Reply::json(&fx("pull.json")),
    );
    m.on(
        "GET",
        "/repos/acme/widgets/pulls/42/reviews",
        Reply::json(&fx("reviews.json")),
    );
    m.on(
        "GET",
        "/repos/acme/widgets/issues/42/comments",
        Reply::json(&fx("issue_comments.json")),
    );
    let sha = "aaaa1111aaaa1111aaaa1111aaaa1111aaaa1111";
    m.on(
        "GET",
        &format!("/repos/acme/widgets/commits/{sha}/check-runs"),
        Reply::json(&fx("check_runs.json")),
    );
    m.on(
        "GET",
        &format!("/repos/acme/widgets/commits/{sha}/status"),
        Reply::json(&fx("status.json")),
    );
    m.on("POST", "/graphql", Reply::json(&fx("graphql_threads.json")));
}

#[tokio::test]
async fn search_paginates_and_maps_state() {
    let m = Mock::start().await;
    register_search(&m);
    let f = forge(&m);
    let prs = f.search_prs(PrQuery::Author).await.unwrap();
    assert_eq!(prs.len(), 3);
    assert_eq!(prs[0].pr, PrRef::new("acme", "widgets", 42));
    assert_eq!(prs[0].author, "octocat");
    assert!(prs[1].draft);
    assert_eq!(prs[2].pr, PrRef::new("acme", "gadgets", 7));
    assert_eq!(prs[2].state, PrState::Merged);
    assert_eq!(prs[2].author, "ghost");

    let hits = m.hits();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].auth.as_deref(), Some("Bearer tok123"));
    assert!(!hits[0].query.contains("involves"), "{}", hits[0].query);
    assert!(hits[0].query.contains("author"), "{}", hits[0].query);

    let rl = f.rate_limit().unwrap();
    assert_eq!((rl.limit, rl.remaining), (5000, 4990));
    assert!(rl.reset.is_some());
}

#[tokio::test]
async fn search_uses_etag_for_conditional_requests() {
    let m = Mock::start().await;
    register_search(&m);
    let f = forge(&m);
    let first = f.search_prs(PrQuery::Author).await.unwrap();
    // Page 2 has no etag configured; the first page does and must be revalidated.
    let second = f.search_prs(PrQuery::Author).await.unwrap();
    assert_eq!(first, second);
    let hits = m.hits();
    let page1: Vec<_> = hits
        .iter()
        .filter(|h| !h.query.contains("page=2"))
        .collect();
    assert_eq!(page1.len(), 2);
    assert_eq!(page1[0].if_none_match, None);
    assert_eq!(page1[1].if_none_match.as_deref(), Some("\"s1\""));
}

#[tokio::test]
async fn etag_cache_survives_export_import() {
    let m = Mock::start().await;
    register_search(&m);
    let f = forge(&m);
    let first = f.search_prs(PrQuery::Author).await.unwrap();
    let saved = f.export_cache();
    assert!(!saved.is_empty());
    // A "restarted" client seeded from the snapshot revalidates instead of starting cold.
    let f2 = forge(&m);
    f2.import_cache(saved);
    let again = f2.search_prs(PrQuery::Author).await.unwrap();
    assert_eq!(first, again);
    let hits = m.hits();
    let page1: Vec<_> = hits
        .iter()
        .filter(|h| !h.query.contains("page=2"))
        .collect();
    assert_eq!(
        page1.last().unwrap().if_none_match.as_deref(),
        Some("\"s1\"")
    );
}

#[tokio::test]
async fn pr_detail_reads_the_repo_archived_flag() {
    let m = Mock::start().await;
    register_detail(&m);
    m.on(
        "GET",
        "/repos/acme/widgets/pulls/42",
        Reply::json(&fx("pull.json").replace("\"archived\": false", "\"archived\": true")),
    );
    let d = forge(&m)
        .pr_detail(&PrRef::new("acme", "widgets", 42))
        .await
        .unwrap();
    assert!(d.repo_archived);
}

#[tokio::test]
async fn pr_detail_parses_everything() {
    let m = Mock::start().await;
    register_detail(&m);
    let f = forge(&m);
    let d = f
        .pr_detail(&PrRef::new("acme", "widgets", 42))
        .await
        .unwrap();
    assert_eq!(d.title, "Add retry to the uploader");
    assert_eq!(d.author, "octocat");
    assert_eq!(d.state, PrState::Open);
    assert_eq!(d.mergeable, Some(true));
    assert_eq!(d.mergeable_state.as_deref(), Some("clean"));
    assert_eq!(d.head_sha, "aaaa1111aaaa1111aaaa1111aaaa1111aaaa1111");
    assert_eq!(d.head_ref, "retry");
    assert_eq!(d.base_ref, "main");
    assert!(!d.repo_archived);
    assert_eq!(d.updated_at.to_rfc3339(), "2026-11-03T12:00:00+00:00");
    assert_eq!(d.requested_reviewers, vec!["mattmine"]);
    assert_eq!(d.requested_teams, vec!["platform"]);
    assert_eq!(d.reviews.len(), 2);
    assert_eq!(d.reviews[1].state, ReviewState::ChangesRequested);
    assert_eq!(d.comments.len(), 1);
    assert_eq!(d.threads.len(), 1);
    let t = &d.threads[0];
    assert_eq!(
        (t.path.as_str(), t.line, t.is_resolved),
        ("src/upload.rs", Some(88), false)
    );
    assert_eq!(t.comments.len(), 2);
    assert_eq!(t.comments[0].review_id, Some(802));
    assert_eq!(t.comments[1].review_id, None);
    // 2 passed/skipped + 1 failed run + 1 pending legacy status.
    assert_eq!(
        (
            d.checks.total,
            d.checks.passed,
            d.checks.failed,
            d.checks.pending
        ),
        (4, 2, 1, 1)
    );
    assert_eq!(d.checks.conclusion, ChecksConclusion::Pending);
    assert_eq!(d.checks.failed_names, vec!["test"]);
    assert_eq!(my_role(&d, "mattmine"), MyRole::Reviewer);
    assert_eq!(d.labels, vec!["bug", "needs-docs"]);
    assert_eq!((d.additions, d.deletions, d.changed_files), (120, 7, 4));
    // Checks list: failures first, then pending, passed, skipped; links carried through.
    let items: Vec<_> = d
        .checks
        .items
        .iter()
        .map(|i| (i.name.as_str(), i.status, i.url.as_deref()))
        .collect();
    assert_eq!(
        items,
        vec![
            (
                "test",
                CheckStatus::Failed,
                Some("https://ci.example/test/2")
            ),
            (
                "ci/legacy",
                CheckStatus::Pending,
                Some("https://legacy.example/5")
            ),
            (
                "build",
                CheckStatus::Passed,
                Some("https://ci.example/build/1")
            ),
            ("lint", CheckStatus::Skipped, None),
        ]
    );
    assert_eq!(d.checks.items[0].detail, "failure");
}

#[tokio::test]
async fn pr_files_returns_patches_and_follows_pages() {
    let m = Mock::start().await;
    m.on(
        "GET",
        "/repos/acme/widgets/pulls/42/files",
        Reply::json(
            r#"[{"filename":"src/a.rs","status":"modified","additions":1,"deletions":1,"patch":"@@ -1 +1 @@\n-a\n+b"},
                {"filename":"new/name.rs","previous_filename":"old/name.rs","status":"renamed","additions":0,"deletions":0}]"#,
        )
        .header("link", "<{BASE}/repos/acme/widgets/pulls/42/files?page=2>; rel=\"next\""),
    );
    m.on(
        "GET",
        "/repos/acme/widgets/pulls/42/files",
        Reply::json(r#"[{"filename":"logo.png","status":"added","additions":0,"deletions":0}]"#)
            .when_query("page=2"),
    );
    let files = forge(&m)
        .pr_files(&PrRef::new("acme", "widgets", 42))
        .await
        .unwrap();
    assert_eq!(files.len(), 3);
    assert_eq!(files[0].patch.as_deref(), Some("@@ -1 +1 @@\n-a\n+b"));
    assert_eq!(files[1].old_path.as_deref(), Some("old/name.rs"));
    assert_eq!(files[2].patch, None);
    // Excluded owners never produce a request.
    let before = m.hits().len();
    let f = excluding(&m, &["acme"]);
    assert!(matches!(
        f.pr_files(&PrRef::new("Acme", "widgets", 42)).await,
        Err(ForgeError::Excluded(_))
    ));
    assert_eq!(m.hits().len(), before);
}

#[tokio::test]
async fn checks_conclusion_failure_once_nothing_pending() {
    let m = Mock::start().await;
    register_detail(&m);
    let sha = "aaaa1111aaaa1111aaaa1111aaaa1111aaaa1111";
    m.on(
        "GET",
        &format!("/repos/acme/widgets/commits/{sha}/status"),
        Reply::json(r#"{"state":"success","total_count":0,"statuses":[]}"#),
    );
    let d = forge(&m)
        .pr_detail(&PrRef::new("acme", "widgets", 42))
        .await
        .unwrap();
    assert_eq!(d.checks.conclusion, ChecksConclusion::Failure);
}

/// Serve `runs` (check-runs JSON array) and no statuses for the fixture PR's head sha.
async fn checks_with(runs: &str) -> ChecksSummary {
    let m = Mock::start().await;
    register_detail(&m);
    let sha = "aaaa1111aaaa1111aaaa1111aaaa1111aaaa1111";
    m.on(
        "GET",
        &format!("/repos/acme/widgets/commits/{sha}/check-runs"),
        Reply::json(&format!(r#"{{"total_count":0,"check_runs":{runs}}}"#)),
    );
    m.on(
        "GET",
        &format!("/repos/acme/widgets/commits/{sha}/status"),
        Reply::json(r#"{"state":"success","total_count":0,"statuses":[]}"#),
    );
    forge(&m)
        .pr_detail(&PrRef::new("acme", "widgets", 42))
        .await
        .unwrap()
        .checks
}

#[tokio::test]
async fn cancelled_run_does_not_fail_the_rollup() {
    // A concurrency group cancelled one workflow run; everything that ran is green.
    let c = checks_with(
        r#"[{"id":1,"name":"build","status":"completed","conclusion":"success","app":{"id":15368}},
            {"id":2,"name":"deploy-preview","status":"completed","conclusion":"cancelled","app":{"id":15368}},
            {"id":3,"name":"old","status":"completed","conclusion":"stale","app":{"id":15368}}]"#,
    )
    .await;
    assert_eq!(c.conclusion, ChecksConclusion::Success);
    assert_eq!(c.failed, 0);
    assert!(c.failed_names.is_empty());
    let statuses: Vec<_> = c
        .items
        .iter()
        .map(|i| (i.name.as_str(), i.status))
        .collect();
    assert_eq!(
        statuses,
        vec![
            ("build", CheckStatus::Passed),
            ("deploy-preview", CheckStatus::Skipped),
            ("old", CheckStatus::Skipped),
        ]
    );
}

#[tokio::test]
async fn only_the_newest_run_per_name_counts() {
    // A failed run re-run green, and a cancelled run superseded by a passing one (out of order).
    let c = checks_with(
        r#"[{"id":10,"name":"test","status":"completed","conclusion":"failure","started_at":"2026-11-01T10:00:00Z","app":{"id":1}},
            {"id":11,"name":"test","status":"completed","conclusion":"success","started_at":"2026-11-01T11:00:00Z","app":{"id":1}},
            {"id":21,"name":"build","status":"completed","conclusion":"success","started_at":"2026-11-01T10:05:00Z","app":{"id":1}},
            {"id":20,"name":"build","status":"completed","conclusion":"cancelled","started_at":"2026-11-01T10:00:00Z","app":{"id":1}},
            {"id":30,"name":"build","status":"completed","conclusion":"failure","started_at":"2026-11-01T09:00:00Z","app":{"id":2}}]"#,
    )
    .await;
    // Same name from another app is a different check and still counts.
    assert_eq!((c.total, c.passed, c.failed), (3, 2, 1));
    assert_eq!(c.failed_names, vec!["build"]);
    let c = checks_with(
        r#"[{"id":10,"name":"test","status":"completed","conclusion":"failure","started_at":"2026-11-01T10:00:00Z","app":{"id":1}},
            {"id":11,"name":"test","status":"completed","conclusion":"success","started_at":"2026-11-01T11:00:00Z","app":{"id":1}}]"#,
    )
    .await;
    assert_eq!(c.conclusion, ChecksConclusion::Success);
    assert_eq!(c.items.len(), 1);
    // A re-run still in progress makes the rollup pending, not failed.
    let c = checks_with(
        r#"[{"id":10,"name":"test","status":"completed","conclusion":"failure","started_at":"2026-11-01T10:00:00Z"},
            {"id":11,"name":"test","status":"in_progress","conclusion":null,"started_at":"2026-11-01T11:00:00Z"}]"#,
    )
    .await;
    assert_eq!(c.conclusion, ChecksConclusion::Pending);
    assert_eq!(c.failed, 0);
    // So does one still queued, which has no `started_at` yet.
    let c = checks_with(
        r#"[{"id":10,"name":"Lint","status":"completed","conclusion":"failure","started_at":"2026-11-01T10:00:00Z"},
            {"id":11,"name":"Lint","status":"queued","conclusion":null,"started_at":null}]"#,
    )
    .await;
    assert_eq!(c.conclusion, ChecksConclusion::Pending);
    assert_eq!((c.failed, c.pending), (0, 1));
}

#[tokio::test]
async fn pr_checks_fetches_only_the_checks() {
    let m = Mock::start().await;
    register_detail(&m);
    let sha = "aaaa1111aaaa1111aaaa1111aaaa1111aaaa1111";
    let c = forge(&m)
        .pr_checks(&PrRef::new("acme", "widgets", 42), sha)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(c.failed_names, vec!["test"]);
    let paths: Vec<_> = m.hits().into_iter().map(|h| h.path).collect();
    assert_eq!(paths.len(), 2, "{paths:?}");
    assert!(paths.iter().all(|p| p.contains("/commits/")), "{paths:?}");
}

#[tokio::test]
async fn notifications_parse_pr_subjects() {
    let m = Mock::start().await;
    m.on(
        "GET",
        "/notifications",
        Reply::json(&fx("notifications.json")),
    );
    let since = "2026-11-01T00:00:00Z".parse().unwrap();
    let ns = forge(&m).notifications(since).await.unwrap();
    assert_eq!(ns.len(), 2);
    assert_eq!(ns[0].reason, "review_requested");
    assert_eq!(ns[0].pr, Some(PrRef::new("acme", "widgets", 42)));
    assert_eq!(ns[1].pr, None);
    let h = &m.hits()[0];
    assert!(
        h.query.contains("since=2026-11-01T00%3A00%3A00Z"),
        "{}",
        h.query
    );
}

#[tokio::test]
async fn post_review_sends_expected_payload() {
    let m = Mock::start().await;
    m.on(
        "POST",
        "/repos/acme/widgets/pulls/42/reviews",
        Reply::json(r#"{"id": 1}"#),
    );
    forge(&m)
        .post_review(
            &PrRef::new("acme", "widgets", 42),
            DraftReview {
                event: ReviewEvent::RequestChanges,
                body: "see inline".into(),
                comments: vec![DraftReviewComment {
                    path: "src/a.rs".into(),
                    line: 10,
                    side: DiffSide::Right,
                    body: "nit".into(),
                }],
                commit_id: Some("abc".into()),
            },
        )
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_str(&m.hits()[0].body).unwrap();
    assert_eq!(body["event"], "REQUEST_CHANGES");
    assert_eq!(body["commit_id"], "abc");
    assert_eq!(body["comments"][0]["side"], "RIGHT");
    assert_eq!(body["comments"][0]["line"], 10);
}

#[tokio::test]
async fn post_reply_targets_thread_or_conversation() {
    let m = Mock::start().await;
    m.on(
        "POST",
        "/repos/acme/widgets/pulls/42/comments/9/replies",
        Reply::json(r#"{"id": 2}"#).status(201),
    );
    m.on(
        "POST",
        "/repos/acme/widgets/issues/42/comments",
        Reply::json(r#"{"id": 3}"#).status(201),
    );
    let f = forge(&m);
    let pr = PrRef::new("acme", "widgets", 42);
    f.post_reply(&pr, Some(9), "in thread").await.unwrap();
    f.post_reply(&pr, None, "top level").await.unwrap();
    let hits = m.hits();
    assert_eq!(hits.len(), 2);
    let b: serde_json::Value = serde_json::from_str(&hits[0].body).unwrap();
    assert_eq!(b["body"], "in thread");
}

#[tokio::test]
async fn remove_review_request_sends_delete_with_body() {
    let m = Mock::start().await;
    m.on(
        "DELETE",
        "/repos/acme/widgets/pulls/42/requested_reviewers",
        Reply::json(r#"{"number": 42}"#),
    );
    let f = forge(&m);
    let pr = PrRef::new("acme", "widgets", 42);
    f.remove_review_request(&pr, &["me".to_string()], &["core".to_string()])
        .await
        .unwrap();
    let hits = m.hits();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].method, "DELETE");
    let b: serde_json::Value = serde_json::from_str(&hits[0].body).unwrap();
    assert_eq!(b["reviewers"], serde_json::json!(["me"]));
    assert_eq!(b["team_reviewers"], serde_json::json!(["core"]));

    m.on(
        "DELETE",
        "/repos/acme/widgets/pulls/42/requested_reviewers",
        Reply::json(r#"{"message": "Review cannot be requested"}"#).status(422),
    );
    let err = f
        .remove_review_request(&pr, &[], &["core".to_string()])
        .await
        .unwrap_err();
    assert!(matches!(err, ForgeError::Config(_)), "{err:?}");
}

#[tokio::test]
async fn open_pr_returns_ref() {
    let m = Mock::start().await;
    m.on(
        "POST",
        "/repos/acme/widgets/pulls",
        Reply::json(r#"{"number": 77}"#).status(201),
    );
    let r = forge(&m)
        .open_pr(PrSpec {
            owner: "acme".into(),
            repo: "widgets".into(),
            title: "t".into(),
            body: "b".into(),
            head: "feature".into(),
            base: "main".into(),
            draft: true,
        })
        .await
        .unwrap();
    assert_eq!(r, PrRef::new("acme", "widgets", 77));
    let body: serde_json::Value = serde_json::from_str(&m.hits()[0].body).unwrap();
    assert_eq!(body["draft"], true);
}

#[tokio::test]
async fn rate_limit_exhaustion_is_typed() {
    let m = Mock::start().await;
    m.on(
        "GET",
        "/user",
        Reply::json(r#"{"message":"API rate limit exceeded"}"#)
            .status(403)
            .header("x-ratelimit-limit", "60")
            .header("x-ratelimit-remaining", "0")
            .header("x-ratelimit-reset", "1793700000"),
    );
    let err = forge(&m).current_user().await.unwrap_err();
    assert!(
        matches!(err, ForgeError::RateLimited { reset: Some(_) }),
        "{err:?}"
    );
}

#[tokio::test]
async fn current_user_and_auth_error() {
    let m = Mock::start().await;
    m.on("GET", "/user", Reply::json(&fx("user.json")));
    assert_eq!(forge(&m).current_user().await.unwrap(), "mattmine");
    m.on(
        "GET",
        "/user",
        Reply::json(r#"{"message":"Bad credentials"}"#).status(401),
    );
    assert!(matches!(
        forge(&m).current_user().await,
        Err(ForgeError::Auth(_))
    ));
}

#[tokio::test]
async fn poller_end_to_end_fetches_only_moved_prs() {
    let m = Mock::start().await;
    register_search(&m);
    register_detail(&m);
    m.on(
        "GET",
        "/notifications",
        Reply::json(&fx("notifications.json")),
    );
    let f: Arc<dyn Forge> = Arc::new(forge(&m));
    let mut p = Poller::new(f, "mattmine", PollState::default());

    let r1 = p.poll().await.unwrap();
    // 42 fetched fine; 40 and gadgets#7 have no detail route (404) and are reported, not fatal.
    assert_eq!(r1.updated.len(), 1);
    assert_eq!(r1.errors.len(), 2);
    assert_eq!(
        r1.events,
        vec![ForgeEvent::ReviewRequested {
            pr: PrRef::new("acme", "widgets", 42)
        }]
    );
    assert_eq!(r1.notifications.len(), 2);
    assert_eq!(r1.rate_limit.unwrap().remaining, 4990);
    assert_eq!(m.count("GET", "/repos/acme/widgets/pulls/42"), 1);

    let r2 = p.poll().await.unwrap();
    assert!(r2.updated.is_empty() || r2.updated.iter().all(|d| d.pr.number != 42));
    assert!(r2.events.is_empty());
    assert_eq!(
        m.count("GET", "/repos/acme/widgets/pulls/42"),
        1,
        "unmoved PR must not be refetched"
    );
}

#[tokio::test]
async fn token_resolution_order() {
    let env = |k: &str| match k {
        "GH_TOKEN" => Some("from-gh-token".to_string()),
        "GITHUB_TOKEN" => Some("from-github-token".to_string()),
        "GH_ENTERPRISE_TOKEN" => Some("from-ghe".to_string()),
        _ => None,
    };
    assert_eq!(
        resolve_token_with("github.com", Some("cfg"), env)
            .await
            .unwrap(),
        "cfg"
    );
    assert_eq!(
        resolve_token_with("github.com", None, env).await.unwrap(),
        "from-gh-token"
    );
    assert_eq!(
        resolve_token_with("ghe.corp.example", None, env)
            .await
            .unwrap(),
        "from-ghe"
    );
    assert_eq!(
        api_urls("ghe.corp.example"),
        (
            "https://ghe.corp.example/api/v3".to_string(),
            "https://ghe.corp.example/api/graphql".to_string()
        )
    );
}

// ---- exclude_owners (mock server only; never real GitHub) ----

fn excluding(m: &Mock, owners: &[&str]) -> GitHubForge {
    forge(m).with_exclude_owners(owners.iter().copied())
}

fn decoded_queries(m: &Mock) -> Vec<String> {
    m.hits()
        .iter()
        .map(|h| {
            h.query
                .replace("%3A", ":")
                .replace("%3a", ":")
                .replace('+', " ")
                .replace("%20", " ")
        })
        .collect()
}

#[tokio::test]
async fn search_adds_negative_qualifiers_and_drops_excluded_results() {
    let m = Mock::start().await;
    // The server "leaks" an excluded owner's PR anyway; the client must drop it.
    let mut v: serde_json::Value = serde_json::from_str(&fx("search_page1.json")).unwrap();
    v["items"][1]["repository_url"] = "https://api.github.com/repos/Example-Org/secret".into();
    m.on("GET", "/search/issues", Reply::json(&v.to_string()));
    m.on(
        "GET",
        "/notifications",
        Reply::json(&fx("notifications.json")),
    );
    let f = excluding(&m, &["example-org", "Other-Org"]);
    for q in PrQuery::ALL {
        let prs = f.search_prs(q).await.unwrap();
        assert!(prs.iter().all(|p| p.pr.owner != "Example-Org"), "{prs:?}");
        assert_eq!(prs.len(), 1);
    }
    f.search_by_author("octocat").await.unwrap();
    let qs = decoded_queries(&m);
    assert_eq!(qs.len(), PrQuery::ALL.len() + 1);
    for q in &qs {
        for o in ["example-org", "other-org"] {
            assert!(q.contains(&format!("-org:{o}")), "{q}");
            assert!(q.contains(&format!("-user:{o}")), "{q}");
        }
    }
    // Notifications from an excluded repo are dropped (acme is excluded here).
    let f = excluding(&m, &["ACME"]);
    let ns = f.notifications(chrono::Utc::now()).await.unwrap();
    assert!(ns.is_empty());
}

#[tokio::test]
async fn excluded_owner_never_produces_a_request() {
    let m = Mock::start().await;
    register_search(&m);
    register_detail(&m);
    let f = excluding(&m, &["Acme"]);
    let pr = PrRef::new("ACME", "widgets", 42);
    assert!(matches!(
        f.pr_detail(&pr).await,
        Err(ForgeError::Excluded(_))
    ));
    let review = DraftReview {
        event: ReviewEvent::Comment,
        body: "x".into(),
        comments: vec![],
        commit_id: None,
    };
    assert!(matches!(
        f.post_review(&pr, review).await,
        Err(ForgeError::Excluded(_))
    ));
    assert!(matches!(
        f.post_reply(&pr, Some(1), "x").await,
        Err(ForgeError::Excluded(_))
    ));
    assert!(matches!(
        f.post_reply(&pr, None, "x").await,
        Err(ForgeError::Excluded(_))
    ));
    assert!(matches!(
        f.remove_review_request(&pr, &["me".to_string()], &[]).await,
        Err(ForgeError::Excluded(_))
    ));
    let spec = PrSpec {
        owner: "acme".into(),
        repo: "widgets".into(),
        title: "t".into(),
        body: "b".into(),
        head: "h".into(),
        base: "main".into(),
        draft: true,
    };
    assert!(matches!(
        f.open_pr(spec).await,
        Err(ForgeError::Excluded(_))
    ));
    assert!(m.hits().is_empty(), "{:?}", m.hits());

    // A full search + detail cycle for a non-excluded owner never touches an excluded path.
    let f = excluding(&m, &["example-org"]);
    let prs = f.search_prs(PrQuery::Author).await.unwrap();
    f.pr_detail(&prs[0].pr).await.unwrap();
    assert!(m
        .hits()
        .iter()
        .all(|h| !h.path.to_ascii_lowercase().contains("example-org")));
}

#[tokio::test]
async fn pr_detail_revalidates_its_parts_and_counts_requests() {
    let m = Mock::start().await;
    register_detail(&m);
    // ETags on the REST parts: the second fetch sends If-None-Match and gets 304s.
    m.on(
        "GET",
        "/repos/acme/widgets/pulls/42",
        Reply::json(&fx("pull.json")).etag("\"p1\""),
    );
    m.on(
        "GET",
        "/repos/acme/widgets/pulls/42/reviews",
        Reply::json(&fx("reviews.json")).etag("\"r1\""),
    );
    let f = forge(&m);
    let pr = PrRef::new("acme", "widgets", 42);
    let a = f.pr_detail(&pr).await.unwrap();
    // pull + reviews + comments + graphql + check-runs + status.
    assert_eq!(f.api_calls().requests, 6);
    assert_eq!(f.api_calls().not_modified, 0);
    let b = f.pr_detail(&pr).await.unwrap();
    assert_eq!(a, b);
    assert_eq!(f.api_calls().requests, 12);
    assert_eq!(f.api_calls().not_modified, 2);
    let hits = m.hits();
    let pulls: Vec<_> = hits
        .iter()
        .filter(|h| h.path == "/repos/acme/widgets/pulls/42")
        .collect();
    assert_eq!(pulls[1].if_none_match.as_deref(), Some("\"p1\""));
    // The detail cache is never exported with the persisted (search) cache.
    assert!(f.export_cache().is_empty());
}

#[tokio::test]
async fn pr_detail_carries_githubs_review_decision() {
    let m = Mock::start().await;
    register_detail(&m);
    let pr = PrRef::new("acme", "widgets", 42);
    assert_eq!(
        forge(&m).pr_detail(&pr).await.unwrap().review_decision,
        None
    );
    let gql = fx("graphql_threads.json");
    let with = gql.replacen(
        "\"pullRequest\": {",
        "\"pullRequest\": {\"reviewDecision\": \"REVIEW_REQUIRED\",",
        1,
    );
    assert_ne!(gql, with, "fixture shape changed");
    m.on("POST", "/graphql", Reply::json(&with));
    assert_eq!(
        forge(&m).pr_detail(&pr).await.unwrap().review_decision,
        Some(GhReviewDecision::ReviewRequired)
    );
    let q = m
        .hits()
        .into_iter()
        .rev()
        .find(|h| h.path == "/graphql")
        .unwrap();
    assert!(q.body.contains("reviewDecision"), "{}", q.body);
}

#[tokio::test]
async fn pr_detail_reports_the_merge_queue() {
    let m = Mock::start().await;
    register_detail(&m);
    let pr = PrRef::new("acme", "widgets", 42);
    assert!(!forge(&m).pr_detail(&pr).await.unwrap().merge_queued);
    let gql = fx("graphql_threads.json");
    let with = gql.replacen(
        "\"pullRequest\": {",
        "\"pullRequest\": {\"isInMergeQueue\": true,",
        1,
    );
    assert_ne!(gql, with, "fixture shape changed");
    m.on("POST", "/graphql", Reply::json(&with));
    assert!(forge(&m).pr_detail(&pr).await.unwrap().merge_queued);
}

#[tokio::test]
async fn a_large_team_is_not_read_to_the_end() {
    let m = Mock::start().await;
    let page = |n: usize| {
        let logins: Vec<_> = (0..100)
            .map(|i| serde_json::json!({"login": format!("u{n}-{i}")}))
            .collect();
        serde_json::to_string(&logins).unwrap()
    };
    // Every page links to another.
    for n in 1..=4 {
        let next = format!(
            "<{{BASE}}/orgs/acme/teams/all/members?page={}>; rel=\"next\"",
            n + 1
        );
        let reply = Reply::json(&page(n)).header("link", &next);
        let reply = match n {
            1 => reply,
            _ => reply.when_query(&format!("page={n}")),
        };
        m.on("GET", "/orgs/acme/teams/all/members", reply);
    }
    let members = forge(&m).team_members("acme", "all").await.unwrap();
    assert_eq!(members.len(), 300);
    assert_eq!(m.hits().len(), 3);
}

#[tokio::test]
async fn a_repo_that_moved_is_not_followed_when_owners_are_excluded() {
    let m = Mock::start().await;
    register_detail(&m);
    let moved = || {
        Reply::json(r#"{"message":"Moved Permanently"}"#)
            .status(301)
            .header("location", "{BASE}/repositories/1/pulls/42")
    };
    m.on("GET", "/repos/acme/widgets/pulls/42", moved());
    m.on(
        "GET",
        "/repositories/1/pulls/42",
        Reply::json(&fx("pull.json")),
    );
    let pr = PrRef::new("acme", "widgets", 42);
    let f = excluding(&m, &["elsewhere"]);
    for err in [
        f.pr_detail(&pr).await.unwrap_err(),
        f.pr_updated_at(&pr).await.unwrap_err(),
    ] {
        assert!(err.is_not_found(), "{err}");
    }
    assert_eq!(m.count("GET", "/repositories/1/pulls/42"), 0);
    assert_eq!(m.count("POST", "/graphql"), 0);
    // Without exclusions a renamed repo still answers.
    forge(&m).pr_detail(&pr).await.unwrap();
    assert!(m.count("GET", "/repositories/1/pulls/42") > 0);
}
