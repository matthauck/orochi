# Using orochi

Everything here is also reachable from the web client's command palette (`⌘K` / `space space`). The terminal UI uses the same command ids and keys ([tui.md](tui.md)).

## CLI

```sh
orochi daemon                             # start in the background (logs: <data dir>/daemon.log); --foreground to stay attached
orochi open [--print-url]                 # open the web UI (mints a `browser@<host>` session over the Unix socket)
orochi session new --client <name> [--scope full|mobile]   # mint a revocable client token (last stdout line); also `session list`, `session revoke <client>|--id <id>`
orochi repo add <git-url>                 # register a repo; orochi repo list; orochi repo remove <name>
orochi repo move <name> [<path>]          # move its clone under repos_root (default: where repos_layout puts it)
orochi repo move --all [--dry-run]        # after changing repos_root / repos_layout: move every repo not in its place
orochi repo prune-branches <name> [--dry-run]   # delete local branches that are merged or fully pushed (also runs hourly)
orochi task new --repo <name> [--kind work|review|triage|scratch] [--harness claude-tmux] [--mode auto] [--model sonnet] [--effort high] [--worktree] "<prompt>"
orochi task set <task> [--mode <m>] [--model <m>] [--effort <e>] [--clear mode|model|effort]   # applies from the next turn
orochi task list [--all | --archived]
orochi task archive <task> [--force] [--branch delete|keep]   # finish and hide: stop the session, free the worktree slot (reversible); alias: done. A merged branch is deleted; --branch decides for an unmerged one
                                          # --done [--repo X] archives any leftover finished tasks
orochi task unarchive <task>
orochi task rm <task> [--yes]             # delete a done/archived task for good: shows what goes, asks first
orochi config reload                      # re-read config.toml in the running daemon (see configuration.md)
orochi stop [--now] [--force] [--timeout <secs>]   # gracefully stop the daemon (also `make stop`, `orochi daemon --stop`); first waits up to 10 min for running subagents / background jobs, --now skips that
                                          # a launchd/systemd service (`orochi service install`) is stopped through launchd/systemd so it is not restarted
                                          # --timeout: wait this long for the exit before escalating (default 20s); --force: skip the wait, SIGTERM, then SIGKILL after the timeout (default 5s)
orochi start                              # start the daemon: the installed launchd/systemd service if any, else detached (`orochi daemon`)
orochi drain [--max-wait <secs>]          # put the daemon in draining mode (agents asked to wrap up, no new subagents/jobs, left on until restart or `orochi drain --cancel`) and wait for running subagents / background jobs to finish (a restart kills them; claude-tmux sessions survive restarts and are not waited on)
orochi task rename <task> <new title...>  # rename a task (branch and slot are unchanged)
orochi attach <task>                      # tmux attach, for tasks using the claude-tmux harness
orochi tui                                # terminal UI: split list/detail, two-line rows, light/dark/NO_COLOR themes, mouse (see tui.md)
orochi init                               # write a commented starter config
orochi doctor                             # check git, claude, tmux, GitHub auth, web assets, config, daemon
orochi service install                    # launchd plist / systemd user unit
```

Worktrees: a new task starts at the repo's clone root (`<repos_root>/<host>/<owner>/<repo>`, `~/code/...` by default, see [configuration.md](configuration.md#where-repos-live); not a checkout) and reads the shared `wt/main`; Claude takes its own worktree with `EnterWorktree` when it wants to change something, and `ExitWorktree` hands a clean one back. `--worktree` (and every review/PR task) leases one up front instead. There is no "no worktree available": the pool grows when every slot is busy and shrinks back to `pool_size` later. The hooks behind this live in each clone's `.claude/settings.local.json`, so a plain `claude` you start inside an orochi clone uses the same pool.

End-of-turn status: orochi asks the agent to finish each reply with an `orochi-status: needs_input|done|blocked|waiting — reason` line, keeps it out of the transcript (the daemon never sends it to clients, not even while it streams) and shows it at the end of the turn as "waiting for you" / "ready for review" ("ready to push" / "ready for PR" when its work is not on GitHub yet, "waiting on review" once it has a PR; "review submitted" on a review task) / "blocked" / "waiting" (on CI, a reviewer or a deploy; no notification, and the built-in rule "resume after CI finishes" wakes the agent when its PR's checks finish) with the reason in the web and TUI and in notifications, instead of a bare "idle" (api.md, "Agent status"). A `Stop` hook (`orochi hook-stop-status`, installed in each clone's `.claude/settings.local.json`) nudges an agent that forgot the line to add it, within the same turn.

Archive and delete: web/TUI keys `A` archive (one step: stops the agent, frees the worktree slot, hides the task; asks to force when the worktree has unsaved work), `U` unarchive (the task is active again: message it and the agent continues on its branch in a fresh worktree), `X` delete (confirm shows what goes and which branch is kept), `g a` show archived. Only archived (finished) tasks can be deleted; the local branch is deleted only when it is fully pushed or merged, and nothing touches the remote. `archive_done_after_days` in the config auto-archives old done tasks.

Task groups: a task an agent starts with `spawn_task` is listed under the task that started it, indented in the web Tasks list. "Group under task…" in the palette moves the open task under another one, or back to the top level; agents can regroup tasks of their repo too (`set_parent`). Archiving a task with tasks under it asks whether to archive them too (`a`) or only it (`o`). Archiving them all refuses, and archives nothing, if any of them has unsaved work.

Each task shows its context fill ("Context 42%", warn above 80%, red above 95%; the window size comes from Claude) and what it has cost so far in the web task header and the TUI header line; the web status bar sums the loaded tasks (`TaskView.usage`, api.md).

What the cost means: it is Claude Code's own estimate (`total_cost_usd` / `cost-state.totalCostUSD`), i.e. the tokens priced at **API list prices**, including subagents, the same number `/cost` shows. It is not what you pay on a Pro/Max subscription (a flat fee with usage limits), and it will not match the Claude usage dashboard, which shows plan usage, not dollars. Orochi stores the per-turn difference of Claude's cumulative figure and sums it per session, task (`TaskView.usage`) and day (`GET /api/usage`). Claude keeps that figure across `--resume`, so on every resume orochi starts from the last value in the session transcript; daemons before that fix counted the whole earlier history again on each resume (idle reap, daemon restart, model/mode/effort change), so costs recorded by them can be too high, by a lot for long tasks that were resumed often. Recorded costs are not rewritten.

Web client: press `?` for the keys. Typing the first key of a multi-key sequence (`g`, `space`, `[`) pops up a Helix-style "which key" box at the bottom-right listing the possible next keys and their commands (also in the TUI); `esc` cancels the sequence. Cheat sheet: `j`/`k` or `↑`/`↓` move, `←` focus the list, `→` focus the open pane, `enter` open, `ctrl-r` or `space r` rename the task (Enter saves, Esc cancels; the title only, the branch and slot stay), `space R` repo finder, `space f` task finder; `space space` or `ctrl-k` opens the command palette. `esc` in the message box interrupts while the agent works (the next `esc`, or one when idle, leaves it, the draft is kept; `ctrl-[` always leaves and never interrupts). Interrupting the agent: `esc` or `ctrl-c` in the message box (queued messages the agent has not seen come back into the box, appended to your draft; with none queued, a last prompt the agent has not answered or acted on comes back too, rewound out of the conversation so the agent no longer has it; a steered message, or a prompt it answered, stays sent), or outside the box `esc esc` within half a second (the first `esc` still acts at once, e.g. back to the list); `ctrl-c` (only when no text is selected, so copy works; `cmd-c` never interrupts). Messages you send while the agent works wait in the daemon until its turn ends (`enter` queues; `cmd-enter`/`ctrl-enter` or the Steer now button sends it to the agent right away (`cmd-enter` in an empty box, or the "steer now" button on a queued message, steers what is already queued), it reads it at its next tool call, shown as "sent mid-turn" and not withdrawable); typing `:` and two letters in the message box autocompletes Slack-style emoji (`:tada` → 🎉; `:shortcode:`s in messages render as emoji too; `:shipit:` is GitHub's squirrel image); typing `/` in the message box autocompletes skills and slash commands (`↑↓`, `tab`/`enter` insert, `esc` closes the list only); `↑` in an empty box or the `x` on the queued bubble takes the latest one back, and an interrupt from the keyboard returns all of them (shown struck through as withdrawn). The Interrupt button instead keeps them: the agent stops and gets them right away as its next turn. Questions the agent asks (`AskUserQuestion`) show as a form with options and an Other field in the web client and the TUI; sending a message instead skips the question and the agent reads your message. The terminal UI uses the same command ids and Helix-style keys ([tui.md](tui.md)).

## Line comments on a diff

Select lines in the Diff tab and comment on them; Send delivers them to the agent as one message with a compact `[c:<id>] path:lines @ commit` line per comment (no quoted code; [api-m2.md](api-m2.md)). In the transcript each token is a `💬 loader.rs:14-15` chip that jumps to the comment in the diff. The agent can answer with the `comment_reply` tool (optionally resolving the thread); its replies appear under your comment, marked "Claude", and you can reply back.
