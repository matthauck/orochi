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
| `turn/start {threadId, input, model, effort, cwd?, permissions?}` | `send` with no turn running; `cwd` once orochi's `enter_worktree` / `exit_worktree` result named one (overrides the cwd for that and later turns), with the profile named again. When the new cwd is a worktree whose git dir the profile does not list as writable (a slot made after launch), the adapter first restarts the app-server and `thread/resume`s the thread in the new cwd with a profile built for it: `turn/start` and `thread/settings/update` take only a profile *name*, so a running thread's profile paths cannot change. The relaunch sends no second `Init`, and the old process's exit is not reported |
| `turn/steer {threadId, expectedTurnId, input}` | `send` while a turn runs (falls back to `turn/start` if the steer is refused) |
| `turn/interrupt {threadId, turnId}` | `interrupt` (the turn then completes with `status: "interrupted"`) |

`input` items: `{type:"text",text,text_elements:[]}`, `{type:"localImage",path}` for image
attachments (other files are appended to the text as path lines), and `{type:"skill",name,path}`
when the text starts with `/<skill name>`.

`stop_task {task_id}` -> `turn/interrupt {threadId: task_id, turnId}` on a subagent's thread (see "Subagents"). `background` stays `Unsupported`.

## Permission modes

`SessionSpec::permission_mode` -> thread settings (`perm.rs`, unit-tested):

| mode | approvalPolicy | sandbox | approvalsReviewer | notes |
|---|---|---|---|---|
| `manual` (`default`) | `untrusted` | workspace-write | user | asks before anything but known-safe reads |
| `acceptEdits` | `on-request` | workspace-write | user | in-cwd `fileChange` approvals answered `accept` by the adapter (every path, a move's destination included, must lie in the cwd both as written and after following symlinks) |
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
- `add_dirs` become `read` entries of the permission profile (the workspace sandbox reads everywhere anyway); `token_file` selects the token the orochi MCP server reads. `edit_protected_paths`, `untrusted_workspace` and the config's `protected_paths` are described under "Security" below.

## Command auto-approval (`manual`, `acceptEdits`)

To prompt about as often as claude's default mode, the adapter answers `item/commandExecution/requestApproval` itself (`accept`, or `decline` for a deny rule; no `PermissionRequest`, the `item/started` tool call still shows) when it carries no escalation (`additionalPermissions`, `networkApprovalContext`, `sandbox_permissions`, any `reason`) and either every `;` `&&` `||` `|` newline segment of the unwrapped `bash -lc` script is a read-only allowlist command (`codex/readonly.rs`; unparseable or unknown means ask, and so does an argument that could expand into more or other arguments of a command with vetoed flags) that reads only inside the session's places (`codex/readpaths.rs`: checkout, clone, attachments, dependency sources, Codex skills; `cd` included; see `docs/configuration.md`, "Codex: what runs without asking") or it matches an `allow` `Bash(...)` rule of the user's claude settings (project settings only in a trusted checkout) with no `deny`/`ask` match (`codex/cmdpolicy.rs`). The built-in allowance does not cover `git` when the command runs in a repository that is not orochi's kind of checkout (the first one going up is a `.git` directory, or a directory that is itself a git dir): such a repository brings its own config. Policy and rationale: `docs/decisions.md`. Fixtures: `approval_readonly.jsonl` (derived from `approval_command.jsonl`).

## Security

Verified against 0.177.1 with throwaway `CODEX_HOME`s (the app-server writes to the user's config, see below).

- **Permission profiles** (`default_permissions` + `[permissions.<name>]` in the thread `config`) only apply when `thread/start` has no `sandbox` field (`activePermissionProfile` is then set; with `sandbox` it is null). The adapter defines profile `orochi` whenever a session has protected paths: `extends = ":workspace"`, `filesystem."<abs path>" = "read" | "deny"`. Absolute paths, paths that do not exist yet and `deny` globs (`/data/orochi.db*`) work; a glob with `read` is rejected, so `read` globs are expanded against the disk at launch. Checked with `codex sandbox`: writes to a `read` path, even creating a missing one, fail with "Operation not permitted"; a `deny` path cannot be read. `bypassPermissions` uses `":root" = "write"` plus `network.enabled = true` (a profile cannot extend `:danger-full-access`), except in an untrusted checkout, which gets no network in any mode. The profile always states `network.enabled`, `false` included, rather than leaving it to Codex's default.
- **Linux (bubblewrap)**: missing `write` paths are skipped, but for a missing `read` / `deny` path Codex mounts an empty file over its first missing component (`--ro-bind-data`, `codex-rs/linux-sandbox/src/bwrap.rs`). For slots that do not exist yet (`.bare/worktrees/41/gitdir`) that mount fails (`bwrap: Can't bind mount /bindfileXXXX on /newroot/…/.bare/worktrees/41`), and every command fails with it, loading `AGENTS.md` at `thread/start` included. `CodexConfig::existing_paths_only` (on by default on Linux) therefore lists only paths that exist and no future slots. A protected path that is missing is not protected, so the daemon creates the ones that run code or decide trust, empty, before a launch (`.orochi/`, `.bare/hooks/`, `.bare/info/attributes`, `.bare/orochi-untrusted/`, each existing slot's `config.worktree`); a `config.worktree` of a slot added after a launch is covered from the next one. Deny globs are kept, because Codex expands them itself. On macOS (Seatbelt) missing paths work and stay listed. A failed bwrap run leaves its mount targets behind on the host: an empty read-only file at the path it could not mount (`.bare/worktrees/41`), and empty `.git`, `.codex`, `.agents` and `.aws` dirs in each writable root. So a slot pattern (`wt/*`, `worktrees/*`) only matches directories, and only directories are listed as writable; listing that leftover file as a slot fails the next start too (`Can't mkdir parents for …/worktrees/41/.git: Not a directory`). Verified in a Linux container (`codex-aarch64-unknown-linux-musl` 0.177.1 with its bwrap): `thread/start` succeeds, `git commit` works from `wt/main` and from a slot, and writes to `.bare/config`, `.bare/hooks/`, `wt/*/.git`, `.orochi/`, the slots' `gitdir` and other slots are refused.
- **Project trust**: `projects.<cwd>.trust_level` in the thread `config` (a session override; `config/read` does not show it, only a real thread does). `untrusted` stops the checkout's `.codex/config.toml` (model, `mcp_servers`, hooks) from loading even when `~/.codex/config.toml` trusts the repo; trust is keyed by the git repository, worktrees included. With no entry at all, `thread/start` with a writable sandbox or profile **writes `[projects."<repo>"] trust_level = "trusted"` into the user's `~/.codex/config.toml`**. The adapter therefore always sets the entry for the cwd, `untrusted` for an untrusted workspace and `trusted` otherwise; `trusted` loads the project layer as usual and writes nothing (verified on a temp `CODEX_HOME`, also with a real turn).
- **MCP tool approval**: `mcp_servers.<id>.default_tools_approval_mode` and `tools.<tool>.approval_mode` (`auto | prompt | writes | approve`). `approve` runs without asking; `prompt` sends `mcpServer/elicitation/request` with `_meta: {codex_approval_kind: "mcp_tool_call", tool_name, tool_description, tool_params}` and `serverName`; `{action: "accept"|"decline", content: null, _meta: null}` answers it (decline fails the call with "user rejected MCP tool call").
- The daemon's protected paths include `.bare/orochi-untrusted/` (which slots hold untrusted code): see `docs/decisions.md`, "Where the untrusted-checkout mark lives".
- A `fileChange` approval that touches a protected path is declined by the adapter without asking (an `acceptEdits` session too). Shell commands rely on the sandbox; a command Codex asks to run outside it is the user's call, as with claude's Bash.
- `serverRequest/resolved` and `turn/completed` cancel open approvals (`PermissionReply::cancel`).

## Server requests

| Request | Handling |
|---|---|
| `item/commandExecution/requestApproval` | `PermissionRequest{tool:"Bash", input:{command,cwd,reason}}`; reply -> `{decision}` |
| `item/fileChange/requestApproval` | `PermissionRequest{tool:"Edit", input:{file_path,paths,reason,grant_root}}` (paths come from the preceding `item/started`) |
| `item/permissions/requestApproval` | `PermissionRequest{tool:"Permissions"}`; allow grants the requested profile for the turn, deny `{permissions:{}}` |
| `item/tool/requestUserInput` | answered `{answers:{}}`, logged |
| `mcpServer/elicitation/request` | an MCP tool approval (`codex_approval_kind: mcp_tool_call`): `PermissionRequest{tool:"mcp__<server>__<tool>", input: tool_params}`; any other elicitation is answered `decline`, logged |
| anything else (`item/tool/call`, token refresh, legacy `applyPatchApproval`...) | JSON-RPC error -32601 |

## Notifications -> `HarnessEvent`

| Notification | Event |
|---|---|
| `item/agentMessage/delta` | `AssistantText` (a completed message with no deltas is emitted whole); its `item/completed` -> `BlockEnd` |
| `item/reasoning/textDelta`, `.../summaryTextDelta` | `Thinking` |
| `item/started` commandExecution / fileChange / mcpToolCall / dynamicToolCall / webSearch / imageView / collabAgentToolCall | `ToolUse` named `Bash` / `Edit` / `mcp__<server>__<tool>` / `<tool>` / `WebSearch` / `ImageView` / `collab__<tool>` |
| `item/completed` of those | `ToolResult` (`ok` from status/exit code; summary = output, 500 chars) |
| `thread/tokenUsage/updated` | `Context{tokens: last.inputTokens, window}`; `last` is summed per turn for `Usage` (`input` excludes cached; `cost_usd` is each request's tokens at API list prices for the thread's model, `result.model` of `thread/start`, from `codex/pricing.rs`, or 0 for a model it does not list) |
| `account/rateLimits/updated` (and `account/rateLimits/read`, asked once after `Init`) | `RateLimits`: every `primary`/`secondary` window as `PlanLimits.windows[]` with its `windowDurationMins` (`duration_mins`), `resetsAt`, `usedPercent` (shortest first; `rejected` when `rateLimitReachedType` is set or 100% used). Codex mixes 5-hour, weekly and 30-day (the recorded free plan has one 30-day window) windows, so nothing is squeezed into claude's two slots |
| `turn/completed` completed | `Checkpoint{uuid: turn id}`, `TurnEnd{end_turn}` |
| `turn/completed` interrupted | `TurnEnd{aborted_streaming}` (what the daemon treats as an interrupt) |
| `turn/completed` failed / `error` (`willRetry:false`) | `Error` (once per turn), `TurnEnd{error}` |
| process exit | `Exited` last (preceded by `Error` if unexpected) |

| `turn/plan/updated` | a synthetic `ToolUse mcp__orochi__todo_write {todos}` plus its `ToolResult`, so the task's todo list (derived from those calls by the clients) follows Codex's plan; `inProgress` -> `in_progress` |
| `fileChange` approval | `PermissionRequest{tool:"Edit", input:{file_path, paths, changes, reason, grant_root}}`; `changes` is the item's `[{path, kind:{type:add\|delete\|update, move_path?}, diff}]` (add/delete carry the whole content, update a unified diff) |
| user message `/compact` | `thread/compact/start` instead of a turn; `compact` is in `Init.slash_commands` |

| `item/started` `subAgentActivity` `kind: started` | `ToolUse Agent` + `SubWork::Started` + `TaskRef` (see "Subagents") |
| child thread's notifications | nested `ToolUse`/`ToolResult`, `SubagentText`, `SubWork::Progress` / `Ended` |

Ignored: `turn/diff/updated`, `item/autoApprovalReview/*` (auto-review
progress; its outcome is just the approval being resolved), `thread/*` status, MCP startup status,
`turn/moderationMetadata`, output deltas. Not mapped: `contextCompaction`. The other collab calls (`wait`, ...) stay plain `collab__<tool>` tool calls.

## Subagents

Recorded with 0.177.1 (`subagent_run`, `subagent_interrupted`, `subagent_closed`; the model spawned them on its own, no flag needed: `multi_agent` is on by default, `multi_agent_v2` off yet the agents are named by path, `/root/<name>`).

- **Spawning is not a `collabAgentToolCall`.** The spawn shows up as `item/started` + `item/completed` of a `subAgentActivity` item on the parent thread: `{id: <spawn call id>, kind: "started", agentThreadId, agentPath: "/root/<name>", model, reasoningEffort}`. The task text the model gave the agent is **not** in the stream (nor in `thread/read` of the child); only its name (`agentPath` leaf), model and thread id are. `thread/read {threadId: child}` has `parentThreadId`, `agentNickname`, `source.subAgent.thread_spawn`.
- **One connection, several threads.** The child's `thread/status/changed`, `turn/started`, `item/*`, deltas and `turn/completed` arrive on the same connection, tagged with the child's `threadId` (no `thread/started` for it, no subscribe/resume needed). The child's turn has `rootTurnId` = the parent's turn id. The child's items also carry its `turnId`. `thread/tokenUsage/updated` / `error` are per thread too, so the translator drops the child's.
- **Other collab items** (`wait`, close_agent ...) are `collabAgentToolCall` on the parent with `receiverThreadIds: []` and `agentsStates: {}` in these runs: only a card. A close (or an interrupt) shows up as a `subAgentActivity` `kind: "interrupted"` item, a finished child as `kind: "completed"` (`id: subagent-completed-<child turn id>`): both are ignored, because everything ends with the child's `turn/completed`.
- **End**: `turn/completed` of the child thread, `status` `completed` (its `turn.items` hold the final `agentMessage`: the report), `interrupted` (closed or interrupted; `items` empty) or `failed`.
- **Stopping**: `turn/interrupt {threadId: <child>, turnId: <child's turn>}` works (`{}` result, then the child's `turn/completed interrupted`; the parent's `wait` returns and its turn goes on).

Mapping (as claude's, PROTOCOL.md "Subagents"): spawn -> `ToolUse{id: spawn id, name: "Agent", input: {description: <name>, subagent_type: <model>, agent_path, agent_id}}` + `SubWork::Started{id: spawn id, kind: Subagent, label: <name>, detail: <model>, backgrounded: true}` + `TaskRef{id, task_ref: child thread id}`. `backgrounded` is true because the agent keeps running when the parent's turn ends (the daemon's `end_foreground` would otherwise mark it stopped), and so the daemon stops it on an interrupt. Child `item/started` of a tool call -> `ToolUse{parent: spawn id}` + `Progress{tool_uses, current_tool}`; `item/completed` -> `ToolResult{parent}`; a finished `agentMessage` / `reasoning` -> `SubagentText{parent, thinking}` (whole items; the child's deltas are dropped). Child `turn/completed` -> `SubWork::Ended{done|stopped|failed}` + the spawn call's `ToolResult` (summary = the report, or `interrupted`). `TurnState.child_turns` (thread -> running turn) feeds `stop_task`; a thread's later turns (follow-up messages) are not tracked after its first ends. Not recorded: the older `spawnAgent` / `receiverThreadIds` form (still plain `collab__` cards).

## Usage limits

`codexErrorInfo` of an `error` notification (and of `turn/completed.turn.error` for a failed turn) is mostly a string enum (`CodexErrorInfo`; some variants are objects like `httpConnectionFailed`): `usageLimitExceeded` is the plan's usage limit stopping the turn, the others (`rateLimitExceeded`, `serverOverloaded`, `contextWindowExceeded`, spend limits of an API key / project / organization, ...) are not. The adapter emits `UsageLimit { resets_at: None }` before the `Error`, once per turn. The reset time is only in the message prose, so the daemon takes it from the stored codex windows (`PlanLimits::blocked_until`), else re-checks every 30 minutes like claude. Not verified against a real limit (we do not trigger one): the fixture test (`a_usage_limit_error_is_tagged_once_per_turn`) is built from the schema (`codex app-server generate-json-schema`).

## Rewind and fork

`Checkpoint.uuid` is a completed turn's id and `thread/fork`'s `lastTurnId` is inclusive, so "rewind to before message X" = fork at the checkpoint that ended just before X (the previous completed turn), and the first message (no checkpoint) starts a fresh thread. No `thread/revert` is needed. The new thread's later turns get new ids and its own checkpoints. Files are restored by the daemon's own snapshots, which do not depend on the harness. An interrupted turn also emits a `Checkpoint`. Verified live on 0.177.1 (temp `CODEX_HOME`): turn 1 completed, turn 2 interrupted with `turn/interrupt` mid-essay (`turn/completed` status `interrupted`), turn 3 completed; `thread/fork` with `lastTurnId` = turn 2's id succeeded, the fork held exactly turns 1 and 2 (not 3), and the model in the fork still knew the interrupted turn's request. A `failed` turn emits no `Checkpoint`: forking at one is unverified (a failure cannot be provoked on demand) and a usage-limit or auth failure leaves nothing worth forking at, so a rewind after one forks at the previous good checkpoint. The daemon restores files from its own snapshots independently.

## Efforts

`ReasoningEffort` is a free non-empty string; `model/list` reports `supportedReasoningEfforts` per model (`ModelInfo.efforts`). The adapter passes orochi's effort through as `turn/start.effort` when it is one of `none, minimal, low, medium, high, xhigh, max, ultra` and leaves it unset (with a warning) otherwise; the daemon validates it against the model's own list first.

## Account

`account/read` (`{refreshToken:false}`) -> `{account: null | {type: "chatgpt", email, planType} | {type: "apiKey"} , requiresOpenaiAuth}`. `account/login/start {type: "chatgpt"}` -> `{type:"chatgpt", loginId, authUrl}` (redirect to the host's localhost); `{type: "chatgptDeviceCode"}` -> `{loginId, verificationUrl, userCode}`. The server then sends `account/login/completed {loginId, success, error}` and `account/updated`. `account/login/cancel {loginId}`. Used by `orochi_harness::codex::auth` through a throwaway app-server.

## Hooks (checked on 0.177.1)

Hooks in the thread `config` (`hooks.stop = [{hooks:[{type:"command",command:...}]}]`; the event key is lower camel case, `Stop` is ignored) show up in `hooks/list {threadId}` with `source: "sessionFlags"`, `isManaged: false`, `trustStatus: "untrusted"`: they do not run until trusted, which means writing the user's Codex config. orochi installs none. `project_doc_fallback_filenames = ["CLAUDE.md"]` in the thread `config` is honoured.

### The repo's own Claude hooks (daemon side)

Codex runs none of the repo's `.claude/settings.json` hooks, and orochi installs no Codex hooks, so the daemon runs them for any session whose harness has `stop_hook: false` (`orochi_daemon::repo_hooks::SessionHooks`; same matcher, stdin payload, `CLAUDE_PROJECT_DIR`, exit-2 semantics and `command`-only rule as `orochi hook-repo`). Settings come from the checkout the session is in now (a slot), or `wt/main` (the default branch) while it is at the clone root; an untrusted (PR review) checkout never runs any. The payload is claude-shaped (`session_id`, `cwd`, `hook_event_name` + event fields); tool names and inputs are the adapter's (`Bash {command}`, `Edit {file_path, ...}`, `mcp__server__tool`).

| Event | When | Effect |
|---|---|---|
| `SessionStart` | the session starts (`source: "startup"`) or resumes (`"resume"`) | output only logged |
| `UserPromptSubmit` | a user types a message (not rule / task / orochi notices) | exit 2 refuses the message (HTTP 400, stderr as the reason); stdout is not added to the prompt; the task's first prompt (written with the task) is not checked |
| `PostToolUse` / `PostToolUseFailure` | on each finished tool call (`ToolResult`) | non-blocking; stdout / stderr are only logged, not fed back |
| `Stop` | a turn ends normally (`turn_end::check`) | a block (exit 2 or `decision: "block"`) becomes the one follow-up turn per user turn, with the hook's reason (notice `stop_hook_blocked`) |
| `PreToolUse` | **only** when Codex asks for approval (`item/*/requestApproval`, MCP elicitation) | exit 2 / `deny` declines it; `allow` approves without asking the user; anything else prompts as usual |

**PreToolUse limitation:** calls Codex runs without asking (inside its sandbox: reads, in-workspace writes, allowed commands) never reach the daemon before they run, so their PreToolUse hooks cannot run and cannot block them. A guard hook only covers what the permission mode makes Codex ask about. Hooks other than these (`Notification`, `SubagentStop`, `PreCompact`, `SessionEnd`, ...) do not run for Codex.
