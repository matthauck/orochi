# Claude Code stream-json protocol (observed, claude 2.1.312)

Fixtures in `tests/fixtures/*.jsonl` are real captures (init/tool lists trimmed, thinking signatures replaced).

## Launch

```
claude -p --verbose --input-format stream-json --output-format stream-json \
  [--include-partial-messages] --permission-mode <m> \
  --permission-prompt-tool mcp__orochi__approve --mcp-config <file> \
  [--resume <id>] [--model ..] [--append-system-prompt ..] --settings '<json>'
```

- `--verbose` is required for stream-json output. `--permission-mode` accepts `default` (still works, init reports `default`), `acceptEdits`, `plan`, `bypassPermissions`, `dontAsk`, `auto`, `manual`.
- stdin stays open: the process is long-lived and handles many turns. Closing stdin ends the process cleanly after the current turn (exit 0).
- `--replay-user-messages` echoes our user messages back (`isReplay: true`); the adapter does not use it.
- Hooks via inline `--settings` JSON work (`{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"..."}]}]}}` fired the command).

## Input (stdin, one JSON object per line)

- User message / follow-up: `{"type":"user","message":{"role":"user","content":"text"}}`.
- With images, `content` is an array: one block per image, then the text block (omitted when the text is empty): `{"type":"user","message":{"role":"user","content":[{"type":"image","source":{"type":"base64","media_type":"image/png","data":"<base64>"}},{"type":"text","text":"..."}]}}`. This is the Anthropic Messages API content shape; the adapter builds it in `claude::user_content` (unit-tested; not yet verified against a live claude). Supported types: png, jpeg, gif, webp. Any other attached file (PDF, text, ...) is not sent as a block: an `[attached file: /abs/path (media/type)]` line is appended to the text and the agent reads it (the attachment dir is an `--add-dir`).
- Messages written while a turn runs are queued inside claude. They are consumed **mid-turn, at the next tool boundary** (see "Queued messages" below), not as a separate turn. orochi does **not** write messages to stdin while a turn is running; it holds them itself so they can be taken back.
- Interrupt: `{"type":"control_request","request_id":"<id>","request":{"subtype":"interrupt"}}`. Works: CLI replies `{"type":"control_response","response":{"subtype":"success","request_id":"<id>","response":{"still_queued":[]}}}`, writes a synthetic user message `[Request interrupted by user]`, and ends the turn with `result` `subtype:"error_during_execution"`, `is_error:true`, `terminal_reason:"aborted_streaming"`, `stop_reason:null`. The **process survives** and accepts the next user message. Fallback if stdin write fails: SIGINT to the process group (kills the whole group incl. MCP server, so last resort).

### Queued messages (verified with claude 2.1.312, haiku; fixtures `queued_midturn_replay.jsonl`, `queued_interrupt_replay.jsonl`)

Setup: turn 1 = "run `sleep 8`, run `sleep 8` again, say DONE-ONE"; a second user message ("also say BANANA") is written to stdin 5s in, while the first `sleep` runs. `--replay-user-messages` on.

- **Consumption is mid-turn.** claude drains its stdin queue when a tool call finishes: right after the first `tool_result` it emitted a replay of the second message (`user` line, string content, `isReplay:true`, own `uuid`) and the same turn went on to answer both; there is exactly **one** `result` (`DONE-ONE\n\nBANANA`). So a message written during a turn steers the running turn, it is not a next turn. Without `--replay-user-messages` the behaviour is the same but **silent**: no event says the message was consumed.
- **The replay line is the only consumption signal**, and it also appears for the first prompt (right after `init`). It carries no correlation id (our message has none either), only the text, so a client matches by order and text. It is emitted when the message is taken off the queue, not when it was written.
- **Writing right after a `tool_result` is too late for that boundary.** A message written the instant the first `tool_result` was seen was consumed at the *next* tool boundary (8s later), because claude had already drained its queue for the next request. So "deliver at the next boundary" cannot be done from outside; steering latency is up to one tool call.
- **Interrupt does not drop the queue.** Second message written at 5s, `control_request` interrupt at 7s: claude answers `control_response` success with `still_queued: []` (empty although a message was queued, so it is not a usable list), writes the synthetic `[Request interrupted by user for tool use]`, ends the turn (`result` `error_during_execution`, `terminal_reason:"aborted_tools"`), then **immediately runs the queued message as a new turn** (replay at 8.8s, a fresh `init`, a full answer, `result` success). Nothing in the protocol takes a written message back (no cancel/dequeue control request was found; `still_queued` is output only).
- **`aborted_tools`**: an interrupt while a tool runs ends the turn with `terminal_reason:"aborted_tools"` (and a stale `stop_reason:"tool_use"`), `is_error:true`; while the model streams it is `aborted_streaming`. The parser treats any `aborted*` terminal reason as an interrupt (no `Error`, `TurnEnd.stop_reason = "aborted_streaming"`); before this it reported an error for the tool case.
- Consequence for orochi: once a message is on claude's stdin it cannot be withdrawn, and an interrupt will still run it. To give the user "interrupt and get my unsent text back", orochi holds messages sent during a turn in memory (transcript entry `queued:true`) and writes them (joined by a blank line) when the turn ends, i.e. as the next turn. The price is that a message no longer steers mid-turn. Interrupt and an explicit withdraw drop held messages (`withdrawn:true`), and they are never written. Tests: `crates/orochi-daemon/tests/api.rs` (`interrupt_restores_queued_messages_and_never_delivers_them`, `withdraw_one_queued_message_then_rest_is_delivered_at_turn_end`) with `FakeHarness::end_turns`.
- Alternatives that were considered and rejected: write immediately and track consumption via `--replay-user-messages` (detects consumption but cannot undo an unconsumed write, so interrupt still delivers it); write at the next observed `tool_result` (too late for that boundary, see above, and still not withdrawable once written).

## Output (stdout, one JSON object per line)

| `type` | notes |
|---|---|
| `system`/`init` | `session_id` (the id for `--resume`), `model`, `tools[]`, `permissionMode`, `cwd`, `capabilities[]`. **Re-emitted at the start of every turn** (and only after the first user message arrives, not at spawn). Adapter emits `Init` once. |
| `system`/other | `status`, `thinking_tokens`, `task_summary`, `post_turn_summary`, `background_tasks_changed`, `task_updated`: ignored. `task_started`/`task_progress`/`task_notification`: sub-work (see "Subagents and background tasks"). |
| `stream_event` | only with `--include-partial-messages`: raw API events under `.event` (`message_start`, `content_block_start/delta/stop`, `message_delta`, `message_stop`). Text is `delta.type == "text_delta"` -> `.delta.text`; tool input streams as `input_json_delta`; thinking: `content_block_start` with `content_block.type` `thinking` (or `redacted_thinking`) -> `Thinking{""}` marker, `delta.type == "thinking_delta"` -> `.delta.thinking` -> `Thinking{delta}` (empty deltas dropped); `signature_delta` and redacted `data` are never surfaced. `content_block_stop` -> `BlockEnd` (the text is complete, though the next event may be a while off: a `tool_use` only arrives with its whole input). Recent CLIs often send `thinking: ""` (text withheld), so the marker alone must be useful. |
| `assistant` | one line per completed content block group (`message.content[]`: `thinking`, `redacted_thinking`, `text`, `tool_use{id,name,input}`); `parent_tool_use_id` null for top level, else the subagent's `Agent` tool_use id (only its `tool_use` blocks are kept, as nested calls). With partials on, text and thinking already arrived as deltas, so the adapter takes `tool_use` from these, plus any text a block has beyond what streamed for that message id (claude 2.1.322 sends some text with no deltas at all, e.g. a `model: "<synthetic>"` usage-limit notice; fixture `synthetic_unstreamed.jsonl`); without partials it takes whole `thinking` blocks (non-empty only) and `redacted_thinking` (empty marker). |
| `user` | tool results: `message.content[] = {type:"tool_result", tool_use_id, content (string or [{type:text}]), is_error}` plus `tool_use_result` (structured, e.g. stdout/stderr). With `--replay-user-messages`, our own messages (string content, `isReplay:true`) too. |
| `rate_limit_event` | `rate_limit_info.unifiedWindows.{five_hour,seven_day}` become `RateLimits`. |
| API-error `assistant` | `is_api_error_message: true`, `error` (`rate_limit`, ...), `api_error_status` (429), `api_error` (`usage_limit_reached` for a Pro/Max limit, whatever the text says), `api_error_params.rate_limit_info{status, resetsAt (unix secs), rateLimitType}`. A `usage_limit_reached` one becomes `UsageLimit { resets_at }` before the turn's `Error`; the `result` repeats `api_error` (used if the assistant line did not). The on-disk transcript spells these `isApiErrorMessage`, `apiError`, `apiErrorParams` (plus `quotaLimits`). |
| `control_response` | reply to a control_request. |
| `result` | one per turn: `subtype` (`success`/`error_during_execution`), `is_error`, `stop_reason` (`end_turn`), `terminal_reason` (`completed`/`aborted_streaming`), `session_id`, `result` (final text), `num_turns`, `duration_ms`, `total_cost_usd`, `usage{input_tokens, output_tokens, cache_read_input_tokens, cache_creation_input_tokens}`. |

**Usage**: token counts in `result.usage` are per turn; `total_cost_usd` is cumulative (adapter reports the delta in `TurnEnd.usage.cost_usd`). An aborted turn reports zeros. `assistant.message.usage` is per API call.

**Cost across `--resume`** (observed with claude 2.1.3xx, headless `sdk-cli` transcripts): the cumulative cost is per *claude session*, not per process. A resumed process restores it: its `cost-state` transcript line keeps the first process's `startTime`, its `totalDuration` continues from the earlier one, and `totalCostUSD` = the earlier total + the new spending (e.g. 0.00299 haiku before the restart, then 0.06288 = 0.00299 haiku + 0.05989 sonnet after a model-change restart). So the first `result.total_cost_usd` of a resumed process includes all earlier processes. The adapter seeds the delta baseline with the last `cost-state.totalCostUSD` of the session transcript when it spawns with `--resume` (the tmux adapter already did); before this fix every resume (idle reap, daemon restart, settings change) re-counted the whole session history. A result without `total_cost_usd` adds 0 and keeps the baseline; a total below the baseline (nothing restored) counts in full. Several results in one process (turns started by finished background work) share the cumulative total, so they are not summed twice; in `background_agent_failed_bash.jsonl` the two follow-up results repeat the first total unchanged although they report new tokens (claude seems not to add those turns to the total; nothing to correct without a price table).

### Context size and cost (verified with claude 2.1.312, haiku; fixtures `usage_tool_turn.jsonl`, `usage_compact.jsonl`)

- `assistant.message.usage` (per API call; one `assistant` line per content block, all repeating the same `message.id` and usage): `input_tokens`, `cache_creation_input_tokens`, `cache_read_input_tokens`, `output_tokens`, plus `cache_creation{ephemeral_5m/1h_input_tokens}`, `service_tier`, `speed`. **Context in use = the latest top-level assistant message's `input_tokens + cache_creation_input_tokens + cache_read_input_tokens`** (the prompt the model last saw: 25481 in the fixture). `result.usage` is the **sum over the turn's API calls** (cache reads 32126 = 9013 + 23113), so it must not be used as context. Messages with `parent_tool_use_id` (subagents) are separate contexts and ignored.
- `result` also carries `total_cost_usd` (cumulative per process) and `modelUsage.<model>{inputTokens, outputTokens, cacheReadInputTokens, cacheCreationInputTokens, costUSD, contextWindow, maxOutputTokens, ...}`. **`contextWindow` is reported** (1000000 for the haiku used here), so nothing is hardcoded; it only arrives at the end of a turn (also for `/compact`). An interrupted turn's `modelUsage` can be empty. The adapter picks the entry of the `system/init` model, else the largest window.
- **Compaction**: `system{subtype:"status", status:"compacting"}` -> `system{subtype:"status", status:null, compact_result:"success"}` -> `system{subtype:"compact_boundary", compact_metadata:{trigger:"manual"|"auto", pre_tokens, post_tokens, cumulative_dropped_tokens, duration_ms, ...}}` (verified for a manual `/compact` via `-p --resume`; automatic compaction uses the same event with `trigger:"auto"`). `post_tokens` (8207 vs `pre_tokens` 25546) is the new context size; the adapter reports it immediately so the percentage drops, and the next assistant message corrects it.
- Adapter: `HarnessEvent::Context{tokens, window}` is emitted per new top-level message id (and for `compact_boundary` / the result window). `TurnEnd.usage` is unchanged (per-turn sums, cost delta).
- **tmux transcript**: each assistant line has the same `message.usage`, so context is derived identically (once per message id, sidechain lines skipped). There is no window anywhere in the transcript (`cost-state.modelUsage` has no `contextWindow`), so the daemon assumes 200000 (1000000 once the context exceeds it) and marks it `context_window_assumed`; a compaction in tmux shows up only through the next assistant message's smaller prompt. Cost is real, not zero: the `cost-state` line gives `totalCostUSD` (see below); only a turn ended without a `cost-state` (interrupt, idle flush) counts as 0 until the next turn's delta. No price table or estimate is used.

**Session id**: `system/init.session_id`, repeated in every event and in `result`.

**Bad resume**: `--resume <unknown>` prints a single `result` (`error_during_execution`, `errors:["No conversation found with session ID: .."]`, `is_error:true`) and exits 1. Resumed sessions keep the same session id.

Unknown `type`/`subtype` values must be tolerated (log + skip).

### Slash commands and skills in headless mode (claude 2.1.312, haiku)

- `system/init` has `slash_commands` (all runnable names: skills, custom `.claude/commands`, plugin commands, built-ins such as `compact`, `context`, `init`), `terminal_slash_commands` (`doctor`, `color`, `focus`, `reload-plugins`: interactive-terminal only), `skills` (the skill subset; **names only**, no descriptions), `agents` (subagent types), `plugins` (`name`, `path`, `source`, `version`) and `capabilities`. Plugin skills are named `plugin:skill`. Descriptions are not in init; orochi reads them from `SKILL.md` / command front matter.
- A user message whose text starts with `/<name>` **is executed** in `-p --input-format stream-json`: `/hello` (project skill) ran the skill, `/echo hi there` (project command with `$ARGUMENTS`) ran it with the arguments, `/context` and `/cost` ran their built-ins and answered. Only these were tried; other built-ins were not individually verified. orochi lists `slash_commands` minus `terminal_slash_commands` and `__*` names.
- `capabilities` in init also advertises `interrupt_cancel_queued_v1`, `interrupt_send_now_v1`, `interrupt_requeue_taken_v1`, `msg_lifecycle_v1`: newer claude may offer a native way to cancel queued stdin messages. Not investigated or used (orochi still holds messages itself).
- Steer now: orochi writes the message to stdin while a turn runs; claude consumes it at the next tool boundary within the same turn (one `result`), so orochi does not count it as an extra pending turn. If the turn ended just before the write, claude runs it as a new turn and orochi marks the session running again.

## Permission prompt tool (`--permission-prompt-tool mcp__orochi__approve`)

Claude connects to the MCP server (`initialize`, `tools/list`) at startup, and calls the tool for any tool use that the permission mode would otherwise prompt for (e.g. `Write` in `default` mode; read-only `Bash` like `echo` is auto-allowed and never reaches it). `tools/call` params:

```json
{"name":"approve","arguments":{
  "tool_name":"Write",
  "input":{"file_path":"/abs/hello.txt","content":"hi\n"},
  "tool_use_id":"toolu_01..."},
 "_meta":{"claudecode/toolUseId":"toolu_01..."}}
```

The tool must return a single text content block holding JSON:

- allow: `{"behavior":"allow","updatedInput":{...}}` (echo `input` back, or a modified one)
- deny: `{"behavior":"deny","message":"why"}`

e.g. `{"content":[{"type":"text","text":"{\"behavior\":\"allow\",\"updatedInput\":{...}}"}]}`. The call blocks the agent until the MCP response is sent (the daemon's long-poll). Verified with a stub stdio MCP server; the Write executed after allow. Because permissions arrive through this MCP path (daemon `POST /internal/permissions`), **`ClaudeAdapter` never emits `HarnessEvent::PermissionRequest`**; the variant exists for other harnesses and `FakeHarness`.

## Permission modes, model, effort, and `auto` (verified with claude 2.1.312, haiku)

- `--permission-mode` choices: `acceptEdits`, `auto`, `bypassPermissions`, `manual`, `dontAsk`, `plan`. `manual` and `default` are the same mode (init reports `permissionMode: "default"` for both), so orochi's canonical name is `manual`; `default` stays accepted in config/API and is normalised. `--effort <low|medium|high|xhigh|max>`, `--model <alias|full name>`. orochi passes all three on every (re)start of a session; `--resume` keeps the conversation but not the flags, so a settings change = restart with new flags.
- `auto` works headless (init reports `permissionMode: "auto"`). Experiment (throwaway repo, haiku, a stub stdio MCP server as `--permission-prompt-tool` that logs every call and denies): in `default` the stub was called for a Bash command, a force push and a Write outside the cwd (all denied by it). In `auto` the same Write outside the cwd, an `rm -rf` of a scratch dir, a force push, `curl ... | sh` (benign example.com URL) and a POST of dummy data to example.com all ran with zero calls to the stub. So in `auto` the classifier replaces the prompt path for whatever it allows. A classifier block could not be provoked headlessly without a genuinely dangerous action; in an interactive auto-mode session the same classifier reports blocks to the agent as a tool error ("denied by the Claude Code auto mode classifier"), not as a permission prompt. Conclusion used by orochi's UI: in `auto`, orochi's approval inbox is mostly not raised; blocked actions are denied by claude and the agent sees the denial. Use `manual` or `acceptEdits` when you want to approve each action yourself.

## Adapter behaviour summary

- Own process group (`process_group(0)`); `shutdown` = close stdin, wait `shutdown_timeout`, then `kill -TERM/-KILL -- -pgid`.
- stderr lines go to `tracing` (target `claude_stderr`); non-zero exit without a prior `Error` yields `Error` with the stderr tail, then `Exited`.
- `result.is_error` (other than an interrupt) yields `Error` before `TurnEnd`.

## Subagents and background tasks (observed with claude 2.1.312, haiku; fixtures `subagent_background.jsonl`, `background_agent_failed_bash.jsonl`, `tmux_subwork.jsonl`)

Tools: the subagent tool is called **`Agent`** in this CLI (`Task` in older ones; the adapters accept both). Input: `description`, `prompt`, `subagent_type`, `run_in_background`. Background work is `Bash` with `run_in_background: true` (also background subagents).

### Headless stream-json

- **Subagent** (foreground): `assistant` with a top-level `tool_use{name:"Agent"}` -> `system/task_started` (`task_id`, `tool_use_id` = the Agent call's id, `description`, `subagent_type`, `task_type:"local_agent"`, `is_backgrounded:false`, `prompt`) -> the subagent's own messages, **interleaved with the parent's** and tagged `parent_tool_use_id: <Agent tool_use id>` + `agent_id` on every `assistant`/`user` line (its prompt as a `user` text message, its tool calls as `assistant tool_use`, their results as `user tool_result`, its final prose as `assistant text`) -> periodic `system/task_progress` (`tool_use_id`, `description` (what it is doing), `last_tool_name`, `usage{total_tokens, tool_uses, duration_ms}`) -> `system/task_updated` (`patch.status`, `end_time`) -> `system/task_notification` (`tool_use_id`, `status: completed|failed|...`, `summary` = its report, `usage`) -> the parent's `user tool_result` for the Agent call (the report, wrapped in a "[Subagent hand-back]" frame). With `--include-partial-messages` nested `stream_event`s also carry `parent_tool_use_id` (already skipped by the adapter).
- **Leak (fixed)**: before this change the adapter ignored `parent_tool_use_id`, so a subagent's `tool_use`/`tool_result` (and its prose without partials) appeared as top-level transcript entries. Now `ToolUse`/`ToolResult` carry `parent` (tool_use id of the Agent call), and nested `text` / `thinking` blocks (non-blank) become `SubagentText{parent, text, thinking}`, whole blocks from the `assistant` lines (nested `stream_event`s are skipped even with partials), never `AssistantText`/`Thinking`, so they cannot mix into the main reply or its status line. Fixture `background_agent_failed_bash.jsonl`: the background subagent's report "ok".
- **Background Bash**: `assistant tool_use{Bash, run_in_background:true}` -> `system/background_tasks_changed{tasks:[{task_id, task_type:"local_bash", description}]}` + `system/task_started{task_type:"local_bash", is_backgrounded:true, tool_use_id, description}` -> an **immediate** `user tool_result` "Command running in background with ID: <task id>. Output is being written to: <file>. You will be notified when it completes." (`tool_use_result.backgroundTaskId`). The command itself is only in the tool_use input (the system lines carry the description), so the adapter remembers it by tool_use id. The ack's text names the output file; the adapter reports it as `SubWork::OutputFile{id, path}` (only an absolute path whose file name is `<tool_use_result.backgroundTaskId>.output`), and the daemon follows that file while the job runs (stream-json carries no output of its own for background jobs). Finish: `system/task_updated{patch:{status: completed|failed, end_time}}`, `system/task_notification{tool_use_id, status, summary:"Background command \"..\" completed (exit code N)"}`, `system/background_tasks_changed{tasks:[...remaining]}`. A non-zero exit gives `status:"failed"`.
- **Background subagent** (`run_in_background:true`): `background_tasks_changed` (`task_type:"local_agent"`, `subagent_type`) + `task_started{is_backgrounded:true}`; the Agent `tool_result` is an immediate "Async agent launched" ack; its nested messages (tagged with the Agent's `parent_tool_use_id`) keep streaming while the parent continues; end = `task_notification`. A foreground Bash made *by a subagent* also gets a `task_started` with `owned_by_subagent:true`, `parent_task_id`, `is_backgrounded:false`: ignored by the adapter.
- **Turn boundary**: `result` is emitted when the **parent** finishes its reply, *not* when background work finishes (in the fixture the `result` precedes both the background `task_notification` and the sleep's completion). When the background task/subagent later finishes, claude starts an **unprompted turn** by itself (`system/init`, thinking, `assistant text` reacting to the notification, a second `result` with no user message from us); a process whose stdin is still open stays alive for it. Interrupting a turn with a foreground subagent ends the subagent without a notification.
- **orochi's rule for unprompted output** (stream-json harness): `result` is the last event of a turn and the stream is ordered, so any main-stream `thinking` / `assistant text` / tool call arriving while orochi has no turn pending is new activity (a notification-driven turn, or claude running a message that was already on its stdin after an interrupt) and the task goes back to `running` until the next `result`. This does not depend on sub-work having been seen. The `claude-tmux` adapter keeps the stricter rule (only after sub-work was seen), see below.
- **Moving foreground work to the background** (Ctrl+B in the terminal UI; verified with claude 2.1.339, haiku; fixture `background_moved.jsonl`): a foreground Bash also gets `task_started{task_type:"local_bash", is_backgrounded:false, task_id, tool_use_id}` once it actually runs (after any permission prompt). Input `{"type":"control_request","request_id":"<id>","request":{"subtype":"background_tasks","tool_use_id":"<id>"}}` (without `tool_use_id`: every foreground task) answers `control_response{response:{backgrounded:true|false}}` (`false`: no such foreground task, e.g. a command claude refused to run). On success: `background_tasks_changed` + `task_updated{task_id, patch:{is_backgrounded:true}}`, then the call's `tool_result` comes at once: "Command was manually backgrounded by user with ID: <task id>. Output is being written to: <file>. ..." (claude's own Bash timeout gives the same lines with "did not complete within its ... timeout and was moved to the background"). The turn goes on; the end is the usual `task_updated{status}` + `task_notification` + a notification-driven turn. The adapter reports a top-level foreground task as `HarnessEvent::ForegroundTask{id}`, turns `task_updated{is_backgrounded:true}` into `SubWork::Started{backgrounded:true}` + `TaskRef` (a subagent's entry is only marked backgrounded) and takes the ack's output file like a launch ack's.
- Mapping: `task_started` (`local_agent`, or any `is_backgrounded` non-subagent-owned task) -> `SubWork::Started{id: tool_use_id, kind, label: description, detail: subagent_type | command, backgrounded}` (a non-subagent-owned foreground task also -> `ForegroundTask`); `task_progress` -> `Progress{tool_uses, current_tool: last_tool_name}`; `task_notification` -> `Ended{completed -> done, failed -> failed, else stopped}`; `task_updated` with `patch.is_backgrounded` -> see above. Other `task_updated`, `background_tasks_changed` and `thinking_tokens` are ignored.

### Interactive tmux transcript

- The **main** `<session>.jsonl` holds only the parent's lines (`isSidechain:false`): the `Agent` `tool_use`, its `tool_result`, and for background Bash `tool_use` + the ack `tool_result` (`toolUseResult.backgroundTaskId`). There is **no** `task_started`/`task_progress`/`task_notification` system line.
- A subagent's own messages are in **separate files** `<session>/subagents/agent-<agentId>.jsonl` (`isSidechain:true`, `agentId` on each line) with `agent-<id>.meta.json` (`agentType`, `description`, `toolUseId`, `finished`). The tmux adapter does not tail them, so nested tool activity and progress counts are not available in tmux mode (only start/end).
- Completion of background work is a `queue-operation enqueue` line plus a `user` line whose **string** content is `<task-notification><task-id>..</task-id><tool-use-id>..</tool-use-id><output-file>..</output-file><status>completed</status><summary>..</summary></task-notification>` (`origin.kind:"task-notification"`, `turnOrigin:"task_notification"`), followed by an unprompted assistant turn.
- Mapping: `tool_use` `Agent`/`Task` or `Bash` with `run_in_background` -> `Started` (label = `description`, detail = subagent type / command); a foreground Agent's `tool_result` -> `Ended` (a launch error ends any of them as `failed`); the `<task-notification>` -> `Ended` by `tool-use-id`/`status`.

# Interactive tmux adapter (`claude-tmux`, claude 2.1.312)

`TmuxClaudeAdapter` (`src/tmux/`) runs interactive `claude` (no `-p`) in `tmux new-session -d -s orochi-<orochi session id> -c <slot>`; the pane command is `exec claude ...` and `remain-on-exit failed` keeps the pane of a crashed claude so its last screen can be reported. A human attaches with `tmux attach -t orochi-<id>`.

## Launch

```
claude --session-id <uuid> | --resume <uuid>  --permission-mode <m> \
  --mcp-config <file> --allowedTools <pre-allowed tools> [--model ..] [--append-system-prompt ..] --settings '<json>'
```

- `--session-id <uuid>` (generated by the adapter) fixes the transcript file name up front; the adapter emits `Init{harness_id: <uuid>}` immediately. `--resume <uuid>` **keeps the same id and appends to the same file**.
- `--permission-prompt-tool` is **ignored in interactive mode** (verified: with a stub MCP `approve` tool configured, the tool was listed but never called, and claude showed its own permission dialog). So it is not passed. Instead `--settings` installs a `PermissionRequest` hook, `orochi hook-permission --session <orochi id> --daemon <url> --token-file <f>` (timeout 86400s), which long-polls `POST /internal/permissions` and prints `{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"allow"|"deny","message":".."}}}`. Verified: an `allow` from the hook made `Write` run with no dialog. The hook fails closed (daemon unreachable = deny). Hook stdin carries `session_id`, `transcript_path`, `cwd`, `tool_name`, `tool_input`, `permission_mode` (no `tool_use_id`). `Stop`/`PostToolUse` call `orochi snapshot` as in headless mode. The MCP `comment_reply` tool works in interactive mode via `--mcp-config` and are pre-allowed.
- A directory claude has not seen shows a **folder-trust dialog** ("Yes, I trust this folder"). The adapter detects it in `capture-pane`, moves to "Yes" and confirms (slots are orochi-managed worktrees), only pressing Enter once "Yes" is the selected row. `--mcp-config` and `--settings` hooks need no extra approval.

## Input

- Readiness: before the first send the adapter polls `capture-pane` for the `❯` prompt line (up to 30s, then sends anyway).
- Short single-line text: `send-keys -t <s> -l -- <text>`, 250ms, `send-keys Enter`.
- Anything multi-line, with control characters, over 400 chars, or ending in `;` (tmux reads a trailing `;` as a command separator): `load-buffer -b <s>-paste -` (stdin) + `paste-buffer -p -d` (bracketed paste) then Enter. Verified that a two-line message arrives as one prompt.
- Interrupt: `send-keys Escape` (claude: "Interrupted - What should Claude do instead?"; process stays alive). Background: `send-keys C-b` (straight to the pane, past tmux's prefix): every foreground task, since the terminal UI cannot pick one; a top-level Bash / Agent call counts as foreground from its `tool_use` (there are no task lines in the transcript). Shutdown: `/exit` + Enter, wait `shutdown_timeout`, then `kill-session`.

## Transcript (events)

`<config dir>/projects/<slug>/<session-id>.jsonl`, config dir = `$CLAUDE_CONFIG_DIR` or `~/.claude`. **Slug = the resolved cwd with every non-`[A-Za-z0-9]` char replaced by `-`** (`/private/tmp/x.y` -> `-private-tmp-x-y`; symlinks are resolved, so macOS `/tmp` is `/private/tmp`). If the file is not at the computed path (very long paths are truncated and hashed by claude) the adapter scans `projects/*/<id>.jsonl`. The file is written continuously (not only at exit). Lines are complete JSON objects; the tailer polls every 150ms and keeps a partial trailing line buffered. On resume the tailer starts at the current end of file.

Fixtures: `tests/fixtures/tmux_*.jsonl` (real captures, trimmed to the types below).

| `type` | mapping |
|---|---|
| `assistant` | `message.content[]`: `text` -> `AssistantText` (whole block, not a delta), `tool_use` -> `ToolUse`, `thinking` (non-empty) -> `Thinking` (whole block), `redacted_thinking` -> empty `Thinking` marker; signatures dropped. One line is written **per content block**, all sharing `message.id`; `message.usage` is repeated, so usage is kept per message id and summed per turn. `isApiErrorMessage` -> `Error`. `isSidechain` lines (subagents) are skipped. |
| `user` | `content` array with `tool_result` -> `ToolResult` (`is_error`, text truncated to 500). A text block `[Request interrupted by user...]` -> `TurnEnd{stop_reason:"aborted_streaming"}` (no `turn_duration` follows an interrupt). String content = a typed prompt; ignored (orochi already recorded what it sent). |
| `system`/`turn_duration` | **Turn end** (written after the final assistant message and the `Stop` hook summary). `stop_reason` = the last assistant `message.stop_reason` (`end_turn`). |
| `cost-state` | `totalCostUSD`, cumulative for the session, written just after `turn_duration` (bookkeeping lines like `mode`, `last-prompt` can sit between). The parser holds the `TurnEnd` until it arrives (or the next real message, or an idle read) and reports the delta as `usage.cost_usd`. On resume the baseline is the last `cost-state` already in the file. |
| `mode`, `permission-mode`, `attachment`, `api-request*`, `last-prompt`, `tools-used`, `file-history-*`, `system/stop_hook_summary` | ignored |

So no Stop-hook endpoint was needed for turn ends; the transcript alone marks them reliably.

## Limitations (honest list)

- No token streaming: text arrives as whole blocks when claude writes them.
- orochi only knows a turn is running for messages it sent. A turn you start by typing in the attached pane ends with a `TurnEnd` (so it is recorded, snapshotted and costed) but the task is not shown as "running" meanwhile, and your typed prompt is not in orochi's transcript. Interrupt/queue semantics are claude's own (`Escape`, type-ahead).
- Permission dialogs that bypass the hook (not exhaustively tested; e.g. plan-mode exit prompts or other non-tool dialogs) appear in the pane and wait for a human to attach; they are not visible to orochi.
- Thinking arrives as whole blocks (and only when the transcript has the text).
- `shutdown` (idle reap, task done, daemon stop) ends the interactive process; the next message resumes it with `--resume`. If the daemon restarts while the tmux session is still alive it reattaches to the live session instead of starting a new one.
- Start-up is slower than headless (claude's TUI boots; the first prompt is sent after the `❯` prompt shows, about 3-8s).
- `mcp__orochi__approve` is not used in this mode, so the permission id has no `tool_use_id`.
