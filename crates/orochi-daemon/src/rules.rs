//! M4 rules: `rules.toml` parsing and validation, event matching and prompt templates
//! (docs/api-m4.md "Rules"). Everything here is pure; the engine that executes actions lives in
//! `rule_engine.rs`.

use orochi_core::{AgentStatus, PersonTag, PrRole, TaskKind};
use orochi_forge::{ForgeEvent, PrDetail, ReviewState};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

pub const EVENT_NAMES: [&str; 8] = [
    "ReviewRequested",
    "ReviewSubmitted",
    "CommentAdded",
    "ChecksCompleted",
    "PushedToPr",
    "PrMerged",
    "PrClosed",
    "MergeConflict",
];

/// Variables available in prompt templates (`{{name}}`).
pub const TEMPLATE_VARS: &[&str] = &[
    "forge",
    "me",
    "repo",
    "repo.owner",
    "repo.name",
    "pr.number",
    "pr.title",
    "pr.url",
    "pr.author",
    "pr.body",
    "pr.state",
    "pr.draft",
    "pr.head_sha",
    "pr.head_ref",
    "pr.base_ref",
    "pr.requested_reviewers",
    "event.name",
    "event.state",
    "event.author",
    "event.conclusion",
    "event.head_sha",
    "event.review_id",
    "event.comment_id",
    "checks.conclusion",
    "checks.failed",
    "checks.failed_count",
    "checks.total",
    "review.body",
    "review.comments",
    "feedback.open_threads",
];

/// Canonical event name for `s` (`ReviewRequested`, `review_requested`, `reviewrequested`).
pub fn canonical_event(s: &str) -> Option<&'static str> {
    let norm: String = s
        .chars()
        .filter(|c| *c != '_' && *c != '-' && !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    EVENT_NAMES
        .iter()
        .find(|n| n.to_ascii_lowercase() == norm)
        .copied()
}

// ---------------------------------------------------------------------------------------------
// rules.toml schema

/// A string or a list of strings (any-of).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Any(pub Vec<String>);

impl<'de> Deserialize<'de> for Any {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum OneOrMany {
            One(String),
            Many(Vec<String>),
        }
        Ok(Any(match OneOrMany::deserialize(d)? {
            OneOrMany::One(s) => vec![s],
            OneOrMany::Many(v) => v,
        }))
    }
}

/// `when = { ... }`: every present matcher must match.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Matchers {
    /// A tag (`watch`/`mute`/`priority`) on the PR author.
    pub author_tag: Option<Any>,
    /// Glob on `owner/repo` (`*`, `?`), case-insensitive.
    pub repo: Option<Any>,
    /// My role on the PR: `author` | `reviewer` | `mentioned` | `watching`.
    pub role: Option<Any>,
    /// `ReviewSubmitted`: the review state; other events: the PR state (`open`/`closed`/`merged`).
    pub state: Option<Any>,
    /// `ChecksCompleted`: the conclusion; other events: the PR's current checks conclusion.
    pub conclusion: Option<Any>,
    /// Login of the PR author.
    pub author: Option<Any>,
    /// Login that caused the event (review/comment author).
    pub actor: Option<Any>,
    /// The `orochi-status` (`needs_input` | `done` | `idle` | `blocked` | `waiting`) the task this rule's
    /// action would act on ended its last turn with. No such task, or one without a status,
    /// never matches.
    pub agent_status: Option<Any>,
    /// `ReviewSubmitted`: whether the review gives me something to respond to: it requests
    /// changes, or has a body or inline comments (an approval with nits counts). Other events
    /// never match while it is set.
    pub feedback: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StartTaskArgs {
    /// `review` (default) | `triage` | `work`.
    pub kind: Option<String>,
    /// Template file (relative to the config dir / `prompts/`) or inline text.
    pub prompt: Option<String>,
    /// Legacy option from when drafts existed; accepted and ignored.
    pub draft_only: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WakeTaskArgs {
    pub prompt: Option<String>,
    /// Only wake a task of this kind: `review` (review/triage tasks) or `work` (everything
    /// else). Default: the PR's newest open task of any kind.
    pub kind: Option<String>,
    /// Start a task (of `kind`, default work) when the PR has none to wake. Default true.
    pub start_if_missing: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NotifyArgs {
    pub title: Option<String>,
    pub body: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TagArgs {
    /// `watch` | `mute` | `priority`: added to the PR author.
    pub tag: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RawAction {
    StartTask(StartTaskArgs),
    WakeTask(WakeTaskArgs),
    Notify(NotifyArgs),
    Tag(TagArgs),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRule {
    name: String,
    on: String,
    #[serde(default = "yes")]
    enabled: bool,
    max_per_hour: Option<u32>,
    debounce_secs: Option<u64>,
    #[serde(default)]
    when: toml::Table,
    #[serde(rename = "do")]
    action: toml::Table,
}

fn yes() -> bool {
    true
}

// ---------------------------------------------------------------------------------------------
// compiled rules

/// An action with its templates resolved to text.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    StartTask {
        kind: TaskKind,
        prompt: String,
    },
    WakeTask {
        prompt: String,
        /// `Some(Review)` = review/triage tasks only, `Some(Work)` = any other kind.
        kind: Option<TaskKind>,
        start_if_missing: bool,
    },
    Notify {
        title: String,
        body: String,
    },
    Tag {
        tag: PersonTag,
    },
}

impl Action {
    pub fn name(&self) -> &'static str {
        match self {
            Action::StartTask { .. } => "start_task",
            Action::WakeTask { .. } => "wake_task",
            Action::Notify { .. } => "notify",
            Action::Tag { .. } => "tag",
        }
    }
}

#[derive(Debug, Clone)]
pub struct CompiledRule {
    pub name: String,
    pub on: String,
    pub file_enabled: bool,
    pub max_per_hour: u32,
    /// Coalesce matching events per PR: act once, with the latest event, after this many
    /// quiet seconds (0 = act at once).
    pub debounce_secs: u64,
    /// Built in (from `[pr_commands]`), not from `rules.toml`.
    pub builtin: bool,
    pub when: Matchers,
    pub when_json: Value,
    pub do_json: Value,
    /// `None` iff `error` is set.
    pub action: Option<Action>,
    pub error: Option<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ParsedRules {
    pub rules: Vec<CompiledRule>,
    /// The file could not be parsed at all (the caller keeps the previous rules).
    pub file_error: Option<String>,
}

fn one_of(field: &str, vals: &Option<Any>, allowed: &[&str]) -> Result<(), String> {
    if let Some(Any(v)) = vals {
        if v.is_empty() {
            return Err(format!("`{field}` must not be empty"));
        }
        for x in v {
            if !allowed.iter().any(|a| a.eq_ignore_ascii_case(x)) {
                return Err(format!(
                    "`{field}` has unknown value {x:?} (expected one of: {})",
                    allowed.join(", ")
                ));
            }
        }
    }
    Ok(())
}

impl Matchers {
    pub fn validate(&self) -> Result<(), String> {
        one_of(
            "author_tag",
            &self.author_tag,
            &["watch", "mute", "priority"],
        )?;
        one_of(
            "role",
            &self.role,
            &["author", "reviewer", "mentioned", "watching"],
        )?;
        one_of(
            "state",
            &self.state,
            &[
                "approved",
                "changes_requested",
                "commented",
                "dismissed",
                "pending",
                "open",
                "closed",
                "merged",
            ],
        )?;
        one_of(
            "conclusion",
            &self.conclusion,
            &["success", "failure", "pending", "none"],
        )?;
        one_of(
            "agent_status",
            &self.agent_status,
            &["needs_input", "done", "idle", "blocked", "waiting"],
        )?;
        for (f, v) in [
            ("repo", &self.repo),
            ("author", &self.author),
            ("actor", &self.actor),
        ] {
            if v.as_ref().is_some_and(|a| a.0.is_empty()) {
                return Err(format!("`{f}` must not be empty"));
            }
        }
        Ok(())
    }
}

/// Everything a rule can match on.
pub struct MatchCtx<'a> {
    pub event: &'a ForgeEvent,
    pub detail: &'a PrDetail,
    pub role: PrRole,
    pub author_tags: &'a [PersonTag],
    /// Status of the task the rule's action would act on (see [`Matchers::agent_status`]);
    /// `None` when there is no such task or it has no status. The engine resolves it only for
    /// rules that use the matcher.
    pub agent_status: Option<AgentStatus>,
}

fn snake<T: Serialize>(v: &T) -> String {
    match serde_json::to_value(v) {
        Ok(Value::String(s)) => s,
        _ => String::new(),
    }
}

/// Glob with `*` (any run) and `?` (one char), case-insensitive.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn event_state(ev: &ForgeEvent, d: &PrDetail) -> String {
    match ev {
        ForgeEvent::ReviewSubmitted { state, .. } => snake(state),
        _ => snake(&d.state),
    }
}

fn event_conclusion(ev: &ForgeEvent, d: &PrDetail) -> String {
    match ev {
        ForgeEvent::ChecksCompleted { conclusion, .. } => snake(conclusion),
        _ => snake(&d.checks.conclusion),
    }
}

fn event_actor(ev: &ForgeEvent) -> Option<&str> {
    match ev {
        ForgeEvent::ReviewSubmitted { author, .. } | ForgeEvent::CommentAdded { author, .. } => {
            Some(author)
        }
        _ => None,
    }
}

fn any_eq(a: &Option<Any>, got: &str) -> bool {
    a.as_ref()
        .is_none_or(|a| a.0.iter().any(|x| x.eq_ignore_ascii_case(got)))
}

impl Matchers {
    pub fn matches(&self, c: &MatchCtx<'_>) -> bool {
        self.mismatch(c).is_none()
    }

    /// The first `when` clause that rejects `c` (for logs), `None` when all match.
    pub fn mismatch(&self, c: &MatchCtx<'_>) -> Option<&'static str> {
        if let Some(a) = &self.author_tag {
            let tags: Vec<String> = c.author_tags.iter().map(snake).collect();
            if !a
                .0
                .iter()
                .any(|x| tags.iter().any(|t| t.eq_ignore_ascii_case(x)))
            {
                return Some("author_tag");
            }
        }
        if let Some(a) = &self.repo {
            let full = c.detail.pr.full_repo();
            if !a.0.iter().any(|g| glob_match(g, &full)) {
                return Some("repo");
            }
        }
        if !any_eq(&self.role, &snake(&c.role)) {
            return Some("role");
        }
        if !any_eq(&self.state, &event_state(c.event, c.detail)) {
            return Some("state");
        }
        if !any_eq(&self.conclusion, &event_conclusion(c.event, c.detail)) {
            return Some("conclusion");
        }
        if !any_eq(&self.author, &c.detail.author) {
            return Some("author");
        }
        if let Some(a) = &self.actor {
            match event_actor(c.event) {
                Some(who) if a.0.iter().any(|x| x.eq_ignore_ascii_case(who)) => {}
                _ => return Some("actor"),
            }
        }
        if let Some(a) = &self.agent_status {
            match c.agent_status {
                Some(s) if a.0.iter().any(|x| x.eq_ignore_ascii_case(s.as_str())) => {}
                _ => return Some("agent_status"),
            }
        }
        if let Some(want) = self.feedback {
            if review_feedback(c.event, c.detail) != Some(want) {
                return Some("feedback");
            }
        }
        None
    }

    /// What the event had for `clause` (for the log line of a rule that did not match).
    pub fn clause_value(clause: &str, c: &MatchCtx<'_>) -> String {
        match clause {
            "author_tag" => c
                .author_tags
                .iter()
                .map(snake)
                .collect::<Vec<_>>()
                .join(","),
            "repo" => c.detail.pr.full_repo(),
            "role" => snake(&c.role),
            "state" => event_state(c.event, c.detail),
            "conclusion" => event_conclusion(c.event, c.detail),
            "author" => c.detail.author.clone(),
            "actor" => event_actor(c.event).unwrap_or("").to_string(),
            "agent_status" => c
                .agent_status
                .map(|s| s.as_str().to_string())
                .unwrap_or_else(|| "none".into()),
            "feedback" => review_feedback(c.event, c.detail)
                .map(|b| b.to_string())
                .unwrap_or_else(|| "not a review".into()),
            _ => String::new(),
        }
    }
}

/// For a `ReviewSubmitted`, whether the review asks for something (see [`Matchers::feedback`]);
/// `None` for other events.
fn review_feedback(ev: &ForgeEvent, d: &PrDetail) -> Option<bool> {
    let ForgeEvent::ReviewSubmitted {
        state, review_id, ..
    } = ev
    else {
        return None;
    };
    if *state == ReviewState::ChangesRequested {
        return Some(true);
    }
    let body = d
        .reviews
        .iter()
        .find(|r| r.id == *review_id)
        .is_some_and(|r| !r.body.trim().is_empty());
    let inline = d
        .threads
        .iter()
        .flat_map(|t| &t.comments)
        .any(|c| c.review_id == Some(*review_id));
    Some(body || inline)
}

// ---------------------------------------------------------------------------------------------
// templates

/// Substitute `{{var}}` (whitespace inside the braces is ignored). Unknown variables render as
/// empty. Substituted values are never re-scanned, so untrusted PR text cannot inject variables.
pub fn render(template: &str, vars: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(i) = rest.find("{{") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        match after.find("}}") {
            Some(j) => {
                let name = after[..j].trim();
                if let Some(v) = vars.get(name) {
                    out.push_str(v);
                }
                rest = &after[j + 2..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// Names used by `{{...}}` placeholders in `template`.
pub fn used_vars(template: &str) -> Vec<String> {
    let mut v = Vec::new();
    let mut rest = template;
    while let Some(i) = rest.find("{{") {
        let after = &rest[i + 2..];
        match after.find("}}") {
            Some(j) => {
                v.push(after[..j].trim().to_string());
                rest = &after[j + 2..];
            }
            None => break,
        }
    }
    v
}

fn clip(s: &str, n: usize) -> String {
    let mut t: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        t.push('…');
    }
    t
}

fn first_line(s: &str, n: usize) -> String {
    clip(s.trim().lines().next().unwrap_or(""), n)
}

/// Template variables for an event. Values that originate from the forge (titles, bodies,
/// comments, branch names) are untrusted text.
pub fn template_vars(
    forge: &str,
    me: &str,
    ev: &ForgeEvent,
    d: &PrDetail,
) -> HashMap<String, String> {
    let mut m: HashMap<String, String> = HashMap::new();
    let mut put = |k: &str, v: String| {
        m.insert(k.to_string(), v);
    };
    put("forge", forge.to_string());
    put("me", me.to_string());
    put("repo", d.pr.full_repo());
    put("repo.owner", d.pr.owner.clone());
    put("repo.name", d.pr.repo.clone());
    put("pr.number", d.pr.number.to_string());
    put("pr.title", d.title.clone());
    put("pr.url", d.html_url.clone());
    put("pr.author", d.author.clone());
    put("pr.body", clip(&d.body, 4000));
    put("pr.state", snake(&d.state));
    put("pr.draft", d.draft.to_string());
    put("pr.head_sha", d.head_sha.clone());
    put("pr.head_ref", d.head_ref.clone());
    put("pr.base_ref", d.base_ref.clone());
    put("pr.requested_reviewers", d.requested_reviewers.join(", "));
    put("event.name", ev.name().to_string());
    put("event.state", event_state(ev, d));
    put("event.author", event_actor(ev).unwrap_or("").to_string());
    put("event.conclusion", event_conclusion(ev, d));
    put(
        "event.head_sha",
        match ev {
            ForgeEvent::PushedToPr { head_sha, .. }
            | ForgeEvent::ChecksCompleted { head_sha, .. }
            | ForgeEvent::MergeConflict { head_sha, .. } => head_sha.clone(),
            _ => d.head_sha.clone(),
        },
    );
    let (review_id, comment_id) = match ev {
        ForgeEvent::ReviewSubmitted { review_id, .. } => (Some(*review_id), None),
        ForgeEvent::CommentAdded { comment_id, .. } => (None, Some(*comment_id)),
        _ => (None, None),
    };
    put(
        "event.review_id",
        review_id.map(|i| i.to_string()).unwrap_or_default(),
    );
    put(
        "event.comment_id",
        comment_id.map(|i| i.to_string()).unwrap_or_default(),
    );
    put("checks.conclusion", snake(&d.checks.conclusion));
    put("checks.failed", d.checks.failed_names.join(", "));
    put("checks.failed_count", d.checks.failed.to_string());
    put("checks.total", d.checks.total.to_string());
    let review = review_id.and_then(|id| d.reviews.iter().find(|r| r.id == id));
    put(
        "review.body",
        review.map(|r| clip(&r.body, 4000)).unwrap_or_default(),
    );
    let inline: Vec<String> = d
        .threads
        .iter()
        .flat_map(|t| {
            t.comments
                .iter()
                .filter(move |c| review_id.is_some() && c.review_id == review_id)
                .map(move |c| {
                    format!(
                        "- {}:{} (@{}): {}",
                        t.path,
                        t.line.map(|l| l.to_string()).unwrap_or_else(|| "?".into()),
                        c.author,
                        first_line(&c.body, 300)
                    )
                })
        })
        .collect();
    put("review.comments", inline.join("\n"));
    let open: Vec<String> = d
        .threads
        .iter()
        .filter(|t| !t.is_resolved)
        .map(|t| {
            let c = t.comments.first();
            format!(
                "- {}:{} (@{}): {}",
                t.path,
                t.line.map(|l| l.to_string()).unwrap_or_else(|| "?".into()),
                c.map(|c| c.author.as_str()).unwrap_or("?"),
                c.map(|c| first_line(&c.body, 300)).unwrap_or_default()
            )
        })
        .collect();
    put("feedback.open_threads", open.join("\n"));
    m
}

// ---------------------------------------------------------------------------------------------
// loading

/// Longest accepted `debounce_secs`.
pub const MAX_DEBOUNCE_SECS: u64 = 3600;

/// A prompt that starts with `/` is a slash command for the agent (e.g. `/respond-pr`).
pub fn is_slash_command(prompt: &str) -> bool {
    prompt.trim_start().starts_with('/')
}

/// The message an agent gets about a PR: the configured prompt and the PR URL, nothing else, so
/// a phrase such as `Review this PR` can trigger the user's own skills. Prompts are static text:
/// nothing from the forge is spliced in, so other people's words only ever reach the agent
/// through its own tool calls (`gh`), where they read as data; the safety guidance for that is
/// in the session's system prompt (`worktrees::pr_session_prompt`).
///
/// - a slash command (`/review-pr`) gets the URL as its argument: `/review-pr <url>`;
/// - a one-line prompt ending in punctuation (`:` `.` `?` `!` `;` `,`) gets ` <url>`;
/// - any other one-line prompt gets `: <url>` (`Review this PR` -> `Review this PR: <url>`);
/// - a multi-line prompt (a rules prompt file) gets the URL on a line of its own after a blank
///   line.
pub fn agent_prompt(prompt: &str, pr_url: &str) -> String {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return pr_url.to_string();
    }
    if prompt.contains('\n') && !is_slash_command(prompt) {
        return format!("{prompt}\n\n{pr_url}");
    }
    if is_slash_command(prompt) || prompt.ends_with([':', '.', '?', '!', ';', ',']) {
        return format!("{prompt} {pr_url}");
    }
    format!("{prompt}: {pr_url}")
}

/// Agent prompts (`start_task`, `wake_task`, `[pr_commands]`) are static: no `{{...}}`.
pub fn check_static_prompt(prompt: &str) -> Result<(), String> {
    if prompt.contains("{{") {
        return Err(
            "agent prompts are static text without {{...}} variables: orochi appends the PR URL \
             (as the argument of a slash command) and the agent reads titles, bodies, comments \
             and checks itself with `gh`"
                .into(),
        );
    }
    Ok(())
}

fn check_action_prompt(action: &Action) -> Result<(), String> {
    match action {
        Action::StartTask { prompt, .. } | Action::WakeTask { prompt, .. } => {
            check_static_prompt(prompt)
        }
        _ => Ok(()),
    }
}

/// Name of the built-in "respond to reviews on my PRs" rule.
pub const BUILTIN_RESPOND: &str = "respond to reviews on my PRs";
/// Name of the built-in "re-review after new pushes" rule.
pub const BUILTIN_RE_REVIEW: &str = "re-review after new pushes";
/// Name of the built-in "resume after CI finishes" rule.
pub const BUILTIN_CI_FINISHED: &str = "resume after CI finishes";
/// Name of the built-in "resolve merge conflicts" rule.
pub const BUILTIN_CONFLICTS: &str = "resolve merge conflicts";

/// Rules implied by `[pr_commands]`, placed after the file's rules. A file rule with the same
/// name replaces a built-in one; an empty command leaves it out.
pub fn builtin_rules(
    cmds: &orochi_core::config::PrCommandsConfig,
    max_per_hour: u32,
) -> Vec<CompiledRule> {
    let debounce = cmds.debounce_secs.min(MAX_DEBOUNCE_SECS);
    // Several PRs can be reviewed in an hour; keep the per-rule cap from silently dropping one.
    let max_per_hour = max_per_hour.max(20);
    let mk = |name: &str,
              on: &str,
              when: Matchers,
              when_json: Value,
              prompt: &str,
              kind: TaskKind,
              start_if_missing: bool| {
        let action = Action::WakeTask {
            prompt: prompt.trim().to_string(),
            kind: Some(kind),
            start_if_missing,
        };
        let warnings = Vec::new();
        let error = check_action_prompt(&action).err();
        CompiledRule {
            name: name.to_string(),
            on: on.to_string(),
            file_enabled: true,
            max_per_hour,
            debounce_secs: debounce,
            builtin: true,
            when,
            when_json,
            do_json: serde_json::json!({"wake_task": {
                "prompt": prompt.trim(),
                "kind": if kind == TaskKind::Review { "review" } else { "work" },
                "start_if_missing": start_if_missing,
            }}),
            action: if error.is_some() { None } else { Some(action) },
            error,
            warnings,
        }
    };
    let any = |v: &[&str]| Some(Any(v.iter().map(|s| s.to_string()).collect()));
    let mut out = Vec::new();
    if !cmds.respond.trim().is_empty() {
        out.push(mk(
            BUILTIN_RESPOND,
            "ReviewSubmitted",
            Matchers {
                role: any(&["author"]),
                feedback: Some(true),
                ..Default::default()
            },
            serde_json::json!({"role": "author", "feedback": true}),
            &cmds.respond,
            TaskKind::Work,
            false,
        ));
    }
    if !cmds.re_review.trim().is_empty() {
        out.push(mk(
            BUILTIN_RE_REVIEW,
            "PushedToPr",
            Matchers {
                role: any(&["reviewer"]),
                state: any(&["open"]),
                ..Default::default()
            },
            serde_json::json!({"role": "reviewer", "state": "open"}),
            &cmds.re_review,
            TaskKind::Review,
            false,
        ));
    }
    if !cmds.ci_finished.trim().is_empty() {
        out.push(mk(
            BUILTIN_CI_FINISHED,
            "ChecksCompleted",
            Matchers {
                role: any(&["author"]),
                agent_status: any(&["waiting"]),
                ..Default::default()
            },
            serde_json::json!({"role": "author", "agent_status": "waiting"}),
            &cmds.ci_finished,
            TaskKind::Work,
            false,
        ));
    }
    if !cmds.conflicts.trim().is_empty() {
        out.push(mk(
            BUILTIN_CONFLICTS,
            "MergeConflict",
            Matchers {
                role: any(&["author"]),
                ..Default::default()
            },
            serde_json::json!({"role": "author"}),
            &cmds.conflicts,
            TaskKind::Work,
            false,
        ));
    }
    out
}

fn looks_like_path(p: &str) -> bool {
    !p.contains('\n')
        && p.len() <= 200
        && !p.trim().contains(char::is_whitespace)
        && (p.ends_with(".md") || p.ends_with(".txt") || p.ends_with(".tmpl"))
}

/// Resolve a `prompt` value: inline text, or a file under the config dir (also tried under its
/// `prompts/` subdirectory). Absolute paths and `..` are rejected.
pub fn load_prompt(config_dir: &Path, prompt: &str) -> Result<String, String> {
    if !looks_like_path(prompt) {
        return Ok(prompt.to_string());
    }
    let rel = Path::new(prompt);
    if rel.is_absolute()
        || rel
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::Prefix(_)))
    {
        return Err(format!(
            "prompt path {prompt:?} must be relative to the config dir without `..`"
        ));
    }
    let candidates: [PathBuf; 2] = [config_dir.join(rel), config_dir.join("prompts").join(rel)];
    for c in &candidates {
        if c.is_file() {
            return std::fs::read_to_string(c)
                .map_err(|e| format!("reading prompt {}: {e}", c.display()));
        }
    }
    Err(format!(
        "prompt file {prompt:?} not found under {}",
        config_dir.display()
    ))
}

fn default_prompt(kind: TaskKind) -> &'static str {
    match kind {
        TaskKind::Review | TaskKind::Triage => "Review this PR",
        _ => "There is new activity on this PR",
    }
}

fn parse_kind(s: &str) -> Result<TaskKind, String> {
    match s.to_ascii_lowercase().as_str() {
        "review" => Ok(TaskKind::Review),
        "triage" => Ok(TaskKind::Triage),
        "work" => Ok(TaskKind::Work),
        o => Err(format!(
            "unknown task kind {o:?} (expected review, triage or work)"
        )),
    }
}

fn compile_action(
    raw: RawAction,
    config_dir: &Path,
    warnings: &mut Vec<String>,
) -> Result<Action, String> {
    let mut check_vars = |text: &str, what: &str| {
        for v in used_vars(text) {
            if !TEMPLATE_VARS.contains(&v.as_str()) {
                warnings.push(format!("{what}: unknown template variable {{{{{v}}}}}"));
            }
        }
    };
    match raw {
        RawAction::StartTask(a) => {
            let kind = parse_kind(a.kind.as_deref().unwrap_or("review"))?;
            let prompt = match a.prompt.as_deref() {
                Some(p) => load_prompt(config_dir, p)?,
                None => default_prompt(kind).to_string(),
            };
            Ok(Action::StartTask { kind, prompt })
        }
        RawAction::WakeTask(a) => {
            let prompt = match a.prompt.as_deref() {
                Some(p) => load_prompt(config_dir, p)?,
                None => default_prompt(TaskKind::Work).to_string(),
            };
            let kind = match a.kind.as_deref().map(str::to_ascii_lowercase).as_deref() {
                None => None,
                Some("review") | Some("triage") => Some(TaskKind::Review),
                Some("work") => Some(TaskKind::Work),
                Some(o) => {
                    return Err(format!(
                        "unknown wake_task kind {o:?} (expected review or work)"
                    ))
                }
            };
            Ok(Action::WakeTask {
                prompt,
                kind,
                start_if_missing: a.start_if_missing.unwrap_or(true),
            })
        }
        RawAction::Notify(a) => {
            let title = a
                .title
                .unwrap_or_else(|| "{{event.name}}: {{repo}}#{{pr.number}}".into());
            let body = a.body.unwrap_or_else(|| "{{pr.title}}".into());
            check_vars(&title, "notify title");
            check_vars(&body, "notify body");
            Ok(Action::Notify { title, body })
        }
        RawAction::Tag(a) => {
            let t = a.tag.ok_or("tag action needs `tag`")?;
            let tag = serde_json::from_value::<PersonTag>(Value::String(t.to_ascii_lowercase()))
                .map_err(|_| format!("unknown tag {t:?} (expected watch, mute or priority)"))?;
            Ok(Action::Tag { tag })
        }
    }
}

/// Parse and validate `rules.toml` text. A syntax error sets `file_error`; an invalid rule is
/// kept (so the UI can show why) with `error` set and never fires.
pub fn parse_rules(text: &str, config_dir: &Path, default_max_per_hour: u32) -> ParsedRules {
    let doc: toml::Table = match toml::from_str(text) {
        Ok(d) => d,
        Err(e) => {
            return ParsedRules {
                rules: vec![],
                file_error: Some(e.to_string()),
            }
        }
    };
    let mut out = ParsedRules::default();
    let entries = match doc.get("rule") {
        None => vec![],
        Some(toml::Value::Array(a)) => a.clone(),
        Some(_) => {
            out.file_error = Some("`rule` must be an array of tables ([[rule]])".into());
            return out;
        }
    };
    for k in doc.keys().filter(|k| k.as_str() != "rule") {
        tracing::warn!(key = %k, "unknown top-level key in rules.toml ignored");
    }
    let mut seen: HashSet<String> = HashSet::new();
    for (i, entry) in entries.into_iter().enumerate() {
        let label = entry
            .get("name")
            .and_then(|n| n.as_str())
            .map(str::to_string)
            .unwrap_or_else(|| format!("rule #{}", i + 1));
        let when_json = entry
            .get("when")
            .and_then(|w| serde_json::to_value(w).ok())
            .unwrap_or_else(|| Value::Object(Default::default()));
        let do_json = entry
            .get("do")
            .and_then(|w| serde_json::to_value(w).ok())
            .unwrap_or(Value::Null);
        let mut rule = CompiledRule {
            name: label.clone(),
            on: entry
                .get("on")
                .and_then(|o| o.as_str())
                .unwrap_or("")
                .to_string(),
            file_enabled: entry
                .get("enabled")
                .and_then(|e| e.as_bool())
                .unwrap_or(true),
            max_per_hour: default_max_per_hour,
            debounce_secs: 0,
            builtin: false,
            when: Matchers::default(),
            when_json,
            do_json,
            action: None,
            error: None,
            warnings: vec![],
        };
        let compiled = (|| -> Result<(), String> {
            let raw: RawRule = entry
                .try_into()
                .map_err(|e: toml::de::Error| e.to_string())?;
            if raw.name.trim().is_empty() {
                return Err("rule name must not be empty".into());
            }
            if !seen.insert(raw.name.clone()) {
                return Err(format!("duplicate rule name {:?}", raw.name));
            }
            rule.on = canonical_event(&raw.on)
                .ok_or_else(|| {
                    format!(
                        "unknown event {:?} (expected one of: {})",
                        raw.on,
                        EVENT_NAMES.join(", ")
                    )
                })?
                .to_string();
            rule.file_enabled = raw.enabled;
            if let Some(m) = raw.max_per_hour {
                rule.max_per_hour = m;
            }
            rule.debounce_secs = raw.debounce_secs.unwrap_or(0).min(MAX_DEBOUNCE_SECS);
            rule.when = toml::Value::Table(raw.when)
                .try_into()
                .map_err(|e: toml::de::Error| format!("when: {e}"))?;
            rule.when.validate()?;
            let act: RawAction =
                toml::Value::Table(raw.action)
                    .try_into()
                    .map_err(|e: toml::de::Error| {
                        format!(
                            "do: {e} (expected exactly one of start_task, wake_task, notify, tag)"
                        )
                    })?;
            let action = compile_action(act, config_dir, &mut rule.warnings)?;
            check_action_prompt(&action)?;
            rule.action = Some(action);
            Ok(())
        })();
        if let Err(e) = compiled {
            rule.error = Some(e);
            rule.action = None;
        }
        out.rules.push(rule);
    }
    out
}

/// A cheap change signature of `rules.toml` and the files under `prompts/` (for hot reload).
pub fn file_signature(
    rules_path: &Path,
    config_dir: &Path,
) -> Vec<(PathBuf, std::time::SystemTime)> {
    let mut v = Vec::new();
    let mut add = |p: PathBuf| {
        if let Ok(m) = std::fs::metadata(&p).and_then(|m| m.modified()) {
            v.push((p, m));
        }
    };
    add(rules_path.to_path_buf());
    if let Ok(rd) = std::fs::read_dir(config_dir.join("prompts")) {
        let mut files: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        files.sort();
        for f in files {
            add(f);
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use orochi_forge::{
        ChecksConclusion, ChecksSummary, PrRef, PrState, Review, ReviewState, ReviewThread,
        ThreadComment,
    };

    fn detail() -> PrDetail {
        PrDetail {
            pr: PrRef::new("Acme", "widgets", 42),
            title: "Add retry".into(),
            body: "body".into(),
            author: "alice".into(),
            state: PrState::Open,
            head_sha: "abc123".into(),
            head_ref: "alice/retry".into(),
            base_ref: "main".into(),
            html_url: "https://x/pull/42".into(),
            updated_at: Utc::now(),
            requested_reviewers: vec!["me".into()],
            reviews: vec![Review {
                id: 7,
                author: "bob".into(),
                state: ReviewState::ChangesRequested,
                body: "please fix".into(),
                ..Default::default()
            }],
            threads: vec![ReviewThread {
                id: "t".into(),
                path: "src/a.rs".into(),
                line: Some(14),
                comments: vec![ThreadComment {
                    id: 1,
                    author: "bob".into(),
                    body: "rename this\nmore".into(),
                    review_id: Some(7),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            checks: ChecksSummary {
                total: 3,
                passed: 2,
                failed: 1,
                pending: 0,
                conclusion: ChecksConclusion::Failure,
                failed_names: vec!["ci/test".into(), "ci/lint".into()],
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn ctx<'a>(
        ev: &'a ForgeEvent,
        d: &'a PrDetail,
        role: PrRole,
        tags: &'a [PersonTag],
    ) -> MatchCtx<'a> {
        MatchCtx {
            event: ev,
            detail: d,
            role,
            author_tags: tags,
            agent_status: None,
        }
    }

    fn when(toml_text: &str) -> Matchers {
        let m: Matchers = toml::from_str(toml_text).unwrap();
        m.validate().unwrap();
        m
    }

    #[test]
    fn feedback_matcher_takes_approvals_with_nits_but_not_bare_ones() {
        let m = when("feedback = true");
        let review = |state: ReviewState, body: &str, inline: bool| {
            let mut d = detail();
            d.reviews = vec![Review {
                id: 9,
                author: "bob".into(),
                state,
                body: body.into(),
                ..Default::default()
            }];
            d.threads[0].comments[0].review_id = inline.then_some(9);
            let ev = ForgeEvent::ReviewSubmitted {
                pr: d.pr.clone(),
                state,
                author: "bob".into(),
                review_id: 9,
            };
            let c = ctx(&ev, &d, PrRole::Author, &[]);
            (
                m.matches(&c),
                m.mismatch(&c).map(|k| Matchers::clause_value(k, &c)),
            )
        };
        assert!(review(ReviewState::Approved, "", true).0, "inline nits");
        assert!(review(ReviewState::Approved, "lgtm, one nit", false).0);
        assert_eq!(
            review(ReviewState::Approved, " ", false),
            (false, Some("false".into())),
            "a bare approval"
        );
        assert!(review(ReviewState::ChangesRequested, "", false).0);
        assert!(!review(ReviewState::Commented, "", false).0);
        // Not a review: never matches while set.
        let d = detail();
        let rr = ForgeEvent::ReviewRequested { pr: d.pr.clone() };
        let c = ctx(&rr, &d, PrRole::Author, &[]);
        assert_eq!(m.mismatch(&c), Some("feedback"));
        assert_eq!(Matchers::clause_value("feedback", &c), "not a review");
        // The log names what the state clause saw.
        let ev = ForgeEvent::ReviewSubmitted {
            pr: d.pr.clone(),
            state: ReviewState::Approved,
            author: "bob".into(),
            review_id: 7,
        };
        let c = ctx(&ev, &d, PrRole::Author, &[]);
        assert_eq!(Matchers::clause_value("state", &c), "approved");
    }

    #[test]
    fn agent_status_matcher() {
        let d = detail();
        let cc = ForgeEvent::ChecksCompleted {
            pr: d.pr.clone(),
            conclusion: ChecksConclusion::Success,
            head_sha: "abc123".into(),
        };
        let m = when(r#"agent_status = ["waiting", "blocked"]"#);
        let with = |s: Option<AgentStatus>| {
            let mut c = ctx(&cc, &d, PrRole::Author, &[]);
            c.agent_status = s;
            m.matches(&c)
        };
        assert!(with(Some(AgentStatus::Waiting)));
        assert!(with(Some(AgentStatus::Blocked)));
        assert!(!with(Some(AgentStatus::Done)));
        assert!(!with(None), "no task or no status never matches");
        assert!(Matchers::default().matches(&ctx(&cc, &d, PrRole::Author, &[])));
        let bad: Matchers = toml::from_str(r#"agent_status = "sleepy""#).unwrap();
        assert!(bad.validate().is_err());
    }

    #[test]
    fn each_matcher() {
        let d = detail();
        let pr = d.pr.clone();
        let rr = ForgeEvent::ReviewRequested { pr: pr.clone() };
        let rs = ForgeEvent::ReviewSubmitted {
            pr: pr.clone(),
            state: ReviewState::ChangesRequested,
            author: "bob".into(),
            review_id: 7,
        };
        let cc = ForgeEvent::ChecksCompleted {
            pr: pr.clone(),
            conclusion: ChecksConclusion::Failure,
            head_sha: "abc123".into(),
        };
        let watch = [PersonTag::Watch];

        // empty matches everything
        assert!(Matchers::default().matches(&ctx(&rr, &d, PrRole::Reviewer, &[])));
        // author_tag
        let m = when(r#"author_tag = "watch""#);
        assert!(m.matches(&ctx(&rr, &d, PrRole::Reviewer, &watch)));
        assert!(!m.matches(&ctx(&rr, &d, PrRole::Reviewer, &[])));
        assert!(!m.matches(&ctx(&rr, &d, PrRole::Reviewer, &[PersonTag::Mute])));
        // The log names the clause that failed.
        assert_eq!(
            m.mismatch(&ctx(&rr, &d, PrRole::Reviewer, &[])),
            Some("author_tag")
        );
        assert_eq!(
            when(r#"role = "author""#).mismatch(&ctx(&rr, &d, PrRole::Reviewer, &[])),
            Some("role")
        );
        assert_eq!(m.mismatch(&ctx(&rr, &d, PrRole::Reviewer, &watch)), None);
        let m = when(r#"author_tag = ["mute", "watch"]"#);
        assert!(m.matches(&ctx(&rr, &d, PrRole::Reviewer, &watch)));
        // repo glob (case-insensitive)
        assert!(when(r#"repo = "acme/*""#).matches(&ctx(&rr, &d, PrRole::Reviewer, &[])));
        assert!(when(r#"repo = "*""#).matches(&ctx(&rr, &d, PrRole::Reviewer, &[])));
        assert!(when(r#"repo = "*/wid?ets""#).matches(&ctx(&rr, &d, PrRole::Reviewer, &[])));
        assert!(!when(r#"repo = "other/*""#).matches(&ctx(&rr, &d, PrRole::Reviewer, &[])));
        assert!(when(r#"repo = ["x/y", "acme/widgets"]"#).matches(&ctx(
            &rr,
            &d,
            PrRole::Reviewer,
            &[]
        )));
        // role
        let m = when(r#"role = "author""#);
        assert!(m.matches(&ctx(&rs, &d, PrRole::Author, &[])));
        assert!(!m.matches(&ctx(&rs, &d, PrRole::Reviewer, &[])));
        // state: review state for ReviewSubmitted, PR state otherwise
        let m = when(r#"state = "changes_requested""#);
        assert!(m.matches(&ctx(&rs, &d, PrRole::Author, &[])));
        assert!(!m.matches(&ctx(&rr, &d, PrRole::Author, &[])));
        assert!(when(r#"state = "open""#).matches(&ctx(&rr, &d, PrRole::Author, &[])));
        // conclusion
        let m = when(r#"conclusion = "failure""#);
        assert!(m.matches(&ctx(&cc, &d, PrRole::Author, &[])));
        let ok = ForgeEvent::ChecksCompleted {
            pr: pr.clone(),
            conclusion: ChecksConclusion::Success,
            head_sha: "x".into(),
        };
        assert!(!m.matches(&ctx(&ok, &d, PrRole::Author, &[])));
        // author login
        assert!(when(r#"author = "ALICE""#).matches(&ctx(&rr, &d, PrRole::Reviewer, &[])));
        assert!(!when(r#"author = "bob""#).matches(&ctx(&rr, &d, PrRole::Reviewer, &[])));
        // actor
        let m = when(r#"actor = "bob""#);
        assert!(m.matches(&ctx(&rs, &d, PrRole::Author, &[])));
        assert!(
            !m.matches(&ctx(&rr, &d, PrRole::Author, &[])),
            "no actor on that event"
        );
        // all must match
        let m = when("role = \"author\"\nstate = \"changes_requested\"\nconclusion = \"failure\"");
        assert!(m.matches(&ctx(&rs, &d, PrRole::Author, &[])));
        assert!(!m.matches(&ctx(&rs, &d, PrRole::Reviewer, &[])));
    }

    #[test]
    fn matcher_validation() {
        assert!(toml::from_str::<Matchers>(r#"bogus = 1"#).is_err());
        let m: Matchers = toml::from_str(r#"role = "boss""#).unwrap();
        assert!(m.validate().unwrap_err().contains("role"));
        let m: Matchers = toml::from_str(r#"author_tag = "vip""#).unwrap();
        assert!(m.validate().is_err());
    }

    #[test]
    fn globs() {
        assert!(glob_match("*", "a/b"));
        assert!(glob_match("a/*", "A/b"));
        assert!(glob_match("*/b", "a/b"));
        assert!(glob_match("a*c*e", "abcde"));
        assert!(!glob_match("a*c*e", "abcdf"));
        assert!(glob_match("a?c", "abc"));
        assert!(!glob_match("a?c", "ac"));
        assert!(!glob_match("", "x"));
        assert!(glob_match("", ""));
    }

    #[test]
    fn event_names() {
        assert_eq!(canonical_event("ReviewRequested"), Some("ReviewRequested"));
        assert_eq!(canonical_event("review_requested"), Some("ReviewRequested"));
        assert_eq!(canonical_event("checks-completed"), Some("ChecksCompleted"));
        assert_eq!(canonical_event("nope"), None);
    }

    #[test]
    fn template_rendering() {
        let d = detail();
        let ev = ForgeEvent::ReviewSubmitted {
            pr: d.pr.clone(),
            state: ReviewState::ChangesRequested,
            author: "bob".into(),
            review_id: 7,
        };
        let vars = template_vars("github", "me", &ev, &d);
        let out = render(
            "{{ repo }}#{{pr.number}} {{pr.title}} by {{pr.author}} [{{event.state}}] {{checks.failed}} ({{checks.failed_count}}/{{checks.total}}) {{pr.url}}\n{{review.body}}\n{{review.comments}}\n{{feedback.open_threads}}|{{nope}}|{{unterminated",
            &vars,
        );
        assert_eq!(
            out,
            "Acme/widgets#42 Add retry by alice [changes_requested] ci/test, ci/lint (1/3) https://x/pull/42\nplease fix\n- src/a.rs:14 (@bob): rename this\n- src/a.rs:14 (@bob): rename this||{{unterminated"
        );
        // Substituted text is never re-scanned.
        let mut d2 = detail();
        d2.title = "{{pr.author}} {{me}}".into();
        let vars = template_vars("github", "me", &ev, &d2);
        assert_eq!(render("T={{pr.title}}", &vars), "T={{pr.author}} {{me}}");
        // every documented variable is actually provided
        for v in TEMPLATE_VARS {
            assert!(vars.contains_key(*v), "missing {v}");
        }
        assert_eq!(used_vars("a {{ x }} b {{y.z}}"), vec!["x", "y.z"]);
    }

    #[test]
    fn parse_spec_example_and_errors() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("prompts")).unwrap();
        std::fs::write(dir.path().join("prompts/pre-review.md"), "Review this PR.").unwrap();
        let text = r#"
[[rule]]
name = "pre-review watched authors"
on = "ReviewRequested"
when = { author_tag = "watch", repo = "*" }
do = { start_task = { kind = "review", prompt = "prompts/pre-review.md", draft_only = true } }

[[rule]]
name = "address requested changes"
on = "ReviewSubmitted"
when = { role = "author", state = "changes_requested" }
do = { notify = { title = "inline {{pr.number}} {{bogus}}" } }
max_per_hour = 2
enabled = false

[[rule]]
name = "bad event"
on = "Whatever"
do = { notify = {} }

[[rule]]
name = "legacy draft_only"
on = "ReviewRequested"
do = { start_task = { draft_only = false } }

[[rule]]
name = "two actions"
on = "ReviewRequested"
do = { notify = {}, tag = { tag = "watch" } }

[[rule]]
name = "missing prompt file"
on = "PrMerged"
do = { start_task = { prompt = "prompts/nope.md" } }

[[rule]]
name = "escape"
on = "PrMerged"
do = { start_task = { prompt = "../secret.md" } }

[[rule]]
name = "tagger"
on = "PrMerged"
do = { tag = { tag = "priority" } }

[[rule]]
name = "tagger"
on = "PrClosed"
do = { notify = {} }
"#;
        let p = parse_rules(text, dir.path(), 5);
        assert!(p.file_error.is_none());
        assert_eq!(p.rules.len(), 9);
        let r0 = &p.rules[0];
        assert!(r0.error.is_none(), "{:?}", r0.error);
        assert_eq!(r0.on, "ReviewRequested");
        assert_eq!(r0.max_per_hour, 5);
        assert_eq!(
            r0.action,
            Some(Action::StartTask {
                kind: TaskKind::Review,
                prompt: "Review this PR.".into()
            })
        );
        assert_eq!(r0.when_json["author_tag"], "watch");
        assert!(r0.do_json["start_task"]["draft_only"].as_bool().unwrap());
        let r1 = &p.rules[1];
        assert!(!r1.file_enabled);
        assert_eq!(r1.max_per_hour, 2);
        assert_eq!(r1.warnings.len(), 1);
        assert!(r1.warnings[0].contains("bogus"));
        assert!(p.rules[2].error.as_ref().unwrap().contains("unknown event"));
        assert!(
            p.rules[3].error.is_none(),
            "draft_only is accepted and ignored"
        );
        assert!(p.rules[4].error.is_some(), "{:?}", p.rules[4]);
        assert!(p.rules[5].error.as_ref().unwrap().contains("not found"));
        assert!(p.rules[6].error.as_ref().unwrap().contains(".."));
        assert!(p.rules[7].error.is_none());
        assert_eq!(
            p.rules[7].action,
            Some(Action::Tag {
                tag: PersonTag::Priority
            })
        );
        assert!(p.rules[8].error.as_ref().unwrap().contains("duplicate"));
        for r in p.rules.iter().filter(|r| r.error.is_some()) {
            assert!(r.action.is_none());
        }

        // Syntax error: whole file rejected.
        let bad = parse_rules("[[rule]\nname=", dir.path(), 5);
        assert!(bad.file_error.is_some());
        // Empty file is fine.
        assert!(parse_rules("", dir.path(), 5).rules.is_empty());
    }
}
