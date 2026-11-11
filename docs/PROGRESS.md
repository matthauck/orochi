# Progress

Overnight build, started 2026-11-04. The spec is [design.md](design.md), copied from the source doc at https://claude.ai/artifact/PH947mU1TigtBatAMnGrK2.

## Status by milestone

| Milestone | Status | Notes |
|---|---|---|
| M1: sessions and diffs | Done, tested end to end | Real `claude` (haiku) via stream-json. Permissions route through `mcp__orochi__approve`. Covered end to end: turn snapshots, all four diff views, resume after a daemon restart, idle reap, queued tasks. |
| M2: line-comment steering | Done, tested end to end | Select lines, comment, use the pending tray, send as a steer. The composed message matches byte for byte between Rust and TS. Comments re-anchor by quote after the next turn. |
| M3: PR inbox | Done, read-only live check | GitHub/GHE forge, poller with ETags, inbox groups, author tags, snooze, ignoring report, ntfy notifications, hash deep links. Live polling against github.com listed real PRs. |
| M4: rules and gates | Done, tested with fakes | `rules.toml`, start/wake/notify/tag actions, prompt templates, a separate agent token for `/internal/*`. (Drafts and the approval gate were removed afterwards, see `docs/decisions.md`.) Example rules are in `docs/examples/` and disabled by default. |
| M5: TUI and polish | Done | **Done:** `orochi tui` (ratatui + crossterm, `crates/orochi-tui`): live over socket/HTTP + WS, inbox/board/tree/tasks views, transcript tail with collapsed tool calls, permission approvals, force-done confirm, diff pager (built-in colors or `delta`), palette with `>`/`#` prefixes, Helix keymap sharing web command ids, `o` Helix handoff (tmux window or suspend), `w` web deep link, `--dump` headless render. **Also done:** optional signed webhook listener (`[webhook]`, `POST /webhook/github` triggers a targeted re-poll), hourly retention sweep (snapshot refs, `forge_events`; audit/transcripts kept), persisted forge ETag cache. **Also done:** the `claude-tmux` harness (interactive `claude` in a detached tmux session per orochi session; transcript-JSONL tailing for events, `PermissionRequest` hook for approvals, `orochi attach <task>`, `GET /api/tasks/:id/attach`; select with `default_harness` / `harnesses.<kind>` / `.orochi/repo.toml` / `harness` on task create). Live-tested with haiku (start, multi-line paste, two turns, `/exit`); the permission hook was verified against the real claude with a stub but not through a full daemon+tmux run. Limitations are listed in `crates/orochi-harness/PROTOCOL.md` (no token streaming, turns typed in the pane are recorded but not shown as running, dialogs that bypass the hook wait in the pane, folder-trust dialog is auto-accepted, slower start-up). **Also done (TUI):** line comments in the diff pager (`v`/`c` line mode, pending tray, send as steer through the daemon's composer, re-anchored cards) and a rules view (`space u`: list, enable/disable, reload, recent firings); see `docs/tui.md`. TUI gaps: comment bodies are single-line, line mode and comments bypass `delta`, no PR detail beyond a summary, `difftastic` unsupported (it needs file pairs, not a piped diff), hunk jumps are unavailable with `delta`. |

Test counts after the M5 polish and the tmux adapter: 234 Rust tests (clippy `-D warnings` clean) and 100 vitest tests (`svelte-check` reports 0 errors).

## Decisions made without asking (open questions in the spec)
- **Web stack:** a TypeScript SPA (Svelte 5 + Vite), not Leptos.
- **Rule prompts:** live in the config dir (`prompts/`), not as per-repo skills.
- **Review tasks:** check out the PR head (`refs/pull/N/head`) in a leased slot.
- **Hosts:** one daemon per host.
- Full list in [decisions.md](decisions.md).

## Known gaps / follow-ups
- **Octobot change events** (`[forge.octobot]`, `crates/orochi-octobot`) are implemented and tested with fakes only (never against a real octobot server). The `octobot_events` git dependency is pinned to a commit on octobot `main` (the merge of `tanium/octobot#481`); bump the `rev` in the root `Cargo.toml` to pick up client changes.
- Webhooks for a PR the poller has never seen fall back to a full poll cycle, and check events for fork PRs (GitHub lists no PR) are ignored until the next poll.
- Rules don't fire on a forge's first sync. Rule firings skipped for lack of capacity aren't retried.
- The agent token is defence in depth, not a sandbox: sessions run as your user.
- The task header's PR link for a real task linked to a real PR is untested. Real PRs only map to a repo when that repo is registered with `orochi repo add`.
- Owners can be excluded (`exclude_owners` per `[[forge]]`, empty by default): searches add `-org:`/`-user:` qualifiers, results are dropped, per-repo forge calls fail with `Excluded` before any request, webhooks/`repo add` are refused, and stored data is purged at startup. Only fakes/mock servers are used in tests.
- Web-side details: [integration-findings.md](integration-findings.md).

## Try it
See the quickstart in [README.md](../README.md). In short: `cargo build`, `(cd web && npm install && npm run build)`, `orochi daemon`, `orochi token --url`, then `orochi repo add <url>` and open the URL. To see the UI without a daemon, run `cd web && npm run dev:mock`.
