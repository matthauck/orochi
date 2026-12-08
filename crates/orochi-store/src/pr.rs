//! M3: PR mirror, people (author tags), forge poll cursor and the forge event log.

use crate::util::*;
use crate::{Result, Store, StoreError};
use orochi_core::{
    now, CiState, Person, PersonTag, PrKey, PrRole, PrState, PullRequest, ReviewDecision, TeamInfo,
    Timestamp, WatchReason,
};
use sqlx::sqlite::SqliteRow;
use sqlx::{AssertSqlSafe, Row};
use std::collections::HashMap;

/// A mirrored PR plus the last forge detail JSON (orochi-forge `PrDetail`).
#[derive(Debug, Clone, PartialEq)]
pub struct PrRow {
    pub pr: PullRequest,
    pub detail: serde_json::Value,
}

/// Filter for [`Store::list_prs`].
#[derive(Debug, Clone, Default)]
pub struct PrFilter {
    pub forge: Option<String>,
    /// `None` = any state.
    pub state: Option<PrState>,
}

/// Persisted per-forge poll cursor.
#[derive(Debug, Clone, PartialEq)]
pub struct ForgeState {
    pub forge: String,
    pub me: Option<String>,
    pub notifications_since: Option<Timestamp>,
}

/// One persisted conditional-request cache entry.
#[derive(Debug, Clone, PartialEq)]
pub struct EtagRow {
    pub url: String,
    pub etag: String,
    pub body: serde_json::Value,
    pub next: Option<String>,
}

/// One row of the append-only forge event log.
#[derive(Debug, Clone, PartialEq)]
pub struct ForgeEventRow {
    pub id: i64,
    pub pr: PrKey,
    pub kind: String,
    pub event: serde_json::Value,
    pub at: Timestamp,
}

/// A forge event with its PR's title when the PR is still mirrored (recent-events feed).
#[derive(Debug, Clone, PartialEq)]
pub struct RecentForgeEvent {
    pub row: ForgeEventRow,
    pub title: Option<String>,
}

pub(crate) fn pr_from_row(r: &SqliteRow) -> Result<PullRequest> {
    Ok(PullRequest {
        forge: r.try_get("forge")?,
        owner: r.try_get("owner")?,
        repo: r.try_get("repo")?,
        number: r.try_get::<i64, _>("number")? as u64,
        title: r.try_get("title")?,
        author: r.try_get("author")?,
        my_role: parse_enum::<PrRole>(&r.try_get::<String, _>("my_role")?)?,
        state: parse_enum::<PrState>(&r.try_get::<String, _>("state")?)?,
        draft: r.try_get::<i64, _>("draft")? != 0,
        review_state: parse_enum::<ReviewDecision>(&r.try_get::<String, _>("review_state")?)?,
        ci_state: parse_enum::<CiState>(&r.try_get::<String, _>("ci_state")?)?,
        review_requested: r.try_get::<i64, _>("review_requested")? != 0,
        requested_teams: parse_json(&r.try_get::<String, _>("requested_teams")?)?,
        html_url: r.try_get("html_url")?,
        head_sha: r.try_get("head_sha")?,
        head_ref: r.try_get("head_ref")?,
        base_ref: r.try_get("base_ref")?,
        last_activity: parse_ts(&r.try_get::<String, _>("last_activity")?)?,
        attention_since: parse_ts_opt(r.try_get("attention_since")?)?,
        last_seen: parse_ts_opt(r.try_get("last_seen")?)?,
        snoozed_until: parse_ts_opt(r.try_get("snoozed_until")?)?,
        snooze_until_activity: r.try_get::<i64, _>("snooze_until_activity")? != 0,
        watch_until: parse_ts_opt(r.try_get("watch_until")?)?,
        watch_reason: r
            .try_get::<Option<String>, _>("watch_reason")?
            .map(|s| parse_enum::<WatchReason>(&s))
            .transpose()?,
    })
}

const LIST_COLS: &str = "forge, owner, repo, number, title, author, my_role, state, draft, review_state, ci_state, review_requested, requested_teams, html_url, head_sha, head_ref, base_ref, last_activity, attention_since, last_seen, snoozed_until, snooze_until_activity, watch_until, watch_reason";

pub(crate) fn normalize_login(login: &str) -> String {
    login.trim().trim_start_matches('@').to_ascii_lowercase()
}

impl Store {
    /// Insert or update a PR from a poll. The user-owned columns (`last_seen`, snooze) of an
    /// existing row are kept; when `wake` is true an "until activity" snooze is cleared.
    pub async fn upsert_pr_from_poll(&self, row: &PrRow, wake: bool) -> Result<()> {
        let p = &row.pr;
        sqlx::query(
            "INSERT INTO prs (forge, owner, repo, number, title, author, my_role, state, draft,
               review_state, ci_state, review_requested, html_url, head_sha, head_ref, base_ref,
               last_activity, attention_since, last_seen, snoozed_until, snooze_until_activity,
               detail, updated_at, requested_teams)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?25)
             ON CONFLICT (forge, owner, repo, number) DO UPDATE SET
               title = excluded.title, author = excluded.author, my_role = excluded.my_role,
               state = excluded.state, draft = excluded.draft,
               review_state = excluded.review_state, ci_state = excluded.ci_state,
               review_requested = excluded.review_requested, html_url = excluded.html_url,
               head_sha = excluded.head_sha, head_ref = excluded.head_ref, base_ref = excluded.base_ref,
               last_activity = excluded.last_activity, attention_since = excluded.attention_since,
               snoozed_until = CASE WHEN ?24 AND prs.snooze_until_activity = 1 THEN NULL ELSE prs.snoozed_until END,
               snooze_until_activity = CASE WHEN ?24 THEN 0 ELSE prs.snooze_until_activity END,
               detail = excluded.detail, updated_at = excluded.updated_at,
               requested_teams = excluded.requested_teams, dirty = 0",
        )
        .bind(&p.forge)
        .bind(&p.owner)
        .bind(&p.repo)
        .bind(p.number as i64)
        .bind(&p.title)
        .bind(&p.author)
        .bind(enum_str(&p.my_role))
        .bind(enum_str(&p.state))
        .bind(p.draft)
        .bind(enum_str(&p.review_state))
        .bind(enum_str(&p.ci_state))
        .bind(p.review_requested)
        .bind(&p.html_url)
        .bind(&p.head_sha)
        .bind(&p.head_ref)
        .bind(&p.base_ref)
        .bind(ts(&p.last_activity))
        .bind(ts_opt(&p.attention_since))
        .bind(ts_opt(&p.last_seen))
        .bind(ts_opt(&p.snoozed_until))
        .bind(p.snooze_until_activity)
        .bind(json_str(&row.detail)?)
        .bind(ts(&now()))
        .bind(wake)
        .bind(json_str(&p.requested_teams)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Delete a mirrored PR and its forge events (it dropped out of every search).
    pub async fn delete_pr(&self, key: &PrKey) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        for table in ["prs", "forge_events"] {
            sqlx::query(AssertSqlSafe(format!(
                "DELETE FROM {table} WHERE forge = ? AND owner = ? AND repo = ? AND number = ?"
            )))
            .bind(&key.forge)
            .bind(&key.owner)
            .bind(&key.repo)
            .bind(key.number as i64)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn find_pr(&self, key: &PrKey) -> Result<Option<PullRequest>> {
        let sql = format!(
            "SELECT {LIST_COLS} FROM prs WHERE forge = ? AND owner = ? AND repo = ? AND number = ?"
        );
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(&key.forge)
            .bind(&key.owner)
            .bind(&key.repo)
            .bind(key.number as i64)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map(pr_from_row).transpose()
    }

    pub async fn get_pr(&self, key: &PrKey) -> Result<PullRequest> {
        self.find_pr(key)
            .await?
            .ok_or_else(|| StoreError::NotFound(format!("pr {}:{key}", key.forge)))
    }

    /// Summary plus the stored forge detail JSON.
    pub async fn get_pr_row(&self, key: &PrKey) -> Result<PrRow> {
        let pr = self.get_pr(key).await?;
        let d: String = sqlx::query_scalar(
            "SELECT detail FROM prs WHERE forge = ? AND owner = ? AND repo = ? AND number = ?",
        )
        .bind(&key.forge)
        .bind(&key.owner)
        .bind(&key.repo)
        .bind(key.number as i64)
        .fetch_one(&self.pool)
        .await?;
        Ok(PrRow {
            pr,
            detail: parse_json(&d)?,
        })
    }

    /// Mirrored PRs (without detail), newest forge activity first.
    pub async fn list_prs(&self, filter: &PrFilter) -> Result<Vec<PullRequest>> {
        let sql = format!(
            "SELECT {LIST_COLS} FROM prs
             WHERE (?1 IS NULL OR forge = ?1) AND (?2 IS NULL OR state = ?2)
             ORDER BY last_activity DESC, forge, owner, repo, number DESC"
        );
        let rows = sqlx::query(AssertSqlSafe(sql))
            .bind(&filter.forge)
            .bind(filter.state.as_ref().map(enum_str))
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(pr_from_row).collect()
    }

    /// Open PRs whose stored detail says they conflict with their base
    /// ([`orochi_core::pr::pr_has_conflicts`]).
    pub async fn conflicting_prs(&self) -> Result<std::collections::HashSet<PrKey>> {
        let rows = sqlx::query(
            "SELECT forge, owner, repo, number,
                    json_extract(detail, '$.mergeable') AS m,
                    json_extract(detail, '$.mergeable_state') AS ms
             FROM prs WHERE state = 'open'",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut out = std::collections::HashSet::new();
        for r in rows {
            let m = r.try_get::<Option<i64>, _>("m")?.map(|v| v != 0);
            let ms: Option<String> = r.try_get("ms")?;
            if orochi_core::pr::pr_has_conflicts(m, ms.as_deref()) {
                out.insert(PrKey::new(
                    &r.try_get::<String, _>("forge")?,
                    &r.try_get::<String, _>("owner")?,
                    &r.try_get::<String, _>("repo")?,
                    r.try_get::<i64, _>("number")? as u64,
                ));
            }
        }
        Ok(out)
    }

    /// Open PRs whose repo is archived (stored detail `repo_archived`): read-only, so nothing
    /// about them can be acted on; they stay out of the inbox.
    pub async fn archived_repo_prs(&self) -> Result<std::collections::HashSet<PrKey>> {
        let rows = sqlx::query(
            "SELECT forge, owner, repo, number FROM prs
             WHERE state = 'open' AND json_extract(detail, '$.repo_archived') = 1",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut out = std::collections::HashSet::new();
        for r in rows {
            out.insert(PrKey::new(
                &r.try_get::<String, _>("forge")?,
                &r.try_get::<String, _>("owner")?,
                &r.try_get::<String, _>("repo")?,
                r.try_get::<i64, _>("number")? as u64,
            ));
        }
        Ok(out)
    }

    /// Stored forge detail JSON by PR: every mirrored PR, or just `only`.
    pub async fn pr_details(
        &self,
        only: Option<&PrKey>,
    ) -> Result<HashMap<PrKey, serde_json::Value>> {
        let rows = match only {
            Some(k) => {
                sqlx::query(
                    "SELECT forge, owner, repo, number, detail FROM prs
                     WHERE forge = ? AND owner = ? COLLATE NOCASE AND repo = ? COLLATE NOCASE
                       AND number = ?",
                )
                .bind(&k.forge)
                .bind(&k.owner)
                .bind(&k.repo)
                .bind(k.number as i64)
                .fetch_all(&self.pool)
                .await?
            }
            None => {
                sqlx::query("SELECT forge, owner, repo, number, detail FROM prs")
                    .fetch_all(&self.pool)
                    .await?
            }
        };
        let mut out = HashMap::new();
        for r in rows {
            let key = PrKey::new(
                r.try_get::<String, _>("forge")?,
                r.try_get::<String, _>("owner")?,
                r.try_get::<String, _>("repo")?,
                r.try_get::<i64, _>("number")? as u64,
            );
            if let Ok(v) = parse_json(&r.try_get::<String, _>("detail")?) {
                out.insert(key, v);
            }
        }
        Ok(out)
    }

    /// Stored forge detail JSON of every mirrored PR of a forge (seeds the poller baseline).
    pub async fn list_pr_details(&self, forge: &str) -> Result<Vec<serde_json::Value>> {
        let rows: Vec<String> = sqlx::query_scalar("SELECT detail FROM prs WHERE forge = ?")
            .bind(forge)
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(|s| parse_json(s)).collect()
    }

    /// Number of open PRs mirrored for a forge.
    pub async fn count_open_prs(&self, forge: &str) -> Result<u32> {
        let n: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM prs WHERE forge = ? AND state = 'open'")
                .bind(forge)
                .fetch_one(&self.pool)
                .await?;
        Ok(n as u32)
    }

    /// Set `last_seen` (None clears it).
    pub async fn set_pr_seen(&self, key: &PrKey, at: Option<Timestamp>) -> Result<PullRequest> {
        let n = sqlx::query(
            "UPDATE prs SET last_seen = ? WHERE forge = ? AND owner = ? AND repo = ? AND number = ?",
        )
        .bind(ts_opt(&at))
        .bind(&key.forge)
        .bind(&key.owner)
        .bind(&key.repo)
        .bind(key.number as i64)
        .execute(&self.pool)
        .await?
        .rows_affected();
        if n == 0 {
            return Err(StoreError::NotFound(format!("pr {}:{key}", key.forge)));
        }
        self.get_pr(key).await
    }

    /// Set (or clear, with `None`/`false`) the snooze of a PR.
    pub async fn set_pr_snooze(
        &self,
        key: &PrKey,
        until: Option<Timestamp>,
        until_activity: bool,
    ) -> Result<PullRequest> {
        let n = sqlx::query(
            "UPDATE prs SET snoozed_until = ?, snooze_until_activity = ?
             WHERE forge = ? AND owner = ? AND repo = ? AND number = ?",
        )
        .bind(ts_opt(&until))
        .bind(until_activity)
        .bind(&key.forge)
        .bind(&key.owner)
        .bind(&key.repo)
        .bind(key.number as i64)
        .execute(&self.pool)
        .await?
        .rows_affected();
        if n == 0 {
            return Err(StoreError::NotFound(format!("pr {}:{key}", key.forge)));
        }
        self.get_pr(key).await
    }

    /// Start (`until` set) or stop watching a PR.
    pub async fn set_pr_watch(
        &self,
        key: &PrKey,
        until: Option<Timestamp>,
        reason: Option<WatchReason>,
    ) -> Result<PullRequest> {
        let n = sqlx::query(
            "UPDATE prs SET watch_until = ?, watch_reason = ?
             WHERE forge = ? AND owner = ? COLLATE NOCASE AND repo = ? COLLATE NOCASE
               AND number = ?",
        )
        .bind(ts_opt(&until))
        .bind(until.and(reason).as_ref().map(enum_str))
        .bind(&key.forge)
        .bind(&key.owner)
        .bind(&key.repo)
        .bind(key.number as i64)
        .execute(&self.pool)
        .await?
        .rows_affected();
        if n == 0 {
            return Err(StoreError::NotFound(format!("pr {}:{key}", key.forge)));
        }
        // The key may be typed (case differs from the forge's).
        let sql = format!(
            "SELECT {LIST_COLS} FROM prs
             WHERE forge = ? AND owner = ? COLLATE NOCASE AND repo = ? COLLATE NOCASE
               AND number = ?"
        );
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(&key.forge)
            .bind(&key.owner)
            .bind(&key.repo)
            .bind(key.number as i64)
            .fetch_one(&self.pool)
            .await?;
        pr_from_row(&row)
    }

    /// Open PRs of a forge whose watch is still running at `at`.
    pub async fn watched_prs(&self, forge: &str, at: &Timestamp) -> Result<Vec<PrKey>> {
        let rows = sqlx::query(
            "SELECT forge, owner, repo, number FROM prs
             WHERE forge = ? AND state = 'open' AND watch_until > ?",
        )
        .bind(forge)
        .bind(ts(at))
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| {
                Ok(PrKey::new(
                    r.try_get::<String, _>("forge")?,
                    r.try_get::<String, _>("owner")?,
                    r.try_get::<String, _>("repo")?,
                    r.try_get::<i64, _>("number")? as u64,
                ))
            })
            .collect()
    }

    /// Merged or closed PRs whose last forge activity is before `cutoff` (retention candidates).
    pub async fn closed_prs_before(&self, cutoff: &Timestamp) -> Result<Vec<PullRequest>> {
        let sql = format!(
            "SELECT {LIST_COLS} FROM prs WHERE state != 'open' AND last_activity < ?
             ORDER BY last_activity"
        );
        let rows = sqlx::query(AssertSqlSafe(sql))
            .bind(ts(cutoff))
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(pr_from_row).collect()
    }

    // ---- my teams ----

    /// My team memberships and teammates on `forge`; `None` when never fetched successfully
    /// (callers then treat every requested team as mine and nobody as a teammate).
    pub async fn forge_team_info(&self, forge: &str) -> Result<Option<TeamInfo>> {
        let v: Option<String> = sqlx::query_scalar("SELECT info FROM forge_teams WHERE forge = ?")
            .bind(forge)
            .fetch_optional(&self.pool)
            .await?;
        v.map(|s| parse_json(&s)).transpose()
    }

    /// Replace the stored team info of `forge`; true when it changed.
    pub async fn set_forge_team_info(&self, forge: &str, info: &TeamInfo) -> Result<bool> {
        let changed = self.forge_team_info(forge).await?.as_ref() != Some(info);
        sqlx::query(
            "INSERT INTO forge_teams (forge, info, updated_at) VALUES (?,?,?)
             ON CONFLICT (forge) DO UPDATE SET info = excluded.info, updated_at = excluded.updated_at",
        )
        .bind(forge)
        .bind(json_str(info)?)
        .bind(ts(&now()))
        .execute(&self.pool)
        .await?;
        Ok(changed)
    }

    /// Team info of every forge that has one.
    pub async fn all_forge_team_info(&self) -> Result<HashMap<String, TeamInfo>> {
        let rows = sqlx::query("SELECT forge, info FROM forge_teams")
            .fetch_all(&self.pool)
            .await?;
        let mut out = HashMap::new();
        for r in rows {
            if let Ok(i) = parse_json(&r.try_get::<String, _>("info")?) {
                out.insert(r.try_get::<String, _>("forge")?, i);
            }
        }
        Ok(out)
    }

    // ---- people ----

    /// Tagged people, sorted by login.
    pub async fn list_people(&self) -> Result<Vec<Person>> {
        let rows = sqlx::query("SELECT login, tags FROM people ORDER BY login")
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(|r| {
                Ok(Person {
                    login: r.try_get("login")?,
                    tags: parse_json(&r.try_get::<String, _>("tags")?)?,
                })
            })
            .collect()
    }

    /// login (lowercased) -> tags.
    pub async fn people_tags(&self) -> Result<HashMap<String, Vec<PersonTag>>> {
        Ok(self
            .list_people()
            .await?
            .into_iter()
            .map(|p| (p.login, p.tags))
            .collect())
    }

    /// Replace a person's tags (deduplicated, order kept). Empty removes the person.
    pub async fn set_person_tags(&self, login: &str, tags: &[PersonTag]) -> Result<Person> {
        let login = normalize_login(login);
        if login.is_empty() {
            return Err(StoreError::Corrupt("empty login".into()));
        }
        let mut dedup: Vec<PersonTag> = Vec::new();
        for t in tags {
            if !dedup.contains(t) {
                dedup.push(*t);
            }
        }
        if dedup.is_empty() {
            sqlx::query("DELETE FROM people WHERE login = ?")
                .bind(&login)
                .execute(&self.pool)
                .await?;
        } else {
            sqlx::query(
                "INSERT INTO people (login, tags) VALUES (?, ?)
                 ON CONFLICT (login) DO UPDATE SET tags = excluded.tags",
            )
            .bind(&login)
            .bind(json_str(&dedup)?)
            .execute(&self.pool)
            .await?;
        }
        Ok(Person { login, tags: dedup })
    }

    // ---- forge poll cursor ----

    pub async fn get_forge_state(&self, forge: &str) -> Result<Option<ForgeState>> {
        let row = sqlx::query("SELECT * FROM forge_state WHERE forge = ?")
            .bind(forge)
            .fetch_optional(&self.pool)
            .await?;
        row.map(|r| {
            Ok(ForgeState {
                forge: r.try_get("forge")?,
                me: r.try_get("me")?,
                notifications_since: parse_ts_opt(r.try_get("notifications_since")?)?,
            })
        })
        .transpose()
    }

    pub async fn set_forge_state(&self, st: &ForgeState) -> Result<()> {
        sqlx::query(
            "INSERT INTO forge_state (forge, me, notifications_since, updated_at) VALUES (?,?,?,?)
             ON CONFLICT (forge) DO UPDATE SET me = excluded.me,
               notifications_since = excluded.notifications_since, updated_at = excluded.updated_at",
        )
        .bind(&st.forge)
        .bind(&st.me)
        .bind(ts_opt(&st.notifications_since))
        .bind(ts(&now()))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    // ---- conditional-request (ETag) cache ----

    /// Replace the persisted ETag cache of `forge` (rows are ordered most recently used first).
    pub async fn replace_forge_etags(&self, forge: &str, rows: &[EtagRow]) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("DELETE FROM forge_etags WHERE forge = ?")
            .bind(forge)
            .execute(&mut *tx)
            .await?;
        for (i, r) in rows.iter().enumerate() {
            sqlx::query(
                "INSERT INTO forge_etags (forge, url, etag, body, next, rank) VALUES (?,?,?,?,?,?)",
            )
            .bind(forge)
            .bind(&r.url)
            .bind(&r.etag)
            .bind(json_str(&r.body)?)
            .bind(&r.next)
            .bind(i as i64)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// The persisted ETag cache of `forge`, most recently used first.
    pub async fn list_forge_etags(&self, forge: &str) -> Result<Vec<EtagRow>> {
        let rows = sqlx::query("SELECT * FROM forge_etags WHERE forge = ? ORDER BY rank")
            .bind(forge)
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(|r| {
                Ok(EtagRow {
                    url: r.try_get("url")?,
                    etag: r.try_get("etag")?,
                    body: parse_json(&r.try_get::<String, _>("body")?)?,
                    next: r.try_get("next")?,
                })
            })
            .collect()
    }

    // ---- forge event log ----

    pub async fn append_forge_event(
        &self,
        key: &PrKey,
        kind: &str,
        event: &serde_json::Value,
    ) -> Result<i64> {
        let row = sqlx::query(
            "INSERT INTO forge_events (forge, owner, repo, number, kind, event, at)
             VALUES (?,?,?,?,?,?,?) RETURNING id",
        )
        .bind(&key.forge)
        .bind(&key.owner)
        .bind(&key.repo)
        .bind(key.number as i64)
        .bind(kind)
        .bind(json_str(event)?)
        .bind(ts(&now()))
        .fetch_one(&self.pool)
        .await?;
        Ok(row.try_get("id")?)
    }

    /// Delete forge events older than `cutoff`; returns how many. (The audit log and
    /// transcripts are never pruned.)
    pub async fn prune_forge_events(&self, cutoff: &orochi_core::Timestamp) -> Result<u64> {
        let res = sqlx::query("DELETE FROM forge_events WHERE at < ?")
            .bind(ts(cutoff))
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected())
    }

    /// Delete every mirrored PR, forge event and cached (ETag) response of `forge` that belongs
    /// to `owner` (case-insensitive; used by the startup exclude-list purge). Returns
    /// `(prs, events, etags)` deleted.
    pub async fn purge_forge_owner(&self, forge: &str, owner: &str) -> Result<(u64, u64, u64)> {
        let owner = owner.trim();
        if owner.is_empty() {
            return Ok((0, 0, 0));
        }
        let like = format!(
            "%{}%",
            owner
                .to_ascii_lowercase()
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        );
        let mut tx = self.pool.begin().await?;
        let prs = sqlx::query("DELETE FROM prs WHERE forge = ? AND owner = ? COLLATE NOCASE")
            .bind(forge)
            .bind(owner)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let events =
            sqlx::query("DELETE FROM forge_events WHERE forge = ? AND owner = ? COLLATE NOCASE")
                .bind(forge)
                .bind(owner)
                .execute(&mut *tx)
                .await?
                .rows_affected();
        let etags = sqlx::query(
            "DELETE FROM forge_etags WHERE forge = ?
             AND (lower(url) LIKE ?2 ESCAPE '\\' OR lower(body) LIKE ?2 ESCAPE '\\')",
        )
        .bind(forge)
        .bind(&like)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        tx.commit().await?;
        Ok((prs, events, etags))
    }

    /// Mark a mirrored PR dirty (a change hint was deferred) or clean. False when no such PR.
    pub async fn set_pr_dirty(&self, key: &PrKey, dirty: bool) -> Result<bool> {
        let n = sqlx::query(
            "UPDATE prs SET dirty = ? WHERE forge = ? AND owner = ? AND repo = ? AND number = ?",
        )
        .bind(dirty)
        .bind(&key.forge)
        .bind(&key.owner)
        .bind(&key.repo)
        .bind(key.number as i64)
        .execute(&self.pool)
        .await?
        .rows_affected();
        Ok(n > 0)
    }

    /// Whether a mirrored PR is marked dirty (false when unknown).
    pub async fn pr_dirty(&self, key: &PrKey) -> Result<bool> {
        let v: Option<i64> = sqlx::query_scalar(
            "SELECT dirty FROM prs WHERE forge = ? AND owner = ? AND repo = ? AND number = ?",
        )
        .bind(&key.forge)
        .bind(&key.owner)
        .bind(&key.repo)
        .bind(key.number as i64)
        .fetch_optional(&self.pool)
        .await?;
        Ok(v.unwrap_or(0) != 0)
    }

    /// Dirty PRs of a forge.
    pub async fn dirty_prs(&self, forge: &str) -> Result<Vec<PrKey>> {
        let rows =
            sqlx::query("SELECT forge, owner, repo, number FROM prs WHERE forge = ? AND dirty = 1")
                .bind(forge)
                .fetch_all(&self.pool)
                .await?;
        rows.iter()
            .map(|r| {
                Ok(PrKey::new(
                    r.try_get::<String, _>("forge")?,
                    r.try_get::<String, _>("owner")?,
                    r.try_get::<String, _>("repo")?,
                    r.try_get::<i64, _>("number")? as u64,
                ))
            })
            .collect()
    }

    /// Forge ids that have any mirrored data (PRs, events, poll cursor, ETags, teams).
    pub async fn mirrored_forges(&self) -> Result<Vec<String>> {
        let v: Vec<String> = sqlx::query_scalar(
            "SELECT forge FROM prs UNION SELECT forge FROM forge_events
             UNION SELECT forge FROM forge_state UNION SELECT forge FROM forge_etags
             UNION SELECT forge FROM forge_teams ORDER BY 1",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(v)
    }

    /// Delete everything mirrored from `forge` (PRs, forge events, poll cursor, ETags, team
    /// info): the forge is no longer configured. Tasks, comments and rule firings stay. Returns
    /// the rows deleted.
    pub async fn purge_forge(&self, forge: &str) -> Result<u64> {
        let mut tx = self.pool.begin().await?;
        let mut n = 0;
        for table in [
            "prs",
            "forge_events",
            "forge_state",
            "forge_etags",
            "forge_teams",
        ] {
            n += sqlx::query(AssertSqlSafe(format!(
                "DELETE FROM {table} WHERE forge = ?"
            )))
            .bind(forge)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        }
        tx.commit().await?;
        Ok(n)
    }

    /// Test support: set an event's timestamp.
    #[doc(hidden)]
    pub async fn backdate_forge_event(&self, id: i64, at: &orochi_core::Timestamp) -> Result<()> {
        sqlx::query("UPDATE forge_events SET at = ? WHERE id = ?")
            .bind(ts(at))
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Events of one PR, newest first.
    pub async fn list_forge_events(&self, key: &PrKey, limit: u32) -> Result<Vec<ForgeEventRow>> {
        let rows = sqlx::query(
            "SELECT * FROM forge_events WHERE forge = ? AND owner = ? AND repo = ? AND number = ?
             ORDER BY id DESC LIMIT ?",
        )
        .bind(&key.forge)
        .bind(&key.owner)
        .bind(&key.repo)
        .bind(key.number as i64)
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| {
                Ok(ForgeEventRow {
                    id: r.try_get("id")?,
                    pr: PrKey::new(
                        key.forge.clone(),
                        r.try_get::<String, _>("owner")?,
                        r.try_get::<String, _>("repo")?,
                        r.try_get::<i64, _>("number")? as u64,
                    ),
                    kind: r.try_get("kind")?,
                    event: parse_json(&r.try_get::<String, _>("event")?)?,
                    at: parse_ts(&r.try_get::<String, _>("at")?)?,
                })
            })
            .collect()
    }

    /// Most recent events across all PRs (optionally one forge), newest first, with PR titles.
    pub async fn list_recent_forge_events(
        &self,
        forge: Option<&str>,
        limit: u32,
    ) -> Result<Vec<RecentForgeEvent>> {
        let rows = sqlx::query(
            "SELECT e.*, p.title AS pr_title FROM forge_events e
             LEFT JOIN prs p ON p.forge = e.forge AND p.owner = e.owner
                AND p.repo = e.repo AND p.number = e.number
             WHERE (? IS NULL OR e.forge = ?)
             ORDER BY e.id DESC LIMIT ?",
        )
        .bind(forge)
        .bind(forge)
        .bind(limit as i64)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|r| {
                Ok(RecentForgeEvent {
                    row: ForgeEventRow {
                        id: r.try_get("id")?,
                        pr: PrKey::new(
                            r.try_get::<String, _>("forge")?,
                            r.try_get::<String, _>("owner")?,
                            r.try_get::<String, _>("repo")?,
                            r.try_get::<i64, _>("number")? as u64,
                        ),
                        kind: r.try_get("kind")?,
                        event: parse_json(&r.try_get::<String, _>("event")?)?,
                        at: parse_ts(&r.try_get::<String, _>("at")?)?,
                    },
                    title: r.try_get("pr_title")?,
                })
            })
            .collect()
    }
}
