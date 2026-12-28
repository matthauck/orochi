# orochi API: M2 line-comment steering

Addendum to `docs/api.md` (same conventions: JSON, snake_case, ULIDs, RFC 3339 UTC, bearer auth, error shape). Implemented by the daemon (`crates/orochi-daemon/src/comments.rs`, composer/re-anchoring in `crates/orochi-core/src/comment.rs`).

Model: a **comment** is anchored to `(snapshot, path, line range, side)` plus the quoted lines. Comments collect per task as `pending` (an unsubmitted review). **Send** composes them into ONE user message and delivers it like `POST /api/tasks/:id/messages` with `steer: true`: if the agent is mid-turn it is written to the agent right away and read at its next tool call within the same turn (`steered: true`, not withdrawable); else it starts/resumes a turn. Sent comments stay visible; after a later turn the server reports whether their lines changed.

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
  "author": "user",                  // "user" | "agent" (agent replies come from the comment_reply MCP tool; always "user" via /api)
  "created_at": "...",
  "sent_at": null,                   // set when status becomes "sent"
  "sent_in_turn": null,              // number of the turn the message belongs to (turn_count + 1 at send time, also when sent mid-turn)
  // computed by the server (see "Re-anchoring"); always present
  "outdated": false,                 // true when the quote can no longer be found anywhere in the latest snapshot ("new" side only)
  "lines_changed_since_sent": false, // true when status != pending, a snapshot with n >= sent_in_turn exists, and `outdated` is true (the commented code was edited or removed)
  "current_start_line": 14,          // where the quote is now (latest snapshot); equals anchor lines until moved; null when outdated
  "current_end_line": 16,
  "report_item": null,               // a comment on a report item (docs/report.md): the item's id; see "Comments on report items"
  "reactions": []                    // the user's emoji reactions, in the order added (a glyph or a `:shortcode:`); never sent to the agent
}
```

### Comments on report items

A comment can discuss an item of the task's report (docs/report.md) instead of diff lines: `report_item` is the item's id. It is an ordinary comment otherwise (pending / sent / resolved, threads, `comment_reply`, Send), but it has no lines: its `anchor` is a placeholder (`snapshot: "live"`, `path: ""`, lines 1-1, `side: "new"`), its `quote` is `[<the item's title when the thread started>]`, it is never re-anchored (`outdated` stays false), and diff views leave it out. Every reply in its thread is on the same item.

## Endpoints

### `GET /api/tasks/:id/comments?status=`
`status` optional (`pending|sent|resolved`). Ascending by `created_at`. `200` -> `Comment[]`. `404` unknown task.

### `POST /api/tasks/:id/comments`
Request:
```json
{ "anchor": { "snapshot": "live", "turn": null, "path": "src/a.rs", "start_line": 14, "end_line": 16, "side": "new" },
  "quote": ["...", "...", "..."], "body": "text", "reply_to": null }
```
`reply_to` optional. Creates a `pending` comment. `400` if `body` is blank, `start_line < 1`, `end_line < start_line`, `quote.length != end_line - start_line + 1`, the comment is on more than 10000 lines, or `side` invalid; `404` unknown task or `reply_to`.

On a report item, send `{ "report_item": "<item id>", "body": "text", "reply_to": null }` instead (no `anchor` or `quote`: the server fills them in). `400` when both or neither of `anchor`/`quote` and `report_item` are given, or when `reply_to` is a comment on something else (a reply stays on its thread's item or lines); `404` unknown item.
`201` -> `Comment`. Emits `comment_created`.

### `PATCH /api/tasks/:id/comments/:cid`
Request (all optional): `{ "body": "new text", "status": "resolved", "reactions": ["👍"] }`.
- `body`: only while `pending` (else `409`).
- `reactions`: replaces the list, in any status (agent replies too). Each is trimmed; blanks, whitespace inside or over 64 bytes are `400`, as are more than 20; duplicates collapse (first wins).
- `status`: `"resolved"` from `pending` or `sent`; `"sent"` reopens a `resolved` comment that had been sent (`409` if it was never sent); `"pending"` is only accepted as a no-op on a pending comment. Sending is done through `/send`, never by PATCH.
- Resolving / reopening applies to the whole thread: the root comment and every reply (found via `reply_to`) get the same transition, and `comment_updated` is emitted for each comment that changed. Clients show one Resolve/Unresolve control per thread.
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
{ "message_text": "Review comments on your changes (2):\n\n[c:01J...] src/a.rs:14-15 @ 3f9a2c1d7e0b\n...",
  "comment_ids": ["01J...", "01J..."],       // in message order
  "queued": false,
  "entry": { /* the user_message TranscriptEntry, as in POST /messages */ } }
```
Emits `comments_sent`, `transcript_appended` (the user message), and the usual task/session events.

### Message format (exact)

`message_text` is built as follows. `\n` is a single newline. The quoted code is NOT sent (the comment keeps its `quote` for re-anchoring); each comment is a compact reference the agent can act on.

```
<header>

[c:<id>] <path>:<range> <place>[ (reply to [c:<parent id>])]
<body>

[c:<id>] report item [r:<item id>] "<title>"[ (reply to [c:<parent id>])]   <- a comment on a report item
<body>

[c:<id>] ...

Overall:                                      <- only if note is non-blank
<note>
```

- `<header>` is exactly (N = number of comments; the explanation of `[c:<id>]`, `comment_reply` and snapshot line numbers lives once in the `comment_reply` tool description (the system prompt only points there), not in each message):
  `Review comments on your changes (N):`
- Blocks are joined with one blank line (`"\n\n"`): header, then each comment block, then the optional `Overall:` block. There is no trailing newline.
- `<id>` is the full comment id (ULID); the token `[c:<id>]` is what clients link and what `comment_reply` takes.
- `<range>` is `<start_line>` when `start_line == end_line`, else `<start_line>-<end_line>`.
- `<place>`:
  - `side == "new"`, `anchor.snapshot == "live"`: `@ working tree`.
  - `side == "new"`, otherwise: `@ <first 12 characters of anchor.snapshot>` (the snapshot commit the lines were seen in).
  - `side == "old"`: `(old side, base <first 12 characters of the task's base_commit>)`; just `(old side)` when the task has no `base_commit`. Old-side lines belong to the base version of the file.
- A comment with `reply_to` set (a reply the user writes to an earlier thread) gets ` (reply to [c:<reply_to>])` appended to its first line.
- A comment on a report item names it as `[r:<report_item>]`, the handle the report tool also accepts as an id, followed by `quote[0]` (the item's title) as a JSON-style quoted string (`"` and `\\` escaped).
- `<body>` and `<note>` are trimmed of leading/trailing whitespace; their internal text (including newlines) is verbatim.
- Order: `anchor.path` (byte order), `anchor.start_line`, `created_at`, id. (Comments on report items have path `""`, so they come first.)

Example (two comments plus a note; task base commit `9e1d5a7c3b2f0011...`):

```
Review comments on your changes (2):

[c:01JABC...] src/config/loader.rs:14-15 @ 3f9a2c1d7e0b
Return a typed error here instead of unwrap.

[c:01JDEF...] src/main.rs:30 (old side, base 9e1d5a7c3b2f)
Why was this removed?

Overall:
Please also add a test for the malformed-TOML case.
```

The reference implementation is `composeMessage` in `web/src/lib/comments.ts` (used by the web mock); the daemon (`orochi_core::comment::compose_message`) must produce byte-identical output for the same inputs. Clients render each `[c:<id>]` in a user message as a link to that comment (the web shows `💬 loader.rs:14-15`; the TUI `💬 loader.rs:14-15` as plain text; an unknown id shows `💬 comment`).

## Agent replies (`comment_reply`)

The `orochi` MCP tool `comment_reply {comment_id, body, resolve?}` (Claude sees it as `mcp__orochi__comment_reply`; pre-allowed: it is in `--allowedTools` and the daemon's permission auto-allow, since it only writes orochi's own state) lets the agent answer a comment. It calls `POST /internal/comment-reply`. The tool description tells the agent to resolve only threads that asked for a change it has made; questions and discussion stay open.

### `POST /internal/comment-reply`  (agent token or user token)
Request: `{ "session_id": "...", "comment_id": "01J...", "body": "text", "resolve": false }`. `resolve` is optional (default `false`).
- `404` when `comment_id` does not exist in the task of `session_id` (a comment of another task counts as unknown); `400` for a blank `body`.
- Creates a comment with `reply_to = comment_id`, the same `anchor` and `quote` as the comment it answers, `status = "sent"` (`sent_at = now`, `sent_in_turn = turn_count + 1`) and `author = "agent"`. Emits `comment_created`.
- `resolve: true` also resolves the whole thread (the root, found by following `reply_to` up from `comment_id`, and all replies) and emits `comment_updated` for each that changed.
- `201` -> `{ "comment_id": "<new id>", "reply_to": "<comment_id>", "resolved": false, "message": "..." }`.

Users reply back with the ordinary `POST /api/tasks/:id/comments` (`reply_to` = the agent's comment); that reply is sent with the next Send and is announced with ` (reply to [c:<id>])`.

## Re-anchoring and change detection

Evaluated by the server whenever a new snapshot (turn) is created (`turn_snapshotted`), for every comment that is not deleted, against the file at `anchor.path` in the **latest snapshot**. Comments whose `side` is `old` are never re-anchored (the old side is the base, which does not change): `current_*` = original, `outdated = false`, `lines_changed_since_sent = false`.

For `side == "new"`:
1. Re-anchor by quote search: find all positions where `quote` occurs as a contiguous block of lines (same trailing-whitespace-trimmed comparison). If none: `current_start_line = current_end_line = null`, `outdated = true`. Otherwise choose the occurrence whose start is nearest to `anchor.start_line` (ties: the earlier one) and set `current_start_line`/`current_end_line` to it; `outdated = false`. An unchanged position yields `current_* == anchor lines`. A missing file counts as "quote not found". A file over 16 MiB is not read: its comments keep the values they had.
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
