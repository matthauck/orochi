# Conventions for agents working on orochi

Read `docs/design.md` (product spec), `docs/decisions.md` (tech decisions) and `docs/api.md` (HTTP/WS contract) first. Target: milestone M4 (rules; `docs/api-m2.md`, `docs/api-m3.md`, `docs/api-m4.md` are API addenda).

## Crates

| Crate | Responsibility |
|---|---|
| `orochi-core` | Pure domain types, the `TaskStatus` state machine (`task_status.rs`), `Event`, `TranscriptEntry`, `Config`. No IO beyond config parsing. Everything else depends on it. |
| `orochi-store` | SQLite via sqlx (runtime queries, embedded migrations in `crates/orochi-store/migrations`). Persists repos, slots, tasks, sessions, turns, transcript, permissions. |
| `orochi-git` | `git` CLI wrapper: bare clone, worktree slot pool, lease/release, snapshot refs (`refs/orochi/<task>/<n>`), structured diffs. |
| `orochi-harness` | `Harness`/`HarnessSession` traits, `HarnessCapabilities`, and the adapters: Claude Code stream-json (`claude/`, `PROTOCOL.md`), claude-tmux (`tmux/`) and Codex app-server (`codex/`, `CODEX_PROTOCOL.md`). |
| `orochi-forge` | `Forge` trait, GitHub/GHE client, `Poller`, event normalization, in-memory `fake::FakeForge` for tests. |
| `orochi-daemon` | Supervisor, event bus, axum HTTP/WS API, `orochi mcp-approve` MCP server implementation. |
| `orochi-cli` | The `orochi` binary (clap): `daemon`, `task new`, `snapshot`, `mcp-approve`, `session`, `tui`, `profile` (remote daemons over SSH tunnels, `tunnel.rs`). Thin; logic lives in libs. |
| `orochi-tui` | ratatui client (`orochi tui`). Pure modules: `keymap`, `fuzzy`, `model`, `update` (reducer), `commands`, `diff`, `transcript`, `ui`; IO in `api` and `term`. Command ids/bindings mirror the web client. |
| `web/` | Svelte 5 + Vite + TS SPA (not a cargo crate). |

## Rules

- `docs/api.md` is the source of truth for the wire format. Change it in the same commit as the code that changes the API. Wire types live in `orochi-core` (snake_case serde).
- Don't edit the root `Cargo.toml` unless necessary; common deps are already in `[workspace.dependencies]`. If you must add one, add it there and use `.workspace = true` in the crate.
- sqlx: runtime query API only (`sqlx::query(...)`), never `query!` macros.
- Errors: `thiserror` in libs, `anyhow` in bins/daemon glue. Logging: `tracing`. IDs: ULID newtypes from orochi-core. Time: `chrono` UTC (`orochi_core::Timestamp`).
- Never panic in request paths; no `unwrap` outside tests.
- Tests that touch git/sqlite must use `tempfile` and never the user's real `~/.config/orochi` or data dir (set `OROCHI_DATA_DIR`/`OROCHI_CONFIG` or pass paths).
- Daemon tests are timing-sensitive on CI's slower runners, so a race that never shows locally fails there. A `FakeHarness::scripted` turn plays out the instant a message is sent: never assert on state between two turns (a cancel, an `errored` agent state) while the next turn is scripted to change it. Script that turn empty (`vec![]`) to hold it open, check, then drive it with `fake.emit(...)`. Wait for state with `wait_for`, never a fixed sleep.

## Git history

`main` is linear: no merge commits, and no direct pushes to it; every change lands through a pull request. Work on a branch (agent worktree branches included) and keep it rebased onto `origin/main` (`git pull --rebase`, never a plain `git merge` or `git pull` that creates a merge commit). Squash fixup commits before opening the PR; each commit should build and pass the checks below. Merge the PR with squash or rebase, never a merge commit.

## Commands

```sh
cargo build
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings   # keep clean
cargo fmt --all
cd web && npm run check && npm test && npm run build   # when web/ changed
```

CI (`.github/workflows`) runs all of these on every PR; the `Service` and `Web` jobs must be green to merge. CodeQL also runs and must finish before GitHub lets a PR merge, but it is slow (the Swift analysis can take half an hour). After pushing a PR branch, call the orochi `ci_status` tool with `expect_checks: ["Service", "Web"]` (so it does not wait for CodeQL) and do not watch CI yourself (no `gh run watch`, no `gh pr checks --watch`). When you are to merge, do it once those two pass with `gh pr merge <n> --squash --auto --delete-branch`: GitHub merges it when CodeQL is done, and you need not wait. Auto-merge does not test the PR again against a newer `main`, so when PRs in flight touch the same code, let the first land and rebase the next onto it before turning auto-merge on for it. If a check fails, fix it on the branch and push again, even when the failure looks unrelated, since `main` stays red for everyone until someone does.

This repo's own PRs are the one use of GitHub the rule below allows: opening, updating and merging them, and reading them with `gh` (`gh pr view`, `gh pr checks`, `gh run view --log-failed` for a failing check's log, as `ci_status` suggests). The rule still applies to every other repo.

## Hard rule: live GitHub

Do not run anything against live GitHub: no polls, API calls, live tests (`--ignored`), clones or pushes against real repos. Use the fakes (`orochi_forge::fake`, mock servers). A git-ignored `CLAUDE.local.md` may name orgs that must never be touched; it takes precedence. When in doubt, skip the live check.
