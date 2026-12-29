//! GitHub (github.com and GitHub Enterprise Server) implementation of [`Forge`].

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{TimeZone, Utc};
use orochi_core::{TeamRef, Timestamp};
use reqwest::header::{HeaderMap, ACCEPT, AUTHORIZATION, ETAG, IF_NONE_MATCH};
use reqwest::redirect::Policy;
use reqwest::{RequestBuilder, StatusCode, Url};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::{api_urls, resolve_token};
use crate::error::{ForgeError, Result};
use crate::types::*;
use crate::Forge;

/// Configuration for [`GitHubForge::from_config`].
#[derive(Debug, Clone)]
pub struct GitHubConfig {
    /// `github.com` or a GHE hostname.
    pub host: String,
    /// Explicit token (highest priority). Otherwise env, then `gh auth token`.
    pub token: Option<String>,
    /// Override the REST base URL (default derived from `host`).
    pub api_base: Option<String>,
    /// Override the GraphQL URL (default derived from `host`).
    pub graphql_url: Option<String>,
    /// Safety cap on pages followed per listing.
    pub max_pages: usize,
    /// Owner/org logins that never reach the API (see [`ExcludeSet`]).
    pub exclude_owners: Vec<String>,
}

impl GitHubConfig {
    pub fn new(host: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            token: None,
            api_base: None,
            graphql_url: None,
            max_pages: 10,
            exclude_owners: Vec::new(),
        }
    }
}

/// Pages of 100 read from one team's member list. A team larger than this is returned
/// truncated; callers only need to know that it is large (the daemon ignores teams of more than
/// 200 members).
const TEAM_MEMBER_PAGES: usize = 3;

/// Most ETag entries kept (search URLs carry a moving `since`, so the key space grows).
const MAX_CACHE: usize = 200;
/// Most entries of the in-memory (never persisted) cache of PR detail sub-resources.
const MAX_DETAIL_CACHE: usize = 1000;

/// Which conditional-request cache a GET uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cache {
    /// No `If-None-Match`.
    Off,
    /// The persisted cache (searches, notifications): exported to the store.
    Persisted,
    /// In memory only (PR detail parts: pull, reviews, comments, checks). A `304` costs no
    /// rate-limit budget; these bodies are too many and too big to persist on every poll.
    Detail,
}

struct CacheEntry {
    etag: String,
    body: Value,
    next: Option<String>,
    /// Logical clock of the last use (for eviction and export order).
    used: u64,
}

struct Page {
    body: Value,
    next: Option<String>,
}

pub struct GitHubForge {
    client: reqwest::Client,
    follow_redirects: Arc<AtomicBool>,
    rest_base: String,
    graphql_url: String,
    token: String,
    max_pages: usize,
    exclude: ExcludeSet,
    rate: Mutex<Option<RateLimit>>,
    cache: Mutex<HashMap<String, CacheEntry>>,
    detail_cache: Mutex<HashMap<String, CacheEntry>>,
    clock: std::sync::atomic::AtomicU64,
    requests: std::sync::atomic::AtomicU64,
    not_modified: std::sync::atomic::AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn parse<T: DeserializeOwned>(v: Value) -> Result<T> {
    serde_json::from_value(v).map_err(|e| ForgeError::Parse(e.to_string()))
}

impl GitHubForge {
    /// Resolve the token (config, env, `gh`) and build a client for `cfg.host`.
    pub async fn from_config(cfg: &GitHubConfig) -> Result<Self> {
        let token = resolve_token(&cfg.host, cfg.token.as_deref()).await?;
        let (rest, gql) = api_urls(&cfg.host);
        let mut f = Self::with_urls(
            cfg.api_base.clone().unwrap_or(rest),
            cfg.graphql_url.clone().unwrap_or(gql),
            token,
        )?;
        f.max_pages = cfg.max_pages.max(1);
        Ok(f.with_exclude_owners(&cfg.exclude_owners))
    }

    /// Build a client against explicit REST/GraphQL URLs (used for GHE overrides and tests).
    pub fn with_urls(
        rest_base: impl Into<String>,
        graphql_url: impl Into<String>,
        token: impl Into<String>,
    ) -> Result<Self> {
        let follow = Arc::new(AtomicBool::new(true));
        let following = follow.clone();
        // With excluded owners no redirect is followed: a renamed or transferred repo answers
        // under its old name with one that does not say who owns it now.
        let redirects = Policy::custom(move |attempt| {
            if following.load(Ordering::Relaxed) {
                Policy::default().redirect(attempt)
            } else {
                attempt.stop()
            }
        });
        let client = reqwest::Client::builder()
            .user_agent(concat!("orochi-forge/", env!("CARGO_PKG_VERSION")))
            .timeout(std::time::Duration::from_secs(30))
            .redirect(redirects)
            .build()?;
        Ok(Self {
            client,
            follow_redirects: follow,
            rest_base: rest_base.into().trim_end_matches('/').to_string(),
            graphql_url: graphql_url.into(),
            token: token.into(),
            max_pages: 10,
            exclude: ExcludeSet::default(),
            rate: Mutex::new(None),
            cache: Mutex::new(HashMap::new()),
            detail_cache: Mutex::new(HashMap::new()),
            clock: std::sync::atomic::AtomicU64::new(1),
            requests: std::sync::atomic::AtomicU64::new(0),
            not_modified: std::sync::atomic::AtomicU64::new(0),
        })
    }

    /// Set the excluded owners (replaces any previous list).
    pub fn with_exclude_owners<I, S>(mut self, owners: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.exclude = ExcludeSet::new(owners);
        self.follow_redirects
            .store(self.exclude.is_empty(), Ordering::Relaxed);
        self
    }

    /// Search query with negative qualifiers for every excluded owner.
    fn scoped(&self, q: &str) -> String {
        format!("{q}{}", self.exclude.search_suffix())
    }

    fn keep(&self, s: &PrSummary) -> bool {
        !self.exclude.contains(&s.pr.owner)
    }

    fn tick(&self) -> u64 {
        self.clock
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    fn apply(&self, req: RequestBuilder) -> RequestBuilder {
        req.header(AUTHORIZATION, format!("Bearer {}", self.token))
            .header(ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
    }

    fn record_rate(&self, h: &HeaderMap) {
        let num = |k: &str| h.get(k)?.to_str().ok()?.parse::<i64>().ok();
        if let (Some(limit), Some(remaining)) =
            (num("x-ratelimit-limit"), num("x-ratelimit-remaining"))
        {
            let reset = num("x-ratelimit-reset").and_then(|s| Utc.timestamp_opt(s, 0).single());
            *lock(&self.rate) = Some(RateLimit {
                limit: limit.max(0) as u32,
                remaining: remaining.max(0) as u32,
                reset,
            });
        }
    }

    fn map_error(&self, status: StatusCode, url: &str, body: String) -> ForgeError {
        let rate = lock(&self.rate).clone();
        if status == StatusCode::UNAUTHORIZED {
            return ForgeError::Auth(format!("{url}: {body}"));
        }
        let exhausted = rate.as_ref().is_some_and(|r| r.remaining == 0);
        if (status == StatusCode::FORBIDDEN || status == StatusCode::TOO_MANY_REQUESTS)
            && (exhausted || body.to_ascii_lowercase().contains("rate limit"))
        {
            return ForgeError::RateLimited {
                reset: rate.and_then(|r| r.reset),
            };
        }
        ForgeError::Status {
            status: status.as_u16(),
            url: url.to_string(),
            body,
        }
    }

    fn cache_of(&self, c: Cache) -> Option<(&Mutex<HashMap<String, CacheEntry>>, usize)> {
        match c {
            Cache::Off => None,
            Cache::Persisted => Some((&self.cache, MAX_CACHE)),
            Cache::Detail => Some((&self.detail_cache, MAX_DETAIL_CACHE)),
        }
    }

    fn count_request(&self) {
        self.requests
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    async fn get_page(&self, url: &str, cached: Cache) -> Result<Page> {
        let cache = self.cache_of(cached);
        let mut req = self.client.get(url);
        if let Some((c, _)) = cache {
            if let Some(e) = lock(c).get(url) {
                req = req.header(IF_NONE_MATCH, e.etag.clone());
            }
        }
        self.count_request();
        let resp = self.apply(req).send().await;
        crate::api_log::record("GET", url, answered(&resp));
        let resp = resp?;
        self.record_rate(resp.headers());
        let status = resp.status();
        if status == StatusCode::NOT_MODIFIED {
            self.not_modified
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let used = self.tick();
            if let Some((c, _)) = cache {
                if let Some(e) = lock(c).get_mut(url) {
                    e.used = used;
                    return Ok(Page {
                        body: e.body.clone(),
                        next: e.next.clone(),
                    });
                }
            }
            return Err(ForgeError::Parse(format!(
                "304 without cached body for {url}"
            )));
        }
        let next = next_link(resp.headers());
        let etag = resp
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let bytes = resp.bytes().await?;
        if !status.is_success() {
            return Err(self.map_error(status, url, String::from_utf8_lossy(&bytes).into_owned()));
        }
        let body: Value =
            serde_json::from_slice(&bytes).map_err(|e| ForgeError::Parse(format!("{url}: {e}")))?;
        if let (Some((c, max)), Some(etag)) = (cache, etag) {
            let used = self.tick();
            let mut cache = lock(c);
            cache.insert(
                url.to_string(),
                CacheEntry {
                    etag,
                    body: body.clone(),
                    next: next.clone(),
                    used,
                },
            );
            while cache.len() > max {
                let Some(oldest) = cache
                    .iter()
                    .min_by_key(|(_, e)| e.used)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                cache.remove(&oldest);
            }
        }
        Ok(Page { body, next })
    }

    /// Follow `Link: rel="next"`; flatten arrays (or the array under `key`).
    async fn get_all(&self, url: &str, key: Option<&str>, cached: Cache) -> Result<Vec<Value>> {
        let (items, more) = self.get_up_to(url, key, cached, self.max_pages).await?;
        if more {
            tracing::warn!(url, "pagination cap reached");
        }
        Ok(items)
    }

    /// [`Self::get_all`] stopping after `max_pages`; also whether pages were left unread.
    async fn get_up_to(
        &self,
        url: &str,
        key: Option<&str>,
        cached: Cache,
        max_pages: usize,
    ) -> Result<(Vec<Value>, bool)> {
        let mut out = Vec::new();
        let mut next = Some(url.to_string());
        let mut pages = 0;
        while let Some(u) = next {
            if pages >= max_pages {
                return Ok((out, true));
            }
            pages += 1;
            let page = self.get_page(&u, cached).await?;
            let items = match key {
                Some(k) => page.body.get(k).cloned().unwrap_or(Value::Null),
                None => page.body,
            };
            match items {
                Value::Array(a) => out.extend(a),
                Value::Null => {}
                other => {
                    return Err(ForgeError::Parse(format!(
                        "expected array from {u}, got {other}"
                    )))
                }
            }
            // The bearer token goes with every page: only follow a `next` link on the API's
            // own origin (a hostile or proxied server could name any host).
            next = page.next.filter(|n| {
                let ok = same_origin(n, &self.rest_base);
                if !ok {
                    tracing::warn!(next = %n, "pagination link to another origin ignored");
                }
                ok
            });
        }
        Ok((out, false))
    }

    async fn delete_json(&self, url: &str, body: &Value) -> Result<Value> {
        self.count_request();
        let resp = self.apply(self.client.delete(url).json(body)).send().await;
        crate::api_log::record("DELETE", url, answered(&resp));
        let resp = resp?;
        self.record_rate(resp.headers());
        let status = resp.status();
        let bytes = resp.bytes().await?;
        if !status.is_success() {
            return Err(self.map_error(status, url, String::from_utf8_lossy(&bytes).into_owned()));
        }
        if bytes.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&bytes).map_err(|e| ForgeError::Parse(format!("{url}: {e}")))
    }

    async fn post_json(&self, url: &str, body: &Value) -> Result<Value> {
        self.count_request();
        let resp = self.apply(self.client.post(url).json(body)).send().await;
        crate::api_log::record("POST", url, answered(&resp));
        let resp = resp?;
        self.record_rate(resp.headers());
        let status = resp.status();
        let bytes = resp.bytes().await?;
        if !status.is_success() {
            return Err(self.map_error(status, url, String::from_utf8_lossy(&bytes).into_owned()));
        }
        if bytes.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&bytes).map_err(|e| ForgeError::Parse(format!("{url}: {e}")))
    }

    fn url(&self, path: &str, params: &[(&str, &str)]) -> Result<String> {
        let full = format!("{}{}", self.rest_base, path);
        if params.is_empty() {
            return Ok(full);
        }
        Url::parse_with_params(&full, params)
            .map(String::from)
            .map_err(|e| ForgeError::Config(e.to_string()))
    }

    /// Login of the authenticated user.
    pub async fn current_user(&self) -> Result<String> {
        let url = self.url("/user", &[])?;
        let page = self.get_page(&url, Cache::Off).await?;
        page.body
            .get("login")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| ForgeError::Parse("missing login in /user".into()))
    }

    /// Review threads, GitHub's own `reviewDecision` and whether the PR sits in the merge queue
    /// (one GraphQL call per page).
    async fn review_threads(
        &self,
        pr: &PrRef,
    ) -> Result<(Vec<ReviewThread>, Option<GhReviewDecision>, bool)> {
        const QUERY: &str = "query($owner:String!,$repo:String!,$number:Int!,$after:String){repository(owner:$owner,name:$repo){pullRequest(number:$number){reviewDecision isInMergeQueue reviewThreads(first:50,after:$after){pageInfo{hasNextPage endCursor}nodes{id isResolved isOutdated path line originalLine comments(first:100){nodes{databaseId body createdAt author{login} pullRequestReview{databaseId}}}}}}}}";
        let mut threads = Vec::new();
        let mut decision = None;
        let mut queued = false;
        let mut after: Option<String> = None;
        for _ in 0..self.max_pages {
            let resp = self
                .post_json(
                    &self.graphql_url,
                    &json!({"query": QUERY, "variables": {
                        "owner": pr.owner, "repo": pr.repo, "number": pr.number, "after": after
                    }}),
                )
                .await?;
            if let Some(errs) = resp.get("errors") {
                return Err(ForgeError::Graphql(errs.to_string()));
            }
            if after.is_none() {
                decision = resp
                    .pointer("/data/repository/pullRequest/reviewDecision")
                    .and_then(Value::as_str)
                    .and_then(GhReviewDecision::parse);
                queued = resp
                    .pointer("/data/repository/pullRequest/isInMergeQueue")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            }
            let conn = resp
                .pointer("/data/repository/pullRequest/reviewThreads")
                .cloned()
                .ok_or_else(|| ForgeError::Graphql("missing reviewThreads".into()))?;
            let conn: GqlThreads = parse(conn)?;
            threads.extend(conn.nodes.into_iter().map(GqlThread::into_thread));
            if conn.page_info.has_next_page && conn.page_info.end_cursor.is_some() {
                after = conn.page_info.end_cursor;
            } else {
                break;
            }
        }
        Ok((threads, decision, queued))
    }

    async fn checks(&self, pr: &PrRef, sha: &str) -> Result<ChecksSummary> {
        if sha.is_empty() {
            return Ok(ChecksSummary::default());
        }
        let base = format!("/repos/{}/{}/commits/{}", pr.owner, pr.repo, sha);
        // `filter=all`: the default (`latest`) picks by `completed_at`, so a re-run that is still
        // queued would be hidden behind the attempt it replaces. `latest_runs` picks instead.
        let runs_url = self.url(
            &format!("{base}/check-runs"),
            &[("per_page", "100"), ("filter", "all")],
        )?;
        let status_url = self.url(&format!("{base}/status"), &[("per_page", "100")])?;
        let (runs, statuses) = tokio::try_join!(
            self.get_all(&runs_url, Some("check_runs"), Cache::Detail),
            self.get_all(&status_url, Some("statuses"), Cache::Detail),
        )?;
        let mut s = ChecksSummary::default();
        let mut add = |name: String, class: CheckClass, detail: String, url: Option<String>| {
            s.total += 1;
            let status = item_status(&class, &detail);
            match class {
                CheckClass::Passed => s.passed += 1,
                CheckClass::Failed => {
                    s.failed += 1;
                    s.failed_names.push(name.clone());
                }
                CheckClass::Pending => s.pending += 1,
            }
            s.items.push(CheckItem {
                name,
                status,
                detail,
                url,
            });
        };
        let runs = latest_runs(
            runs.into_iter()
                .map(parse::<RawCheckRun>)
                .collect::<Result<Vec<_>>>()?,
        );
        for r in runs {
            let class = classify_run(&r.status, r.conclusion.as_deref());
            let detail = match (&class, r.conclusion) {
                (CheckClass::Pending, _) | (_, None) => r.status,
                (_, Some(c)) => c,
            };
            add(r.name, class, detail, r.details_url.or(r.html_url));
        }
        for st in statuses {
            let st: RawStatus = parse(st)?;
            add(
                st.context,
                classify_status(&st.state),
                st.state,
                st.target_url.filter(|u| !u.is_empty()),
            );
        }
        // Failures first, then pending, then the rest; stable within a class.
        s.items.sort_by_key(|i| match i.status {
            CheckStatus::Failed => 0,
            CheckStatus::Pending => 1,
            CheckStatus::Passed => 2,
            CheckStatus::Skipped => 3,
        });
        s.conclusion = if s.total == 0 {
            ChecksConclusion::None
        } else if s.pending > 0 {
            ChecksConclusion::Pending
        } else if s.failed > 0 {
            ChecksConclusion::Failure
        } else {
            ChecksConclusion::Success
        };
        Ok(s)
    }
}

/// The HTTP status of a sent request, 0 when it got no answer (for [`crate::api_log`]).
fn answered(r: &std::result::Result<reqwest::Response, reqwest::Error>) -> u16 {
    r.as_ref().map_or(0, |r| r.status().as_u16())
}

#[async_trait]
impl Forge for GitHubForge {
    async fn search_prs(&self, q: PrQuery) -> Result<Vec<PrSummary>> {
        let query = self.scoped(q.search_string());
        let url = self.url(
            "/search/issues",
            &[
                ("q", query.as_str()),
                ("sort", "updated"),
                ("order", "desc"),
                ("per_page", "100"),
            ],
        )?;
        let items = self.get_all(&url, Some("items"), Cache::Persisted).await?;
        let all = items
            .into_iter()
            .map(|v| parse::<RawSearchItem>(v).and_then(RawSearchItem::into_summary))
            .collect::<Result<Vec<_>>>()?;
        Ok(all.into_iter().filter(|s| self.keep(s)).collect())
    }

    async fn search_by_author(&self, login: &str) -> Result<Vec<PrSummary>> {
        // Logins are alphanumerics and hyphens; refuse anything that could inject qualifiers.
        if login.is_empty()
            || !login
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(ForgeError::Config(format!("bad login {login:?}")));
        }
        let q = self.scoped(&format!("is:pr is:open author:{login} archived:false"));
        let url = self.url(
            "/search/issues",
            &[
                ("q", q.as_str()),
                ("sort", "updated"),
                ("order", "desc"),
                ("per_page", "100"),
            ],
        )?;
        let items = self.get_all(&url, Some("items"), Cache::Persisted).await?;
        let all = items
            .into_iter()
            .map(|v| parse::<RawSearchItem>(v).and_then(RawSearchItem::into_summary))
            .collect::<Result<Vec<_>>>()?;
        Ok(all.into_iter().filter(|s| self.keep(s)).collect())
    }

    async fn pr_updated_at(&self, pr: &PrRef) -> Result<Option<Timestamp>> {
        self.exclude.check(&pr.owner)?;
        let url = self.url(
            &format!("/repos/{}/{}/pulls/{}", pr.owner, pr.repo, pr.number),
            &[],
        )?;
        // Same URL (and cache) as the detail's pull fetch, so an unchanged PR costs a 304.
        let page = self.get_page(&url, Cache::Detail).await?;
        #[derive(serde::Deserialize)]
        struct Updated {
            updated_at: Timestamp,
        }
        Ok(Some(parse::<Updated>(page.body)?.updated_at))
    }

    async fn pr_detail(&self, pr: &PrRef) -> Result<PrDetail> {
        self.exclude.check(&pr.owner)?;
        let base = format!("/repos/{}/{}", pr.owner, pr.repo);
        let pull_url = self.url(&format!("{base}/pulls/{}", pr.number), &[])?;
        let reviews_url = self.url(
            &format!("{base}/pulls/{}/reviews", pr.number),
            &[("per_page", "100")],
        )?;
        let comments_url = self.url(
            &format!("{base}/issues/{}/comments", pr.number),
            &[("per_page", "100")],
        )?;
        // GraphQL resolves a renamed or transferred repo's old name without saying so. With
        // excluded owners, read the pull alone first: REST answers that name with a redirect,
        // which is not followed, so nothing else is asked.
        if !self.exclude.is_empty() {
            self.get_page(&pull_url, Cache::Detail).await?;
        }
        let (pull, reviews, comments, threads) = tokio::try_join!(
            self.get_page(&pull_url, Cache::Detail),
            self.get_all(&reviews_url, None, Cache::Detail),
            self.get_all(&comments_url, None, Cache::Detail),
            self.review_threads(pr),
        )?;
        let pull: RawPull = parse(pull.body)?;
        let checks = self.checks(pr, &pull.head.sha).await?;
        let mut d = pull.into_detail(pr.clone());
        d.reviews = reviews
            .into_iter()
            .map(|v| parse::<RawReview>(v).map(RawReview::into_review))
            .collect::<Result<_>>()?;
        d.comments = comments
            .into_iter()
            .map(|v| parse::<RawComment>(v).map(RawComment::into_comment))
            .collect::<Result<_>>()?;
        d.threads = threads.0;
        d.review_decision = threads.1;
        // A merged or closed PR has left the queue whatever a stale answer says.
        d.merge_queued = threads.2 && d.state == PrState::Open;
        d.checks = checks;
        Ok(d)
    }

    async fn pr_checks(&self, pr: &PrRef, sha: &str) -> Result<Option<ChecksSummary>> {
        self.exclude.check(&pr.owner)?;
        self.checks(pr, sha).await.map(Some)
    }

    async fn pr_files(&self, pr: &PrRef) -> Result<Vec<PrFile>> {
        self.exclude.check(&pr.owner)?;
        let url = self.url(
            &format!("/repos/{}/{}/pulls/{}/files", pr.owner, pr.repo, pr.number),
            &[("per_page", "100")],
        )?;
        self.get_all(&url, None, Cache::Off)
            .await?
            .into_iter()
            .map(|v| {
                parse::<RawFile>(v).map(|f| PrFile {
                    path: f.filename,
                    old_path: f.previous_filename,
                    status: f.status,
                    additions: f.additions,
                    deletions: f.deletions,
                    patch: f.patch,
                })
            })
            .collect()
    }

    async fn notifications(&self, since: Timestamp) -> Result<Vec<Notification>> {
        let since = since.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let url = self.url(
            "/notifications",
            &[("all", "true"), ("since", &since), ("per_page", "50")],
        )?;
        let items = self.get_all(&url, None, Cache::Persisted).await?;
        let all = items
            .into_iter()
            .map(|v| parse::<RawNotification>(v).map(RawNotification::into_notification))
            .collect::<Result<Vec<_>>>()?;
        Ok(all
            .into_iter()
            .filter(|n| !self.exclude.contains_repo(&n.repo))
            .collect())
    }

    async fn post_review(&self, pr: &PrRef, review: DraftReview) -> Result<()> {
        self.exclude.check(&pr.owner)?;
        let url = self.url(
            &format!(
                "/repos/{}/{}/pulls/{}/reviews",
                pr.owner, pr.repo, pr.number
            ),
            &[],
        )?;
        let event = match review.event {
            ReviewEvent::Comment => "COMMENT",
            ReviewEvent::Approve => "APPROVE",
            ReviewEvent::RequestChanges => "REQUEST_CHANGES",
        };
        let comments: Vec<Value> = review
            .comments
            .iter()
            .map(|c| {
                json!({
                    "path": c.path,
                    "line": c.line,
                    "side": match c.side { DiffSide::Left => "LEFT", DiffSide::Right => "RIGHT" },
                    "body": c.body,
                })
            })
            .collect();
        let mut body = json!({"event": event, "body": review.body, "comments": comments});
        if let Some(sha) = review.commit_id {
            body["commit_id"] = Value::String(sha);
        }
        self.post_json(&url, &body).await.map(|_| ())
    }

    async fn post_reply(&self, pr: &PrRef, in_reply_to: Option<u64>, body: &str) -> Result<()> {
        self.exclude.check(&pr.owner)?;
        let path = match in_reply_to {
            Some(id) => format!(
                "/repos/{}/{}/pulls/{}/comments/{id}/replies",
                pr.owner, pr.repo, pr.number
            ),
            None => format!(
                "/repos/{}/{}/issues/{}/comments",
                pr.owner, pr.repo, pr.number
            ),
        };
        let url = self.url(&path, &[])?;
        self.post_json(&url, &json!({ "body": body }))
            .await
            .map(|_| ())
    }

    async fn remove_review_request(
        &self,
        pr: &PrRef,
        users: &[String],
        teams: &[String],
    ) -> Result<()> {
        self.exclude.check(&pr.owner)?;
        let url = self.url(
            &format!(
                "/repos/{}/{}/pulls/{}/requested_reviewers",
                pr.owner, pr.repo, pr.number
            ),
            &[],
        )?;
        let body = json!({ "reviewers": users, "team_reviewers": teams });
        match self.delete_json(&url, &body).await {
            Err(ForgeError::Status {
                status: 422, body, ..
            }) => Err(ForgeError::Config(format!(
                "GitHub refused to remove the review request (is it still requested?): {body}"
            ))),
            other => other.map(|_| ()),
        }
    }

    async fn open_pr(&self, spec: PrSpec) -> Result<PrRef> {
        self.exclude.check(&spec.owner)?;
        let url = self.url(&format!("/repos/{}/{}/pulls", spec.owner, spec.repo), &[])?;
        let resp = self
            .post_json(
                &url,
                &json!({
                    "title": spec.title, "body": spec.body, "head": spec.head,
                    "base": spec.base, "draft": spec.draft,
                }),
            )
            .await?;
        let number = resp
            .get("number")
            .and_then(Value::as_u64)
            .ok_or_else(|| ForgeError::Parse("missing number in create-PR response".into()))?;
        Ok(PrRef::new(spec.owner, spec.repo, number))
    }

    async fn my_teams(&self) -> Result<Vec<TeamRef>> {
        let url = self.url("/user/teams", &[("per_page", "100")])?;
        let items = self.get_all(&url, None, Cache::Off).await?;
        let mut out = Vec::new();
        for v in items {
            let slug = v.get("slug").and_then(Value::as_str);
            let org = v
                .get("organization")
                .and_then(|o| o.get("login"))
                .and_then(Value::as_str);
            if let (Some(slug), Some(org)) = (slug, org) {
                if !self.exclude.contains(org) {
                    out.push(TeamRef {
                        org: org.to_string(),
                        slug: slug.to_string(),
                    });
                }
            }
        }
        Ok(out)
    }

    async fn team_members(&self, org: &str, slug: &str) -> Result<Vec<String>> {
        self.exclude.check(org)?;
        let ok = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        };
        if !ok(org) || !ok(slug) {
            return Err(ForgeError::Config(format!("bad team {org}/{slug}")));
        }
        let url = self.url(
            &format!("/orgs/{org}/teams/{slug}/members"),
            &[("per_page", "100")],
        )?;
        let pages = TEAM_MEMBER_PAGES.min(self.max_pages);
        let (items, _) = self.get_up_to(&url, None, Cache::Off, pages).await?;
        Ok(items
            .iter()
            .filter_map(|v| v.get("login").and_then(Value::as_str).map(str::to_string))
            .collect())
    }

    fn rate_limit(&self) -> Option<RateLimit> {
        lock(&self.rate).clone()
    }

    fn api_calls(&self) -> ApiCalls {
        use std::sync::atomic::Ordering::Relaxed;
        ApiCalls {
            requests: self.requests.load(Relaxed),
            not_modified: self.not_modified.load(Relaxed),
        }
    }

    fn export_cache(&self) -> Vec<CachedResponse> {
        let cache = lock(&self.cache);
        let mut v: Vec<_> = cache.iter().collect();
        v.sort_by_key(|(_, e)| std::cmp::Reverse(e.used));
        v.into_iter()
            .map(|(url, e)| CachedResponse {
                url: url.clone(),
                etag: e.etag.clone(),
                body: e.body.clone(),
                next: e.next.clone(),
            })
            .collect()
    }

    fn import_cache(&self, entries: Vec<CachedResponse>) {
        let mut cache = lock(&self.cache);
        // Input is most-recent-first; give older entries smaller clock values.
        let n = entries.len() as u64;
        for (i, c) in entries.into_iter().take(MAX_CACHE).enumerate() {
            cache.entry(c.url).or_insert(CacheEntry {
                etag: c.etag,
                body: c.body,
                next: c.next,
                used: n - i as u64,
            });
        }
        self.clock
            .fetch_max(n + 1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Whether `url` has the same scheme, host and port as `base`.
fn same_origin(url: &str, base: &str) -> bool {
    match (reqwest::Url::parse(url), reqwest::Url::parse(base)) {
        (Ok(a), Ok(b)) => {
            a.scheme() == b.scheme()
                && a.host_str() == b.host_str()
                && a.port_or_known_default() == b.port_or_known_default()
        }
        _ => false,
    }
}

fn next_link(h: &HeaderMap) -> Option<String> {
    let link = h.get("link")?.to_str().ok()?;
    link.split(',').find_map(|part| {
        let (url, rel) = part.split_once(';')?;
        if rel.contains("rel=\"next\"") {
            Some(
                url.trim()
                    .trim_start_matches('<')
                    .trim_end_matches('>')
                    .to_string(),
            )
        } else {
            None
        }
    })
}

enum CheckClass {
    Passed,
    Failed,
    Pending,
}

/// Keep only the newest run per (app, name): a re-run (or a second workflow run on the same
/// sha, e.g. one cancelled by a concurrency group) supersedes the older ones, as on GitHub's
/// own checks rollup. Newest = highest id (GitHub allocates them in creation order), then
/// latest `started_at`: a re-run still queued has no `started_at` yet, and must already win over
/// the failed attempt it replaces. Order of first appearance is kept.
fn latest_runs(runs: Vec<RawCheckRun>) -> Vec<RawCheckRun> {
    let mut best: HashMap<(Option<u64>, String), usize> = HashMap::new();
    let mut keep: Vec<RawCheckRun> = Vec::with_capacity(runs.len());
    for r in runs {
        let key = (r.app.as_ref().map(|a| a.id), r.name.clone());
        match best.get(&key).and_then(|&i| keep.get_mut(i)) {
            Some(old) => {
                if (r.id, r.started_at) > (old.id, old.started_at) {
                    *old = r;
                }
            }
            None => {
                best.insert(key, keep.len());
                keep.push(r);
            }
        }
    }
    keep
}

fn classify_run(status: &str, conclusion: Option<&str>) -> CheckClass {
    if status != "completed" {
        return CheckClass::Pending;
    }
    match conclusion.unwrap_or("") {
        // Cancelled (usually superseded by a newer run) and stale runs block nothing; the
        // checks list shows them as skipped, so they must not turn the rollup red either.
        "success" | "neutral" | "skipped" | "cancelled" | "stale" => CheckClass::Passed,
        _ => CheckClass::Failed,
    }
}

/// What the checks list shows for a run (skipped/neutral/cancelled/stale are not "passed").
fn item_status(class: &CheckClass, detail: &str) -> CheckStatus {
    match class {
        CheckClass::Failed => CheckStatus::Failed,
        CheckClass::Pending => CheckStatus::Pending,
        CheckClass::Passed if matches!(detail, "neutral" | "skipped" | "cancelled" | "stale") => {
            CheckStatus::Skipped
        }
        CheckClass::Passed => CheckStatus::Passed,
    }
}

fn classify_status(state: &str) -> CheckClass {
    match state {
        "success" => CheckClass::Passed,
        "pending" => CheckClass::Pending,
        _ => CheckClass::Failed,
    }
}

// ---- raw GitHub shapes ------------------------------------------------------------------

#[derive(Deserialize)]
struct RawUser {
    login: String,
}

fn login(u: Option<RawUser>) -> String {
    u.map(|u| u.login).unwrap_or_else(|| "ghost".into())
}

#[derive(Deserialize)]
struct RawSearchItem {
    number: u64,
    title: String,
    state: String,
    #[serde(default)]
    draft: bool,
    user: Option<RawUser>,
    updated_at: Timestamp,
    html_url: String,
    repository_url: String,
    pull_request: Option<RawSearchPr>,
}

#[derive(Deserialize)]
struct RawSearchPr {
    merged_at: Option<Timestamp>,
}

impl RawSearchItem {
    fn into_summary(self) -> Result<PrSummary> {
        let mut segs = self.repository_url.trim_end_matches('/').rsplit('/');
        let (repo, owner) = (segs.next(), segs.next());
        let (Some(repo), Some(owner)) = (repo, owner) else {
            return Err(ForgeError::Parse(format!(
                "bad repository_url {}",
                self.repository_url
            )));
        };
        let merged = self
            .pull_request
            .as_ref()
            .is_some_and(|p| p.merged_at.is_some());
        Ok(PrSummary {
            pr: PrRef::new(owner, repo, self.number),
            title: self.title,
            author: login(self.user),
            state: if merged {
                PrState::Merged
            } else if self.state == "closed" {
                PrState::Closed
            } else {
                PrState::Open
            },
            draft: self.draft,
            updated_at: self.updated_at,
            html_url: self.html_url,
        })
    }
}

#[derive(Deserialize)]
struct RawTeam {
    slug: String,
}

#[derive(Deserialize)]
struct RawBranch {
    sha: String,
    #[serde(rename = "ref")]
    ref_: String,
    #[serde(default)]
    repo: Option<RawRepoMeta>,
}

#[derive(Deserialize)]
struct RawRepoMeta {
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    full_name: Option<String>,
}

#[derive(Deserialize)]
struct RawPull {
    title: String,
    body: Option<String>,
    state: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    merged: bool,
    mergeable: Option<bool>,
    mergeable_state: Option<String>,
    user: Option<RawUser>,
    head: RawBranch,
    base: RawBranch,
    updated_at: Timestamp,
    html_url: String,
    #[serde(default)]
    requested_reviewers: Vec<RawUser>,
    #[serde(default)]
    requested_teams: Vec<RawTeam>,
    #[serde(default)]
    assignees: Vec<RawUser>,
    #[serde(default)]
    labels: Vec<RawLabel>,
    #[serde(default)]
    additions: u32,
    #[serde(default)]
    deletions: u32,
    #[serde(default)]
    changed_files: u32,
}

impl RawPull {
    fn into_detail(self, pr: PrRef) -> PrDetail {
        PrDetail {
            pr,
            title: self.title,
            body: self.body.unwrap_or_default(),
            author: login(self.user),
            state: if self.merged {
                PrState::Merged
            } else if self.state == "closed" {
                PrState::Closed
            } else {
                PrState::Open
            },
            draft: self.draft,
            mergeable: self.mergeable,
            mergeable_state: self.mergeable_state,
            head_sha: self.head.sha,
            head_ref: self.head.ref_,
            head_repo: self.head.repo.and_then(|r| r.full_name),
            repo_archived: self.base.repo.as_ref().is_some_and(|r| r.archived),
            base_ref: self.base.ref_,
            updated_at: self.updated_at,
            html_url: self.html_url,
            requested_reviewers: self
                .requested_reviewers
                .into_iter()
                .map(|u| u.login)
                .collect(),
            requested_teams: self.requested_teams.into_iter().map(|t| t.slug).collect(),
            assignees: self.assignees.into_iter().map(|u| u.login).collect(),
            labels: self.labels.into_iter().map(|l| l.name).collect(),
            additions: self.additions,
            deletions: self.deletions,
            changed_files: self.changed_files,
            ..PrDetail::default()
        }
    }
}

#[derive(Deserialize)]
struct RawReview {
    id: u64,
    user: Option<RawUser>,
    state: String,
    body: Option<String>,
    submitted_at: Option<Timestamp>,
    commit_id: Option<String>,
}

impl RawReview {
    fn into_review(self) -> Review {
        Review {
            id: self.id,
            author: login(self.user),
            state: ReviewState::parse(&self.state),
            body: self.body.unwrap_or_default(),
            submitted_at: self.submitted_at,
            commit_id: self.commit_id,
        }
    }
}

#[derive(Deserialize)]
struct RawComment {
    id: u64,
    user: Option<RawUser>,
    body: Option<String>,
    created_at: Timestamp,
}

impl RawComment {
    fn into_comment(self) -> IssueComment {
        IssueComment {
            id: self.id,
            author: login(self.user),
            body: self.body.unwrap_or_default(),
            created_at: self.created_at,
        }
    }
}

#[derive(Deserialize)]
struct RawCheckRun {
    #[serde(default)]
    id: u64,
    #[serde(default)]
    started_at: Option<Timestamp>,
    #[serde(default)]
    app: Option<RawApp>,
    name: String,
    status: String,
    conclusion: Option<String>,
    #[serde(default)]
    details_url: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
}

#[derive(Deserialize)]
struct RawApp {
    id: u64,
}

#[derive(Deserialize)]
struct RawStatus {
    context: String,
    state: String,
    #[serde(default)]
    target_url: Option<String>,
}

#[derive(Deserialize)]
struct RawLabel {
    name: String,
}

#[derive(Deserialize)]
struct RawFile {
    filename: String,
    #[serde(default)]
    previous_filename: Option<String>,
    status: String,
    #[serde(default)]
    additions: u32,
    #[serde(default)]
    deletions: u32,
    #[serde(default)]
    patch: Option<String>,
}

#[derive(Deserialize)]
struct RawSubject {
    title: String,
    url: Option<String>,
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct RawNotifRepo {
    full_name: String,
}

#[derive(Deserialize)]
struct RawNotification {
    id: String,
    reason: String,
    unread: bool,
    updated_at: Timestamp,
    subject: RawSubject,
    repository: RawNotifRepo,
}

impl RawNotification {
    fn into_notification(self) -> Notification {
        let pr = if self.subject.kind == "PullRequest" {
            self.subject.url.as_deref().and_then(|u| {
                let mut segs = u.trim_end_matches('/').rsplit('/');
                let number = segs.next()?.parse().ok()?;
                let (owner, repo) = self.repository.full_name.split_once('/')?;
                Some(PrRef::new(owner, repo, number))
            })
        } else {
            None
        };
        Notification {
            id: self.id,
            reason: self.reason,
            unread: self.unread,
            updated_at: self.updated_at,
            title: self.subject.title,
            repo: self.repository.full_name,
            subject_type: self.subject.kind,
            pr,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlPageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}

#[derive(Deserialize)]
struct GqlThreads {
    #[serde(rename = "pageInfo")]
    page_info: GqlPageInfo,
    nodes: Vec<GqlThread>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlThread {
    id: String,
    is_resolved: bool,
    is_outdated: bool,
    path: String,
    line: Option<u32>,
    original_line: Option<u32>,
    comments: GqlComments,
}

#[derive(Deserialize)]
struct GqlComments {
    nodes: Vec<GqlComment>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlComment {
    database_id: u64,
    body: String,
    created_at: Timestamp,
    author: Option<RawUser>,
    pull_request_review: Option<GqlReviewRef>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlReviewRef {
    database_id: u64,
}

impl GqlThread {
    fn into_thread(self) -> ReviewThread {
        ReviewThread {
            id: self.id,
            path: self.path,
            line: self.line.or(self.original_line),
            is_resolved: self.is_resolved,
            is_outdated: self.is_outdated,
            comments: self
                .comments
                .nodes
                .into_iter()
                .map(|c| ThreadComment {
                    id: c.database_id,
                    author: login(c.author),
                    body: c.body,
                    created_at: c.created_at,
                    review_id: c.pull_request_review.map(|r| r.database_id),
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod origin_tests {
    #[test]
    fn pagination_stays_on_the_api_origin() {
        let base = "https://api.github.com";
        assert!(super::same_origin(
            "https://api.github.com/repos/a/b/pulls?page=2",
            base
        ));
        assert!(super::same_origin("https://api.github.com:443/x", base));
        assert!(!super::same_origin(
            "https://evil.example/repos?page=2",
            base
        ));
        assert!(!super::same_origin("http://api.github.com/x", base));
        assert!(!super::same_origin(
            "https://api.github.com.evil.example/x",
            base
        ));
        assert!(!super::same_origin("not a url", base));
    }
}
