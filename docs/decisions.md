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
