//! M4 rule engine: loads `rules.toml`, consumes normalized forge events and executes actions
//! under limits (global session cap, per-rule hourly rate, per-(rule, PR, event, sha) dedupe).
//!
//! The engine can start tasks, wake tasks, notify and tag authors.

use crate::error::{ApiError, ApiResult};
use crate::rules::{self, Action, CompiledRule, MatchCtx};
use crate::state::{lock, AppState};
use orochi_core::transcript::SystemLevel;
use orochi_core::{
    now, AgentStatus, Event, FiringOutcome, PersonTag, PrKey, PrRole, RuleFiring, RuleView, Task,
    TaskId, TaskKind, Timestamp,
};
use orochi_forge::{ForgeEvent, PrDetail};
use orochi_store::NewFiring;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

/// A debounced rule fires at the latest this many times its `debounce_secs` after the first
/// matching event, however often new ones keep arriving.
const DEBOUNCE_MAX_FACTOR: u32 = 4;

/// A normalized forge event with the context rules need.
#[derive(Debug, Clone)]
pub struct ForgeNote {
    pub key: PrKey,
    pub event: ForgeEvent,
    pub detail: PrDetail,
    /// My role on the PR.
    pub role: PrRole,
    pub me: String,
}

/// The loaded `rules.toml`.
#[derive(Debug, Clone, Default)]
pub struct RuleSet {
    pub path: PathBuf,
    pub rules: Vec<CompiledRule>,
    pub loaded_at: Option<Timestamp>,
    /// The last (re)load failed to parse the file; `rules` are from the previous good load.
    pub file_error: Option<String>,
}

/// Result of `POST /api/rules/reload`.
pub struct ReloadReport {
    pub set: Arc<RuleSet>,
}

fn dedupe_key(rule: &str, n: &ForgeNote) -> String {
    let disc = match &n.event {
        ForgeEvent::ReviewSubmitted { review_id, .. } => format!(":review{review_id}"),
        ForgeEvent::CommentAdded { comment_id, .. } => format!(":comment{comment_id}"),
        _ => String::new(),
    };
    let sha = match &n.event {
        ForgeEvent::PushedToPr { head_sha, .. } | ForgeEvent::ChecksCompleted { head_sha, .. } => {
            head_sha.clone()
        }
        _ => n.detail.head_sha.clone(),
    };
    format!("{rule}|{}|{}|{sha}{disc}", n.key, n.event.name())
}

impl AppState {
    // ---- loading ---------------------------------------------------------------------------

    pub fn rule_set(&self) -> Arc<RuleSet> {
        lock(&self.rules).clone()
    }

    /// (Re)read `rules.toml`. A missing file means no rules; a syntax error keeps the previous
    /// rules and records the error.
    pub async fn reload_rules(&self) -> Arc<RuleSet> {
        let path = self.config().rules_path();
        let dir = self.config().config_dir();
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => Some(t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                let mut prev = (*self.rule_set()).clone();
                prev.path = path.clone();
                prev.file_error = Some(format!("reading {}: {e}", path.display()));
                let set = Arc::new(prev);
                *lock(&self.rules) = set.clone();
                return set;
            }
        };
        let set = match text {
            None => RuleSet {
                path: path.clone(),
                rules: self.with_builtins(vec![]),
                loaded_at: Some(now()),
                file_error: None,
            },
            Some(t) => {
                let parsed = rules::parse_rules(&t, &dir, self.config().rules.max_per_hour);
                match parsed.file_error {
                    Some(e) => {
                        let mut prev = (*self.rule_set()).clone();
                        prev.path = path.clone();
                        prev.file_error = Some(e);
                        prev
                    }
                    None => RuleSet {
                        path: path.clone(),
                        rules: self.with_builtins(parsed.rules),
                        loaded_at: Some(now()),
                        file_error: None,
                    },
                }
            }
        };
        let set = Arc::new(set);
        *lock(&self.rules) = set.clone();
        self.audit(
            "rules_reloaded",
            None,
            json!({"path": path.display().to_string(), "rules": set.rules.len(),
                   "invalid": set.rules.iter().filter(|r| r.error.is_some()).count(),
                   "file_error": set.file_error}),
        )
        .await;
        set
    }

    /// File rules followed by the `[pr_commands]` built-ins the file does not redefine.
    fn with_builtins(&self, mut file: Vec<CompiledRule>) -> Vec<CompiledRule> {
        for b in rules::builtin_rules(&self.config().pr_commands, self.config().rules.max_per_hour)
        {
            if !file.iter().any(|r| r.name == b.name) {
                file.push(b);
            }
        }
        file
    }

    pub async fn rule_views(&self) -> ApiResult<Vec<RuleView>> {
        let set = self.rule_set();
        let overrides = self.store.rule_overrides().await?;
        let since = now() - chrono::Duration::hours(1);
        let mut out = Vec::new();
        for r in &set.rules {
            let ov = overrides.get(&r.name).copied();
            out.push(RuleView {
                name: r.name.clone(),
                enabled: ov.unwrap_or(r.file_enabled),
                file_enabled: r.file_enabled,
                overridden: ov.is_some() && ov != Some(r.file_enabled),
                on: r.on.clone(),
                when: r.when_json.clone(),
                action: r.do_json.clone(),
                max_per_hour: r.max_per_hour,
                debounce_secs: r.debounce_secs,
                builtin: r.builtin,
                error: r.error.clone(),
                warnings: r.warnings.clone(),
                fired_last_hour: self.store.count_fired_since(&r.name, since).await?,
                last_fired_at: self.store.last_fired_at(&r.name).await?,
            });
        }
        Ok(out)
    }

    pub async fn set_rule_enabled(&self, name: &str, enabled: bool) -> ApiResult<RuleView> {
        let set = self.rule_set();
        if !set.rules.iter().any(|r| r.name == name) {
            return Err(ApiError::NotFound(format!("rule {name:?} not found")));
        }
        self.store.set_rule_override(name, enabled).await?;
        self.audit("rule_toggled", Some(name), json!({"enabled": enabled}))
            .await;
        self.rule_views()
            .await?
            .into_iter()
            .find(|v| v.name == name)
            .ok_or_else(|| ApiError::NotFound(format!("rule {name:?} not found")))
    }

    // ---- engine ----------------------------------------------------------------------------

    /// Start consuming forge events (and hot-reloading the file). Call once, before polling.
    pub fn start_rule_engine(self: &Arc<Self>) {
        let (tx, mut rx) = mpsc::unbounded_channel::<ForgeNote>();
        *lock(&self.rule_tx) = Some(tx);
        let me = self.clone();
        let mut stop = self.shutdown.subscribe();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    n = rx.recv() => match n {
                        Some(n) => me.handle_note(&n).await,
                        None => break,
                    },
                    _ = async { let _ = stop.wait_for(|v| *v).await; } => break,
                }
            }
        });
        if self.config().rules.watch_file {
            let me = self.clone();
            let mut stop = self.shutdown.subscribe();
            tokio::spawn(async move {
                let path = me.config().rules_path();
                let dir = me.config().config_dir();
                let mut last = rules::file_signature(&path, &dir);
                let mut t = tokio::time::interval(Duration::from_secs(3));
                loop {
                    tokio::select! {
                        _ = t.tick() => {}
                        _ = async { let _ = stop.wait_for(|v| *v).await; } => break,
                    }
                    let sig = rules::file_signature(&path, &dir);
                    if sig != last {
                        last = sig;
                        let set = me.reload_rules().await;
                        tracing::info!(rules = set.rules.len(), "rules.toml changed; reloaded");
                    }
                }
            });
        }
    }

    pub(crate) fn feed_rules(&self, note: ForgeNote) {
        if let Some(tx) = lock(&self.rule_tx).as_ref() {
            let _ = tx.send(note);
        }
    }

    /// Sessions currently mid-turn.
    pub fn running_sessions(&self) -> usize {
        lock(&self.sessions)
            .values()
            .filter(|h| h.running())
            .count()
    }

    pub(crate) async fn handle_note(self: &Arc<Self>, n: &ForgeNote) {
        let set = self.rule_set();
        let overrides = self.store.rule_overrides().await.unwrap_or_default();
        let tags = self
            .store
            .people_tags()
            .await
            .ok()
            .and_then(|m| m.get(&n.detail.author.to_ascii_lowercase()).cloned())
            .unwrap_or_default();
        let name = n.event.name();
        let pr = n.key.to_string();
        let mut considered = 0;
        for r in &set.rules {
            if r.on != name {
                continue;
            }
            considered += 1;
            if let Some(e) = &r.error {
                tracing::info!(rule = %r.name, %pr, event = name, error = %e,
                    "rule not applied: it has an error");
                continue;
            }
            if !overrides.get(&r.name).copied().unwrap_or(r.file_enabled) {
                tracing::info!(rule = %r.name, %pr, event = name, "rule not applied: disabled");
                continue;
            }
            let agent_status = if r.when.agent_status.is_some() {
                self.rule_target_status(r, n).await
            } else {
                None
            };
            let ctx = MatchCtx {
                event: &n.event,
                detail: &n.detail,
                role: n.role,
                author_tags: &tags,
                agent_status,
            };
            if let Some(clause) = r.when.mismatch(&ctx) {
                let got = crate::rules::Matchers::clause_value(clause, &ctx);
                tracing::info!(rule = %r.name, %pr, event = name, clause, got = %got,
                    role = ?n.role, agent_status = ?agent_status.map(|s| s.as_str()),
                    "rule not applied: its `when.{clause}` did not match");
                continue;
            }
            if r.debounce_secs > 0 {
                tracing::info!(rule = %r.name, %pr, event = name, secs = r.debounce_secs,
                    "rule matched; debouncing");
                self.debounce_rule(r, n);
            } else {
                // Off the engine's queue: an action can take minutes (a task start fetches
                // and prepares a worktree) and must not delay the events behind it, such as
                // the push that arms a re-review's debounce. Dedupe is claimed in the store.
                let me = self.clone();
                let (r, n) = (r.clone(), n.clone());
                tracing::info!(rule = %r.name, %pr, event = name, "rule matched; firing");
                tokio::spawn(async move { me.fire_rule(&r, &n).await });
            }
        }
        if considered == 0 {
            tracing::info!(%pr, event = name, "no rule listens for this event");
        }
    }

    /// `agent_status` of the task the rule's action would act on: for `wake_task` the one it
    /// would wake (its `kind` filter applies); for other actions the PR's newest open task of
    /// any kind. `None` if there is none or it has no status.
    async fn rule_target_status(&self, r: &CompiledRule, n: &ForgeNote) -> Option<AgentStatus> {
        let kind = match &r.action {
            Some(Action::WakeTask { kind, .. }) => *kind,
            _ => None,
        };
        let (task, _) = self.find_wake_target(&n.key, kind).await.ok()??;
        self.store.get_task_view(&task.id).await.ok()?.agent_status
    }

    /// Whether `ev` will reach an agent session instead of me: an enabled, valid rule on that
    /// event wakes (never starts) a work task, and the PR has such a task open. Used to keep a
    /// merge conflict from also raising a desktop notification while the built-in rule pings
    /// the PR's session.
    pub(crate) async fn event_wakes_session(&self, key: &PrKey, ev: &ForgeEvent) -> bool {
        let set = self.rule_set();
        let overrides = self.store.rule_overrides().await.unwrap_or_default();
        let name = ev.name();
        let wakes = set.rules.iter().any(|r| {
            r.on == name
                && r.error.is_none()
                && overrides.get(&r.name).copied().unwrap_or(r.file_enabled)
                && matches!(
                    &r.action,
                    Some(Action::WakeTask { kind, .. })
                        if kind_matches(*kind, TaskKind::Work)
                )
        });
        wakes
            && matches!(
                self.find_wake_target(key, Some(TaskKind::Work)).await,
                Ok(Some((t, _))) if t.archived_at.is_none()
            )
    }

    /// The open task `wake_task` messages: the PR's newest open task of the wanted kind, else
    /// (not for review/triage) the open work task on the PR's head branch. A done or archived
    /// task is never a target: waking one would bring it back, with a fresh session and
    /// worktree, for a PR I had finished with. The flag says the task came from the branch
    /// fallback. Read-only.
    async fn find_wake_target(
        &self,
        key: &PrKey,
        kind: Option<TaskKind>,
    ) -> ApiResult<Option<(Task, bool)>> {
        let view = self.pr_view(self.store.get_pr(key).await?).await?;
        let mut tasks = Vec::new();
        for id in &view.task_ids {
            if let Ok(t) = self.store.get_task(id).await {
                if t.done_at.is_none() && kind_matches(kind, t.kind) {
                    tasks.push(t);
                }
            }
        }
        tasks.sort_by_key(|t| t.created_at);
        if let Some(t) = tasks.pop() {
            return Ok(Some((t, false)));
        }
        if !matches!(kind, Some(TaskKind::Review | TaskKind::Triage)) {
            if let Ok(row) = self.store.get_pr(key).await {
                let open = self
                    .branch_tasks(&row, view.repo_id.as_ref())
                    .await?
                    .into_iter()
                    .find(|t| t.done_at.is_none() && t.archived_at.is_none());
                if let Some(t) = open {
                    return Ok(Some((t, true)));
                }
            }
        }
        Ok(None)
    }

    /// Hold a matching event until the PR has been quiet for the rule's `debounce_secs`, then
    /// fire once with the latest event (a burst of reviews or pushes becomes one action). A
    /// steady stream of events cannot hold it forever: it fires at most
    /// [`DEBOUNCE_MAX_FACTOR`] × `debounce_secs` after the first one.
    fn debounce_rule(self: &Arc<Self>, r: &CompiledRule, n: &ForgeNote) {
        let key = format!("{}|{}", r.name, n.key);
        let now = tokio::time::Instant::now();
        let quiet = Duration::from_secs(r.debounce_secs);
        let first = {
            let mut pending = lock(&self.rule_pending);
            match pending.get_mut(&key) {
                Some((note, due, cap)) => {
                    // The waiting task picks up the newer event and deadline.
                    *note = n.clone();
                    *due = (now + quiet).min(*cap);
                    false
                }
                None => {
                    let cap = now + quiet * DEBOUNCE_MAX_FACTOR;
                    pending.insert(key.clone(), (n.clone(), now + quiet, cap));
                    true
                }
            }
        };
        if !first {
            return;
        }
        let me = self.clone();
        let name = r.name.clone();
        let mut stop = self.shutdown.subscribe();
        tokio::spawn(async move {
            loop {
                let Some(due) = lock(&me.rule_pending).get(&key).map(|(_, d, _)| *d) else {
                    return;
                };
                if due <= tokio::time::Instant::now() {
                    break;
                }
                tokio::select! {
                    _ = tokio::time::sleep_until(due) => {}
                    _ = async { let _ = stop.wait_for(|v| *v).await; } => return,
                }
            }
            let Some((note, _, _)) = lock(&me.rule_pending).remove(&key) else {
                return;
            };
            // The rule may have been edited, disabled or removed while we waited.
            let set = me.rule_set();
            let Some(rule) = set
                .rules
                .iter()
                .find(|x| x.name == name && x.error.is_none())
            else {
                tracing::info!(rule = %name, pr = %note.key,
                    "debounced rule dropped: removed or broken while waiting");
                return;
            };
            let overrides = me.store.rule_overrides().await.unwrap_or_default();
            if !overrides
                .get(&rule.name)
                .copied()
                .unwrap_or(rule.file_enabled)
            {
                tracing::info!(rule = %name, pr = %note.key,
                    "debounced rule dropped: disabled while waiting");
                return;
            }
            me.fire_rule(rule, &note).await;
        });
    }

    async fn record(
        &self,
        r: &CompiledRule,
        n: &ForgeNote,
        outcome: FiringOutcome,
        task_id: Option<&TaskId>,
        detail: &str,
    ) -> Option<RuleFiring> {
        let f = NewFiring {
            rule: r.name.clone(),
            event: n.event.name().to_string(),
            pr: Some(n.key.clone()),
            head_sha: Some(n.detail.head_sha.clone()),
            dedupe_key: None,
            outcome,
            action: r.action.as_ref().map_or("", |a| a.name()).to_string(),
            task_id: task_id.cloned(),
            detail: detail.to_string(),
        };
        match self.store.record_firing(&f).await {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!(error = %e, "recording rule firing failed");
                None
            }
        }
    }

    async fn publish_firing(&self, f: RuleFiring) {
        tracing::info!(rule = %f.rule, pr = ?f.pr.as_ref().map(|p| p.to_string()),
            event = %f.event, outcome = ?f.outcome, action = %f.action,
            task = ?f.task_id.as_ref().map(|t| t.to_string()), detail = %f.detail, "rule firing");
        self.audit(
            "rule_firing",
            Some(&f.rule),
            json!({"event": f.event, "pr": f.pr.as_ref().map(|p| p.to_string()),
                   "outcome": f.outcome, "action": f.action, "task_id": f.task_id,
                   "detail": f.detail}),
        )
        .await;
        self.publish(Event::RuleFired { firing: f });
    }

    async fn skip(&self, r: &CompiledRule, n: &ForgeNote, o: FiringOutcome, why: &str) {
        if let Some(f) = self.record(r, n, o, None, why).await {
            self.publish_firing(f).await;
        }
    }

    async fn fire_rule(self: &Arc<Self>, r: &CompiledRule, n: &ForgeNote) {
        let Some(action) = r.action.clone() else {
            tracing::info!(rule = %r.name, pr = %n.key, "rule matched but has no action");
            return;
        };
        // Per-rule hourly rate limit.
        let since = now() - chrono::Duration::hours(1);
        match self.store.count_fired_since(&r.name, since).await {
            Ok(c) if c >= r.max_per_hour => {
                self.skip(
                    r,
                    n,
                    FiringOutcome::SkippedRateLimit,
                    &format!(
                        "rate limit: {} firings in the last hour (max {})",
                        c, r.max_per_hour
                    ),
                )
                .await;
                return;
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(error = %e, "rate limit check failed");
                return;
            }
        }
        // Global cap on concurrently running sessions, for actions that run an agent.
        let spawns = matches!(action, Action::StartTask { .. } | Action::WakeTask { .. });
        let max = self.config().max_sessions as usize;
        if spawns && max > 0 && self.running_sessions() >= max {
            self.skip(
                r,
                n,
                FiringOutcome::SkippedCapacity,
                &format!("{max} sessions already running (max_sessions)"),
            )
            .await;
            return;
        }
        // Claim (dedupe): same rule + PR + event + head sha fires once.
        let claim = NewFiring {
            rule: r.name.clone(),
            event: n.event.name().to_string(),
            pr: Some(n.key.clone()),
            head_sha: Some(n.detail.head_sha.clone()),
            dedupe_key: Some(dedupe_key(&r.name, n)),
            outcome: FiringOutcome::Fired,
            action: action.name().to_string(),
            task_id: None,
            detail: String::new(),
        };
        let claimed = match self.store.record_firing(&claim).await {
            Ok(Some(f)) => f,
            Ok(None) => {
                self.skip(
                    r,
                    n,
                    FiringOutcome::SkippedDedupe,
                    "already fired for this PR, event and head sha",
                )
                .await;
                return;
            }
            Err(e) => {
                tracing::warn!(error = %e, "claiming rule firing failed");
                return;
            }
        };
        let res = self.run_action(r, &action, n).await;
        let (outcome, task, detail) = match res {
            Ok((o, t, d)) => (o, t, d),
            Err(e) => (FiringOutcome::Failed, None, e.to_string()),
        };
        match self
            .store
            .finish_firing(claimed.id, outcome, task.as_ref(), &detail)
            .await
        {
            Ok(f) => self.publish_firing(f).await,
            Err(e) => tracing::warn!(error = %e, "finishing rule firing failed"),
        }
    }

    async fn run_action(
        self: &Arc<Self>,
        r: &CompiledRule,
        action: &Action,
        n: &ForgeNote,
    ) -> ApiResult<(FiringOutcome, Option<TaskId>, String)> {
        let vars = rules::template_vars(&n.key.forge, &n.me, &n.event, &n.detail);
        let fired = |t: Option<TaskId>, d: String| Ok((FiringOutcome::Fired, t, d));
        match action {
            Action::StartTask { kind, prompt } => {
                let view = self.pr_view(self.store.get_pr(&n.key).await?).await?;
                if view.repo_id.is_none() {
                    return Ok((
                        FiringOutcome::SkippedNoRepo,
                        None,
                        format!("no registered repo for {}/{}", n.key.owner, n.key.repo),
                    ));
                }
                let text = rules::agent_prompt(prompt, &n.detail.html_url);
                match self
                    .open_pr_task(&n.key, *kind, crate::forge::PrTaskPrompt::Text(text))
                    .await
                {
                    Ok(t) => fired(
                        Some(t.task.id.clone()),
                        format!("started {} task", kind_str(*kind)),
                    ),
                    Err(ApiError::Conflict(m)) if m.contains("already open") => {
                        Ok((FiringOutcome::SkippedExistingTask, None, m))
                    }
                    Err(e) => Err(e),
                }
            }
            Action::WakeTask {
                prompt,
                kind,
                start_if_missing,
            } => {
                let view = self.pr_view(self.store.get_pr(&n.key).await?).await?;
                let text = rules::agent_prompt(prompt, &n.detail.html_url);
                let mut found = None;
                // The agent may have opened the PR itself: the fallback is the open task working
                // on the PR's head branch.
                if let Some((t, from_branch)) = self.find_wake_target(&n.key, *kind).await? {
                    if from_branch {
                        if t.pr_number.is_none() {
                            let repo = self.store.get_repo(&t.repo_id).await?;
                            let link = orochi_core::TaskPr::new(
                                repo.full_name.as_deref(),
                                &n.key.full_repo(),
                                n.key.number,
                            );
                            let patch = orochi_store::TaskPatch {
                                pr: Some(Some(link)),
                                ..Default::default()
                            };
                            self.store.update_task(&t.id, &patch).await?;
                        }
                        found = Some(self.store.get_task(&t.id).await?);
                    } else {
                        found = Some(t);
                    }
                }
                if let Some(t) = found {
                    // Waking a task for a PR from someone else's fork makes it untrusted,
                    // before the PR's text reaches it.
                    self.enforce_trust(&t.id).await;
                    let mut detail = "sent message to existing task".to_string();
                    if matches!(n.event, ForgeEvent::PushedToPr { .. })
                        && kind_matches(Some(TaskKind::Review), t.kind)
                    {
                        if let Some(d) = self.refresh_review_worktree(&t).await {
                            detail = format!("{detail}; {d}");
                        }
                    }
                    self.send_message_automated(&t.id, text).await?;
                    return fired(Some(t.id), detail);
                }
                let k = kind.unwrap_or(TaskKind::Work);
                if *start_if_missing && !matches!(k, TaskKind::Review | TaskKind::Triage) {
                    if let (Some(rid), Ok(row)) = (&view.repo_id, self.store.get_pr(&n.key).await) {
                        if !row.head_ref.is_empty() {
                            if let crate::forge::BranchHolder::Other(p) =
                                self.branch_holder(rid, &row.head_ref).await
                            {
                                return Ok((
                                    FiringOutcome::SkippedBranchInUse,
                                    None,
                                    format!(
                                        "skipped_branch_in_use ({}): {} is checked out in a worktree no orochi task owns",
                                        p.display(),
                                        row.head_ref
                                    ),
                                ));
                            }
                        }
                    }
                }
                if !start_if_missing {
                    return Ok((
                        FiringOutcome::SkippedNoTask,
                        None,
                        format!("no open {} task for the PR", kind_str(k)),
                    ));
                }
                if view.repo_id.is_none() {
                    return Ok((
                        FiringOutcome::SkippedNoRepo,
                        None,
                        format!("no registered repo for {}/{}", n.key.owner, n.key.repo),
                    ));
                }
                match self
                    .open_pr_task(&n.key, k, crate::forge::PrTaskPrompt::Text(text))
                    .await
                {
                    Ok(t) => fired(
                        Some(t.task.id.clone()),
                        format!("started {} task", kind_str(k)),
                    ),
                    Err(ApiError::Conflict(m)) if m.contains("already open") => {
                        Ok((FiringOutcome::SkippedExistingTask, None, m))
                    }
                    Err(e) => Err(e),
                }
            }
            Action::Notify { title, body } => {
                let title = rules::render(title, &vars);
                let body = rules::render(body, &vars);
                match self.notifier() {
                    Some(hub) => {
                        let c = crate::notify::Candidate {
                            kind: crate::notify::NotifyKind::Rule,
                            key: format!("rule:{}:{}", r.name, dedupe_key(&r.name, n)),
                            title,
                            body,
                            link: Some(crate::notify::Link::Pr(n.key.clone())),
                        };
                        // To the task working on the PR, if any.
                        hub.submit(self.route_to_task(c).await);
                        fired(None, "notification queued".into())
                    }
                    None => fired(None, "no notifier configured".into()),
                }
            }
            Action::Tag { tag } => {
                let login = n.detail.author.clone();
                let mut tags: Vec<PersonTag> = self
                    .store
                    .people_tags()
                    .await?
                    .get(&login.to_ascii_lowercase())
                    .cloned()
                    .unwrap_or_default();
                if !tags.contains(tag) {
                    tags.push(*tag);
                }
                let p = self.store.set_person_tags(&login, &tags).await?;
                self.refresh_author_prs(&p.login).await;
                fired(None, format!("tagged @{} {:?}", p.login, tag))
            }
        }
    }

    /// Before a re-review: move an idle review task's worktree to the PR's new head, so the
    /// agent reads the pushed commits. Returns a note for the firing's detail.
    async fn refresh_review_worktree(&self, t: &Task) -> Option<String> {
        if self.session_handle(&t.id).is_some_and(|h| h.running()) {
            return Some("worktree not moved (agent busy)".into());
        }
        let slot = self.store.slot_for_task(&t.id).await.ok().flatten()?;
        let (branch, number) = (t.branch.clone()?, t.own_pr()?);
        let repo = self.store.get_repo(&t.repo_id).await.ok()?;
        let session = self
            .store
            .latest_session_for_task(&t.id)
            .await
            .ok()
            .flatten()
            .map(|s| s.id);
        match orochi_git::refresh_slot_to_pr_head(&slot.path, &branch, number, &repo.default_branch)
            .await
        {
            Ok(base) => {
                let patch = orochi_store::TaskPatch {
                    base_commit: Some(Some(base)),
                    ..Default::default()
                };
                if let Err(e) = self.store.update_task(&t.id, &patch).await {
                    tracing::warn!(error = %e, "updating base commit failed");
                }
                let head = orochi_git::branch_head(&slot.path, &branch)
                    .await
                    .unwrap_or_default();
                let short: String = head.chars().take(8).collect();
                self.system_note(
                    &t.id,
                    session.as_ref(),
                    SystemLevel::Info,
                    format!("New commits on the PR: worktree moved to {short}."),
                )
                .await;
                self.emit_task_updated_quiet(&t.id).await;
                Some(format!("worktree moved to {short}"))
            }
            Err(e) => {
                tracing::warn!(task = %t.id, error = %e, "moving review worktree failed");
                self.system_note(
                    &t.id,
                    session.as_ref(),
                    SystemLevel::Warning,
                    format!("Could not move the worktree to the PR's new head: {e}"),
                )
                .await;
                Some("worktree not moved".into())
            }
        }
    }
}

/// `Some(Review)` matches review and triage tasks, `Some(Work)` every other kind.
fn kind_matches(want: Option<TaskKind>, have: TaskKind) -> bool {
    let review = matches!(have, TaskKind::Review | TaskKind::Triage);
    match want {
        None => true,
        Some(TaskKind::Review | TaskKind::Triage) => review,
        Some(_) => !review,
    }
}

fn kind_str(k: TaskKind) -> &'static str {
    match k {
        TaskKind::Review => "review",
        TaskKind::Triage => "triage",
        TaskKind::Work => "work",
        TaskKind::Scratch => "scratch",
    }
}
