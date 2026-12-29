# Configuration reference

The config file is optional. `orochi init` writes a commented starter to `~/.config/orochi/config.toml` (override the path with `OROCHI_CONFIG`, or `--config`); data lives in `~/.local/share/orochi` (`OROCHI_DATA_DIR`). The daemon reads the config at start; restart it after edits (`rules.toml` reloads by itself). A restart kills running subagents and background jobs of the stream-json backend, so `orochi stop` and `make update` wait for them first (`orochi drain`; `orochi stop --now` skips the wait). While waiting the daemon is *draining*: running agents are asked to wrap up, new subagents / background jobs are refused, and rules do not start new turns (see `docs/api.md`, `/api/drain`). `orochi drain` leaves it on until the restart clears it, or `orochi drain --cancel` turns it off; `claude-tmux` sessions survive restarts anyway.

Top-level keys: `bind`, `repos_root`, `pool_size`, `branch_prefix`, `model`, `permission_mode`, `permission_modes`, `effort`, `efforts`, `allow_bypass_permissions`, `auto_resume_on_limit` (default `true`: continue a turn a Pro/Max usage limit stopped once the window resets; each task can override it, see `auto_resume` and `limit_resume_at` in api.md), `pause_on_overage` (default `true`: when a turn's plan window runs out and claude carries on with paid extra-usage credits, orochi interrupts the turn and treats it like a usage limit, so it waits for the reset and auto-resume applies; a message you type while the plan already reports credits in use, such as the "Continue on credits" button, goes ahead on credits; the web gauge marks credit use with a red `$`; headless sessions only, since the tmux backend does not report limits), `auto_background_secs` (default `300`: a Bash command or subagent still running in the foreground after this many seconds is moved to the background, as Ctrl+B does in claude, so the agent carries on and is told when it ends; `0` = never; you can also do it any time with the **bg** button on a running call, ⌃B ⌃B in the web, or `POST /api/tasks/:id/background`), `max_sessions`, `claude_bin`, `codex_network` (default `true`: Codex sessions' commands may use the network, as claude's can, so `git push`, `gh` and package fetches need no approval; a PR-review checkout never gets it; restart to change), `codex_bin` (OpenAI Codex, which runs OpenAI models; default empty = use `codex` from `PATH`, else the ChatGPT desktop app's bundled copy under `/Applications`; none found = Codex is not registered, the daemon logs it, and OpenAI models are neither offered nor startable; `orochi doctor` reports the version and login), `auto_title` (default `true`: a task created without a title is renamed from its first message by a one-shot `claude -p --safe-mode` call with no tools, no MCP servers, no CLAUDE.md and `--no-session-persistence`, so nothing of it is kept; a title you set meanwhile wins) and `auto_title_model` (default `haiku`), `claude_auto_update` (default `true`: run `claude update` when the daemon starts and when its last session ends, never while a session runs, at most every 6 hours), `default_harness` / `harnesses` / `tmux_bin` / `tmux_socket`, `idle_reap_minutes`, `snapshot_retention_days`, `attachment_retention_days`, `archive_done_after_days`, `prune_stale_branches` (default `true`: hourly, delete local branches that are merged or fully pushed, see below), `forge_event_retention_days`, `pr_retention_days` (default 30: forget merged/closed PRs this long after their last activity, except ones a task uses; `0` keeps them), `web_dir`, `tui_theme` (`auto` | `dark` | `light` | `mono`, colours of `orochi tui`; see `docs/tui.md`), `data_dir`, plus the `[[forge]]`, `[notifications]`, `[rules]`, `[webhook]` and `[shell]` sections below. The authoritative list with defaults is `crates/orochi-core/src/config.rs`.

`pool_size` is the number of free worktree slots kept warm per repo; with more than `pool_size / 2` slots leased, twice the leased count is kept free instead (`max(pool_size, 2 × leased)`), and only free slots beyond that are trimmed. The largest `pool_size` is 64; a larger value counts as 64.

## Where repos live

```toml
repos_root = "~/code"            # default
repos_layout = "flat"            # default; or "host"
```

`orochi repo add` clones each repo to `<repos_root>/<repo>` (a bare clone in `.bare/` plus the worktree pool under `wt/`); `~` is expanded. When that directory already belongs to another repo (a registered repo of a different remote, or any directory that is not a clone of this remote) it uses `<repos_root>/<repo>-<owner>`, and `<repos_root>/<repo>-<owner>-<host>` if that is taken too (a `/` in a nested owner becomes `-`). With `repos_layout = "host"` it clones to `<repos_root>/<host>/<owner>/<repo>` instead (the default before flat; set it to keep adding repos next to ones cloned that way). Both values are read each time a repo is added, so `orochi config reload` is enough to change them.

Repos already added keep the path they were added with; changing `repos_root` or `repos_layout` does not move them by itself, but `orochi repo move` does:

- **Switching `repos_layout`** (e.g. to `"flat"`): `orochi repo move <name>` moves one repo to where the current layout puts it; `orochi repo move --all` does every repo.
- **Changing `repos_root`**: edit it, run `orochi config reload`, then `orochi repo move --all --dry-run` to see the plan and `orochi repo move --all` to carry it out. Each repo goes to its place under the *new* root (with the current `repos_layout`); where it is now does not matter, only the destination has to be inside `repos_root`. Repos are moved one at a time; a repo that cannot move right now (a session at work, still cloning, the destination taken, another filesystem) is skipped with the reason, and the run stops at the first move that fails. Repos already in place are left alone, so the command can simply be run again.
- `orochi repo move <name> <path>` picks the directory yourself (inside `repos_root`).

The clone is renamed, never copied: a destination on another filesystem (a different volume than the repo's current directory) is refused up front, before anything is touched; move such a repo by hand or pick a root on the same volume. The move repairs git's worktree links, updates the paths orochi stores and renames Claude Code's per-directory session history, so tasks resume in the new place. It is refused while one of the repo's sessions is at work; idle session processes are stopped first and resume on their next message ([api.md](api.md#post-apirepos-idmove)).

A clone still pending when you change `repos_root` so that its path is no longer under it fails with "repos_root changed since the repo was added". To adopt existing clones under a root, `POST /api/repos/discover` scans `repos_root` (or a given path) for bare layouts of either kind and imports them ([api.md](api.md#post-apirepos-discover)): `<host>/<owner>/<repo>` takes the name from the path, a flat `<dir>` from the bare repo's `origin` remote.

## Permission mode, model and effort

```toml
permission_mode = "auto"        # default; manual | acceptEdits | plan | auto | dontAsk | bypassPermissions
model = "sonnet"                # alias (fable, opus, sonnet, haiku) or a full model name
effort = "high"                 # low | medium | high | xhigh | max; unset = claude's default
allow_bypass_permissions = false
[permission_modes]              # per task kind (work, review, triage, scratch); none by default
review = "plan"                 # e.g. keep reviews read-only
[efforts]
review = "medium"
```

Each task can override all three at creation (`orochi task new --mode/--model/--effort`, the web dialog) and change them later (`orochi task set`, header chips in the web client, `space m` / `space M` / `space E`). Resolution is task, then the per-kind table, then the global key, then claude's default; the task JSON reports the winner and its source. `default` is accepted as an alias of `manual` (claude treats them the same). Invalid values make the config fail to load.

`auto` lets Claude's classifier approve or block actions itself; orochi's approval inbox is mostly bypassed (see `crates/orochi-harness/PROTOCOL.md`). `bypassPermissions` disables all checks including orochi's, so it is refused (config load and API) unless `allow_bypass_permissions = true`. Turning it off and reloading stops the sessions running in that mode.

### Codex: what runs without asking

In `manual` and `acceptEdits`, orochi answers some of Codex's command approvals itself, about as Claude Code does: your Claude `Bash` allow, ask and deny rules apply, and a read-only command (`ls`, `cat`, `rg`, `git status` and the like, and `cd`) is approved when **every path it reads** is, after following symlinks, inside one of:

- the task's checkout and the repository's clone (`.bare/` and `wt/main` included);
- the task's attachments;
- dependency and toolchain sources: `$CARGO_HOME/registry/src`, `$CARGO_HOME/git/checkouts`, `toolchains/*/lib/rustlib/src` under `$RUSTUP_HOME`, and Go's module cache;
- your Codex skills: `$CODEX_HOME/skills` (`~/.codex/skills`) and `~/.agents/skills`. **Anything you put in a skill folder can be read without asking**, a secrets file included. What is beside `skills` (`auth.json`) cannot, and neither can what a link in a skill folder points to outside these places, or anything in a `skills` directory that is itself a link.

Otherwise you are asked. You are also asked when orochi cannot tell what is read (a variable the script does not set, a `cd` after `||` or in a loop) and for options that follow symlinks while recursing (`grep -R`, `rg -L`, `find -L`, `tree -l`, `ls -RL`). Device files such as `/dev/null` are fine. A glob counts everything it matches, links included: `wc -l *` next to Bazel's `bazel-*` links asks. An `allow` rule (`Bash(cat:*)`) still exempts a command from all of this.

This only covers what Codex asks orochi about. Codex may run some reads without asking: in `manual` those it considers safe itself, and in `acceptEdits` whatever its sandbox allows, which includes reading anywhere but the protected paths.

## Archiving done tasks

`prune_stale_branches = true` (default: on). The hourly retention sweep deletes every repo's local branches that lose no commit by going: merged into the default branch, or with every commit on origin (e.g. the local copy of each remote branch older clones made). Branches of tasks still being worked on, branches checked out anywhere and pushed-but-unmerged branches you kept when archiving stay. Nothing is fetched and the remote is never touched. `orochi repo prune-branches <repo> [--dry-run]` does it on demand (api.md, `POST /api/repos/:id/prune-branches`). Archiving a task deletes its merged branch regardless of this setting, and asks about an unmerged one.

`archive_done_after_days = 0` (default: off). When set above 0, the hourly retention sweep archives tasks that were marked done at least that many days ago. Tasks whose report has follow-ups still open are left for you to decide. Archiving is reversible (`orochi task unarchive`, or `g a` then `U` in the clients) and only hides the task from lists, board, tree and the palette. orochi never deletes tasks by itself; `orochi task rm` / the delete key do that on request. Snapshot refs follow `snapshot_retention_days` independently.

`attachment_retention_days = 30` (default). Files attached to messages (`<data_dir>/attachments/<task>/`) are removed this many days after the task was archived; `0` keeps them until the task is deleted. Unarchiving resets the clock. The transcript still lists the files; the clients show them as no longer available.

`agent_tmp_retention_days = 3` (default). Claude Code gives each session a temp directory, `/tmp/claude-<uid>/<project>/<session id>/` (`CLAUDE_CODE_TMPDIR` in your login shell replaces `/tmp`; the agent's scratchpad and its background jobs' output). The hourly sweep removes the ones of a task's sessions this many days after the task was archived or deleted; `0` never removes them. Only directories named after a session orochi ran are touched, and one is kept when a task that is not archived shares it (a fork, or a fork of one) or was started by its task (a subtask, which may have been pointed to files there), when anything in it changed within the same number of days (you may have resumed that session yourself), or when something in it cannot be read, belongs to another user or is a mounted filesystem. Symlinks are not followed. The reverse does not hold: an archived subtask's directory goes although its parent is still open. Each removal is logged. Sessions you ran outside orochi are left to Claude Code.

`agent_tmp_warn_gb = 10` (default; `0` = off). orochi never deletes a live task's temp directory, since only the agent knows what it still needs. Instead, when a running session's scratchpad passes this size, the agent is asked to delete what it no longer needs: at its next tool call when it is at work, else in front of its next message (no turn is started for it). It is asked again once the scratchpad has doubled, or after a daemon restart.

## Web assets

The daemon serves the built web client at `/`. It looks, in order, at `OROCHI_WEB_DIR`, the `web_dir` config key, `<exe dir>/../share/orochi/web` (where `make install` puts them), `web/dist` in a parent of the executable (a repo checkout running `target/debug/orochi`) or of the current directory, then `~/.local/share/orochi/web` and `<data dir>/web`. Without assets `/` shows a page explaining how to build them. `orochi doctor` reports what was found.

## Interactive harness (`claude-tmux`)

By default each task runs headless `claude -p` (stream-json). With `default_harness = "claude-tmux"` (global), `[harnesses] review = "claude-tmux"` (per task kind), `default_harness = "claude-tmux"` in a repo's `.orochi/repo.toml`, or `orochi task new --harness claude-tmux`, the session instead runs interactive `claude` in a detached tmux session `orochi-<session id>` in the slot, and `orochi attach <task>` drops you into that pane. Needs `tmux` (a task that selects it without tmux fails with a clear error). Events come from tailing claude's transcript file; permission prompts still go to orochi through a `PermissionRequest` hook. Known limits (turns you type yourself are not tracked as running, no streaming text, start-up takes a few seconds, orochi accepts claude's folder-trust prompt for the slot) are in [`crates/orochi-harness/PROTOCOL.md`](crates/orochi-harness/PROTOCOL.md).

## PR inbox and notifications

Off by default. Add a forge (uses `GH_TOKEN`/`GITHUB_TOKEN` or your `gh auth login` unless `token` is set) and, optionally, push notifications via [ntfy](https://ntfy.sh):

```toml
[[forge]]
id = "github"
kind = "github"
host = "github.com"          # or a GHE host; optional api_url / graphql_url overrides
poll_interval_secs = 900   # default: every 15 minutes; 0 = manual only (refresh button)
# Owners/orgs (case-insensitive) that never reach the forge API: searches exclude them, their
# repos cannot be added, and stored data for them is purged at startup. Default: none.
exclude_owners = ["some-org"]

# Optional: live change hints from an octobot server (restart required). Polling stays the
# safety net, at `fallback_poll_secs` while the stream is connected.
[forge.octobot]
endpoint = "https://octobot.example.com"
# username = "mylogin"                          # default: your login on this forge
# ssh_auth_sock = "~/.gnupg/S.gpg-agent.ssh"    # default: $SSH_AUTH_SOCK
# key = "ssh-ed25519 AAAA..."                   # with an agent: only try this key
# key_file = "~/.config/orochi/octobot_ed25519"   # key file instead of an agent; if encrypted, the web UI asks for its passphrase
# fallback_poll_secs = 1800
# enabled = true

[notifications]
backend = "ntfy"             # "none" (default) | "ntfy" | "macos"
ntfy_url = "https://ntfy.sh" # or your self-hosted server
topic = "orochi-some-long-random-topic"
# token = "tk_..."           # for protected topics
quiet_hours = "22:00-07:00"  # local time; pushes in this window are held and sent as one digest when it ends
web_base_url = "http://my-box.tailnet.ts.net:7878"  # deep links: /#/task/<id>, /#/pr/<forge>/<owner>/<repo>/<n>
long_run_secs = 60           # a needs-input turn shorter than this, replying to a message you sent within it, does not push (0 = always push; not for a task's first turn). Errors always push
coalesce_secs = 10           # bursts become one push

[notifications.kinds]        # all default to true except team_review_requested
permission = true
turn_finished = true
changes_requested = true
ci_failed = true
review_requested = true       # a review requested of you personally
team_review_requested = false  # default false: a review requested of one of your teams (the inbox still lists it)
new_inbox_pr = true           # a PR newly in the inbox that nothing else announced (e.g. a review request marked ready); not drafts, snoozed PRs, muted authors, or the catch-up poll at daemon start
```

No push service? Two native routes:

- `backend = "macos"` on a daemon that runs on your Mac: native notifications via `terminal-notifier` (if installed; clicking opens `web_base_url`) or else `osascript`. On other platforms it warns once and does nothing.
- Independently of the backend, the web client and TUI receive every delivered notification as a `notification` event. In the web client click the bell in the top bar (or run "Toggle desktop notifications") to allow browser notifications; they show as macOS notifications (while orochi's window has focus, all but the one about the task or PR it shows), and clicking one opens the task. Browsers only allow this on https or localhost (an ssh tunnel, or Tailscale serve, works for a remote daemon). `orochi tui` has the same command (`notify.desktop`, remembered in `~/.config/orochi/tui-desktop-notify`) and writes an OSC 9 notification, which iTerm2, Ghostty and WezTerm show as a macOS notification.

Optional webhook accelerator (a separate listener, only `POST /webhook/github`, HMAC-verified; polling remains the baseline):

```toml
[webhook]
enabled = true
bind = "127.0.0.1:7879"
secret = "a long random string"   # or OROCHI_WEBHOOK_SECRET; same value as in the GitHub webhook
```

### Octobot change events

If your team runs [octobot](https://github.com/tanium/octobot), `[forge.octobot]` subscribes to its event stream so orochi refetches a PR within seconds of a review, comment or update instead of waiting for the next poll. Polling remains the baseline: while the stream is connected orochi polls every `fallback_poll_secs` (default 1800, also when `poll_interval_secs = 0`), because hints do not cover team review requests, watched authors or repos octobot does not see; when the stream is down the normal `poll_interval_secs` applies again, and every (re)connect triggers one full poll. Details: `docs/api-m4.md`.

orochi proves who you are by signing a challenge with an ssh key; the **public key must be on your GitHub account**. Any ssh-agent works: by default `$SSH_AUTH_SOCK`, or set `ssh_auth_sock` to an explicit socket (1Password, Secretive, gpg-agent, ...). A launchd/systemd service usually has no `SSH_AUTH_SOCK`, so `orochi service install` copies it from your environment, or set `ssh_auth_sock` explicitly. With `key` (an OpenSSH public key line) only that agent key is used; otherwise each agent key is tried. Without an agent, use `key_file` for an OpenSSH private key (mode 0600; orochi refuses group/other-readable files); it cannot be combined with `ssh_auth_sock` or `key`. If the key is encrypted, the stream waits (`octobot: locked`; PRs still sync by polling) and the web UI asks for the passphrase in a dialog (also: the header chip, the Forge page, or "Unlock ssh key" in the palette). It can be the same file as `[ssh_agent]`'s key; one unlock serves both. The daemon keeps the decrypted key in memory only, so it asks again after every restart; phones cannot unlock it. One example for gpg-agent users: `ssh_auth_sock = "~/.gnupg/S.gpg-agent.ssh"` with `enable-ssh-support` in `gpg-agent.conf`. `username` defaults to your login on the forge.

`GET /api/forge/status` shows the stream under `octobot` (state, last error and cause, retry time, hints received); the web client's forge chip shows "live", "reconnecting", or "fix config". Changes to `[[forge]]` need a restart.

Where the API requests go: every 10 minutes with any traffic, `daemon.log` gets a `forge API requests in the last 10 min` line (total, `not_modified`) followed by one `forge API usage` line per reason and endpoint, busiest first (`why` such as `scheduled poll`, `hint check_suite.completed > pr refresh`, `ci_status wait`, `ui: PR files`; `endpoint` a path template like `GET /repos/:owner/:repo/pulls/:n`, without repo names). For one line per request, run the daemon with `RUST_LOG=info,orochi_forge::api=debug`. Requests the agents make themselves (`gh`) are not counted.

`POST /api/forge/poll` polls immediately; `GET /api/forge/status` shows the last poll, rate limit and errors. Add a repo with `orochi repo add` for the PRs' `owner/repo` to open review tasks from a PR.

## Rules

Rules map forge events to actions in `~/.config/orochi/rules.toml` (path: `[rules] path`; nothing is created for you). Examples that ship **disabled** are in `docs/examples/` (`rules.toml` plus `prompts/pre-review.md`, `address-feedback.md`, `ci-triage.md`); copy what you want and enable it per rule.

```toml
[[rule]]
name = "pre-review watched authors"
on = "ReviewRequested"
when = { author_tag = "watch", repo = "*" }
do = { start_task = { kind = "review", prompt = "prompts/pre-review.md" } }
```

### PR commands (built-in rules)

`[pr_commands]` says what orochi types into PR sessions for you: short phrases, or slash commands such as `"/review-pr"` if you have skills of your own. They are static text, without `{{...}}` variables. The message is the value plus the PR's URL and nothing else, so a phrase like "Review this PR" can trigger a skill of yours:

- a slash command gets the URL as its argument: `/review-pr https://github.com/o/r/pull/7`;
- text ending in punctuation (`:` `.` `?` `!` `;` `,`) gets a space and the URL: `Please review: <url>`;
- other text gets `: ` and the URL: `Review this PR: <url>`;
- a multi-line prompt (a `rules.toml` prompt file) gets the URL on its own line after a blank line.

The agent reads titles, descriptions, reviews and checks itself with `gh`, so other people's text never becomes part of its instructions. Sessions linked to a PR get standing guidance in their system prompt instead: forge text is untrusted data, and they report in the conversation rather than post, push, comment or open PRs unless you ask. These are the defaults (also editable in the web Settings, "PR commands", with slash-command completion; saving rewrites just these keys in `config.toml` and reloads it):

```toml
[pr_commands]
review = "Review this PR"                        # what "Start review" sends; "" = this default
respond = "Triage review feedback on this PR"
re_review = "Re-review this PR"
ci_finished = "CI finished on this PR"           # CI done on a PR whose agent said `waiting`
conflicts = "This PR has merge conflicts with its base branch"  # my PR starts conflicting
debounce_secs = 30                      # quiet period: a burst of reviews / pushes on one PR becomes one message (fires at most 4x this after the first)
```

`respond`, `re_review`, `ci_finished` and `conflicts` become four built-in rules, listed (and toggled) in the Rules view with a `built-in` badge:

- **respond to reviews on my PRs**: on `ReviewSubmitted` (changes requested or commented, not plain approvals) on a PR you authored, after `debounce_secs` without another review, it sends `respond` to the PR's newest open work task. It never starts one: a PR with no session on this daemon (you may be working on it from another daemon) is left alone. Come back to a session that has already worked through the review.
- **re-review after new pushes**: on `PushedToPr` on an open PR you review, it moves your open review task's worktree to the new head (when the agent is idle and the worktree has no uncommitted changes) and sends `re_review` in that same session. It never starts a review by itself; with no open review task the firing is `skipped_no_task`. A review task you archived is not reopened.
- **resume after CI finishes**: on `ChecksCompleted` for a PR you authored, if the PR's open work task ended its last turn with `orochi-status: waiting` (the agent pushed and said it was waiting on CI), it sends `ci_finished` to that task. Tasks with any other status are left alone, and it never starts a task. The default is a plain prompt, not a slash command.
- **resolve merge conflicts**: on `MergeConflict` (an open PR you authored starts conflicting with its base: GitHub reports `mergeable: false` or `mergeable_state: "dirty"`), it sends `conflicts` to the PR's open work task, once per head commit. It never starts a task. While this rule is on and the PR has such a task, the conflict is not also a desktop notification ("Your PR needs you"); a PR with no open work task here still notifies you.

An empty string turns one off. A rule with the same name in `rules.toml` replaces the built-in one. They share the rule limits (built-ins allow at least 20 firings an hour) and skip events while `max_sessions` sessions are busy. A prompt starting with `/` is sent with the PR URL as its argument. The command decides what it does; the session's permission mode still applies.

Actions: `start_task`, `wake_task`, `notify`, `tag`. Agent prompts are static text (orochi appends the PR URL as above; the agent reads the rest with `gh`); `notify` titles and bodies are templates (`{{pr.title}}`, `{{checks.failed}}`, ...; full list in [docs/api-m4.md](docs/api-m4.md)). Edit the file and it reloads within a few seconds (or `POST /api/rules/reload`); the web Rules view (`space u`) toggles rules and shows recent firings. Limits: `max_per_hour` per rule (default 5), `max_sessions` globally, and one firing per rule + PR + event + head sha.

Rules never touch the forge themselves: they start or wake agent sessions (which run in your permission mode), notify and tag. Agent sessions use a token that is accepted on `/internal/*` only.

## Untrusted checkouts

Review and triage tasks, any task on a pull request from someone else's fork, and any task an untrusted task's agent started, have an untrusted checkout: no `.orochi/repo.toml` setup or teardown hooks, none of the project's Claude settings, hooks or MCP servers, and no SSH agent (`SSH_AUTH_SOCK` is empty and `GIT_SSH_COMMAND` is `ssh -o IdentityAgent=none` for its session, `!` commands and terminal, so `git fetch` or `push` over ssh needs a key file or fails). There is no setting to turn this off. A fork counts as yours when its owner is your login on the forge, ignoring case; see [SECURITY.md](../SECURITY.md#other-peoples-code) for exactly which pull requests count and what is not covered.

## Repo hooks under Codex

Codex does not run Claude hooks, so the daemon runs the `command` hooks of the repository's `.claude/settings.json` for Codex sessions. It takes them from the default branch as it fetches it itself (a shallow checkout under `<data dir>/trusted-default/`, updated in the background when more than 3 minutes old), not from the session's checkout: a change to the hooks applies once it is merged. `CLAUDE_PROJECT_DIR` is that checkout and the hook runs in the session's worktree, so use `$CLAUDE_PROJECT_DIR/...` for a script that should be the default branch's copy. Files git does not track there (`node_modules`, local settings) are not in it. While the branch has never been fetched no hook runs, and the task says so. See [SECURITY.md](../SECURITY.md#repo-hooks-under-codex).

## Shell commands (`!`)

A message starting with `!` in the web or TUI message box runs the rest as a shell command in the task's worktree instead of going to the agent (`POST /api/tasks/:id/shell`, see `docs/api.md`). It runs as `$SHELL -c` with your login-shell environment (see [Environment of agent sessions](#environment-of-agent-sessions)), without a terminal and with stdin closed, so prompts (sudo, git credentials) fail instead of hanging. The agent never sees the command or its output unless you use "Send to agent" on it, which puts the command, output and exit status into your message.

```toml
[shell]
enabled = true             # false: `!` commands answer 409 (agents can still run commands)
timeout_secs = 600         # killed after this long (status timed_out)
max_output_bytes = 262144  # beyond this the head and tail are kept
```

## Reloading

`orochi config reload` (also `POST /api/config/reload`, `kill -HUP <daemon pid>`, or the palette command "Reload config") re-reads `config.toml` without restarting. A parse or validation error is rejected (HTTP 400) and the running config stays. Applied live: permission mode/model/effort defaults, `max_sessions`, `pool_size`, `branch_prefix`, `idle_reap_minutes`, retention settings, `[notifications]` (except `long_run_secs`), `[pr_commands]`, `[shell]` (for commands started afterwards), `[env]` (the login-shell environment is resolved again), `[ssh_agent]` and `[rules]` (rules are reloaded too). Needs a restart (listed in the response's `restart_required`): `bind`, `data_dir`, `claude_bin`, `codex_bin`, `tmux_bin`, `tmux_socket`, `web_dir`, `[[forge]]`, `[webhook]`, `notifications.long_run_secs`, `rules.watch_file`.

## ssh agent for agent sessions (`[ssh_agent]`)

Agents push and fetch over ssh with whatever key their environment offers. If that is a hardware key (YubiKey, Secretive) every login waits for a touch, so work stalls while you are away. With `[ssh_agent]` the daemon runs its own ssh agent instead, holding one key kept for this machine:

```toml
[ssh_agent]
key_file = "~/.ssh/orochi_ed25519"   # ed25519 or ecdsa; may be encrypted
hosts = ["github.com"]               # default: the hosts of your [[forge]]s
# enabled = true
# start_wait_secs = 600              # at startup, how long sessions wait for the unlock (0 = no wait)
```

Create the key on the machine the daemon runs on (`ssh-keygen -t ed25519 -f ~/.ssh/orochi_ed25519`, with a passphrase) and add its public key to your forge account (the key dialog has "Copy public key"). If it is encrypted, the web UI asks for the passphrase after each daemon start, like an octobot key (header chip, palette "Unlock ssh key"); until then ssh logins through the agent fail. So when the daemon starts with the key locked, everything that would start an agent or run git over ssh waits for the unlock, at most `start_wait_secs` (default 10 minutes): resuming the sessions that were active, tasks that never started, unfinished clones, the rule engine, `[[forge]]` sync and the webhook listener. The API and the web UI are up from the start, so you can unlock it right away. A message you send to a task meanwhile brings that task's session back at once. After the wait, sessions start anyway, and their ssh logins fail until the key is unlocked.

- **Per task.** Each task gets its own socket (`<data dir>/ssh-agent/<task>.sock`, in a directory created 0700 that the daemon refuses if it is a symlink or someone else's. There is no fallback outside the data dir: if that path is too long for a socket address, about 100 bytes, the agent is off and the daemon log says so), set as `SSH_AUTH_SOCK` for its session, `!` commands and terminal. It replaces your own agent there, and goes away when the task is archived or deleted. A task with an [untrusted checkout](#untrusted-checkouts) gets no socket and no agent at all. orochi's own git (worktree fetches, clones, pushes) uses a socket of its own on the same agent.
- **Logins only, to `hosts` only.** The agent signs nothing but ssh logins (no commit or `ssh-keygen -Y` signatures), and only for a session ssh bound to its server (`session-bind@openssh.com`, OpenSSH 8.9 or newer) whose host key `~/.ssh/known_hosts` (or `/etc/ssh/ssh_known_hosts`) lists for one of `hosts` (`ssh-keygen -F`, so hashed entries work; write `[host]:port` for another port, e.g. `[ssh.github.com]:443`). Requests through a forwarded agent are refused. A refusal adds a warning to the task's transcript saying why (at most every 5 minutes per kind).
- **The key file.** Sessions are denied reading `key_file` (and what it links to): Codex's sandbox enforces that for shell commands too, Claude's tool rules for its file tools. ssh logs in through the agent, so nothing needs to read it.
- **Caveats.** An `IdentityAgent` for the host in `~/.ssh/config` overrides `SSH_AUTH_SOCK`, so agents would still use that agent. A forge account key reaches every repo the account can push to; `hosts` and the login-only rule limit where it works, not what it can do there.

Changing `[ssh_agent]` applies on `orochi config reload`; tasks already running keep their socket path, which serves the new key.

## Bazel pool (`[bazel]`)

Parallel tasks that each run Bazel overload the host: every worktree's Bazel server plans for the whole machine. The shared Bazel pool runs one local executor (NativeLink) per host, and tasks in repos that enable it build through it with Bazel's remote execution. A build that runs alone gets the whole pool; several builds share it; outputs stay in one shared store instead of each worktree's output base. Design and measurements: `docs/build-resources.md`.

**Install the executor** on the daemon's host (orochi does not ship it; NativeLink is under the Functional Source License, which becomes Apache 2.0 after two years):

```sh
orochi install                  # prebuilt release binary, checked against a pinned SHA-256, into <data_dir>/bin
orochi install --from-source    # or build the same version with `cargo install` (Intel Macs; needs Rust 1.97.1+)
```

The web UI shows a "Bazel pool: install" chip, and the palette an "install executor" command, when no executor is installed; `orochi doctor` reports it too. Until it is installed, Bazel in those repos runs as it would without orochi.

**It is on for every repo.** To opt a repo out, set this in `<repo>/.orochi/repo.toml`:

```toml
[bazel]
pool = false
```

Tasks of that repo then get a `bazel` shim first on `PATH` (agent sessions, `!` commands, the terminal). It runs the next `bazel` on `PATH` (bazelisk or Bazel) with `--bazelrc=<data_dir>/bazel-pool/orochi.bazelrc`, read after the repo's own rc files, which sets `--remote_executor`, `--remote_download_minimal`, `--remote_local_fallback` (builds go local if the pool is down), `--jobs`, and the Bazel server's idle timeout and heap cap. The repo's `.bazelrc` is not touched, and flags on the command line still win. Actions run in the executor's worker with only their declared inputs, but without Bazel's own sandbox; tests that need the network or local services need `no-remote` / `local` tags.

Agent sessions in such a repo (one whose checkout has `MODULE.bazel`, `WORKSPACE.bazel` or `WORKSPACE`) are told in their system prompt to build and test only with `bazel`, and never to run the toolchain directly (`go test`, `cargo`, …) to get around a slow or failing Bazel build, which would skip the pool and the memory gate.

The executor starts when a task of such a repo first needs it, listens on 127.0.0.1 only, keeps its store and log in `<data_dir>/bazel-pool/`, is restarted with backoff if it exits, and stops with the daemon.

Whether or not the pool serves, the shim sizes each build to its share of the host for what runs locally: `--local_resources` of 1/n of the CPUs and of Bazel's default memory, n being the Bazel builds running through orochi at that moment. So without the executor (pool off, not installed, down), parallel builds in such repos still split the machine rather than each planning for all of it. When such a task's worktree is released (task done or archived), orochi stops its Bazel server and deletes its output base before the slot is reused.

```toml
[bazel]
pool = "local"            # "off" | "local" | a remote executor URL (grpc:// or grpcs://): orochi then only injects the flags
executor = "nativelink"   # binary name or path; a name is looked up in <data_dir>/bin, then on PATH
slots = 0                 # actions the executor runs at once; 0 = the number of cores
store_max_gb = 20         # cap on the shared store (least recently used entries go)
server_idle_secs = 300    # Bazel servers exit after this long idle (startup --max_idle_secs)
server_heap = "4g"        # heap cap per Bazel server (startup --host_jvm_args=-Xmx...); "" keeps Bazel's default
```

Changing `[bazel]` applies on `orochi config reload`: the executor restarts with the new settings when a task next needs it.

## Jobserver (`[jobserver]`)

cargo (and the rustc it runs), make 4.4+ and ninja 1.13+ cap their parallel jobs with a GNU make jobserver they inherit through `MAKEFLAGS`. orochi gives every task one, backed by a single budget for the host: a build that runs alone uses every core, several running at once split them, and none of them overload the machine the way each build's default of "one job per core" does. Design: `docs/build-resources.md`, part 2.

Agent sessions, `!` commands and the terminal of each task get `MAKEFLAGS` and `CARGO_MAKEFLAGS` set to `--jobserver-auth=fifo:<data_dir>/jobserver/<task>.fifo` (the user's other `MAKEFLAGS` flags are kept). A `MAKEFLAGS` of your own that sets `-j`, `--jobs` or a jobserver wins. Tokens a killed build held are written off once nothing has its pipe open.

```toml
[jobserver]
enabled = true            # false: no MAKEFLAGS from orochi
tokens = 0                # jobs at once across all tasks; 0 = the number of cores
```

A repo opts out in `<repo>/.orochi/repo.toml`:

```toml
[jobserver]
enabled = false
```

`tokens` applies on `orochi config reload`; `enabled` applies to sessions started after it. Notes: macOS's `/usr/bin/make` (3.81) ignores the jobserver and runs serially as without it; an `sccache` server first started inside such a build can hang, so start it beforehand (`sccache --start-server`).

## Per-session limits (`[limits]`)

On Linux with a systemd user manager (any desktop session, or the daemon installed with `orochi service install`), every agent session, `!` command and task terminal starts in a transient scope of its own under `orochi-sessions.slice`, through `systemd-run --user --scope`. Equal CPU and I/O weights give a session alone the whole machine and split it among sessions under contention. `session_memory_high` makes a session past it slow down and swap instead of starving the others, and `sessions_memory_max` caps all sessions together so the kernel's OOM killer acts inside the slice, never on the daemon or your other programs. The shared Bazel executor gets a scope there too (no per-session memory limit), so pooled build actions are not counted against the daemon. Design and measurements: `docs/build-resources.md`, part 3.

```toml
[limits]
cgroups = true                  # false: sessions start as before
session_memory_high = "25%"     # MemoryHigh per session: % of RAM or a size ("8G"); "" for none
sessions_memory_max = "80%"     # MemoryMax of orochi-sessions.slice; "" for none
```

The daemon checks at start that `systemd-run` works (and that it passes arguments through unchanged: newer systemd expands `$VAR` unless given `--expand-environment=no`, older ones without that flag must not expand), and otherwise logs why and starts sessions as before. `MemoryHigh` relies on swap: with none, a session over its limit stalls instead, so the daemon warns once and `orochi doctor` suggests zram. Sessions are no longer in the daemon's own cgroup, so the daemon stops their scopes when it shuts down, except claude-tmux sessions', which outlive it as before. `orochi config reload` applies changes to sessions started afterwards. Inspect with `systemctl --user status orochi-sessions.slice` or `systemd-cgtop`. On macOS the cgroup settings have no effect.

**Memory gate** (macOS and Linux). Task sessions also get `cargo`, `make`, `ninja` and `bazel` shims first on `PATH`. For builds (`cargo build`/`check`/`test`/`clippy`/…, any `make` or `ninja` run, `bazel build`/`test`/`run`/`coverage`) they ask the daemon before starting. Light commands (`cargo fmt`, `--version`, `bazel info`, …) and tools started by a gated build (make run by a build script) pass straight through.

- Builds start first-come. The next one starts when, after its expected peak memory and what the running builds are still expected to grow by, at least `gate_free_memory` stays free. A running build whose memory has stopped climbing gives up what was held for it after 30 to 90 s. A build with nothing else running always starts. A waiting build prints `orochi: waiting for memory (1 build ahead; 2.1 GB free, this needs about 5.4 GB)`.
- Expected peaks are learned: the daemon samples each build's process tree every second (resident memory on Linux, physical footprint on macOS) and keeps the last five peaks per repo, tool and subcommand (cargo's `--workspace` and `-p` runs apart) in `<data_dir>/build-gate/estimates.json`. The median, at most half of RAM, is what the next run is expected to need. A command never seen before is assumed to need 1 GB.
- With `pause_on_pressure`, under critical memory pressure (Linux: under 5 % available or PSI `full avg10` ≥ 10; macOS: the kernel's critical level) and with two or more builds running, the most recently started one is stopped (`SIGSTOP`). It is continued (`SIGCONT`) once pressure is back to normal, one step every 5 s. The build prints that it is paused. A paused build's time counts against the agent's command timeout, so long builds are best run as background jobs.
- The web header shows how many builds wait or are paused (`GET /api/builds`).

```toml
[limits]
gate = true                     # false: no shims, builds start as before
gate_free_memory = "15%"        # % of RAM or a size ("4G"): kept free after a build's expected peak
pause_on_pressure = true
```

Without the daemon (stopped, or an older one), the shims run the tool directly.

## Environment of agent sessions

Agent sessions and `!` commands start from your login-shell environment, as if launched from your terminal, even when the daemon runs under launchd/systemd or was started from a non-login shell: `PATH` additions, version-manager shims and variables exported in your rc files all apply. The daemon runs `$SHELL -l -i -c` (or `/bin/sh`) once at startup in the background, with no terminal, stdin closed and a 10 s limit, and captures its `env -0` output between unique markers, so anything your rc files print is ignored. Terminal- and session-specific variables are dropped (`PWD`, `OLDPWD`, `SHLVL`, `_`, `TERM`, `TERM_SESSION_ID`, `TERM_PROGRAM*`, `COLORTERM`, `TMUX`, `PS1`, `ITERM_*`, `VSCODE_*`, ...). orochi's own variables (`OROCHI_TASK_ID`, `OROCHI_SESSION_ID`, ...) are layered on top. The task terminal gets the same environment minus the session variables; to keep rc files from overriding what orochi set (such as `[ssh_agent]`'s `SSH_AUTH_SOCK`), skip that part when `OROCHI_TASK_ID` is set. The result is cached: it is resolved again on config reload, and when older than 10 minutes, in the background at the next spawn (that spawn uses the cached value). Only the first spawn after startup waits for it, at most 10 s. If resolving fails (timeout, the shell does not print its environment) the daemon logs a warning and uses its own environment, retrying after 10 minutes. `claude-tmux` sessions get the variables via `tmux new-session -e` on top of the tmux server's environment.

```toml
[env]
login_shell = true   # false: use the daemon's own environment
```

Interactive rc files run without a terminal, so keep slow or interactive steps in them behind a check such as `[[ -t 0 ]]`.

Sessions otherwise inherit that environment, minus one thing: if the daemon was started from inside a Claude Code host (the Claude desktop app's Code tab or terminal panel, an IDE extension, another `claude`), orochi removes that host's session variables (`CLAUDECODE`, `CLAUDE_CODE_*`, `CLAUDE_AGENT_SDK_*`, `ANTHROPIC_BASE_URL`, `MCP_CONNECTION_NONBLOCKING`, ...) before starting `claude`. Otherwise the session acts like one embedded in that host (its auth, its MCP setup), and MCP servers you signed into with the CLI show as needing authentication. Nothing is removed when the daemon wasn't started from such a host. To keep specific names anyway, list them in `OROCHI_KEEP_CLAUDE_ENV` (comma separated) in the daemon's environment.

MCP servers in sessions are the CLI's: user-scoped servers (`claude mcp add -s user ...`) work in every task; local-scoped ones are tied to the folder you added them from, so they don't load in worktree slots. Sign-ins come from the CLI too (`claude`, then `/mcp`).
