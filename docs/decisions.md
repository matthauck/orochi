# Decisions

One line each; add new ones at the bottom with a date.

- **Rust 2021 workspace, crates per design spec** (`orch-core/store/git/harness/forge/daemon/cli/tui`); binary `orch` lives in orch-cli. Matches the spec's suggested layout so ownership is clear for parallel work.
- **tokio** for async: the ecosystem default; axum, sqlx and reqwest all build on it.
- **axum (ws feature)** for HTTP/WS: tokio-native, tower middleware, first-class WebSocket support.
- **sqlx + sqlite, runtime query API only** (no `query!` macros), embedded `sqlx::migrate!`: no build-time DB needed, so parallel agents never fight over `DATABASE_URL`.
- **git via the `git` CLI** (gix later): behaves exactly like the user's git (worktrees, hooks, config), lowest risk for M1.
- **serde/serde_json; `rename_all = "snake_case"`** everywhere on the wire; one consistent JSON style for the web client.
- **anyhow in binaries/daemon glue, thiserror in libraries**: typed errors at crate boundaries, ergonomic errors at the edges.
- **IDs: ULID strings** (`ulid` crate, newtypes in orch-core): sortable by creation time, URL-safe, human-copyable.
- **Time: chrono** (`DateTime<Utc>`, RFC 3339 on the wire): ubiquitous and has sqlx support.
- **Logging: tracing** + tracing-subscriber (env-filter).
- **Web client: Svelte 5 + Vite + TypeScript in `/web`**: small, fast, good fit for keyboard-heavy UI; built by a separate agent.
- **Permission routing via stdio MCP**: claude is started with `--mcp-config <generated.json>` that runs `orch mcp-approve --session <id> --daemon <url>`; it speaks MCP JSON-RPC on stdio, exposes tool `approve` (seen as `mcp__orch__approve`), and forwards each call to the daemon with a blocking long-poll `POST /internal/permissions` until the user decides.
- **Config/data locations**: config `~/.config/orch/config.toml` (`ORCH_CONFIG`), data `~/.local/share/orch` (`ORCH_DATA_DIR`) holding the sqlite db; repos under `~/src/<forge-host>/<owner>/<repo>/`; default bind `127.0.0.1:7878`.
- **Bearer token auth**: generated on first start, stored 0600 in the data dir; web client takes it once via `?token=` and stores it. Simple and adequate for a single-user, localhost/tailnet daemon.
- **Transcript entries are stored by the daemon in SQLite** (with per-task `seq`), in a harness-agnostic shape (`TranscriptEntry`): lets the API serve and replay transcripts without parsing harness files.
- **`docs/api.md` is the contract** between daemon and web client; change it first, then code.
- **orch-store (2026-11-05)**: timestamps stored as fixed-width RFC 3339 nanosecond TEXT (lexicographic == chronological, lossless); enums snake_case TEXT; JSON payloads TEXT. Inbox and `TaskView` are computed from tasks + sessions + permissions via `derive_turn` (no inbox table); snooze is `tasks.snoozed_until`. Slot lease is a single atomic `UPDATE ... RETURNING`. In-memory store uses a single pooled connection.

## orch-git (2026-11-05)

- **Snapshot temp index is seeded from a copy of the real index** (`<gitdir>/index`, kept in the gitdir, deleted after), so `git add -A` reuses the stat cache; the real index is never written. `refs/orch/<task>/<n>` live in the shared bare repo; task ids must match `[A-Za-z0-9_-]+`.
- **Slot release detaches at `origin/<default>`** (not the old HEAD), then `git clean -fdx -e <exclude>...` and `git reset --hard`. Unsafe slots (uncommitted changes or commits not on any `--remotes` ref) return `ReleaseOutcome::NeedsConfirmation{status}` with no side effects unless `force`.
- **Local paths / `file://` remotes** map to host `local`, owner = parent dir name. `ssh://`/scp/https map to `<host>/<owner(/subgroups)>/<repo>`.
- **Diff JSON (orch-git `Diff`)**: `{from_commit, to_commit|null, stats{files,additions,deletions}, files[]}`; the daemon adds `task_id`, `from`, `to`. File: `{path, old_path|null, status: added|modified|deleted|renamed, language|null, binary, additions, deletions, hunks[]}`; hunk: `{old_start, old_lines, new_start, new_lines, header, lines[]}`; line: `{kind: add|del|ctx, old|null, new|null, text}`. This matches docs/api.md exactly; `from_commit` is a tree id if the left side is the live tree. Paths come from `git diff --name-status -z` (no quoting problems), hunks from `--patch`; mode-only changes appear as `modified` with no hunks; `\ No newline` markers are dropped.
- **`.orch/repo.toml`**: `pool_size`, `default_harness`, `clean_exclude` (default `["target","node_modules"]`), `[hooks] setup/teardown` (shell strings run via `sh -c` in the slot; env `ORCH_BRANCH`, `ORCH_DEFAULT_BRANCH` for setup).
- **orch-harness (2026-11-04)**: Claude adapter verified against claude 2.1.312. Interrupt = stream-json `control_request{subtype:interrupt}` on stdin (process survives; turn ends with `terminal_reason: aborted_streaming`), SIGINT to the process group only as fallback. Queued stdin messages run as subsequent turns. Permissions come only via the `mcp__orch__approve` MCP tool, so `ClaudeAdapter` never emits `HarnessEvent::PermissionRequest`. `init` repeats every turn and `total_cost_usd` is cumulative, so the adapter dedups `Init` and reports per-turn cost deltas. `PermissionReply` wraps the oneshot so `HarnessEvent` is `Clone`. Details in `crates/orch-harness/PROTOCOL.md`.

## orch-daemon / orch-cli (2026-11-04)

- **One actor task per session** owns the `HarnessSession`; commands (send/interrupt/shutdown) arrive on an mpsc, events are consumed in the same `select!`. Assistant deltas are coalesced into one transcript entry per message (`partial: true`, flushed at most every 150ms, finalised at tool use / turn end). Turns in flight are counted (`pending_turns`) so a queued steer keeps the state `running` across the intermediate `TurnEnd`.
- **Snapshots**: the harness `TurnEnd` always records a turn; the Stop/PostToolUse hook (`/internal/snapshot`) is a safety net that only records when no turn is in flight and the tree changed, serialized with a per-task lock, so the two never duplicate.
- **Permissions** are in-memory oneshots keyed by permission id, backed by the store; a dropped long-poll or a dead session denies them. `remember` stores `(tool, exact command)` for Bash and `(tool)` otherwise.
- **Restart**: shutdown stops processes but leaves sessions marked active; on start stale pending permissions are denied, turns that were mid-flight are marked interrupted (state idle) and sessions with a harness id are resumed (up to `max_sessions`; the rest lazily on the next message). Idle reap = process shutdown with state untouched; the next message resumes it.
- **Config additions** (orch-core): `permission_modes` (per task kind, default review/triage = `plan`), `snapshot_retention_days` (default 7).
- **Hook/MCP wiring**: the daemon passes `ORCH_DAEMON_URL`, `ORCH_TOKEN_FILE`, `ORCH_SOCKET` in each session's env; the `orch` binary used for `mcp-approve`/`snapshot` is `$ORCH_BIN` or the daemon's own executable.

## orch-forge (2026-11-05)

- **`Forge` trait** takes `&PrRef` for `pr_detail`/`post_review` and adds a provided `rate_limit()`; `GitHubForge` additionally has `current_user()` (the daemon passes that login as `me` to the poller). Own types live in orch-forge (`PrRef`, `PrDetail`, `MyRole` incl. `Mentioned`, ...); orch-core's `PrRole` has no `Mentioned`, so the daemon maps it when persisting.
- **REST for everything except review threads** (GraphQL `reviewThreads`, which carries resolved/outdated state and the owning review id). Detail = pull + reviews + issue comments + threads in parallel, then check-runs and legacy commit statuses for the head sha. Check conclusion: any pending -> `Pending`; else any failed (failure/timed_out/cancelled/action_required/error) -> `Failure`; else `Success`; no checks -> `None`.
- **Auth order**: explicit config token, then `GH_ENTERPRISE_TOKEN`/`GITHUB_ENTERPRISE_TOKEN` (non-github.com hosts only), `GH_TOKEN`, `GITHUB_TOKEN`, then `gh auth token --hostname <host>`. GHE URLs: `https://<host>/api/v3` and `/api/graphql`. Searches use `@me`, open PRs only.
- **Polling cost**: searches and notifications use ETag conditional requests (a 304 does not consume rate limit); last `x-ratelimit-*` is exposed via `rate_limit()` and exhaustion is `ForgeError::RateLimited{reset}`. Pagination follows `Link: rel=next`, capped at `max_pages` (10).
- **`diff_to_events`** is pure. First sight of a PR (no prev) only emits `ReviewRequested` (if I am requested), so restarts/new PRs don't replay history. My own reviews/comments never produce events; inline comments that arrive with a newly submitted review are folded into its `ReviewSubmitted`. `ChecksCompleted` fires when the conclusion becomes success/failure and differs from prev (or the sha changed).
- **`Poller`** keeps `PollState{seen: PrRef -> PrDetail, notifications_since}`; the last `PrDetail` doubles as the diff baseline (persist with `to_details`/`from_details`). It fetches detail only when search/notification `updated_at` is newer than the stored one, and force-refreshes tracked open PRs that dropped out of the searches (that is how merges/closes are noticed). Per-PR failures (e.g. SAML 403) are returned in `errors`, only rate limiting aborts the cycle. Tracked PRs that are no longer open are never refetched (state is not pruned yet).
- Live smoke test: `cargo test -p orch-forge --test live -- --ignored --nocapture` (read-only).

## M3 PR inbox (2026-11-05)

- **PR mirror is the poller baseline**: `prs.detail` stores the last forge `PrDetail`; on start `PollState` is rebuilt from it, so restarts replay nothing. A forge with no stored PRs and no `forge_state` row is in "first sync" and sends no notifications for pre-existing state. HTTP ETags stay in-memory.
- **Inbox membership is computed, not stored** (like tasks): `my_prs` needs `attention_since > last_seen` (bumped on others' reviews/comments/CI failure, cleared by "seen"); `review_requests` while a review is requested of me (stays after opening, feeds the ignoring report); `watching` = watched, non-muted author with `last_activity > last_seen`. Snooze = time and/or until-activity; any poll event (PR) or agent state change (task) wakes an until-activity snooze.
- **Watched authors extend the searches**: `Forge::search_by_author` (default empty) + `Poller.watched_authors` (max 20) so `watch` finds PRs I am not otherwise involved in.
- **Forge runtime is injectable**: `AppState::register_forge(cfg, Connector)`; production uses `github_connector`, tests the in-memory `orch_forge::fake::FakeForge`. Connect failures are retried each poll and surface in `GET /api/forge/status`; per-PR failures (SAML 403) are listed, not fatal.
- **PR tasks**: `tasks.pr_number` + repo links a task to a PR; the slot is prepared with `orch_git::prepare_slot_for_pr` (fetch `refs/pull/N/head` into `refs/orch/pr/N`, outside `refs/remotes/origin/*` so `fetch --prune` keeps it). Review tasks get a throwaway branch and the configured read-only permission mode; work tasks use the PR's head branch.
- **Notifications** never touch the bus path: producers push `Candidate`s on an unbounded channel to `NotifyHub`, which coalesces per window, applies per-kind toggles and drops (not defers) during quiet hours. Permission pushes carry only the tool name. ntfy headers are RFC 2047 encoded when non-ASCII.


## M4 rules and drafts (2026-11-05)

- **Drafts are the only outward path.** Agents get MCP tools (`draft_review`, `draft_reply`, `propose_push`, `propose_pr`) that POST to `/internal/drafts`; `AppState::approve_draft` (user-authenticated `POST /api/drafts/:id/approve`) alone calls forge write methods or `git push`. Rules reuse `open_pr_task`/`send_message` and have no approval path.
- **Separate agent token.** Sessions get `<data_dir>/agent-token` (regenerated each daemon start), accepted only under `/internal/*`, so injected instructions cannot call `/api/drafts/:id/approve` with the credentials in the session env. Not a sandbox (same OS user); containers stay a later option.
- **Exactly-once approval**: `pending -> approving` by a conditional UPDATE, then execute, then `approved` (or back to `pending` with `error`). Optional `rev` pins what the user confirmed; push approval re-verifies the branch sha and pushes `<sha>:refs/heads/<branch>` without force, never the default branch.
- **Draft tools are pre-allowed** (`--allowedTools` plus daemon-side auto-allow in `/internal/permissions`, audited) so read-only review sessions can propose without prompts; `approve` is never pre-allowed.
- **Rules**: `rules.toml` parsed rule-by-rule (one bad rule is shown with its error, others still work; a syntax error keeps the previous set). UI enable toggles are DB overrides, the file is never rewritten. Hot reload by 3 s mtime polling of `rules.toml` + `prompts/`. Forge events reach the engine over an in-process unbounded channel fed by `apply_poll` (not the wire `Event` bus), first sync suppressed like notifications.
- **Limits**: per-rule `max_per_hour` (default 5, counted from `rule_firings`), global cap = sessions currently mid-turn vs `max_sessions`, dedupe by a partial unique index on `(rule, dedupe_key)` where `outcome='fired'` (key: rule|PR|event|head sha|review/comment id). Every outcome, including skips, is a `rule_firings` row, an audit entry and a `rule_fired` event.
- **Templates**: plain `{{var}}` substitution, single pass (forge text can't inject variables), prompt files resolved under the config dir without `..`; a fixed preamble marks forge text untrusted. `draft_only = false` is a load error.
- **Owner exclude list**: per-forge `exclude_owners` (default `["example-org"]`, case-insensitive, explicit value replaces the default) is enforced in `orch-forge` itself (negative search qualifiers, result filtering, `ForgeError::Excluded` before any request) and again by the daemon (`ExcludingForge` wrapper, poller filter, webhook/repo-add refusal, startup purge), so excluded orgs cannot reach the API by any path.
