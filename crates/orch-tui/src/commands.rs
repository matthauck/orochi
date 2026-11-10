//! Command registry: every action is a named command (same ids as `web/src/lib/commands.ts`);
//! keys are just bindings (see `keymap.rs`). Execution lives in `update.rs`.

use crate::model::{DiffState, Model, Screen, Tab, Target};

pub struct Command {
    pub id: &'static str,
    pub title: &'static str,
    pub category: &'static str,
    /// Hidden from the palette (still bindable).
    pub hidden: bool,
}

const fn c(id: &'static str, title: &'static str, category: &'static str) -> Command {
    Command {
        id,
        title,
        category,
        hidden: false,
    }
}
const fn h(id: &'static str, title: &'static str, category: &'static str) -> Command {
    Command {
        id,
        title,
        category,
        hidden: true,
    }
}

pub static COMMANDS: &[Command] = &[
    h("palette.open", "Command palette", "Global"),
    c("palette.commands", "Run command…", "Global"),
    c("palette.tasks", "Find task…", "Global"),
    c("palette.repos", "Repo picker (new task in repo)…", "Global"),
    c("palette.prs", "Find PR…", "Global"),
    h("cmdline.open", "Command line", "Global"),
    c("help.toggle", "Show keybindings", "Global"),
    c("list.filter", "Filter list", "List"),
    c("view.inbox", "Go to Inbox", "View"),
    c("view.tasks", "Go to Tasks", "View"),
    c("view.prs", "Go to PRs", "View"),
    c("view.repos", "Go to Repos", "View"),
    c("view.groupByRepo", "Toggle: group by repo", "View"),
    h(
        "focus.pane",
        "Open the row (a PR: its work session)",
        "Navigate",
    ),
    c("pr.openWork", "PR: open its work session", "PR"),
    c(
        "pr.address",
        "PR: address feedback (opens the running work task, else starts one)",
        "PR",
    ),
    c("view.toggleList", "Hide / show the list", "View"),
    c("view.listNarrower", "Narrower list pane", "View"),
    c("view.listWider", "Wider list pane", "View"),
    c("view.showArchived", "Toggle: show archived tasks", "View"),
    c("notify.desktop", "Toggle desktop notifications", "View"),
    h("nav.down", "Move down", "Navigate"),
    h("nav.up", "Move up", "Navigate"),
    h("nav.pageDown", "Page down", "Navigate"),
    h("nav.pageUp", "Page up", "Navigate"),
    c("nav.top", "Go to top", "Navigate"),
    c("nav.bottom", "Go to bottom", "Navigate"),
    h("task.open", "Open task / PR", "Navigate"),
    c(
        "inbox.toggle_group",
        "Inbox: collapse / expand section",
        "Navigate",
    ),
    c("task.new", "New task…", "Task"),
    h("pane.back", "Back", "Navigate"),
    c("tab.transcript", "Tab: Transcript", "Task"),
    c("tab.diff", "Tab: Diff", "Task"),
    c("composer.focus", "Write a message to the agent", "Task"),
    c("permission.allow", "Approve permission", "Task"),
    c(
        "permission.allowAlways",
        "Approve permission and remember for this task",
        "Task",
    ),
    c("permission.deny", "Deny permission", "Task"),
    c("task.interrupt", "Interrupt the agent", "Task"),
    c(
        "message.steer_queued",
        "Steer all queued messages now",
        "Task",
    ),
    c("task.rename", "Rename task", "Task"),
    c(
        "task.archive",
        "Archive task (stops the agent, frees the worktree; reversible)",
        "Task",
    ),
    c("task.unarchive", "Unarchive task", "Task"),
    c(
        "task.delete",
        "Delete task permanently… (done tasks only)",
        "Task",
    ),
    c("task.set_mode", "Task: set permission mode…", "Task"),
    c("task.set_model", "Task: set model…", "Task"),
    c("task.set_effort", "Task: set effort…", "Task"),
    c("task.snooze", "Snooze…", "Inbox"),
    c("author.watch", "Watch / unwatch PR author", "Inbox"),
    c("author.mute", "Mute / unmute PR author", "Inbox"),
    c("author.priority", "Toggle priority for PR author", "Inbox"),
    c("rules.open", ":rules — rules and recent firings", "Rules"),
    c("rules.reload", "Rules: reload rules.toml", "Rules"),
    c("config.reload", "Reload config", "Config"),
    c(
        "rules.toggle",
        "Rules: enable / disable the rule under the cursor",
        "Rules",
    ),
    c("forge.poll", "Poll forges now", "Forge"),
    c(
        "pr.review",
        "PR: open its review session (starts one if none is running)",
        "PR",
    ),
    c("pr.work", "PR: start work task", "PR"),
    c("pr.forge", "PR: open on forge", "PR"),
    c("pr.decline_review", "PR: decline review (remove me)", "PR"),
    c(
        "pr.remove_team_request",
        "PR: remove team review request",
        "PR",
    ),
    c("repo.discover", "Discover repos", "Repos"),
    c("diff.prevTurn", "Diff: previous turn", "Diff"),
    c("diff.nextTurn", "Diff: next turn", "Diff"),
    c("diff.prevFile", "Diff: previous file", "Diff"),
    c("diff.nextFile", "Diff: next file", "Diff"),
    c("diff.prevHunk", "Diff: previous hunk", "Diff"),
    c("diff.nextHunk", "Diff: next hunk", "Diff"),
    c("diff.whole", "Diff: whole change (base → live)", "Diff"),
    c("diff.seen", "Diff: since I looked", "Diff"),
    c("diff.markSeen", "Diff: mark as seen", "Diff"),
    c(
        "diff.freeze",
        "Diff: freeze / unfreeze live updates",
        "Diff",
    ),
    c(
        "diff.select",
        "Diff: select lines (j/k extends, then c)",
        "Comments",
    ),
    c(
        "diff.comment",
        "Diff: comment on selection / line",
        "Comments",
    ),
    h(
        "diff.cancel",
        "Diff: cancel selection / leave line mode",
        "Comments",
    ),
    c("comment.prev", "Comment: previous", "Comments"),
    c("comment.next", "Comment: next", "Comments"),
    c(
        "comment.send",
        "Comment: send this one now (single steer)",
        "Comments",
    ),
    c("comment.edit", "Comment: edit (pending)", "Comments"),
    c("comment.delete", "Comment: delete (pending)", "Comments"),
    c("comment.resolve", "Comment: resolve / reopen", "Comments"),
    c("comment.reply", "Comment: reply (new comment)", "Comments"),
    c(
        "comments.send",
        "Comments: send all pending as steering",
        "Comments",
    ),
    c("comments.tray", "Comments: pending tray", "Comments"),
    c("comments.note", "Comments: write overall note", "Comments"),
    c("task.openHelix", "Open slot / file in Helix", "Task"),
    c("task.openWeb", "Open in web client", "Task"),
    c(
        "transcript.tools",
        "Transcript: expand / collapse tool calls",
        "Task",
    ),
    c("app.quit", "Quit", "Global"),
];

pub fn find(id: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|c| c.id == id)
}

fn in_task(m: &Model) -> bool {
    matches!(m.screen, Screen::Task(_))
}
fn in_diff(m: &Model) -> bool {
    m.task_pane().is_some_and(|p| p.tab == Tab::Diff)
}
fn diff_ready(m: &Model) -> bool {
    m.task_pane()
        .is_some_and(|p| p.tab == Tab::Diff && matches!(p.diff.state, DiffState::Ready { .. }))
}
fn open_task_id(m: &Model) -> Option<String> {
    m.task_pane().map(|p| p.id.clone())
}
fn target_task(m: &Model) -> Option<&orch_core::event::TaskView> {
    match m.focus_target()? {
        Target::Task(id) => m.task(&id),
        _ => None,
    }
}

/// Is the command available in the current state (the web `when`)?
pub fn enabled(m: &Model, id: &str) -> bool {
    match id {
        "tab.transcript" | "tab.diff" | "diff.prevTurn" | "diff.nextTurn" | "diff.whole"
        | "diff.seen" | "diff.markSeen" | "transcript.tools" => in_task(m),
        "diff.prevFile" | "diff.nextFile" | "diff.prevHunk" | "diff.nextHunk" => in_diff(m),
        "diff.freeze" => m
            .task_pane()
            .is_some_and(|p| p.tab == Tab::Diff && p.diff.is_live()),
        "diff.select" | "diff.comment" | "comment.prev" | "comment.next" => diff_ready(m),
        "diff.cancel" => m.task_pane().is_some_and(|p| p.diff.cursor.is_some()),
        "comment.send" | "comment.edit" | "comment.delete" => m
            .focused_comment()
            .is_some_and(|c| c.status == orch_core::CommentStatus::Pending),
        "comment.resolve" | "comment.reply" => m.focused_comment().is_some(),
        "comments.send" | "comments.note" => {
            open_task_id(m).is_some_and(|t| !m.pending_comments(&t).is_empty())
        }
        "comments.tray" => in_task(m),
        "rules.toggle" => m.focused_rule().is_some(),
        "composer.focus" => target_task(m).is_some_and(|t| t.task.done_at.is_none()) && in_task(m),
        "permission.allow" | "permission.allowAlways" | "permission.deny" => {
            m.focused_permission().is_some()
        }
        "task.interrupt" => target_task(m).is_some_and(|t| t.task.done_at.is_none()),
        "message.steer_queued" => target_task(m).is_some_and(|t| {
            t.task.done_at.is_none()
                && t.agent_state == Some(orch_core::AgentState::Running)
                && !crate::update::queued_seqs(m, &t.task.id.0).is_empty()
        }),
        "task.rename" => target_task(m).is_some(),
        "task.archive" => target_task(m).is_some_and(|t| t.task.archived_at.is_none()),
        "task.unarchive" => target_task(m).is_some_and(|t| t.task.archived_at.is_some()),
        "task.delete" => target_task(m).is_some_and(|t| t.task.done_at.is_some()),
        "task.openHelix" => target_task(m).is_some(),
        "task.openWeb" => m.focus_target().is_some() || m.overlay.is_some(),
        "task.set_mode" | "task.set_model" | "task.set_effort" => {
            target_task(m).is_some_and(|t| t.task.done_at.is_none())
        }
        "task.snooze" => matches!(m.focus_target(), Some(Target::Task(_) | Target::Pr(_))),
        "author.watch" | "author.mute" | "author.priority" => m.focused_author().is_some(),
        "pr.review" | "pr.work" | "pr.address" | "pr.openWork" | "pr.forge" => {
            m.pr_target().is_some()
        }
        "view.groupByRepo" => matches!(
            m.list.view,
            crate::model::ListView::Tasks | crate::model::ListView::Prs
        ),
        "pr.decline_review" => m
            .pr_for_review_removal()
            .is_some_and(|p| p.pr.review_requested),
        "pr.remove_team_request" => m
            .pr_for_review_removal()
            .is_some_and(|p| !p.my_requested_teams.is_empty()),
        "list.filter" | "task.open" => !in_task(m),
        "inbox.toggle_group" => m.cursor_section().is_some(),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn ids_are_unique() {
        let ids: HashSet<_> = COMMANDS.iter().map(|c| c.id).collect();
        assert_eq!(ids.len(), COMMANDS.len());
    }

    #[test]
    fn every_binding_targets_a_registered_command() {
        for b in crate::keymap::default_bindings() {
            assert!(
                find(&b.command).is_some(),
                "binding {} -> unknown command {}",
                b.keys,
                b.command
            );
        }
    }

    /// The TUI shares command ids with the web client: every id we register that also exists in
    /// `web/src/lib/commands.ts` must be spelled the same, and the shared core must be present.
    #[test]
    fn shares_ids_with_web_registry() {
        let web = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../web/src/lib/commands.ts"
        ));
        let Ok(web) = web else { return };
        for id in [
            "palette.open",
            "nav.down",
            "nav.up",
            "nav.top",
            "nav.bottom",
            "task.open",
            "task.new",
            "composer.focus",
            "permission.allow",
            "permission.deny",
            "task.interrupt",
            "message.steer_queued",
            "task.rename",
            "task.archive",
            "task.unarchive",
            "task.delete",
            "view.showArchived",
            "task.snooze",
            "author.watch",
            "author.mute",
            "help.toggle",
            "tab.transcript",
            "tab.diff",
            "diff.nextFile",
            "pr.review",
            "rules.open",
            "rules.reload",
            "diff.select",
            "diff.comment",
            "diff.cancel",
            "comment.prev",
            "comment.next",
            "comment.send",
            "comment.edit",
            "comment.delete",
            "comment.resolve",
            "comment.reply",
            "comments.send",
            "comments.tray",
            "comments.note",
            "pr.decline_review",
            "pr.remove_team_request",
        ] {
            assert!(find(id).is_some(), "{id} missing in TUI");
            assert!(
                web.contains(&format!("'{id}'"))
                    || web.contains(&format!("`{id}`"))
                    || web.contains(id),
                "{id} missing in web"
            );
        }
    }
}
