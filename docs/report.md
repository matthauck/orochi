# Task report

A task's **report** is a short list that holds what the agent decided and what it did with review feedback, so the user can read the outcome of an effort without reading the transcript. It shows as the **Report** tab of the task pane. The agent writes it with the `report` MCP tool; the user answers items there and sends the answers back in one message.

## Why

Much of an agent's work only needs the user at a few points, but the outcome is spread over a long transcript: which review findings were fixed or declined, which design choices were made, what was left for later. Agents also stop to ask about trivial review feedback because there is nowhere to put "I decided this, tell me if you disagree". The report is that place: the agent decides, records it in a line, and keeps going; the user skims and overturns what they disagree with.

## Items

Three kinds, each with its own statuses:

| Kind | What it is | Statuses |
|---|---|---|
| `review` | One review finding and what was done about it | `fixed`, `declined`, `proposed`, `assumed` |
| `decision` | A design choice of the effort that the user might disagree with | `settled`, `proposed`, `assumed`, `superseded` |
| `follow_up` | Work found along the way that is out of scope | `open`, `done`, `dismissed` |

**Proposed** means "not done, your call": the agent leaves that piece alone, keeps working on everything else, and acts on it only after the user answers (accepting a proposal says "go ahead"). **Assumed** means "done on my best guess, please check": the work is in, and the user can overturn it. A question that truly blocks all work is not a report item; it is `AskUserQuestion`, as before. (Older reports used `held` for what is now `assumed`; the store migrated them.)

Agents record each review finding with its outcome after any review pass, and any design choice the user might disagree with, not only the big ones.

Each item has a `title` (one line, at most 120 characters), an optional `detail` (at most 400 characters), and for `review` an optional `severity` (`important` or `minor`). `refs` (at most 5) point at code: `path`, `path:line` or `path:start-end`. A decision can **supersede** an earlier one: the old one becomes `superseded` and links to the new one. Nothing is ever deleted: the report only grows, and items change status.

The caps are deliberate. A report is read at a glance; the tool's description tells agents to write the gist in the title, add detail only when the title is not enough, and group trivial findings into one item ("Fixed 4 nits: naming, typos").

## One report per task, linked up to the parent

Every task has its own report. A review inside a subtask usually matters only there, so nothing goes up on its own. A subtask **shares** an item with its parent (`share_with_parent`) when it matters beyond the subtask: a decision that affects the effort, a follow-up outside its scope, a proposed or assumed item the parent or the user should rule on.

A shared item appears in the parent's report as a **linked row**: a read-only copy that names the subtask it came from and stays in step with the original (when the subtask fixes or supersedes it, the parent's row changes too). The user answers a linked row in the subtask, which owns the work; the row links there. The parent's agent is told about new shared items by an orochi notice, delivered like the subtask-stopped hint: steered into its turn while it works, starting a turn when it is waiting (on its subtasks, say), and otherwise kept for its next message, so an idle parent spends no turn on it.

Decisions also flow **down**: a task started with `spawn_task` gets its parent's settled decisions after its prompt, labelled as coming from orochi, so subtasks do not contradict the design or ask about it again.

An [untrusted](../SECURITY.md#other-peoples-code) task's word is not passed on: the notice of what it shared carries no titles, its linked rows read "from untrusted subtask" to the parent's agent, its shared decisions do not go down to other subtasks, and a task it spawns gets no decisions block.

## Review context

A review task orochi opens for a PR that one of its own work tasks wrote (a self-review, a rule's pre-review) gets a short block after its first message, labelled as background and not as a reason to approve. The block is assembled from local data only and says:

- what the work task was asked to do: its first message, as a quote, at most 1500 characters. A first message that is just orochi's PR command (`Triage review feedback on this PR: <url>`) is left out. For a subtask, the brief was written by the agent that spawned it: it is labelled that way, the parent's settled decisions `spawn_task` appended are cut off, and the user's own request for the whole effort is quoted too;
- the report items the user answered: a decision they accepted or changed, a finding they chose to leave or asked to fix, with their note (at most 12 items). Only the title and the user's choice go in, never the agent's `detail`.

Everything the authoring agent said for itself is left out: its replies and reasoning, the PR description, settled decisions and findings nobody answered, and any claim that the work is correct. The reviewer should know what was asked and what the user ruled. It should not start out holding the author's view. The block is not added to a slash command (`[pr_commands] review = "/my-review"`), because there it would become the skill's arguments, nor to a blank task.

## Answering

On an item of its own report, the user picks a response:

| Kind | Responses |
|---|---|
| `review` | `accept` (go with what you did), `fix`, `decline` |
| `decision` | `accept`, `change` (with a note saying what to change) |

Any response can carry a note. Responses wait on the items, marked pending, until the user sends them: `Send` composes **one** message to the agent listing every pending response, so answering five items costs one turn. The message comes from the user, so it carries the user's authority.

Follow-ups are not sent: the user marks them `done` or `dismissed`, or starts a task from one (the New Task dialog opens with the follow-up as its prompt, and the follow-up becomes `done` when the task is created).

Archiving a task with follow-ups still open asks first (`409 open_follow_ups`, [api.md](api.md)), so they are not buried with it; the user can archive anyway. A follow-up shared with a parent that stays is not asked about: the parent's report still shows it.

## Keys

On the Report tab (pane focused; a click anywhere in the pane focuses it): `j` / `k` move, `↵` opens or closes the item, `a` accept, `f` fix, `d` leave it (a follow-up: dismiss / reopen), `e` change a decision or add a note to a review item, `c` comment on any item, `t` start a task from an open follow-up, `o` open the item's subtask or first ref, `u` clear a pending response, `ctrl ↵` send the pending responses (else the pending comments). The hint line under the report lists only the keys the selected item takes; any other says why in a toast.

## Attention

Report items never make a task "need" the user: proposed and assumed items show as a count on the Report tab (and pending responses as a second count), the way pending comments show on the Diff tab. Anything that needs the user right away still goes through `AskUserQuestion` or a permission prompt.

## Agent tool

`report` (pre-allowed; writes only orochi's own state):

```json
{ "items": [
  { "kind": "review", "status": "fixed", "title": "Unchecked unwrap in the poller", "severity": "important", "refs": ["crates/orochi-forge/src/poller.rs:88"] },
  { "kind": "decision", "status": "assumed", "title": "Store report items in their own table, not the transcript", "detail": "Items carry user responses and link across tasks.", "share_with_parent": true },
  { "id": "01J…", "status": "declined", "detail": "Out of scope: the old API has no callers." }
] }
```

An item without `id` is new (`kind`, `status` and `title` required). With `id` it updates that item of the caller's own report: only the fields given change, `kind` cannot. `supersedes` (a decision id) marks that decision superseded by this one. An empty call (`{}` or `items: []`) returns the current report in compact form, for an agent that lost track after compaction. The result lists each item's id, kind, status and title.

User responses reach the agent as a message starting `[report: responses from the user]`, one line per item naming it as `[r:<id>]`, so the agent can update the item when it has acted. `[r:<id>]` is how every message names an item, and the tool accepts it wherever it takes an id.

## Discussing an item

A response is one answer. To discuss an item instead, the user comments on it (the `c` key or **Comment** on an expanded item): a comment thread like a diff comment's, stored as a comment with `report_item` set ([api-m2.md](api-m2.md), "Comments on report items"). It goes out with the next Send of comments (right away, or with the batch) as `[c:<id>] report item [r:<item id>] "<title>"`; the agent answers in the thread with `comment_reply` and updates the item with the report tool if it acts on it. Threads show under the item, are resolved like diff threads, and take emoji reactions.

## API

`ReportItem`:

```jsonc
{
  "id": "01J…", "task_id": "01J…",
  "kind": "review" | "decision" | "follow_up",
  "status": "fixed" | "declined" | "proposed" | "assumed" | "settled" | "superseded" | "open" | "done" | "dismissed",
  "title": "…", "detail": "…" | null,
  "severity": "important" | "minor" | null,       // review only
  "refs": ["path:12"],
  "superseded_by": "01J…" | null,                  // decision only
  "source": { "task_id": "01J…", "item_id": "01J…", "title": "subtask title" } | null,  // a linked row
  "response": { "choice": "accept" | "fix" | "decline" | "change", "note": "…" | null, "at": "…", "sent_at": "…" | null } | null,
  "created_at": "…", "updated_at": "…"
}
```

- `GET /api/tasks/:id/report` → `ReportItem[]`, oldest first.
- `PATCH /api/tasks/:id/report/:item` with `{ "response": { "choice", "note"? } | null }` sets or clears the pending response (`409` on a linked row, or when `response` is already sent and unchanged), or with `{ "status": "open" | "done" | "dismissed" }` on a follow-up. `400` for a choice the kind does not take, or `change` without a note. → the item.
- `POST /api/tasks/:id/report/send` sends every pending response as one message (queued when the agent is busy, like comments). `400` when there are none. → `{ "message_text", "item_ids", "queued" }`. Mobile clients are held to the same rule as `.../comments/send`.
- WebSocket: `{ "type": "report_item", "item": ReportItem }` whenever an item is created or changes (upsert by id).
- `POST /internal/report` (`report` tool): `{ "session_id", "items": [...] }` → `{ "items": [{ "id", "kind", "status", "title" }], "message" }`. `400` names the first invalid item and why (unknown status for the kind, a title over 120 characters, an id of another task, …); nothing is written then.

Deleting a task deletes its report, and linked rows in its parent keep their last copy.
