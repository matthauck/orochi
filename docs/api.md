# orochi HTTP + WebSocket API (v1)

Source of truth for the daemon (`orochi-daemon`) and clients (web, TUI, CLI). Wire types are defined in `orochi-core` (`crates/orochi-core/src`); this document gives the exact JSON.

## Conventions

- Base URL: `http://127.0.0.1:7878` (config `bind`). All endpoints are under `/api` except `/internal`.
- JSON in/out, `Content-Type: application/json`. Field names and enum values are `snake_case`.
- IDs are ULID strings. Timestamps are RFC 3339 UTC (`2026-11-05T12:34:56.789Z`).
- **Auth**: there is no master token. Three credentials exist. (1) **Local**: a request on the Unix socket whose peer uid equals the daemon's (checked per connection with the kernel's peer credentials) needs no token and has `full` scope, except for `/internal/*`. A peer whose process is `sshd` / `sshd-session` (OpenSSH forwarding the socket for a remote client) is refused (`401`) even with the same uid; an unreadable pid or process name is allowed, the uid check is the main gate. TCP requests are never Local. A token-free socket request is also refused with `403 forbidden` when the peer process descends from one of the daemon's own live agent sessions (its ancestor chain, up to 64 hops, contains a session's root pid); so is one whose environment carries `OROCHI_SESSION_ID` naming a session the daemon knows (live or in its database: a leftover background job of an ended session). Both are best-effort (same uid; macOS hides the environment of Apple platform binaries such as `/usr/bin/curl`). Requests that present a token (an agent token on `/internal/*`, a session token) are unaffected. The token-free socket is allowed on `/internal/enter-worktree` and `/internal/exit-worktree` only, for the worktree hooks of a plain `claude` run in a clone (no orochi session; one that names a `session_id` needs that session's agent token). (2) **Agent token**: one per running agent session, minted at launch and revoked when the session ends, kept in daemon memory only as a SHA-256 (it dies with a daemon restart; resumed sessions get a new one). Its file `<data_dir>/run/<session>.token` (0600) is passed to the session's MCP server and hooks as `--token-file`. It opens `/internal/*` only, and acts as its own session only: a body `session_id` (or `task_id`) naming another session is `403`. (3) **Client session token** (see "Client sessions and scopes"): `Authorization: Bearer <token>` on `/api/*`. Every request except `GET /api/health` needs one of these; otherwise `401`. Only the WebSockets (`/api/events`, `/api/tasks/:id/terminal`) also accept `?token=<session token>` (browsers cannot set a header on them); on any other route the query form is ignored (`401`), so the token stays out of URLs. A wrong token is `401` even on the socket. The daemon keeps `<data_dir>` at 0700. Token files are written via an `O_EXCL` 0600 temp file and a rename, never through a symlink. A `<data_dir>/token` or shared `<data_dir>/agent-token` left by an older version is deleted at start. Sessions' Read/Edit tools are denied `<data_dir>/run/**`. The web client holds its session token in memory only (the Mac/iOS apps inject `window.__OROCHI_TOKEN__`; a browser reads `?token=` once and strips it from the URL), never in `localStorage`. CLI/TUI clients on the host use the socket with no token; `OROCHI_DAEMON_URL` + `OROCHI_TOKEN` (or `OROCHI_TOKEN_FILE`) reach a daemon on another host with a session token from `orochi session new` there.
- **Errors**: non-2xx responses have body `{"error": {"code": "not_found", "message": "task X not found"}}`. Codes: `bad_request` (400), `unauthorized` (401), `not_found` (404), `conflict` (409), `internal` (500).
- Lists are returned bare (JSON arrays) unless noted. No pagination in v1.
- Web client static files are served at `/` (no auth, SPA fallback to `index.html`, except missing `/assets/*` files which 404) from `OROCHI_WEB_DIR`, else config `web_dir`, else a `web/dist` found next to the executable/cwd. If none exists a small page says to run `npm run build` in `web/`. Unknown `/api/*` paths return the JSON `not_found` error.
- The same router is also served on a Unix socket, `<data_dir>/orochi.sock` (0600), the Local credential above. There is no fallback location: if that path is too long for a socket address (over 100 bytes) the daemon refuses to start and asks for a shorter data dir. Clients compute the same path (`Config::socket_path`), and `OROCHI_SOCKET` overrides it. The daemon does not start without its socket.

## Shared shapes

```jsonc
// Turn = "me" | "agent" | "others" | "nobody"
// AgentState = "running" | "waiting_permission" | "waiting_input" | "idle" | "errored" | "stopped"
// TaskKind = "work" | "review" | "triage" | "scratch"
// SlotState = "free" | "leased" | "dirty"   (dirty slots are left alone: never leased again, the pool grows instead; see api-m4.md)

// Repo
{ "id": "01J...", "name": "orochi", "full_name": "mhauck/orochi", "root_path": "/Users/me/code/github.com/mhauck/orochi",
  "bare_path": ".../.bare", "remote_url": "git@github.com:mhauck/orochi.git", "default_branch": "main",
  "forge_id": null, "pool_size": 3, "created_at": "...",
  "clone": RepoClone }          // optional: present only while the repo is cloning or its clone failed (absent = ready)

// RepoClone (additive). A repo is registered at once and cloned in the background (`POST /api/repos`).
// `default_branch` is "" until the clone finishes. While `state` is `cloning`, `phase`/`message`/`percent` carry live
// progress (in memory; after a daemon restart `GET /api/repos` only knows `state`).
{ "state": "cloning|failed",
  "phase": "clone|fetch|worktrees",     // optional
  "message": "Receiving objects",       // optional: git's progress label, or "worktree 01" in the worktrees phase
  "percent": 43,                        // optional: 0..=100 within the current phase
  "error": "git clone ... failed: ...", // optional: failed only (git stderr / error text)
  "started_at": "..." }

// Slot
{ "id": "01J...", "repo_id": "01J...", "name": "00", "path": ".../wt/00", "state": "leased",
  "leased_task": "01J...", "last_reset": "..." }

// TaskView  (Task fields + derived status). Served everywhere a task is returned.
{ "id": "01J...", "title": "Fix flaky test", "repo_id": "01J...", "slot_id": "01J...|null",
  "branch": "mhauck/fix-flaky-test|null", "kind": "work", "base_commit": "abc123|null",
  "pr_number": null, "created_at": "...", "updated_at": "...", "done_at": null, "archived_at": null, "seen_turn": 2,
  "pr_repo": "acme/widgets",             // omitted unless the linked PR is in another repo than the task's: the upstream of a fork
  "turn": "me", "agent_state": "idle|null", "pending_permissions": 0, "turn_count": 3,
  "agent_status": "needs_input|done|idle|blocked|waiting",   // optional, omitted when unset (see "Agent status" below)
  "agent_status_reason": "wants a go-ahead",     // optional, omitted when unset
  "status": "ready",                     // TaskStatus, always present: where the task stands (see "Task status" below)
  "repo_name": "orochi", "slot_name": "00", "waiting_since": "...|null",
  "activity": { "subagents": [SubWork], "background": [SubWork] },
  "waiting_on": "ci",                   // omitted unless the running agent is held in the `ci_status` tool (docs/api-m4.md)
  "limit_resume_at": "...",             // omitted unless a Pro/Max usage limit stopped the turn (or `pause_on_overage` did, as it moved onto extra-usage credits): when orochi next checks for the reset and, if
                                        // the window has reset, sends the agent a "continue" message (automated, like a rule's). Checked just after the
                                        // reset claude reported, at most every 30 min; a turn that hits the limit again schedules the next check. Sending
                                        // a message cancels it. Kept across a daemon restart (one due while the daemon was down is checked at start). Off with `auto_resume_on_limit = false` (docs/configuration.md) or per task (`auto_resume`).
  "auto_resume": false,                 // optional: the task's own auto_resume_on_limit override (PATCH, see "Task settings")
  "auto_resume_on_limit": true,         // effective: auto_resume, else the config default
  "starting": "clone|worktree|agent",    // omitted unless the first session is being prepared (see below)
  "usage": TaskUsage }

// Starting (additive). `POST /api/tasks` (and `POST /api/prs/.../task`) return at once, with the task row and its first
// message; the worktree lease / PR head checkout and the agent spawn run in the background. `starting` is `clone`
// while the task's repo is still cloning (the start waits for it; if the clone fails the task ends errored with a
// "could not start task: cloning the repo failed: ..." note; creating a task on a repo whose clone already failed is
// `400`), then `worktree` while a slot is leased or created and the branch (the PR head) is checked out, then `agent` while the session is
// spawned; it is omitted otherwise. A plain task (no slot up front) goes straight to `agent`: it starts at the clone root
// and the fast-forward of `wt/main` from origin runs first but holds the start for at most 8 s (past that it finishes beside the start). In memory only (a restart starts unstarted tasks again). Every change publishes
// `task_updated`. While `starting` is set and the task has no session, `turn` is `agent`. Progress notes
// ("getting a worktree…", "creating a new worktree…") land in the transcript; a failure ends as an errored session with
// a "could not start task" note. Messages sent meanwhile wait for the start and are delivered after it.
//
// Agent status (additive). orochi's system prompt asks the agent to end the final reply of every turn with one last
// line, `orochi-status: <status> — <short reason>`, with status `needs_input` (cannot continue until the user answers
// a question or gives a go-ahead; not for optional offers), `done` (work finished, ready for review), `idle` (nothing
// pending, no action expected: it answered or explained something, made an optional offer or handed work off),
// `blocked` (cannot continue without something outside its control) or
// `waiting` (it did its part and is waiting on something external that will finish by itself: CI running, a
// reviewer, a deploy; not the user's turn, not broken). Format (orochi_core::status::parse_status_line): the last
// non-empty line of an assistant message; key case-insensitive (`orochi_status` also accepted), surrounding
// backticks/bold tolerated, separator `-`, `–`, `—` or `:`, reason optional (capped at 200 chars); an unknown status
// means it is not a status line.
// The line never reaches clients: the daemon keeps each streaming assistant message's raw text to itself and stores /
// broadcasts only `orochi_core::streaming_visible` of it, which leaves out a finished status line and holds back a
// last line that could still become one (`o`, `` `orochi-st ``, `orochi-status: ne`) until it is finished; if it
// then is not a status line it is shown. When the message closes, the line is parsed and dropped from the stored
// `assistant_text`. Its status counts only if the message is the turn's last word: a later tool call, or queued
// messages starting the next turn, discard it. At turn end the verdict is that line's status, else, when the final
// reply's last line ends with `?`, `needs_input` with no reason. The daemon then appends an `agent_status`
// transcript entry `{ "type": "agent_status", "status": "done", "reason": "..." }` (`reason` omitted when there is
// none), so clients draw the status at the end of the turn where it is, with no reordering of their own.
// The `hook-stop-status` Stop hook blocks once when the turn's final reply has no status line (and no trailing `?`):
// its message asks the agent to write its answer as reply text if it has not yet, then the line.
// Sessions started before the line came back may still call the `set_status {status, reason}` MCP tool
// (`mcp__orochi__set_status`; no longer listed or pre-allowed for new sessions): it POSTs `/internal/status`
// {session_id, status, reason} (agent or user token; 400 for an unknown status or blank reason, 404 for a session
// that is not live); the daemon holds the verdict for the turn (cleared when a new turn begins or a steered message
// is written mid-turn) and it wins over a line. No `agent_status` entry is added for it: clients draw the
// `tool_use` itself as the chip, where it was made. Everything downstream (ship state, notifications, rules,
// `agent_status`) behaves the same whichever source set it. `agent_status`/`agent_status_reason` are
// stored on the task and cleared when the agent starts running again (a message is sent) or the task is marked
// done. A `needs_input` turn settles the session in `waiting_input` instead of `idle`, and the notification
// reads "needs your input: <reason>" / "ready for review: <reason>" / "blocked: <reason>". A `waiting` turn stays
// `idle` and sends no notification; so does an `idle` turn (task status `idle`, no ship check). A `needs_input`
// turn that ran shorter than `notifications.long_run_secs` (default 60; 0 = always push) does not push either when
// it is a back-and-forth: the user (not orochi, a rule or another task) sent the task a message within that window
// and the task's first message is older than it. The task still reads needs_input and stays in the inbox. Labels: needs_input "Waiting for you", done "Ready for review", blocked
// "Blocked", waiting "Waiting" (neutral), idle "Idle". Tasks of kind `review` post their review to GitHub themselves, so there
// `done` reads "Review submitted"; other kinds are unchanged. How the verdict combines with everything else is "Task
// status" below.
//
// Task status. `status` is the one status clients show, derived by a single pure function
// (`orochi_core::TaskStatus::derive`) every time a task view is built; `turn` and inbox standing follow from it. Inputs:
// archived/done, `starting`, pending permissions, the latest session's `agent_state`, `waiting_on`, the verdict
// (`agent_status`), the task kind, whether `pr_number` is set, the linked PR in the mirror (state, conflicts from the
// stored detail's `mergeable: false` / `mergeable_state: "dirty"`, `ci_state` failure, `review_state`, my role, and
// whether I submitted a review (approve, request changes or comment, by the forge's `me` login; a draft or a dismissal
// does not count) of the PR's current head commit), and one lazily recorded fact, "shipped" (below). Earlier rules win:
//   archived > done > starting (no session yet) > needs_approval (a pending permission, or waiting_permission) >
//   running / waiting_on_ci (running and held in `ci_status`) > needs_input (verdict, or waiting_input) > blocked >
//   errored > merged (the linked PR is merged) > queued (a non-review task's open linked PR is in the merge queue, whatever the verdict
//   short of `done`, which refines to the same) > waiting > idle (verdict; stopped if the session is) > the `done` verdict refined below > stopped > idle > new.
// A `waiting` work task whose open PR's CI has settled (`ci_state` success or failure) or that conflicts reads as the
// PR does, like a pushed `done` task below (`conflicts` > `ci_failed` > `changes_requested` > `approved` > `in_review`): the
// verdict was most likely about CI, and the PR now says more. While CI is pending or has no checks yet it stays `waiting`.
// When a work task's turn ends `waiting` and its PR's CI has already finished on a head the agent was not told about by
// `ci_status`, the daemon refetches the PR and replays `ChecksCompleted` to the rules, so "resume after CI finishes" still
// wakes it (the event may have come while the turn ran, when no verdict was set); the rule's dedupe keeps it to one wake per head.
// A `done` review task whose PR is open (or not in the mirror yet) and not mine is `your_verdict` until I review the
// PR's head commit, then `waiting_on_author` (new commits make it `your_verdict` again); else `review_submitted`. A `done` work task is `unpushed` / `no_pr` per "shipped";
// pushed with a PR (or `no_pr` with a PR linked since) it is `queued` (in the merge queue) > `conflicts` > `ci_failed` > `changes_requested` >
// `approved` > `in_review`; with nothing shipped it is `ready`.
// Shipped: when a non-review task settles `done` and has a slot, the daemon inspects the slot with local git only (no
// fetch) and stores `unpushed` (uncommitted changes or commits on no remote ref, `slot_status`), `no_pr` (no PR and HEAD
// ahead of `origin/<default branch>`) or `pushed` (has a PR); nothing otherwise (no changes, no slot, git errors). When
// `pr_number` is unset and the branch is pushed and ahead, the daemon first looks for the PR itself: an open synced PR of
// the task's repo (owner/name case-insensitive, same forge) whose `head_ref` is the slot's current branch or the task's
// branch, else the last `https://<host>/<owner>/<repo>/pull/<n>` URL of the task's repo in its transcript; a hit is
// stored as `pr_number`. Shipped is recorded before the task update/notification and cleared with `agent_status`.
// A PR poll update re-emits `task_updated` for the linked task.
// `turn`: `nobody` for archived/done, `agent` for starting/running, `others` for waiting_on_ci, waiting, in_review,
// queued and waiting_on_author,
// `me` otherwise. Inbox (`agent_needs_me`): needs_approval, needs_input, errored and your_verdict (`reason:
// "your_verdict"`, so a PR stays in my attention after GitHub drops the review request). Notification bodies use the
// status label ("needs your input: <reason>", "ready to push", ...).
// Labels (web / TUI badge): needs_input "Waiting for you" / `your input`; ready "Ready for review" / `ready`; blocked
// "Blocked"; waiting "Waiting" (neutral); review_submitted "Review submitted" (neutral) / `reviewed`; your_verdict "Your
// verdict" (warn) / `verdict`; waiting_on_author "Waiting on author" (neutral) / `author`; unpushed "Ready to push" / `push`; no_pr "Ready for PR" / `no PR`; in_review "Waiting on
// review" (neutral) / `in review`; queued "In merge queue" (ok) / `merging`; approved "Approved" (ok); ci_failed "CI failed" (error); changes_requested "Changes
// requested" (warn) / `changes`; conflicts "Merge conflict" (error) / `conflict`; merged "Merged" (purple);
// waiting_on_ci "Waiting on CI". The built-in rule "resume after CI finishes" (docs/api-m4.md) wakes a work task whose
// `agent_status` is `waiting` when the checks of its PR finish.
// Enforcement: orochi installs a Claude `Stop` hook (`orochi hook-stop-status`, in each clone's
// `.claude/settings.local.json`, next to the worktree hooks; a no-op unless OROCHI_SESSION_ID is set). When the final
// text has no status (classify_final_text yields none; a trailing `?` counts as one) it prints
// `{"decision":"block","reason":...}` so Claude continues the same turn and writes the line; `stop_hook_active`
// always allows, so it nudges at most once per turn. Errors and empty payloads allow silently.
// Turn: a task without a worktree slot no longer implies `others`; only waiting on others (CI/review) does.

// TaskUsage (additive; always present on TaskView). Cost and tokens are summed over all of the task's sessions
// (persisted, survive daemon restarts). The context_* fields describe the current (latest) session: the size of the
// prompt the model saw for its most recent top-level assistant message (input + cache creation + cache read tokens,
// NOT a running sum), updated live while a turn runs (`task_updated` on each new assistant message) and at turn end.
// It drops after Claude compacts (headless: `system/compact_boundary` reports the new size at once; tmux: the next
// assistant message). Subagent messages are excluded.
{ "context_tokens": 84100|null,        // null until the first assistant message of the session
  "context_window": 200000|null,       // null when context_tokens is null
  "context_window_assumed": false,     // true when the harness never reported the window: 200000, or 1000000 if the
                                       // context already exceeds 200000. Headless reports it (result.modelUsage.<model>.
                                       // contextWindow) at the end of its first turn, so it is assumed until then;
                                       // tmux transcripts carry no window, so it is always assumed there.
                                       // Before the session reports one, a model ending in `[1m]` means 1000000 and
                                       // otherwise the last window any session of a task with the same `model`
                                       // reported is used (both count as reported, not assumed).
  "context_pct": 42.1|null,            // context_tokens / context_window in percent, one decimal (can exceed 100)
  "cost_usd": 0.42,                    // 0 when unknown. headless: result.total_cost_usd; tmux: transcript `cost-state` (per-turn deltas of claude's cumulative per-session figure, baselined on resume; an API list-price estimate, see usage.md; codex: the tokens priced by orochi's own OpenAI price table)
  "input_tokens": 0, "output_tokens": 0, "cache_read_tokens": 0, "cache_write_tokens": 0 }  // totals (cache_write = cache creation)

// SubWork (additive): subagents (the Task/Agent tool) and background tasks (Bash with run_in_background,
// background subagents) of the task's live agent session. `activity` is always present (empty arrays when
// there is none); it lists everything running plus the 5 most recently finished per kind, and changes are
// pushed as `task_updated`. It describes the live session process, but is persisted per task (table
// `task_subwork`) so a daemon restart can report what it killed. Running entries become `stopped` when the
// session process exits on its own. On daemon start (`recover`) every entry still `running` is marked
// `stopped` (ended_at = start time), a warning `system` transcript entry "daemon restart stopped 2
// subagents and 1 background job: <labels>" is added, and, after a clean shutdown only, the agent is told:
// appended to the "daemon restarted, continue" message when its turn was running, otherwise sent as a
// message listing the lost `label (detail)` entries (an idle agent waiting for them would otherwise
// never hear). After a crash only the note is added (no unprompted turns). A turn can end (agent
// `idle`, turn `me`) while entries here are still `running`: claude later starts an unprompted turn when
// the work finishes, which sets `agent_state` back to `running`.
{ "id": "toolu_01...",              // the tool_use id that started it (matches a `tool_use` transcript entry)
  "label": "Read a.txt",            // subagent description / background task description
  "detail": "general-purpose|null", // subagent type, or the background command (omitted when unknown)
  "backgrounded": false,            // started with run_in_background (survives the end of the turn)
  "status": "running|done|failed|stopped",
  "started_at": "...", "ended_at": "...",   // ended_at omitted while running
  "tool_uses": 3,                   // subagents: tool calls so far (headless harness only; 0 for claude-tmux)
  "current_tool": "Read" }          // subagents: tool it is on now (omitted when unknown)
// An interrupt (`POST /api/tasks/:id/interrupt`) stops the sub-work too: non-backgrounded entries go `stopped`
// when the turn ends, and a `stop_task` control request is sent for every running backgrounded entry (stream-json
// harness; claude reports the end, which flips the entry to `stopped`). claude-tmux and a claude without
// `stop_task` leave background jobs running. One entry can be stopped with `POST /api/tasks/:id/activity/:id/stop`.

// TranscriptEntry (flat; the daemon also writes `system` entries such as "session started (model ...)", "turn interrupted"; `type` discriminates). seq is per-task, starts at 1.
{ "seq": 1, "task_id": "...", "session_id": "...|null", "ts": "...", "type": "user_message", "text": "...", "queued": false }
// user_message: `queued: true` = sent while a turn was running and still held by the daemon (the agent has not seen it; shown as queued, can be withdrawn). It flips to `false` when delivered. `steered: true` (omitted when false) = sent mid-turn with `steer` (written straight to the agent, not withdrawable). `pasted` (omitted when empty): ranges of `text` that were pasted as large blocks, see `POST /api/tasks/:id/messages`. `withdrawn: true` (omitted when false) = taken back before delivery (interrupt, DELETE below, or the session ended): never delivered; the text was handed back to the user. `notice` (omitted for messages a user sent) = orochi wrote the message to the agent itself; clients show it as one quiet line that opens to the full `text`. One of `restart_pending` (a restart is pending, the agent is asked to wrap up), `restart_cancelled`, `restarted` (asked to continue after a restart), `restart_stopped_work` (the restart stopped some of its subagents / background jobs), `status_line_missing` (a Codex reply ended without the `orochi-status:` line, so the daemon asked for it once; the work the Stop hook does for claude), `stop_hook_blocked` (a Codex turn ended and a blocking `Stop` hook of the repo's own `.claude/settings.json` asked it to continue, see decisions.md "Codex runs the repo's hooks"), `subtask_stopped` (a task grouped under this one (`parent_id`) ended a turn, or its agent died in one or could not start: `[orochi: subtask "<title>" (task <id>) stopped: <status label> (<reason>). A hint only, ...]`. Sent when the parent's agent is at work (steered in) or its last verdict is `waiting` (starts a turn); otherwise kept (in the store, so it survives a daemon restart) and sent in front of the parent's next message, recorded as its own entry just before it. Never sent to a done or archived parent, or one that never had a session; held while draining), `temp_dir_large` (the session's temp directory passed `agent_tmp_warn_gb`, the agent is asked to tidy it; steered in or kept like `subtask_stopped`, but never starts a turn). `deliver_at` (omitted otherwise) = sent with `at_reset`: while `queued`, held until that time (see `POST /api/tasks/:id/messages`). `from_task: {task_id, title, untrusted?}` (omitted otherwise) = another task's agent sent it with `message_task`, or wrote it as the brief of a task it started while untrusted (docs/api-m4.md); `untrusted: true` (omitted otherwise) means the sender was untrusted when it sent it, and clients mark it so; `text` then starts with a one-line header for the agent, up to and including the first `]\n\n`, and clients show the rest as a message from that task, linking to it, collapsed to its first lines when long (the sender's `message_task` tool call shows the same way, as a message to the task). A clean restart that resumes a running turn also notes it as an `info` system entry.
{ "seq": 2, "task_id": "...", "session_id": "...", "ts": "...", "type": "assistant_text", "message_id": "msg_1", "text": "...", "partial": false }
{ "seq": 2, ..., "type": "thinking", "text": "...", "partial": false, "duration_ms": 12400 }   // extended thinking; additive
{ "seq": 3, ..., "type": "tool_use", "tool_use_id": "toolu_1", "name": "Bash", "input": { "command": "ls" } }
{ "seq": 4, ..., "type": "tool_result", "tool_use_id": "toolu_1", "ok": true, "summary": "..." }
// A turn that ends by interrupt closes its open calls: every top-level `tool_use` of the turn that has no
// `tool_result` gets a synthetic `{ "type": "tool_result", "ok": false, "summary": "interrupted" }` (appended, so it
// arrives via `transcript_appended`), and clients stop showing the call as running. Backgrounded calls already
// have their launch ack; their state is `TaskView.activity`.
// A subagent's own calls carry `"parent_tool_use_id": "<tool_use_id of the Agent/Task call>"` (omitted on top-level
// calls); clients group them under that call and must not treat them as the agent's own current tool. For a
// background subagent/Bash the call's tool_result is only the launch ack: use `TaskView.activity` (by `id` =
// `tool_use_id`) for whether it still runs.
{ "seq": 5, ..., "type": "subagent_text", "parent_tool_use_id": "toolu_agent", "text": "...", "thinking": true }   // additive
// A subagent's own prose (`thinking` omitted when false) or thinking block, whole (never partial), from the harness
// stream (not available with the tmux backend). Not part of the main conversation: clients show it with the
// subagent and never as the agent's reply. Its last non-thinking one is the subagent's report (a foreground
// subagent's report also returns, framed, as the Agent call's tool_result). Entries recorded before this type
// existed have only the subagent's calls.
{ "seq": 5, ..., "type": "permission_prompt", "permission_id": "...", "tool": "Bash", "input": {...}, "decision": null }   // "allow"|"deny" once resolved

File edits by a Codex task use the tool name `Edit` in `tool_use` entries and permission prompts, with `input: { "file_path": <first path>, "changes": [ { "path", "kind": { "type": "add"|"delete"|"update", "move_path"? }, "diff" } ] }` (`add`/`delete` carry the whole file as `diff`, `update` a unified diff; permission prompts add `paths`, `reason`, `grant_root`). Clients render one diff per file. Codex's own plan appears as `mcp__orochi__todo_write` calls (same input as claude's), so the task's todo list follows it. A user message that is exactly `/compact` compacts a Codex thread (`compact` is in its `commands`).
{ "seq": 6, ..., "type": "system", "level": "info|warning|error", "text": "..." }
// A task whose checkout turns out to hold a fork's code gets one `warning` note starting "This task runs
// untrusted:" with the reason (review and triage tasks get none: they always are). A session already running
// with the project's settings is restarted.
{ "seq": 7, ..., "type": "agent_status", "status": "needs_input|done|idle|blocked|waiting", "reason": "..." }   // turn's status, see "Agent status"
// shell_run: a `!` command the user ran in the worktree (`POST /api/tasks/:id/shell`). The agent never sees it
// (until the user sends it in a message). `session_id` is null. Re-sent with the same seq via `transcript_appended`
// when it finishes; live output arrives as `shell_output` events in between.
{ "seq": 7, ..., "type": "shell_run", "run_id": "01J...", "command": "cargo test", "cwd": "/abs/worktree",
  "status": "running|exited|killed|timed_out", "started_at": "...", "finished_at": null,
  "exit_code": null,   // set when it exited normally (also after a kill if the shell exited with a code)
  "signal": null,      // signal number when one ended it
  "output": "...",     // stdout+stderr interleaved; capped: head + "\n… N bytes omitted …\n" + tail
  "output_bytes": 1234, "omitted_bytes": 0 }
// rewind: the conversation went back to before user message `from_seq` (POST /api/tasks/:id/rewind).
// Entries from_seq..=to_seq are no longer part of the agent's conversation: clients show them collapsed
// (expandable) and offer "fork from here" on their user messages. `turn` = the turn the task went back to
// (0 = the start); `code` = the worktree's files were restored to it too. Ranges of later rewinds may
// contain earlier ones.
{ "seq": 9, ..., "type": "rewind", "from_seq": 4, "to_seq": 8, "turn": 2, "code": true }
// Streaming: an assistant_text with partial=true is re-sent (same seq, same message_id, growing text)
// via WS `transcript_appended` until partial=false. Clients replace by seq. It closes when its text is
// complete, not when the next entry follows; one left open by a daemon that was killed closes at the next start.
// `thinking` entries stream the same way (same seq, growing `text`, `partial` true until the block closes).
// `text` may be empty: current Claude Code often withholds the reasoning text, and `redacted_thinking`
// carries none. Signatures / redacted payloads are never stored or sent. `duration_ms` (omitted while
// partial) is how long the block was open, measured by the daemon. A thinking entry closes when assistant
// text, a tool call, the end of the block or the turn end follows. Clients should tolerate unknown `type`s.
// A turn is "in flight" while the task's `agent_state` is `running`; there is no separate "thinking" state on
// the wire, clients derive the live indicator from `agent_state` + the last transcript entry.

// PendingPermission
{ "id": "01J...", "task_id": "...", "session_id": "...", "tool": "Bash", "input": {...}, "requested_at": "..." }

// InboxItem (see /api/inbox)
{ "id": "...", "kind": "permission|turn_finished|error|pr_activity|review_request|watching",
  "task_id": "...|null", "permission_id": "...|null", "title": "...", "since": "...", "snoozed_until": null }
// PR review_request items carry task_id when a live task is linked to the PR; a task item may carry
// pr + reason "review_requested" instead of a separate PR row (docs/api-m3.md "Dedupe against tasks").

// TurnRecord
{ "n": 3, "task_id": "...", "session_id": "...|null", "snapshot_ref": "<commit sha>|null",
  "summary": "...|null", "files_touched": ["src/a.rs"],
  "usage": { "input_tokens": 0, "output_tokens": 0, "cache_read_tokens": 0, "cache_creation_tokens": 0, "cost_usd": 0.0 },
  "created_at": "...",
  "prompt": "first line of the user message that started the turn|omitted",
  "stats": { "files": 2, "additions": 10, "deletions": 3 },   // omitted for turns recorded before this field existed
  "rewound": true }   // the conversation was rewound past this turn (snapshot kept); omitted when false
```

## Config reload

`POST /api/config/reload` re-reads the config file the daemon started with (`OROCHI_CONFIG` / default path), validates it and swaps it in, rebuilds the notification hub and reloads rules. `200 -> { "applied": true, "restart_required": ["bind", ...] }`; `restart_required` names changed fields that only take effect after a restart (see docs/configuration.md "Reloading"). A parse or validation error returns `400` and the running config is kept. SIGHUP does the same.

`GET /api/config/pr_commands` -> `{ "review": "Review this PR", "re_review": "...", "respond": "...", "ci_finished": "...", "conflicts": "...", "defaults": { same five keys }, "path": "/home/me/.config/orochi/config.toml" | null }`: the running `[pr_commands]` values (docs/configuration.md), their defaults, and the file a `PUT` edits.

`PUT /api/config/pr_commands` with any of `{ "review", "re_review", "respond", "ci_finished", "conflicts" }` (strings; other keys are `400`) sets those keys under `[pr_commands]` in the config file, keeping everything else in it (comments, order, other keys; the table is created when missing; the file keeps its permissions, a new file is `0600`), then reloads the config like `POST /api/config/reload`. Values are trimmed; `{{...}}` or a newline is `400`, as is an empty body. `""` turns a built-in rule off (`review`: back to the default). `409` when the daemon has no config file path. A reload error restores the old file and returns that error. `200 ->` the `GET` shape plus `restart_required`.

## Client sessions and scopes

Clients on the daemon's host use the Unix socket as the Local credential and need no token (`orochi session new` itself included). Every client that needs HTTP/TCP, and every other machine, holds a **client session token**: 64 hex characters minted by the daemon, kept only in daemon memory (the registry is keyed by the SHA-256 of the token, and nothing is written to disk), so it dies on a daemon restart or when revoked (`401`; the client mints a new one). A session token is accepted on `/api/*` (Bearer header, `?token=` on the WebSockets `/api/events` and `/api/tasks/:id/terminal` only, TCP and Unix socket); `/internal/*` takes the agent token only (not Local, not a session). Each client name keeps at most 8 sessions; minting a 9th drops that client's oldest. `last_seen_at` is refreshed on use, at most once a minute.

**Login codes** (what `orochi open` puts in its URL instead of a token): `POST /api/login-codes` `{client}` (Local or a `full` session; `403` for `mobile`) -> `201 {code, client, expires_in: 60}`. `POST /api/login` `{code}` needs no token: a live, unused code becomes a `full` session for that client -> `201 {id, client, scope, created_at, token}`; a used, expired or unknown code is `401`. Each code works once. A pending code dies with the session that asked for it (revoked by id or client name, or dropped by the per-client cap), and revoking a client name also drops pending codes that would sign that client in.

**Host check and security headers.** The TCP listener answers only requests whose `Host` is a loopback name (`127.0.0.1`, `localhost`, `[::1]`, any port), an IP literal, the `bind` host, or one of `allowed_hosts` in the config; any other name is `421` (a DNS-rebinding guard, which only a name can get past; the Unix socket is exempt). The web client's pages and assets carry `Content-Security-Policy` (scripts only from the daemon plus the hashed inline theme script, no framing, no form posts, connections only to the page's own origin and WebSockets), `X-Content-Type-Options: nosniff` and `Referrer-Policy: no-referrer`.

Client names match `^[A-Za-z0-9._@-]{1,64}$` (else `400`). Scopes: `full` (default; everything except `/internal/*`) and `mobile` (below).

### `POST /api/client-sessions`  (Local only)
Body `{ "client": "ios", "scope": "mobile" }` (`scope` defaults to `full`). `201 -> { "id", "client", "scope", "created_at", "token" }`. The token is shown only here. Only the token-free Unix socket (`orochi session new`, the Mac app) may mint; a session token gets `403`, so a leaked token cannot mint itself a longer-lived replacement.

### `GET /api/client-sessions`  (full scope)
`200 -> [ { "id", "client", "scope", "created_at", "last_seen_at" } ]`, newest first, never the token.

### `DELETE /api/client-sessions/:id` and `DELETE /api/client-sessions?client=<name>`  (full scope)
`200 -> { "revoked": N }` (by id: `1`, or `404` for an unknown id; by client: the number revoked, `400` without `client`). Revoking closes the session's open `/api/events` WebSockets at once.

### `GET /api/whoami`  (any valid credential)
`200 -> { "client": null | "ios", "scope": "full" | "mobile", "credential": "local" | "session" }`.

### Mobile scope
A `mobile` client can read everything and create tasks, prompt agents, comment, archive and so on, but every agent it starts or prompts runs under the auto-mode classifier, never under its own approvals. Refusals are `403` with the usual error body (`code` `forbidden`) and the message `not allowed for a mobile client (<what>)`:

- `POST /api/tasks/:id/shell`, `POST /api/tasks/:id/shell/:run_id/kill`, `GET /api/tasks/:id/attach`, `GET /api/tasks/:id/terminal`, `POST /api/permissions/:id` on any tool but `AskUserQuestion` (`GET /api/permissions` is fine), every `/internal/*` route, repo add/remove/discover/move, `POST /api/rules/reload`, `PATCH /api/rules/:name`, `POST /api/config/reload`, `PUT /api/config/pr_commands`, `POST /api/worktrees/prune` (with or without `dry_run`), `POST /api/shutdown`, `POST|DELETE /api/drain`, and all `/api/client-sessions*`.
- `POST /api/tasks` and `POST /api/prs/:forge/:owner/:repo/:number/task` store `permission_mode = "auto"` on the task (omitted means `auto`); a request naming any other mode is `403`.
- An `AskUserQuestion` permission can be answered (`{"decision": "allow", "answers": {...}}`) or skipped (`{"decision": "deny"}`); a plain `allow` without `answers` is `403`. An unknown id is `404` as for any caller.
- `PATCH /api/tasks/:id` with a `permission_mode` field is `403`; `title`, `model` and `effort` are fine.
- Sending a prompt or waking an agent (`POST /api/tasks/:id/messages`, `.../messages/:seq/steer`, `.../comments/send`) on a task whose effective permission mode is not `auto` or `plan` (so also `bypassPermissions`, `acceptEdits`, `default`; a task with no mode of its own follows the configured default) is `403`.
- `POST /api/tasks/:id/archive` and `/done` with `force` or `branch=delete`, `DELETE /api/tasks/:id` (a `dry_run=true` preview is fine), and `POST /api/tasks/:id/rewind` with `restore` `both` (the default) or `code` are `403`: they destroy unsaved work, branches or files. A rewind with `restore: "conversation"` is allowed, as is `POST /api/tasks/archive_done` (it never forces or deletes branches). Do those from the host.
- `POST /api/codex/auth/login` is `403` too (same reason); `GET /api/codex/auth` and `DELETE /api/codex/auth/login` are fine.
- `POST /api/bazel-pool/install` is `403`: it installs software on the host.
- `POST /api/claude/auth/login` and `/login/code` are `403`: they could sign the host's `claude` in to another account. `GET /api/claude/auth` and `DELETE /api/claude/auth/login` (cancel) are fine.
- Prompt text (a new task's `prompt`, a PR task's `prompt` or the `[pr_commands]` default used without one, a message's `text`) whose first non-space character is `!`, or that starts with a Claude TUI built-in that edits permissions, tools or config or opens an editor (`/permissions`, `/allowed-tools`, `/hooks`, `/mcp`, `/config`, `/settings`, `/memory`, `/add-dir`, `/agents`, `/plugin(s)`, `/sandbox`, `/statusline`, `/ide`, `/login`, `/logout`, `/terminal-setup`, `/install-github-app`), is `403`: a `claude-tmux` task types prompts into Claude's TUI, where `!` runs a bash-mode command with no permission check. Other slash commands (`/review-pr`, `/compact`, ...) are fine.
- `GET /api/options` lists only `auto` under `permission_modes` and shows `auto` as the default for every kind.

## Health

### `GET /api/health` (no auth)
`200` -> `{ "ok": true, "version": "0.1.0", "pid": 1234 }` (`pid`: the daemon process, so `orochi stop` can tell the daemon it stopped from one a supervisor started again; older daemons omit it).

### `POST /api/shutdown`  (`orochi stop`)
Graceful stop, same as SIGTERM (sessions are shut down, sockets closed, `<data_dir>/daemon.pid` removed). Empty body. `202 -> { "ok": true, "pid": 1234 }`; the reply is sent before the daemon exits. While running, the daemon writes its pid to `<data_dir>/daemon.pid`; `orochi stop` falls back to SIGTERM on that pid when the API does not answer. `orochi stop` only ever signals the process it looked at first (same pid and start time, an `orochi daemon` command line), never a pid that has exited. When the daemon runs as the launchd agent / systemd user unit of `orochi service install`, `orochi stop` does not call this endpoint: it drains, then stops the service (`launchctl bootout gui/<uid>/dev.orochi.daemon`, `systemctl --user stop orochi.service`; both send SIGTERM) so `KeepAlive` does not start a new daemon; `orochi start` loads it again.

### `GET /api/subwork/running`  (`orochi drain`)
Every running subagent / background job across tasks, so a restart can wait for them (a restart kills the claude processes and with them their sub-work). `200 -> { "items": [ { "task_id", "task_title", "kind": "subagent"|"background", "id", "label", "detail"?, "started_at" } ] }`, oldest first; empty when nothing runs. Tasks whose latest session uses the tmux backend are left out: those sessions outlive the daemon, so their sub-work is not at risk. `orochi drain [--max-wait <secs>]` polls this until empty (default cap 600s); `orochi stop` / `orochi daemon --stop` drain first unless given `--now`. An older daemon answers `404`.

### `GET|POST|DELETE /api/drain`  (a restart is pending)
The daemon's *draining* state: an in-memory flag (not persisted; a restart clears it) that tells agents a restart is coming and keeps them from starting work it would kill.
- `GET -> { "draining": bool, "since": ts|null, "reason"?: string, "running": n }`; `running` is the count of running sub-work, as in `/api/subwork/running`.
- `POST { "reason"?: string }` (body optional) turns it on; idempotent (a second call changes nothing and returns the same body as `GET`). Turning it on also steers every task whose stream-json turn is running: a `steered` user message asks the agent not to start new subagents / background jobs, to let running ones finish and to end its turn. Idle sessions are not woken (the hook below covers them if they wake up); `claude-tmux` sessions are skipped (they survive restarts). The steered task ids are written to `<data_dir>/drain-steered.json`.
- `DELETE` turns it off (same body as `GET`). Steered tasks (not done/archived) are told the restart was cancelled, and messages held back meanwhile are delivered.
- An older daemon answers `404`.
- Event: `{ "type": "drain_status", "status": { "draining", "since", "reason"?, "running" } }` on every on/off change (`running` is the count at that moment; clients poll `GET` to keep it fresh while draining).

While draining:
- **Hook.** Stream-json sessions run `orochi hook-pre-tool-use --session <id> --daemon <url> --token-file <data_dir>/run/<session>.token` as a Claude `PreToolUse` hook (matcher `Task|Agent|Bash`; not installed for `claude-tmux`). For `Task`/`Agent`, and `Bash` with `tool_input.run_in_background == true`, it asks `GET /internal/drain` (agent token ok; `{ "draining": bool }`) and, if draining, prints `{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"orochi is restarting soon: ..."}}`. It fails open: daemon unreachable, slow (1s timeout), or bad JSON means allow (exit 0, no output).
- **Held messages.** Messages orochi sends on its own (rule `wake_task` firings) do not start turns: they are recorded as `queued` (also for an idle session) and delivered when the drain is turned off, or after the restart. A message a user sends explicitly (`POST /api/tasks/:id/messages`) to an idle session still starts its turn; sent while a turn runs it queues as usual, and queued messages are not delivered at turn end while draining (use "steer now" to push one through).
- **Restart.** On a clean shutdown held (`queued`) messages stay queued in the transcript and `recover` delivers them after the restart (after a crash they are withdrawn). Steered agents that ended their turn are sent "orochi restarted as planned. Continue where you left off..." (not those continued anyway, nor those told what the restart killed).

`orochi drain` calls `POST /api/drain` first (`reason` `orochi drain` / `orochi stop`), then polls as above. It leaves the daemon draining on success and after the cap (the restart follows); Ctrl-C turns it off, and `orochi drain --cancel` turns it off explicitly. A `404` from `POST` (older daemon) falls back to plain polling.

### `GET /api/keys`, `POST /api/keys/unlock`  (ssh keys the daemon holds)
The key files the daemon uses: octobot `key_file`s (`docs/api-m4.md`) and the `[ssh_agent]` key (docs/configuration.md). Each file is loaded once and shared by everything that names it. An encrypted key waits `locked` until a client sends its passphrase; the decrypted key stays in daemon memory only (never written or logged), so after a restart it is `locked` again.
- `GET /api/keys` -> `KeyStatus[]`: `{ "key_file": string (as configured; the id below), "state": "locked"|"unlocked"|"unusable", "error"?: string (why unusable: missing, unreadable, permissions too open, not an OpenSSH key), "public_key"?: string (OpenSSH line, also while locked), "fingerprint"?: "SHA256:...", "used_by": ["ssh_agent", "octobot:<forge>"], "since": ts }`.
- `POST /api/keys/unlock { "key_file", "passphrase" }` decrypts a `locked` key (a slow KDF, well under a second) and everything waiting on it continues -> `200 KeyStatus` (`unlocked`). Errors: `400` for an empty or wrong passphrase (`"wrong passphrase"`; it stays `locked`, try again) or a file that became unusable; `404` for a key no config names; `409` when it is not `locked`. Mobile clients get `403`: the endpoint would let a phone guess the passphrase of an ssh key.
- Event: `{ "type": "key_status", "key": KeyStatus }` when a key is loaded, changes state, gains or loses a user.
- An older daemon answers `404`.

### `GET /api/claude/auth`, `POST|DELETE /api/claude/auth/login`, `POST /api/claude/auth/login/code`  (sign the host's `claude` in remotely)
Read the daemon host's Claude Code login and renew it from any client, so an expired login can be fixed without being at the machine.
- `GET /api/claude/auth[?refresh=true]` -> `ClaudeAuthStatus`: `{ "logged_in": bool, "auth_method": "claude.ai"|"console"|"none"|..., "email"?: string, "login_expires_at"?: string, "expired": bool, "checked_at": ts, "error"?: string, "rejected"?: string, "login": ClaudeLoginFlow|null }`. Read from `claude auth status --json` (with the agents' environment) and cached for a minute unless `refresh`. `error` is set (and `logged_in` false) when `claude` could not be run or its output not parsed. `rejected` is set (and `logged_in` false) when the stored login is not usable even though `claude auth status` reports it as signed in: an agent turn failed to authenticate since the last sign-in (`claude`'s message; a subscription login past its time limit still reads as signed in). `expired` is true once `login_expires_at` has passed: the login cannot be renewed and needs a new sign-in, but agents may keep working on its last access token, so `logged_in` stays true until one is refused (older daemons omit `expired` and report such a login as `rejected`). `rejected` clears when a login flow succeeds or the host is signed in again some other way (a different `login_expires_at`).
- An agent turn failing to authenticate (`Failed to authenticate: ...`, `OAuth token has expired`, `Please run /login`, ...) also starts a login flow on its own (`--console` if the login was a Console one), as if `POST /api/claude/auth/login` had been called, unless a flow is already running or one was started that way in the last 2 minutes. Clients see it through the `claude_auth` event and only need to open the URL and post the code.
- `ClaudeLoginFlow`: `{ "id", "state": "starting"|"awaiting_code"|"verifying"|"succeeded"|"failed", "url"?: string, "message"?: string, "console": bool, "started_at": ts }`.
- `POST /api/claude/auth/login { "console"?: bool }` (body optional) runs `claude auth login [--console]` with piped stdio and `BROWSER=true`, so nothing opens on the host. Any flow already running is killed and replaced. Waits (up to 30s) for `claude` to print its sign-in URL, then answers `200 -> ClaudeAuthStatus` with `login.state` `awaiting_code` and `login.url`. If `claude` fails first, the state is `failed` and `message` says why. If it cannot be started, the answer is `500`. Open the URL in any browser, sign in and authorize; the page after that shows the code (`<code>#<state>`). A six-digit code shown before that (on the page the emailed sign-in link opens) only signs the browser in and is entered there.
- `POST /api/claude/auth/login/code { "code", "id"? }` writes the code to the waiting `claude` and waits (up to 60s) for it to finish, then reads the status again. `200 -> ClaudeAuthStatus` with `login.state` `succeeded` (and `logged_in` true) or `failed` (`message` is `claude`'s error, e.g. a rejected code; start a new flow to try again). Errors: `400` for an empty code, one with spaces / control characters, or one without the `#` that joins its two halves (`claude` would keep waiting on such a code; an all-digit one gets a message that it belongs in the browser); `404` when there is no flow; `409` when `id` is not the current flow or the flow is not `awaiting_code`.
- `DELETE /api/claude/auth/login` kills the flow (if any) and forgets it -> `ClaudeAuthStatus` with `login: null`.

### `GET /api/codex/auth`, `POST|DELETE /api/codex/auth/login`  (sign the host's `codex` in remotely)
- `GET /api/codex/auth[?refresh=true]` -> `CodexAuthStatus`: `{ "available": bool, "logged_in": bool, "auth_method"?: "chatgpt"|"api_key"|..., "email"?, "plan"?: "plus"|"pro"|..., "checked_at": ts, "error"?: string, "login": CodexLoginFlow|null }`. Read with `account/read` from a throwaway `codex app-server` (so it needs no model call and costs nothing) and cached for a minute unless `refresh`. `available` is false when no `codex` binary was found (`codex_bin`); then `logged_in` is false and there is nothing to sign in to. `error` is set when the status could not be read.
- `POST /api/codex/auth/login { "method"?: "device_code"|"browser" }` (body optional; default `device_code`) starts `account/login/start` on a `codex app-server` the daemon keeps alive for the sign-in, replacing a flow already running, and answers `200 -> CodexAuthStatus` once Codex returned the URL: `login: { "id", "state": "starting"|"awaiting_sign_in"|"succeeded"|"failed", "url"?, "user_code"?, "message"?, "method", "started_at" }`. `device_code` (`chatgptDeviceCode`): open `url` in any browser, on any device, and enter `user_code`. `browser` (`chatgpt`): `url` is Codex's authorize URL whose redirect lands on the daemon host's own localhost, so the browser must run on the host. There is no code to post back: Codex reports `account/login/completed` itself, the flow becomes `succeeded` (or `failed` with Codex's `message`, or after 15 minutes without an answer), the account is read again and the model list refreshed (a login is what unlocks `model/list`). Every change is a `codex_auth` event. `404` when codex is not available, `400` for another `method`, `500` when Codex could not start the sign-in.
- `DELETE /api/codex/auth/login` ends the flow (`account/login/cancel`) and forgets it -> `CodexAuthStatus` with `login: null`.
- Flows live in memory only (a restart drops them) and are killed after 15 minutes. A finished flow stays in `login` until it is cancelled or replaced. Mobile clients may read the status and cancel a flow, but starting one and posting the code are `403` (see Mobile scope).
- Event: `{ "type": "claude_auth", "status": ClaudeAuthStatus }` when a flow starts, changes state or is cancelled.
- An older daemon answers `404`.

### `GET /api/bazel-pool`, `POST /api/bazel-pool/install`  (the shared Bazel pool)
The shared Bazel pool (`docs/build-resources.md`): one local REAPI executor per host that tasks build through (except in repos with `[bazel] pool = false` in `.orochi/repo.toml`) (configuration.md, "Bazel pool").
- `GET /api/bazel-pool[?refresh=true]` -> `BazelPoolStatus`: `{ "mode": "off"|"local"|"remote", "state": "off"|"not_installed"|"idle"|"starting"|"running"|"failed"|"installing", "executor"?: string, "endpoint"?: string, "slots": int, "repos": [repo_id], "message"?: string, "install_version": string }`. `executor` is the binary in use (local mode, when found); `endpoint` is what Bazel connects to (`grpc://127.0.0.1:<port>` locally, else the configured URL); `repos` are the repos that use the pool; `message` says why it failed (with the end of the executor's log) or what an install is doing; `install_version` is the release `orochi install` fetches. `idle`: installed, not started yet (it starts when a task of an enabled repo first needs it). `failed` is retried with backoff. `refresh=true` also publishes the status as an event (`orochi install` uses it).
- `POST /api/bazel-pool/install` (no body) downloads the pinned prebuilt executor into `<data_dir>/bin`, as `orochi install` does, and answers `200 -> BazelPoolStatus`; `500` with the reason when the download or checksum check fails (nothing is installed then). `403` for a mobile client.
- Event: `{ "type": "bazel_pool", "status": BazelPoolStatus }` when the state changes, an install starts or ends, or a repo is first seen to use the pool.
- An older daemon answers `404`.

### `GET /api/builds`  (the memory gate)
Builds that asked the daemon's memory gate before starting (`docs/build-resources.md`, part 4; configuration.md, "Per-session limits"). Task sessions' `cargo`, `make`, `ninja` and `bazel` shims run builds through `orochi gate`, which talks to the daemon over `<data_dir>/gate.sock` (a line protocol internal to orochi, not part of this API).
- `GET /api/builds` -> `BuildsStatus`: `{ "enabled": bool, "builds": BuildInfo[], "total_memory_bytes": int, "available_memory_bytes": int, "reserved_memory_bytes": int, "keep_free_memory_bytes": int, "pressure": "normal"|"warn"|"critical" }`. `enabled` is whether the gate is on (`[limits] gate`) and serving. Memory is the host's now (Linux: `MemAvailable` and PSI; macOS: the kernel's memory-status level). `reserved_memory_bytes` is what running builds are still expected to grow by and `keep_free_memory_bytes` is `[limits] gate_free_memory`: a waiting build starts once its estimate fits in what is available beyond both.
- `BuildInfo`: `{ "id": int, "task_id"?: id, "tool": "cargo"|"make"|"ninja"|"bazel", "command": string (shortened), "state": "queued"|"running"|"paused", "memory_bytes": int (its process tree's memory now), "estimate_bytes"?: int (expected peak, the median of earlier runs of the same command in the repo, at most half of RAM), "queued_at": ts, "started_at"?: ts }`. `queued`: waiting for memory; `paused`: stopped under critical memory pressure until it eases. A build leaves the list when it ends.
- Event: `{ "type": "builds", "status": BuildsStatus }` when a build is queued, starts, is paused or continued, or ends, and every 5 s while one waits or is paused.
- An older daemon answers `404`.

## Repos

Wherever a `Repo` or its remote URL appears (responses, events, error messages, audit records), credentials in the URL are left out: the userinfo of `http(s)` and other URLs, and only the password of an `ssh://` one (`git@host:path` is unchanged). The daemon keeps the URL as given, so git still uses them (it is also in the clone's `.bare/config`, which agents can read).

### `GET /api/repos`
`200` -> `Repo[]`; a repo still cloning (or whose clone failed) carries `clone` (progress from memory, just `state` + `error` after a daemon restart).

### `POST /api/repos`  -- add by remote URL (bare clone + pool, in the background)
Request: `{ "remote_url": "git@github.com:owner/repo.git", "pool_size": 3 }` (`pool_size` optional; default from config; more than 64 is `400`, and a larger configured or discovered value counts as 64).
Validates, inserts the repo row at once and returns; the daemon then clones bare into `<repos_root>/<repo>/.bare` (`<repo>-<owner>` / `<repo>-<owner>-<host>` on a name clash; with config `repos_layout = "host"`: `<repos_root>/<host>/<owner>/<repo>`; see configuration.md), writes the `.git` pointer file and creates `pool_size` worktree slots under `wt/00..` in a detached task (a client disconnect does not cancel it; a daemon restart restarts it). Progress arrives as `repo_clone_progress`; the end as `repo_updated` (ready: `clone` absent, real `default_branch`, slots exist; or failed: `clone.state = failed` with `clone.error`) plus a `notification` ("Repo ready: <full_name>" / "Repo clone failed: ..."; route `#/inbox`). Tasks may be created meanwhile and wait (`starting = clone`).
`202` -> `{ "repo": Repo, "slots": [] }` with `repo.clone.state = "cloning"`. `409` if the remote is already registered and not failed. If it is registered with a *failed* clone, the clone is retried (same repo id, `clone` reset to cloning) and the answer is `202` with that repo. The URL as clients see it (without credentials) names the same repo and retries with the stored one. `400` on unparseable URL.
An empty remote (no commits) clones too: the clone gets a local empty root commit to start work from, and nothing is pushed.
A partial directory (no `.orochi/repo.toml`) left by an interrupted clone is removed before cloning; a complete layout on disk without a row is `409` (use discover).

### `DELETE /api/repos/:id`  -- unregister a repo
Query: `force=true` (also delete the repo's archived tasks), `delete_files=true` (also delete the clone directory). `orochi repo remove <name> [--force] [--delete-files]` calls it.
- `409` while the repo is cloning, and while any of its tasks is not archived ("archive or delete them first").
- `409` when it has archived tasks and `force` is not set (they would be deleted with it: tasks cascade with their repo).
- `400` with `delete_files` when the clone directory is not inside `repos_root` (nothing is deleted).
Removes the row (slots and, with `force`, the archived tasks with their transcripts go with it; `task_removed` per task), publishes `repo_removed` + `inbox_changed`, then deletes the files if asked; the answer comes after that. A client disconnect does not stop it. The clone on disk is kept by default (`orochi repo add` or `POST /api/repos/discover` can register it again); a failed clone's partial directory is always cleaned up. Mirrored PRs of the repo stay (they belong to the forge). `204`. `404` for an unknown id.

### `POST /api/repos/:id/rename`  -- the repo's remote has a new URL
Request: `{ "remote_url": "git@github.com:owner/new-name.git" }`. For a remote that was renamed, transferred or moved to another host. `orochi repo rename <name> <git-url>` calls it.
Checks that the new remote answers (`git ls-remote`, at most 30 s), points `origin` of the bare repo (so of every worktree) at it and sets `remote_url`, `name` and `full_name` from it. The repo id, tasks, worktrees, running sessions and the clone's directory are untouched; `POST /api/repos/:id/move` without a `path` then moves the directory to where the new name puts it. The tasks' links to PRs of the repo follow the new name; the PR mirror fills in under it with the next poll.
`200` -> `Repo`. The current URL (also as shown, without credentials) changes nothing. A URL given without credentials does not keep the old one's. Events: `repo_updated`, `task_updated` for each of the repo's tasks, `inbox_changed`. Audit: `repo_renamed` (`{from, to}`).
- `400`: empty or unparseable URL, an excluded owner, or the remote cannot be read (nothing is changed).
- `409`: the repo is cloning (or its clone failed), another repo has that URL, or the clone is missing from disk. `404` unknown id.

### `POST /api/repos/:id/prune-branches[?dry_run=true]`  -- delete stale local branches
Deletes the repo's local branches that lose no commit by going: merged into `origin/<default>` (contained in it; for archived tasks' branches also the squash/cherry-pick check of archive), or `pushed` (every commit on it is on some `origin/*` ref or fetched PR head, like the copy of every remote branch a `git clone --bare` used to leave behind). Never the default branch, a branch checked out in any worktree, or the branch of a task that is not archived; a pushed but unmerged branch of an archived task stays too (it was kept on archive). Purely local, like archive's cleanup. The hourly retention sweep runs it for every ready repo unless `prune_stale_branches = false` (configuration.md). `orochi repo prune-branches <repo> [--dry-run]` calls it.
`200` -> `{ "repo_id", "dry_run": bool, "branches": [{ "name", "kind": "merged" | "pushed", "reason" }] }` (deleted, or with `dry_run` would be). `404` unknown repo, `409` while it is cloning. Audit: `branches_pruned` (`{repo_id, count}`, not for a dry run or when nothing goes).

New clones keep only the default branch as a local branch: `git clone --bare` maps every remote branch to `refs/heads/*`, so right after the first fetch (which fills `refs/remotes/origin/*`) the others are deleted.

### `POST /api/worktrees/prune[?dry_run=true]`  -- free disk space: remove unused worktrees
Removes every unused worktree slot of every ready repo: `free` slots no task leases (`leased` and `dirty` slots, and `wt/main`, are never touched), with whatever they hold besides the checkout (build output such as `target/` or `node_modules/`). Their rows go at once and the directories are moved to `wt/.trash` and deleted in the background, like the pool trim. Anything already in `wt/.trash` (left by an interrupted deletion) is deleted too. The pool grows again when a task needs a slot. A repo with a task waiting for a slot, or whose clone is missing from disk, is skipped. The web client offers it in the command palette ("Free disk space: remove unused worktrees…") after a dry run.
`200` -> `{ "dry_run": bool, "bytes": n, "repos": [{ "repo_id", "name", "slots": ["03", ...], "trash": n, "bytes": n }] }` (only repos with something to remove; `bytes`: size on disk measured before removal; `trash`: leftover directories in `wt/.trash`). Audit: `worktrees_pruned` (`{slots, bytes}`, not for a dry run).

### `POST /api/repos/:id/move`  -- move a repo's clone to another directory
Request (body optional): `{ "path"?: "/abs/dir", "force"?: false, "dry_run"?: false }`. Without `path` the target is where the current `repos_layout` puts the repo (flat: `<repos_root>/<repo>`, `<repo>-<owner>` / `<repo>-<owner>-<host>` when another repo or any directory already has that name; the repo's own directory counts as free). `~/` is expanded. `orochi repo move <name> [<path>] [--all] [--dry-run] [--force]` calls it.
`200` -> `RepoMove { "repo": Repo, "from": path, "to": path, "moved": bool, "dry_run": bool, "claude_projects_moved": n, "warnings": [string] }`. `moved: false` for a dry run and when the repo already is at the target (nothing changes; then `to` equals `from`). `orochi repo move --all [--dry-run]` dry-runs every ready repo, skips (and reports) those refused, then moves the rest one by one and stops at the first failure.
- `400`: `path` not absolute, containing `..`, not strictly inside `repos_root`, or inside the repo itself; the target is on another filesystem than the repo (`st_dev` of the repo directory vs. the target's nearest existing ancestor; checked before anything is touched, also by a dry run: orochi only renames, it never copies a repo); the parent cannot be created; the rename fails. Only the destination must be inside `repos_root`: a repo left outside it by a changed `repos_root` can be moved in (without `path`: to its place under the new root).
- `409`: the repo is cloning (or its clone failed); the target exists and is not an empty directory; the target overlaps another repo's directory; a task of the repo has a session at work (turn running, queued input held, sub-work running, a permission pending) or is still starting (the message lists the tasks); slots are leased by plain `claude` sessions (`WorktreeCreate` hook) and `force` is not set (with `force` they move anyway and those sessions keep their old cwd until restarted); another worktree operation is in progress (try again). `404` unknown id.
- Idle session processes of the repo's tasks are reaped first (as by the idle reap; state stays resumable) and resume in the new place on their next message. Tasks with leased slots need nothing else: their slot paths move with the repo.

What it does: renames the directory, runs `git worktree repair <new paths>` in the bare repo for every registered worktree (slots, `wt/main`), then updates `repos.root_path`, `repos.bare_path` and every `slots.path` of the repo in one transaction. Claude Code keeps session history per working directory (`<claude config dir>/projects/<cwd with every non-alphanumeric character as ->`), so each such directory of the clone root and its worktrees is renamed to the new slug (merged when the new one exists, `memory/` included; a file that differs on both sides stays in the old one; best effort, problems land in `warnings`) so `--resume` keeps working. The worktree hooks in `.claude/settings.local.json` hold no repo paths and are rewritten as is. When the worktree repair or the database update fails the directory is moved back (`500` saying what happened). Events: `repo_updated`, then `task_updated` for each of the repo's tasks.

### `POST /api/repos/discover`
Scan `repos_root` for existing bare layouts (`.bare/` or bare repos), import them and adopt slots via `git worktree list`. Both layouts are found: `<host>/<owner>/<repo>` (named from the path) and flat `<dir>` (named from the bare repo's `origin` URL; skipped when it has none that parses).
Request: `{ "path": "/optional/override/root" }` (body may be `{}`).
`200` -> `{ "imported": Repo[], "already_known": 2 }`

**A clone that is missing from disk** (moved away by hand, on a volume that is not mounted): orochi keeps every record of its tasks and slots. Messages, a plain finish/archive and anything else that needs the clone answer `409` ("the repo folder ... is missing") until it is back at the same path; then the tasks go on in their worktrees. `force` still finishes a task, which gives up its slot. A single worktree deleted from an existing clone is replaced by a new one on the task's branch.

### `GET /api/repos/:id/slots`
`200` -> `Slot[]`

## Tasks

### `GET /api/tasks?include_done=false&archived=&repo_id=&turn=`
Query params optional. Default hides done tasks and archived tasks (an archived task is always done; since migration 0012 every done task is archived). `include_done=true` adds done, not archived tasks (none in practice). `archived=true` (or `only`) lists only archived tasks; `archived=all` lists archived and not archived (and implies `include_done`); anything else is `400`. Sorted by `updated_at` desc.
`200` -> `TaskView[]`

### `POST /api/tasks`
Request:
```json
{ "repo_id": "01J...", "title": "optional; derived from prompt if absent", "prompt": "Fix the flaky test in ...", "kind": "work", "harness": "claude-tmux",
  "permission_mode": "auto", "model": "sonnet", "effort": "high", "worktree": false }
```
`attachments` (optional) are files for the first message: ids from `POST /api/attachments` (see "Attachments"); an unknown id is `400` and creates nothing.
`permission_mode`, `model` and `effort` are optional per-task Claude settings (see "Task settings" below); absent = use the config defaults. `400` for an unknown mode/effort, a blank model, or `bypassPermissions` while the config lacks `allow_bypass_permissions = true`.
`harness` is optional: `claude` (headless stream-json, the default) or `claude-tmux` (interactive claude in a tmux session you can `orochi attach` to). When absent the harness is resolved at session start: `.orochi/repo.toml` `default_harness`, then the config's `harnesses.<kind>`, then `default_harness`, then `claude`. The task echoes the explicit choice as `harness`. `400` for an unknown name, or for `claude-tmux` when `tmux` is not installed (a `claude-tmux` default chosen by config instead fails the task start with a `could not start task: tmux not found ...` system note).
Daemon creates the task, starts a session and sends `prompt` as the first user message. Returns immediately after the task row exists; progress arrives via WS.
Where it starts: a plain task starts at the **clone root** (`<repos_root>/<repo>`, which holds `.bare/` and `wt/`; it is not a worktree) with no slot, branch or base commit; `wt/main` is a shared checkout of the default branch, fast-forwarded from origin when clean, for reading: at each start and, while a task works at the clone root, at the start of a turn when the last refresh is over 3 minutes old. The agent takes a worktree itself with Claude Code's `EnterWorktree` tool (see `POST /internal/enter-worktree`). Review and PR tasks (`kind: "review"` or `pr_number` set), and tasks created with `worktree: true`, lease a slot up front (OpenAI-model tasks do not: they call the `enter_worktree` MCP tool) and prepare their branch. A slot is never waited for: when every slot is taken the pool grows by one (`wt/NN`), and free slots beyond `max(pool_size, 2 × leased)` are removed again later (the directory is moved to `wt/.trash` at once and deleted in the background).
`201` -> `TaskView`

### `GET /api/tasks/:id`
`200` -> `TaskView`. `404` if unknown.

### Task settings: `PATCH /api/tasks/:id`, `GET /api/options`
`TaskView` carries the task's own choices (`permission_mode`, `model`, `effort`; each omitted when unset) and `effective`: what the task actually runs with and where each value came from.
```json
"effective": {
  "permission_mode": { "value": "auto",   "source": "task" },
  "model":           { "value": "sonnet", "source": "global" },
  "effort":          { "value": null,     "source": "default" }
}
```
Resolution order, first set wins: `task`, `kind` (config `permission_modes.<kind>` / `efforts.<kind>`), `global` (`permission_mode`, `model`, `effort`), then `default` = claude's own choice (`value: null` for model and effort). A task left on the default model is pinned when its first session starts: the model claude reports in `init` is stored as the task's `model` (source `task`, `task_updated`), so it is named everywhere and later sessions resume with it even if claude's default changes. Clearing it (`"model": null`) pins again at the next session start. Effort is pinned the same way (`"effort": null` re-pins) from the level claude was running with. Neither harness gets it from the wire (stream-json `init` carries none), so both read it from claude's own session transcript (`<claude config dir>/projects/<cwd slug>/<session id>.jsonl`, the latest assistant entry's `effort`): `claude-tmux` while tailing it, stream-json once after the first turn ends (best effort; if the file or field is missing the effort stays `default`). Permission modes: `manual` (alias `default`, normalised to `manual`), `acceptEdits`, `plan`, `auto`, `dontAsk`, `bypassPermissions`. Efforts: `low`, `medium`, `high`, `xhigh`, `max`. A model is an alias (`fable`, `opus`, `sonnet`, `haiku`) or any full model name (trimmed, no spaces).

`TaskView` also carries `harness` (the harness its sessions run under) and `capabilities` (that harness's `HarnessCapabilities`, same shape as in `harness_capabilities` above), both omitted when the harness is not registered in the daemon. The harness is derived from the model: `gpt-*`, `o<digit>*` and `codex-*` are OpenAI models and run under `codex`; everything else (aliases, `claude-*`) runs under Claude (`claude`, or `claude-tmux` per the usual harness settings). Starting a session of an OpenAI model while no `codex` harness is registered ends in an errored session with the note "the codex harness is not available in this daemon". Clients should hide what `capabilities` lacks.

`PATCH /api/tasks/:id` body: any of `title`, `permission_mode`, `model`, `effort`. `base_branch` picks the branch the task's diff is against (`"feature/x"`, an `origin/` prefix is dropped; it must be a branch of `origin` or a local one, else `400`; `null` = back to the PR's base branch, else the repo's default branch); it recomputes the base commit from the live worktree, records a `base_branch_changed` audit entry and emits `task_updated`; `TaskView.base_branch` is set only while one is picked. The agent picks it with the pre-allowed `set_base_branch {branch?}` MCP tool (`POST /internal/base-branch`, agent token; returns `{base_branch, source, message}`), e.g. when it starts work stacked on another branch or rebases back onto the default branch. `GET /api/repos/:id/branches` → `{default_branch, branches: [...]}` lists `origin`'s and local branches, most recently committed first (at most 200), for the picker. `GET /api/tasks/:id/diff` reports the effective `base_branch` and `base_source` (`task`, `pr` or `default`). `parent_id` groups the task under another task (any repo; `null` = top level). The parent must exist (`404`) and must not be the task itself or a task grouped under it (`400`: no cycles). A parent set this way (or by `spawn_task`, under the task that started it) has its `message_task` messages taken as the user's direction; grouping by an agent does not (docs/api-m4.md). It works on done and archived tasks too, records a `task_parent_changed` audit entry (`{parent_id, by}`) and emits `task_updated`. `TaskView.parent_id` is present only while the task is grouped. A task an agent starts with `spawn_task` is grouped under the agent's task unless the agent passes `child: false`. The agent regroups tasks of its own repo with the pre-allowed `set_parent {task_id?, parent?}` MCP tool (`POST /internal/set-parent`, agent token). `task_id` defaults to the agent's own task; `parent` is a task id, `me` for the agent's own task, or `null`/absent for the top level. It returns `{task_id, parent_id, message}`, and a task of another repo is `404`. Clients list a grouped task right under its parent when the parent is listed too, and at the top otherwise. `title` renames the task: a string, trimmed, non-empty, at most 200 characters, no newlines (`400` otherwise). A title-only PATCH is allowed on done and archived tasks too; the `409` rule below applies to the other three. Renaming changes only the display title: the task's branch name and slot are NOT changed. It records a `task_renamed` audit entry (`{from, to}`) and emits `task_updated`. For the others: a string sets it, `null` clears it back to the default, an absent key is untouched. `200` -> `TaskView`; `400` on invalid values, an `effort` the task's effective model does not list (the error names the model's levels; switching `model` to one that lacks the task's current effort clears the effort back to the default), `bypassPermissions` without `allow_bypass_permissions`, or a `model` of another vendor than the one the task runs with once the task has had a session (a task keeps its vendor; start a new task); `409` if the task is done. Changes apply from the next turn: an idle session process is shut down at once and the next message resumes it (`--resume <claude session id>`) with the new `--permission-mode`/`--model`/`--effort`; if a turn is running it finishes first and the process is recycled right after it. For the `claude-tmux` harness the same happens (the tmux session ends and is recreated with `--resume` on the next message); orochi does not type `/model` into a live pane. A system transcript note records the change and a `task_updated` event is emitted.

Also `auto_resume`: `true` / `false` overrides `auto_resume_on_limit` for the task, `null` goes back to the config default. It is not a claude flag: the session is left alone and it can be changed at any time, even mid-turn. Turning it off cancels a pending `limit_resume_at`. The task carries the override as `auto_resume` (omitted when unset) and the effective value as `auto_resume_on_limit` (always present).

`bypassPermissions` turns off every permission check, including orochi's approval flow, so it is refused unless the config sets `allow_bypass_permissions = true`. A config reload that turns the setting off stops every session running in that mode, mid-turn too (a system note says why); its task takes messages again once it has another mode.

`auto` mode caveat: Claude's own classifier approves or blocks each action. In observation (claude 2.1.312) actions it allows never reach orochi's `mcp__orochi__approve` tool and blocked ones come back to the agent as a denial, so orochi approvals are mostly not raised in `auto` (details in `crates/orochi-harness/PROTOCOL.md`).

`GET /api/options` -> allowed values so clients do not hardcode them:
```json
{ "permission_modes": [ { "id": "auto", "label": "Auto", "description": "...", "risk": "auto", "enabled": true } ],
  "efforts": ["low","medium","high","xhigh","max"], "suggested_models": ["fable","opus","sonnet","haiku","gpt-5.5","gpt-5.5-codex"],
  "models": [{"id":"opus","label":"Opus","vendor":"anthropic","efforts":["low","medium","high","xhigh","max"],"description":"Anthropic's frontier Claude model, …"}, {"id":"gpt-6-luna","label":"GPT-6-Luna","vendor":"open_ai","efforts":["low","medium","high","xhigh"],"description":"Fast and affordable model for easier tasks."}, {"id":"luna","label":"Luna","vendor":"open_ai","efforts":["low","medium","high","xhigh"],"description":"Fast and affordable model for easier tasks.","alias_of":"gpt-6-luna"}],
  "harness_capabilities": {"claude": {"rewind":true,"fork":true,"slash_commands":true,"sub_work":true,"stop_task":true,"background":true,"plan_mode":true,"efforts":["low","medium","high","xhigh","max"],"rate_limits":true,"inline_images":true,"permission_modes":["manual","acceptEdits","plan","auto","dontAsk","bypassPermissions"],"stop_hook":true}},
  "allow_bypass_permissions": false,
  "defaults": { "work": { "permission_mode": {"value":"manual","source":"global"}, "model": {}, "effort": {} }, "review": {}, "triage": {}, "scratch": {} } }
```
`models` is the model catalog (`efforts`, when present, is the list of effort levels that model accepts, lowest first: claude's models list `low`..`max`, codex's models what `model/list` reports, which can include `ultra` or leave out `max`; absent = the harness's `efforts` capability applies, and clients offer a model's own list in preference; `vendor` is `anthropic` or `open_ai`; it can grow at runtime when a backend reports its models: at startup the daemon asks `codex` for its list in the background and keeps the built-ins if that fails; `description`, when present, says in one sentence what the model is for: codex's own from `model/list`, built in for claude's aliases; `alias_of` marks a family alias: for each OpenAI family `gpt-<version>-<family>` (`gpt-6-luna`) the catalog adds an entry `<family>` (`luna`) standing for its newest version, as claude's `opus` does, with that model's efforts and description; a task created or changed with an alias (any case), and a config `model` that is one, gets the model it stands for at that moment, so `GET /api/tasks/:id` shows `gpt-6-luna`; `is_default: true` marks the backend's own default model for its vendor, as codex's `model/list` reports it, and is left out otherwise; a client switching a new task to that vendor picks it; `default_effort`, when present, is the effort the backend uses for that model when none is set (codex's `defaultReasoningEffort`), so a client names it in a Codex task's "Default" row rather than "Claude Code default"), and `suggested_models` its ids, kept for older clients. Both leave out a vendor whose harness this daemon has not registered: without `codex` (none found, see `codex_bin`) there are no OpenAI models, so a client never offers one that would fail to start. `harness_capabilities` maps each registered harness name (`claude`, `claude-tmux`, `codex`) to what it supports. `risk` is `normal`, `auto` or `dangerous`; `enabled` is false for `bypassPermissions` unless allowed. `defaults.<kind>` is the effective settings of a task of that kind with nothing set (for "Default (sonnet)" labels).

`stop_hook` (capability): the backend runs orochi's `Stop` hook inside the turn (claude, claude-tmux). `false` (codex): the daemon runs the same end-of-turn checks itself and sends a failing one as one automated follow-up turn (a `user_message` with `notice: "status_line_missing"`). It also runs the repository's Claude hooks for such a session, from the default branch as it fetched it ([configuration.md](configuration.md#repo-hooks-under-codex)); if that was never fetched, a `warning` system entry says no hook is running. Clients need not act on it.

### `POST /api/tasks/:id/messages`
Request: `{ "text": "also handle the empty case", "steer": false, "attachments": ["<attachment id>", ...], "pasted": [ { "start": 12, "len": 830 } ] }`. `pasted` is optional and display-only: the ranges of `text` (in Unicode scalar values, i.e. JS code points, not bytes or UTF-16 units) the user pasted as large blocks, so clients can show them collapsed. The agent always gets the whole `text`. The daemon sorts them and drops empty, out-of-range and overlapping ranges; the `user_message` entry carries the rest as `"pasted": [...]` (omitted when empty). `attachments` is optional: ids returned by `POST /api/tasks/:id/attachments` for this task (`400` for an unknown id). `text` may be empty when there is at least one attachment. Attachments of held messages travel with them: when held messages are delivered together (joined by a blank line) their attachments are concatenated in send order. `steer: true` ("steer now"): if a turn is running the message is NOT held but written to claude's stdin immediately; claude takes it at its next tool boundary and answers it inside the same turn (no extra turn, `crates/orochi-harness/PROTOCOL.md`). The transcript entry has `steered: true` (omitted when false), `queued: false`, and it can never be withdrawn (`DELETE` below answers `409`; an interrupt does not restore it). The response has `queued: false`. Without a running turn `steer` changes nothing. Plain messages (the default): if the agent is mid-turn the message is **held by the daemon** (`queued: true` in the transcript entry) and sent to the agent, together with any other held messages (joined by a blank line), as the next turn as soon as the current one ends. It is deliberately not written to claude while the turn runs: claude's input queue cannot be taken back and an interrupt would still run the message afterwards (`crates/orochi-harness/PROTOCOL.md`, "Queued messages"). If the session was reaped/stopped it is resumed (`--resume`) first. While the task is still starting (`starting` set: worktree lease, PR checkout, session spawn) the request does not wait for it: the message is recorded and broadcast at once as `queued: true` (`session_id: null`), the response has `queued: true`, and it is handed to the new session's held queue when the start is over, so it is delivered like any held message (after the first turn, or right away when the task started without a first message) and flips to `queued: false`. It can be withdrawn meanwhile (`DELETE` below); if no session can be started it is withdrawn (`messages_withdrawn`, reason `session_ended`).
Delivery is not tied to the request: a client that disconnects or gives up does not cut a send off halfway (the daemon finishes it). A session that ends between the message being recorded and being written to it (an idle reap, a crash, a settings recycle) never reads it; the daemon then starts a new session and sends it there (up to 3 sessions in all). If it still reaches no agent, or writing it fails, the entry is marked `withdrawn` (`messages_withdrawn`, reason `session_ended`), a system entry says why, and the request fails (`409`, or `500` for a write error), so the transcript never shows an undelivered message as sent. Sending to a task whose session is up does not wait for other tasks' sessions to start.
`at_reset: true` (optional) holds the message until the plan's next usage window opens, so a user can stop short of the limit (or of overage credits) and still have work resume on its own: the next reset of the task's vendor (`PlanLimits.next_reset`: the reset of an exhausted window while one is, else the soonest reset ahead, usually the five-hour window's), plus the same minute of slack as the auto-resume. The entry is recorded at once with `queued: true` and `deliver_at` (the reset time). At that time, if the stored limits still show a window exhausted, it waits again like the usage-limit auto-resume; otherwise it is handed to the session like a message sent while the task was starting (a turn when idle, held behind a running turn). `steer` is ignored. It can be withdrawn (`DELETE` below) or sent now (`POST .../steer` below, which for such a message hands it over at once like a message sent while the task was starting, a turn when idle, held behind a running turn, and clears its `deliver_at`; "steer all queued" in clients leaves it alone). It also cancels a pending usage-limit auto-resume. Where the daemon runs the repo's `UserPromptSubmit` hooks (codex), they see a scheduled message when it is about to be handed over (at its time, or when sent now): a refused one is withdrawn (reason `withdraw`) with a `warning` system entry saying why at its time, or a `400` for `.../steer`. The transcript is the record: after a restart pending ones are scheduled again (a time that passed meanwhile is checked at once); a task that is done or archived when the time comes gets nothing (the entry is withdrawn, reason `session_ended`). `409` when no coming reset is known (limits are learned from the agent's turns) or the task is done.
`202` -> `{ "queued": true|false, "entry": TranscriptEntry }`

### Attachments (images and other files)

`POST /api/tasks/:id/attachments?name=<file name>`: the request body is the raw file bytes with their `Content-Type`. Any type is accepted. `name` is optional (pasted images have none); the server keeps only its last path segment, drops control characters and leading dots, and shortens it to 120 characters (keeping the extension). When `Content-Type` is missing, malformed or `application/octet-stream`, the type is guessed from the name's extension (`pdf`, `md`, `txt`, `csv`, `json`, `yaml`, `html`, `svg`, images, ...), else `application/octet-stream`. Limits: 10 MB for inline images (`image/png|jpeg|gif|webp`), 50 MB for anything else (`400`/`413`); empty body `400`; unknown task `404`. One task's uploads hold at most 2 GB (as do, together, the uploads waiting for a new task), and nothing is stored when it would leave less than 1 GB free on the data directory's disk (`409` for both). `200` -> `{ "id": "<ulid>", "media_type": "application/pdf", "size": 1234, "name": "spec.pdf" }` (an `AttachmentRef`; `name` omitted when none was given). The file is stored at `<data_dir>/attachments/<task id>/<id>/<name>` (unnamed: `image.<ext>` / `attachment`) with metadata in `<id>.json`; images uploaded before named uploads are `<id>.<ext>` and are still served. Pass the id in `attachments` of `POST /api/tasks/:id/messages`; the `user_message` transcript entry then has `"attachments": [ { "id", "media_type", "size", "name"? } ]` (omitted when empty). Uploads are removed with the task, and also `attachment_retention_days` (config, default 30; 0 = never) after the task was archived, by the hourly retention sweep (unarchiving resets the clock). The transcript keeps the refs; `GET` then answers `404` and clients show the file as no longer available. Uploads that were never sent are removed the same way.

`POST /api/attachments?name=<file name>` is the same upload for a task that does not exist yet: pass the ids in `attachments` of `POST /api/tasks`, which moves the files to the new task. Uploads no task took are removed after a day.

`GET /api/tasks/:id/attachments/:att_id` -> the bytes with the stored `Content-Type` (`404` unknown), `Content-Security-Policy: sandbox`, `X-Content-Type-Options: nosniff`, and `Content-Disposition: inline` for inline images and PDFs, `attachment` for everything else (with the stored name as `filename`). Bearer auth like everything else (the web client fetches with the header and shows blob URLs; there is no `?token=` form here).

Delivery: the Claude stream-json harness sends inline images as base64 image blocks followed by the text block (`crates/orochi-harness/PROTOCOL.md`). Every other file is referenced by an `[attached file: /abs/path (media/type)]` line appended to the text; the agent reads it with its own tools (Read handles PDFs). The task's attachment directory is passed as `--add-dir` to every session (both harnesses) so reading it needs no approval. The `claude-tmux` harness cannot carry image bytes, so images become `[attached image: /abs/path]` lines too. A recap after unarchive (a fresh session) is text only.

### `DELETE /api/tasks/:id/messages/:seq`
Take back one queued message (`seq` = its transcript entry) before it is delivered. The entry is re-sent via `transcript_appended` with `withdrawn: true, queued: false`.
`200` -> `{ "restored": [ { "seq": 12, "text": "...", "attachments": [ AttachmentRef ] } ] }` (`attachments` omitted when the message had none; the files stay on the server and can be attached again). `404` unknown task; `409` if that message is not queued any more (already delivered, already withdrawn, not a user message).

### `POST /api/tasks/:id/messages/:seq/steer`
"Steer now" for a message that is already queued: a held (`queued: true`, not withdrawn) user message of the running turn is removed from the held queue and written to the agent right away, exactly like a `steer: true` send (it reads it at its next tool call and answers it inside the same turn). The transcript entry with the same `seq` is upserted and re-published via `transcript_appended` as `queued: false, steered: true`; its attachments are delivered with it. Other held messages stay held, in order, and are still delivered together as the next turn (they remain withdrawable); the steered one can no longer be withdrawn. No body. `202` -> `{ "queued": false, "entry": TranscriptEntry }`. `404` unknown task; `409` if the message is not currently held (never queued, already delivered, already withdrawn or already steered). If the turn ended meanwhile, the run loop has already taken the held messages and delivered them as the next turn, so this is a `409` too (clients say "too late"); a race where the turn ends between the check and the write makes claude run the message as a new turn, same as a late `steer: true`. If the write to the agent fails the message is withdrawn (`messages_withdrawn`, reason `withdraw`) and the error is returned.

### `GET /api/tasks/:id/completions`
Names the message box offers after a `/` at the start of a line (or after whitespace). `200` -> `{ "skills": [ { "name": "code-review", "description": "..." } ], "commands": [ { "name": "compact" } ], "source": "session"|"repo"|"scan" }`; `description` is omitted when unknown; `404` unknown task. `skills` are the session's skills (plugin skills are `plugin:skill`); `commands` are everything else headless `claude` accepts as `/<name>` in a user message (custom `.claude/commands`, plugin commands, built-ins like `compact`, `context`). Commands that only work in the interactive terminal (init's `terminal_slash_commands`: `doctor`, `color`, `focus`, `reload-plugins`) and internal `__*` names are left out. Source: `session` = the `init` of this task's own session; `repo` = the latest `init` of another session in the same repo (task has no session yet); `scan` = no session ran since the daemon started, names read (read-only, no network) from `~/.claude` (or `$CLAUDE_CONFIG_DIR`) and the checkout's `.claude` `skills/*/SKILL.md` and `commands/**/*.md`. `init` only carries names, so descriptions are filled from those files when they exist there (plugin skills have none). `claude-tmux` sessions have no `init`: they use the repo cache or the scan. The cache is in memory only.

### `GET /api/repos/:id/agent-rules`, `PUT /api/repos/:id/agent-rules`
My own rules for every agent in the repo, kept by orochi outside the repo's git at `<root_path>/.orochi/AGENTS.md` (editable there too). `GET` → `{"text": "...", "revision": "3f9a0c12b7de", "path": "/abs/.orochi/AGENTS.md"}` (`text` is `""` when there are none; `revision` is the first 12 hex digits of the text's SHA-256). `PUT {"text": "...", "revision"?: "..."}` replaces them (trailing whitespace trimmed, a final newline kept; blank text deletes the file; over 64 KiB is `400`) and answers like `GET`; with `revision` (the web editor sends the one it loaded) it is `409` when the rules changed since. Each change records an `agent_rules_changed` audit entry (`{bytes, by: "user" | "agent"}`). The agent reads them with the pre-allowed `get_repo_rules` MCP tool and replaces them with `set_repo_rules {text, revision}`, which asks permission like any other tool (rules reach every later session); both are `POST /internal/repo-rules` (agent token; `{session_id}` reads the session's repo, `{session_id, text, revision}` writes: from an untrusted task `403` (SECURITY.md), no `revision` `400`, a stale one `409`, so the agent must read before it writes). Each session start or resume appends them to the agent's system prompt under "Repository rules from the user"; a running session keeps the rules it started with. `404` unknown repo. A mobile client may read them, not change them (repo administration).

### `GET /api/repos/:id/completions` and `GET /api/completions`
The same `Completions` shape for the New task dialog's prompt box, where no task exists yet. `GET /api/repos/:id/completions`: `source: "repo"` (the latest session `init` of any task in that repo) when the daemon has one, else `"scan"` of `~/.claude` (or `$CLAUDE_CONFIG_DIR`) plus the `.claude` of one of the repo's checkouts (slots), if it has any yet; `404` unknown repo. `GET /api/completions` (no repo picked yet): always `"scan"` of the user's Claude config dir only. Both are read-only like the task endpoint.

### `POST /api/tasks/:id/background`
Move work of the running turn from the foreground to the background, like Ctrl+B in claude: the agent goes on with its turn and is told when the work ends (a notification-driven turn). Optional body `{ "tool_use_id": "toolu_..." }` (an empty body is `{}`): that one top-level call, else every foreground call. A foreground call is a Bash command (not `run_in_background`) or a subagent that has started running (a call still waiting on a permission prompt is not yet one) and has no `tool_result`. A moved command answers its call at once ("Command was manually backgrounded ...") and from then on is a background job in `TaskView.activity.background` (stoppable, output followed, like a `run_in_background` one); a moved subagent's entry gets `backgrounded: true`. `200` -> `{ "ok": true }`: the request was sent (the moves arrive as `transcript_appended` / `task_updated`). `404` unknown task, or `tool_use_id` is not running in the foreground. `409` nothing is running in the foreground, no live session, or the harness cannot. claude-tmux presses Ctrl+B in the pane, which moves every foreground call whatever `tool_use_id` says.

The daemon does this by itself for a call still in the foreground after `auto_background_secs` (config, default 300; `0` = never), once per call, and adds an `info` system entry saying so.

### `POST /api/tasks/:id/activity/:subwork_id/stop`
Stop one running subagent or background job (`subwork_id` = its `tool_use` id, as in `TaskView.activity`) by sending claude a `stop_task` control request. `200` -> `{ "ok": true }`: the request was sent; the entry flips to `stopped` when claude reports the end (`task_updated`). `404` unknown task, or the entry is unknown / not running. `409` when the harness cannot: claude-tmux, no live session, claude did not report a task id for it, or a claude version that rejected `stop_task` earlier.

### `GET /api/tasks/:id/activity/:subwork_id/output`
The end of a background job's output (`subwork_id` = the backgrounded Bash call's `tool_use` id). claude writes the output to a file and names it in the call's launch ack ("Output is being written to: <path>"); the daemon takes only an absolute path whose file name is `<backgroundTaskId>.output` for that ack, follows it while the job runs (new output arrives as `background_output` events) and keeps the path with the task's activity, so a finished job's output stays readable while the file exists. `200` -> `{ "offset", "data", "output_bytes", "running" }`: `data` is the last at most 256 KiB (starting on a character), from byte `offset`; `output_bytes` the file's size at the end of `data`; apply later `background_output` chunks as for `shell_output`. `404` unknown task, no output file recorded for that id (a subagent, an older claude, the tmux backend) or the file is gone (claude cleans its temp files up).

### `POST /api/tasks/:id/shell`  (`!` commands)
Request: `{ "command": "git log --oneline -5" }`. Runs `$SHELL -c <command>` (fallback `/bin/sh`) with the user's cached login-shell environment (`[env] login_shell`, docs/configuration.md; else the daemon's) in the task's worktree (or the shared main checkout its session works in), in a new session without a controlling terminal, stdin `/dev/null`, `GIT_TERMINAL_PROMPT=0` and `SUDO_ASKPASS` unset: anything that prompts fails at once. stdout and stderr share one pipe (kept in order). `202` -> `{ "entry": TranscriptEntry }` (`type: "shell_run"`, `status: "running"`), also published as `transcript_appended`. While it runs, output is published as `shell_output` events (at most every ~100ms); when it ends the entry is re-published with its final `status`, `exit_code`/`signal`, `finished_at` and capped `output`. Commands run concurrently with each other and with the agent's turn and never change the task's agent state, turn or inbox standing. Processes still holding the output after the shell exits get 0.5s, then the process group is killed. A command running longer than `[shell] timeout_secs` (default 600) is killed (`timed_out`); output beyond `[shell] max_output_bytes` (default 262144) keeps its head and tail. Finishing (archiving) the task kills its running commands; a daemon shutdown kills them and the next start marks any left `running` as `killed`. `400` empty command (or over 64 KiB); `404` unknown task; `409` `[shell] enabled = false`, task done, or it has no worktree yet (still starting, or never started): the error message says so.

### `POST /api/tasks/:id/shell/:run_id/kill`
Stop a running command: SIGTERM to its process group, SIGKILL 2s later if it is still there. Waits until it ended (a few seconds at most) and returns `200` -> `{ "entry": TranscriptEntry }` with `status: "killed"`. A finished run is returned unchanged. `404` unknown task or run.

### `POST /api/tasks/:id/interrupt`
Interrupt the running turn (its unfinished tool calls are closed with a synthetic `tool_result`, see Transcript; running subagents are marked `stopped`) and also stop the task's running background jobs (`stop_task`, stream-json harness only; skipped for claude-tmux). With a task that is idle but has background jobs the jobs are still stopped. Optional body `{ "keep_queued": true }` (an empty body is `{}`). Without it the interrupt also withdraws every queued message that has not been delivered (they are never sent); with it they stay held and are delivered as the next turn once the interrupted one ends ("stop and read this"), and `restored` is empty. `200` -> `{ "ok": true, "restored": [ { "seq": 12, "text": "...", "attachments": [ AttachmentRef ] } ] }` in send order (`attachments` omitted when empty); `restored` is empty when nothing was queued; interrupting an idle task is otherwise a no-op. Clients put the restored texts back in the message box. `snap_back: true` (ignored with `keep_queued`): when the turn was running and nothing was held, the daemon waits for the interrupted turn to end and, if the last delivered prompt is still unanswered (no non-empty `assistant_text`, `tool_use` or `rewind` after it; not steered, not an orochi notice), rewinds the conversation to before it (`restore: "conversation"`, see Rewind below; files are untouched since no tool ran) so the agent no longer has it. The response then also has `"snapped": { "seq", "text", "attachments"? }` for the box. When it cannot be rewound (answered, steered, claude-tmux, no checkpoint) nothing is taken back and the prompt stays sent. Only text the agent does not have ever comes back. The web client and TUI interrupt from the keyboard (esc, ctrl-c) with `snap_back`, and the web's Interrupt buttons with `keep_queued`.

### Rewind and fork: `POST /api/tasks/:id/rewind`, `POST /api/tasks/:id/fork`
Go back to before one of the task's user messages, in the same task (rewind) or in a new one (fork). As each user message that starts a turn goes out, the daemon records a checkpoint: the point of the claude session's message chain before it (session id + message `uuid`, from the stream's `user`/`assistant` lines) and the latest turn (its snapshot is the code before the message). The task's first message is always a point (an empty conversation, turn 0 = the base). Points exist only for messages sent since this feature; a message steered into a running turn, a queued or withdrawn one is not a point (`400`).

`POST /api/tasks/:id/rewind` `{ "seq": 12, "restore": "both" | "conversation" | "code" }` (`restore` defaults to `both`):
- **conversation**: the live session is stopped and a new one begins as a fork of the point (`claude --resume <id> --fork-session --resume-session-at <uuid>` when the next message goes out; a fresh session for the first message), so claude's own session files are never cut. Turns after the point are marked `rewound` (kept with their snapshots), and a `rewind` transcript entry covers `seq` through the last entry. The next turn's snapshot follows the point's turn.
- **code**: the worktree's files are put back to the point's turn snapshot (`turn 0` = the base): files in it are written, other tracked and untracked files removed, ignored files (build output) left alone. HEAD and the branch do not move (commits made since stay; the restored files show as uncommitted changes) and the index is reset to HEAD. What was there is snapshotted first (a `snapshot (before rewind)` turn) so nothing is lost. A code-only rewind adds a `system` note instead of a `rewind` entry and leaves the conversation as it is.
- `both`: code, then conversation. Without a worktree or snapshot it rewinds the conversation only (`code: false`); `code` alone is `400` then.

`200` -> `{ "entry": TranscriptEntry, "restored": { "seq", "text", "attachments"? }, "turn": 2, "code": true }`: `restored` (conversation rewinds) is the message gone back to, for the client to put back into the message box. `400` not a point, already inside a rewound range (fork from it instead), or a `claude-tmux` conversation (`--resume-session-at` needs print mode; code-only works); `404` unknown task or entry; `409` while the agent works or messages are queued (interrupt first), or the task is starting / done. Audit: `task_rewound`.

`POST /api/tasks/:id/fork` `{ "seq": 12, "title": "..." }` (both optional; no `seq` = fork from where the task stands now): a new task in the same repo with the source's kind, harness and settings (no PR link), titled `<title> (fork)` unless given. Its transcript starts with a copy of the conversation path up to the point (earlier entries minus ranges rewound before it; shell runs are left out), then a note; the source gets a note too. Its session begins as a fork of the point when its first message goes out. When the source had a worktree, the fork gets its own on a new branch at the HEAD recorded with the point's turn (else the source's base), with that turn's snapshot files on top (in the background, `starting: "worktree"` meanwhile); otherwise it starts in the main checkout. Works from any message, rewound ones included, and on done or archived tasks while their snapshots last. `201` -> `{ "task": TaskView, "restored"?: { "seq", "text", "attachments"? } }` (the message forked before, for the new task's message box). Errors as for rewind (`400`/`404`); a fork never needs the agent idle. Audit: `task_forked`.

### `GET /api/tasks/:id/attach`
Where a human can attach to the task's interactive session. Only `claude-tmux` sessions have one.
`200` -> `{ "kind": "tmux", "target": "orochi-<session id>", "socket": null | "<tmux -L name>", "tmux_bin": "tmux", "command": "tmux attach-session -t orochi-01J...", "session_id": "01J..." }`.
`409` if the latest session uses the headless `claude` harness, or its tmux session is not running (idle-reaped, exited, task done; send a message to start it again). `404` if the task has no session yet. `orochi attach <task>` runs `tmux attach-session`, or `switch-client` when already inside tmux (same server). Typing in the pane works, but turns started there are not tracked as "running" by orochi (see `crates/orochi-harness/PROTOCOL.md`).

`tmux_bin` and `command` describe the daemon's host. A client runs its own tmux with `target` and `socket`, never a program named in this answer (`orochi attach` uses `tmux_bin` from the client's `config.toml`).

### `GET /api/tasks/:id/terminal`  (WebSocket)
The task's terminal: an interactive login shell (`$SHELL -l`, the same environment as `!` commands plus `TERM=xterm-256color`, `COLORTERM=truecolor`, `TERM_PROGRAM=orochi`) on a pseudo-terminal the daemon holds, in the task's worktree, or the repo's main checkout while the task has none. One per task, started by the first connection (`?cols=&rows=`, default 100x30, each 1..=1000) and shared by every later one; closing a connection leaves it running. At most 100 terminals are open at once: a connection that would start another gets `409`. It ends when the shell exits, when the task is archived (see `kill_terminal` below) and when the daemon stops (it hangs up every terminal; they do not survive a restart). Only a client session (or the Local socket) opens it: the agent token does not, and there is no tmux or other socket for an agent to attach to. Before the upgrade: `409` when the task is done, its worktree is being prepared or missing, or `[shell] enabled = false`; `404` unknown task; `403` for a `mobile` client. Auth by header or `?token=`.

Frames, server to client: first a text `{"type":"ready","cwd":"/abs/slot","pid":123,"new":true}` (`new`: this connection started the shell), then binary frames of terminal output: the recent output first (up to 512 KiB, starting at a line start), then live output. When the shell exits: text `{"type":"exit","code":0}` (`-1` for a signal), then close. A connection that falls too far behind on output is closed (no `exit`); reconnecting replays. Client to server: binary frames (and text frames that are not a control message) are input; text `{"type":"resize","cols":120,"rows":40}` sets the window size. After the replay the server sets the connecting client's size, changing the row count and back once, so full-screen programs redraw.

### `POST /api/tasks/:id/done` (deprecated)
Alias of `POST /api/tasks/:id/archive` (same `force` handling and response): a task is finished in one step now, so this also archives it.
Request: `{ "force": false }` (optional body; `?force=true` also works). `done` on an already-done task is a no-op returning the view. The returned task has `slot_id: null`, `turn: "nobody"`.
`200` -> `TaskView`. `409` with `{"error":{"code":"conflict","message":"unpushed commits (2): ..., uncommitted changes in 1 file(s): notes.txt (pass force=true to discard)"}}` (up to three file names) if unsafe and not forced (nothing is changed and the session keeps running). Snapshot refs are pruned after `snapshot_retention_days` (config, default 7; 0 = immediately). A slot whose directory was deleted (or is no longer a worktree of its own) has nothing to lose: it is forgotten and pruned, and `done` succeeds without `force`.

### Archive and delete

Archive is the single way to finish a task: it is reversible and hides the task; delete removes everything. Delete needs a finished task (`409` for a running, idle or queued one); archive finishes it first. `TaskView.archived_at` is `null` or a timestamp. Migration 0012 archives tasks that were marked done before this change.

#### `POST /api/tasks/:id/archive`
Finishes the task if it is not done yet (stop the session, confirm nothing unpushed/unsaved unless `force`, run teardown, reset and free the slot, set `done_at`, prune snapshot refs per retention), then sets `archived_at` (idempotent). `force` is `?force=true` or body `{ "force": true }`; without it a worktree with unsaved work or unpushed commits answers `409` with a description and nothing changes. `children` (`?children=true` or body `{ "children": true }`) archives every not-yet-archived task grouped under it too, at any depth. Without `force`, all of them are checked first: if any has unsaved work, the `409` names each such task and nothing is archived. Without `children`, the tasks under it stay as they are, still pointing at their archived parent, and clients list them at the top. Unarchiving gives back a finished (done, no worktree) task.

**Open follow-ups.** When the task's report ([report.md](report.md)) has follow-ups still `open`, the archive answers `409` with code `open_follow_ups` and a message naming them (`open follow-ups in "Fix it": "Add a test", "Drop the old endpoint"`), before anything changes and before every other check, unless `allow_open_follow_ups` (`?allow_open_follow_ups=true` or body `{ "allow_open_follow_ups": true }`). Clients ask and retry with it, and keep passing it through later retries (`branch`, `kill_terminal`, `force`). Only the task's own items count, not linked rows; an item it shared with a parent that is not archived and not archived with it is left out, since the parent's report still shows it. With `children` the check covers all of them at once. The follow-ups stay open in the archived task's report. The `done` alias asks the same; `archive_done` and the retention sweep skip such tasks; the agent's `archive_task` tool never passes it: it gets the `409` and is told to leave it to the user. `orochi task archive --allow-open-follow-ups` passes it.

**Terminal.** Archiving closes the task's terminal (`GET /api/tasks/:id/terminal`): an idle shell goes without asking. When anything else runs on it (any process whose controlling terminal it is, foreground or background), the archive answers `409` with code `terminal_busy` and a message naming the commands (`still running in the task's terminal: "Fix it": cargo test`), before anything changes (after the `branch_unmerged` check, before the unsaved-work one), unless `kill_terminal` (`?kill_terminal=true` or body `{ "kill_terminal": true }`). Clients ask and retry with it, and keep passing it through a later `force` retry. With `children` the check covers all of them at once. Killing sends SIGHUP to the shell's process group and every process on the terminal, then SIGKILL after 2 s, and waits for the shell before the worktree is reset. The agent's `archive_task` tool never kills it: it gets the `409` and is told to leave it to the user. Done tasks have no terminal, so `archive_done` and the retention sweep never meet one.

**Branch cleanup.** Archiving also deletes the task's local branch (in the bare repo; the remote is never touched and nothing is fetched) when it is merged: its tip is contained in `origin/<default>`, or its changes are already there another way (a 3-way merge of the two yields `origin/<default>`'s tree, as after a squash or cherry-pick, or `git cherry` finds every commit upstream), or every commit on it is on the remote and the forge says the task's PR is merged. When the branch is not merged, `branch` decides (`?branch=` or body `{ "branch": "delete" | "keep" }`); without it the archive answers `409` with code `branch_unmerged` and a message naming the branch and why (`1 unpushed commit, not merged into origin/main`, `pushed to origin/x, not merged into origin/main`), before anything changes, so clients can ask and retry with the answer (and keep passing it if a `409` for unsaved work follows and they retry with `force`). With `children`, every task's branch is checked first and the `409` names each unmerged one; the answer applies to all of them. A branch is never deleted while another task that is not archived uses it, or while it is checked out in some worktree; it is not an error then, the branch is kept. A deleted branch comes back on unarchive from the latest snapshot ref (below). The audit entry `task_archived` records `branch` (a `BranchOutcome`: `{name, action: none|deleted|kept, reason}`), and a deletion adds a transcript note. `POST /api/tasks/archive_done`, the retention sweep and the agent's `archive_task` tool delete merged branches and keep unmerged ones. `400` for another `branch` value. Archived tasks are hidden from `GET /api/tasks` unless asked for (see above) and, being done, are never in the inbox; `GET /api/tasks/:id` still returns them. Emits `task_updated` (with `archived_at`) and `inbox_changed`; clients drop archived tasks from default lists/board/tree/palette on seeing `archived_at`.
`200` -> `TaskView`. `409` if the task is not done.

#### `POST /api/tasks/:id/unarchive`
Brings the task back so it can be worked on again: clears `archived_at` and `done_at` (idempotent; a task that is not archived is left alone). The task has no slot and no live agent, and its `turn` is `me`. A task that had a branch gets a fresh idle session and a transcript note. The next `POST /api/tasks/:id/messages` leases a worktree slot on the task's branch (an unheld `wt/NN` that already has the branch checked out, taken as it is, uncommitted work included; else a free slot, or the pool grows), then starts the agent and delivers the message. An unmerged branch kept on archive is still there; if it was deleted (on archive, by the branch prune, or by hand) it is recreated from the latest snapshot ref `refs/orochi/<task>/<n>`, and if there is none either the task gets a fresh branch from the default branch (a transcript note says so). Claude Code keeps sessions per working directory, so the old session is not resumed from the new slot: a new Claude session starts with a bounded recap in its system prompt (task title, branch, original request, last ~20 user/assistant messages). Tasks that never had a branch (started in the shared main checkout) resume their session as usual. `200` -> `TaskView`. Emits `task_updated`.

#### `POST /api/tasks/archive_done`
(Rarely needed now; the retention sweep uses it.) Archive every done, not yet archived task, except those with open follow-ups. Optional body `{ "repo_id": "01J..." }` limits it to one repo (`404` for an unknown repo). Each task emits `task_updated`.
`200` -> `{ "archived": 3, "task_ids": ["01J...", ...] }`

#### `DELETE /api/tasks/:id[?dry_run=true]`
Irreversible, for done (or archived) tasks only (`409` otherwise). With `dry_run=true` nothing changes and the same summary is returned with `"dry_run": true` (clients show it in the confirm step). What happens:

- Removed from the store: the task, its sessions, turns, transcript, comments, report items, permission records and allow rules.
- Kept as history: the audit log (a `task_deleted` entry with the summary is appended), rule firings, usage rollups.
- Snapshot refs `refs/orochi/<task>/*` are deleted from the bare repo.
- The local branch (`refs/heads/<branch>` of the bare repo) is deleted only if nothing on it would be lost, judged from the remote-tracking refs the last fetch left (no fetch, push or other remote access happens): fully contained in `origin/<branch>` ("fully pushed") or in `origin/<default branch>` ("merged"). Otherwise it is kept and `branch.reason` says why: `has unpushed commits`, `it is the default branch`, `checked out in worktree <path>`, `also used by task "<title>"` (a shared PR branch).
- Git work runs first; if it fails the task still exists and the delete can be retried.

`200` ->
```json
{ "task_id": "01J...", "title": "...", "dry_run": false,
  "sessions": 1, "turns": 3, "transcript_entries": 120, "comments": 2, "permissions": 4,
  "snapshot_refs": 3,
  "branch": { "name": "me/fix-it", "action": "deleted|kept|none", "reason": "fully pushed to origin/me/fix-it" },
  "audit_kept": true }
```
Emits `task_removed` and `inbox_changed`. Retention (`archive_done_after_days`, [configuration.md](configuration.md)) can auto-archive done tasks hourly; nothing ever auto-deletes.

### `POST /api/tasks/:id/seen`
Record "since I looked": marks the latest snapshot as seen (`seen_turn = turn_count`).
`200` -> `{ "seen_turn": 3 }`

## Transcript

### `GET /api/tasks/:id/transcript?after=<seq>&limit=500`
Entries with `seq > after` (default 0), ascending. Live updates arrive via WS `transcript_appended`.
`200` -> `{ "entries": TranscriptEntry[], "last_seq": 42 }`

## Permissions

### `GET /api/permissions`
Pending (unresolved) permissions, oldest first. `200` -> `PendingPermission[]`

### `POST /api/permissions/:id`
Request:
```json
{ "decision": "allow", "message": "optional text shown to the agent on deny" }
```
Every decision is a one-off: nothing is remembered, and the same call prompts again next time. The old `remember` field is gone; `remember: true` is `400` (`remember: false` is accepted and ignored). Standing allows belong in Claude Code's own permission settings, not in orochi.
`200` -> `{ "ok": true }`. `404` if unknown, `409` if already resolved.

Answering Claude's `AskUserQuestion` tool: the optional `answers` field is a map from question text to the answer string (a multi-select answer is the chosen labels joined with `", "`; free text from the "Other" field is appended). It implies `allow` and is only valid with `"decision": "allow"` on an `AskUserQuestion` permission. A message I send to the task (`POST /api/tasks/:id/messages`, not a rule's automated one) while a question is pending skips it: the question is denied with a note that the user wrote instead, and the message is steered into the turn so the agent reads it next:
```json
{ "decision": "allow", "answers": { "Which target?": "Branch", "Which checks?": "Tests, Lint" } }
```
`400` for a question text the input does not contain, an empty answer, any decision other than `allow`, or `answers` on another tool. Questions are never remembered. Skipping a question is a plain `deny`. After answering, the transcript entry's `permission_prompt.input` gains an `answers` map. The `/internal/permissions` response then carries `updatedInput` with the original input plus `answers`.

## Inbox

### `GET /api/inbox`
Only things I must act on: one item per pending permission, one per task whose `agent_state` is `waiting_input` or `errored` (without pending permissions), and review-requested PRs (M3, see `docs/api-m3.md`: each item has a `group`; ordered by group, then wait time / author priority). Idle, stopped and not-yet-started tasks, my own PRs and watched PRs are not inbox items. Snoozed items excluded.
`200` -> `InboxItem[]`

## Snapshots and diffs

### `GET /api/tasks/:id/file?path=<p>&rev=<ref>&start=<n>&end=<n>`
Lines of one file on a diff side, used by the web diff's "expand context" rows. `path` is repo-relative (absolute paths and `..` are `400`); `rev` is `live` (default; working tree, or the latest snapshot for a task without a slot) | `base` | `seen` | `turn:N` | `head` (the worktree's current HEAD commit; `404` without a worktree) | `commit:<sha>` (7-40 hex chars naming a commit in the repo: `400` if malformed, `404` if unknown); `start`/`end` are 1-based inclusive and optional (default whole file, clamped). A file missing on that side reads as empty; a file over 8 MiB is `400`. `404` when the task has no worktree yet.

`200`: `{ "lines": ["..."], "total": 120 }` (`total` = number of lines in the file).

### `GET /api/tasks/:id/turns`
`200` -> `TurnRecord[]` ascending by `n` (turn 0 = base is implicit and not listed).

`prompt` is the first non-empty line of the first user message (not withdrawn) sent since the previous turn was recorded, trimmed, at most 200 characters (cut on a character boundary, `…` appended when cut); omitted when there is none (e.g. a turn the agent started itself). `stats` is the diff `turn:n-1` -> `turn:n` (same shape as the diff response's `stats`), computed when the snapshot is taken; omitted when it could not be computed and for older turns. Both are also in the `turn_snapshotted` event.

### `GET /api/tasks/:id/branches`
Branches the task's worktree has had checked out ("related branches / PRs"), current first, then most recently seen first.

```jsonc
[
  { "branch": "orochi/fix-retry", "pr_number": 56, "current": true,   // plus "pr_repo" as on the task
    "first_seen": "...", "last_seen": "...",
    "pr": { "forge": "github", "owner": "acme", "repo": "widgets", "number": 56, "title": "...",
            "state": "open|merged|closed", "draft": false, "html_url": "..." } },  // null until the forge has synced it
  { "branch": "orochi/task-1a2b3c4d", "pr_number": null, "current": false, "first_seen": "...", "last_seen": "...", "pr": null }
]
```

**PRs in the upstream of a fork.** A task's PR may be in another repo on the same forge when its head branch is in the task's repo (the PR's `head_repo`); `pr_repo` then names that repo, which need not be registered. Everything below, the task status, `ci_status`, the rules and the poll's linking treat it like a PR of the task's repo. When a branch has an open PR in both, the one already linked stays. Such a PR's head is never checked out from `refs/pull/<n>/head` (that number means another PR in `origin`), and its base branch counts for the diff only when the task's repo has a branch of that name. A PR created elsewhere that does not come from the task's repo is not fetched into the mirror or linked.

The linked PR follows the worktree's branch: at each turn end of a work task with a worktree (not review/triage, not detached HEAD) the daemon records the checked-out branch, and if a synced PR of that branch exists (open preferred, else merged; closed unmerged PRs do not count) and differs from `pr_number`, the task is relinked to it (`task_updated`; `pr_updated` for both PRs so their `task_ids` change). A PR is the branch's when its `head_ref` is the checked-out branch or the remote branch it tracks (`git push -u origin HEAD:other`), or, for an open PR, when its `head_sha` is the worktree's `HEAD` commit. When no synced PR matches and the task has none, the output of the agent's latest PR-creating call (`gh pr create`, a `create_pull_request` tool) among its last 2000 transcript entries is checked for a `…/<owner>/<repo>/pull/<n>` URL of the task's repo; a PR not mirrored yet (and not recorded for another of the task's branches) is fetched from the forge at once, without waiting for the searches to list it, then linked the same way (without a forge for the repo the number is linked as is). Tool result summaries keep PR URLs from the part beyond their 500-character cut. The forge poll also links an open authored PR to the task whose leased worktree has its `head_sha` checked out when no task's branch matches. When the agent moved to another branch (not the default branch) that has no PR yet and the linked PR is known to have another head, `pr_number` is cleared; the ship-state check then looks for the new branch's PR as before (a PR URL in the transcript that the forge knows to be of another branch is ignored). The task's `branch` follows the checked-out branch too (never the default branch). PRs a task recorded are kept when they drop out of the forge searches, like linked ones. `404` unknown task.

### `GET /api/tasks/:id/commits`
Commits of the task's worktree for the diff view's commit picker.
```json
{ "base_commit": "abc...", "head_commit": "def...|null",
  "commits": [ { "sha": "full", "short": "7chars", "parent": "full sha of first parent|null",
                 "subject": "first line", "author": "name", "committed_at": "RFC3339 UTC",
                 "stats": { "files": 2, "additions": 10, "deletions": 3 } } ],
  "uncommitted": { "files": 1, "additions": 4, "deletions": 0 } }
```
`commits` is `git log --first-parent base..HEAD` in the worktree, **oldest first** (merge commits included, with stats against the first parent), capped at the **newest 200**. `base_commit` is the same base the diff endpoint uses. `uncommitted` is the stats of HEAD -> working tree (including untracked non-ignored files, like `to=live`), `null` when clean. For a task without a worktree (done/slotless) the task's branch in the shared repo is used if it still exists (`head_commit` = its tip, `uncommitted: null`); otherwise `commits: []`, `head_commit: null`. A task that never entered a worktree returns `base_commit: ""`, no commits.

### `GET /api/tasks/:id/diff?from=<ref>&to=<ref>[&path=<p>]...`
`from` and `to` are refs:
- `from`: `base` (default) | `turn N` as `turn:N` (snapshot N; `turn:0` == base) | `seen` (snapshot at last `POST /seen`, or base if never) | `head` | `commit:<sha>`
- `to`: `live` (default; working tree including untracked non-ignored files) | `turn:N` | `head` | `commit:<sha>`
- `head`: the worktree's current HEAD commit (`404` for a task without a worktree). `commit:<sha>`: 7-40 hex chars that must resolve to a commit in the repo (`400` if malformed, `404` if unknown).
- So "uncommitted changes" is `from=head&to=live`, and one commit is `from=commit:<parent>&to=commit:<sha>`.
- `path` (optional, repeatable, repo-relative): only those files are returned and `stats` is computed over the returned files. Unknown paths yield no file.

`base` is the merge-base of the worktree's current HEAD with the branch the task targets: the base branch of the task's PR (`pr_number`, as mirrored) when there is one, else the default branch (the newer of `origin/<branch>` and the local `<branch>`; a PR base not fetched yet falls back to the default branch), recomputed on each request (and when a turn snapshot is taken); the task's `base_commit` is updated when it moves, so merging or rebasing onto newer main, or switching branches, never pulls unrelated commits into the diff. If it cannot be computed (detached HEAD, unrelated history) the stored `base_commit` is used. Review tasks use their PR's base branch the same way, so a stacked PR shows only its own changes.

Examples: whole change `from=base&to=live`; per turn N `from=turn:N-1&to=turn:N`; since I looked `from=seen&to=live`.

`200`:
```json
{
  "task_id": "01J...",
  "from": "base", "to": "live",
  "from_commit": "abc...", "to_commit": "def...|null",
  "stats": { "files": 2, "additions": 14, "deletions": 3 },
  "files": [
    {
      "path": "src/lib.rs",
      "old_path": null,
      "status": "modified",
      "language": "rust",
      "binary": false,
      "additions": 10, "deletions": 3,
      "hunks": [
        {
          "old_start": 10, "old_lines": 7, "new_start": 10, "new_lines": 14,
          "header": "fn main() {",
          "lines": [
            { "kind": "ctx", "old": 10, "new": 10, "text": "    let a = 1;" },
            { "kind": "del", "old": 11, "new": null, "text": "    old();" },
            { "kind": "add", "old": null, "new": 11, "text": "    new();" }
          ]
        }
      ]
    }
  ]
}
```
- `status`: `added | modified | deleted | renamed`. `old_path` set only for renames. `language` is a lowercase hint from the file extension (`rust`, `typescript`, `svelte`, `markdown`, `toml`, `json`, `python`, `go`, `shell`, ... or `null`) for client-side highlighting. `text` has no trailing newline. Binary files have `hunks: []`.
- Context lines: 3 per hunk. Diff uses `--patience`; renames detected.
- `400` for bad refs; `404` if the snapshot does not exist; `200` with `"no_worktree": true`, `from_commit: ""`, `files: []` while the task works at the clone root (no worktree entered yet). A done task has no slot but its snapshots still diff (until pruned); `to=live` then resolves to the latest snapshot.

## Usage

### `GET /api/usage`
Per-day totals (UTC dates), newest first, last 30 days, plus overall totals.
`200`:
```json
{ "days": [ { "date": "2026-11-05", "input_tokens": 0, "output_tokens": 0, "cache_read_tokens": 0, "cache_creation_tokens": 0, "cost_usd": 0.0, "sessions": 3 } ],
  "total": { "input_tokens": 0, "output_tokens": 0, "cache_read_tokens": 0, "cache_creation_tokens": 0, "cost_usd": 0.0 },
  "limits": PlanLimits,    // claude's; omitted until claude has reported subscription limits
  "vendor_limits": { "open_ai": PlanLimits } }   // other vendors' (codex's), only those that have reported
```

`PlanLimits` (additive): the account's Pro/Max usage windows, taken from claude's `rate_limit_event` (headless sessions
only; the tmux backend does not report them), and, under `vendor_limits.open_ai`, codex's windows (`account/rateLimits/read`
when a codex session starts, then `account/rateLimits/updated`). Account-wide per vendor, persisted across restarts, last
report wins per window. A codex task shows, pauses and resumes on its own vendor's windows only: a codex usage limit never
pauses or resumes a claude task and the other way round (nor does claude's `using_overage`).
```json
{ "five_hour": { "utilization": 0.16, "resets_at": "2026-11-14T20:00:00Z", "status": "allowed" } | null,
  "seven_day": { "utilization": 0.15, "resets_at": "2026-11-15T18:00:00Z", "status": "allowed" } | null,
  "windows": [ { "utilization": 0.4, "resets_at": "...", "status": "allowed", "duration_mins": 43200 } ], // codex: every window, shortest first; absent for claude
  "using_overage": false, // the plan's allowance is used up and claude bills paid extra-usage credits (`pause_on_overage`)
  "updated_at": "..." }   // when claude last reported
```
`duration_mins` is the window's real length when the vendor reports it (codex: `windowDurationMins`); clients label a window from it: 300 = `5h`, 10080 = `weekly`, 28-31 days = `monthly`, else `Nd` / `Nh` / `Nm`. Claude's two windows are the `five_hour` / `seven_day` slots (no `windows`, no `duration_mins`). `utilization` is 0..1 of the window. A window whose `resets_at` has passed has reset: clients treat it as empty until the
next report. `cost_usd` above is an API list-price estimate, not what a subscription is charged. A change publishes the
`plan_limits` event.

## WebSocket: `GET /api/events` (upgrade)

Auth via `Authorization` header or `?token=<token>`. Server -> client text frames, each one JSON `Event` (`orochi_core::Event`, internally tagged by `type`). Client -> server frames are ignored (ping/pong handled at protocol level). On connect the first frame is `hello`. Clients should refetch state (`/api/tasks`, `/api/inbox`) after (re)connecting; events are not replayed. Slow consumers are dropped (socket closed) and should reconnect; the server also closes all sockets on daemon shutdown.

Event types (`type`) and payloads:

| type | payload |
|---|---|
| `hello` | `{ "version": "0.1.0", "web_build": "1234-1794000000000" }` — `web_build` (optional) fingerprints the served web assets; the web client reloads itself when it changes across reconnects. Static files: `/assets/*` are served `immutable`, everything else `no-cache`. |
| `task_updated` | `{ "task": TaskView }` (created or changed, including derived turn/agent state) |
| `task_removed` | `{ "task_id" }` (task deleted) |
| `session_state_changed` | `{ "task_id", "session_id", "state": AgentState, "turn": Turn }` |
| `messages_withdrawn` | `{ "task_id", "restored": [ { "seq", "text", "attachments"? } ], "reason": "interrupt"\|"withdraw"\|"session_ended" }` (queued messages were taken back; the entries arrive again via `transcript_appended` with `withdrawn: true`. The client that caused it already has the texts from the HTTP response; others may offer them again. `session_ended` also covers a daemon restart that dropped held messages.) |
| `transcript_appended` | `{ "entry": TranscriptEntry }` (also used for in-place updates of partial entries / resolved permission prompts: same `seq` replaces) |
| `background_output` | `{ "task_id", "id", "offset", "data", "output_bytes" }` live output of a running background job (`id` = its `tool_use` id, as in `TaskView.activity`), polled from its output file (see `GET /api/tasks/:id/activity/:subwork_id/output`). Offsets work as on `shell_output` (at most 64 KiB per event, the newest part of a burst; a chunk starts and ends on whole characters). The last chunk comes when the job ends; there is no final entry. |
| `shell_output` | `{ "task_id", "seq", "run_id", "offset", "data", "output_bytes" }` live output of a running `shell_run` entry (`seq`): `data` is the text after the first `offset` bytes of output, `output_bytes` the total after it. Append when `offset` equals the bytes you have; ignore a chunk whose `output_bytes` you already have; a larger `offset` means bytes were skipped (the daemon sends at most 64 KiB per event, dropping the older part of a flood) and clients show an omitted marker. The final `transcript_appended` carries the authoritative output. |
| `permission_requested` | `{ "permission": PendingPermission }` |
| `permission_resolved` | `{ "permission_id", "task_id", "decision": "allow"\|"deny" }` |
| `turn_snapshotted` | `{ "task_id", "turn": TurnRecord }` |
| `diff_changed` | `{ "task_id" }` (live diff changed; debounced ~500ms; refetch) |
| `inbox_changed` | `{}` |
| `repo_updated` | `{ "repo": Repo }` (also when a clone starts (`repo.clone.state = cloning`), finishes (`clone` absent, real `default_branch`, slots exist) and fails (`clone.state = failed`, `clone.error`)) |
| `repo_clone_progress` | `{ "repo_id", "clone": RepoClone }` (live clone progress; at most ~2/s per repo, always on a phase change) |
| `repo_removed` | `{ "repo_id" }` (a failed clone was removed) |
| `pr_updated`, `forge_status`, `notification` | M3, see `docs/api-m3.md` |
| `drain_status` | `{ "status": DrainStatus }`; see `GET|POST|DELETE /api/drain` |
| `claude_auth` | `{ "status": ClaudeAuthStatus }`; see `GET /api/claude/auth` |
| `key_status` | `{ "key": KeyStatus }`; see `GET /api/keys` |
| `plan_limits` | `{ "limits": PlanLimits, "vendor": "anthropic"|"open_ai" }`; the merged snapshot of that vendor (`vendor` absent = `anthropic`), see `GET /api/usage` |
| `codex_auth` | `{ "status": CodexAuthStatus }`; see `GET /api/codex/auth` |
| `rule_fired` | M4, see `docs/api-m4.md` |

Example: `{"type":"diff_changed","task_id":"01J..."}`

## Internal endpoints (not for the web client)

Same bearer auth, but these also accept a session's **agent token** (`<data_dir>/run/<session>.token`, see Auth), which the daemon gives to that session alone and which is rejected everywhere under `/api` (M4, `docs/api-m4.md`). Used by processes the daemon spawns/installs. `POST /internal/comment-reply` (`comment_reply` tool, `docs/api-m2.md` "Agent replies") lets the agent answer a diff line comment of its own task. `POST /internal/status` (`set_status` tool of sessions from before the status line, see "Agent status") records the agent's end-of-turn verdict. `POST /internal/report` (`report` tool, `docs/report.md`) adds to or updates the task's report.

### `POST /internal/permissions`  -- long-poll from `orochi mcp-approve`
Request (from the MCP `approve` tool call that claude makes via `--permission-prompt-tool mcp__orochi__approve`):
```json
{ "session_id": "01J... (orochi session id from --session)", "tool_name": "Bash", "input": { "command": "rm -rf x" }, "tool_use_id": "toolu_01..." }
```
The daemon creates a `PendingPermission`, emits `permission_requested` + `inbox_changed`, sets the session `waiting_permission`, and **holds the HTTP response open** until the user decides via `POST /api/permissions/:id` (no server-side timeout; the client must use no read timeout; if the connection drops the permission is denied and resolved).
`200` -> the JSON claude expects as the tool's text result:
Only orochi's own pre-allowed tools skip the prompt; every other call creates a permission. `404` for an unknown `session_id`. Every decision (user, disconnect, session end) is written to the audit log.
- allow: `{ "behavior": "allow", "updatedInput": { ...original or edited input... } }`
- deny:  `{ "behavior": "deny", "message": "User denied" }` (message from the user's decision if given)

`orochi mcp-approve` returns this object, JSON-serialized, as the single text content block of the MCP `tools/call` result.

### `POST /internal/snapshot`  -- from the `Stop`/`PostToolUse` hook (`orochi snapshot <task>`)
Request: `{ "task_id": "01J...", "reason": "stop|post_tool_use|manual" }`
Daemon snapshots the slot working tree (see design.md "Snapshots"). To avoid duplicating the snapshot the daemon takes itself when the harness reports `TurnEnd`: while the task's agent is mid-turn the call is a no-op (the `TurnEnd` snapshot will cover it) unless `reason == "manual"`; otherwise a turn is created only if the tree differs from the latest snapshot (any `reason`, including `stop`). `404` for an unknown task.
`200` -> `{ "created": true|false, "turn": TurnRecord|null }`

### `POST /internal/enter-worktree` / `POST /internal/exit-worktree`  -- from the `WorktreeCreate` / `WorktreeRemove` hooks (`orochi hook-worktree create|remove`)
The daemon writes these two hooks into `.claude/settings.local.json` of every clone root, `wt/main` and slot (keeping other keys; the file is kept out of `git status` via the bare repo's `info/exclude`), so they apply to orochi sessions and to a plain `claude` you start there. `orochi hook-worktree` reads Claude's hook JSON on stdin; `OROCHI_SESSION_ID` (set by the daemon for its sessions) tells orochi sessions apart from plain ones.
Enter request: `{ "session_id": "orochi session id|null", "claude_session_id": "...", "cwd": "/abs", "name": "Claude's proposed name" }`.
- orochi session: the task gets a slot on its branch, or the one it already has (idempotent). A task with no branch yet takes Claude's `name` when it is a valid ref name no other task uses, else a neutral `<branch_prefix>task-<id suffix>`; never the task title, which the user may have renamed. PR tasks use the PR head. A failed slot is handed back and another tried.
- plain session (`session_id` null): the repo is found by `cwd`; the session gets a slot on `<branch_prefix><name>`, idempotent per `claude_session_id`. `404` if `cwd` is in no orochi clone.
`200` -> `{ "path": "/abs/wt/03", "slot_name": "03", "branch": "...", "created": true }`. The hook prints `path`. It retries the daemon three times, and if the daemon still cannot help it creates a worktree locally (`git worktree add -b`, under `wt/adhoc-*` in an orochi clone, else `.claude/worktrees/`), so `EnterWorktree` is never refused.
Codex sessions use the same machinery through MCP tools instead of hooks: `POST /internal/worktree-tool/enter` `{session_id, name?}` -> `{path, cwd, branch, slot, created, message}` and `POST /internal/worktree-tool/exit` `{session_id, action?: "keep"|"remove"}` -> `{released, kept_reason?, cwd, message}` (agent token; `403` for a session whose harness is not `codex`; `400` for another `action`). `cwd` is where the session works afterwards (the slot, or the clone root once it left). They are the `enter_worktree` / `exit_worktree` tools of `orochi mcp-approve --worktree-tools`, offered to Codex sessions only. A task on an OpenAI model starts at the clone root like any other.
Exit request: `{ "session_id": "...|null", "claude_session_id": "...", "path": "/abs" }` -> `200 { "released": bool, "kept_reason": "...?" }`. A clean slot with nothing unpushed goes back to the pool. Otherwise an orochi task keeps it, and a plain session's slot is marked `dirty` (offered for reset later; nothing is discarded). The hook always exits 0.

The hook command installed by the Claude adapter is `orochi snapshot --task <id> --token-file <data_dir>/run/<session>.token` (reason defaults to `stop`); it finds the daemon via `OROCHI_SOCKET` / `OROCHI_DAEMON_URL`, which the daemon sets in the session's environment, and always exits 0.

## M2: line comments

See `docs/api-m2.md` for the comments endpoints (`/api/tasks/:id/comments*`), the steering-message format and the `comment_*` WebSocket events.

## Task report

See `docs/report.md` for the task report (`/api/tasks/:id/report*`, the `report_item` WebSocket event and `POST /internal/report`, the `report` tool).

## M3: PR inbox

See `docs/api-m3.md` for `/api/prs*`, `/api/people*`, `/api/teams`, `/api/reports/ignoring`, `/api/forge/*`, task snooze, the extended `GET /api/inbox` (`group` etc.), the `pr_updated` / `forge_status` WebSocket events, the `[[forge]]` / `[notifications]` config and push notifications.


## M4: rules

See `docs/api-m4.md` for `/api/rules*`, the `rule_fired` WebSocket event, `rules.toml` and prompt templates. (Drafts, once part of M4, were removed.)

## PR inbox additions

See `docs/api-inbox.md` for `PrView.signals` (why a PR is in the inbox: reasons, new comments, failing checks, labels), the checks list and labels in the PR detail, `GET /api/prs/:forge/:owner/:repo/:number/diff`, `POST .../refresh` and `DELETE .../seen`.
