# orochi

A personal, keyboard-first control plane for agent-driven development. A long-running Rust daemon owns your repos, a pool of git worktrees per repo, and Claude Code sessions (one task = one worktree = one session). A web client, a terminal UI and a CLI sit on top, plus an optional GitHub PR inbox. Design: [docs/design.md](docs/design.md).

Agents run in the permission mode you choose (auto by default) and push and open PRs themselves with `git` / `gh`. Tool calls they are not allowed to make wait for your `y` / `x` in the inbox. Rules start and wake sessions; they never touch the forge themselves.

## Requirements

- Rust (recent stable), Node 20+ with npm, `git`, `make`
- Claude Code (`claude` >= 2.1), logged in
- Optional: `tmux` (interactive harness), `gh` or `GH_TOKEN` (PR inbox)

## Quick start

```sh
make run          # builds the web client and daemon, starts orochi, opens the UI in your browser
orochi doctor       # in another terminal (or ./target/debug/orochi doctor): checks your setup
```

`make run` stays in the foreground; Ctrl-C (or `make stop` / `orochi stop` from another terminal) stops the daemon. Then add a repo and start a task (use `./target/debug/orochi` or put `target/debug` on your PATH):

```sh
orochi repo add git@github.com:you/project.git     # bare clone (in the background) + 3 worktree slots
orochi task new --repo project "Fix the flaky test in tests/net.rs"
```

Watch the transcript, approve permission prompts and review diffs in the browser. To install `orochi` for good: `make install` (puts `orochi` in `~/.local/bin` and the web assets in `~/.local/share/orochi/web`, found automatically), then `orochi daemon` runs it in the background and `orochi open` opens the UI.

## Everyday use

```sh
orochi daemon              # start in the background (logs: <data dir>/daemon.log); --foreground to stay attached
orochi open                # open the web UI with your token (--app: in its own app window)
orochi token --url         # print the UI URL with the token
orochi repo add <git-url>  # register a repo; orochi repo list
orochi task new --repo <name> [--kind work|review|triage|scratch] [--harness claude-tmux] [--mode auto] [--model sonnet] [--effort high] [--worktree] "<prompt>"
orochi task set <task> [--mode <m>] [--model <m>] [--effort <e>] [--clear mode|model|effort]   # applies from the next turn
orochi task list [--all | --archived]
orochi task archive <task> [--force]   # finish and hide: stop the session, free the worktree slot (reversible); alias: done
                                     # --done [--repo X] archives any leftover finished tasks
orochi task unarchive <task>
orochi task rm <task> [--yes]          # delete a done/archived task for good: shows what goes, asks first
orochi config reload     # re-read config.toml in the running daemon (see docs/configuration.md)
orochi stop [--now]        # gracefully stop the daemon (also `make stop`, `orochi daemon --stop`); first waits up to 10 min for running subagents / background jobs, --now skips that
orochi drain [--max-wait <secs>]   # put the daemon in draining mode (agents asked to wrap up, no new subagents/jobs, left on until restart or `orochi drain --cancel`) and wait for running subagents / background jobs to finish (a restart kills them; claude-tmux sessions survive restarts and are not waited on)
orochi task rename <task> <new title...>   # rename a task (branch and slot are unchanged)
orochi attach <task>       # tmux attach, for tasks using the claude-tmux harness
orochi tui                 # terminal UI: split list/detail, two-line rows, light/dark/NO_COLOR themes, mouse (see docs/tui.md)
orochi init                # write a commented starter config
orochi doctor              # check git, claude, tmux, GitHub auth, web assets, config, daemon
orochi service install     # launchd plist / systemd user unit
```

Worktrees: a new task starts at the repo's clone root (`~/src/<host>/<owner>/<repo>`, not a checkout) and reads the shared `wt/main`; Claude takes its own worktree with `EnterWorktree` when it wants to change something, and `ExitWorktree` hands a clean one back. `--worktree` (and every review/PR task) leases one up front instead. There is no "no worktree available": the pool grows when every slot is busy and shrinks back to `pool_size` later. The hooks behind this live in each clone's `.claude/settings.local.json`, so a plain `claude` you start inside an orochi clone uses the same pool.

End-of-turn status: orochi asks the agent to finish each reply with an `orochi-status: needs_input|done|blocked|waiting — reason` line, hides it from the transcript and shows it as "waiting for you" / "ready for review" ("ready to push" / "ready for PR" when its work is not on GitHub yet, "waiting on review" once it has a PR; "review submitted" on a review task) / "blocked" / "waiting" (on CI, a reviewer or a deploy; no notification, and the built-in rule "resume after CI finishes" wakes the agent when its PR's checks finish) with the reason in the web and TUI and in notifications, instead of a bare "idle" (docs/api.md, "Agent status"). A `Stop` hook (`orochi hook-stop-status`, installed in each clone's `.claude/settings.local.json`) nudges an agent that forgot the line to add it, within the same turn.

Archive and delete: web/TUI keys `A` archive (one step: stops the agent, frees the worktree slot, hides the task; asks to force when the worktree has unsaved work), `U` unarchive (the task is active again: message it and the agent continues on its branch in a fresh worktree), `X` delete (confirm shows what goes and which branch is kept), `g a` show archived. Only archived (finished) tasks can be deleted; the local branch is deleted only when it is fully pushed or merged, and nothing touches the remote. `archive_done_after_days` in the config auto-archives old done tasks.

Each task shows its context fill ("Context 42%", warn above 80%, red above 95%; the window size comes from Claude) and what it has cost so far in the web task header and the TUI header line; the web status bar sums the loaded tasks (`TaskView.usage`, docs/api.md).

Web client: press `?` for the keys. Typing the first key of a multi-key sequence (`g`, `space`, `[`) pops up a Helix-style "which key" box at the bottom-right listing the possible next keys and their commands (also in the TUI); `esc` cancels the sequence. Cheat sheet: `j`/`k` or `↑`/`↓` move, `←` focus the list, `→` focus the open pane, `enter` open, `ctrl-r` or `space r` rename the task (Enter saves, Esc cancels; the title only, the branch and slot stay), `space R` repo finder, `space f` task finder; `space space` or `ctrl-k` opens the command palette. `esc` in the message box interrupts while the agent works (the next `esc`, or one when idle, leaves it, the draft is kept; `ctrl-[` always leaves and never interrupts). Interrupting the agent: `esc` or `ctrl-c` in the message box (queued messages come back into the box, appended to your draft; if nothing was queued and the agent had not answered yet, your last prompt comes back so you can edit and resend it, though the agent already saw it), or outside the box `esc esc` within half a second (the first `esc` still acts at once, e.g. back to the list); `ctrl-c` (only when no text is selected, so copy works; `cmd-c` never interrupts). Messages you send while the agent works wait in the daemon until its turn ends (`enter` queues; `cmd-enter`/`ctrl-enter` or the Steer now button sends it to the agent right away (`cmd-enter` in an empty box, or the "steer now" button on a queued message, steers what is already queued), it reads it at its next tool call, shown as "sent mid-turn" and not withdrawable); typing `/` in the message box autocompletes skills and slash commands (`↑↓`, `tab`/`enter` insert, `esc` closes the list only); `↑` in an empty box or the `x` on the queued bubble takes the latest one back, and an interrupt returns all of them (shown struck through as withdrawn). Questions the agent asks (`AskUserQuestion`) show as a form with options and an Other field in the web client and the TUI. The terminal UI uses the same command ids and Helix-style keys ([docs/tui.md](docs/tui.md)).

### Use it as an app

The web UI is installable, so it gets its own window, Dock icon and Cmd-Tab entry:

- **Chrome / Edge / Brave:** open the UI (`orochi open`), then the install icon at the right of the address bar (or menu > Cast, save and share > Install page as app). Launch it from the Dock or Spotlight afterwards; the token is remembered.
- **Safari (macOS 14+):** File > Add to Dock while the UI is open.
- **No install:** `orochi open --app` opens a chromeless app window of Chrome/Edge/Brave each time (falls back to your normal browser).

Keep the daemon running (`orochi service install` makes it start at login) so the app always has something to talk to.

### Mac app

A native wrapper (one WKWebView window, no Electron) so links open in your default browser instead of the app browser:

```sh
make mac-app           # builds target/Orochi.app (ad-hoc signed; needs the Xcode command line tools)
make install-mac-app   # copies it to ~/Applications
```

On launch it finds `orochi` (`~/.local/bin`, Homebrew, `~/.cargo/bin`, or your login shell's PATH) and runs `orochi open --print-url` for the URL and token; while the daemon is down it shows a retry page and retries every few seconds. For a remote daemon use the menu orochi > Server URL... (stored in the app's preferences; paste the full URL incl. `?token=...`, empty goes back to local). Links to other origins and `target=_blank` open in the default browser. Desktop notifications work via a native bridge (macOS asks for permission when you turn the toggle on; clicking one opens the matching task), including over plain http. Cmd-W hides the window (Dock click reopens), Cmd-R reloads, Cmd-[ / Cmd-] go back/forward; only cmd shortcuts are claimed, so the web app's keys still work.

### Line comments on a diff

Select lines in the Diff tab and comment on them; Send delivers them to the agent as one message with a compact `[c:<id>] path:lines @ commit` line per comment (no quoted code; [docs/api-m2.md](docs/api-m2.md)). In the transcript each token is a `💬 loader.rs:14-15` chip that jumps to the comment in the diff. The agent can answer with the `comment_reply` tool (optionally resolving the thread); its replies appear under your comment, marked "Claude", and you can reply back.

## Turning on the PR inbox

Off by default. Run `orochi init`, then in `~/.config/orochi/config.toml` uncomment the `[[forge]]` block and restart the daemon:

```toml
[[forge]]
id = "github"
kind = "github"
host = "github.com"                 # or a GHE host
exclude_owners = ["some-org"]            # owners/orgs that are never queried (default: none)
```

It uses `GH_TOKEN` / `GITHUB_TOKEN` or your `gh auth login`. Add the repos you review with `orochi repo add` so review tasks can be opened from a PR. Notifications (ntfy, native macOS, or browser/terminal desktop notifications, no push service needed), rules and the webhook accelerator are in [docs/configuration.md](docs/configuration.md).

### Using the inbox

Each row says why it's there: changes requested, CI failed (with the check name), review requested, new comments since you last looked, conflicts, ready to merge. `space i` is the inbox, `space o` lists every open PR by your role, `g t` toggles a wide sortable PR table in the main pane (PRs view), the Refresh button or `g R` syncs from the forge (forges with `interval_secs = 0` only sync on demand), drag the list divider (or focus it and use arrow keys; double-click resets) to resize the list, `S` changes the sort and `/` filters (`is:failing`, `is:unseen`, `author:bob`, `label:bug`, `repo:api`, `is:draft` / `-is:draft`, `host:ghe.corp.example`; the View menu has quick Drafts show/hide/only and Host pickers that just edit the filter text). Open a PR for the rendered description, checks with links, reviewers, open threads and a Files changed tab (`2`) with threads inline. `u` toggles seen/unread, `g r` refreshes one PR, `g o` opens it on GitHub, `space v` starts a review task (orochi's review prompt, or your own via `[pr_commands]`) and `space a` an address-feedback task (both reopen the PR's running session instead of starting a second one; "New review" or the palette's `pr.review.new` starts another). Sessions started from a PR are listed on the PR page with their state, PR rows show a small `review` / `work` badge while one is open, and the task header carries a "Reviewing repo#42 ..." (or "PR repo#42") link that opens the PR on GitHub (`g o` does the same in the TUI); snooze presets (1h, tonight, tomorrow, until activity) are in the palette. When someone reviews your PR, orochi waits for the burst to settle and asks the PR's work session to address the feedback; when a PR you are reviewing gets new commits, it moves your review session's worktree to the new head and asks that same session to re-review ([configuration](docs/configuration.md#pr-commands-built-in-rules)). The inbox only reads from GitHub: To see every state without a daemon or GitHub: `make mock`.

## Configuration

`orochi init` writes a commented `~/.config/orochi/config.toml` (`OROCHI_CONFIG` overrides the path; `OROCHI_DATA_DIR` the data dir). Everything is optional. Full reference (keys, web asset lookup, interactive `claude-tmux` harness, notifications, rules, webhook): [docs/configuration.md](docs/configuration.md). HTTP/WS contract: [docs/api.md](docs/api.md).

## Development

```sh
make run      # build + run in the foreground, opens the UI
make dev      # daemon + Vite hot reload (UI at http://localhost:5173, proxies /api to the daemon)
make mock     # web UI with mock data, no daemon
make test     # cargo test --workspace + web unit tests
make check    # fmt check, clippy -D warnings, svelte-check, vitest
make stop     # gracefully stop a running daemon
make install  # install orochi + web assets under ~/.local (PREFIX=... to change)
make update   # install, wait for running sub-work (`orochi drain`; Ctrl-C cancels the restart), restart the daemon; open web/app windows reload themselves
make help     # list targets
```

`OROCHI_NO_OPEN=1` stops `orochi open` / `make run` from launching a browser (the URL is printed instead). For experiments, point `OROCHI_DATA_DIR` and `OROCHI_CONFIG` at a temp dir so your real data is untouched. Crate layout and conventions: [CLAUDE.md](CLAUDE.md); decisions: [docs/decisions.md](docs/decisions.md).
