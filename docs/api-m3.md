# orochi API: M3 PR inbox

Addendum to `docs/api.md` (same conventions: JSON, snake_case, RFC 3339 UTC timestamps, bearer auth, error shape `{"error":{"code","message"}}`, lists returned bare). Wire types live in `orochi-core` (`crates/orochi-core/src/pr.rs`, `event.rs`, `model.rs`); the daemon side is `crates/orochi-daemon/src/{forge,notify}.rs` and `src/api/{prs,forge,people}.rs`.

Everything here is **backward compatible**: existing endpoints keep their shape, only new fields are added. With no `[[forge]]` configured the daemon behaves exactly as in M2 (`/api/prs` is `[]`, `/api/forge/status` is `[]`).

## Concepts

- A **forge** is a configured connection (`[[forge]]` in config; M3 supports `kind = "github"`, github.com and GHE). Each has an `id` (e.g. `"github"`) used in URLs.
- The daemon **polls** each enabled forge on `POST /api/forge/poll` (the web refresh button), and every `poll_interval_secs` (default 900, 15 minutes; 0 = manual only), mirrors PRs into SQLite, turns changes into normalized events (`ReviewRequested`, `ReviewSubmitted`, `CommentAdded`, `ChecksCompleted`, `PushedToPr`, `PrMerged`, `PrClosed`, `MergeConflict` (an open PR starts conflicting with its base; never on first sight)), appends them to a `forge_events` log, recomputes the inbox and emits WS events.
- A PR is identified by `(forge, owner, repo, number)`. In URLs: `/api/prs/:forge/:owner/:repo/:number` (owner/repo matched case-insensitively).
- **My role** on a PR: `author` | `reviewer` (requested or already reviewed) | `mentioned` | `watching` (anything else: involved some other way, or discovered via a watched author).
- **Repo association**: `repo_id` is set when `owner/repo` equals the `full_name` of a registered repo (case-insensitive; if several match, the one whose remote host equals the forge host wins). Otherwise `null`; such PRs still appear everywhere, but "open task for PR" returns `409`.

## Shapes

```jsonc
// PrView  (list items, and the base of the detail response)
{
  "forge": "github", "owner": "acme", "repo": "widgets", "number": 42,
  "title": "Add retry to uploader", "author": "alice",
  "my_role": "author",                  // author | reviewer | mentioned | watching
  "state": "open",                      // open | closed | merged
  "draft": false,
  "review_state": "changes_requested",  // none | approved | changes_requested   (latest decisive review per reviewer; any changes_requested wins)
  "ci_state": "failure",                // none | pending | success | failure
  "review_requested": false,            // true while a review is requested from ME personally (not a team)
  "requested_teams": ["core"],          // slugs of the teams a review is requested from (owning org = `owner`); NOT narrowed to my teams
  "html_url": "https://github.com/acme/widgets/pull/42",
  "head_sha": "abc123", "head_ref": "alice/retry", "base_ref": "main",
  "last_activity": "2026-11-05T12:00:00.000Z",  // forge `updated_at` of the PR
  "attention_since": "2026-11-05T11:00:00.000Z|null", // when something needing me last happened (see "Inbox semantics")
  "last_seen": "...|null",              // set by POST .../seen
  "snoozed_until": "...|null",
  "snooze_until_activity": false,
  "watch_until": "...|null",            // kept and polled until then although no search may match it (see "Watching a PR")
  "watch_reason": "manual|team_reviewed|null",
  "repo_id": "01J...|null",             // registered repo this PR belongs to
  "author_tags": ["watch"],             // tags on `author` (see People); [] if none
  "group": "my_prs",                    // inbox group the PR belongs to right now, ignoring snooze: "my_prs" | "review_requests" | "team_review_requests" | "watching" | null
  "unseen": true,                       // last_seen is null or older than last_activity
  "snoozed": false,                     // snooze currently active
  "task_ids": ["01J..."]                // tasks linked to this PR (tasks.pr_number + pr_repo, else the task's repo), done and archived ones included
}

// PrDetailView = PrView fields plus:
{
  ...PrView,
  "detail": {                           // forge detail as last fetched (orochi-forge `PrDetail`, field names exactly as below)
    "pr": { "owner": "acme", "repo": "widgets", "number": 42 },
    "title": "...", "body": "markdown", "author": "alice",
    "state": "open", "draft": false,
    "mergeable": true, "mergeable_state": "clean",       // null while the forge computes it
    "head_sha": "abc123", "head_ref": "alice/retry", "base_ref": "main",
    "updated_at": "...", "html_url": "...",
    "requested_reviewers": ["mhauck"], "requested_teams": ["core"],
    "reviews": [ { "id": 1, "author": "bob", "state": "changes_requested",   // approved | changes_requested | commented | dismissed | pending
                   "body": "...", "submitted_at": "...|null", "commit_id": "abc|null" } ],
    "threads": [ { "id": "PRRT_..", "path": "src/a.rs", "line": 14, "is_resolved": false, "is_outdated": false,
                   "comments": [ { "id": 9, "author": "bob", "body": "...", "created_at": "...", "review_id": 1 } ] } ],
    "comments": [ { "id": 5, "author": "carol", "body": "...", "created_at": "..." } ],   // conversation comments
    "checks": { "total": 3, "passed": 2, "failed": 1, "pending": 0, "conclusion": "failure",  // none | pending | success | failure
                "failed_names": ["ci/test"] }
  },
  "events": [                           // newest first, last 50 from the forge_events log
    { "id": 17, "at": "...", "kind": "review_submitted",
      "event": { "type": "review_submitted", "pr": {...}, "state": "changes_requested", "author": "bob", "review_id": 1 } }
  ]
}

// Person
{ "login": "alice", "tags": ["watch", "priority"] }      // tags: watch | mute | priority

// InboxItem (extended; old fields unchanged)
{
  "id": "...", "kind": "permission|turn_finished|error|pr_activity|review_request|watching",
  "task_id": "...|null", "permission_id": "...|null", "title": "...", "since": "...", "snoozed_until": null,   // PR items: `title` is the PR title alone (repo#number is in `pr`)
  // new in M3:
  "group": "agent_needs_me",            // agent_needs_me | my_prs | review_requests | team_review_requests | watching
  "pr": { "forge": "github", "owner": "acme", "repo": "widgets", "number": 42 } ,   // null for task items
  "author": "alice",                    // PR author, null for task items
  "author_tags": ["priority"],          // [] for task items
  "reason": "changes_requested"         // PR items: changes_requested | ci_failed | approved | activity | review_requested | team_review_requested | new_activity ; task items: null, or your_verdict (docs/api.md "Your verdict")
  "from_teammate": true,                // team_review_requests only, omitted when false: the PR author is a member of one of the requested teams that I am also in
  "teams": ["core"],                    // team_review_requests only, omitted when empty: the requested teams that are mine (sorted)
  "draft": true                         // PR items only, omitted when false: the PR is a draft (clients hide these unless the filter has `is:draft`)
}

// ForgeStatus
{
  "id": "github", "kind": "github", "host": "github.com", "enabled": true,
  "me": "mhauck|null",                  // authenticated login; null until the first successful connect
  "interval_secs": 60,
  "polling": false,                     // a poll is running right now
  "last_poll_at": "...|null",           // when the last attempt finished
  "last_poll_ok": true,                 // null before the first attempt
  "last_error": null,                   // message of the last failed attempt (auth, rate limit, transport), cleared on success
  "last_poll_ms": 812,                  // duration of the last attempt
  "next_poll_at": "...|null",
  "rate_limit": { "limit": 5000, "remaining": 4890, "reset": "...|null" },   // null if unknown
  "pr_count": 12,                       // open PRs mirrored
  "poll_errors": [ { "pr": "acme/widgets#42", "message": "..." } ],           // per-PR failures of the last poll (the cycle still succeeded, e.g. a 403 from org SAML enforcement); at most 20, messages truncated to 300 chars
  "octobot": {                          // present only when the forge has a [forge.octobot] table; omitted otherwise
    "state": "disabled|locked|connecting|connected|disconnected",   // "disabled" = `enabled = false` (no stream; plain polling); "locked" = the encrypted key_file waits for its passphrase (POST /api/keys/unlock, docs/api.md; plain polling meanwhile)
    "endpoint": "https://octobot.example.com",
    "key_file": "~/.config/orochi/octobot_ed25519",   // the configured key_file as written; omitted when signing with an agent
    "since": "...|null",                // when `state` last changed
    "last_error": null,                 // why the stream is down (while disconnected); null otherwise
    "last_cause": null,                 // "config" | "unreachable" | "ended" while disconnected, else null. "config" needs the user to fix something (no key accepted, signer unusable, bad endpoint or username); the others retry on their own
    "retry_at": null,                   // when octobot's client retries (disconnected only)
    "last_change_at": "...|null",       // last change hint received
    "changes_received": 0               // hints received since the daemon started
  },
  "activity": {                         // forge traffic the daemon causes; totals since start, *_last_hour a sliding hour
    "polls": 3, "polls_last_hour": 2,             // full poll cycles
    "refreshes": 41, "refreshes_last_hour": 12,   // single-PR refetches (hints, webhooks, refresh, opening a dirty PR)
    "api_requests": 420, "api_requests_last_hour": 96,   // HTTP requests (REST + GraphQL)
    "api_not_modified": 150,            // of those, conditional requests answered 304 (no rate-limit cost)
    "hints": 300,                       // change hints received (octobot + webhooks), per PR named
    "hints_coalesced": 240,             // folded into a refresh already waiting for the PR to go quiet
    "hints_ignored": 20,                // actions that change nothing the inbox or rules look at (labels, assignees, ...) and webhook deliveries received before: PR only marked dirty
    "hints_deferred": 5,                // PR nothing depends on now: marked dirty instead of refetched
    "dirty_prs": 3                      // PRs marked dirty right now
  }
}
At most 1000 PRs per daemon wait for a refresh at a time. Hints for further PRs are not dropped: once the quiet period has passed, one poll refetches every open mirrored PR of that forge (they count as `hints_coalesced`).

A single-PR refetch costs six requests (pull, reviews, conversation comments, GraphQL review threads plus `reviewDecision`, check runs, commit statuses); the REST ones are conditional (`If-None-Match`, an in-memory ETag cache that is not persisted), so an unchanged PR mostly costs `304`s.

`review_state` uses GitHub's own `reviewDecision` (GraphQL, fetched with the review threads) when the repo reports one: it applies dismissals ("dismiss stale approvals" on push, manual dismissal), CODEOWNERS and required-review counts like the PR page. `review_required` maps to `none`. Without one (no review requirement) it is derived from the reviews as before.

`interval_secs` is the interval in effect now (0 = manual): while an octobot stream is connected it is the fallback interval, so it changes on connect and disconnect (see "Octobot change events" in `docs/api-m4.md`); `next_poll_at` follows it.

// TaskView gains (additive):
{ ..., "snoozed_until": "...|null", "snooze_until_activity": false }
```

## Inbox

### `GET /api/inbox`
`200 -> InboxItem[]`. Same endpoint as M1; also contains review-request PR items. The inbox holds only things I must act on. Snoozed items are excluded. Order:

Draft PRs are listed like any other PR (same groups and rules) but flagged `draft: true`. Clients hide them by default and show them when the list filter asks for drafts (`is:draft`; see `docs/api-inbox.md`). Before this flag existed the daemon dropped them; clients treat a missing `draft` as `false`.

1. By group: `agent_needs_me`, `my_prs`, `review_requests`, `team_review_requests`.
2. Within a group:
   - `agent_needs_me` and `my_prs`: `since` ascending (waited longest first).
   - `review_requests` and `team_review_requests`: author rank first (`priority` tag = 0, `watch` tag = 1, otherwise 2), then `since` ascending (oldest first). In `team_review_requests`, items with `from_teammate` come first ("From your teammates"), then the rest ("Team requests"); each part keeps that order.

Task items (`agent_needs_me`) are: one `permission` item per pending permission; otherwise one item for a task whose `agent_state` is `waiting_input` (`kind` `turn_finished`) or `errored` (`kind` `error`). Idle, stopped and not-yet-started tasks (even with `turn == me`) are not inbox items; they stay on the task list. Clients that ignore `group` keep working.

### Inbox semantics (PR items)

Only `open` PRs. `snoozed` PRs/tasks are excluded. The inbox holds `my_prs` items (my PRs that need me, by state; see the table) and the `review_requests` and `team_review_requests` groups. `watching` PRs are not inbox items. `PrView.group` keeps its own rule (below) for the PRs view.

| Group | A PR is in it when | `since` | `kind` |
|---|---|---|---|
| `review_requests` | `review_requested == true` (stays until I submit a review or the request is removed, even after I open it) | `attention_since` (when requested) | `review_request` |
| `team_review_requests` | not mine (`my_role != author`), `review_requested == false` (a personal request wins: the PR is in `review_requests` only), and at least one requested team is one of mine (see below) | `attention_since` | `review_request` (`reason: team_review_requested`) |
| `my_prs` (inbox) | `my_role == author` (a draft too, flagged `draft`) and it needs me: merge conflicts (stored detail `mergeable: false` or `mergeable_state: "dirty"`), `ci_state == failure`, `review_state == changes_requested`, or `review_state == approved` (ready to merge). `reason` is the first that applies, in that order: `conflicts`, `ci_failed`, `changes_requested`, `approved`. Stays while the state holds, seen or not. | `attention_since`, else `last_activity` | `pr_activity` |
| `my_prs` (`PrView.group`, PRs view) | `my_role == author` and `attention_since` is set and (`last_seen` is null or `< attention_since`) | n/a | n/a |
| `watching` (PRs view only) | not mine, not review-requested, author has tag `watch` and not `mute`, and (`last_seen` null or `< last_activity`) | n/a | n/a |

`attention_since` is bumped to the poll time when, for a PR I authored: a review is submitted by someone else, a comment is added by someone else, or checks complete with a failure. For other PRs: a review is requested of me, a push, a review, or a comment. On first sight of a PR it is initialised from the PR state (author PR with `changes_requested` or `ci_state == failure`; review requested of me) using the forge `updated_at`. My own activity never counts. Opening the PR in the UI calls `POST .../seen`, which clears `my_prs`/`watching` items until new attention arrives.

**Teams.** Once at connect and then at most hourly the daemon asks the forge for my teams (GitHub `GET /user/teams`, paginated; org + slug) and, for each team, its members (`GET /orgs/{org}/teams/{slug}/members`, paginated). It keeps the team list and, per team, the lowercased logins of its members (excluding me) in the store (`forge_teams`; an older stored shape without per-team members is read as "no members" until the next refresh rewrites it). A team with more than 200 members, or whose members cannot be read, has no members recorded (an org-wide team would make everyone a teammate), so its PRs are never "from teammates". `requested_teams` holds bare slugs (the PR's `owner` is the org; an `org/slug` entry is accepted too), matched case-insensitively against my teams of that org. A PR is a team request when at least one requested team is mine; `teams` lists those; `from_teammate` is true when the PR author is a member of one of the requested teams that I am also in (the teams `teams` lists) - sharing some other team with me does not count. If the memberships cannot be fetched (e.g. the token lacks `read:org`) the daemon logs it once and falls back: every requested team counts as mine and nobody is a teammate, so every team request lands in "Team requests". A previously fetched list is kept across failures. `PrView.group` applies the same rule. Team requests push a notification only if `[notifications.kinds] team_review_requested` is on (default off); that notification fires when a team request on a PR first becomes mine.

**Dedupe against tasks.** A PR is *linked* to a task when the task is not done/archived, its `pr_repo` (else its repo's `full_name`) equals `owner/repo` (case-insensitive; a repo with a `forge_id` must match the PR's forge) and `task.pr_number == number`; with several, the most recently updated task. For `my_prs`, `review_requests` and `team_review_requests` PR items (the folded task item gets the PR item's reason, e.g. `ci_failed` or `review_requested`):

- No linked task: unchanged (`task_id: null`).
- Linked task, but the task has no inbox item of its own: the PR row stays, with `task_id` set to the task (clients open the task, not the PR).
- PRs of an archived (read-only) repo are never inbox items (`PrDetail.repo_archived`, from the REST pull's `base.repo.archived`). Searches already skip archived repos (`archived:false`), so such a PR falls out of the poll; one a task still uses is kept with its last fetched state instead of the stale one. A repo locked for migration is not archived and has no flag for it: snooze its PRs "until new activity".
- Linked task that also has item(s) in the inbox (pending permission, needs input, error): the PR row is dropped. The task's item(s) stay in `agent_needs_me` and gain `pr` (the key) and `reason: "review_requested"`; their `kind`, `id`, `since`, `title` and `group` are unchanged. A task item with `pr` set is still a task item (`task_id` set).
- Snooze: a snoozed PR contributes nothing (the task item then has `pr: null`). A snoozed task hides its own item, so the PR row shows with `task_id` set.

`watching` is not an inbox group.

Snooze (PRs and tasks): `snoozed_until` (a time) and/or `snooze_until_activity`. Active when `snooze_until_activity` is true and (`snoozed_until` is null or still in the future), or when only `snoozed_until` is set and in the future. So `{until, until_activity:true}` ends at whichever comes first: the time, or new activity. **Activity** for a PR = any normalized event for it from a poll (this clears both fields); for a task = the agent's state changing (it starts running, asks for permission, finishes...), which also clears both.

## PRs

### `GET /api/prs?group=&role=&state=&forge=&repo_id=&author=&snoozed=`
All optional.
- `group`: `my_prs` | `review_requests` | `team_review_requests` | `watching` (matches `PrView.group`; snoozed PRs are included unless `snoozed=exclude`).
- `role`: `author` | `reviewer` | `mentioned` | `watching`.
- `state`: `open` (default) | `closed` | `merged` | `all`.
- `forge`: forge id. `repo_id`: only PRs mapped to that registered repo. `author`: login, case-insensitive.
- `snoozed`: `exclude` hides snoozed PRs, `only` shows only snoozed ones.

`200 -> PrView[]`, sorted by `last_activity` descending. `400` for an unknown enum value.

### `GET /api/prs/:forge/:owner/:repo/:number`
`200 -> PrDetailView`. `404` unknown PR (only PRs seen by a poll exist).

### `POST /api/prs/:forge/:owner/:repo/:number/seen`
Sets `last_seen = now`. Empty body. `200 -> PrView`. Emits `pr_updated` and `inbox_changed`.

### `POST /api/prs/:forge/:owner/:repo/:number/snooze`
Request: `{ "until": "2026-11-06T09:00:00Z", "until_activity": false }`. At least one of `until` (must be in the future) or `until_activity: true` is required, else `400`.
`200 -> PrView`. Emits `pr_updated`, `inbox_changed`.

### `DELETE /api/prs/:forge/:owner/:repo/:number/snooze`
Clears both snooze fields. `200 -> PrView` (no-op if not snoozed). Emits `pr_updated`, `inbox_changed`.

### `POST /api/prs/watch`
Request: `{ "url": "https://<host>/<owner>/<repo>/pull/<n>" }` (anything after the number is ignored) or `{ "url": "<owner>/<repo>#<n>" }` (only with a single forge). Fetches the PR if it is not mirrored yet and watches it for 30 days. `200 -> PrView`. `400`: not a PR link, no forge for the host (or several forges and the short form), an excluded owner, or the fetch failed.

### `POST /api/prs/:forge/:owner/:repo/:number/watch`
Watch a mirrored PR for 30 days (restarts the 30 days if already watched). `200 -> PrView`; `404` unknown PR. `DELETE` stops watching (`watch_until`/`watch_reason` null); the next poll forgets the PR unless a search still lists it. Both emit `pr_updated`, `inbox_changed`.

### Watching a PR
The searches only list open PRs I am directly involved in, and an open PR none of them lists any more is forgotten. A **watched** PR is kept anyway until `watch_until`:

- `manual`: `POST .../watch` (web: `pr.watch` / `pr.unwatch`, or paste a PR link into the palette).
- `team_reviewed`: a PR requested from one of my teams fell out of the searches because a teammate reviewed it (GitHub then drops the team's request, so `review-requested:@me` stops listing it). Detected when the PR drops: one of my teams was requested in the stored detail, is no longer requested, and the fresh detail has a review the stored one lacked by a member of that team (by anyone but the author and me when the team's roster is unknown). A request that was simply removed (no such review) drops the PR as before.

A watched PR counts as matched by the poller; when no search lists it, each cycle checks only its `updated_at` (`GET /repos/{o}/{r}/pulls/{n}`, a `304` when unchanged) and refetches the detail when it moved. It stays out of the inbox; the web PRs list shows it under "Watching". Once it is merged or closed it is no longer watched, and a watch past `watch_until` lapses (the PR is then forgotten at the next poll unless a search lists it).

### `POST /api/prs/:forge/:owner/:repo/:number/task`  -- open a task for a PR
Request: `{ "kind": "review", "prompt": "optional", "blank": false }` (`kind`: `review` | `work`; `prompt` optional; `blank: true` starts the session with no first message, so it waits for the user's; `blank` with a non-empty `prompt` is `400`).

- Requires `repo_id != null` (else `409`, message says to register the repo) and no existing not-done task of the same kind linked to the PR (`409`, message names the task id; use `task_ids` in the PR to navigate).
- Creates a task with `pr_number` set, title `Review owner/repo#42: <pr title>` (review) or `PR owner/repo#42: <pr title>` (work), leases a slot (queued if none is free, like `POST /api/tasks`), fetches `refs/pull/<n>/head` from `origin` into `refs/orochi/pr/<n>` and switches the slot to a local branch at that commit:
  - `review`: branch `<branch_prefix>/review-pr-<n>-<slug>`-style unique name (see `branch_prefix`), permission mode = `permission_modes.review`, else the global `permission_mode` (default `auto`).
  - `work`: branch = the PR's `head_ref` when it is a branch of the same repo, so pushes update the PR; for a fork's PR (or a `head_ref` that is not a valid branch name) it is `pr/<n>`, since the name is the fork author's choice. An existing local branch with commits the PR head lacks is never reset: the task fails to start with a message saying so; permission mode = `permission_modes.work`/`permission_mode`.
- Default prompt when none is given (and not `blank`): for `review`, `[pr_commands] review` with the PR URL (default `Review this PR: <pr url>`; `""` means that default); for `work`, `[pr_commands] respond` (default `Triage review feedback on this PR: <pr url>`). Nothing from the PR (title, body, threads) is put in the message; see docs/api-m4.md "Agent prompts are static" for how the URL is appended. Sessions linked to a PR get the untrusted-input guidance in their system prompt. A `review` task of a PR that a local work task wrote also gets that task's request and the user's report answers after the first message (docs/report.md, "Review context"); that text is local, not from the forge.
- `blank: true`: no first message. The transcript starts with a `system` note instead of a `user_message`; the session is spawned on the PR head and waits; the user's first `POST /api/tasks/:id/messages` is its first turn. The web/TUI `space w` ("work on this PR") uses `kind: "work", blank: true` when the PR has no open session.
- `201 -> TaskView` (`pr_number` set, `kind` as requested). `404` unknown PR. `400` bad kind. A checkout failure (e.g. the ref is missing) is reported as a `system` transcript error entry and the session is `errored`, like other activation failures.

## People (author tags)

### `GET /api/people`
`200 -> Person[]` (only logins that currently have at least one tag), sorted by login.

### `PUT /api/people/:login`
Request: `{ "tags": ["watch", "priority"] }` — replaces the tag set (deduplicated). Empty list removes the person. Logins are case-insensitive and returned lowercased. `400` for unknown tags.
`200 -> Person`. Emits `inbox_changed` and a `pr_updated` for each mirrored PR by that author (their `author_tags`/`group` changed).
Notes: `watch` makes the author's open PRs appear in `watching` on new activity and makes the poller search `author:<login>` so PRs I am not otherwise involved in are discovered; `mute` hides from `watching` (a review request from a muted author still shows in `review_requests`); `priority` sorts first.

## Teams

### `GET /api/teams`
`200 -> TeamView[]`: `{ "forge": "github", "org": "acme", "slug": "core", "members": ["tina", ...] }` for every team I am in on each configured forge, sorted by (forge, org, slug). `members` are the lowercased logins stored by the hourly team refresh (see **Teams** under the inbox rules above), excluding me; empty when the team is over the size cap or its members could not be read. Teams of `exclude_owners` orgs are never listed (nor are their members fetched). `[]` when no team info has been fetched successfully yet. Used by the web client's "Find people" palette.

## Task snooze

### `POST /api/tasks/:id/snooze`
Request `{ "until": ts?, "until_activity": bool? }` (same rules as for PRs). `200 -> TaskView`. Emits `task_updated`, `inbox_changed`. `404` unknown task, `409` task done.
### `DELETE /api/tasks/:id/snooze`
`200 -> TaskView`.

## Reports

### `GET /api/reports/ignoring`
Review requests I have not opened, oldest first, so neglect is visible: open PRs with `review_requested == true` and (`last_seen` null or `< requested_since`). Includes snoozed ones (flagged by `snoozed`).
`200 -> IgnoringEntry[]`:
```json
{ "pr": PrView, "requested_since": "...", "age_secs": 93784 }
```
`requested_since` is `attention_since` (falls back to `last_activity`; on first sight it is the forge `updated_at`, so very old requests show their real age); `age_secs` is relative to the server clock.

## Forge status and polling

### `GET /api/forge/status`
`200 -> ForgeStatus[]` (one per enabled forge; `[]` when none are configured).

Removing a `[[forge]]` (or setting `enabled = false`) and reloading the config (`POST /api/config/reload`, SIGHUP) stops that forge at once: its poll loop and octobot stream end, its mirrored PRs, forge events, poll cursor, ETag cache and team info are deleted and `forge_removed` + `inbox_changed` are published, so its PRs and host leave every view and the `host:` suggestions. Tasks stay. At startup the same purge runs for any forge id with stored data that the config no longer enables. Adding or changing a forge still needs a restart (`restart_required: ["forge"]`).

### `GET /api/forge/events`
Query: `limit` (default 100, clamped to 1..=500; non-numeric is `400`), `forge` (optional forge id).
`200 -> ForgeEventItem[]`, the newest rows of the forge event log across all PRs, newest first:
```json
{ "id": 42, "forge": "github", "owner": "acme", "repo": "widgets", "number": 7,
  "kind": "checks_completed", "at": "...", "title": "Fix the thing" | null,
  "event": { "type": "checks_completed", "conclusion": "failure", ... } }
```
`kind` is the stored snake_case event type (same as `event.type`); `title` is the PR's title while it is still mirrored, else the `title` stored in the event (tracking events carry one), else null; `event` is the stored payload.

Besides the normalized forge events, orochi logs why it tracks a PR: `pr_tracked` (first seen; `author`, `role`; not logged for the bulk first sync of a new forge), `pr_watched` (`reason`: `manual` | `team_reviewed`, with `team`; `until`), `pr_unwatched`, and `pr_dropped` (`reason`: `no_search_match` | `gone`). Each also carries the PR `title`, and is logged at `info` (target `tracking`). Forgetting a PR deletes its earlier events; the `pr_dropped` row is written after, so the feed still says what happened. Events are not pushed over the socket: clients refetch when a `forge_status` event shows a poll finished.

### `POST /api/forge/poll`
Request (optional): `{ "forge": "github" }` to poll one forge; default all. Runs the poll(s) now and **returns when they finish** (a poll already in progress is awaited, not duplicated). A manual poll is a full resync: besides the PRs whose `updated_at` moved, it refetches every open PR that matters (mine, reviewed by me, review requested, in the inbox, linked to a live task), since GitHub leaves some changes undated (the merge queue, finished checks, a dismissed review).
`200 -> ForgeStatus[]` (post-poll status of the polled forges). A failed poll is not an HTTP error: look at `last_poll_ok`/`last_error`. `404` if `forge` is not an enabled forge id.

## WebSocket events (additions to `docs/api.md`)

| type | payload |
|---|---|
| `pr_updated` | `{ "pr": PrView }` — PR created/changed by a poll, seen, snoozed, retagged. Clients upsert by `(forge, owner, repo, number)`. |
| `forge_status` | `{ "status": ForgeStatus }` — poll started/finished, errors, rate limit changes |
| `forge_removed` | `{ "forge": "<id>" }` — a config reload removed or disabled the forge: drop its status and its PRs (`pr.forge`). |
| `inbox_changed` | `{}` (existing) — also emitted whenever PR inbox membership may have changed |
| `notification` | `{ "kind", "title", "body", "route", "priority" }` — every push the notification hub delivers (see "Notifications"), for any backend |

Events are not replayed: refetch `/api/prs`, `/api/inbox`, `/api/forge/status` on (re)connect.

## Config (`~/.config/orochi/config.toml`)

```toml
[[forge]]                      # repeat for several forges; absent = no forge integration
id = "github"                  # used in URLs and as the forge key
kind = "github"                # only "github" in M3
host = "github.com"            # or a GHE host, e.g. "ghe.example.com"
# api_url = "https://ghe.example.com/api/v3"        # REST override (default derived from host)
# graphql_url = "https://ghe.example.com/api/graphql"
# token = "ghp_..."            # optional; else GH_TOKEN/GITHUB_TOKEN (GH_ENTERPRISE_TOKEN for GHE), else `gh auth token --hostname <host>`
poll_interval_secs = 900       # default 900 (15 minutes); 0 = manual only
enabled = true                 # default true; set false to keep the entry but not poll
exclude_owners = ["some-org"]    # case-insensitive owner/org logins; default [] (none) when omitted.
                               # Setting it replaces the default; [] is allowed (no exclusion).
```

`exclude_owners` is enforced below everything else (`orochi-forge`): every search gets `-org:<o> -user:<o>` qualifiers and results/notifications for those owners are dropped; `pr_detail`, `post_review`, `post_reply` and `open_pr` fail with `ForgeError::Excluded` before any HTTP request. Because a renamed or transferred repo still answers under its old name, a forge with excluded owners follows no HTTP redirect (such a PR counts as gone from that name) and reads a PR over REST before asking GraphQL about it. The daemon also skips such owners in the PR mirror, rules and webhooks (deliveries are ignored before any re-poll), `POST /api/repos` rejects (400) a remote whose host is a configured forge and whose owner is excluded, and at startup it deletes already-stored PRs, forge events and cached (ETag) responses for those owners.

```toml
[notifications]
backend = "ntfy"               # "ntfy" | "macos" | "none" (default "none")
ntfy_url = "https://ntfy.sh"   # server base URL (self-hosted OK)
topic = "orochi-my-secret-topic"
# token = "tk_..."             # sent as `Authorization: Bearer`
quiet_hours = "22:00-07:00"    # local time, may wrap midnight; pushes in this window are held and delivered as one digest push when it ends (the inbox has them too). Empty/absent = never quiet
web_base_url = "http://my-box.tailnet.ts.net:7878"   # used for deep links
long_run_secs = 60             # a short needs-input turn in a back-and-forth does not push (see api.md "Agent status"); 0 = always push
coalesce_secs = 10             # bursts within this window become one push

[notifications.kinds]          # per-kind toggles, all default true
permission = true
turn_finished = true
changes_requested = true
ci_failed = true
review_requested = true
```

The token is never returned by any endpoint.

## Notifications

Pushes fire on transitions into "my move": a permission is requested; an agent turn ends needing input (`orochi-status: needs_input`) or in an error; changes are requested on a PR I authored; checks fail on a PR I authored; a review is requested of me; a PR newly enters the inbox (`new_inbox_pr`, below). Nothing is pushed for the first sync of a forge (existing review requests are not announced after a fresh start) or for my own activity.

- `new_inbox_pr` (`[notifications.kinds] new_inbox_pr`, default on): a forge poll or PR refresh that brings a PR into the PR part of the inbox (`my_prs`, `review_requests`, `team_review_requests`) pushes it once, on entry, compared with the inbox before that pass; later refreshes while it stays there do not. Not for PRs the inbox leaves out (drafts, snoozed PRs), muted authors, team requests unless `team_review_requested` is on, a PR another candidate of the same pass already announced (e.g. `review_requested`), the first sync of a forge, or the first poll after each daemon start (the catch-up of what changed while it was down). Title `Review requested: owner/repo#n` (or `Team review requested`, `Your PR needs you`), body `<title> by @<author>`, link to the PR.
- After a quiet spell a candidate goes out after a 0.4 s gather (events of the same moment join it); one arriving within `coalesce_secs` of the last push is collected until that window ends. The batch (de-duplicated) is filtered by the per-kind toggles and quiet hours, then sent as ONE push: the single item itself, or a summary ("3 items need you", body = one line per item) for several.
- Quiet hours: candidates that pass the per-kind toggles but fall inside the window are held, not dropped. Held items are persisted in `<data_dir>/held-notifications.json` (so a restart does not lose them; at most 200, oldest dropped) and, once the window has ended (checked every 30 s, and at daemon start), sent as ONE digest push: a single held item as itself, several as "N items held during quiet hours" (one line each, highest priority, link to the inbox). A failed send is retried on the next check.
- ntfy request: `POST {ntfy_url}/{topic}`, body = message text, headers `Title`, `Click`, `Priority` (1-5), `Tags` (comma separated), and `Authorization: Bearer <token>` when configured. Non-ASCII header values are RFC 2047 base64-encoded (`=?UTF-8?B?...?=`), which ntfy decodes.
- Deep links (`Click`): `{web_base_url}/#/task/<task_id>`, `{web_base_url}/#/pr/<forge>/<owner>/<repo>/<number>`, and `{web_base_url}/#/inbox` for summaries. A PR notification (review requested, changes requested, CI failed, team review, new inbox PR, `notify` rule) about a PR that a task not archived works on links to that task instead, and its title names the task in place of `owner/repo#n` (the body starts with `owner/repo#n: `). **The web client must route these hash URLs.** Without `web_base_url` no `Click` header is sent.
- Kinds -> priority/tags: permission 4 `raised_hand`; turn_finished 3 `white_check_mark`; changes_requested 4 `warning`; ci_failed 4 `x`; review_requested 3 `eyes`; team_review_requested 2 `busts_in_silhouette` (off by default); new_inbox_pr 3 `inbox_tray`. A summary uses the highest priority of its members.
- Backend `macos` (a daemon running on the Mac itself): uses `terminal-notifier` when it is on PATH (`-title orochi -subtitle <title> -message <body> -group <kind+route>`, plus `-open <web_base_url>/<route>` when `web_base_url` is set), else `osascript` with the title and body passed as script arguments (`on run argv` ... `display notification (item 2 of argv) with title "orochi" subtitle (item 1 of argv)`), so nothing needs escaping. On other platforms, or with neither binary, it warns once and behaves like `none`.
- `notification` event: whatever the backend (including `none`), each delivered push (after coalescing, per-kind toggles and quiet hours, including the quiet-hours digest) is also published on the event bus and so sent over `WS /api/events`. `kind` is the notify kind (`permission`, `turn_finished`, `changes_requested`, `ci_failed`, `review_requested`, `team_review_requested`, `rule`, `new_inbox_pr`) or `"summary"` for a multi-item push; `title`/`body` are the push text; `priority` is 1-5; `route` is the in-app hash route (`#/task/<id>`, `#/pr/<forge>/<owner>/<repo>/<n>`, or `#/inbox` for a summary), independent of `web_base_url`. A failing backend does not stop the event. The web client turns it into a browser Notification, except one about what it is showing while its window has focus (per-device toggle, command `notify.desktop`; needs https or localhost), and `orochi tui` can write an OSC 9 terminal notification (`notify.desktop`).
- Permission pushes contain the task title and tool name only (never tool input). Delivery failures are logged and never block the daemon.

## Implementation notes (no wire deviations)

- Poll state: the PR mirror's last fetched `detail` is the poller's diff baseline (restarts do not replay history). `forge_state` keeps the notifications cursor; HTTP ETag caches are in-memory only.
- Merged/closed PRs stay in the mirror (`state` set) but leave the inbox, until `pr_retention_days` (default 30, `0` = forever) after their last activity; PRs a task uses are kept while the task exists. A merged PR is never refetched (polls, webhooks and `.../refresh` skip it); a closed one is refetched only if a search lists it again (reopened).

## Dropping a review request

`PrView` carries `my_requested_teams` (slugs of the requested teams that are mine; all requested teams while membership is unknown; omitted when empty). `review_requested` says whether I am requested personally.

`POST /api/prs/:forge/:owner/:repo/:number/review-request/remove` with exactly one of `{"me": true}` or `{"team": "<slug>"}`:

- Both or neither: `400`. `me` while no review is requested of me personally: `409`. `team` that is not currently requested, or not one of my teams (any requested team is allowed while membership is unknown): `409`. Unknown PR/forge or an excluded owner: `404`.
- Calls the forge (GitHub `DELETE /repos/{owner}/{repo}/pulls/{number}/requested_reviewers` with `{"reviewers": [...], "team_reviewers": [...]}`; a 422 from GitHub is an error, `502`), appends a `review_request_removed` forge event (`{"type": "review_request_removed", "user": "<login>"}` or `{"team": "<slug>"}`), re-polls that PR through the webhook-refresh path, publishes `pr_updated` + `inbox_changed`, and returns the updated `PrView`. The PR then leaves `review_requests` / `team_review_requests` (removing a team removes it from the inbox of every teammate on GitHub as well).
- Web/TUI command ids and keys: `pr.decline_review` (`g d`) and `pr.remove_team_request` (`g x`; asks which team when several of mine are requested); both confirm first.
