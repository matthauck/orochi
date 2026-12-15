//! Command registry: every action is a named command (same ids as `web/src/lib/commands.ts`);
//! keys are just bindings (see `keymap.rs`). Execution lives in `update.rs`.

use crate::caps::Feature;
use crate::model::{DiffState, Model, Screen, Tab, Target};

pub struct Command {
    pub id: &'static str,
    pub title: &'static str,
    /// Short name (<= 20 chars) for the which-key popup; defaults to `title`.
    pub label: Option<&'static str>,
    pub category: &'static str,
    /// Hidden from the palette (still bindable).
    pub hidden: bool,
}

const fn c(id: &'static str, title: &'static str, category: &'static str) -> Command {
    Command {
        id,
        title,
        label: None,
        category,
        hidden: false,
    }
}
/// A command with a short which-key label.
const fn l(
    id: &'static str,
    title: &'static str,
    label: &'static str,
    category: &'static str,
) -> Command {
    Command {
        id,
        title,
        label: Some(label),
        category,
        hidden: false,
    }
}
const fn h(id: &'static str, title: &'static str, category: &'static str) -> Command {
    Command {
        id,
        title,
        label: None,
        category,
        hidden: true,
    }
}

/// Longest which-key label, in characters (the web client's limit).
pub const LABEL_MAX: usize = 20;

/// What the which-key popup shows for a command: its short label, else its title.
pub fn short_label(id: &str) -> Option<String> {
    find(id).map(|c| c.label.unwrap_or(c.title).to_string())
}

pub static COMMANDS: &[Command] = &[
    Command {
        label: Some("Palette"),
        ..h("palette.open", "Command palette", "Global")
    },
    c("palette.commands", "Run command…", "Global"),
    l("palette.tasks", "Find task…", "Find task", "Global"),
    c("palette.repos", "New task in repo…", "Global"),
    l("palette.prs", "Find PR…", "Find PR", "Global"),
    h("cmdline.open", "Command line", "Global"),
    c("help.toggle", "Show keybindings", "Global"),
    c("list.filter", "Filter list", "List"),
    l("view.inbox", "Go to Inbox", "Inbox", "View"),
    l("view.tasks", "Go to Tasks", "Tasks list", "View"),
    l("view.prs", "Go to PRs", "PRs list", "View"),
    l("view.repos", "Go to Repos", "Repos", "View"),
    c("view.groupByRepo", "Toggle: group by repo", "View"),
    h(
        "focus.pane",
        "Open the row (a PR: its work session)",
        "Navigate",
    ),
    c("pr.openWork", "PR: open its work session", "PR"),
    l("pr.address", "PR: address feedback", "Address PR", "PR"),
    l(
        "pr.workOn",
        "PR: work on this PR (open its session, or start one with no first message)",
        "Work on PR",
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
    l("task.new", "New task…", "New task", "Task"),
    h("pane.back", "Back", "Navigate"),
    c("tab.transcript", "Tab: Transcript", "Task"),
    c("tab.diff", "Tab: Diff", "Task"),
    c("composer.focus", "Write a message to the agent", "Task"),
    c("permission.allow", "Approve permission", "Task"),
    c("permission.deny", "Deny permission", "Task"),
    c("task.interrupt", "Interrupt the agent", "Task"),
    c(
        "task.background",
        "Move running commands to the background",
        "Task",
    ),
    c(
        "message.steer_queued",
        "Steer all queued messages now",
        "Task",
    ),
    l(
        "task.rewind",
        "Rewind to before a message…",
        "Rewind",
        "Task",
    ),
    l("task.fork", "Fork task from a message…", "Fork", "Task"),
    l("task.rename", "Rename task", "Rename", "Task"),
    l("task.archive", "Archive task", "Archive", "Task"),
    // Bound to `space A`: archives, or unarchives an archived task.
    Command {
        label: Some("Archive / unarchive"),
        ..h("task.archiveToggle", "Archive / unarchive task", "Task")
    },
    l("task.unarchive", "Unarchive task", "Unarchive", "Task"),
    c(
        "task.delete",
        "Delete task permanently… (done tasks only)",
        "Task",
    ),
    l(
        "task.set_mode",
        "Task: set permission mode…",
        "Mode",
        "Task",
    ),
    l("task.set_model", "Task: set model…", "Model", "Task"),
    l("task.set_effort", "Task: set effort…", "Effort", "Task"),
    l("task.snooze", "Snooze…", "Snooze", "Inbox"),
    c("author.watch", "Watch / unwatch PR author", "Inbox"),
    c("author.mute", "Mute / unmute PR author", "Inbox"),
    c("author.priority", "Toggle priority for PR author", "Inbox"),
    l("rules.open", "Go to Rules", "Rules", "Rules"),
    c("rules.reload", "Rules: reload rules.toml", "Rules"),
    c("config.reload", "Reload config", "Config"),
    c(
        "rules.toggle",
        "Rules: enable / disable the rule under the cursor",
        "Rules",
    ),
    c("forge.poll", "Poll forges now", "Forge"),
    l(
        "pr.review",
        "PR: review (open or start session)",
        "Review PR",
        "PR",
    ),
    c("pr.work", "PR: start work task", "PR"),
    l("pr.forge", "PR: open on forge", "Open on forge", "PR"),
    c("pr.decline_review", "PR: decline review (remove me)", "PR"),
    c(
        "pr.remove_team_request",
        "PR: remove team review request",
        "PR",
    ),
    c("repo.discover", "Discover repos", "Repos"),
    c("repo.add", "Add repo…", "Repos"),
    Command {
        label: Some("Add repo"),
        ..h("repos.add", "Add repo", "Repos")
    },
    Command {
        label: Some("Discover repos"),
        ..h("repos.discover", "Discover repos", "Repos")
    },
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
        "diff.sinceFrozen",
        "Diff: unfreeze to the changes since the frozen turn",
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
    l(
        "comment.delete",
        "Comment: delete (pending)",
        "Delete",
        "Comments",
    ),
    c("comment.resolve", "Comment: resolve / reopen", "Comments"),
    c("comment.reply", "Comment: reply (new comment)", "Comments"),
    c(
        "comments.send",
        "Comments: send all pending as steering",
        "Comments",
    ),
    l(
        "comments.tray",
        "Comments: pending tray",
        "Comment tray",
        "Comments",
    ),
    l(
        "comments.note",
        "Comments: write overall note",
        "Note",
        "Comments",
    ),
    c("task.openHelix", "Open slot / file in Helix", "Task"),
    c("task.openWeb", "Open in web client", "Task"),
    l(
        "shell.send_last",
        "Send the last shell output to the agent",
        "Send shell output",
        "Task",
    ),
    l(
        "shell.stop",
        "Stop running shell commands",
        "Stop shell",
        "Task",
    ),
    c(
        "transcript.tools",
        "Transcript: expand / collapse tool calls",
        "Task",
    ),
    c("app.quit", "Quit", "Global"),
];

/// Id prefix of the dynamic "switch profile" commands (same ids as the web client).
pub const PROFILE_OPEN: &str = "profile.open:";

/// The current profile name; an unset one means `local`.
pub fn current_profile(m: &Model) -> &str {
    if m.opts.profile.is_empty() {
        "local"
    } else {
        &m.opts.profile
    }
}

/// Dynamic palette commands `(id, title, category)`: one per profile other than the current one.
pub fn profile_commands(m: &Model) -> Vec<(String, String, &'static str)> {
    let cur = current_profile(m);
    m.opts
        .profiles
        .iter()
        .filter(|p| p.as_str() != cur)
        .map(|p| {
            (
                format!("{PROFILE_OPEN}{p}"),
                format!("Switch to profile: {p}"),
                "Profile",
            )
        })
        .collect()
}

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
fn can(m: &Model, t: &orochi_core::event::TaskView, f: Feature) -> bool {
    crate::caps::can(t, m.options.as_ref(), f)
}

/// Whether the task's backend supports the command at all (an orochi `/rewind` or `/fork` typed
/// where it is unsupported goes to the agent as plain text).
pub fn supported(m: &Model, task: &str, id: &str) -> bool {
    let Some(t) = m.task(task) else { return true };
    match id {
        "task.rewind" => can(m, t, Feature::Rewind),
        "task.fork" => can(m, t, Feature::Fork),
        _ => true,
    }
}

fn open_task_id(m: &Model) -> Option<String> {
    m.task_pane().map(|p| p.id.clone())
}
fn target_task(m: &Model) -> Option<&orochi_core::event::TaskView> {
    match m.focus_target()? {
        Target::Task(id) => m.task(&id),
        _ => None,
    }
}

/// Is the command available in the current state (the web `when`)?
pub fn enabled(m: &Model, id: &str) -> bool {
    if let Some(name) = id.strip_prefix(PROFILE_OPEN) {
        return profile_commands(m)
            .iter()
            .any(|(i, _, _)| i.as_str() == format!("{PROFILE_OPEN}{name}"));
    }
    match id {
        "tab.transcript" | "tab.diff" | "diff.prevTurn" | "diff.nextTurn" | "diff.whole"
        | "diff.seen" | "diff.markSeen" | "transcript.tools" => in_task(m),
        "diff.prevFile" | "diff.nextFile" | "diff.prevHunk" | "diff.nextHunk" => in_diff(m),
        "diff.freeze" => m
            .task_pane()
            .is_some_and(|p| p.tab == Tab::Diff && p.diff.is_live()),
        "diff.sinceFrozen" => m
            .task_pane()
            .is_some_and(|p| p.tab == Tab::Diff && p.diff.pin().is_some()),
        "diff.select" | "diff.comment" | "comment.prev" | "comment.next" => diff_ready(m),
        "diff.cancel" => m.task_pane().is_some_and(|p| p.diff.cursor.is_some()),
        "comment.send" | "comment.edit" | "comment.delete" => m
            .focused_comment()
            .is_some_and(|c| c.status == orochi_core::CommentStatus::Pending),
        "comment.resolve" | "comment.reply" => m.focused_comment().is_some(),
        "comments.send" | "comments.note" => {
            open_task_id(m).is_some_and(|t| !m.pending_comments(&t).is_empty())
        }
        "comments.tray" => in_task(m),
        "shell.send_last" => open_task_id(m).is_some_and(|t| {
            m.task(&t).is_some_and(|x| x.task.done_at.is_none())
                && crate::update::last_finished_run(m, &t).is_some()
        }),
        "shell.stop" => {
            open_task_id(m).is_some_and(|t| !crate::update::running_runs(m, &t).is_empty())
        }
        "rules.toggle" => m.focused_rule().is_some(),
        "composer.focus" => target_task(m).is_some_and(|t| t.task.done_at.is_none()) && in_task(m),
        "permission.allow" | "permission.deny" => m.focused_permission().is_some(),
        "task.interrupt" => target_task(m).is_some_and(|t| t.task.done_at.is_none()),
        "task.background" => target_task(m).is_some_and(|t| {
            can(m, t, Feature::Background)
                && t.task.done_at.is_none()
                && t.agent_state == Some(orochi_core::AgentState::Running)
        }),
        "message.steer_queued" => target_task(m).is_some_and(|t| {
            t.task.done_at.is_none()
                && t.agent_state == Some(orochi_core::AgentState::Running)
                && !crate::update::queued_seqs(m, &t.task.id.0).is_empty()
        }),
        // Rewind needs an idle agent with no held messages (the daemon says 409 otherwise).
        "task.rewind" => open_task_id(m).is_some_and(|t| {
            m.task(&t).is_some_and(|x| {
                can(m, x, Feature::Rewind)
                    && x.task.done_at.is_none()
                    && x.agent_state != Some(orochi_core::AgentState::Running)
            }) && crate::update::queued_seqs(m, &t).is_empty()
        }),
        "task.fork" => {
            open_task_id(m).is_some_and(|t| m.task(&t).is_some_and(|x| can(m, x, Feature::Fork)))
        }
        "task.rename" => target_task(m).is_some(),
        "task.archiveToggle" => target_task(m).is_some(),
        "task.archive" => target_task(m).is_some_and(|t| t.task.archived_at.is_none()),
        "task.unarchive" => target_task(m).is_some_and(|t| t.task.archived_at.is_some()),
        "task.delete" => target_task(m).is_some_and(|t| t.task.done_at.is_some()),
        "task.openHelix" => target_task(m).is_some(),
        "task.openWeb" => m.focus_target().is_some() || m.overlay.is_some(),
        "task.set_mode" | "task.set_model" => {
            target_task(m).is_some_and(|t| t.task.done_at.is_none())
        }
        // Hidden for a backend without effort levels.
        "task.set_effort" => {
            target_task(m).is_some_and(|t| t.task.done_at.is_none() && can(m, t, Feature::Efforts))
        }
        "task.snooze" => matches!(m.focus_target(), Some(Target::Task(_) | Target::Pr(_))),
        "author.watch" | "author.mute" | "author.priority" => m.focused_author().is_some(),
        "pr.openWork" | "pr.forge" => m.pr_target().is_some(),
        // PR contexts only: the list cursor on a PR row (not an open task's linked PR).
        "pr.review" | "pr.work" | "pr.workOn" => m.pr_in_context().is_some(),
        // Address feedback only on my own PR, or when a running work task already exists (then it reopens it).
        "pr.address" => m.pr_in_context().is_some_and(|p| {
            p.pr.my_role == orochi_core::PrRole::Author
                || crate::update::active_pr_task(
                    m,
                    &crate::model::pr_key(p),
                    orochi_core::TaskKind::Work,
                )
                .is_some()
        }),
        "repos.add" | "repos.discover" => m.list.view == crate::model::ListView::Repos,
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

    fn profile_model(cur: &str, all: &[&str]) -> Model {
        Model::new(crate::model::Opts {
            profile: cur.into(),
            profiles: all.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        })
    }

    #[test]
    fn profile_commands_only_for_other_profiles() {
        let m = profile_model("local", &["local", "devbox", "lab"]);
        let cmds = profile_commands(&m);
        let ids: Vec<_> = cmds.iter().map(|c| c.0.as_str()).collect();
        assert_eq!(ids, ["profile.open:devbox", "profile.open:lab"]);
        assert_eq!(cmds[0].1, "Switch to profile: devbox");
        assert_eq!(cmds[0].2, "Profile");
        assert!(enabled(&m, "profile.open:devbox"));
        assert!(!enabled(&m, "profile.open:local"));
        assert!(!enabled(&m, "profile.open:nope"));
        // On a remote profile, `local` is offered and the current one is not.
        let m = profile_model("devbox", &["local", "devbox"]);
        let ids: Vec<_> = profile_commands(&m).into_iter().map(|c| c.0).collect();
        assert_eq!(ids, ["profile.open:local"]);
        // A single profile: nothing to switch to.
        assert!(profile_commands(&profile_model("local", &["local"])).is_empty());
        assert!(profile_commands(&profile_model("", &[])).is_empty());
    }

    #[test]
    fn ids_are_unique() {
        let ids: HashSet<_> = COMMANDS.iter().map(|c| c.id).collect();
        assert_eq!(ids.len(), COMMANDS.len());
    }

    /// Which-key shows `label` (or the title); keep them short like the web client's.
    #[test]
    fn which_key_labels_are_short() {
        for b in crate::keymap::default_bindings() {
            if b.keys.split_whitespace().count() > 1 {
                let l = short_label(&b.command).expect("registered");
                assert!(
                    l.chars().count() <= LABEL_MAX,
                    "{} label {l:?} is longer than {LABEL_MAX}",
                    b.command
                );
            }
        }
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
            "task.rewind",
            "task.fork",
            "task.rename",
            "task.archive",
            "task.unarchive",
            "task.archiveToggle",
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
