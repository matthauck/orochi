# Daemon <-> web integration findings

Run: daemon (isolated data dir, port 7899, model haiku) + web client built from `HEAD` (`web/dist`, pre-M2), driven in the browser pane and with curl. Verified end to end: token bootstrap, task list/inbox/board/tree, repo picker, new task, permission prompt (button and `y` key), partial-text streaming, whole-change / per-turn / since-I-looked diffs, follow-up message, steer (`queued: true`), interrupt, done (409, then force), queued task starting when a slot frees, deny with message, remember, restart + `--resume`, WS reconnect. All JSON field names/types of every endpoint match `web/src/lib/types.ts` (checked programmatically). No console errors apart from expected WS failures while the daemon was restarting.

Everything below is web-side (not edited, per instructions).

1. **Transcript load is not paginated** (`web/src/lib/app.svelte.ts` `loadTask`, `api.transcript(id, after)` with default `limit=500`). The daemon honours `limit` and returns `last_seq` = seq of the last *returned* entry. A task with more than 500 entries only loads the first 500 and the rest are missed until new WS events arrive. Fix: loop `while (entries.length === limit)` using `last_seq` as the next `after`.
   **FIXED: `loadTask` now pages via `fetchAllEntries` (`lib/paginate.ts`, tested), looping on `after`=last returned seq until a short page.**
2. **Composer is enabled for a done task** (`Composer.svelte`/`TaskPane.svelte`). `POST /messages` on a done task returns `409 conflict "task X is done"`, shown only as an error toast. Fix: hide or disable the composer when `task.done_at != null`; likewise "Interrupt"/"Done" buttons (Done on a done task is a harmless no-op).
   **FIXED: composer replaced by a "task is done" notice, Interrupt/Done buttons and interrupt/done/composer commands hidden for done tasks, permission buttons not live.**
3. **Done tasks are unreachable in the UI**: `listTasks()` never passes `include_done=true`, and `refetchAll` replaces the store, so a done task vanishes from every list after reload (it stays only until then). Fix: add a "show done" toggle that passes `include_done=true`.
   **FIXED: "done" checkbox in the list header and palette command "Toggle: show done tasks" (persisted) pass `include_done=true`; the open task is kept across refetches.**
4. **Diff tab on a done task**: the web requests `to=live`. Before this change the daemon answered `409 task has no worktree slot`; the daemon now resolves `to=live` for a done task to the latest snapshot, so it renders. The web should still show the label "live" only for non-done tasks.
   **FIXED: the "live" badge/option is shown only for non-done tasks ("latest" / no badge for done).**
5. **Duplicate diff request** when switching to Per turn: `GET /diff?from=turn:0&to=turn:1` is issued twice (`DiffView.svelte`, effect re-running on `ui.diff` and `diffVersion`). Harmless; dedupe.
   **FIXED: `DiffView` skips a fetch whose (task, from, to, version) key equals the previous one.**
6. `markDone` always sends `{ "force": false }` first, which is correct; the 409 confirm uses `window.confirm` (verified it forces on accept). Note native dialogs are suppressed in some embedded browsers, where the force path is then unreachable; consider an in-page confirm.
   **FIXED: 409 now opens an in-app dialog (`ConfirmDone.svelte`) showing the reason; y/Enter forces, n/Esc cancels.**
7. api.md ambiguity resolved in favour of the daemon: `seen_turn` is `null` until first `/seen` (types.ts already allows null); `last_seq` is the last returned entry's seq.
   **No web action needed (types already allow null).**

## M2 end to end (line-comment steering)

Run: fresh daemon (port 7898, haiku, file:// remote with a 29-line `calc.py`) + `web/dist` built from the current tree, driven in the browser pane. Verified: task creation and permission approval (key and button); Diff tab line cursor (click, `v` + `j`/`k` range, shift-click range); `c` editor, ctrl-enter save as pending (`POST /comments`); pending tray with overall note; ctrl-enter send (`POST /comments/send`). The composed user message in the transcript is byte-identical to the `docs/api-m2.md` format (checked against the raw transcript entry: fences, `7-8` / `11-13` ranges, `## Overall`). The agent's follow-up turn ran and edited the file; afterwards the server reported the first comment as moved (`current` 8-9, shown "moved to L8-9") and the second as `lines_changed_since_sent` ("lines changed"); resolving a comment (`PATCH`) works and updates the card. No console errors, no failed requests, no daemon warnings. Reload refetches comments.

Fixed: nothing needed fixing; no web or daemon changes were made.
