# orch

A personal, keyboard-first control plane for agent-driven development: a long-running Rust daemon that owns repos, a pool of git worktrees, Claude Code sessions and (later) a PR inbox, with a web client (and later a TUI) on top. See [docs/design.md](docs/design.md).

## Status

M1-M4 implemented (M4: rules, drafts and approval gates; see below). M1 daemon + CLI: repo registry (bare clones + worktree pool), tasks leased to slots, Claude Code sessions over stream-json with permission routing, turn snapshots and diffs, HTTP/WS/Unix-socket API ([docs/api.md](docs/api.md)). The web client in `web/` is built separately.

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
orch task new --repo project --harness claude-tmux "Try the interactive harness"
orch attach flaky            # tmux attach to a claude-tmux task (id or title substring)
```

Then open the URL from `orch token --url` in a browser to watch the transcript, approve permission prompts and review diffs. `orch service install` writes a launchd plist (macOS) or systemd user unit (Linux) and prints the command to load it.

Config is optional: `~/.config/orch/config.toml` (override with `ORCH_CONFIG`), data in `~/.local/share/orch` (`ORCH_DATA_DIR`): `bind`, `repos_root`, `pool_size`, `branch_prefix`, `model`, `permission_mode`, `permission_modes`, `default_harness` / `harnesses` / `tmux_bin` / `tmux_socket` (see below), `idle_reap_minutes`, `snapshot_retention_days`, `forge_event_retention_days`, `web_dir` (or `ORCH_WEB_DIR`). See `crates/orch-core/src/config.rs`.

### Interactive harness (`claude-tmux`)

By default each task runs headless `claude -p` (stream-json). With `default_harness = "claude-tmux"` (global), `[harnesses] review = "claude-tmux"` (per task kind), `default_harness = "claude-tmux"` in a repo's `.orch/repo.toml`, or `orch task new --harness claude-tmux`, the session instead runs interactive `claude` in a detached tmux session `orch-<session id>` in the slot, and `orch attach <task>` drops you into that pane. Needs `tmux` (a task that selects it without tmux fails with a clear error). Events come from tailing claude's transcript file; permission prompts still go to orch through a `PermissionRequest` hook. Known limits (turns you type yourself are not tracked as running, no streaming text, start-up takes a few seconds, orch accepts claude's folder-trust prompt for the slot) are in [`crates/orch-harness/PROTOCOL.md`](crates/orch-harness/PROTOCOL.md).

### PR inbox and notifications (M3)

Off by default. Add a forge (uses `GH_TOKEN`/`GITHUB_TOKEN` or your `gh auth login` unless `token` is set) and, optionally, push notifications via [ntfy](https://ntfy.sh):

```toml
[[forge]]
id = "github"
kind = "github"
host = "github.com"          # or a GHE host; optional api_url / graphql_url overrides
poll_interval_secs = 60
# Owners/orgs (case-insensitive) that never reach the forge API. Default ["example-org"] even if
# omitted; setting it replaces the default, and [] disables exclusion.
exclude_owners = ["example-org"]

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

Optional webhook accelerator (a separate listener, only `POST /webhook/github`, HMAC-verified; polling remains the baseline):

```toml
[webhook]
enabled = true
bind = "127.0.0.1:7879"
secret = "a long random string"   # or ORCH_WEBHOOK_SECRET; same value as in the GitHub webhook
```

`POST /api/forge/poll` polls immediately; `GET /api/forge/status` shows the last poll, rate limit and errors. Add a repo with `orch repo add` for the PRs' `owner/repo` to open review tasks from a PR.

### Rules and drafts (M4)

Rules map forge events to actions in `~/.config/orch/rules.toml` (path: `[rules] path`; nothing is created for you). Examples that ship **disabled** are in `docs/examples/` (`rules.toml` plus `prompts/pre-review.md`, `address-feedback.md`, `ci-triage.md`); copy what you want and enable it per rule.

```toml
[[rule]]
name = "pre-review watched authors"
on = "ReviewRequested"
when = { author_tag = "watch", repo = "*" }
do = { start_task = { kind = "review", prompt = "prompts/pre-review.md", draft_only = true } }
```

Actions: `start_task`, `wake_task`, `notify`, `tag`. Prompts are templates (`{{pr.title}}`, `{{checks.failed}}`, ...; full list in [docs/api-m4.md](docs/api-m4.md)). Edit the file and it reloads within a few seconds (or `POST /api/rules/reload`); the web Rules view (`space u`) toggles rules and shows recent firings. Limits: `max_per_hour` per rule (default 5), `max_sessions` globally, and one firing per rule + PR + event + head sha.

**Nothing leaves your machine without your approval.** Agents propose reviews, replies, pushes and PRs through the `orch` MCP tools; each becomes a draft in the inbox group "Drafts to approve" (web: `space d`). Review and edit it, then `y` approves (a confirm step shows exactly what will be sent; `y` again confirms) or `x` discards. Rules can create drafts but never approve them, and agent sessions use a token that cannot call the approval endpoint. `POST /api/tasks/:id/drafts/push` and `.../drafts/open_pr` (`:push`, `:pr open` in the web command line) make your own pushes go through the same view. Every approval and outward action is in the audit log.

### Terminal UI (M5)

```sh
orch tui                         # needs a running daemon (`orch daemon`)
orch tui --dump --keys "space b" # render one frame as text and exit (debugging / scripts)
```

Connects over the daemon's Unix socket (HTTP fallback via `ORCH_DAEMON_URL`), reads the token from the data dir and keeps state live from the `/api/events` WebSocket (reconnects on its own).

Views: Inbox (agent needs me / drafts / my PRs / review requests / watching), Board (by turn), Tree (repo, task), Tasks, Drafts. Open a task for the transcript tail (collapsed tool calls, `e` expands), pending permissions (`y` allow, `Y` allow and remember, `x` deny), and a diff pager on tab `2` (built-in colored unified rendering; if `delta` is on PATH each file is piped through it).

Keys are Helix-flavored and use the same command ids as the web client (`web/src/lib/commands.ts`): `j`/`k`, `gg`/`ge`, `/` filter, `space space` or `ctrl-k` palette (`>` commands, `#` PRs, tasks and repos fuzzy), `space i/b/t/l/d` views, `space f/r/p` task/repo/PR finders, `n` new task, `enter` open, `i` message the agent (`esc` keeps the draft), `y`/`x` approve/deny (permission or draft, drafts show what will be sent first), `ctrl-c` interrupt, `D` done (asks to force on a 409), `s` snooze, `*`/`m` watch/mute author, `[t ]t [f ]f [h ]h` diff navigation, `o` open the slot or file in Helix (new tmux window inside tmux, else suspends the TUI), `w` open in the web client, `?` help, `q` or `ctrl-q` quit (`ctrl-c` never quits).

## Layout

See [CLAUDE.md](CLAUDE.md) for crate responsibilities and conventions, and [docs/decisions.md](docs/decisions.md) for the decisions made so far.
