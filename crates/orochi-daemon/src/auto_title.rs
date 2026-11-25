//! Auto titles (`auto_title`, default on): a task created without a title is first named after
//! its first message's opening line, then renamed by a one-shot model call
//! (`auto_title_model`, default `haiku`) once that returns.
//!
//! The call is `claude -p --safe-mode` (no CLAUDE.md, hooks, plugins or MCP servers) with its
//! own system prompt, no tools, no slash commands and `--no-session-persistence`, run in the
//! data dir: nothing of it is kept as session history and it never touches a repo. A title I
//! set myself in the meantime is never overwritten.

use crate::state::AppState;
use orochi_core::{Task, TaskId};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

/// How long the title call may take.
const TIMEOUT: Duration = Duration::from_secs(60);
/// Longest title kept (characters).
const MAX_TITLE: usize = 72;
/// Replaces Claude Code's system prompt for the call.
const SYSTEM_PROMPT: &str = "You name software tasks. Reply with a short title only.";
/// How much of the first message the model sees.
const MAX_PROMPT: usize = 4000;

/// What the model is asked.
pub(crate) fn title_prompt(first_message: &str) -> String {
    let mut msg: String = first_message.chars().take(MAX_PROMPT).collect();
    if first_message.chars().count() > MAX_PROMPT {
        msg.push('…');
    }
    format!(
        "Write a short title (3 to 8 words) for a software task that starts with the request \
         below. Use sentence case, no quotes, no trailing period, no emoji. Reply with the title \
         only.\n\n<request>\n{msg}\n</request>"
    )
}

/// The title in the model's reply: its first non-empty line, unquoted, without a trailing
/// period or a `Title:` label, capped at [`MAX_TITLE`]. `None` if nothing usable is left.
pub(crate) fn parse_title(reply: &str) -> Option<String> {
    let line = reply.lines().map(str::trim).find(|l| !l.is_empty())?;
    let line = line
        .strip_prefix("Title:")
        .or_else(|| line.strip_prefix("title:"))
        .unwrap_or(line)
        .trim();
    let line = line
        .trim_matches(|c| matches!(c, '"' | '\'' | '`' | '*' | '“' | '”'))
        .trim()
        .trim_end_matches('.')
        .trim();
    if line.is_empty() {
        return None;
    }
    let mut t: String = line.chars().take(MAX_TITLE).collect();
    if line.chars().count() > MAX_TITLE {
        t.push('…');
    }
    Some(t)
}

impl AppState {
    /// Rename `task` (titled `derived` from `first_message`) in the background, if auto titles
    /// are on and the real `claude` CLI may run.
    pub(crate) fn auto_title(self: &Arc<Self>, task: &Task, first_message: &str) {
        if !self.claude_side_jobs.load(Ordering::SeqCst)
            || !self.config().auto_title
            || first_message.trim().is_empty()
        {
            return;
        }
        let state = self.clone();
        let (id, derived, msg) = (
            task.id.clone(),
            task.title.clone(),
            first_message.to_string(),
        );
        tokio::spawn(async move {
            match state.ask_title(&msg).await {
                Ok(Some(t)) => state.apply_auto_title(&id, &derived, t).await,
                Ok(None) => tracing::info!(task = %id, "auto title: the model returned nothing"),
                Err(e) => tracing::warn!(task = %id, error = %e, "auto title failed"),
            }
        });
    }

    async fn ask_title(&self, first_message: &str) -> Result<Option<String>, String> {
        let model = self.config().auto_title_model.clone();
        let mut cmd = self.claude_command().await;
        cmd.args([
            "-p",
            // No CLAUDE.md, hooks, plugins or MCP servers (they can steer the reply away
            // from a bare title), and our own system prompt instead of Claude Code's.
            "--safe-mode",
            "--system-prompt",
            SYSTEM_PROMPT,
            "--model",
            &model,
            "--output-format",
            "text",
            "--no-session-persistence",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--tools",
            "",
        ])
        .stdin(std::process::Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("could not start claude: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            let prompt = title_prompt(first_message);
            stdin
                .write_all(prompt.as_bytes())
                .await
                .map_err(|e| e.to_string())?;
        }
        let out = tokio::time::timeout(TIMEOUT, child.wait_with_output())
            .await
            .map_err(|_| format!("timed out after {}s", TIMEOUT.as_secs()))?
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(format!("{}: {}", out.status, err.trim()));
        }
        Ok(parse_title(&String::from_utf8_lossy(&out.stdout)))
    }

    /// Set the title unless it changed from `derived` meanwhile (I renamed the task).
    async fn apply_auto_title(&self, id: &TaskId, derived: &str, title: String) {
        let Ok(task) = self.store.get_task(id).await else {
            return;
        };
        if task.title != derived || title == derived {
            return;
        }
        let patch = orochi_store::TaskPatch {
            title: Some(title.clone()),
            ..Default::default()
        };
        match self.store.update_task(id, &patch).await {
            Ok(_) => {
                tracing::info!(task = %id, %title, "auto title set");
                let _ = self.emit_task_updated(id).await;
            }
            Err(e) => tracing::warn!(task = %id, error = %e, "auto title: saving failed"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_first_line_and_cleans_it() {
        assert_eq!(
            parse_title("Fix flaky login test\n").as_deref(),
            Some("Fix flaky login test")
        );
        assert_eq!(
            parse_title("\n  \"Add dark mode toggle.\"  \nmore").as_deref(),
            Some("Add dark mode toggle")
        );
        assert_eq!(
            parse_title("Title: Speed up CI").as_deref(),
            Some("Speed up CI")
        );
        assert_eq!(parse_title("  \n\"\"\n"), None);
        assert_eq!(parse_title(""), None);
        let long = "x".repeat(100);
        assert_eq!(parse_title(&long).unwrap().chars().count(), MAX_TITLE + 1);
    }

    #[test]
    fn the_prompt_quotes_the_request_and_caps_it() {
        let p = title_prompt("make it fast");
        assert!(p.contains("<request>\nmake it fast\n</request>"));
        let big = "y".repeat(MAX_PROMPT + 10);
        assert!(title_prompt(&big).contains(&format!("{}…", "y".repeat(10))));
    }
}
