# Claude Code stream-json protocol (observed, claude 2.1.312)

Fixtures in `tests/fixtures/*.jsonl` are real captures (init/tool lists trimmed, thinking signatures replaced).

## Launch

```
claude -p --verbose --input-format stream-json --output-format stream-json \
  [--include-partial-messages] --permission-mode <m> \
  --permission-prompt-tool mcp__orch__approve --mcp-config <file> \
  [--resume <id>] [--model ..] [--append-system-prompt ..] --settings '<json>'
```

- `--verbose` is required for stream-json output. `--permission-mode` accepts `default` (still works, init reports `default`), `acceptEdits`, `plan`, `bypassPermissions`, `dontAsk`, `auto`, `manual`.
- stdin stays open: the process is long-lived and handles many turns. Closing stdin ends the process cleanly after the current turn (exit 0).
- `--replay-user-messages` echoes our user messages back (`isReplay: true`); the adapter does not use it.
- Hooks via inline `--settings` JSON work (`{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"..."}]}]}}` fired the command).

## Input (stdin, one JSON object per line)

- User message / follow-up: `{"type":"user","message":{"role":"user","content":"text"}}`.
- Messages written while a turn runs are queued and run as the **next turn** (one `result` each); there is no mid-turn injection observed.
- Interrupt: `{"type":"control_request","request_id":"<id>","request":{"subtype":"interrupt"}}`. Works: CLI replies `{"type":"control_response","response":{"subtype":"success","request_id":"<id>","response":{"still_queued":[]}}}`, writes a synthetic user message `[Request interrupted by user]`, and ends the turn with `result` `subtype:"error_during_execution"`, `is_error:true`, `terminal_reason:"aborted_streaming"`, `stop_reason:null`. The **process survives** and accepts the next user message. Fallback if stdin write fails: SIGINT to the process group (kills the whole group incl. MCP server, so last resort).

## Output (stdout, one JSON object per line)

| `type` | notes |
|---|---|
| `system`/`init` | `session_id` (the id for `--resume`), `model`, `tools[]`, `permissionMode`, `cwd`, `capabilities[]`. **Re-emitted at the start of every turn** (and only after the first user message arrives, not at spawn). Adapter emits `Init` once. |
| `system`/other | `status`, `thinking_tokens`, `task_summary`, `post_turn_summary`, `task_started`, `background_tasks_changed`: ignored. |
| `stream_event` | only with `--include-partial-messages`: raw API events under `.event` (`message_start`, `content_block_start/delta/stop`, `message_delta`, `message_stop`). Text is `delta.type == "text_delta"` -> `.delta.text`; tool input streams as `input_json_delta`; also `thinking_delta`, `signature_delta`. |
| `assistant` | one line per completed content block group (`message.content[]`: `thinking`, `text`, `tool_use{id,name,input}`); `parent_tool_use_id` null for top level. With partials on, text already arrived as deltas, so the adapter only takes `tool_use` from these. |
| `user` | tool results: `message.content[] = {type:"tool_result", tool_use_id, content (string or [{type:text}]), is_error}` plus `tool_use_result` (structured, e.g. stdout/stderr). With `--replay-user-messages`, our own messages (string content, `isReplay:true`) too. |
| `rate_limit_event` | ignored. |
| `control_response` | reply to a control_request. |
| `result` | one per turn: `subtype` (`success`/`error_during_execution`), `is_error`, `stop_reason` (`end_turn`), `terminal_reason` (`completed`/`aborted_streaming`), `session_id`, `result` (final text), `num_turns`, `duration_ms`, `total_cost_usd`, `usage{input_tokens, output_tokens, cache_read_input_tokens, cache_creation_input_tokens}`. |

**Usage**: token counts in `result.usage` are per turn; `total_cost_usd` is cumulative for the process (adapter reports the delta in `TurnEnd.usage.cost_usd`). An aborted turn reports zeros. `assistant.message.usage` is per API call.

**Session id**: `system/init.session_id`, repeated in every event and in `result`.

**Bad resume**: `--resume <unknown>` prints a single `result` (`error_during_execution`, `errors:["No conversation found with session ID: .."]`, `is_error:true`) and exits 1. Resumed sessions keep the same session id.

Unknown `type`/`subtype` values must be tolerated (log + skip).

## Permission prompt tool (`--permission-prompt-tool mcp__orch__approve`)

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

## Adapter behaviour summary

- Own process group (`process_group(0)`); `shutdown` = close stdin, wait `shutdown_timeout`, then `kill -TERM/-KILL -- -pgid`.
- stderr lines go to `tracing` (target `claude_stderr`); non-zero exit without a prior `Error` yields `Error` with the stderr tail, then `Exited`.
- `result.is_error` (other than an interrupt) yields `Error` before `TurnEnd`.
