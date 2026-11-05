# orch

A personal, keyboard-first control plane for agent-driven development: a long-running Rust daemon that owns repos, a pool of git worktrees, Claude Code sessions and (later) a PR inbox, with a web client (and later a TUI) on top. See [docs/design.md](docs/design.md).

## Status

Pre-M1 skeleton. The workspace compiles; `orch-core` (domain types, events, config) is real; other crates are stubs being filled in. The API contract is in [docs/api.md](docs/api.md).

## Build

```sh
cargo build
cargo test
cargo clippy --workspace --all-targets
cargo run -p orch-cli -- --help      # binary is `orch`
```

Requires a recent stable Rust and the `git` CLI. The web client lives in `web/` (Svelte 5 + Vite).

## Layout

See [CLAUDE.md](CLAUDE.md) for crate responsibilities and conventions, and [docs/decisions.md](docs/decisions.md) for the decisions made so far.
