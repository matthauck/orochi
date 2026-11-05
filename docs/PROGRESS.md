# Progress

Overnight build, started 2026-11-04. The spec is [design.md](design.md), copied from the source doc at https://claude.ai/artifact/PH947mU1TigtBatAMnGrK2.

## Status by milestone

| Milestone | Status | Notes |
|---|---|---|
| M1: sessions and diffs | Done, tested end to end | Real `claude` (haiku) via stream-json. Permissions route through `mcp__orch__approve`. Covered end to end: turn snapshots, all four diff views, resume after a daemon restart, idle reap, queued tasks. |
| M2: line-comment steering | Done, tested end to end | Select lines, comment, use the pending tray, send as a steer. The composed message matches byte for byte between Rust and TS. Comments re-anchor by quote after the next turn. |
| M3: PR inbox | Done, read-only live check | GitHub/GHE forge, poller with ETags, inbox groups, author tags, snooze, ignoring report, ntfy notifications, hash deep links. Live polling against github.com listed real PRs. |
| M4: rules and gates | Done, tested with fakes | `rules.toml`, start/wake/notify/tag actions, prompt templates, drafts to approve (review, reply, push, open_pr), approval-only outward actions, a separate agent token for `/internal/*`. Example rules are in `docs/examples/` and disabled by default. |
| M5: TUI and polish | TUI done, rest not started | **Done:** `orch tui` (ratatui + crossterm, `crates/orch-tui`): live over socket/HTTP + WS, inbox/board/tree/tasks/drafts views, transcript tail with collapsed tool calls, permission approvals, draft approve/discard with a what-will-be-sent confirm, force-done confirm, diff pager (built-in colors or `delta`), palette with `>`/`#` prefixes, Helix keymap sharing web command ids, `o` Helix handoff (tmux window or suspend), `w` web deep link, `--dump` headless render. **Remaining:** webhook ingest, tmux fallback adapter, retention/pruning polish. TUI gaps: no line comments (M2) or rules view, no PR detail beyond a summary, `difftastic` unsupported (it needs file pairs, not a piped diff), hunk jumps are unavailable with `delta`. |

Test counts at the M5 TUI commit: 200 Rust tests (clippy `-D warnings` clean) and 99 vitest tests (`svelte-check` reports 0 errors).

## Decisions made without asking (open questions in the spec)
- **Web stack:** a TypeScript SPA (Svelte 5 + Vite), not Leptos.
- **Rule prompts:** live in the config dir (`prompts/`), not as per-repo skills.
- **Review tasks:** check out the PR head (`refs/pull/N/head`) in a leased slot.
- **Hosts:** one daemon per host.
- Full list in [decisions.md](decisions.md).

## Known gaps / follow-ups
- Slots left dirty after a failed release are never re-leased, and there is no "approve resetting the dirty slot" flow.
- Quiet hours drop notifications instead of deferring them. ETags are kept in memory only.
- Rules don't fire on a forge's first sync. Rule firings skipped for lack of capacity aren't retried.
- The agent token is defence in depth, not a sandbox: sessions run as your user.
- The PR tab on a real task linked to a real PR is untested. Real PRs only map to a repo when that repo is registered with `orch repo add`.
- There are no CLI subcommands for `:push` / `:pr open` (only web commands and endpoints).
- `example-org/*` PRs return 403 until the `gh` token is SAML-authorized for that org.
- Web-side details: [integration-findings.md](integration-findings.md).

## Try it
See the quickstart in [README.md](../README.md). In short: `cargo build`, `(cd web && npm install && npm run build)`, `orch daemon`, `orch token --url`, then `orch repo add <url>` and open the URL. To see the UI without a daemon, run `cd web && npm run dev:mock`.
