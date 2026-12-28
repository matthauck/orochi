# Agent Workflow Orchestrator — Design

2026-11-05 · @Matt

## Summary

A personal, keyboard-first control plane for agent-driven development: a long-running daemon that owns repos, worktrees, Claude Code sessions and a PR inbox, with a TUI and an optional web client on top. It runs on any always-on host, so work continues with the laptop closed, and every change is visible as a live diff before any PR exists.

### Goals

- **Never wait on the agent.** Stage work, get notified when it needs a decision, and react from anywhere.
- **Always know whose move it is.** One inbox answers "what needs me" across sessions, permission prompts, review requests and feedback on my PRs.
- **No folder picking.** Work starts from a repo and an intent; the tool leases a worktree.
- **See the work as it happens.** Whole-change and per-turn diffs at any moment, with the ability to steer from a hunk.
- **React to forge events.** Review requests, submitted reviews and CI failures can start or wake sessions, gated by rules.
- **Keyboard everything.** Helix-flavored keymap and a global command palette (Zed-style ⌘K / `space space`).
- **Harness-swappable.** Claude Code over stream-json first; pi, Codex or others behind the same trait later.
- **General.** Nothing specific to one employer, forge host or plan; those are configuration.

### Non-goals

- Multi-user or team service. Single user, single daemon.
- Replacing the forge's review UI for final review; posting goes through the forge.
- Auto-merge or auto-push. Every outward action is gated by explicit approval.
- Calling model APIs directly. The harness binary owns inference and auth.

## Core concepts and data model

The task, not the folder, is the unit you manage; folders are leased to tasks automatically.

| Entity | What it is | Key fields |
|---|---|---|
| Repo | A bare clone plus its worktree pool | id, name, bare path, remote URL, default branch, forge id, pool size |
| Slot | One worktree directory in a repo's pool | id, repo, path, state (free / leased / dirty), lease task, last reset |
| Task | An intent and its history; may span days and sessions | id, title, repo, slot, branch, kind (work / review / triage / scratch), turn, PR link, created, done |
| Session | One harness process run for a task | id, task, harness, harness session id, state, started, usage |
| Turn | One agent turn inside a session | n, session, snapshot ref, summary, files touched, tokens |
| PullRequest | Forge PR mirrored locally | forge, number, repo, author, my role, state, review state, CI state, last activity, last seen |
| InboxItem | Something that wants attention | kind, subject (task / PR / permission), since, snoozed until |
| Rule | Event to action mapping | match, action, enabled |
| Person | A forge author | login, tags (watch / mute / priority) |

### Status: two axes, never one column

```rust
enum AgentState { Running, WaitingPermission, WaitingInput, Idle, Errored, Stopped }
enum Turn { Me, Agent, Others, Nobody }
```

- **Agent state** comes from the harness event stream. `WaitingInput` is set at the end of a turn when the agent's final `orochi-status:` line (or, lacking one, a trailing `?`) says it is waiting on the user; the line is also exposed as the task's `agent_status` (`needs_input`, `done`, `idle`, `blocked`, `waiting`) and reason (see `docs/api.md`).
- **Turn** is derived: a pending permission or finished agent turn means `Me` (whether or not the task holds a worktree slot); CI running or a reviewer not yet responded means `Others`; merged, closed or archived means `Nobody`.
- **Needs me** = `turn == Me`, sorted by how long it has waited. `Me` also covers idle, stopped and not-yet-started tasks (the task list shows them), but the **inbox** is narrower: only things I must act on (a pending permission, an agent waiting for input, an errored session, a review request).
- **Done** is explicit: merged, closed or archived by me. An agent going quiet is `Idle`, not done.

A task can exist without a session (a review request not yet acted on) and without a slot (a task waiting for a free worktree).

## Architecture

A single Rust daemon owns all state and processes; every UI is a thin client of its API, so closing a client never affects running work.

_(architecture diagram lives in the source doc: https://claude.ai/artifact/PH947mU1TigtBatAMnGrK2)_

The daemon runs on whatever host is always on (dev box, home server or laptop) and supervises one harness process per active session, each with its slot as cwd.

- **API.** JSON over HTTP for commands, a WebSocket for the live event stream, and the same over a Unix socket for local clients and hooks.
- **Event bus.** Harness events, fs changes, forge events and rule firings flow through one in-process bus; state changes are persisted, then broadcast.
- **Storage.** SQLite (WAL) for tasks, sessions, inbox, comments and PR mirror; git refs for snapshots; transcripts stay in the harness's own files, referenced by session id.
- **Supervision.** Sessions survive client disconnects. On daemon restart, sessions marked active are resumed with `--resume` (a turn that was running when the daemon stopped is continued with a short "the daemon restarted, continue" message after a clean shutdown, with a warning note and any queued messages kept behind it; after a crash it is marked errored with an error note instead, since it might be what crashed the daemon. `shutdown_all` leaves `<data_dir>/clean-shutdown` for the next start to tell the two apart); idle sessions are reaped after a configurable time and resumed on the next message.
- **Runs as** a user service (systemd user unit or launchd agent).

## Repo layout and the worktree pool

Every repo is a bare clone with a fixed pool of worktree slots that are leased to tasks and reset on release, so build caches stay warm and no one ever picks a folder. Adding a repo registers it at once and clones in the background (with progress); tasks created meanwhile wait for the clone. An empty remote works too: a local empty commit stands in for `origin/<default>` until that branch is pushed.

```
~/code/<repo>/               # repos_layout = "host": ~/code/<forge-host>/<owner>/<repo>/
  .bare/                 # git clone --bare
  .git                   # file: "gitdir: ./.bare"
  wt/
    00/  01/  02/ ...    # pool slots (worktrees)
    review-1234/         # optional named slot, e.g. for a PR under review
  .orochi/
    repo.toml            # per-repo overrides: pool size, setup/teardown hooks, default harness
```

The root and layout are a template in config, so an existing structure can be adopted rather than migrated. Discovery imports existing bare repos and runs `git worktree list` to adopt slots already on disk.

### Lease lifecycle

0. **Start.** A plain task starts at the clone root with no slot; the agent reads `wt/main` and calls `EnterWorktree` when it wants to change something (a `WorktreeCreate` hook in each clone's `.claude/settings.local.json` routes that to orochi, also for a plain `claude` run there). Review/PR tasks lease up front.
1. **Lease.** Take the first free slot; if none is free the pool grows by one slot (never a queue), and free slots beyond `max(pool_size, 2 × leased slots)` are trimmed (so there is always room for new work; dirty slots never count and are never touched). Trimming moves the directory aside instantly and deletes it in the background, and is skipped while a task is waiting for a slot. A dirty slot is only reused after I approve resetting it.
2. **Prepare.** `git fetch`, then `git switch -C <branch> origin/<default>` (or the PR head for reviews). Run the repo's `setup` hook (e.g. `cargo fetch`).
3. **Work.** Sessions run with this slot as cwd. Turn snapshots are written to refs (see diffs).
4. **Release.** On done: confirm nothing unpushed or unsaved, run `teardown`, `git switch --detach`, `git clean -fdx -e target -e node_modules` (exclusions configurable), mark free.

### Branch naming

`<user>/<task-slug>` by default, configurable. Branches outlive slots; a reopened task leases any free slot and switches to its branch.

### Why a pool

- Warm build directories make new tasks start fast.
- A bounded slot count caps how much runs in parallel.
- Slot names are stable, so terminals, editors and tmux windows can be pinned to them.

## Harness adapter

The first adapter drives the real `claude` binary over stream-json, so skills, hooks, CLAUDE.md, MCP servers and permission modes behave exactly as in an interactive session.

### Trait

```rust
#[async_trait]
trait Harness: Send + Sync {
    async fn start(&self, spec: SessionSpec) -> Result<Box<dyn HarnessSession>>;
    async fn resume(&self, spec: SessionSpec, harness_id: &str) -> Result<Box<dyn HarnessSession>>;
}

#[async_trait]
trait HarnessSession: Send {
    fn harness_id(&self) -> Option<&str>;
    async fn send(&mut self, msg: UserMessage) -> Result<()>;   // new turn or queued follow-up
    async fn interrupt(&mut self) -> Result<()>;
    fn events(&mut self) -> BoxStream<'static, HarnessEvent>;
    async fn shutdown(&mut self) -> Result<()>;
}

enum HarnessEvent {
    Init { harness_id, model, tools },
    AssistantText { delta },
    ToolUse { id, name, input },
    ToolResult { id, ok, summary },
    PermissionRequest { id, tool, input, reply: oneshot::Sender<Decision> },
    TurnEnd { stop_reason, usage },
    Error { message },
    Exited { code },
}
```

`SessionSpec` carries cwd (the slot), initial prompt, permission mode, model, extra system prompt, and the task id for hooks.

### Claude Code adapter

```
claude -p --verbose \
  --input-format stream-json --output-format stream-json \
  --permission-mode <configured> \
  --permission-prompt-tool mcp__orochi__approve \
  --mcp-config <daemon-generated.json> \
  [--resume <session_id>] [--model …] [--append-system-prompt-file <data>/run/<session>.system-prompt.md]
```

- **One long-lived process per active session.** User turns are written to stdin as stream-json messages; steering mid-turn is a queued message.
- **Resume.** Store the `session_id` from the init event; restart with `--resume` after a daemon restart or idle reap.
- **Permission routing.** The daemon exposes a small MCP server (`orochi`) whose `approve` tool blocks until I decide in a client. Each pending call becomes an inbox item. Every prompt is a one-off decision: there is no allowlist, and standing allows belong in Claude Code's own permission settings.
- **System prompt as a file.** orochi's add-on system prompt is written (mode 0600) to `<data dir>/run/<session id>.system-prompt.md` at each launch and passed with `--append-system-prompt-file`, so `ps` lines stay short; the file is removed when the session ends.
- **Pin behavior explicitly.** Never pass `--bare`; pass every flag the design depends on rather than relying on `-p` defaults, which may change.
- **Hooks.** Install a `Stop`/`PostToolUse` hook (via `--settings` or project settings) that calls `orochi snapshot <task>` so snapshots are taken even if stream parsing misses something.
- **Usage.** Record usage from result events per session; show totals per day so a credit or quota limit is visible early.
- **Process isolation.** Run each session in its own process group; `interrupt` sends the documented interrupt control message, and falls back to SIGINT.

### Fallback and later adapters

- **Claude interactive in tmux.** Same trait, events from hooks plus transcript JSONL tailing, `attach` opens the pane. Useful if headless behavior or billing diverges.
- **pi** (`--mode rpc`) and others map onto the same events. Only use them with credentials they are allowed to use.

## Turn snapshots, diffs and line comments

The web client is the diff surface: a live, syntax-highlighted diff of the whole change or any single turn, where commenting on lines produces steering messages for the session.

### Snapshots

After every agent turn (and on demand), the daemon records the slot's full working tree without touching the branch, index or stash:

```
GIT_INDEX_FILE=$tmp git add -A        # temp index; respects .gitignore
tree=$(GIT_INDEX_FILE=$tmp git write-tree)
commit=$(git commit-tree $tree -p <prev snapshot or base> -m "turn N")
git update-ref refs/orochi/<task>/<N> $commit
```

- **Base** = merge-base of the branch with `origin/<default>`, recorded at lease time and refreshed on fetch.
- **Turn 0** = the base, so every diff has a defined left side.
- Snapshot refs are kept until the task is done, then pruned (configurable retention).

### Diff views

| View | Left | Right | Use |
|---|---|---|---|
| Whole change | base | live working tree | "What does this branch do right now?" No PR needed. |
| Per turn | snapshot N-1 | snapshot N | Catch a wrong direction early; step with `[t` / `]t`. |
| Since I looked | snapshot at my last view | live | What changed while I was away. |
| Range | any snapshot | any snapshot | Compare two points in the session. |

Live mode pushes updates over the event stream as files change (fs watch on the slot, debounced), so the whole-change view moves while the agent works.

### Rendering

- **Web:** server computes structured hunks (`git diff --patience` or gitoxide), client renders side-by-side or unified with tree-sitter highlighting, file tree, collapsed unchanged regions and per-file viewed state.
- **TUI:** pipes the same diff through `delta` or `difftastic` for a quick look; `o` opens the file at the line in Helix.

### Line comments become steering

Comments work like a forge review, but aimed at the agent:

1. Select a line or range in any view and write a comment. It is anchored to `(snapshot, path, line range)` plus the quoted lines.
2. Comments collect as a pending batch for the task, like an unsubmitted review.
3. **Send** (`ctrl-enter`) turns the batch into one user message: each comment with its file, lines and quoted code, plus an optional overall note.
4. If the agent is mid-turn, the message is queued as a steer; otherwise it starts the next turn.
5. After the next turn, each comment shows whether its lines changed, so I can resolve or reply.

A single comment can also be sent immediately (`s` on the comment) for a quick redirect. Comments are stored per task and remain visible in later turns, anchored by quote when line numbers shift.

### Rewind and fork

Every user message that starts a turn is a point to go back to (orochi records the agent's conversation position and the turn's snapshot when it is delivered; steered and held-then-joined messages are not points of their own).

- **Rewind** (`space z`, `/rewind` in the message box, or the message's menu in the web) goes back to before a message and asks what to restore: conversation and files (default), conversation only, or files only. The conversation restarts from that point: the next message resumes the agent's session there (Claude Code `--fork-session --resume-session-at`), so the agent no longer sees the later turns. Files come back to the snapshot taken before that message; the current files are snapshotted first, so nothing is lost. The rewound message is put back in the message box. Not while the agent runs or messages are held.
- **Rewound turns stay in the transcript**, collapsed behind a "Rewound N messages" line that expands; they are no longer part of the agent's conversation and their turns are marked rewound, but their messages can still be forked from.
- **Fork** (`space F` or `/fork`) makes a new task from before a message (any, rewound ones too) or from now: its own branch at the commit the task had then, its own worktree with that turn's files, the transcript up to that point, and the agent's conversation resumed there. The original task is untouched. The forked-at message waits in the new task's message box.

## Forge integration, PR inbox and rules

Polling is the baseline and webhooks are an optional accelerator, so the daemon works on hosts that cannot receive inbound traffic.

*Forge* here means the code-hosting platform on top of git (GitHub, GitHub Enterprise, GitLab, Gitea): the layer that owns PRs, reviews, comments, CI checks and notifications. Git operations themselves go straight to the local bare repos.

### Forge trait

```rust
trait Forge {
    async fn search_prs(&self, q: PrQuery) -> Result<Vec<PrSummary>>;   // author:@me, assignee:@me, review-requested:@me (direct + team), reviewed-by:@me; never involves:@me. Open PRs that stop matching are dropped (unless a task is linked); a tracked PR whose detail fetch is not found (404/410, GraphQL NOT_FOUND: PR or repo deleted) is forgotten, task or not
    async fn pr_detail(&self, pr: PrRef) -> Result<PrDetail>;           // reviews, threads, checks, head sha
    async fn notifications(&self, since: Timestamp) -> Result<Vec<Notification>>;
    async fn post_review(&self, pr: PrRef, review: DraftReview) -> Result<()>;
    async fn open_pr(&self, spec: PrSpec) -> Result<PrRef>;
}
```

The first implementation targets the GitHub REST/GraphQL API with a configurable base URL, which covers both github.com and GitHub Enterprise Server. Auth uses a token from the existing `gh` login or config. GitLab can be a second implementation later.

### Ingest

- **Poll** every 60 s (configurable) for notifications and the three PR searches; fetch detail only for PRs whose `updated_at` moved, plus my open PRs at most every 5 minutes (the base branch moving into a conflict, or GitHub finishing its mergeability computation, does not bump `updated_at`).
- **Webhooks** (optional): an HTTP endpoint verifying the signature and triggering an immediate targeted re-poll of the PR, so there is one normalization path (implemented; see api-m4.md).
- **Normalized events:** `ReviewRequested`, `ReviewSubmitted { state }`, `CommentAdded`, `ChecksCompleted { conclusion }`, `PushedToPr`, `PrMerged`, `PrClosed`, `MergeConflict`.

### Inbox

The inbox holds only things I must act on, grouped and aged:

| Group | Examples |
|---|---|
| Agent needs me | pending permission request, agent waiting for input, errored session |
| Review requests | requested of me, sorted by author priority then age |
| Team review requests | requested of one of my teams but not of me personally; two collapsible sections, "From your teammates" (the author shares a team with me) then "Team requests", each sorted by author priority then age. Team membership comes from the forge (hourly); when it cannot be read every requested team counts and nobody is a teammate |

Not in the inbox: idle, stopped or not-yet-started tasks (they stay on the task list), my own PRs (I have a task per PR; if the agent needs me, that shows up through the task, otherwise it is just waiting on review) and watched PRs. Those PRs remain visible, grouped, in the PRs view.

- **Author tags.** `watch` raises priority and shows activity even when I'm not requested; `mute` hides from Watching; `priority` sorts first.
- **Ignoring report.** A view of review requests I haven't opened, by age, so neglect is visible rather than felt.
- **Snooze** until a time or until new activity. **Last seen** is set when I open the item.

### Rules

Rules map events to actions and live in `rules.toml`:

```toml
[[rule]]
name = "pre-review watched authors"
on = "ReviewRequested"
when = { author_tag = "watch", repo = "*" }
do = { start_task = { kind = "review", prompt = "prompts/pre-review.md" } }

[[rule]]
name = "address requested changes"
on = "ReviewSubmitted"
when = { role = "author", state = "changes_requested" }
do = { wake_task = { prompt = "prompts/address-feedback.md" } }

[[rule]]
name = "triage my CI failures"
on = "ChecksCompleted"
when = { role = "author", conclusion = "failure" }
do = { wake_task = { prompt = "prompts/ci-triage.md" } }
```

- Actions: `start_task`, `wake_task` (send a message to the PR's existing task, starting it if needed), `notify`, `tag`.
- **No gates.** Rules never touch the forge; the sessions they start run in the configured permission mode.
- **Limits.** A max-concurrent-sessions cap and per-rule rate limit prevent a busy repo from starting dozens of sessions.

## Clients, command palette and keymap

The web client is primary because it does rich diffs and line comments well; the TUI covers fast triage from a terminal, and both share one keymap and one command registry.

### Web client (primary)

- Served by the daemon on localhost; reached remotely over Tailscale or an SSH tunnel.
- Layout: inbox / task list on the left, task pane on the right with tabs for **Transcript**, **Diff**, **Terminal** (the task's own shell in its worktree; started on first open, kept running until the task is archived), **PR**.
- Transcript streams live: assistant text, collapsed tool calls with expandable input/output, pending permission prompts inline with approve / deny.
- Diff view as described above, with line comments and a pending-comment tray.
- Text fields (composer, comment editor, palette, filters, find bar, rename, new task; opt out with `data-no-lineedit`) behave like a readline line editor (`web/src/lib/lineedit.ts`, one document-level handler). On the real Control key only (Cmd is never captured, so Cmd-K / Cmd-N still work from text fields): `ctrl-w` delete word back (whitespace-delimited), `ctrl-u` delete to line start, `ctrl-k` delete to line end (joins the next line at end of line), `ctrl-y` yank, with one kill buffer shared by w/u/k/alt-d; `alt-b` / `alt-f` word motion, `alt-d` delete word forward. On macOS the Cocoa-native `ctrl-a/e/b/f/d/h/p/n` and option-arrows/option-backspace are left to WebKit; elsewhere we implement `ctrl-a/e/b/f/d/h` (and `ctrl-p/n` in textareas). `ctrl-p/n` in single-line inputs keep their list-navigation meaning.
- Fully keyboard-driven; the mouse is optional. Mobile-width layout for approvals and quick reads.
- Stack: a small SPA (Svelte or Solid) talking JSON over HTTP plus a WebSocket event stream. Leptos is an option for an all-Rust build; not required.

### TUI client

- ratatui, connects to the same daemon socket.
- Inbox, board, tree, transcript tail, permission approvals, quick diff via `delta`.
- `o` opens the slot or file in Helix (new tmux window if inside tmux); `w` opens the task in the web client.

### Command palette

Zed-style global finder: `⌘K` / `ctrl-k` in web, `space space` in both clients. One fuzzy list across:

- **Commands** (every action is a named command with an id, so keys are just bindings)
- **Tasks** by title, branch or PR number
- **Repos** (selecting one starts "new task in repo")
- **PRs** in the inbox
- **Files** in the current task's slot (jump to that file's diff)

Typing a prefix narrows the source: `>` commands, `#` PRs, `@` people, `/` files.

"Unarchive a task…" (web) opens the palette on archived tasks only (title, repo, branch, PR number; most recently archived first, loading them if the list does not show archived tasks); choosing one unarchives it and opens it.

### Keymap (Helix-flavored, shared)

| Keys | Action |
|---|---|
| `j` `k` (or `↓` `↑`) · `gg` `ge` (or `Home` `End`) · `/` | move · top / bottom · filter |
| `PageDown` `PageUp` | everywhere outside text fields: a page of list rows (list focus), a screenful of the pane's scroller (pane focus; half a page in the diff), a page of files in the focused file tree (`Home` `End` there: first / last file); also pages the palette, pickers and help |
| `←` · `→` | web: focus the list · focus the open pane |
| `g` + `i` `t` `p` `r` `s` `u` `o` | **go** (navigation only): inbox · tasks · PRs · repos · forge status and recent events · rules · open the current PR on the forge |
| `space space` / `ctrl-k` | command palette |
| `space t` · `space p` | **pick**: task finder · PR finder (on the Diff and PR Files tabs `space f` finds a file) |
| `space r` `m` `M` `E` | **act** on the current task: rename (inline in the web header, a one-line input in the TUI) · permission mode · model · effort  |
| `space w` · `space c` `n` | act on the current PR (only in PR contexts: a PR page, a task's PR tab, or the list cursor on a PR row): work on this PR (opens its running session of any kind, else starts one on the PR head with no first message) · comment tray / note. Review and address feedback are palette commands |
| `space z` / `space F` | rewind the task to before a message / fork it into a new task (pickers) |
| `space A` | archive the task (unarchive if archived). `space a` = Add repo on the Repos page, `space d` = Discover repos |
| `n` · `cmd-n` / `ctrl-n` | new task: repo picker, then prompt (`cmd-n` works from text fields too; browsers may keep it, the macOS app takes it) |
| `enter` | open task |
| `1` `2` `3` `4` | transcript · diff · terminal · PR tab |
| `esc` `esc` | in the terminal: leave it (neither `esc` reaches the program, and a lone one reaches it 300 ms late; the shell exiting leaves it too; `cmd` shortcuts such as `cmd-k` go to the app, `cmd-c` / `cmd-v` copy and paste). `i` or `enter` on the Terminal tab types in it again |
| `i` … `esc` | write a message to the agent (`esc` interrupts while it runs, the next `esc` leaves; `ctrl-[` always leaves in the web client, and `←` with the caret at the start (TUI: in an empty box) leaves too; `ctrl-enter` steers now (cmd-enter works too, but macOS often takes it), in an empty box it steers all queued messages) |
| `y` · `x` | approve · deny the focused permission |
| `ctrl-c` | interrupt the agent |
| `[t` `]t` · `[f` `]f` · `[h` `]h` | previous/next turn · file · hunk (files and hunks move the line cursor; `[f` `]f` also on a PR's Files changed tab) |
| `j` `k` · `ctrl-d` `ctrl-u` (or `pagedown` `pageup`) | diff: move the line cursor (header rows included; a collapsed file is one row) · half a page. On a PR's Files tab they scroll |
| `-` | diff / PR files: collapse or expand the current file (clicking a file header does the same) |
| `space e` · `g f` | diff / PR files: toggle the file tree (remembered) · focus it (opening it first if hidden): `j` `k` move, `enter` jumps to the file, `esc` returns |
| `ctrl-f` / `cmd-f` | in-app find bar in every open pane (web; works from text fields too with `cmd`, real `ctrl-f` stays "forward char" there): diff / PR files search the changes, the transcript, PR overview, Rules and Repos search the page text (smart-case, `.*` / `alt-r` regex; `enter` / `shift-enter`, then `n` `N` step; `/` refocuses; `esc` closes; leaving the view closes it). Text inside collapsed tool blocks is not searched. The TUI has no find yet |
| `v` then `c` | select lines, comment (from the line cursor) |
| `f` · `F` | freeze / unfreeze live diff updates: freezing pins the view to the latest turn's snapshot ("Frozen at turn N"; before the first turn, or in the commits view, it holds the live diff on screen instead), so a rebase or new edits don't move it. The freeze lasts across tab switches, not task switches. Also automatic while a comment editor is open · unfreeze to everything since the frozen turn (`turn:N → live`) |
| `ctrl-enter` | send pending comments as steering |
| `o` · `w` | open in Helix · open in web |
| `space s` · `u` | snooze · toggle seen / unread |
| `:` | command line (`:push`, `:pr open`, `:rules`, `:slot reset`) |

One rule per prefix: `g` goes somewhere, `space` picks or acts on what is in front of you, `[` / `]` step within the current view. The web client's which-key popup after a prefix lists only the continuations that apply right now (live scope and the command's `when`); a prefix with nothing live is not a prefix. Everything that lost a key (unarchive, delete, show archived, sort, poll, watch / mute, decline review, refresh a PR) is reachable from the palette, which shows each command's binding right-aligned.

Keybindings are configurable in `keys.toml`, mapping keys to command ids.

## Notifications, remote access and security

The daemon is reachable only from my own devices, never publicly, and every outward action requires an explicit approval.

### Notifications

- Push on transitions into `turn == Me`: permission needed, turn finished after a long run, changes requested, CI failed on my PR.
- Backends behind a trait: ntfy first (self-hostable, phone app), Pushover or Slack DM as alternatives.
- Each notification deep-links to the task in the web client.
- Quiet hours and per-kind toggles in config; coalesce bursts into one push.

### Remote access

- Daemon binds to localhost and a Unix socket by default.
- Remote options: Tailscale (bind to the tailnet address or `tailscale serve`), or an SSH tunnel to the host.
- Web client authenticates with a bearer token or device pairing, even on the tailnet.
- Webhook endpoint, if enabled, is a separate listener with signature verification and nothing else on it.

### Security and safety

- **Credentials.** The daemon never handles model credentials; the harness binary uses its own login. Forge tokens live in the OS keychain or a 0600 file.
- **Approvals.** Agents push and open PRs themselves; anything their permission mode does not allow waits for my `y` / `x`. Drafts (an earlier approval gate) were removed, see decisions.md.
- **Permission modes.** Default permission mode per task kind is configured; review and triage tasks start read-only plus `gh` read commands.
- **Prompt injection.** PR bodies, comments and diffs from others are untrusted input. Review tasks run with no write or network tools beyond reading the forge, and report findings to me in the conversation.
- **Blast radius.** Sessions run as my user in their slot directory. Running each session in a container or sandbox is a later option, not v1.
- **Audit log.** Every approval, outward action and rule firing is appended to a log I can review.

## Milestones, open questions and risks

M1 alone should replace the current agent view for daily use; each later milestone is useful on its own.

### Milestones

1. **M1 — Sessions and diffs.** Repo registry with bare clones and the slot pool; task and session model in SQLite; Claude stream-json adapter with resume; permission routing through the `orochi` MCP tool; turn snapshots; web client with inbox, transcript and diff views; palette and core keymap.
2. **M2 — Line-comment steering.** Comment on lines in any diff view, the pending tray, send-as-steer, comment status after the next turn.
3. **M3 — PR inbox.** Forge trait and GitHub/GHE implementation, polling, inbox groups, author tags, ignoring report, snooze, notifications.
4. **M4 — Rules.** `rules.toml`, start/wake actions, prompt templates.
5. **M5 — TUI and polish.** ratatui client, Helix handoff, webhook ingest, interactive-tmux fallback adapter, retention and pruning.

### Suggested crate layout

```
orochi/
  crates/
    orochi-core/      # domain types, state machine, turn derivation
    orochi-store/     # SQLite (sqlx), migrations
    orochi-git/       # bare repos, slot pool, snapshots, diffs (gix + git CLI)
    orochi-harness/   # Harness trait + claude adapter (+ later pi, tmux)
    orochi-forge/     # Forge trait + github impl
    orochi-daemon/    # supervisor, ingest, rules, HTTP/WS + socket API, orochi MCP server
    orochi-cli/       # `orochi` command: start daemon, new task, snapshot hook, etc.
    orochi-tui/       # ratatui client
  web/              # SPA
```

### Open questions

- Web stack: TypeScript SPA (Svelte/Solid) vs Leptos for an all-Rust build?
- Where do prompts for rule-started tasks live: in this tool's config, or as skills in each repo so they also work in plain Claude Code?
- Should review tasks check out the PR head in a named slot, or work from the diff alone via the forge API?
- One daemon per host, or one daemon that drives sessions on several hosts (laptop and dev box) later?

### Risks

- **Headless behavior drift.** `-p` defaults and the stream-json schema can change between Claude Code releases. Pin flags, version-check at startup, and keep the tmux fallback adapter viable.
- **Usage limits.** Programmatic use may draw on a separate credit or quota; per-session usage tracking makes this visible early.
- **Snapshot cost on large repos.** `git add -A` into a temp index on every turn may be slow; mitigate with fsmonitor/untracked cache and snapshotting only on turn end.
- **Inbox noise.** Too many inbox items makes the tool ignorable. Start with few groups and tune author tags and rules.

