//! `orochi mcp-approve`: a minimal stdio MCP server (JSON-RPC 2.0, newline-delimited) exposing
//! `approve`, which forwards each call to the daemon's `POST /internal/permissions` long-poll and
//! returns the daemon's JSON verbatim as a text content block.
//! `comment_reply` answers a diff line comment of the session's own task
//! (`POST /internal/comment-reply`); it writes only to orochi's own state.
//! `set_status` reports the end-of-turn verdict (`POST /internal/status`).
//! `ci_status` reports (and can wait for) the CI result of the task's PR (`POST /internal/ci-status`).
//! `spawn_task` starts another task in the session's repo, or another repo orochi manages
//! (`POST /internal/spawn-task`); it
//! is not pre-allowed, so each call asks the user.
//! `list_tasks` lists the tasks related to the session's (`POST /internal/list-tasks`) and
//! `message_task` sends one of them a message (`POST /internal/message-task`).
//! `report` adds to or updates the task's report (`POST /internal/report`, docs/report.md).
//! `todo_write` keeps the agent's task list (headless Claude sessions have no TodoWrite). It
//! only checks and acknowledges the list: clients read it from the call in the transcript.

use async_trait::async_trait;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const DEFAULT_PROTOCOL: &str = "2024-11-05";

/// Where permission requests go. The real impl is [`HttpApprover`]; tests use a mock.
#[async_trait]
pub trait Approver: Send + Sync {
    /// `args` = `{tool_name, input, tool_use_id}`. Returns the daemon's decision JSON.
    async fn approve(&self, args: Value) -> Result<Value, String>;
    /// Reply to a diff line comment: `args` = `{comment_id, body, resolve?}`.
    async fn comment_reply(&self, args: Value) -> Result<Value, String>;
    /// Report the end-of-turn verdict: `args` = `{status, reason}`.
    async fn set_status(&self, args: Value) -> Result<Value, String>;
    /// CI state of the session's PR: `args` = `{wait_secs?, sha?}`.
    async fn ci_status(&self, _args: Value) -> Result<Value, String> {
        Err("ci_status is not available here".into())
    }
    /// Pick the branch the task's diff is against: `args` = `{branch?}`.
    async fn set_base_branch(&self, _args: Value) -> Result<Value, String> {
        Err("set_base_branch is not available here".into())
    }
    /// Read (`args` = `{}`) or replace (`{text, revision}`) the user's rules for the repo.
    async fn repo_rules(&self, _args: Value) -> Result<Value, String> {
        Err("repo rules are not available here".into())
    }
    /// Start another task in the session's repo:
    /// `args` = `{prompt, title?, model?, effort?}`.
    async fn spawn_task(&self, _args: Value) -> Result<Value, String> {
        Err("spawn_task is not available here".into())
    }
    /// The models a spawned task can use (`{models, default_model, default_effort}`), for
    /// `spawn_task`'s schema. `None` when unknown: the schema then names none.
    async fn models(&self) -> Option<Value> {
        None
    }
    /// Archive another task of the session's repo: `args` = `{task_id, force?, children?}`.
    async fn archive_task(&self, _args: Value) -> Result<Value, String> {
        Err("archive_task is not available here".into())
    }
    /// Group a task of the session's repo under another: `args` = `{task_id?, parent?}`.
    async fn set_parent(&self, _args: Value) -> Result<Value, String> {
        Err("set_parent is not available here".into())
    }
    /// The tasks related to the session's: `args` = `{scope?, include_done?}`.
    async fn list_tasks(&self, _args: Value) -> Result<Value, String> {
        Err("list_tasks is not available here".into())
    }
    /// Whether this server offers `enter_worktree` / `exit_worktree` (a Codex session: Claude
    /// has its own `EnterWorktree`).
    fn worktree_tools(&self) -> bool {
        false
    }
    /// Take a worktree for the session's task: `args` = `{name?}`.
    async fn enter_worktree(&self, _args: Value) -> Result<Value, String> {
        Err("enter_worktree is not available here".into())
    }
    /// Leave the worktree: `args` = `{action?}` (`keep` | `remove`).
    async fn exit_worktree(&self, _args: Value) -> Result<Value, String> {
        Err("exit_worktree is not available here".into())
    }
    /// Message another task's agent: `args` = `{task_id, message}`.
    async fn message_task(&self, _args: Value) -> Result<Value, String> {
        Err("message_task is not available here".into())
    }
    /// Add to or update the task's report: `args` = `{items}`.
    async fn report(&self, _args: Value) -> Result<Value, String> {
        Err("report is not available here".into())
    }
}

/// MCP tool name for reading the user's per-repo agent rules (pre-allowed).
pub const GET_REPO_RULES_TOOL: &str = "get_repo_rules";
/// MCP tool name for replacing them (asks permission: they reach every later session).
pub const SET_REPO_RULES_TOOL: &str = "set_repo_rules";

/// MCP tool names for the worktree tools of a Codex session.
pub const ENTER_WORKTREE_TOOL: &str = "enter_worktree";
pub const EXIT_WORKTREE_TOOL: &str = "exit_worktree";

fn enter_worktree_schema() -> Value {
    json!({
        "name": ENTER_WORKTREE_TOOL,
        "description": "Take your task's own git worktree (and branch) in this repo's clone. \
            Call it before any edit, commit or branch change: the clone root and `wt/main` are \
            for reading only. Optional `name` proposes a branch name (a ticket branch); it is \
            used only for a task that has no branch yet. Returns the worktree `path`: use it as \
            the workdir of every command and for every file edit afterwards. Calling it again \
            returns the same worktree.",
        "inputSchema": {"type": "object", "properties": {
            "name": {"type": "string", "description": "Branch name to use, if valid and free."}},
            "additionalProperties": false},
    })
}

fn exit_worktree_schema() -> Value {
    json!({
        "name": EXIT_WORKTREE_TOOL,
        "description": "Leave your worktree and go back to the clone root. `action` `remove` \
            (default) hands the worktree back to the pool, unless it holds uncommitted changes \
            or unpushed commits (it is then kept and the reason is returned); `keep` leaves it \
            assigned to your task for later. Returns where to work next (`cwd`).",
        "inputSchema": {"type": "object", "properties": {
            "action": {"type": "string", "enum": ["keep", "remove"]}},
            "additionalProperties": false},
    })
}

fn get_repo_rules_schema() -> Value {
    json!({
        "name": GET_REPO_RULES_TOOL,
        "description": "Read the user's rules for this repository (their instructions for every agent here, kept by orochi outside the repo; your system prompt has the version from session start). Returns `{text, revision}`.",
        "inputSchema": {"type": "object", "properties": {}}
    })
}

fn set_repo_rules_schema() -> Value {
    json!({
        "name": SET_REPO_RULES_TOOL,
        "description": "Replace the user's rules for this repository with `text` (whole Markdown text; empty removes them). Only when the user asks. Pass the `revision` from get_repo_rules; if the rules changed since, the write is refused and you must re-read. Applies to sessions started from now on.",
        "inputSchema": {"type": "object", "properties": {
            "text": {"type": "string", "description": "The complete new rules (not a diff)"},
            "revision": {"type": "string", "description": "The revision get_repo_rules returned"}
        }, "required": ["text", "revision"]}
    })
}

/// MCP tool name for picking the task's diff base branch (pre-allowed).
pub const SET_BASE_BRANCH_TOOL: &str = "set_base_branch";

fn set_base_branch_schema() -> Value {
    json!({
        "name": SET_BASE_BRANCH_TOOL,
        "description": "Set the branch this task's diff is measured against in the user's diff view. Call it when your work is stacked on another branch, or with no `branch` after rebasing back onto the default branch. Default: the PR's base, else the default branch.",
        "inputSchema": {"type": "object", "properties": {
            "branch": {"type": "string", "description": "A branch of origin (or a local one), e.g. `feature/parser`; omit to go back to the PR's base / the default branch"}
        }}
    })
}

/// MCP tool name for starting another task (asks permission).
pub const SPAWN_TASK_TOOL: &str = "spawn_task";

fn spawn_task_schema(models: Option<&Value>) -> Value {
    let (model_desc, effort_desc, efforts) = spawn_task_model_descriptions(models);
    json!({
        "name": SPAWN_TASK_TOOL,
        "description": "Start a separate orochi task (its own agent session, Claude or Codex depending on `model`) in this repository or another one orochi manages, with `prompt` as its first message. Not a subagent: it reports to the user, and its result does not come back from this call (message_task works both ways). With `child`, orochi tells you each time it stops, so never poll it: if you have more to do then (start the next one, check its work), end your turn with status `waiting` and its stop starts your next turn; after any other status you hear only with your next message. Use only when the user asks to hand off or split work; for research or results you need now, use a subagent. Make the prompt self-contained (goal, files, constraints, definition of done). It inherits your permission mode, is grouped under your task unless `child` is false, and needs the user's approval. Returns the new task's id, title and session name.",
        "inputSchema": {"type": "object", "properties": {
            "prompt": {"type": "string", "description": "The new task's first message: complete instructions, since it does not see this conversation"},
            "repo": {"type": "string", "description": "The repository to start it in: `owner/name`, its short name or its orochi repo id (default: this task's repository)"},
            "title": {"type": "string", "description": "Short title for the task list (default: generated from the prompt)"},
            "model": {"type": "string", "description": model_desc},
            "effort": {"type": "string", "enum": efforts, "description": effort_desc},
            "child": {"type": "boolean", "description": "Group the new task under yours in the task list (default true)"}
        }, "required": ["prompt"]}
    })
}

/// `spawn_task`'s `model` and `effort` descriptions, naming the models the daemon offers
/// (`models` = `POST /internal/models`) when it could be asked, and the efforts to allow:
/// claude's, plus any a codex model lists (`ultra`).
fn spawn_task_model_descriptions(models: Option<&Value>) -> (String, String, Vec<String>) {
    let str_of = |k: &str| {
        models
            .and_then(|m| m.get(k))
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .map(|v| format!("`{v}`"))
    };
    let default_model = str_of("default_model").unwrap_or_else(|| "the configured default".into());
    let default_effort =
        str_of("default_effort").unwrap_or_else(|| "the configured default".into());
    let list: Vec<orochi_core::ModelInfo> = models
        .and_then(|m| m.get("models"))
        .and_then(|l| serde_json::from_value(l.clone()).ok())
        .unwrap_or_default();
    let describe = |vendor: orochi_core::Vendor| {
        list.iter()
            .filter(|m| m.vendor == vendor)
            .map(|m| {
                let mut d = format!("`{}`", m.id);
                let mut about: Vec<String> = Vec::new();
                if let Some(target) = &m.alias_of {
                    about.push(format!("now `{target}`"));
                }
                if m.is_default {
                    about.push("Codex's default".into());
                }
                if let Some(desc) = &m.description {
                    about.push(desc.trim_end_matches('.').to_string());
                }
                // Claude models take every effort; name the efforts only where they differ.
                let efforts: Vec<&str> = m.efforts.iter().flatten().map(String::as_str).collect();
                if vendor == orochi_core::Vendor::OpenAi && !efforts.is_empty() {
                    let mut e = format!("efforts: {}", efforts.join(", "));
                    if let Some(d) = &m.default_effort {
                        e.push_str(&format!(", default {d}"));
                    }
                    about.push(e);
                }
                if !about.is_empty() {
                    d.push_str(&format!(" ({})", about.join("; ")));
                }
                d
            })
            .collect::<Vec<_>>()
            .join("; ")
    };
    let claude = describe(orochi_core::Vendor::Anthropic);
    let openai = describe(orochi_core::Vendor::OpenAi);
    let model =
        if list.is_empty() {
            format!(
                "Model for the new session: a Claude model (`sonnet`, `opus`, `claude-…`) or an \
             OpenAI model (`gpt-…`), which runs the task under Codex (default: {default_model}). \
             Use it to hand work to the other vendor."
            )
        } else {
            let mut d =
                format!(
            "Model for the new session (default: {default_model}). Claude models: {}. A full \
             `claude-…` id works too.",
            if claude.is_empty() { "none".into() } else { claude }
        );
            if openai.is_empty() {
                d.push_str(" No OpenAI models: Codex is not set up.");
            } else {
                d.push_str(&format!(
                " OpenAI models, which run the task under Codex: {openai}. Use them to hand work \
                 to the other vendor."
            ));
                if let Some(alias) = list.iter().find(|m| m.alias_of.is_some()) {
                    d.push_str(&format!(
                        " A family name such as `{}` always means that family's newest model.",
                        alias.id
                    ));
                }
            }
            d
        };
    let effort = if openai.is_empty() {
        format!("Reasoning effort (default: {default_effort})")
    } else {
        format!(
            "Reasoning effort (default: {default_effort}; for an OpenAI model with none \
             configured, the model's own default listed with it). An OpenAI model takes only \
             the efforts listed with it, a Claude model only low to max"
        )
    };
    let mut efforts: Vec<String> = orochi_core::settings::EFFORTS
        .iter()
        .map(|e| e.to_string())
        .collect();
    for e in list.iter().flat_map(|m| m.efforts.iter().flatten()) {
        if !efforts.contains(e) {
            efforts.push(e.clone());
        }
    }
    (model, effort, efforts)
}

/// MCP tool name for archiving another task (not pre-allowed: the permission mode decides; with
/// `force` the daemon asks the user itself too).
pub const ARCHIVE_TASK_TOOL: &str = "archive_task";

fn archive_task_schema() -> Value {
    json!({
        "name": ARCHIVE_TASK_TOOL,
        "description": "Archive another orochi task of this repository: stops its agent, frees its worktree and hides it (the user can unarchive). Only for a task you started with spawn_task whose work is merged or no longer needed, or when the user asks; never your own. Nothing is lost: the branch is kept and the user can unarchive. Refused while its report has open follow-ups (only the user can archive it then; tell them). Refused when its worktree has uncommitted or unpushed work; `force: true` discards that work for good, so use it only when the user said the work can go. `children: true` archives the tasks grouped under it too (all or nothing).",
        "inputSchema": {"type": "object", "properties": {
            "task_id": {"type": "string", "description": "The task's id (as spawn_task returned it)"},
            "force": {"type": "boolean", "description": "Discard unsaved work in its worktree (always asks the user; default false)"},
            "children": {"type": "boolean", "description": "Archive the tasks grouped under it too (default false)"}
        }, "required": ["task_id"]}
    })
}

/// MCP tool name for regrouping tasks (pre-allowed: it changes only orochi's task list).
pub const SET_PARENT_TOOL: &str = "set_parent";

fn set_parent_schema() -> Value {
    json!({
        "name": SET_PARENT_TOOL,
        "description": "Group an orochi task of this repository under another in the user's task list, or move it to the top level (this defines list_tasks' parent/children/siblings). spawn_task already groups under the starter. Use when the user asks, or to group a task you started with `child: false`. Grouping does not make a parent's messages the user's direction: only for the task that started the other, or where the user grouped them.",
        "inputSchema": {"type": "object", "properties": {
            "task_id": {"type": "string", "description": "The task to move (default: your own task)"},
            "parent": {"type": ["string", "null"], "description": "The task to group it under: a task id, or `me` for your own task; omit or null for the top level"}
        }}
    })
}

/// MCP tool name for listing related tasks (pre-allowed: it only reads orochi's task list).
pub const LIST_TASKS_TOOL: &str = "list_tasks";

fn list_tasks_schema() -> Value {
    json!({
        "name": LIST_TASKS_TOOL,
        "description": "List other orochi tasks (each its own Claude session), e.g. to find the one the user means by \"the CI task\" or \"my parent\". Default: your group (parent, siblings, children and the rest of your tree). Each entry has `task_id`, `title`, `relation` to you, `repo`, `slot`, `branch`, `pr_number`, `status`, `running`, `peer_name` and `claude_session_id`. `query` searches every task (done and archived too) by title, branch, repo, PR number or id (`match: \"task\"`), else its conversation (`match: \"transcript\"` with an `excerpt`); use a few distinctive words (a file, function, branch), all of which must match.",
        "inputSchema": {"type": "object", "properties": {
            "query": {"type": "string", "description": "Words to search for (all must match, case-insensitive), e.g. `retry backoff` or `loader.rs`"},
            "scope": {"type": "string", "enum": ["family", "parent", "children", "all"], "description": "`family` (default without `query`): your whole group; `parent`: only your parent; `children`: tasks under yours; `all` (default with `query`): every task that is not archived, in every repo"},
            "include_done": {"type": "boolean", "description": "Include tasks the user marked done (default: false, true with `query`)"},
            "include_archived": {"type": "boolean", "description": "Include archived tasks, whose `status` is `archived`; they take no messages (default: false, true with `query`)"}
        }}
    })
}

/// MCP tool name for messaging another task (not pre-allowed: it makes another agent act, so
/// the session's permission mode judges each call).
pub const MESSAGE_TASK_TOOL: &str = "message_task";

fn message_task_schema() -> Value {
    json!({
        "name": MESSAGE_TASK_TOOL,
        "description": "Message another orochi task's agent (find it with list_tasks), also to answer a `[from task …]` message that asks you something. Delivered even when that session is idle or stopped; the recipient sees your task id to reply to, and the user sees it in that task. Nothing comes back from this call; an answer arrives later as a message. Make it self-contained (they cannot see your conversation). Do not send acknowledgements or thanks: each message starts a turn over there.",
        "inputSchema": {"type": "object", "properties": {
            "task_id": {"type": "string", "description": "The task's id (from list_tasks or spawn_task), its peer_name, or `parent`"},
            "message": {"type": "string", "description": "The message, in plain words"}
        }, "required": ["task_id", "message"]}
    })
}

/// MCP tool name for answering a diff line comment (pre-allowed).
pub const COMMENT_REPLY_TOOL: &str = "comment_reply";

/// MCP tool name for the end-of-turn verdict (pre-allowed).
pub const SET_STATUS_TOOL: &str = "set_status";

/// MCP tool name for the PR's CI state (pre-allowed).
pub const CI_STATUS_TOOL: &str = "ci_status";

/// MCP tool name for the agent's task list (pre-allowed).
pub const TODO_WRITE_TOOL: &str = "todo_write";
/// MCP tool name for the task's report (pre-allowed: it writes only orochi's own state).
pub const REPORT_TOOL: &str = "report";

fn report_schema() -> Value {
    json!({
        "name": REPORT_TOOL,
        "description": "Record outcomes in this task's report, which the user reads in the Report tab instead of your transcript. Three kinds: `review`, one review finding and its outcome (`fixed`, `declined`, `proposed` or `assumed`); `decision`, a design choice of this effort (`settled`, `proposed` or `assumed`); `follow_up`, out-of-scope work you found (`open`). `proposed`: not done; leave that piece alone, keep working on the rest, and act on it only after the user answers. `assumed`: done on your best guess; the user should check it. If you cannot go on at all without an answer, ask with AskUserQuestion instead. Record each finding with its outcome after any review pass (yours, a subagent's, a reviewer's, CI's), and any design choice the user might disagree with, not only the big ones. Decide review findings yourself where you can. Be brief: the user skims this. The title is the gist in one line (under ~12 words). Add detail (1-2 sentences) only when the title is not enough. Group trivial findings into one item, e.g. \"Fixed 4 nits: naming, typos\". Do not restate the diff. The report only grows: update an item by its `id` (e.g. a proposed item once the user answered and you acted, or the same finding raised again) instead of adding a duplicate. Mark a replaced decision with `supersedes`. In a subtask, set `share_with_parent` on items that matter beyond it: decisions affecting the whole effort, follow-ups outside your scope, proposed or assumed items the parent should rule on. Messages name an item as `[r:<id>]`; that id is the item's `id` here. The user's answers arrive as a message starting `[report: responses from the user]`: act on them, then update the items. The user can also comment on an item: such a comment comes in a `Review comments on your changes` message as `[c:<comment id>] report item [r:<id>] \"<title>\"`; answer it with comment_reply like a diff comment, and update the item if you act on it. Call with no items to see the report.",
        "inputSchema": {"type": "object", "properties": {
            "items": {"type": "array", "description": "Items to add (no `id`) or update (with `id`)", "items": {
                "type": "object",
                "properties": {
                    "id": {"type": "string", "description": "Update this item of your report; only the fields given change"},
                    "kind": {"type": "string", "enum": ["review", "decision", "follow_up"], "description": "Required for a new item"},
                    "status": {"type": "string", "enum": ["fixed", "declined", "proposed", "assumed", "settled", "open", "done", "dismissed"], "description": "review: fixed|declined|proposed|assumed; decision: settled|proposed|assumed; follow_up: open|done|dismissed. Required for a new item"},
                    "title": {"type": "string", "description": "One line, at most 120 characters. Required for a new item"},
                    "detail": {"type": "string", "description": "Optional, at most 400 characters: why, or what you chose over what"},
                    "severity": {"type": "string", "enum": ["important", "minor"], "description": "review only"},
                    "refs": {"type": "array", "items": {"type": "string"}, "description": "Up to 5: path, path:line or path:start-end"},
                    "supersedes": {"type": "string", "description": "decision only: id of the decision this one replaces"},
                    "share_with_parent": {"type": "boolean", "description": "Also show it in the parent task's report (subtasks only)"}
                }
            }}
        }}
    })
}

fn deny(message: impl Into<String>) -> Value {
    json!({"behavior": "deny", "message": message.into()})
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn tool_schema() -> Value {
    json!({
        "name": "approve",
        "description": "Ask the orochi user to approve or deny a tool call.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "tool_name": {"type": "string", "description": "Name of the tool requesting permission"},
                "input": {"type": "object", "description": "The tool's input"},
                "tool_use_id": {"type": "string", "description": "The tool use id"}
            },
            "required": ["tool_name", "input"]
        }
    })
}

fn comment_reply_schema() -> Value {
    json!({
        "name": COMMENT_REPLY_TOOL,
        "description": "Reply to a comment from a user message starting `Review comments on your changes (N):`. Each `[c:<id>]` block is one comment, on diff lines (numbered as of the commit shown, so use `git show <commit>:<path>` if the file moved) or on a report item (`report item [r:<item id>]`, see the report tool). The reply shows under that comment in the diff view or the Report tab. `resolve: true` only when the comment asked for a change and you made it; questions and discussion stay open. Do not repeat the reply in the conversation; there mention only what threads do not carry (a summary, a question), if anything.",
        "inputSchema": {"type": "object", "properties": {
            "comment_id": {"type": "string", "description": "The id inside `[c:<id>]`"},
            "body": {"type": "string", "description": "Your reply (markdown)"},
            "resolve": {"type": "boolean", "description": "Also mark the thread resolved (default false). Only for a requested change you have made, never for a question you answered."}
        }, "required": ["comment_id", "body"]}
    })
}

fn ci_status_schema() -> Value {
    let max = crate::ci_status::MAX_WAIT.as_secs();
    json!({
        "name": CI_STATUS_TOOL,
        "description": format!("CI result of this task's PR. Call it right after every push to a PR (new PR or more commits), before you reply, with `sha` (your pushed HEAD), `wait_secs` (up to {max}) and `expect_checks`: it holds until checks settle and names the failures so you fix them in the same turn. Always pass `expect_checks` (the checks that gate the PR): right after a push CI may not have registered its checks yet, and without it a call sees \"no checks\" or a fast check's pass and returns as if CI were done. If it returns still pending, call again or end your turn as `waiting` (orochi messages you when CI finishes). If `interrupted`, the user sent a message: answer it, then call again. Without `wait_secs` it returns at once. Checks you did not name in `expect_checks` (a slow code scan) are not waited for once yours pass. Take the names from the CI config without calling the forge (GitHub Actions: each job's `name:`, else its id; matrix jobs as `name*`; skip jobs that will not run for this PR) or from an earlier call's `checks`. Needs the PR to exist. When this repo is a fork and the PR is in the upstream repo, pass `pr` the first time."),
        "inputSchema": {"type": "object", "properties": {
            "wait_secs": {"type": "integer", "minimum": 0, "maximum": max, "description": format!("How long to wait for CI to finish (default 0 = do not wait; at most {max})")},
            "sha": {"type": "string", "description": "The commit you pushed (full or abbreviated); results for any other head do not count as settled"},
            "expect_checks": {"type": "array", "items": {"type": "string"}, "description": "Check names that must exist before a pass counts (pass them on every call; without them a call made before CI starts looks finished); once all of them pass, other checks still running are not waited for (case-insensitive; a trailing `*` matches a prefix, e.g. `test*` for a matrix job). A failed check, named or not, still settles at once"},
            "pr": {"type": "string", "description": "The PR, as its URL or `owner/repo#number`, when it is not in this task's own repo: one opened from this fork to its upstream (default: this task's PR)"}
        }}
    })
}

fn todo_write_schema() -> Value {
    json!({
        "name": TODO_WRITE_TOOL,
        "description": "Keep the task list for the current work (the user sees it beside the conversation); use it for three or more steps or several requests, not for one quick change, and never keep the list in a file instead. Each call replaces the whole list. Keep exactly one item `in_progress`; mark items `completed` as soon as each is done. An all-completed or empty list clears it.",
        "inputSchema": {"type": "object", "properties": {
            "todos": {"type": "array", "description": "The whole list, in order", "items": {
                "type": "object",
                "properties": {
                    "content": {"type": "string", "description": "The step, imperative (\"Run the tests\")"},
                    "activeForm": {"type": "string", "description": "Shown while in progress, present continuous (\"Running the tests\")"},
                    "status": {"type": "string", "enum": ["pending", "in_progress", "completed"]}
                },
                "required": ["content", "status"]
            }}
        }, "required": ["todos"]}
    })
}

/// Check a `todo_write` call; `Ok` is the text the agent gets back.
pub fn todo_write(args: &Value) -> Result<String, String> {
    let todos = args
        .get("todos")
        .and_then(Value::as_array)
        .ok_or("`todos` must be an array")?;
    let mut done = 0;
    let mut active = 0;
    for (i, t) in todos.iter().enumerate() {
        let content = t.get("content").and_then(Value::as_str).unwrap_or("");
        if content.trim().is_empty() {
            return Err(format!("item {}: `content` is required", i + 1));
        }
        match t.get("status").and_then(Value::as_str) {
            Some("completed") => done += 1,
            Some("in_progress") => active += 1,
            Some("pending") => {}
            _ => {
                return Err(format!(
                    "item {}: `status` must be pending, in_progress or completed",
                    i + 1
                ))
            }
        }
    }
    if todos.is_empty() || done == todos.len() {
        return Ok("Task list cleared.".to_string());
    }
    let mut text = format!(
        "Task list updated ({done} of {} done). Keep it current as you work.",
        todos.len()
    );
    if active > 1 {
        text.push_str(" Note: more than one item is in_progress; keep exactly one.");
    }
    Ok(text)
}

/// Handle one JSON-RPC message. `None` for notifications (and anything without an id).
pub async fn handle_message(msg: &Value, approver: &dyn Approver) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let id = match id {
        Some(id) if !id.is_null() => id,
        _ => return None, // notification (e.g. notifications/initialized) or response
    };
    let result = match method {
        "initialize" => {
            let proto = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_PROTOCOL);
            json!({
                "protocolVersion": proto,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "orochi", "version": env!("CARGO_PKG_VERSION")},
            })
        }
        "ping" => json!({}),
        "tools/list" => {
            let mut tools = vec![tool_schema()];
            tools.push(comment_reply_schema());
            tools.push(ci_status_schema());
            tools.push(todo_write_schema());
            tools.push(report_schema());
            tools.push(set_base_branch_schema());
            tools.push(get_repo_rules_schema());
            tools.push(set_repo_rules_schema());
            tools.push(spawn_task_schema(approver.models().await.as_ref()));
            tools.push(archive_task_schema());
            tools.push(set_parent_schema());
            tools.push(list_tasks_schema());
            tools.push(message_task_schema());
            if approver.worktree_tools() {
                tools.push(enter_worktree_schema());
                tools.push(exit_worktree_schema());
            }
            json!({ "tools": tools })
        }
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            if name == COMMENT_REPLY_TOOL {
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let result = match approver.comment_reply(args).await {
                    Ok(v) => json!({"content": [{"type": "text", "text": v.to_string()}]}),
                    Err(e) => json!({"isError": true,
                        "content": [{"type": "text", "text": format!("reply not created: {e}")}]}),
                };
                return Some(json!({"jsonrpc": "2.0", "id": id, "result": result}));
            }
            if name == ENTER_WORKTREE_TOOL || name == EXIT_WORKTREE_TOOL {
                let args = params
                    .get("arguments")
                    .cloned()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                let res = if !approver.worktree_tools() {
                    Err("not available in this session (Claude has EnterWorktree)".to_string())
                } else if name == ENTER_WORKTREE_TOOL {
                    approver.enter_worktree(args).await
                } else {
                    approver.exit_worktree(args).await
                };
                let result = match res {
                    Ok(v) => {
                        let text =
                            serde_json::to_string_pretty(&v).unwrap_or_else(|_| v.to_string());
                        json!({"content": [{"type": "text", "text": text}]})
                    }
                    Err(e) => json!({"isError": true,
                        "content": [{"type": "text", "text": format!("{name}: {e}")}]}),
                };
                return Some(json!({"jsonrpc": "2.0", "id": id, "result": result}));
            }
            if name == CI_STATUS_TOOL {
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let result = match approver.ci_status(args).await {
                    Ok(v) => {
                        let text =
                            serde_json::to_string_pretty(&v).unwrap_or_else(|_| v.to_string());
                        json!({"content": [{"type": "text", "text": text}]})
                    }
                    Err(e) => json!({"isError": true,
                        "content": [{"type": "text", "text": format!("no CI status: {e}")}]}),
                };
                return Some(json!({"jsonrpc": "2.0", "id": id, "result": result}));
            }
            if name == SET_BASE_BRANCH_TOOL {
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let result = match approver.set_base_branch(args).await {
                    Ok(v) => {
                        let text = v
                            .get("message")
                            .and_then(Value::as_str)
                            .map_or_else(|| v.to_string(), str::to_string);
                        json!({"content": [{"type": "text", "text": text}]})
                    }
                    Err(e) => json!({"isError": true,
                        "content": [{"type": "text", "text": format!("base branch not changed: {e}")}]}),
                };
                return Some(json!({"jsonrpc": "2.0", "id": id, "result": result}));
            }
            if name == GET_REPO_RULES_TOOL || name == SET_REPO_RULES_TOOL {
                let mut args = params
                    .get("arguments")
                    .cloned()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                if name == GET_REPO_RULES_TOOL {
                    args = json!({});
                }
                let missing_text = name == SET_REPO_RULES_TOOL
                    && args.get("text").and_then(Value::as_str).is_none();
                let res = if missing_text {
                    Err("`text` (the complete new rules) is required".to_string())
                } else {
                    approver.repo_rules(args).await
                };
                let result = match res {
                    Ok(v) => {
                        let text =
                            serde_json::to_string_pretty(&v).unwrap_or_else(|_| v.to_string());
                        json!({"content": [{"type": "text", "text": text}]})
                    }
                    Err(e) => json!({"isError": true,
                        "content": [{"type": "text", "text": format!("repo rules: {e}")}]}),
                };
                return Some(json!({"jsonrpc": "2.0", "id": id, "result": result}));
            }
            if name == SPAWN_TASK_TOOL {
                let args = params
                    .get("arguments")
                    .cloned()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                let has_prompt = args
                    .get("prompt")
                    .and_then(Value::as_str)
                    .is_some_and(|p| !p.trim().is_empty());
                let res = if has_prompt {
                    approver.spawn_task(args).await
                } else {
                    Err("`prompt` (the new task's first message) is required".to_string())
                };
                let result = match res {
                    Ok(v) => {
                        let text =
                            serde_json::to_string_pretty(&v).unwrap_or_else(|_| v.to_string());
                        json!({"content": [{"type": "text", "text": text}]})
                    }
                    Err(e) => json!({"isError": true,
                        "content": [{"type": "text", "text": format!("task not started: {e}")}]}),
                };
                return Some(json!({"jsonrpc": "2.0", "id": id, "result": result}));
            }
            if name == ARCHIVE_TASK_TOOL {
                let args = params
                    .get("arguments")
                    .cloned()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                let has_id = args
                    .get("task_id")
                    .and_then(Value::as_str)
                    .is_some_and(|t| !t.trim().is_empty());
                let res = if has_id {
                    approver.archive_task(args).await
                } else {
                    Err("`task_id` is required".to_string())
                };
                let result = match res {
                    Ok(v) => {
                        let text = v
                            .get("message")
                            .and_then(Value::as_str)
                            .map_or_else(|| v.to_string(), str::to_string);
                        json!({"content": [{"type": "text", "text": text}]})
                    }
                    Err(e) => json!({"isError": true,
                        "content": [{"type": "text", "text": format!("task not archived: {e}")}]}),
                };
                return Some(json!({"jsonrpc": "2.0", "id": id, "result": result}));
            }
            if name == SET_PARENT_TOOL {
                let args = params
                    .get("arguments")
                    .cloned()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                let result = match approver.set_parent(args).await {
                    Ok(v) => {
                        let text = v
                            .get("message")
                            .and_then(Value::as_str)
                            .map_or_else(|| v.to_string(), str::to_string);
                        json!({"content": [{"type": "text", "text": text}]})
                    }
                    Err(e) => json!({"isError": true,
                        "content": [{"type": "text", "text": format!("task not moved: {e}")}]}),
                };
                return Some(json!({"jsonrpc": "2.0", "id": id, "result": result}));
            }
            if name == LIST_TASKS_TOOL || name == MESSAGE_TASK_TOOL {
                let args = params
                    .get("arguments")
                    .cloned()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                let result = if name == LIST_TASKS_TOOL {
                    match approver.list_tasks(args).await {
                        // The whole listing: the agent picks fields out of it.
                        Ok(v) => json!({"content": [{"type": "text", "text": v.to_string()}]}),
                        Err(e) => json!({"isError": true,
                            "content": [{"type": "text", "text": format!("tasks not listed: {e}")}]}),
                    }
                } else {
                    match approver.message_task(args).await {
                        Ok(v) => {
                            let text = v
                                .get("message")
                                .and_then(Value::as_str)
                                .map_or_else(|| v.to_string(), str::to_string);
                            json!({"content": [{"type": "text", "text": text}]})
                        }
                        Err(e) => json!({"isError": true,
                            "content": [{"type": "text", "text": format!("message not sent: {e}")}]}),
                    }
                };
                return Some(json!({"jsonrpc": "2.0", "id": id, "result": result}));
            }
            if name == REPORT_TOOL {
                let args = params
                    .get("arguments")
                    .cloned()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                let result = match approver.report(args).await {
                    Ok(v) => {
                        let msg = v.get("message").and_then(Value::as_str).unwrap_or("");
                        let ids: Vec<String> = v
                            .get("items")
                            .and_then(Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .map(|i| {
                                        format!(
                                            "- {} {} {}: {}",
                                            i["id"].as_str().unwrap_or(""),
                                            i["kind"].as_str().unwrap_or(""),
                                            i["status"].as_str().unwrap_or(""),
                                            i["title"].as_str().unwrap_or("")
                                        )
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        let text = if ids.is_empty() {
                            msg.to_string()
                        } else {
                            format!("{msg}\n{}", ids.join("\n"))
                        };
                        json!({"content": [{"type": "text", "text": text}]})
                    }
                    Err(e) => json!({"isError": true,
                        "content": [{"type": "text", "text": format!("report not updated: {e}")}]}),
                };
                return Some(json!({"jsonrpc": "2.0", "id": id, "result": result}));
            }
            if name == TODO_WRITE_TOOL {
                let args = params.get("arguments").cloned().unwrap_or(Value::Null);
                let result = match todo_write(&args) {
                    Ok(text) => json!({"content": [{"type": "text", "text": text}]}),
                    Err(e) => json!({"isError": true,
                        "content": [{"type": "text", "text": format!("task list not updated: {e}")}]}),
                };
                return Some(json!({"jsonrpc": "2.0", "id": id, "result": result}));
            }
            if name == SET_STATUS_TOOL {
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let result = match approver.set_status(args).await {
                    Ok(v) => {
                        let text = v
                            .get("message")
                            .and_then(Value::as_str)
                            .map_or_else(|| v.to_string(), str::to_string);
                        json!({"content": [{"type": "text", "text": text}]})
                    }
                    Err(e) => json!({"isError": true,
                        "content": [{"type": "text", "text": format!("status not recorded: {e}")}]}),
                };
                return Some(json!({"jsonrpc": "2.0", "id": id, "result": result}));
            }
            if name != "approve" {
                return Some(rpc_error(id, -32602, "unknown tool"));
            }
            let mut args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if args.get("tool_use_id").is_none() {
                if let Some(t) = params.pointer("/_meta/claudecode~1toolUseId") {
                    if let Some(o) = args.as_object_mut() {
                        o.insert("tool_use_id".into(), t.clone());
                    }
                }
            }
            let decision = match approver.approve(args).await {
                Ok(v) => v,
                // Fail closed: never leave the agent hanging or silently allowed.
                Err(e) => deny(format!("orochi approval failed: {e}")),
            };
            json!({"content": [{"type": "text", "text": decision.to_string()}]})
        }
        _ => return Some(rpc_error(id, -32601, "method not found")),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

/// Forwards to the daemon over HTTP with no timeout (the user may take hours).
pub struct HttpApprover {
    client: reqwest::Client,
    url: String,
    token: String,
    /// Re-read before each request when set, so a token the daemon rotated (its file looked
    /// exposed) is picked up by a long-lived `mcp-approve` without a restart.
    token_file: Option<std::path::PathBuf>,
    session_id: String,
    worktree_tools: bool,
    /// How long a connection the daemon refuses is retried ([`CONNECT_RETRY_FOR`]).
    connect_retry: std::time::Duration,
}

impl HttpApprover {
    /// Reads the token from `token_file` now and before every request.
    pub fn from_token_file(daemon_url: &str, token_file: &Path, session_id: String) -> Self {
        let mut a = Self::new(daemon_url, read_token_file(token_file), session_id);
        a.token_file = Some(token_file.to_path_buf());
        a
    }

    fn token(&self) -> String {
        match &self.token_file {
            Some(p) => read_token_file(p),
            None => self.token.clone(),
        }
    }

    pub fn new(daemon_url: &str, token: String, session_id: String) -> Self {
        Self {
            client: reqwest::Client::builder()
                .tcp_keepalive(Some(std::time::Duration::from_secs(30)))
                .build()
                .unwrap_or_default(),
            url: format!("{}/internal/permissions", daemon_url.trim_end_matches('/')),
            token,
            token_file: None,
            session_id,
            worktree_tools: false,
            connect_retry: CONNECT_RETRY_FOR,
        }
    }

    /// Retry a refused connection for `d` instead of [`CONNECT_RETRY_FOR`].
    pub fn with_connect_retry(mut self, d: std::time::Duration) -> Self {
        self.connect_retry = d;
        self
    }

    /// Offer `enter_worktree` / `exit_worktree` (Codex sessions).
    pub fn with_worktree_tools(mut self, on: bool) -> Self {
        self.worktree_tools = on;
        self
    }
}

fn read_token_file(p: &Path) -> String {
    std::fs::read_to_string(p)
        .map(|t| t.trim().to_string())
        .unwrap_or_default()
}

#[async_trait]
impl Approver for HttpApprover {
    async fn approve(&self, args: Value) -> Result<Value, String> {
        let body = json!({
            "session_id": self.session_id,
            "tool_name": args.get("tool_name").cloned().unwrap_or(Value::Null),
            "input": args.get("input").cloned().unwrap_or_else(|| json!({})),
            "tool_use_id": args.get("tool_use_id").cloned().unwrap_or(Value::Null),
        });
        let resp = self
            .client
            .post(&self.url)
            .bearer_auth(self.token())
            .json(&body)
            .send()
            .await
            .map_err(|e| request_error(&e, &self.url, None))?;
        let status = resp.status();
        let v: Value = resp
            .json()
            .await
            .map_err(|e| format!("bad daemon response: {e}"))?;
        if !status.is_success() {
            let m = v
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("request failed");
            return Err(format!("{status}: {m}"));
        }
        Ok(v)
    }

    fn worktree_tools(&self) -> bool {
        self.worktree_tools
    }

    async fn enter_worktree(&self, args: Value) -> Result<Value, String> {
        let mut body = args.as_object().cloned().unwrap_or_default();
        body.insert("session_id".into(), json!(self.session_id));
        // Creating a worktree can mean a first checkout of a big repo.
        self.post_internal_for(
            "/internal/worktree-tool/enter",
            Value::Object(body),
            std::time::Duration::from_secs(600),
        )
        .await
    }

    async fn exit_worktree(&self, args: Value) -> Result<Value, String> {
        let mut body = args.as_object().cloned().unwrap_or_default();
        body.insert("session_id".into(), json!(self.session_id));
        self.post_internal("/internal/worktree-tool/exit", Value::Object(body))
            .await
    }

    async fn comment_reply(&self, args: Value) -> Result<Value, String> {
        let mut body = match args {
            Value::Object(o) => o,
            _ => return Err("arguments must be an object".into()),
        };
        body.insert("session_id".into(), json!(self.session_id));
        self.post_internal("/internal/comment-reply", Value::Object(body))
            .await
    }

    async fn report(&self, args: Value) -> Result<Value, String> {
        let mut body = match args {
            Value::Object(o) => o,
            _ => return Err("arguments must be an object".into()),
        };
        body.insert("session_id".into(), json!(self.session_id));
        self.post_internal("/internal/report", Value::Object(body))
            .await
    }

    async fn set_status(&self, args: Value) -> Result<Value, String> {
        let mut body = match args {
            Value::Object(o) => o,
            _ => return Err("arguments must be an object".into()),
        };
        // Fail early with a message the model can act on (the daemon checks again).
        let ok = body
            .get("status")
            .and_then(Value::as_str)
            .is_some_and(|s| orochi_core::AgentStatus::parse(s.trim()).is_some());
        if !ok {
            return Err("status must be one of needs_input, done, idle, blocked, waiting".into());
        }
        body.insert("session_id".into(), json!(self.session_id));
        self.post_internal("/internal/status", Value::Object(body))
            .await
    }

    async fn ci_status(&self, args: Value) -> Result<Value, String> {
        let mut body = match args {
            Value::Null => serde_json::Map::new(),
            Value::Object(o) => o,
            _ => return Err("arguments must be an object".into()),
        };
        let wait = body
            .get("wait_secs")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(crate::ci_status::MAX_WAIT.as_secs());
        body.insert("wait_secs".into(), json!(wait));
        body.insert("session_id".into(), json!(self.session_id));
        // The daemon holds the request for up to `wait` seconds.
        self.post_internal_for(
            "/internal/ci-status",
            Value::Object(body),
            std::time::Duration::from_secs(wait + 30),
        )
        .await
    }

    async fn set_base_branch(&self, args: Value) -> Result<Value, String> {
        let mut body = match args {
            Value::Null => serde_json::Map::new(),
            Value::Object(o) => o,
            _ => return Err("arguments must be an object".into()),
        };
        body.insert("session_id".into(), json!(self.session_id));
        self.post_internal("/internal/base-branch", Value::Object(body))
            .await
    }

    async fn repo_rules(&self, args: Value) -> Result<Value, String> {
        let mut body = match args {
            Value::Null => serde_json::Map::new(),
            Value::Object(o) => o,
            _ => return Err("arguments must be an object".into()),
        };
        body.insert("session_id".into(), json!(self.session_id));
        self.post_internal("/internal/repo-rules", Value::Object(body))
            .await
    }

    async fn spawn_task(&self, args: Value) -> Result<Value, String> {
        let mut body = match args {
            Value::Object(o) => o,
            _ => return Err("arguments must be an object".into()),
        };
        body.insert("session_id".into(), json!(self.session_id));
        self.post_internal("/internal/spawn-task", Value::Object(body))
            .await
    }

    async fn models(&self) -> Option<Value> {
        // Asked at every `tools/list`, so the schema follows codex's list; short timeout,
        // since the session waits for its tools.
        let body = json!({"session_id": self.session_id});
        match self
            .post_internal_for("/internal/models", body, std::time::Duration::from_secs(5))
            .await
        {
            Ok(v) => Some(v),
            Err(e) => {
                tracing::warn!(error = %e, "listing models for spawn_task failed");
                None
            }
        }
    }

    async fn archive_task(&self, args: Value) -> Result<Value, String> {
        let mut body = match args {
            Value::Object(o) => o,
            _ => return Err("arguments must be an object".into()),
        };
        body.insert("session_id".into(), json!(self.session_id));
        // The daemon holds the request until the user approves, which may take hours.
        self.post_internal_for(
            "/internal/archive-task",
            Value::Object(body),
            std::time::Duration::from_secs(7 * 24 * 3600),
        )
        .await
    }

    async fn set_parent(&self, args: Value) -> Result<Value, String> {
        let mut body = match args {
            Value::Object(o) => o,
            _ => return Err("arguments must be an object".into()),
        };
        body.insert("session_id".into(), json!(self.session_id));
        self.post_internal("/internal/set-parent", Value::Object(body))
            .await
    }

    async fn list_tasks(&self, args: Value) -> Result<Value, String> {
        let mut body = match args {
            Value::Object(o) => o,
            _ => return Err("arguments must be an object".into()),
        };
        body.insert("session_id".into(), json!(self.session_id));
        self.post_internal("/internal/list-tasks", Value::Object(body))
            .await
    }

    async fn message_task(&self, args: Value) -> Result<Value, String> {
        let mut body = match args {
            Value::Object(o) => o,
            _ => return Err("arguments must be an object".into()),
        };
        body.insert("session_id".into(), json!(self.session_id));
        // Delivery can wait for the recipient's session to start (a resume).
        self.post_internal_for(
            "/internal/message-task",
            Value::Object(body),
            MESSAGE_TASK_WAIT,
        )
        .await
    }
}

impl HttpApprover {
    /// Short POST to another `/internal/*` endpoint of the same daemon.
    async fn post_internal(&self, path: &str, body: Value) -> Result<Value, String> {
        self.post_internal_for(path, body, std::time::Duration::from_secs(30))
            .await
    }

    async fn post_internal_for(
        &self,
        path: &str,
        body: Value,
        timeout: std::time::Duration,
    ) -> Result<Value, String> {
        // A refused connection never reached the daemon, so it is safe to try again: the
        // daemon may be restarting. (The token is read again each time; a restart can issue a
        // new one.)
        let url = self.url.replace("/internal/permissions", path);
        let mut backoff = std::time::Duration::from_millis(250);
        let give_up = std::time::Instant::now() + self.connect_retry;
        let resp = loop {
            let r = self
                .client
                .post(&url)
                .bearer_auth(self.token())
                .timeout(timeout)
                .json(&body)
                .send()
                .await;
            match r {
                Err(e) if e.is_connect() && std::time::Instant::now() + backoff < give_up => {
                    tracing::debug!(error = %e, "daemon not reachable; retrying");
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(std::time::Duration::from_secs(4));
                }
                r => break r.map_err(|e| request_error(&e, &self.url, Some(timeout)))?,
            }
        };
        let status = resp.status();
        let v: Value = resp
            .json()
            .await
            .map_err(|e| format!("bad daemon response: {e}"))?;
        if !status.is_success() {
            let m = v
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("request failed");
            return Err(format!("{status}: {m}"));
        }
        Ok(v)
    }
}

/// How long a call to the daemon keeps retrying a connection it cannot make (the daemon is
/// restarting) before reporting it unreachable.
const CONNECT_RETRY_FOR: std::time::Duration = std::time::Duration::from_secs(30);

/// How long `message_task` waits for the daemon: delivering may first resume the recipient's
/// session. The daemon finishes the delivery even if this call gives up.
const MESSAGE_TASK_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

/// What a failed request to the daemon says: a timeout (the daemon got the request and may
/// still act on it) reads differently from a connection that could not be made at all.
/// reqwest's own text ("error sending request for url ...") hides which one it was.
fn request_error(e: &reqwest::Error, url: &str, timeout: Option<std::time::Duration>) -> String {
    let mut causes = Vec::new();
    let mut src = std::error::Error::source(e);
    while let Some(c) = src {
        causes.push(c.to_string());
        src = c.source();
    }
    let detail = if causes.is_empty() {
        e.to_string()
    } else {
        causes.join(": ")
    };
    let base = url.split("/internal/").next().unwrap_or(url);
    if e.is_timeout() {
        let secs = timeout
            .map(|t| format!(" within {t:?}"))
            .unwrap_or_default();
        format!(
            "the orochi daemon did not answer{secs} (it may be busy or restarting); the request \
             may still complete, so check before repeating it"
        )
    } else if e.is_connect() {
        format!("daemon unreachable at {base} (not running or restarting?): {detail}")
    } else {
        format!("request to the orochi daemon at {base} failed: {detail}")
    }
}

/// How often a long call (a permission or question waiting on me, `ci_status` waiting on CI)
/// reports progress, so Claude's MCP idle timeout never fires while it waits.
const PROGRESS_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

/// Run `fut`, sending a `notifications/progress` for `token` every `every` until it finishes.
async fn with_progress<F: std::future::Future>(
    fut: F,
    token: Value,
    every: std::time::Duration,
    send: impl Fn(Value),
) -> F::Output {
    tokio::pin!(fut);
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
    let mut n: u64 = 0;
    loop {
        tokio::select! {
            out = &mut fut => return out,
            _ = tick.tick() => {
                n += 1;
                send(json!({"jsonrpc": "2.0", "method": "notifications/progress",
                    "params": {"progressToken": token, "progress": n,
                        "message": "waiting (a permission, a question or CI)"}}));
            }
        }
    }
}

/// Serve MCP on stdin/stdout until stdin closes.
pub async fn serve_stdio(approver: Arc<dyn Approver>) -> std::io::Result<()> {
    let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(line) = out_rx.recv().await {
            if stdout.write_all(line.as_bytes()).await.is_err()
                || stdout.write_all(b"\n").await.is_err()
                || stdout.flush().await.is_err()
            {
                break;
            }
        }
    });
    // In-flight `ci_status` calls by request id: the client cancels one (interrupt, new turn)
    // with `notifications/cancelled`, which must end the daemon's long wait too.
    let cancellable: Arc<
        std::sync::Mutex<std::collections::HashMap<String, tokio::task::AbortHandle>>,
    > = Default::default();
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(m) => m,
            Err(e) => {
                let err = rpc_error(Value::Null, -32700, &format!("parse error: {e}"));
                let _ = out_tx.send(err.to_string());
                continue;
            }
        };
        if msg.get("method").and_then(Value::as_str) == Some("notifications/cancelled") {
            if let Some(id) = msg.pointer("/params/requestId") {
                let handle = cancellable
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id.to_string());
                if let Some(h) = handle {
                    // Dropping the pending HTTP request closes it; the daemon ends the wait.
                    h.abort();
                }
            }
            continue;
        }
        let ci = msg.get("method").and_then(Value::as_str) == Some("tools/call")
            && msg.pointer("/params/name").and_then(Value::as_str) == Some(CI_STATUS_TOOL);
        let rid = msg.get("id").map(Value::to_string);
        // Each call on its own task: approvals block for a long time and may run in parallel.
        let (approver, out_tx, map) = (approver.clone(), out_tx.clone(), cancellable.clone());
        let key = rid.clone();
        let task = tokio::spawn(async move {
            let fut = handle_message(&msg, approver.as_ref());
            let resp = match msg.pointer("/params/_meta/progressToken") {
                Some(token) => {
                    let tx = out_tx.clone();
                    with_progress(fut, token.clone(), PROGRESS_EVERY, move |n| {
                        let _ = tx.send(n.to_string());
                    })
                    .await
                }
                None => fut.await,
            };
            if let Some(resp) = resp {
                let _ = out_tx.send(resp.to_string());
            }
            if let Some(k) = key {
                map.lock().unwrap_or_else(|e| e.into_inner()).remove(&k);
            }
        });
        if let (true, Some(k)) = (ci, rid) {
            cancellable
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(k, task.abort_handle());
        }
    }
    drop(out_tx);
    writer.abort();
    Ok(())
}

/// Entry point for `orochi mcp-approve`.
pub async fn mcp_approve(
    session: String,
    daemon_url: String,
    token_file: &Path,
    worktree_tools: bool,
) -> anyhow::Result<()> {
    serve_stdio(Arc::new(
        HttpApprover::from_token_file(&daemon_url, token_file, session)
            .with_worktree_tools(worktree_tools),
    ))
    .await?;
    Ok(())
}

/// Translate the daemon's permission answer into the JSON a `PermissionRequest` hook prints.
/// Fails closed: any error becomes a deny.
pub fn hook_permission_output(answer: Result<Value, String>) -> Value {
    let decision = match answer {
        // The daemon echoes the input back unchanged; a bare allow keeps the hook contract
        // minimal. Answered questions carry their answers.
        Ok(v) if v["behavior"] == "allow" && v["updatedInput"].get("answers").is_some() => {
            json!({"behavior": "allow", "updatedInput": v["updatedInput"]})
        }
        Ok(v) if v["behavior"] == "allow" => json!({"behavior": "allow"}),
        Ok(v) => json!({
            "behavior": "deny",
            "message": v["message"].as_str().unwrap_or("denied"),
        }),
        Err(e) => {
            json!({"behavior": "deny", "message": format!("orochi approval unavailable: {e}")})
        }
    };
    json!({"hookSpecificOutput": {"hookEventName": "PermissionRequest", "decision": decision}})
}

/// Entry point for `orochi hook-permission`: the `PermissionRequest` hook of interactive
/// (`claude-tmux`) sessions, where `--permission-prompt-tool` does not apply. Reads the hook
/// input from stdin, asks the daemon (long-poll) and prints the hook decision JSON.
pub async fn hook_permission(
    session: String,
    daemon_url: String,
    token_file: &Path,
) -> anyhow::Result<()> {
    use tokio::io::AsyncReadExt;
    let mut raw = String::new();
    tokio::io::stdin().read_to_string(&mut raw).await?;
    let hook: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    let approver = HttpApprover::from_token_file(&daemon_url, token_file, session);
    let answer = if hook["tool_name"].is_string() {
        approver
            .approve(json!({
                "tool_name": hook["tool_name"],
                "input": hook.get("tool_input").cloned().unwrap_or_else(|| json!({})),
            }))
            .await
    } else {
        Err("hook input has no tool_name".into())
    };
    println!("{}", hook_permission_output(answer));
    Ok(())
}

/// What `orochi hook-worktree` prints for Claude Code's `WorktreeCreate` hook: the absolute path
/// of the worktree on stdout, one line, nothing else. `Err` becomes stderr + exit 1 (Claude
/// then reports the hook failure to the model).
pub fn worktree_create_output(answer: Result<Value, String>) -> Result<String, String> {
    let v = answer?;
    match v["path"].as_str() {
        Some(p) if p.starts_with('/') => Ok(p.to_string()),
        _ => Err("the daemon returned no worktree path".into()),
    }
}

/// Entry point for `orochi hook-worktree create|remove`: the `WorktreeCreate` / `WorktreeRemove`
/// hooks installed in each clone's `.claude/settings.local.json` (stdin: Claude's hook JSON).
/// `session` is orochi's session id (`OROCHI_SESSION_ID`, set for sessions orochi started): the
/// call then carries that session's agent token, `<run_dir>/<session>.token`. Without it the run
/// is a plain `claude` session, which Claude's own session id + cwd identify, and the call goes
/// token-free over the daemon's Unix `socket` as the user (`Local`).
///
/// `create` returns the path to print. It is never refused: daemon calls are retried, and if
/// the daemon still cannot help, a worktree is created locally with `git worktree add` so the
/// agent can carry on. `remove` never fails either (a release problem only keeps the slot).
pub async fn hook_worktree(
    action: &str,
    session: Option<String>,
    daemon_url: String,
    run_dir: &Path,
    socket: &Path,
) -> Result<String, String> {
    use tokio::io::AsyncReadExt;
    let mut raw = String::new();
    // A missing stdin is not fatal: Claude always sends one, tests may not.
    let _ = tokio::io::stdin().read_to_string(&mut raw).await;
    let hook: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
    let session = session.filter(|s| !s.is_empty());
    let token = session
        .as_ref()
        .map(|s| read_token_file(&run_dir.join(format!("{s}.token"))));
    let cwd = hook["cwd"]
        .as_str()
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::current_dir().ok());
    let (endpoint, body) = match action {
        "create" => (
            "enter-worktree",
            json!({"session_id": session, "claude_session_id": hook["session_id"],
                   "cwd": cwd, "name": hook["name"]}),
        ),
        "remove" => (
            "exit-worktree",
            json!({"session_id": session, "claude_session_id": hook["session_id"],
                   "path": hook["worktree_path"]}),
        ),
        other => return Err(format!("unknown action {other:?} (create or remove)")),
    };
    let url = format!("{}/internal/{endpoint}", daemon_url.trim_end_matches('/'));
    let mut answer = Err(String::new());
    for attempt in 0..3u64 {
        if attempt > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(400 * attempt)).await;
        }
        answer = match &token {
            Some(t) => post_json(&url, t, &body).await,
            None => post_unix(socket, &format!("/internal/{endpoint}"), &body).await,
        };
        match &answer {
            Ok(_) => break,
            Err(e) => eprintln!("orochi: {endpoint} attempt {} failed: {e}", attempt + 1),
        }
    }
    if action == "remove" {
        if let Err(e) = answer {
            eprintln!("orochi: could not release the worktree ({e}); it stays as it is");
        }
        return Ok(String::new());
    }
    match worktree_create_output(answer) {
        Ok(p) => Ok(p),
        Err(e) => {
            eprintln!(
                "orochi: the daemon could not provide a worktree ({e}); creating one locally"
            );
            let cwd = cwd.ok_or_else(|| format!("{e}; and no working directory"))?;
            local_worktree(&cwd, hook["name"].as_str())
                .await
                .map_err(|e2| format!("{e}; local fallback failed: {e2}"))
        }
    }
}

/// Last resort for `WorktreeCreate`: `git worktree add -b <name>` next to the clone (under
/// `<root>/wt/` for an orochi clone, else `<toplevel>/.claude/worktrees/`). Returns the path.
async fn local_worktree(cwd: &Path, name: Option<&str>) -> Result<String, String> {
    async fn git(cwd: &Path, args: &[&str]) -> Result<String, String> {
        let out = tokio::process::Command::new("git")
            .args(orochi_git::SAFE_GIT_ARGS)
            .arg("-C")
            .arg(cwd)
            .args(args)
            .output()
            .await
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
    let slug: String = name
        .unwrap_or("worktree")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let leaf = format!("{}-{stamp}", slug.trim_matches('-'));
    let common = git(
        cwd,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await?;
    let common = std::path::PathBuf::from(common);
    let dir = match common.parent() {
        Some(root) if root.join("wt").is_dir() => root.join("wt"),
        _ => {
            let top = git(cwd, &["rev-parse", "--show-toplevel"]).await?;
            std::path::PathBuf::from(top)
                .join(".claude")
                .join("worktrees")
        }
    };
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("adhoc-{leaf}"));
    let p = path.to_string_lossy().into_owned();
    git(cwd, &["worktree", "add", "-b", &leaf, &p, "HEAD"]).await?;
    Ok(p)
}

/// A token-free POST over the daemon's Unix socket (the `Local` credential).
async fn post_unix(socket: &Path, path: &str, body: &Value) -> Result<Value, String> {
    let (status, bytes) = crate::client::unix_request(socket, "POST", path, "", Some(body))
        .await
        .map_err(|e| format!("daemon unreachable at {}: {e}", socket.display()))?;
    let v: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("bad daemon response: {e}"))?;
    if !(200..300).contains(&status) {
        return Err(v
            .pointer("/error/message")
            .and_then(Value::as_str)
            .unwrap_or("request failed")
            .to_string());
    }
    Ok(v)
}

async fn post_json(url: &str, token: &str, body: &Value) -> Result<Value, String> {
    let resp = reqwest::Client::new()
        .post(url)
        .bearer_auth(token)
        .json(body)
        .send()
        .await
        .map_err(|e| request_error(&e, url, None))?;
    let status = resp.status();
    let v: Value = resp
        .json()
        .await
        .map_err(|e| format!("bad daemon response: {e}"))?;
    if !status.is_success() {
        return Err(v
            .pointer("/error/message")
            .and_then(Value::as_str)
            .unwrap_or("request failed")
            .to_string());
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[tokio::test]
    async fn daemon_errors_say_whether_it_timed_out_or_could_not_connect() {
        // Nothing listens: a connection error, retried for the window, then reported.
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", free.local_addr().unwrap());
        drop(free);
        let a = HttpApprover::new(&url, "t".into(), "s".into())
            .with_connect_retry(std::time::Duration::from_millis(600));
        let began = std::time::Instant::now();
        let e = a
            .post_internal("/internal/list-tasks", json!({}))
            .await
            .unwrap_err();
        assert!(
            e.starts_with("daemon unreachable at http://127.0.0.1:"),
            "{e}"
        );
        assert!(
            began.elapsed() >= std::time::Duration::from_millis(250),
            "retried"
        );

        // A daemon that takes the connection but does not answer: a timeout, which may still
        // complete, never "unreachable".
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let hold = tokio::spawn(async move {
            let mut conns = Vec::new();
            loop {
                if let Ok((c, _)) = l.accept().await {
                    conns.push(c);
                }
            }
        });
        let a = HttpApprover::new(&url, "t".into(), "s".into());
        let e = a
            .post_internal_for(
                "/internal/message-task",
                json!({}),
                std::time::Duration::from_millis(300),
            )
            .await
            .unwrap_err();
        hold.abort();
        assert!(e.contains("did not answer within 300ms"), "{e}");
        assert!(!e.contains("unreachable"), "{e}");
    }

    #[tokio::test]
    async fn a_long_call_reports_progress_until_it_answers() {
        let sent = Arc::new(Mutex::new(Vec::<Value>::new()));
        let s = sent.clone();
        let every = std::time::Duration::from_millis(100);
        let out = with_progress(
            async {
                tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                7
            },
            json!("tok"),
            every,
            move |v| s.lock().unwrap().push(v),
        )
        .await;
        assert_eq!(out, 7);
        let sent = sent.lock().unwrap();
        assert!(sent.len() >= 2, "{sent:?}");
        assert_eq!(sent[0]["method"], "notifications/progress");
        assert_eq!(sent[0]["params"]["progressToken"], "tok");
        assert_eq!(sent[1]["params"]["progress"], 2);
    }

    #[tokio::test]
    async fn local_worktree_fallback_creates_a_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let g = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(args)
                .status()
                .unwrap()
                .success();
            assert!(ok, "git {args:?}");
        };
        g(&["init", "-q"]);
        g(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "i",
        ]);
        let p = local_worktree(dir.path(), Some("My Spike")).await.unwrap();
        let p = std::path::PathBuf::from(p);
        assert!(p.join(".git").exists());
        assert!(
            p.starts_with(dir.path().join(".claude/worktrees"))
                || p.to_string_lossy().contains(".claude/worktrees")
        );
        assert!(p
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("adhoc-my-spike-"));
    }

    #[test]
    fn worktree_create_prints_only_the_path() {
        let ok = worktree_create_output(Ok(json!({"path": "/r/wt/01", "slot_name": "01"})));
        assert_eq!(ok.unwrap(), "/r/wt/01");
        assert!(worktree_create_output(Ok(json!({"path": "rel"}))).is_err());
        assert!(worktree_create_output(Ok(json!({}))).is_err());
        assert_eq!(
            worktree_create_output(Err("boom".into())).unwrap_err(),
            "boom"
        );
    }

    struct Mock(Mutex<Vec<Value>>, Result<Value, String>);

    #[async_trait]
    impl Approver for Mock {
        async fn approve(&self, args: Value) -> Result<Value, String> {
            self.0.lock().unwrap().push(args);
            self.1.clone()
        }
        async fn comment_reply(&self, args: Value) -> Result<Value, String> {
            self.0.lock().unwrap().push(json!({"comment_reply": args}));
            self.1.clone()
        }
        async fn set_status(&self, args: Value) -> Result<Value, String> {
            self.0.lock().unwrap().push(json!({"set_status": args}));
            self.1.clone()
        }
        async fn repo_rules(&self, args: Value) -> Result<Value, String> {
            self.0.lock().unwrap().push(json!({"repo_rules": args}));
            self.1.clone()
        }
    }

    #[tokio::test]
    async fn repo_rules_tools_read_and_write_but_never_write_without_text() {
        let m = mock(Ok(json!({"text": "x", "revision": "abc"})));
        let call = |name: &str, args: Value| json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name": name, "arguments": args}});
        // A read ignores stray arguments.
        let r = handle_message(&call("get_repo_rules", json!({"text": "boo"})), &m)
            .await
            .unwrap();
        assert!(r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("abc"));
        // A write without text is refused here (never an empty write that deletes them).
        let r = handle_message(&call("set_repo_rules", json!({"revision": "abc"})), &m)
            .await
            .unwrap();
        assert_eq!(r["result"]["isError"], true);
        handle_message(
            &call("set_repo_rules", json!({"text": "y", "revision": "abc"})),
            &m,
        )
        .await
        .unwrap();
        let seen = m.0.lock().unwrap().clone();
        assert_eq!(
            seen,
            [
                json!({"repo_rules": {}}),
                json!({"repo_rules": {"text": "y", "revision": "abc"}})
            ]
        );
    }

    fn mock(r: Result<Value, String>) -> Mock {
        Mock(Mutex::new(vec![]), r)
    }

    #[test]
    fn hook_output_allow_deny_and_fail_closed() {
        let allow = hook_permission_output(Ok(
            json!({"behavior": "allow", "updatedInput": {"command": "ls"}}),
        ));
        assert_eq!(
            allow["hookSpecificOutput"]["hookEventName"],
            "PermissionRequest"
        );
        assert_eq!(allow["hookSpecificOutput"]["decision"]["behavior"], "allow");
        assert!(allow["hookSpecificOutput"]["decision"]
            .get("updatedInput")
            .is_none());
        let deny = hook_permission_output(Ok(json!({"behavior": "deny", "message": "no"})));
        assert_eq!(deny["hookSpecificOutput"]["decision"]["message"], "no");
        let err = hook_permission_output(Err("boom".into()));
        assert_eq!(err["hookSpecificOutput"]["decision"]["behavior"], "deny");
    }

    #[tokio::test]
    async fn initialize_echoes_protocol_version() {
        let m = mock(Ok(json!({})));
        let r = handle_message(
            &json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"claude","version":"2"}}}),
            &m,
        )
        .await
        .unwrap();
        assert_eq!(r["id"], 0);
        assert_eq!(r["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(r["result"]["capabilities"], json!({"tools": {}}));
        assert_eq!(r["result"]["serverInfo"]["name"], "orochi");
    }

    #[tokio::test]
    async fn notifications_get_no_response_and_ping_works() {
        let m = mock(Ok(json!({})));
        assert!(handle_message(
            &json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            &m
        )
        .await
        .is_none());
        let r = handle_message(&json!({"jsonrpc":"2.0","id":"a","method":"ping"}), &m)
            .await
            .unwrap();
        assert_eq!(r["id"], "a");
        assert_eq!(r["result"], json!({}));
        let r = handle_message(&json!({"jsonrpc":"2.0","id":2,"method":"nope"}), &m)
            .await
            .unwrap();
        assert_eq!(r["error"]["code"], -32601);
    }

    #[tokio::test]
    async fn spawn_task_needs_a_prompt_and_is_not_preallowed() {
        let m = mock(Ok(json!({})));
        let call = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"spawn_task","arguments":{"prompt":" "}}});
        let r = handle_message(&call, &m).await.unwrap();
        assert_eq!(r["result"]["isError"], true, "{r}");
        let text = r["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("`prompt`"), "{text}");
        assert!(!orochi_harness::claude::PREALLOWED_TOOLS.contains(&"mcp__orochi__spawn_task"));
    }

    struct WithWorktree(Mock);
    #[async_trait]
    impl Approver for WithWorktree {
        async fn approve(&self, a: Value) -> Result<Value, String> {
            self.0.approve(a).await
        }
        async fn comment_reply(&self, a: Value) -> Result<Value, String> {
            self.0.comment_reply(a).await
        }
        async fn set_status(&self, a: Value) -> Result<Value, String> {
            self.0.set_status(a).await
        }
        fn worktree_tools(&self) -> bool {
            true
        }
        async fn enter_worktree(&self, a: Value) -> Result<Value, String> {
            Ok(json!({"cwd": "/r/wt/00", "got": a}))
        }
    }

    #[tokio::test]
    async fn only_a_codex_server_lists_and_serves_the_worktree_tools() {
        let list = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});
        let call = |n: &str| json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":n,"arguments":{"name":"x"}}});
        let names = |r: &Value| -> Vec<String> {
            r["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["name"].as_str().unwrap().to_string())
                .collect()
        };
        // Claude's server: the list is the old one and a call is refused.
        let plain = mock(Ok(json!({})));
        let n = names(&handle_message(&list, &plain).await.unwrap());
        assert_eq!(n.len(), 13);
        assert!(!n.iter().any(|t| t.ends_with("_worktree")));
        let r = handle_message(&call("enter_worktree"), &plain)
            .await
            .unwrap();
        assert_eq!(r["result"]["isError"], true);
        // Codex's: both tools, and the call reaches the approver.
        let codex = WithWorktree(mock(Ok(json!({}))));
        let n = names(&handle_message(&list, &codex).await.unwrap());
        assert_eq!(n.len(), 15);
        assert!(
            n.contains(&"enter_worktree".to_string()) && n.contains(&"exit_worktree".to_string())
        );
        let r = handle_message(&call("enter_worktree"), &codex)
            .await
            .unwrap();
        assert!(r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("/r/wt/00"));
    }

    #[test]
    fn spawn_task_schema_names_the_models_and_defaults() {
        let catalog = orochi_core::ModelCatalog::default();
        catalog.set_dynamic(
            orochi_core::Vendor::OpenAi,
            vec![
                orochi_core::ModelInfo::new(
                    "gpt-6-luna",
                    "GPT-6-Luna",
                    orochi_core::Vendor::OpenAi,
                )
                .with_default(true)
                .with_efforts(&["minimal", "low", "high", "ultra"])
                .with_default_effort("low")
                .with_description("Fast and affordable model for easier tasks."),
                orochi_core::ModelInfo::new(
                    "gpt-5.6-luna",
                    "GPT-5.6-Luna",
                    orochi_core::Vendor::OpenAi,
                ),
            ],
        );
        let models = json!({"models": catalog.list(), "default_model": "opus",
            "default_effort": null});
        let s = spawn_task_schema(Some(&models));
        let props = &s["inputSchema"]["properties"];
        let model = props["model"]["description"].as_str().unwrap();
        assert!(model.contains("(default: `opus`)"), "{model}");
        // Claude models say what they are for, so a Codex agent can pick one.
        assert!(model.contains("`haiku` (Claude's fastest"), "{model}");
        assert!(
            model.contains(
                "`gpt-6-luna` (Codex's default; Fast and affordable model for easier tasks; efforts: minimal, low, high, ultra, default low)"
            ),
            "{model}"
        );
        assert!(model.contains("`luna` (now `gpt-6-luna`; Fast"), "{model}");
        assert!(model.contains("such as `luna` always means"), "{model}");
        let effort = props["effort"]["description"].as_str().unwrap();
        assert!(
            effort.starts_with("Reasoning effort (default: the configured default;"),
            "{effort}"
        );
        assert_eq!(
            props["effort"]["enum"],
            json!(["low", "medium", "high", "xhigh", "max", "minimal", "ultra"])
        );

        // Without the daemon's list: the generic text, no claim about what exists.
        let s = spawn_task_schema(None);
        let model = s["inputSchema"]["properties"]["model"]["description"]
            .as_str()
            .unwrap();
        assert!(model.contains("a Claude model (`sonnet`"), "{model}");
        // Codex not set up: the list says so.
        let only_claude = json!({"models": orochi_core::models::builtin_models()
            .into_iter().filter(|m| m.vendor == orochi_core::Vendor::Anthropic)
            .collect::<Vec<_>>()});
        let s = spawn_task_schema(Some(&only_claude));
        let model = s["inputSchema"]["properties"]["model"]["description"]
            .as_str()
            .unwrap();
        assert!(model.contains("No OpenAI models"), "{model}");
    }

    #[tokio::test]
    async fn tools_list_has_approve() {
        let m = mock(Ok(json!({})));
        let r = handle_message(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}), &m)
            .await
            .unwrap();
        let tools = r["result"]["tools"].as_array().unwrap();
        let names: Vec<_> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            [
                "approve",
                "comment_reply",
                "ci_status",
                "todo_write",
                "report",
                "set_base_branch",
                "get_repo_rules",
                "set_repo_rules",
                "spawn_task",
                "archive_task",
                "set_parent",
                "list_tasks",
                "message_task"
            ]
        );
        assert_eq!(tools[0]["name"], "approve");
        assert_eq!(
            tools[0]["inputSchema"]["required"],
            json!(["tool_name", "input"])
        );
    }

    #[tokio::test]
    async fn tools_call_returns_daemon_json_as_text() {
        let decision = json!({"behavior":"allow","updatedInput":{"file_path":"/x"}});
        let m = mock(Ok(decision.clone()));
        let r = handle_message(
            &json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{
                "name":"approve",
                "arguments":{"tool_name":"Write","input":{"file_path":"/x"}},
                "_meta":{"claudecode/toolUseId":"toolu_1"}}}),
            &m,
        )
        .await
        .unwrap();
        let text = r["result"]["content"][0]["text"].as_str().unwrap();
        assert_eq!(r["result"]["content"][0]["type"], "text");
        assert_eq!(serde_json::from_str::<Value>(text).unwrap(), decision);
        let seen = m.0.lock().unwrap();
        assert_eq!(seen[0]["tool_name"], "Write");
        assert_eq!(seen[0]["tool_use_id"], "toolu_1");
    }

    #[tokio::test]
    async fn tools_call_fails_closed() {
        let m = mock(Err("daemon unreachable".into()));
        let r = handle_message(
            &json!({"jsonrpc":"2.0","id":8,"method":"tools/call","params":{"name":"approve","arguments":{"tool_name":"Bash","input":{}}}}),
            &m,
        )
        .await
        .unwrap();
        let text = r["result"]["content"][0]["text"].as_str().unwrap();
        let v: Value = serde_json::from_str(text).unwrap();
        assert_eq!(v["behavior"], "deny");
        assert!(v["message"].as_str().unwrap().contains("unreachable"));
        let r = handle_message(
            &json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"other","arguments":{}}}),
            &m,
        )
        .await
        .unwrap();
        assert_eq!(r["error"]["code"], -32602);
    }

    #[tokio::test]
    async fn comment_reply_forwards_args_and_surfaces_errors() {
        let m = mock(Ok(json!({"comment_id": "R1"})));
        let r = handle_message(
            &json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{
                "name": "comment_reply",
                "arguments": {"comment_id": "C1", "body": "done", "resolve": true}}}),
            &m,
        )
        .await
        .unwrap();
        assert!(r["result"]["isError"].is_null());
        {
            let seen = m.0.lock().unwrap();
            assert_eq!(seen[0]["comment_reply"]["comment_id"], "C1");
            assert_eq!(seen[0]["comment_reply"]["resolve"], true);
        }
        let m = mock(Err("404: not found".into()));
        let r = handle_message(
            &json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{
                "name": "comment_reply", "arguments": {"comment_id": "x", "body": "y"}}}),
            &m,
        )
        .await
        .unwrap();
        assert_eq!(r["result"]["isError"], true);
    }

    #[tokio::test]
    async fn set_status_forwards_args_and_surfaces_errors() {
        let m = mock(Ok(json!({"message": "status recorded: done"})));
        let r = handle_message(
            &json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{
                "name": "set_status",
                "arguments": {"status": "done", "reason": "all green"}}}),
            &m,
        )
        .await
        .unwrap();
        assert!(r["result"]["isError"].is_null());
        assert_eq!(r["result"]["content"][0]["text"], "status recorded: done");
        {
            let seen = m.0.lock().unwrap();
            assert_eq!(seen[0]["set_status"]["status"], "done");
            assert_eq!(seen[0]["set_status"]["reason"], "all green");
        }
        let m = mock(Err("400: unknown status \"maybe\"".into()));
        let r = handle_message(
            &json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{
                "name": "set_status", "arguments": {"status": "maybe", "reason": "y"}}}),
            &m,
        )
        .await
        .unwrap();
        assert_eq!(r["result"]["isError"], true);
        assert!(r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("unknown status"));
    }

    #[tokio::test]
    async fn http_set_status_rejects_unknown_status_locally() {
        let a = HttpApprover::new("http://127.0.0.1:1", "t".into(), "s".into());
        let e = a
            .set_status(json!({"status": "maybe", "reason": "x"}))
            .await
            .unwrap_err();
        assert!(e.contains("needs_input"));
    }

    #[test]
    fn comment_reply_is_on_the_daemon_allowlist() {
        let allowed = orochi_harness::claude::PREALLOWED_TOOLS;
        assert!(allowed.contains(&"mcp__orochi__comment_reply"));
        // `approve` itself must never be on the allowlist.
        assert!(!allowed.contains(&"mcp__orochi__approve"));
        // Starting and archiving tasks go through the permission mode; a forced archive is
        // asked by the daemon under a name the pre-allow does not cover.
        assert!(!allowed.contains(&"mcp__orochi__spawn_task"));
        assert!(!allowed.contains(&"mcp__orochi__archive_task"));
        assert!(!allowed.contains(&crate::agent_tasks::FORCE_ARCHIVE_PERMISSION));
    }

    #[tokio::test]
    async fn todo_write_checks_and_acknowledges_the_list() {
        let m = mock(Err("never called".into()));
        let call = |args: Value| json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"todo_write","arguments":args}});
        let ok = handle_message(
            &call(json!({"todos": [
                {"content": "Read", "status": "completed"},
                {"content": "Fix", "activeForm": "Fixing", "status": "in_progress"},
                {"content": "Test", "status": "pending"}
            ]})),
            &m,
        )
        .await
        .unwrap();
        assert!(ok["result"].get("isError").is_none());
        assert!(ok["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("1 of 3 done"));
        let bad = handle_message(
            &call(json!({"todos": [{"content": "x", "status": "doing"}]})),
            &m,
        )
        .await
        .unwrap();
        assert_eq!(bad["result"]["isError"], true);
        // Finished or emptied lists clear.
        assert_eq!(
            todo_write(&json!({"todos": [{"content": "a", "status": "completed"}]})).unwrap(),
            "Task list cleared."
        );
        assert_eq!(
            todo_write(&json!({"todos": []})).unwrap(),
            "Task list cleared."
        );
        assert!(todo_write(&json!({})).is_err());
        assert!(todo_write(&json!({"todos": [{"content": " ", "status": "pending"}]})).is_err());
        // The daemon is never asked: the list lives in the transcript.
        assert!(m.0.lock().unwrap().is_empty());
        assert!(orochi_harness::claude::PREALLOWED_TOOLS.contains(&"mcp__orochi__todo_write"));
    }
}
