# Terminal UI

```sh
orch tui                         # needs a running daemon (`orch daemon`)
orch tui --dump --keys "space b" # render one frame as text and exit (debugging / scripts)
```

Connects over the daemon's Unix socket (HTTP fallback via `ORCH_DAEMON_URL`), reads the token from the data dir and keeps state live from the `/api/events` WebSocket (reconnects on its own).

Views: Inbox (agent needs me / drafts / my PRs / review requests / watching), Board (by turn), Tree (repo, task), Tasks, Drafts. Open a task for the transcript tail (collapsed tool calls, `e` expands), pending permissions (`y` allow, `Y` allow and remember, `x` deny), and a diff pager on tab `2` (built-in colored unified rendering; if `delta` is on PATH each file is piped through it).

Keys are Helix-flavored and use the same command ids as the web client (`web/src/lib/commands.ts`): `j`/`k`, `gg`/`ge`, `/` filter, `space space` or `ctrl-k` palette (`>` commands, `#` PRs, tasks and repos fuzzy), `space i/b/t/l/d` views, `space f/r/p` task/repo/PR finders, `n` new task, `enter` open, `i` message the agent (`esc` keeps the draft), `y`/`x` approve/deny (permission or draft, drafts show what will be sent first), `ctrl-c` interrupt, `D` done (asks to force on a 409), `s` snooze, `*`/`m` watch/mute author, `[t ]t [f ]f [h ]h` diff navigation, `o` open the slot or file in Helix (new tmux window inside tmux, else suspends the TUI), `w` open in the web client, `?` help, `q` or `ctrl-q` quit (`ctrl-c` never quits).
