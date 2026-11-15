# Conventions for agents working on orochi

Read `docs/design.md` (product spec), `docs/decisions.md` (tech decisions) and `docs/api.md` (HTTP/WS contract) first. Target: milestone M4 (rules; `docs/api-m2.md`, `docs/api-m3.md`, `docs/api-m4.md` are API addenda).

## Crates

| Crate | Responsibility |
|---|---|
| `orochi-core` | Pure domain types, the `TaskStatus` state machine (`task_status.rs`), `Event`, `TranscriptEntry`, `Config`. No IO beyond config parsing. Everything else depends on it. |
| `orochi-store` | SQLite via sqlx (runtime queries, embedded migrations in `crates/orochi-store/migrations`). Persists repos, slots, tasks, sessions, turns, transcript, permissions. |
| `orochi-git` | `git` CLI wrapper: bare clone, worktree slot pool, lease/release, snapshot refs (`refs/orochi/<task>/<n>`), structured diffs. |
| `orochi-harness` | `Harness`/`HarnessSession` traits + Claude Code stream-json adapter. |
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

`main` is linear: no merge commits. Rebase a branch (including agent worktree branches) onto `main` and land it with `git merge --ff-only` or `git cherry-pick`; never a plain `git merge` or `git pull` that creates a merge commit (use `git pull --rebase`). Squash fixup commits before landing; each commit on `main` should build and pass the checks below.

## Commands

```sh
cargo build
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings   # keep clean
cargo fmt --all
cd web && npm run check && npm test && npm run build   # when web/ changed
```

CI (`.github/workflows`) runs all of these. After pushing to `main`, find the run for your commit (`gh run list --commit <sha>`; reading this repo's own CI is fine under the rule below) and see it through: if it fails, fix it forward before moving on, even when the failure looks unrelated, since `main` stays red for everyone until someone does.

## Hard rule: live GitHub

Do not run anything against live GitHub: no polls, API calls, live tests (`--ignored`), clones or pushes against real repos. Use the fakes (`orochi_forge::fake`, mock servers). A git-ignored `CLAUDE.local.md` may name orgs that must never be touched; it takes precedence. When in doubt, skip the live check.
