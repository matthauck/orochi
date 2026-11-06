# orch API: M4 rules and drafts

Addendum to `docs/api.md` (same conventions: JSON, snake_case, RFC 3339 UTC timestamps, bearer auth, error shape `{"error":{"code","message"}}`, lists returned bare). Code: wire types `crates/orch-core/src/draft.rs`; daemon `crates/orch-daemon/src/{drafts,rules,rule_engine}.rs` and `src/api/drafts.rs`; store migration `0004_drafts_rules.sql`.

New error code: `upstream` (502) = the forge or the git remote rejected an approved action; the draft goes back to `pending` with `error` set.

## The gate

Everything aimed outward is a **draft** until the user approves it:

| Outward action | Draft kind | Executed by approval as |
|---|---|---|
| post a PR review (summary + inline comments) | `review` | `Forge::post_review` |
| comment / reply on a PR thread | `reply` | `Forge::post_reply` |
| push the task branch | `push` | `git push origin <exact sha>:refs/heads/<branch>` from the slot (no force, never the default branch) |
| open a PR | `open_pr` | `Forge::open_pr` |

Enforcement:

1. Agents (and therefore rules) have no outward capability. Their only outward-looking tools are the `orch` MCP tools below, which `POST /internal/drafts`.
2. `AppState::approve_draft` is the only code that calls the forge's write methods or `git push`. It is reachable only from `POST /api/drafts/:id/approve`. The rule engine has no path to it (tested: rules with every action type never cause a forge write or an approval).
3. Sessions get a separate **agent token** (`<data_dir>/agent-token`, env `ORCH_TOKEN_FILE`, MCP `--token-file`) that is accepted on `/internal/*` only. An agent that tries `/api/drafts/:id/approve` with it gets `401`. (This is defence in depth against injected instructions, not a sandbox: the agent runs as your user and could read the main token file. See design "Blast radius".)
4. Approval is exactly-once: a single conditional `UPDATE ... WHERE status='pending'` moves the draft to `approving` before anything is sent. Concurrent approvals get `409`. A crash mid-approval resets it to `pending` on restart with a warning in `error` (check the forge before retrying).
5. Push approval re-checks that the branch still points at the commit shown (`head_sha`); if it moved, `409` and nothing is pushed.
6. Audit log (`audit_log`) entries: `draft_created`, `draft_edited`, `draft_approved` (written before executing, with the payload), `draft_outward` (`ok` true/false, result or error), `draft_discarded`, `rule_firing`, `rules_reloaded`, `rule_toggled`.
7. Tasks start in `auto` mode by default (any kind; `permission_modes` can make reviews `plan` again). Either way the agent cannot post or push: outward actions are drafts. The four draft tools are pre-allowed (`--allowedTools`, and auto-allowed by the daemon's permission endpoint with an audit entry) so they never prompt. `mcp__orch__approve` is never pre-allowed.

## Shapes

```jsonc
// Draft
{
  "id": "01J...",
  "kind": "review",                  // review | reply | push | open_pr | reset_slot
  "payload": { ... },                // by kind, below
  "status": "pending",               // pending | approving | approved | discarded
  "rev": 1,                          // +1 on every edit/refresh
  "task_id": "01J...|null",
  "pr": { "forge": "github", "owner": "acme", "repo": "widgets", "number": 42 } | null,   // null for open_pr
  "title": "Review of acme/widgets#42",
  "source": "agent",                 // agent | rule | user
  "rule": "pre-review watched authors|null",   // set when the task was started by a rule
  "created_at": "...", "updated_at": "...", "decided_at": null,
  "error": null,                     // last failed approval attempt (draft stays pending)
  "result": null                     // after approval, see below
}

// payload, kind = review
{ "event": "comment",                // comment | approve | request_changes
  "body": "summary markdown",
  "comments": [ { "path": "src/a.rs", "line": 14, "side": "right", "body": "nit" } ],   // side: left | right (default right)
  "commit_id": "abc123|null" }       // head sha reviewed (defaults to the mirrored head)

// payload, kind = reply
{ "body": "thanks, fixed", "in_reply_to": 123 }    // review-comment id; null = conversation comment

// payload, kind = push   (not editable; re-propose to refresh)
{ "branch": "tester/fix-it", "remote": "origin", "base": "origin/main",   // base = origin/<branch> if it exists there, else origin/<default>
  "head_sha": "def456", "ahead": 2,
  "commits": [ { "sha": "def456", "subject": "add feature" } ],           // newest first, <= 50
  "files": [ { "path": "feature.rs", "additions": 10, "deletions": 0 } ],
  "additions": 10, "deletions": 0 }

// payload, kind = open_pr
{ "owner": "acme", "repo": "widgets", "title": "...", "body": "...", "head": "tester/fix-it", "base": "main", "draft": true }

// payload, kind = reset_slot (created by the daemon, never by agents; pr = null, task_id = the queued task)
{ "repo_id": "01J...", "slot_id": "01J...", "slot_name": "01", "branch": "tester/old|null", "head": "abc123|null",
  "uncommitted": [ " M src/a.rs", "?? scratch.txt" ], "unpushed": [ "abc123 wip" ],
  "summary": "1 unpushed commit(s), 2 uncommitted file(s)" }

// result after approval
//   reset_slot: { "reset": { "slot": "01", "task_id": "01J..." } }
//   review: { "posted": "review", "pr": "acme/widgets#42", "comments": 1 }
//   reply:  { "posted": "reply",  "pr": "acme/widgets#42" }
//   push:   { "pushed": { "remote": "origin", "branch": "tester/fix-it", "sha": "def456" } }
//   open_pr:{ "pr": { "owner": "acme", "repo": "widgets", "number": 77 }, "url": "https://github.com/acme/widgets/pull/77" }

// RuleView
{ "name": "pre-review watched authors",
  "enabled": true, "file_enabled": true, "overridden": false,   // enabled = UI override if any, else file value
  "on": "ReviewRequested",
  "when": { "author_tag": "watch", "repo": "*" },               // as written in the file
  "do": { "start_task": { "kind": "review", "prompt": "prompts/pre-review.md", "draft_only": true } },
  "max_per_hour": 5,
  "debounce_secs": 0,               // quiet seconds before acting (0 = at once)
  "builtin": false,                 // true for the [pr_commands] rules
  "error": null,                    // validation error: the rule never fires
  "warnings": [],                   // e.g. unknown template variable
  "fired_last_hour": 1, "last_fired_at": "...|null" }

// RuleFiring
{ "id": 12, "rule": "pre-review watched authors", "event": "ReviewRequested",
  "pr": { "forge": "github", "owner": "acme", "repo": "widgets", "number": 42 } | null,
  "head_sha": "abc123|null",
  "outcome": "fired",   // fired | skipped_rate_limit | skipped_dedupe | skipped_capacity | skipped_no_repo | skipped_existing_task | skipped_no_task | failed
  "action": "start_task",           // start_task | wake_task | notify | tag
  "task_id": "01J...|null", "detail": "started review task", "at": "..." }

// InboxItem gains (additive): "draft_id": "01J...|null". Draft items have kind "draft", group "drafts_to_approve", id "draft:<id>", reason = draft kind, pr set when known.
```

## Drafts

### `GET /api/drafts?status=&kind=&task_id=`
`status`: `pending` (default) | `approving` | `approved` | `discarded` | `all`. Newest first. `200 -> Draft[]`. `400` bad enum.

### `GET /api/drafts/:id`
`200 -> Draft`. `404`.

### `PATCH /api/drafts/:id`
Edit a pending draft. Fields (all optional, unknown fields rejected with `400`):
`{ "rev": 2, "title", "body", "event", "comments": [...] (replaces the list), "commit_id", "base", "draft" }`
- `review`: `title`, `body`, `event`, `comments`, `commit_id`. `reply`: `title`, `body`. `open_pr`: `title` (the PR title), `body`, `base`, `draft`. `push` and `reset_slot`: nothing (`400`).
- A field that does not apply to the kind is `400`. A review needs a body or at least one comment.
- `rev`: if given and not the current revision -> `409` (someone edited meanwhile).
`200 -> Draft` (`rev` incremented). `409` if not pending. Emits `draft_updated`.

### `POST /api/drafts/:id/approve`
Request (optional): `{ "rev": 2 }` — approve only if the draft is still at that revision (the web client sends the revision the user confirmed). Executes the outward action, **exactly once**.
`200 -> Draft` (`status: approved`, `result` set). `409` not pending / stale `rev` / (push) the branch moved or the task is done. `502 upstream` forge or git rejected it; the draft is `pending` again with `error`. Emits `draft_updated`, `inbox_changed`.

### `POST /api/drafts/:id/discard`
`200 -> Draft` (`status: discarded`). `409` if not pending. Nothing is sent.

### `POST /api/tasks/:id/drafts/push`  (`:push`)
Create (or refresh the pending) push draft for the task's branch from its worktree. Empty body. `source: "user"`.
`201 -> Draft`. `409` no worktree/branch yet, nothing ahead of origin, or the branch is the default branch.

CLI: `orch task push <task>` and `orch task pr <task> [--title --body --base --ready]` call these two endpoints and print the draft id. They only create drafts; there is no CLI approve (approve in the web Drafts view, `space d`, or the TUI drafts view).

### `POST /api/tasks/:id/drafts/open_pr`  (`:pr open`)
Request (optional): `{ "title", "body", "base", "draft": true }`. Defaults: task title, empty body, repo default branch, draft PR. Creates (or refreshes the pending) `open_pr` draft; the repo needs an `owner/name`. `201 -> Draft`.

### Dirty-slot resets (`reset_slot` drafts)
A slot is `dirty` when releasing it failed (teardown hook error, git error). Dirty slots are never leased on their own. When a task is queued, no slot is free and a dirty, unleased slot exists, the daemon creates one pending `reset_slot` draft per repo (title `Reset slot 01 (dirty: 2 unpushed commit(s), 1 uncommitted file(s)) for task <title>`, `source: "user"`, `task_id` = the oldest queued task; the oldest-reset dirty slot is chosen). It appears in the inbox group `drafts_to_approve` like any draft. Nothing is reset until it is approved.

Approve: forced release of the slot (everything in it is discarded, including untracked files), then the slot is leased to the draft's task if that task is still queued (else the oldest queued task of the repo) and the session starts. `409` if the slot got leased meanwhile or no task is queued; `502`/`500` if the reset itself fails (the draft is `pending` again with `error`). Discard leaves the slot dirty and the task queued; the queue is re-evaluated immediately, so another dirty slot (if any) is proposed at once. The discarded slot is not proposed again while its state (head, uncommitted files, unpushed commits) is unchanged, so repeated discards never loop; it is asked about again once the slot changed (at the next dispatch), or when a new task is queued for the repo. The memory of declined slots is in-process, so a daemon restart may ask once more. The draft cannot be edited and agents cannot create it (`POST /internal/drafts` with `kind: "reset_slot"` is `400`).

### `POST /internal/drafts`  (agents; agent token or user token)
Used by the `orch` MCP tools. `{ "session_id", "kind": "review|reply|push|open_pr", "pr"?: "owner/repo#N" | {owner,repo,number}, "event"?, "body"?, "comments"?: [...], "in_reply_to"?, "title"?, "base"?, "draft"? }`.
If the task is linked to a PR, `pr` defaults to it and any other PR is `400`; otherwise `pr` must name a mirrored PR. `push` takes the task's own branch (the agent cannot choose one). Source is `rule` (with `rule`) when a rule started the task, else `agent`.
`201 -> { "draft_id", "status": "pending", "message": "Draft created and waiting for the user's approval. Nothing has been sent or pushed." }`.

### MCP tools (server `orch`, started by `orch mcp-approve`)
`approve` (permission prompt tool) plus: `draft_review {pr?, event, body, comments[]}`, `draft_reply {pr?, body, in_reply_to?}`, `propose_push {}`, `propose_pr {title, body?, base?, draft?}`, and `comment_reply {comment_id, body, resolve?}` (answers a diff line comment, `docs/api-m2.md`; not a draft, creates no outward effect). Claude sees them as `mcp__orch__<name>`.

## Rules

### `GET /api/rules`
`200 -> RuleView[]` in file order (invalid rules included, with `error`).

### `GET /api/rules/status`
`200 -> { "path", "loaded_at", "rule_count", "error": null|"..." }`. `error` is set when the last reload failed to parse the file (the previous rules stay active).

### `POST /api/rules/reload`
Re-read `rules.toml` and the prompt files. `200 -> { ...status, "rules": RuleView[] }`. A missing file means no rules. The daemon also reloads by itself within ~3 s of a change to `rules.toml` or `prompts/*` (`[rules] watch_file`).

### `PATCH /api/rules/:name`  (URL-encode the name)
`{ "enabled": true }` -> `200 -> RuleView`. Stored as an override in SQLite; `rules.toml` is never rewritten. `404` unknown rule.

### `GET /api/rules/firings?rule=&limit=50`
Newest first (max 500). `200 -> RuleFiring[]`.

## WebSocket events

| type | payload |
|---|---|
| `draft_created` | `{ "draft": Draft }` |
| `draft_updated` | `{ "draft": Draft }` (edit, approval, discard, failed approval) |
| `rule_fired` | `{ "firing": RuleFiring }` (fired, skipped by a limit, or failed) |

`inbox_changed` accompanies draft changes. Refetch `/api/drafts` and `/api/rules` on reconnect.

## rules.toml

Location: `[rules] path` in `config.toml`, else `<config dir>/rules.toml` (config dir = directory of the config file, `~/.config/orch` by default). Prompt templates live next to it (`prompts/`). Nothing is created for you; see `docs/examples/`.

```toml
[[rule]]
name = "pre-review watched authors"      # unique
enabled = true                           # default true
on = "ReviewRequested"                   # ReviewRequested | ReviewSubmitted | CommentAdded | ChecksCompleted | PushedToPr | PrMerged | PrClosed (case/underscores ignored)
max_per_hour = 5                         # default [rules] max_per_hour (5)
when = { author_tag = "watch", repo = "*" }
do = { start_task = { kind = "review", prompt = "prompts/pre-review.md", draft_only = true } }
```

`when` (all present matchers must match; each takes a string or a list = any-of; unknown keys are errors):

| key | matches |
|---|---|
| `author_tag` | a person tag on the PR author: `watch` `mute` `priority` |
| `repo` | glob on `owner/repo` (`*`, `?`, case-insensitive) |
| `role` | my role on the PR: `author` `reviewer` `mentioned` `watching` |
| `state` | `ReviewSubmitted`: review state `approved` `changes_requested` `commented` `dismissed`; other events: PR state `open` `closed` `merged` |
| `conclusion` | `ChecksCompleted`: `success` `failure`; other events: the PR's current checks conclusion (`pending`, `none` too) |
| `author` | login of the PR author |
| `actor` | login that caused the event (review/comment author) |

`do` (exactly one):
- `start_task = { kind = "review"|"triage"|"work" (default review), prompt, draft_only = true }`: open a task for the PR like `POST /api/prs/.../task` (requires a registered repo and no open task of that kind for the PR) and send the rendered prompt. `draft_only = false` is rejected: the gate is not optional.
- `wake_task = { prompt, kind?, start_if_missing? }`: send the rendered prompt to the PR's newest open task (`kind = "review"`: review/triage tasks only; `"work"`: any other kind); if there is none, start a task of that kind (default `work`), unless `start_if_missing = false` (then `skipped_no_task`). Waking a review task on `PushedToPr` first moves its worktree to the new head when the agent is idle and the worktree is clean (the firing's `detail` says so; a note is added to the transcript).
- `notify = { title?, body? }`: push notification (templated), toggle `[notifications.kinds] rule`.
- `tag = { tag = "watch"|"mute"|"priority" }`: add the tag to the PR author.

Rule-level `debounce_secs = N` (default 0, max 3600): matching events are held per rule + PR until N seconds pass without another, then the rule fires once with the latest event (limits and dedupe apply at that point). Pending debounced events are in memory only and are lost on a daemon restart.

A prompt whose rendered text starts with `/` is a slash command: it is sent as written, without the safety preamble, and may not use the untrusted variables below (`pr.title`, `pr.body`, `pr.head_ref`, `review.*`, `feedback.*`); that is a validation error.

**Built-in rules** come from `[pr_commands]` in `config.toml` (docs/configuration.md): `respond to reviews on my PRs` (`on = "ReviewSubmitted"`, `when = { role = "author", state = ["changes_requested", "commented"] }`, `do = { wake_task = { prompt = <respond>, kind = "work" } }`) and `re-review after new pushes` (`on = "PushedToPr"`, `when = { role = "reviewer", state = "open" }`, `do = { wake_task = { prompt = <re_review>, kind = "review", start_if_missing = false } }`), both with `debounce_secs = [pr_commands] debounce_secs` and `max_per_hour = max([rules] max_per_hour, 20)`. They follow the file's rules in `GET /api/rules`; a file rule with the same name replaces one; an empty command omits it.

`prompt`: inline text, or a file path (single line ending in `.md`/`.txt`/`.tmpl`) relative to the config dir or its `prompts/` (no absolute paths or `..`). Every rule-started prompt is preceded by a fixed safety preamble (forge text is untrusted; use the draft tools; never post/push).

Template variables (`{{name}}`; unknown names render empty and produce a warning on load; substituted text is not re-expanded): `forge` `me` `repo` `repo.owner` `repo.name` `pr.number` `pr.title` `pr.url` `pr.author` `pr.body` `pr.state` `pr.draft` `pr.head_sha` `pr.head_ref` `pr.base_ref` `pr.requested_reviewers` `event.name` `event.state` `event.author` `event.conclusion` `event.head_sha` `event.review_id` `event.comment_id` `checks.conclusion` `checks.failed` (names, comma separated) `checks.failed_count` `checks.total` `review.body` `review.comments` (inline comments of the triggering review, one per line) `feedback.open_threads` (unresolved threads, one per line). `pr.title`, `pr.body`, `review.*`, `feedback.*`, `pr.head_ref` are untrusted text.

Limits, checked in this order for each matching rule and event:
1. **Rate limit**: at most `max_per_hour` fired runs of the rule in the last hour -> `skipped_rate_limit`.
2. **Capacity** (`start_task`/`wake_task`): if `max_sessions` sessions are already mid-turn -> `skipped_capacity` (the event is not retried).
3. **Dedupe**: key = rule + PR + event + head sha (+ review id / comment id for `ReviewSubmitted` / `CommentAdded`); the same key fires once -> `skipped_dedupe`. A failed action releases its key.
Other outcomes: `skipped_no_repo` (PR's repo not registered), `skipped_existing_task`, `failed`.

Rules do not fire for the first sync of a forge (pre-existing state is not an event), and not for your own activity. Events are only produced by polls, so `POST /api/forge/poll` can trigger them.

## Config additions

`forge_event_retention_days = 30` (top level; `0` keeps forever) prunes `forge_events`. See also "Retention" and "Webhook ingest" below.

```toml
[rules]
path = "~/.config/orch/rules.toml"   # default <config dir>/rules.toml (no tilde expansion: use an absolute path)
max_per_hour = 5
watch_file = true

[notifications.kinds]
draft = true     # "draft ready" pushes
rule = true      # `notify` rule actions
```

## Webhook ingest (optional, off by default)

```toml
[webhook]
enabled = false
bind = "127.0.0.1:7879"        # a separate listener; expose it (reverse proxy / tunnel) only if you want webhooks
secret = "..."                 # or env ORCH_WEBHOOK_SECRET; enabled without a secret = listener not started
# forge = "github"             # which [[forge]] deliveries belong to; default: match the payload's host, else the only forge
```

The listener serves exactly one route, `POST /webhook/github` (no token auth, no `/api`, no WebSocket; anything else is `404`/`405`). Configure the GitHub webhook with content type `application/json`, the same secret, and the events `pull_request`, `pull_request_review`, `pull_request_review_comment`, `issue_comment`, `check_suite`, `check_run`.

- Every delivery must carry `X-Hub-Signature-256: sha256=<hex HMAC-SHA256 of the raw body>`; the compare is constant-time. Missing or wrong -> `401` and nothing happens.
- `ping` -> `200`. Other events, comments on plain issues, and check events that list no PR (fork PRs) -> `202 ignored`.
- A handled event -> `202 queued`: the daemon immediately re-fetches that PR through the poller (`Poller::poll_pr`), so webhooks and polling share one normalization path, events, rules and notifications. A PR the poller has never seen falls back to one full poll cycle. Bursts for the same PR are coalesced.
- Polling keeps running; webhooks only make it faster.

## Retention

- Snapshot refs (`refs/orch/<task>/<n>`) are pruned `snapshot_retention_days` (default 7; `0` = at once) after a task is done, by a sweep that runs at startup and hourly.
- `forge_events` older than `forge_event_retention_days` (default 30; `0` = keep) are deleted by the same sweep.
- Transcript entries, turns, drafts and the audit log are never pruned.
- The forge ETag cache is persisted (table `forge_etags`, at most 200 entries) so a restart revalidates with `If-None-Match` instead of re-downloading.
