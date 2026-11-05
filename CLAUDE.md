# Conventions for agents working on orch

Read `docs/design.md` (product spec), `docs/decisions.md` (tech decisions) and `docs/api.md` (HTTP/WS contract) first. Target: milestone M4 (rules and drafts; `docs/api-m2.md`, `docs/api-m3.md`, `docs/api-m4.md` are API addenda).

## Crates

| Crate | Responsibility |
|---|---|
| `orch-core` | Pure domain types, `derive_turn`, `Event`, `TranscriptEntry`, `Config`. No IO beyond config parsing. Everything else depends on it. |
| `orch-store` | SQLite via sqlx (runtime queries, embedded migrations in `crates/orch-store/migrations`). Persists repos, slots, tasks, sessions, turns, transcript, permissions. |
| `orch-git` | `git` CLI wrapper: bare clone, worktree slot pool, lease/release, snapshot refs (`refs/orch/<task>/<n>`), structured diffs. |
| `orch-harness` | `Harness`/`HarnessSession` traits + Claude Code stream-json adapter. |
| `orch-forge` | `Forge` trait, GitHub/GHE client, `Poller`, event normalization, in-memory `fake::FakeForge` for tests. |
| `orch-daemon` | Supervisor, event bus, axum HTTP/WS API, `orch mcp-approve` MCP server implementation. |
| `orch-cli` | The `orch` binary (clap): `daemon`, `task new`, `snapshot`, `mcp-approve`, `token`, `tui`. Thin; logic lives in libs. |
| `orch-tui` | ratatui client (`orch tui`). Pure modules: `keymap`, `fuzzy`, `model`, `update` (reducer), `commands`, `diff`, `transcript`, `ui`; IO in `api` and `term`. Command ids/bindings mirror the web client. |
| `web/` | Svelte 5 + Vite + TS SPA (not a cargo crate). |

## Rules

- `docs/api.md` is the source of truth for the wire format. Change it in the same commit as the code that changes the API. Wire types live in `orch-core` (snake_case serde).
- Don't edit the root `Cargo.toml` unless necessary; common deps are already in `[workspace.dependencies]`. If you must add one, add it there and use `.workspace = true` in the crate.
- sqlx: runtime query API only (`sqlx::query(...)`), never `query!` macros.
- Errors: `thiserror` in libs, `anyhow` in bins/daemon glue. Logging: `tracing`. IDs: ULID newtypes from orch-core. Time: `chrono` UTC (`orch_core::Timestamp`).
- Never panic in request paths; no `unwrap` outside tests.
- Tests that touch git/sqlite must use `tempfile` and never the user's real `~/.config/orch` or data dir (set `ORCH_DATA_DIR`/`ORCH_CONFIG` or pass paths).

## Commands

```sh
cargo build
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings   # keep clean
cargo fmt --all
```

## Hard rule: live GitHub

Never run anything against the `example-org` GitHub org: no polls, API calls, live tests (`--ignored`), clones or pushes touching example-org/* repos. `involves:@me` searches reach example-org PRs, so do not run the forge live test or a forge-enabled daemon against github.com unless it is scoped to exclude that org. When in doubt, skip the live check and use the fakes.
