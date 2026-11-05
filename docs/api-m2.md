# orch API: M2 line-comment steering

Addendum to `docs/api.md` (same conventions: JSON, snake_case, ULIDs, RFC 3339 UTC, bearer auth, error shape). Implemented by the daemon (`crates/orch-daemon/src/comments.rs`, composer/re-anchoring in `crates/orch-core/src/comment.rs`).

Model: a **comment** is anchored to `(snapshot, path, line range, side)` plus the quoted lines. Comments collect per task as `pending` (an unsubmitted review). **Send** composes them into ONE user message and delivers it exactly like `POST /api/tasks/:id/messages` (queued steer if the agent is mid-turn, else starts/resumes a turn). Sent comments stay visible; after a later turn the server reports whether their lines changed.

## Comment shape

```jsonc
{
  "id": "01J...",
  "task_id": "01J...",
  "anchor": {
    "snapshot": "abc123...|live",   // commit sha of the snapshot the lines were seen in, or "live" (working tree)
    "turn": 3,                       // turn number of that snapshot, null when snapshot == "live"
    "path": "src/config/loader.rs",  // path in the `side` version (new path for renames)
    "start_line": 14,                // 1-based, inclusive
    "end_line": 16,                  // >= start_line
    "side": "new"                    // "new" = after-change file (add/context lines), "old" = before-change file (deleted lines)
  },
  "quote": ["fn load() {", "    let s = read()?;", "}"],  // exact text of lines start_line..=end_line, no trailing newlines; length == end-start+1
  "body": "Return a typed error here instead of unwrap.",
  "status": "pending",               // "pending" | "sent" | "resolved"
  "reply_to": null,                  // id of the comment this one replies to, or null
  "created_at": "...",
  "sent_at": null,                   // set when status becomes "sent"
  "sent_in_turn": null,              // number of the turn the message belongs to (turn_count + 1 at send time, also for a queued steer)
  // computed by the server (see "Re-anchoring"); always present
  "outdated": false,                 // true when the quote can no longer be found anywhere in the latest snapshot ("new" side only)
  "lines_changed_since_sent": false, // true when status != pending, a snapshot with n >= sent_in_turn exists, and `outdated` is true (the commented code was edited or removed)
  "current_start_line": 14,          // where the quote is now (latest snapshot); equals anchor lines until moved; null when outdated
  "current_end_line": 16
}
```

## Endpoints

### `GET /api/tasks/:id/comments?status=`
`status` optional (`pending|sent|resolved`). Ascending by `created_at`. `200` -> `Comment[]`. `404` unknown task.

### `POST /api/tasks/:id/comments`
Request:
```json
{ "anchor": { "snapshot": "live", "turn": null, "path": "src/a.rs", "start_line": 14, "end_line": 16, "side": "new" },
  "quote": ["...", "...", "..."], "body": "text", "reply_to": null }
```
`reply_to` optional. Creates a `pending` comment. `400` if `body` is blank, `start_line < 1`, `end_line < start_line`, `quote.length != end_line - start_line + 1`, or `side` invalid; `404` unknown task or `reply_to`.
`201` -> `Comment`. Emits `comment_created`.

### `PATCH /api/tasks/:id/comments/:cid`
Request (all optional): `{ "body": "new text", "status": "resolved" }`.
- `body`: only while `pending` (else `409`).
- `status`: `"resolved"` from `pending` or `sent`; `"sent"` reopens a `resolved` comment that had been sent (`409` if it was never sent); `"pending"` is only accepted as a no-op on a pending comment. Sending is done through `/send`, never by PATCH.
`200` -> `Comment`. Emits `comment_updated`. `404` unknown.

### `DELETE /api/tasks/:id/comments/:cid`
Only `pending` comments (`409` otherwise: resolve instead). `204`. Emits `comment_deleted`.

### `POST /api/tasks/:id/comments/send`
Request: `{ "comment_ids": ["..."], "note": "optional overall note" }`. Both optional; `comment_ids` defaults to ALL pending comments of the task. Every id must be a `pending` comment of this task (`409` otherwise); the resulting set must be non-empty (`400`, message `no pending comments`).

Behaviour:
1. Order the selected comments by `anchor.path` (byte order), then `anchor.start_line`, then `created_at`.
2. Compose `message_text` (format below).
3. Deliver it as `POST /api/tasks/:id/messages` does (`queued` is true if the agent was mid-turn).
4. Set each comment to `status = "sent"`, `sent_at = now`, `sent_in_turn = turn_count + 1`.

`200` ->
```json
{ "message_text": "Review comments on your changes (2):\n\n## 1. ...",
  "comment_ids": ["01J...", "01J..."],       // in message order
  "queued": false,
  "entry": { /* the user_message TranscriptEntry, as in POST /messages */ } }
```
Emits `comments_sent`, `transcript_appended` (the user message), and the usual task/session events.

### Message format (exact)

`message_text` is built as follows. `\n` is a single newline.

```
Review comments on your changes (N):          <- N = number of comments

## 1. <path>:<range>[ (old)]
<fence>
<quote line 1>
<quote line 2>
<fence>
<body>

## 2. ...

## Overall                                    <- only if note is non-blank
<note>
```

- Sections are joined with one blank line (`"\n\n"`): header line, then each comment section, then the optional `## Overall` section. There is no trailing newline.
- `<range>` is `<start_line>` when `start_line == end_line`, else `<start_line>-<end_line>`. Suffix ` (old)` is appended only when `side == "old"` (lines that were deleted).
- `<fence>` is a run of backticks, length = max(3, longest backtick run inside the quote + 1). No language tag.
- Quote lines are emitted verbatim, joined by `\n` (an empty quote omits the fence lines and the following newline).
- `<body>` and `<note>` are trimmed of leading/trailing whitespace; their internal text is verbatim.

Example (two comments plus a note):

````
Review comments on your changes (2):

## 1. src/config/loader.rs:14-15
```
let s = read()?;
let c = parse(&s).unwrap();
```
Return a typed error here instead of unwrap.

## 2. src/main.rs:30 (old)
```
let c = load();
```
Why was this removed?

## Overall
Please also add a test for the malformed-TOML case.
````

The reference implementation is `composeMessage` in `web/src/lib/comments.ts` (used by the web mock); the daemon must produce byte-identical output for the same inputs.

## Re-anchoring and change detection

Evaluated by the server whenever a new snapshot (turn) is created (`turn_snapshotted`), for every comment that is not deleted, against the file at `anchor.path` in the **latest snapshot**. Comments whose `side` is `old` are never re-anchored (the old side is the base, which does not change): `current_*` = original, `outdated = false`, `lines_changed_since_sent = false`.

For `side == "new"`:
1. Re-anchor by quote search: find all positions where `quote` occurs as a contiguous block of lines (same trailing-whitespace-trimmed comparison). If none: `current_start_line = current_end_line = null`, `outdated = true`. Otherwise choose the occurrence whose start is nearest to `anchor.start_line` (ties: the earlier one) and set `current_start_line`/`current_end_line` to it; `outdated = false`. An unchanged position yields `current_* == anchor lines`. A missing file counts as "quote not found".
2. `lines_changed_since_sent` = status is `sent`/`resolved` AND latest snapshot `n >= sent_in_turn` AND `outdated`. (A quote that merely shifted is NOT "changed": it has new `current_*` lines.)
3. If anything computed differs from the stored values, emit `comment_updated`.

So: "moved" = not outdated and `current_start_line != anchor.start_line`; "lines changed" = `lines_changed_since_sent`; "gone" (pending) = `outdated`. The client places a comment under `current_end_line` in views of the latest state (live or newest turn), under `anchor.end_line` (best effort, flagged) when `current_*` is null, under `anchor.end_line` in the exact snapshot it was made on, and lists comments it cannot place in any rendered diff line in an "unplaced" strip. Reference implementation: `reanchor` / `evaluateComment` in `web/src/lib/comments.ts`.

## WebSocket events (additions)

| type | payload |
|---|---|
| `comment_created` | `{ "comment": Comment }` |
| `comment_updated` | `{ "comment": Comment }` (edit, resolve/reopen, or recomputed `current_*` / `outdated` / `lines_changed_since_sent`) |
| `comment_deleted` | `{ "task_id": "...", "comment_id": "..." }` |
| `comments_sent` | `{ "task_id": "...", "comment_ids": ["..."], "comments": Comment[], "message_text": "...", "queued": false }` (`comments` are the updated rows, status `sent`) |

Clients upsert by `id`; events are not replayed, so refetch `GET /comments` on (re)connect and when opening a task.

## Implementation notes (clarifications, no wire deviations)

- `POST .../comments/send` returns `200`; unknown ids and ids that are not `pending` comments of the task give `409`; an explicit empty `comment_ids` array is treated as an empty selection (`400 no pending comments`).
- `PATCH`: a blank `body` is `400`; `status: "sent"` on a `pending` comment, and any status other than `pending` -> `pending`, give `409`; same-status patches are no-ops. Status changes recompute `lines_changed_since_sent` from the stored `outdated` flag.
- Re-evaluation runs for every non-`old`-side comment (including pending ones) before the new turn becomes visible, so `comment_updated` events precede `turn_snapshotted`. A transient `git show` failure skips the comment (no update).
- `created_at` ordering is chronological (timestamps stored with nanosecond precision).
- Comments are deleted with their task (`ON DELETE CASCADE`).
