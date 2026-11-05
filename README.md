# orch

A personal, keyboard-first control plane for agent-driven development: a long-running Rust daemon that owns repos, a pool of git worktrees, Claude Code sessions and (later) a PR inbox, with a web client (and later a TUI) on top. See [docs/design.md](docs/design.md).

## Status

M1 daemon + CLI implemented: repo registry (bare clones + worktree pool), tasks leased to slots, Claude Code sessions over stream-json with permission routing, turn snapshots and diffs, HTTP/WS/Unix-socket API ([docs/api.md](docs/api.md)). The web client in `web/` is built separately.

## Build

```sh
cargo build                                   # binary: target/debug/orch
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
(cd web && npm install && npm run build)      # optional: web client, served by the daemon
```

Requires a recent stable Rust, the `git` CLI and Claude Code (`claude` >= 2.1) logged in.

## Quickstart

```sh
export PATH="$PWD/target/debug:$PATH"
orch daemon                          # detached; add --foreground to stay attached (logs: <data dir>/daemon.log)
orch token --url                     # prints http://127.0.0.1:7878/?token=...  (open it: the web client stores the token)
orch repo add git@github.com:you/project.git     # bare clone + 3 worktree slots under ~/src/<host>/<owner>/<repo>
orch repo list
orch task new --repo project "Fix the flaky test in tests/net.rs"
orch task list
```

Then open the URL from `orch token --url` in a browser to watch the transcript, approve permission prompts and review diffs. `orch service install` writes a launchd plist (macOS) or systemd user unit (Linux) and prints the command to load it.

Config is optional: `~/.config/orch/config.toml` (override with `ORCH_CONFIG`), data in `~/.local/share/orch` (`ORCH_DATA_DIR`): `bind`, `repos_root`, `pool_size`, `branch_prefix`, `model`, `permission_mode`, `permission_modes`, `idle_reap_minutes`, `snapshot_retention_days`, `web_dir` (or `ORCH_WEB_DIR`). See `crates/orch-core/src/config.rs`.

### PR inbox and notifications (M3)

Off by default. Add a forge (uses `GH_TOKEN`/`GITHUB_TOKEN` or your `gh auth login` unless `token` is set) and, optionally, push notifications via [ntfy](https://ntfy.sh):

```toml
[[forge]]
id = "github"
kind = "github"
host = "github.com"          # or a GHE host; optional api_url / graphql_url overrides
poll_interval_secs = 60

[notifications]
backend = "ntfy"             # "none" (default) | "ntfy"
ntfy_url = "https://ntfy.sh" # or your self-hosted server
topic = "orch-some-long-random-topic"
# token = "tk_..."           # for protected topics
quiet_hours = "22:00-07:00"  # local time; nothing is pushed in this window
web_base_url = "http://my-box.tailnet.ts.net:7878"  # deep links: /#/task/<id>, /#/pr/<forge>/<owner>/<repo>/<n>
long_run_secs = 60           # "turn finished" pushes only after runs at least this long
coalesce_secs = 10           # bursts become one push

[notifications.kinds]        # all default to true
permission = true
turn_finished = true
changes_requested = true
ci_failed = true
review_requested = true
```

`POST /api/forge/poll` polls immediately; `GET /api/forge/status` shows the last poll, rate limit and errors. Add a repo with `orch repo add` for the PRs' `owner/repo` to open review tasks from a PR.

## Layout

See [CLAUDE.md](CLAUDE.md) for crate responsibilities and conventions, and [docs/decisions.md](docs/decisions.md) for the decisions made so far.
