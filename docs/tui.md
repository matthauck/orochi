# Terminal UI

> **Aspirational.** The terminal UI is built and has tests, but it has not been used or tried much in real work yet. Expect rough edges; the web client and the Mac app are the supported way to use Orochi.

```sh
orochi tui                         # needs a running daemon (`orochi daemon`)
orochi tui --theme light           # auto (default) | dark | light | mono
orochi tui --no-mouse              # keep the terminal's own text selection
orochi tui --dump --keys "g p" # render one frame as text and exit (debugging / scripts)
```

Connects over the daemon's Unix socket (HTTP fallback via `OROCHI_DAEMON_URL`), needs no token there (the daemon trusts a same-user socket peer; a remote profile brings a session token) and keeps state live from the `/api/events` WebSocket (reconnects on its own).

## Screen

```
 orochi  Inbox 3  Tasks  PRs  Repos  Rules             ⠋ 1 running   synced 2m ago   $5.09   ● live   top bar
 Agent needs me  3                │  Fix flaky retry test in the scheduler       ● your turn
▎ Fix flaky retry test in the…12m │  widgets · fix-flaky-retry-test · 2 turns          $0.02   detail:
  widgets             ● your turn │  Transcript   Diff · base → live              manual       task header
  Add structured diff export  3m  │ ─────────────────────────────────────────────────────
  widgets             ● your turn │  ▎ fix the flaky retry test                              reading column
                                  │  ✓ Bash  cargo test --workspace  test result: ok
 enter open   n new task   …                          space space palette   ? help   status line
```

- **Top bar**: views (counts in the warn colour), a spinner with the number of running agents, forge sync (`syncing`, `synced 3m ago`, `not synced`, or `sync failed (host): ...` in red; hidden without forges), what the loaded tasks have cost so far (`$5.09`, like the web status bar), the connection.
- **List** (left) and **detail** (right) are separated by a single divider; no boxes. At 100+ columns both show: the detail is the open task, or a read-only preview of the item under the cursor (task header and transcript tail, rule, PR). Below 100 columns one pane shows at a time (the list, or the open task).
- **Rows** take two lines: title and age, then quiet meta (repo, branch, author) and one coloured status word at the right. The row under the cursor has a full-width background bar and an accent `▎`; the open task keeps its `▎` while you read it.
- **Status line** shows the keys that apply to the focused pane (list, transcript, diff, line mode) plus `space space` palette and `?` help; it also shows the filter and toasts (which fade). **Which-key popup**: after the first key(s) of a multi-key sequence (`g`, `space`, `[`) a bordered box appears at the bottom-right, above the status line, listing each possible next key and its short label (at most 20 characters, e.g. `Address PR`, `Archive / unarchive`; the `label` of the command, else its title; `+N more…` where it leads to further keys; only commands available right now). It updates as you type, and goes away when the sequence completes or breaks, or on `esc` (which cancels only the sequence). A prefix that is not itself a binding waits indefinitely; a prefix that is (so it could fire on its own) still fires after 1 s.
- **Overlays** (palette, help, pickers, confirmations, inputs) are the only things with borders (rounded); the screen behind is dimmed and the overlay casts a one-cell shadow. Fuzzy matches are highlighted in the palette.
- **Mouse** (unless `--no-mouse` / `OROCHI_TUI_NO_MOUSE`): click a row to open it, click the view names in the top bar and the Transcript / Diff tabs, wheel scrolls the list or the transcript / diff. Hold shift (alt in some terminals) to select text.

### Layout keys

| Key | Command id | Action |
|---|---|---|
| `enter`, `z a` | `task.open`, `inbox.toggle_group` | on a collapsible section header (inbox: "From your teammates", "Team requests"; Tasks: "Mine" (no PR, or a PR you authored) and "Others' PRs" (work or reviews on someone else's PR); they are cursor stops) `enter` or `z a` collapses / expands it (in memory only). The web client uses `z a` for the section under the cursor, and clicking the header |
| `ctrl-b`, `g b` | `view.toggleList` | hide / show the list (same id and keys as the web client; use `g b` inside tmux, where `ctrl-b` is the prefix): the open task takes the whole width, on the list screen the list does |
| (palette) | `notify.desktop` | toggle desktop notifications: every daemon `notification` event is also written to the terminal as an OSC 9 notification (`ESC ] 9 ; title: body BEL`, control characters stripped), which iTerm2, Ghostty and WezTerm show as a macOS notification. Off by default; remembered in `~/.config/orochi/tui-desktop-notify` (`$XDG_CONFIG_HOME` honoured) |
| `<` / `>` | `view.listNarrower` / `view.listWider` | resize the list pane by 4 columns |
| `G` / `gg` / `ge` | `nav.bottom` / `nav.top` | jump to the end / start (the transcript follows new output again at the bottom) |
| `ctrl-d` / `ctrl-u` | `nav.pageDown` / `nav.pageUp` | half a page |

The transcript scrolls smoothly: it sticks to the bottom while the agent streams and stops following as soon as you scroll up (a `↓ N more · G` pill shows what you missed). The list scrolls only when the cursor leaves the window.

### Transcript

Wrapped to a reading column (at most 88 columns, centered). Your messages carry an accent rail `▎`; the agent's prose is plain text; each tool call is one line (`✓ Bash  cargo test`, `✗` on failure, a spinner while it runs; `e` expands them); thinking is a faint `◌ thought for 4s`; subagents and background commands use the accent colour with their state; permission requests, warnings and errors are `▎` callouts. While the agent works, the header shows a spinner and the last line shows what it is doing (`Running Bash… 4s`).

### Diff

A sticky bar at the top of the diff shows the file under the first visible line (`path  2/5`) with the totals, progress and the `LINE` / `SELECT` mode; file headers are bars, hunk headers are faint, added / removed lines have a tinted background across the whole row.

### Colours

One accent (selection, links, the open item), three status colours (`ok` green, `warn` amber, `err` red), dim for meta, a violet for subagents and `auto` mode. The palette follows the terminal: `--theme auto` (default) reads `COLORFGBG` (dark unless it says the background is light), `--theme dark|light` forces it, `--theme mono` or `NO_COLOR=1` drops colour completely (selection becomes reverse video, meta is dim, nothing else changes). Order of precedence: `--theme`, `OROCHI_TUI_THEME`, `tui_theme` in `config.toml`, then auto. 24-bit colour is used where the terminal supports it (`COLORTERM`), else the nearest xterm-256 colour.

Views: Inbox (agent needs me / my PRs / review requests / watching), Tasks, PRs, Repos, Rules. `g i/t/p/r/u` go to them; `view.groupByRepo` (palette) groups Tasks and PRs by repo. Open a task for the transcript tail (collapsed tool calls, `e` expands), pending permissions (`y` allow, `x` deny), and a diff pager on tab `2` (built-in colored unified rendering; if `delta` is on PATH each file is piped through it).

Keys are Helix-flavored and use the same command ids and the same scheme as the web client (`web/src/lib/keymap.ts`): `g` goes somewhere, `space` picks or acts on the thing in front of you, `[` / `]` step within the view.

| Keys | Action |
|---|---|
| `j`/`k`, `gg`/`ge`/`G`, `/` | move, top / bottom, filter (fuzzy text plus the terms `is:draft` (the inbox hides drafts unless you ask; the PRs view: only drafts), `is:archived` / `is:archive` (archived tasks, fetched on demand), `is:mine` / `is:others` (tasks); `-` negates) |
| `g i` `g t` `g p` `g r` `g u` | go to Inbox, Tasks, PRs, Repos, Rules (`g i` / `g t` / `g p` also reopen a hidden list) |
| `g o` | open the focused (or the task's linked) PR on the forge |
| `space space`, `ctrl-k` | palette (`>` commands, `#` PRs; tasks and repos fuzzy) |
| `space t` / `space p` | task finder / PR finder |
| `space r` `m` `M` `e` | rename the task (one-line input; `enter` saves; inside the message box `ctrl-r` keeps the draft and renames), permission mode, model, effort |
| `space w` | PR contexts only (the list cursor on a PR row; an open task's linked PR does not count): work on this PR: opens the PR's running session (review or work), else starts one on the PR head with no first message, for you to type. Review and address feedback are palette commands (`pr.review`, `pr.address`) |
| `space a` / `space d` | Repos view: add a repo (one-line remote URL input, `POST /api/repos`) / discover repos |
| `space c` / `space n` | pending comment tray / overall note |
| `right` | on a PR: open its work session (in the PR card too); `left` goes back |
| `n`, `ctrl-n` | new task (repo picker, then prompt) |
| `enter` | open; on a collapsible inbox section header, collapse / expand it |
| `i` | message the agent (`enter` sends, and while the agent runs steers now, on an empty draft every queued message; `alt-enter` queues for the next turn; while the agent runs the first `esc` interrupts: queued messages come back into the input after your draft; with none queued, a last prompt the agent has not answered or acted on comes back too, rewound out of the conversation; a second `esc` leaves and keeps the draft; `ctrl-c` also interrupts; `←` in an empty input leaves it) |
| `i` then `!cmd` | shell mode (the input turns yellow): `enter` runs `cmd` in the task's worktree instead of messaging the agent; the run shows in the transcript (`$ cmd`, the last output lines, `e` expands, exit status) and the agent never sees it. Palette: "Send the last shell output to the agent" (`shell.send_last`) puts the command, output and status into the input as a fenced block; "Stop running shell commands" (`shell.stop`) |
| `y` `x` | approve, deny the permission (one-off: nothing is remembered; standing allows belong in Claude Code's permission settings) |
| `ctrl-c` | interrupt (never quits) |
| `space z`, `/rewind` | rewind to before a message (`task.rewind`; `/rewind` or `/fork` as the whole message runs the command instead of messaging the agent): pick the message, then what to restore (conversation and files, conversation only, files only); the message comes back into the input. Rewound turns show as one collapsed line; `e` expands them |
| `space F`, `/fork` | fork into a new task from before a message, rewound ones included, or from now (`task.fork`) |
| `space A` | archive (stops the agent, frees the worktree; asks to force on a 409; when the task's branch is not merged, asks `k`/`enter` keep it or `d` delete it), or unarchive when the task is already archived (`task.archiveToggle`) |
| `space s` | snooze |
| `[t ]t [f ]f [h ]h` | diff turn / file / hunk navigation |
| `o` / `w` | open the slot or file in Helix (new tmux window inside tmux, else suspends the TUI) / open in the web client |
| `ctrl-b` | hide / show the list (tmux eats it: use the palette) |
| `?`, `q` / `ctrl-q` | help, quit |

Rare actions are palette-only, as in the web client: unarchive without toggling (`task.unarchive`), delete an archived task (`task.delete`, confirm overlay with the dry-run summary, only `y` confirms), show archived (`view.showArchived`), poll forges, watch / mute / priority the PR author (`author.*`), decline a review requested of you and remove a team request (`pr.decline_review`, `pr.remove_team_request`; confirm with `y`, with several teams a digit picks which), group by repo, collapse a section (`inbox.toggle_group`). Not ported (web-only): theme, in-app find and the find-file palette (`palette.files`, `space f`, offered only in diff views on the web), the "Unopened review requests" report (`view.ignoring`, the web's renamed "ignoring" list), the diff file tree (`space e`, `g f`), PR sort, seen toggle (`u`), `-` collapse file.

The task header line ends with the context fill and the cost, e.g. `ctx 42%  $0.42` (`ctx 84.1k` while the window is unknown, `ctx ~42%` when the window is assumed; yellow above 80%, red above 95%). The cost is omitted until something has been spent. Values come from `TaskView.usage` (docs/api.md) and update live.

## Agent questions

When the agent calls `AskUserQuestion` the transcript shows a `▎ question` callout (waiting for you / answered / skipped, with the answers once given), the task row says "has a question", and `y` opens the answer form (`x` skips the question, a deny). Keys in the form: `j`/`k` move, `space`/`enter` pick an option (single-select replaces, multi-select toggles), `1`-`9` pick that option of the current question, on the `Other` row `enter` or just typing adds free text (`enter`/`tab`/`esc` end the text), `tab` jumps to the Answer row, `enter` there sends the answers (every question needs one), `x` skips, `esc` closes the form and leaves the question pending.

## Line comments (steering from the diff)

Same model and endpoints as the web client (`docs/api-m2.md`): comments are anchored to `(snapshot, path, line range, side)` plus the quoted lines, collect as `pending`, and are sent as ONE steering message with `POST /api/tasks/:id/comments/send`. The TUI never composes the message itself: the daemon does (`orochi_core::comment::compose_message`, byte-identical to `composeMessage` in `web/src/lib/comments.ts`); the tray preview (`p`) uses that same Rust function.

On the diff tab (`2`) `v` or `c` starts **line mode**: a cursor (`▌`) on diff lines and comment cards; `j`/`k`, `ctrl-d/u`, `gg`/`ge`/`G` move it, `[f ]f [h ]h` jump. Deleted lines are `old`-side, everything else `new`-side (as in the web client). A selection stays on one file and side and must be contiguous.

| Key | Command id | Action |
|---|---|---|
| `v` | `diff.select` | start / drop a line selection at the cursor (`j`/`k` extend it, `▍` marks the rows) |
| `c` | `diff.comment` | write a comment on the selection, else on the cursor line (`enter` saves it as pending, `esc` cancels; the TUI has not adopted the web client's send-now behaviour yet: web sends on `enter` and batches on `ctrl-enter`, and hides resolved comments behind a "Show resolved" toggle) |
| `f` | `diff.freeze` | freeze the diff at the latest turn's snapshot (header shows `❄ frozen at turn N`; `changes pending` once the agent edited files; before the first turn it holds the live diff, `❄ frozen`). Also held while a line comment is being written. `f` again loads the latest |
| `F` | `diff.sinceFrozen` | unfreeze to everything since the frozen turn (`since turn N`: `turn:N → live`) |
| `esc` | `diff.cancel` | drop the selection, then leave line mode, then (as always) go back |
| `[c` `]c` | `comment.prev` / `comment.next` | jump between comment cards |
| `s` | `comment.send` | (cursor on a pending card) send just this comment as a steer |
| `e` | `comment.edit` | edit a pending comment |
| `dd` | `comment.delete` | delete a pending comment |
| `r` | `comment.resolve` | resolve, or reopen a resolved one |
| `R` | `comment.reply` | reply: a new comment on the same lines |
| `space c` | `comments.tray` | pending tray: `j/k`, `enter` jump to it in the diff, `e` edit, `d` delete, `n` note, `p` preview of the exact message, `S` send all |
| `space n` | `comments.note` | write the overall note (`## Overall`) that goes with the next send |
| `space m` / `space M` / `space E` | `task.set_mode` / `task.set_model` / `task.set_effort` | picker for the open (or selected) task's permission mode, model, effort: `j/k` or `0-9`, `enter` (row 0 = back to the default; `Other…` lets you type a model name). The task header shows `[mode · model · effort]` (`*` = set on the task; magenta = `auto`, red = `bypassPermissions`). Applies from the next turn |
| `ctrl-enter` | `comments.send` | send all pending comments (plus the note) as one steer |

Cards render under their line: status (`pending` / `sent` / `resolved`), the range, and the server's re-anchoring result: `moved to 18-19` when later turns shifted the quoted code, `outdated` / `code changed since sent` when it is gone. Latest views (`base → live`, newest turn) place a card under `current_end_line`; an older turn shows only the comments made on exactly that snapshot, at their original lines. Latest-view comments whose lines are not part of the diff are listed first under "unplaced comments". A `●` in the gutter marks commented lines and the task header shows the pending count. New comments record the snapshot and turn of the view they were made in.

Line mode (and any task with comments) uses the built-in renderer even when `delta` is on PATH: its output cannot be mapped back to diff lines. Plain viewing of a comment-free diff still uses `delta`.

## Rules view

`g u` (command `rules.open`, also in the palette) opens the rules list from `GET /api/rules`: each rule with its state (`on`, `off`, `invalid`; `*` = overridden in the UI, `rules.toml` is never rewritten), event, firings in the last hour against `max_per_hour` and the last firing; below it the detail of the rule under the cursor (`when`, `do`, validation error, warnings). Under "Recent firings" come the last 50 from `GET /api/rules/firings` (kept live by `rule_fired` events); `enter` on a firing opens its task when it has one.

| Key | Command id | Action |
|---|---|---|
| `e` or `enter` on a rule | `rules.toggle` | enable / disable (`PATCH /api/rules/:name`); invalid rules cannot be enabled |
| `R` | `rules.reload` | `POST /api/rules/reload` (also reloads by itself on file change); a failed parse keeps the previous rules and is shown in the header |

`orochi tui --dump --view rules` renders the view headless.


## Messages while the agent works

Enter in the message input while the agent runs is "steer now": the message goes to the agent immediately (read at its next tool call; shown `(sent mid-turn)`, not withdrawable). A message queued mid-turn with `alt-enter` is shown `(queued, sent when the agent finishes)`: the daemon holds it and sends it as the next turn (see `docs/api.md`). Interrupting (`ctrl-c`, or the first `esc` in the message input while the agent runs) withdraws held messages: they are shown struck through as withdrawn and their text lands in the message input. `enter` on an empty draft (or the `message.steer_queued` command) steers every queued message now. With nothing held, a last prompt the agent has not answered or acted on is taken back too: the conversation is rewound to before it, so the agent no longer has it. A steered message, or a prompt it answered, stays sent. The `/` skill autocomplete is web-only for now. The web client additionally has an `x` button on a queued bubble and `up` in an empty box to take one back; the TUI has no per-message withdraw yet.
