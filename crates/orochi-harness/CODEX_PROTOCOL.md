# Codex adapter protocol notes

Verified against `codex-cli 0.177.1` (ChatGPT desktop app bundle), `codex app-server` over stdio.
The app-server is marked experimental; the schema is regenerated with
`codex app-server generate-json-schema --out <dir>` (or `generate-ts`). Recorded transcripts
live in `tests/fixtures/codex/` (sanitized: paths, account/installation ids removed).

## Finding the binary

The installer of the ChatGPT desktop app does **not** put `codex` on `PATH`; the normal macOS
location is `/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex` (or the same
under `~/Applications` for a per-user install). `discover_codex_bin()` checks `PATH`, then
`/Applications/...`, then `~/Applications/...` (first executable wins; unit-tested).

## Transport

Newline-delimited JSON, JSON-RPC 2.0 **without** the `"jsonrpc"` member. Client requests carry
integer ids; server requests have their own id space (integers starting at 0) and are
answered with `{"id": <same>, "result": ...}`. Handshake:

1. `initialize {clientInfo:{name,title,version}, capabilities:{experimentalApi:true, requestAttestation:false}}`
2. notification `initialized`
3. `thread/start | thread/resume | thread/fork` -> `result.thread.id` (= `harness_id`), `result.model`
4. `skills/list {cwds:[cwd]}` (best effort, feeds `Init.skills` and `/skill` shortcuts)

The process exits on stdin EOF (shutdown closes stdin, waits `shutdown_timeout`, then
TERM/KILL on the process group).

## Requests the adapter sends

| Method | When |
|---|---|
| `thread/start {cwd, model, approvalPolicy, sandbox, approvalsReviewer, developerInstructions, config}` | `start` |
| `thread/resume {threadId, ...same, excludeTurns:true}` | `resume` |
| `thread/fork {threadId, lastTurnId, ...same, excludeTurns:true}` | `resume` with `fork_session` (`resume_at` -> `lastTurnId`) |
| `turn/start {threadId, input, model, effort}` | `send` with no turn running |
| `turn/steer {threadId, expectedTurnId, input}` | `send` while a turn runs (falls back to `turn/start` if the steer is refused) |
| `turn/interrupt {threadId, turnId}` | `interrupt` (the turn then completes with `status: "interrupted"`) |

`input` items: `{type:"text",text,text_elements:[]}`, `{type:"localImage",path}` for image
attachments (other files are appended to the text as path lines), and `{type:"skill",name,path}`
when the text starts with `/<skill name>`.

`stop_task` and `background` stay `Unsupported`.

## Permission modes

`SessionSpec::permission_mode` -> thread settings (`perm.rs`, unit-tested):

| mode | approvalPolicy | sandbox | approvalsReviewer | notes |
|---|---|---|---|---|
| `manual` (`default`) | `untrusted` | workspace-write | user | asks before anything but known-safe reads |
| `acceptEdits` | `on-request` | workspace-write | user | in-cwd `fileChange` approvals answered `accept` by the adapter |
| `auto` | `on-request` | workspace-write | `auto_review` | Codex's risk-reviewing subagent decides escalations |
| `dontAsk` | `never` | workspace-write | user | never asks; sandbox failures just fail |
| `bypassPermissions` | `never` | danger-full-access | user | |
| `plan` / unknown | | | | `HarnessError::Unsupported` (Codex has no plan mode orochi uses) |

**Does not map cleanly**

- `manual` uses `untrusted`, not `on-request`: with `on-request` + `workspace-write` Codex runs
  and writes inside the workspace without asking, so `manual` and `acceptEdits` would be the same.
  Recorded: `untrusted` asked even for `printf 'hello' > hello.txt` (`approval_command.jsonl`).
- Under `on-request`/`workspace-write`, `fileChange` approvals only arise for writes outside the
  writable roots, so `acceptEdits`'s auto-accept (cwd only, `grantRoot` null) rarely fires.
- Allow/Deny only: `Decision` has no allow-for-session. Allow = `accept`, Deny = `decline`
  (never `cancel`, which would end the turn).
- `add_dirs`, `edit_protected_paths`, `untrusted_workspace` and `token_file` have no effect
  (the workspace-write sandbox already reads everywhere; per-session MCP wiring is the daemon's
  job via `CodexConfig::thread_config` / `thread_config_fn`, which feed the thread `config`).

## Server requests

| Request | Handling |
|---|---|
| `item/commandExecution/requestApproval` | `PermissionRequest{tool:"Bash", input:{command,cwd,reason}}`; reply -> `{decision}` |
| `item/fileChange/requestApproval` | `PermissionRequest{tool:"Edit", input:{file_path,paths,reason,grant_root}}` (paths come from the preceding `item/started`) |
| `item/permissions/requestApproval` | `PermissionRequest{tool:"Permissions"}`; allow grants the requested profile for the turn, deny `{permissions:{}}` |
| `item/tool/requestUserInput` | answered `{answers:{}}`, logged |
| `mcpServer/elicitation/request` | answered `decline`, logged |
| anything else (`item/tool/call`, token refresh, legacy `applyPatchApproval`...) | JSON-RPC error -32601 |

## Notifications -> `HarnessEvent`

| Notification | Event |
|---|---|
| `item/agentMessage/delta` | `AssistantText` (a completed message with no deltas is emitted whole) |
| `item/reasoning/textDelta`, `.../summaryTextDelta` | `Thinking` |
| `item/started` commandExecution / fileChange / mcpToolCall / dynamicToolCall / webSearch / imageView / collabAgentToolCall | `ToolUse` named `Bash` / `Edit` / `mcp__<server>__<tool>` / `<tool>` / `WebSearch` / `ImageView` / `collab__<tool>` |
| `item/completed` of those | `ToolResult` (`ok` from status/exit code; summary = output, 500 chars) |
| `thread/tokenUsage/updated` | `Context{tokens: last.inputTokens, window}`; `last` is summed per turn for `Usage` (`input` excludes cached; `cost_usd` is 0) |
| `account/rateLimits/updated` | `RateLimits`: a window of <= 24 h -> `five_hour`, longer -> `seven_day` (the recorded free plan has one 30-day window) |
| `turn/completed` completed | `Checkpoint{uuid: turn id}`, `TurnEnd{end_turn}` |
| `turn/completed` interrupted | `TurnEnd{aborted_streaming}` (what the daemon treats as an interrupt) |
| `turn/completed` failed / `error` (`willRetry:false`) | `Error` (once per turn), `TurnEnd{error}` |
| process exit | `Exited` last (preceded by `Error` if unexpected) |

Ignored: `turn/plan/updated`, `turn/diff/updated`, `item/autoApprovalReview/*` (auto-review
progress; its outcome is just the approval being resolved), `thread/*` status, MCP startup status,
`turn/moderationMetadata`, output deltas. Not mapped: collab/subagent items become plain tool
calls (`SubWork` needs a recorded multi-agent transcript), `contextCompaction`.
