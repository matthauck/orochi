# orochi API: PR inbox, fleshed out

Addendum to `docs/api-m3.md` (same conventions). Everything here is **backward compatible**: existing fields keep their meaning, new fields are additive, new endpoints are new. Code: `crates/orochi-core/src/pr.rs` (wire types), `crates/orochi-daemon/src/pr_signals.rs`, `src/api/prs.rs`, `crates/orochi-forge` (`pr_files`, checks list), `crates/orochi-git` (`file_diff_from_patch`).

All of this is read-only toward the forge. Nothing here writes to GitHub; replies, reviews and PRs are made by the agent itself. Excluded owners (`exclude_owners`) never reach any of it: `pr_files` fails with `ForgeError::Excluded` before a request, the endpoints return `404` for them, and their PRs are not mirrored.

## `PrView.signals` (new field on every PR in lists, detail, `pr_updated`)

Derived by the daemon from the stored forge detail, so list rows can say why a PR is where it is without fetching the detail.

```jsonc
"signals": {
  "labels": ["bug"],
  "mergeable": true,                    // null while the forge computes it
  "mergeable_state": "clean",           // clean | dirty | blocked | behind | unstable | draft | ...
  "checks_total": 4, "checks_passed": 2, "checks_failed": 1, "checks_pending": 1,
  "failed_checks": ["ci/test"],         // at most 5
  "approvals": ["dave"],                // reviewers whose latest decisive review is an approval
  "changes_requested_by": ["bob"],      // ... a change request (dismissed reviews don't count)
  "open_threads": 2,                    // unresolved review threads
  "comment_count": 7,                   // conversation + thread comments + reviews with a body
  "new_comments": 3,                    // by others since last_seen (all of them when never seen); my own never count
  "additions": 120, "deletions": 7, "changed_files": 4,
  "reasons": ["changes_requested", "ci_failed", "new_comments"]
}
```

`reasons` is the "why is this here" list, in priority order. Values: `changes_requested`, `ci_failed`, `review_requested`, `new_comments`, `conflicts`, `ready_to_merge` (approved, CI green or absent, not draft, `mergeable: true` (not still being computed), no conflicts, not blocked/behind), `merge_queued` (in the GitHub merge queue, GraphQL `isInMergeQueue`; replaces `ready_to_merge`/`approved`), `approved` (approved but not ready), `ci_pending`. `signals.merge_queued` carries the flag. PRs without a readable stored detail still get the reasons derivable from the summary fields. Merged and closed PRs have an empty `reasons`.

## `PrDetail` additions (`detail` of `GET /api/prs/:forge/:owner/:repo/:number`)

- `labels: string[]`, `additions`, `deletions`, `changed_files` (numbers from the forge's pull object).
- `checks.items: CheckItem[]`, every check run / commit status, failures first, then pending, passed, skipped:
  ```json
  { "name": "ci/test", "status": "failed", "detail": "failure", "url": "https://ci.example/run/2" }
  ```
  `status`: `failed | pending | passed | skipped` (skipped covers skipped/neutral/cancelled/stale; none of them fails `conclusion`). Only the newest run per check name (and app) is listed: re-runs replace older runs. `detail` is the raw forge conclusion/state (`failure`, `timed_out`, `in_progress`, ...). `url` is the details link when the forge gives one, else null. `failed_names` is unchanged. Details stored before this change lack `items` (treated as empty until the PR is next polled).

## New endpoints

### `GET /api/prs/:forge/:owner/:repo/:number/diff`
The PR's changed files as structured diffs, fetched from the forge on demand (GitHub `pulls/:n/files`, paginated) and cached per PR until its head sha changes (`POST .../refresh` clears the cache). The file objects have exactly the shape of the task diff in `docs/api.md` (`path`, `old_path`, `status`, `language`, `binary`, `additions`, `deletions`, `hunks[]`), so the web diff viewer renders them unchanged.

```jsonc
{
  "forge": "github", "owner": "acme", "repo": "widgets", "number": 42,
  "head_sha": "abc123", "base_ref": "main", "head_ref": "alice/retry",
  "stats": { "files": 12, "additions": 340, "deletions": 21 },   // over all files, even when truncated
  "truncated": false,                // true when the PR has more than 300 files; only the first 300 are returned
  "files": [ ... ]
}
```
Files whose patch the forge withheld (binary, or too large) have `binary: true`, no hunks, and the forge's `additions`/`deletions`. `404` unknown PR/forge or excluded owner, `502 upstream` when the forge fails.

### `POST /api/prs/:forge/:owner/:repo/:number/refresh`
Re-fetch this one PR from the forge now (the same path a webhook delivery takes: conditional requests, normalized events, inbox recompute, `pr_updated`). Returns when done. `200 -> PrDetailView`; `404` unknown PR. Not an error if the forge call fails: the stored data is returned and the forge status shows the problem.

### `DELETE /api/prs/:forge/:owner/:repo/:number/seen`
Mark unread: clears `last_seen`. `200 -> PrView` (`unseen: true`, `signals.new_comments` counts everything again). Emits `pr_updated` and `inbox_changed`. A PR you authored returns to `my_prs` only if it has `attention_since` set.

## Web client behaviour (informational)

- The detail view opens with `POST .../seen` as before, but remembers the previous `last_seen` so comments newer than it are highlighted "new".
- Command ids added (palette + bindable): `view.prs`, `view.sort`, `pr.address`, `pr.seen`, `pr.unseen`, `pr.toggleSeen`, `pr.refresh`, `pr.tab.overview`, `pr.tab.files`, `pr.file.next`, `pr.file.prev`, `snooze.hour|tonight|tomorrow|week|activity|clear`. Keys (web): `g p` PRs view, `u` toggle seen, `space v` review task, `space a` address feedback, `g o` open on forge, `1`/`2` PR tabs, `[f`/`]f` PR files, `/` filter. Cycle order and refresh-PR are palette-only.
- List filter language (PR rows): free text plus `is:` (failing, passing, pending, approved, changes, draft, unseen, seen, new, ready, conflicts, review, mine, snoozed, muted), `author:`, `repo:`, `label:`, `role:`, `host:` (forge host substring); a leading `-` negates a term.
- Drafts: the inbox includes draft PRs flagged `InboxItem.draft` (see `docs/api-m3.md`) and hides them unless the filter has `is:draft` (which then keeps only drafts); `-is:draft` or no term keeps them out, and the inbox count leaves them out. Every other view (PRs view, PR table, palette) lists drafts like any PR; `-is:draft` / `is:draft` filter them there. The View menu's Drafts picker offers Hide / Only in the inbox and Show / Hide / Only elsewhere.
- Row titles: the main line is the PR (or task) title alone; `repo#number` is shown once, on the meta line. Titles that still start with the reference (`owner/repo#42: ...`, or task titles `Review owner/repo#42: ...` / `PR owner/repo#42: ...`) have it stripped for display.
- Tasks list: two collapsible sections, "Mine" (no linked PR, or a PR I authored: `my_role == author` or the author is my login on that forge, `ForgeStatus.me`) and "Others' PRs" (reviews of / work on someone else's PR; a review task without a mirrored PR counts here). Group by repo replaces them. Filter terms: `is:archived` (alias `is:archive`: archived tasks only, fetched with `archived=all` on demand), `-is:archived`, `is:mine`, `is:others`, `host:`.
