# Terminal UI

```sh
orch tui                         # needs a running daemon (`orch daemon`)
orch tui --dump --keys "space b" # render one frame as text and exit (debugging / scripts)
```

Connects over the daemon's Unix socket (HTTP fallback via `ORCH_DAEMON_URL`), reads the token from the data dir and keeps state live from the `/api/events` WebSocket (reconnects on its own).

Views: Inbox (agent needs me / drafts / my PRs / review requests / watching), Board (by turn), Tree (repo, task), Tasks, Drafts, Rules (`space u`). Open a task for the transcript tail (collapsed tool calls, `e` expands), pending permissions (`y` allow, `Y` allow and remember, `x` deny), and a diff pager on tab `2` (built-in colored unified rendering; if `delta` is on PATH each file is piped through it).

Keys are Helix-flavored and use the same command ids as the web client (`web/src/lib/commands.ts`): `j`/`k`, `gg`/`ge`, `/` filter, `space space` or `ctrl-k` palette (`>` commands, `#` PRs, tasks and repos fuzzy), `space i/b/t/l/d` views, `space f/R/p` task/repo/PR finders, `ctrl-r` or `space r` rename the task (one-line input prefilled with the title; `enter` saves, `esc` cancels; inside the message box `ctrl-r` keeps the draft and renames), `n` new task, `enter` open, `i` message the agent (`esc` keeps the draft; while the agent is running `esc` interrupts it once and any queued messages it had not read come back into the input, appended after your draft with a blank line, then a second `esc` leaves), `y`/`x` approve/deny (permission or draft, drafts show what will be sent first), `ctrl-c` interrupt (also inside the message input; queued messages are restored there), `D` done (asks to force on a 409), `A` archive / `U` unarchive a done task, `X` delete it (a confirm overlay shows the dry-run summary: what is removed, which branch is kept and why; only `y` confirms), `space A` archive all done tasks (palette: "Archive done tasks in this repo"), `g a` toggle archived tasks in the lists, `s` snooze, `*`/`m` watch/mute author, `[t ]t [f ]f [h ]h` diff navigation, `o` open the slot or file in Helix (new tmux window inside tmux, else suspends the TUI), `w` open in the web client, `?` help, `q` or `ctrl-q` quit (`ctrl-c` never quits).

The task header line ends with the context fill and the cost, e.g. `ctx 42%  $0.42` (`ctx 84.1k` while the window is unknown, `ctx ~42%` when the window is assumed; yellow above 80%, red above 95%). The cost is omitted until something has been spent. Values come from `TaskView.usage` (docs/api.md) and update live.

## Line comments (steering from the diff)

Same model and endpoints as the web client (`docs/api-m2.md`): comments are anchored to `(snapshot, path, line range, side)` plus the quoted lines, collect as `pending`, and are sent as ONE steering message with `POST /api/tasks/:id/comments/send`. The TUI never composes the message itself: the daemon does (`orch_core::comment::compose_message`, byte-identical to `composeMessage` in `web/src/lib/comments.ts`); the tray preview (`p`) uses that same Rust function.

On the diff tab (`2`) `v` or `c` starts **line mode**: a cursor (`▌`) on diff lines and comment cards; `j`/`k`, `ctrl-d/u`, `gg`/`ge` move it, `[f ]f [h ]h` jump. Deleted lines are `old`-side, everything else `new`-side (as in the web client). A selection stays on one file and side and must be contiguous.

| Key | Command id | Action |
|---|---|---|
| `v` | `diff.select` | start / drop a line selection at the cursor (`j`/`k` extend it, `▍` marks the rows) |
| `c` | `diff.comment` | write a comment on the selection, else on the cursor line (`enter` saves it as pending, `esc` cancels; the TUI has not adopted the web client's send-now behaviour yet: web sends on `enter` and batches on `ctrl-enter`, and hides resolved comments behind a "Show resolved" toggle) |
| `esc` | `diff.cancel` | drop the selection, then leave line mode, then (as always) go back |
| `[c` `]c` | `comment.prev` / `comment.next` | jump between comment cards |
| `s` | `comment.send` | (cursor on a pending card) send just this comment as a steer |
| `e` | `comment.edit` | edit a pending comment |
| `dd` | `comment.delete` | delete a pending comment |
| `r` | `comment.resolve` | resolve, or reopen a resolved one |
| `R` | `comment.reply` | reply: a new comment on the same lines |
| `space c` | `comments.tray` | pending tray: `j/k`, `enter` jump to it in the diff, `e` edit, `d` delete, `n` note, `p` preview of the exact message, `S` send all |
| `space n` | `comments.note` | write the overall note (`## Overall`) that goes with the next send |
| `space m` / `space M` / `space e` | `task.set_mode` / `task.set_model` / `task.set_effort` | picker for the open (or selected) task's permission mode, model, effort: `j/k` or `0-9`, `enter` (row 0 = back to the default; `Other…` lets you type a model name). The task header shows `[mode · model · effort]` (`*` = set on the task; magenta = `auto`, red = `bypassPermissions`). Applies from the next turn |
| `space s`, `ctrl-enter` | `comments.send` | send all pending comments (plus the note) as one steer |

Cards render under their line: status (`pending` / `sent` / `resolved`), the range, and the server's re-anchoring result: `moved to 18-19` when later turns shifted the quoted code, `outdated` / `code changed since sent` when it is gone. Latest views (`base → live`, newest turn) place a card under `current_end_line`; an older turn shows only the comments made on exactly that snapshot, at their original lines. Latest-view comments whose lines are not part of the diff are listed first under "unplaced comments". A `●` in the gutter marks commented lines and the task header shows the pending count. New comments record the snapshot and turn of the view they were made in.

Line mode (and any task with comments) uses the built-in renderer even when `delta` is on PATH: its output cannot be mapped back to diff lines. Plain viewing of a comment-free diff still uses `delta`.

## Rules view

`space u` (command `rules.open`, also in the palette) opens the rules list from `GET /api/rules`: each rule with its state (`on`, `off`, `invalid`; `*` = overridden in the UI, `rules.toml` is never rewritten), event, firings in the last hour against `max_per_hour` and the last firing; below it the detail of the rule under the cursor (`when`, `do`, validation error, warnings). Under "Recent firings" come the last 50 from `GET /api/rules/firings` (kept live by `rule_fired` events); `enter` on a firing opens its task when it has one.

| Key | Command id | Action |
|---|---|---|
| `e` or `enter` on a rule | `rules.toggle` | enable / disable (`PATCH /api/rules/:name`); invalid rules cannot be enabled |
| `R` | `rules.reload` | `POST /api/rules/reload` (also reloads by itself on file change); a failed parse keeps the previous rules and is shown in the header |

`orch tui --dump --view rules` renders the view headless.


## Messages while the agent works

A message sent mid-turn is shown `(queued, sent when the agent finishes)`: the daemon holds it and sends it as the next turn (see `docs/api.md`). Interrupting (`ctrl-c`, or `esc` in the message input) withdraws held messages: they are shown struck through as withdrawn and their text lands in the message input. Alt-enter in the message input while the agent runs is "steer now": the message goes to the agent immediately (read at its next tool call; shown `(sent mid-turn)`, not withdrawable). The `/` skill autocomplete is web-only for now. The web client additionally has an `x` button on a queued bubble and `up` in an empty box to take one back; the TUI has no per-message withdraw yet.
