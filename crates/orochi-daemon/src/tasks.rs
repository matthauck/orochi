//! Task lifecycle: create -> (shared main checkout | leased slot) -> session; entering a
//! worktree on demand; done.

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use orochi_core::event::TaskView;
use orochi_core::transcript::SystemLevel;
use orochi_core::{
    now, AgentState, Event, RepoId, Session, Slot, Task, TaskId, TaskKind, TranscriptKind,
};
use orochi_store::{ArchivedFilter, NewTask, TaskFilter, TaskPatch};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct CreateTask {
    pub repo_id: RepoId,
    pub title: Option<String>,
    pub prompt: String,
    /// Files for the first message: ids from [`AppState::save_new_attachment`].
    pub attachments: Vec<String>,
    pub kind: Option<TaskKind>,
    /// Link the task to a PR of the repo and check out its head (M3).
    pub pr_number: Option<u64>,
    /// `claude` or `claude-tmux`; `None` = repo.toml / config default.
    pub harness: Option<String>,
    /// Per-task Claude settings; `None` fields use the config defaults.
    pub settings: crate::TaskSettingsInput,
    /// Lease a worktree slot up front instead of starting in the shared main checkout. Review
    /// tasks and PR tasks always do.
    pub worktree: bool,
}

/// Harness names a task or config may select.
pub const HARNESSES: [&str; 2] = ["claude", orochi_harness::tmux::HARNESS_NAME];

fn valid_harness(h: &str) -> Option<&'static str> {
    HARNESSES.iter().copied().find(|k| *k == h)
}

/// The vendor a harness name belongs to.
pub fn harness_vendor(name: &str) -> orochi_core::Vendor {
    if name == orochi_harness::CODEX_HARNESS_NAME {
        orochi_core::Vendor::OpenAi
    } else {
        orochi_core::Vendor::Anthropic
    }
}

fn derive_title(prompt: &str) -> String {
    let line = prompt
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("task");
    let mut t: String = line.chars().take(72).collect();
    if line.chars().count() > 72 {
        t.push('…');
    }
    t
}

/// [`orochi_git::slot_status`] for deciding whether releasing a slot loses work. Commits that
/// look unpushed may have landed since the last fetch (merged on the forge, branch deleted), so
/// fetch and look again first; a failed or slow fetch keeps the first answer.
pub(crate) async fn fresh_slot_status(
    path: &std::path::Path,
) -> orochi_git::Result<orochi_git::SlotStatus> {
    let status = orochi_git::slot_status(path).await?;
    if status.unpushed.is_empty() {
        return Ok(status);
    }
    let fetch = orochi_git::fetch(path);
    match tokio::time::timeout(std::time::Duration::from_secs(20), fetch).await {
        Ok(Ok(())) => orochi_git::slot_status(path).await,
        Ok(Err(e)) => {
            tracing::debug!(error = %e, "fetch before releasing a slot failed");
            Ok(status)
        }
        Err(_) => {
            tracing::debug!("fetch before releasing a slot timed out");
            Ok(status)
        }
    }
}

pub(crate) fn describe_unsafe(status: &orochi_git::SlotStatus) -> String {
    let mut parts = Vec::new();
    if !status.unpushed.is_empty() {
        parts.push(format!(
            "unpushed commits ({}): {}",
            status.unpushed.len(),
            status
                .unpushed
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    if !status.uncommitted.is_empty() {
        let sample: Vec<&str> = status
            .uncommitted
            .iter()
            .take(3)
            .map(|l| l.get(3..).unwrap_or(l).trim())
            .collect();
        parts.push(format!(
            "uncommitted changes in {} file(s): {}{}",
            status.uncommitted.len(),
            sample.join(", "),
            if status.uncommitted.len() > 3 {
                ", …"
            } else {
                ""
            }
        ));
    }
    format!("{} (pass force=true to discard)", parts.join(", "))
}

impl AppState {
    /// Create a task; leases a slot now if one is free, otherwise queues it.
    pub async fn create_task(self: &Arc<Self>, req: CreateTask) -> ApiResult<TaskView> {
        if req.prompt.trim().is_empty() {
            return Err(ApiError::BadRequest("prompt must not be empty".into()));
        }
        self.create_task_inner(req, None).await
    }

    /// [`Self::create_task`] for a task that the untrusted task `starter` asks for: it is
    /// untrusted from the start ([`crate::trust`]), and its first message says whose it is.
    pub(crate) async fn create_task_untrusted(
        self: &Arc<Self>,
        req: CreateTask,
        starter: orochi_core::FromTask,
    ) -> ApiResult<TaskView> {
        if req.prompt.trim().is_empty() {
            return Err(ApiError::BadRequest("prompt must not be empty".into()));
        }
        self.create_task_inner(req, Some(starter)).await
    }

    /// [`Self::create_task`] without a first message (`req.prompt` is ignored): the session
    /// starts and waits for the user's. Needs a title.
    pub async fn create_task_blank(self: &Arc<Self>, mut req: CreateTask) -> ApiResult<TaskView> {
        if req.title.as_deref().is_none_or(|t| t.trim().is_empty()) {
            return Err(ApiError::BadRequest(
                "a task without a first message needs a title".into(),
            ));
        }
        req.prompt = String::new();
        self.create_task_inner(req, None).await
    }

    async fn create_task_inner(
        self: &Arc<Self>,
        req: CreateTask,
        starter: Option<orochi_core::FromTask>,
    ) -> ApiResult<TaskView> {
        let repo = self.store.get_repo(&req.repo_id).await?;
        if repo.clone.as_ref().map(|c| c.state) == Some(orochi_core::CloneState::Failed) {
            return Err(ApiError::BadRequest(format!(
                "cloning {} failed; retry adding the repo or remove it first",
                repo.full_name.as_deref().unwrap_or(&repo.name)
            )));
        }
        if let Some(h) = &req.harness {
            if valid_harness(h).is_none() {
                return Err(ApiError::BadRequest(format!(
                    "unknown harness {h:?} (expected one of: {})",
                    HARNESSES.join(", ")
                )));
            }
            if h == orochi_harness::tmux::HARNESS_NAME {
                // Fail the request, not the later session start, when tmux is missing.
                orochi_harness::tmux::check_tmux(std::path::Path::new(&self.config().tmux_bin))
                    .await
                    .map_err(|e| ApiError::BadRequest(e.to_string()))?;
            }
        }
        let settings = self.validate_task_settings(&req.settings)?;
        self.check_new_attachments(&req.attachments).await?;
        let given = req.title.filter(|t| !t.trim().is_empty());
        let named = given.is_some();
        let title = given.unwrap_or_else(|| derive_title(&req.prompt));
        let mut new = NewTask::new(
            req.repo_id.clone(),
            title,
            req.kind.unwrap_or(TaskKind::Work),
        );
        new.pr_number = req.pr_number;
        new.harness = req.harness.clone();
        new.permission_mode = settings.permission_mode;
        new.model = settings.model;
        new.effort = settings.effort;
        // Written with the row, so nothing ever sees the task as trusted.
        new.untrusted = starter.is_some();
        let task = self.store.create_task(&new).await?;
        let attachments = self.adopt_new_attachments(&task.id, &req.attachments).await;
        if !named {
            self.auto_title(&task, &req.prompt);
        }
        // Held from here (the task becomes visible below) until its session has been spawned.
        let activation = self.begin_activation(&task.id);
        // Review and PR tasks check out a PR head, so they need a slot of their own now; others
        // start at the clone root (no worktree until the agent enters one) unless a worktree
        // was asked for.
        let want_slot = req.worktree || task.kind == TaskKind::Review || task.own_pr().is_some();
        let phase = self.initial_start_phase(&task.repo_id, want_slot).await;
        self.store.set_starting(&task.id, Some(phase));
        // The first transcript entry is the first message (`first_prompt`). A blank task starts
        // with a note instead, so a message the user sends while it starts is not taken for one.
        let first = if req.prompt.trim().is_empty() {
            TranscriptKind::System {
                level: SystemLevel::Info,
                text: "started without a first message; the session waits for yours".into(),
            }
        } else {
            let text = match &starter {
                Some(from) => format!(
                    "{}\n\n{}",
                    crate::agent_tasks::untrusted_brief_header(from),
                    req.prompt
                ),
                None => req.prompt,
            };
            TranscriptKind::UserMessage {
                text,
                queued: false,
                withdrawn: false,
                steered: false,
                attachments,
                pasted: vec![],
                notice: None,
                from_task: starter.clone(),
                deliver_at: None,
            }
        };
        let entry = self.store.append_transcript(&task.id, None, first).await?;
        // After the first message, which must stay the first entry (`first_prompt`).
        if starter.is_some() && self.store.claim_untrusted_note(&task.id).await? {
            self.system_note(
                &task.id,
                None,
                SystemLevel::Warning,
                "This task runs untrusted: it was started by an untrusted task. Setup and \
                 teardown hooks and the project's Claude settings, hooks and MCP servers are \
                 skipped, and it gets no SSH agent."
                    .to_string(),
            )
            .await;
        }
        self.audit(
            "task_created",
            Some(task.id.as_str()),
            serde_json::json!({"repo_id": task.repo_id, "title": task.title}),
        )
        .await;
        self.emit_task_updated(&task.id).await?;
        self.publish(Event::TranscriptAppended { entry });
        self.publish(Event::InboxChanged);
        // The git work (worktree lease / PR checkout) and the session spawn run in the
        // background: the caller gets the task now, with `starting` set. A failure becomes an
        // errored session plus a transcript note (`fail_start`).
        let view = self.store.get_task_view(&task.id).await?;
        let this = self.clone();
        let started = task.clone();
        tokio::spawn(async move {
            this.start_task(started, want_slot, activation).await;
        });
        Ok(view)
    }

    /// The vendor of the model `task` runs with (task > kind > global config; none = Anthropic).
    pub fn task_vendor(&self, task: &Task) -> orochi_core::Vendor {
        let e = self.config().effective_settings(
            task.kind,
            task.permission_mode.as_deref(),
            task.model.as_deref(),
            task.effort.as_deref(),
        );
        let model = e.model.value.map(|m| self.models.resolve(&m));
        orochi_core::models::vendor_of_opt(model.as_deref())
    }

    fn pick_harness(src: &str, name: Option<&str>) -> Option<String> {
        let name = name?;
        match valid_harness(name) {
            Some(h) => Some(h.to_string()),
            None => {
                tracing::warn!(harness = name, source = src, "unknown harness; ignoring");
                None
            }
        }
    }

    fn kind_key(task: &Task) -> String {
        serde_json::to_value(task.kind)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default()
    }

    /// Cheap, synchronous harness guess for a task that has no session yet: the model's vendor,
    /// else the task / config choice (not `repo.toml`).
    pub(crate) fn harness_name_quick(&self, task: &Task) -> String {
        if self.task_vendor(task) == orochi_core::Vendor::OpenAi {
            return orochi_harness::CODEX_HARNESS_NAME.to_string();
        }
        let cfg = self.config();
        Self::pick_harness("task", task.harness.as_deref())
            .or_else(|| {
                Self::pick_harness(
                    "config harnesses",
                    cfg.harnesses.get(&Self::kind_key(task)).map(String::as_str),
                )
            })
            .or_else(|| Self::pick_harness("config default_harness", Some(&cfg.default_harness)))
            .unwrap_or_else(|| "claude".to_string())
    }

    /// Which harness a new session of `task` uses. A task that has had a session keeps that
    /// session's vendor (a later change of the config's default model must not move it to
    /// another backend mid-task); otherwise the model decides: an OpenAI model runs under
    /// `codex`. Within Anthropic: the task's own choice, then the repo's `.orochi/repo.toml`
    /// `default_harness`, then the config's per-kind `harnesses`, then `default_harness`, then
    /// `claude`. Unknown names are skipped with a warning.
    pub async fn harness_name_for(&self, task: &Task) -> String {
        let pinned = match self.store.latest_session_for_task(&task.id).await {
            Ok(s) => s.map(|s| harness_vendor(&s.harness)),
            Err(_) => None,
        };
        let vendor = pinned.unwrap_or_else(|| self.task_vendor(task));
        if vendor == orochi_core::Vendor::OpenAi {
            return orochi_harness::CODEX_HARNESS_NAME.to_string();
        }
        if let Some(h) = Self::pick_harness("task", task.harness.as_deref()) {
            return h;
        }
        if let Ok(repo) = self.store.get_repo(&task.repo_id).await {
            if let Ok(cfg) = orochi_git::RepoConfig::load(&repo.root_path) {
                if let Some(h) = Self::pick_harness("repo.toml", cfg.default_harness.as_deref()) {
                    return h;
                }
            }
        }
        let cfg = self.config();
        Self::pick_harness(
            "config harnesses",
            cfg.harnesses.get(&Self::kind_key(task)).map(String::as_str),
        )
        .or_else(|| Self::pick_harness("config default_harness", Some(&cfg.default_harness)))
        .unwrap_or_else(|| "claude".to_string())
    }

    /// Where a human can attach to the task's interactive session (`claude-tmux` only).
    pub async fn attach_info(&self, task_id: &TaskId) -> ApiResult<serde_json::Value> {
        self.store.get_task(task_id).await?;
        let session = self
            .store
            .latest_session_for_task(task_id)
            .await?
            .ok_or_else(|| ApiError::NotFound("task has no session yet".into()))?;
        if session.harness != orochi_harness::tmux::HARNESS_NAME {
            return Err(ApiError::Conflict(format!(
                "task uses the `{}` harness, which has no terminal; create it with harness `claude-tmux` to attach",
                session.harness
            )));
        }
        let cfg = self.config();
        let socket = cfg.tmux_socket.as_deref();
        let tmux = std::path::Path::new(&cfg.tmux_bin);
        if !orochi_harness::tmux::session_alive(tmux, socket, session.id.as_str()).await {
            return Err(ApiError::Conflict(
                "the tmux session is not running (idle-reaped, exited, or the task is done); send a message to start it again".into(),
            ));
        }
        let t = orochi_harness::tmux::AttachTarget::new(session.id.as_str(), socket);
        Ok(serde_json::json!({
            "kind": "tmux",
            "target": t.target,
            "socket": t.socket,
            "tmux_bin": self.config().tmux_bin,
            "command": t.command(&self.config().tmux_bin),
            "session_id": session.id,
        }))
    }

    pub(crate) async fn launch_leased(
        self: &Arc<Self>,
        task: Task,
        slot: Slot,
        activation: crate::state::ActivationGuard,
    ) {
        let patch = TaskPatch {
            slot_id: Some(Some(slot.id.clone())),
            ..Default::default()
        };
        if let Err(e) = self.store.update_task(&task.id, &patch).await {
            tracing::warn!(error = %e, "attach slot failed");
            self.set_start_phase(&task.id, None).await;
            return;
        }
        let harness = self.harness_name_for(&task).await;
        let session = match self.store.create_session(&task.id, &harness).await {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(error = %e, "create session failed");
                self.set_start_phase(&task.id, None).await;
                return;
            }
        };
        self.set_agent_state(&session.id, &task.id, AgentState::Running)
            .await;
        let this = self.clone();
        tokio::spawn(async move {
            let _activation = activation;
            let res = this.activate(&task, &slot, &session).await;
            this.set_start_phase(&task.id, None).await;
            if let Err(e) = res {
                tracing::warn!(task = %task.id, error = %e, "task activation failed");
                this.system_note(
                    &task.id,
                    Some(&session.id),
                    SystemLevel::Error,
                    format!("could not start task: {e}"),
                )
                .await;
                this.set_agent_state(&session.id, &task.id, AgentState::Errored)
                    .await;
            }
        });
    }

    /// Another task already uses `branch`.
    pub(crate) async fn branch_taken(&self, task: &Task, branch: &str) -> ApiResult<bool> {
        let all = self
            .store
            .list_tasks(&TaskFilter {
                archived: ArchivedFilter::All,
                ..Default::default()
            })
            .await?;
        Ok(all
            .iter()
            .any(|t| t.id != task.id && t.branch.as_deref() == Some(branch)))
    }

    /// Branch for a worktree entered after the task started (the title may have been renamed by
    /// then, and must not leak into git): `<prefix>/task-<id suffix>`.
    pub(crate) fn neutral_branch(&self, task: &Task) -> String {
        let id = task.id.as_str().to_lowercase();
        let suffix = &id[id.len().saturating_sub(8)..];
        orochi_git::branch_name(&self.config().branch_prefix, &format!("task {suffix}"))
    }

    pub(crate) async fn pick_branch(&self, task: &Task) -> ApiResult<String> {
        let name = orochi_git::branch_name(&self.config().branch_prefix, &task.title);
        let all = self
            .store
            .list_tasks(&TaskFilter {
                archived: ArchivedFilter::All,
                ..Default::default()
            })
            .await?;
        let taken = all
            .iter()
            .any(|t| t.id != task.id && t.branch.as_deref() == Some(name.as_str()));
        if !taken {
            return Ok(name);
        }
        let id = task.id.as_str().to_lowercase();
        let suffix = &id[id.len().saturating_sub(6)..];
        Ok(format!("{name}-{suffix}"))
    }

    /// Branch for a PR task: work tasks use the PR's head branch (so pushes update the PR) when
    /// it lives in the PR's own repo and is a safe branch name, else `pr/<number>` (a fork's
    /// branch name is the fork author's choice and may collide with a local branch); review
    /// tasks a unique throwaway name.
    pub(crate) async fn pick_pr_branch(
        &self,
        task: &Task,
        repo: &orochi_core::Repo,
        number: u64,
    ) -> ApiResult<String> {
        if task.kind == TaskKind::Work {
            let full = repo
                .full_name
                .as_deref()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let prs = self.store.list_prs(&Default::default()).await?;
            let found = prs
                .iter()
                .find(|p| p.number == number && p.key().full_repo().to_ascii_lowercase() == full);
            if let Some(p) = found {
                // Only a head repo known to differ is a fork: rows mirrored before the forge
                // reported `head_repo` (and deleted forks) keep using the head branch, so pushes
                // from the user's own PR tasks still update the PR.
                let same_repo = match self.store.get_pr_row(&p.key()).await {
                    Ok(row) => row.detail["head_repo"]
                        .as_str()
                        .is_none_or(|h| h.eq_ignore_ascii_case(&full)),
                    Err(_) => true,
                };
                if !p.head_ref.is_empty() {
                    if same_repo && orochi_git::valid_branch_name(&p.head_ref) {
                        return Ok(p.head_ref.clone());
                    }
                    tracing::info!(pr = number, head_ref = %p.head_ref, same_repo, "PR head branch not used locally; using pr/<n>");
                    return Ok(format!("pr/{number}"));
                }
            }
        }
        self.pick_branch(task).await
    }

    async fn activate(
        self: &Arc<Self>,
        task: &Task,
        slot: &Slot,
        session: &Session,
    ) -> ApiResult<()> {
        let repo = self.store.get_repo(&task.repo_id).await?;
        let cfg = orochi_git::RepoConfig::load(&repo.root_path).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "bad .orochi/repo.toml; using defaults");
            Default::default()
        });
        // Fetching a PR head into a big repo can take minutes; say so rather than sit silent.
        let what = match task.own_pr() {
            Some(n) => format!("fetching PR #{n} into a worktree"),
            None => "preparing a worktree".to_string(),
        };
        let note = if self.first_prompt(&task.id).await?.is_some() {
            format!("{what}; the first message is sent once it is ready…")
        } else {
            format!("{what}…")
        };
        self.system_note(&task.id, Some(&session.id), SystemLevel::Info, note)
            .await;
        let began = std::time::Instant::now();
        tracing::info!(task = %task.id, slot = %slot.name, pr = ?task.pr_number, "activate: preparing worktree");
        let prep = match task.own_pr() {
            Some(n) => {
                let branch = self.pick_pr_branch(task, &repo, n).await?;
                if let Some(other) = orochi_git::branch_in_other_worktree(&slot.path, &branch)
                    .await
                    .map_err(|e| ApiError::Internal(e.to_string()))?
                {
                    return Err(ApiError::Conflict(
                        self.branch_conflict_message(&repo, n, &branch, &other)
                            .await,
                    ));
                }
                tracing::info!(task = %task.id, %branch, pr = n, "activate: fetching PR head and switching");
                let checkout = self.checkout_for_pr(task, n).await;
                orochi_git::prepare_slot_for_pr(
                    &slot.path,
                    &branch,
                    n,
                    &repo.default_branch,
                    &cfg,
                    checkout,
                )
                .await?
            }
            None => {
                let branch = self.pick_branch(task).await?;
                let checkout = self.checkout_for(task).await;
                orochi_git::prepare_slot(&slot.path, &branch, &repo.default_branch, &cfg, checkout)
                    .await?
            }
        };
        tracing::info!(task = %task.id, branch = %prep.branch, elapsed_ms = began.elapsed().as_millis() as u64, "activate: worktree ready");
        let task = self
            .store
            .update_task(
                &task.id,
                &TaskPatch {
                    branch: Some(Some(prep.branch.clone())),
                    base_commit: Some(Some(prep.base_commit.clone())),
                    ..Default::default()
                },
            )
            .await?;
        // Branch / base commit changed; the phase flips to `agent` in the same event.
        self.store
            .set_starting(&task.id, Some(orochi_core::StartPhase::Agent));
        self.emit_task_updated_quiet(&task.id).await;
        self.start_watcher(&task, slot).await;
        let prompt = self.first_prompt(&task.id).await?;
        let _g = self.spawn_lock.lock().await;
        let spawn_began = std::time::Instant::now();
        self.spawn_session(&task, &slot.path, session, None, prompt, None)
            .await?;
        tracing::info!(task = %task.id, elapsed_ms = spawn_began.elapsed().as_millis() as u64, "activate: agent spawned");
        Ok(())
    }

    /// Why PR `n` cannot start: its head branch is checked out in `other`. Names the orochi task
    /// holding that worktree when there is one.
    async fn branch_conflict_message(
        &self,
        repo: &orochi_core::Repo,
        n: u64,
        branch: &str,
        other: &std::path::Path,
    ) -> String {
        let canon =
            |p: &std::path::Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let other_c = canon(other);
        let mut holder = None;
        if let Ok(slots) = self.store.list_slots(&repo.id).await {
            if let Some(slot) = slots.into_iter().find(|s| canon(&s.path) == other_c) {
                let task = match &slot.leased_task {
                    Some(t) => self.store.get_task(t).await.ok(),
                    None => None,
                };
                holder = Some((slot.name, task));
            }
        }
        let by = match holder {
            Some((name, Some(t))) => {
                format!("slot {name}, held by task \"{}\" ({})", t.title, t.id)
            }
            Some((name, None)) => {
                format!("slot {name}, which has no active task (a leftover checkout?)")
            }
            None => format!("{}, which is not an orochi slot", other.display()),
        };
        format!(
            "PR #{n}'s branch {branch} is already checked out in {by}. Git allows a branch in one worktree at a time: finish or archive that task, or switch that checkout to another branch, then try again"
        )
    }

    pub(crate) async fn first_prompt(&self, task_id: &TaskId) -> ApiResult<Option<String>> {
        Ok(self
            .store
            .list_transcript(task_id, 0, Some(1))
            .await?
            .into_iter()
            .find_map(|e| match e.kind {
                TranscriptKind::UserMessage {
                    text,
                    withdrawn: false,
                    ..
                } => Some(text),
                _ => None,
            }))
    }

    /// Mark a task done: stop the session, release its slot (if it has one) and prune.
    pub async fn finish_task(
        self: &Arc<Self>,
        task_id: &TaskId,
        force: bool,
    ) -> ApiResult<TaskView> {
        let task = self.store.get_task(task_id).await?;
        if task.done_at.is_some() {
            return Ok(self.store.get_task_view(task_id).await?);
        }
        let repo = self.store.get_repo(&task.repo_id).await?;
        let mut slot = self.store.slot_for_task(task_id).await?;
        // A slot deleted from disk has nothing to lose; don't read the folder around it. With
        // the whole clone missing the worktree may come back with it: only `force` drops it.
        if let Some(s) = &slot {
            let gone = match self.forget_if_gone(&repo, s).await {
                Err(_) if force => {
                    self.forget_slot(&repo, s).await;
                    true
                }
                r => r?,
            };
            if gone {
                slot = None;
            }
        }
        self.kill_task_shells(task_id);
        let cfg = orochi_git::RepoConfig::load(&repo.root_path).unwrap_or_default();
        if slot.is_some() {
            // Marks the worktree of an untrusted task, so its teardown hook does not run.
            self.settle_trust(&task, None).await;
        }
        if let (Some(slot), false) = (&slot, force) {
            let status = fresh_slot_status(&slot.path).await?;
            if !status.is_clean() {
                return Err(ApiError::Conflict(describe_unsafe(&status)));
            }
        }
        // The terminal goes with the worktree (the caller has checked nothing runs on it).
        self.close_terminal(task_id).await;
        // Stop the agent first so it cannot write while we reset the slot.
        if let Some(h) = self.session_handle(task_id) {
            self.shutdown_session(&h, crate::supervisor::ExitMode::Done)
                .await;
        } else if let Some(s) = self.store.latest_session_for_task(task_id).await? {
            self.deny_session_permissions(&s.id, "task done").await;
            if s.state != AgentState::Stopped {
                self.set_agent_state(&s.id, task_id, AgentState::Stopped)
                    .await;
            }
        }
        self.stop_watcher(task_id);
        // A turn snapshot may still be running git in the slot (it runs after the turn
        // settles); resetting under it fails on index.lock and parks the slot as dirty.
        let snapshot_lock = self.snapshot_lock(task_id);
        let _snapshotting = snapshot_lock.lock().await;
        let mut release_failed: Option<String> = None;
        if let Some(slot) = &slot {
            match orochi_git::release_slot(&slot.path, &repo.default_branch, &cfg, force).await {
                Ok(orochi_git::ReleaseOutcome::Released) => {
                    // Before the slot is free, so no next task's Bazel races the removal.
                    self.bazel_slot_released(&repo, &slot.path).await;
                    self.store.release_slot(&slot.id, true).await?;
                }
                Ok(orochi_git::ReleaseOutcome::NeedsConfirmation { status }) => {
                    return Err(ApiError::Conflict(describe_unsafe(&status)));
                }
                Err(e) => {
                    // The agent is stopped and the task is over: park the slot as dirty
                    // (unleased) so the user can approve resetting it for queued work.
                    tracing::warn!(error = %e, "slot release failed; marking dirty");
                    if let Err(e2) = self.store.release_slot(&slot.id, false).await {
                        tracing::warn!(error = %e2, "mark slot dirty failed");
                    }
                    release_failed = Some(e.to_string());
                }
            }
        }
        self.store
            .update_task(
                task_id,
                &TaskPatch {
                    done_at: Some(Some(now())),
                    slot_id: Some(None),
                    ..Default::default()
                },
            )
            .await?;
        self.audit(
            "task_done",
            Some(task_id.as_str()),
            serde_json::json!({"forced": force, "slot": slot.as_ref().map(|s| s.name.clone()),
                               "release_failed": release_failed}),
        )
        .await;
        self.emit_task_updated_quiet(task_id).await;
        self.publish(Event::InboxChanged);
        // Housekeeping (snapshot refs, surplus worktrees) can be slow on a big repo and waits on
        // the slot queue lock: do it after replying.
        let (state, tid) = (self.clone(), task_id.clone());
        tokio::spawn(async move {
            if state.config().snapshot_retention_days == 0 {
                if let Err(e) = orochi_git::prune_snapshots(&repo.bare_path, tid.as_str()).await {
                    tracing::warn!(error = %e, "prune snapshots failed");
                }
            }
            state.trim_pool(&repo).await;
        });
        Ok(self.store.get_task_view(task_id).await?)
    }

    /// Periodic retention sweep: expired snapshot refs and old forge events. Transcript entries
    /// and the audit log are kept forever. Returns (snapshot refs, forge events) removed.
    pub async fn run_retention_sweep(&self) -> (usize, u64) {
        let refs = self.prune_expired_snapshots().await;
        self.trim_all_pools().await;
        let days = self.config().forge_event_retention_days;
        let events = if days == 0 {
            0
        } else {
            let cutoff = now() - chrono::Duration::days(i64::from(days));
            self.store
                .prune_forge_events(&cutoff)
                .await
                .unwrap_or_else(|e| {
                    tracing::warn!(error = %e, "prune forge events failed");
                    0
                })
        };
        let pr_days = self.config().pr_retention_days;
        if pr_days > 0 {
            let cutoff = now() - chrono::Duration::days(i64::from(pr_days));
            let n = self.prune_closed_prs(&cutoff).await;
            if n > 0 {
                tracing::info!(prs = n, days = pr_days, "pruned old merged/closed PRs");
            }
        }
        (refs, events)
    }

    /// Forget merged/closed PRs last active before `cutoff`, except those a task uses.
    /// Returns how many were deleted.
    pub async fn prune_closed_prs(&self, cutoff: &orochi_core::Timestamp) -> usize {
        let old = match self.store.closed_prs_before(cutoff).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "list old PRs failed");
                return 0;
            }
        };
        let mut n = 0;
        for pr in old {
            if self.pr_has_task(&pr).await {
                continue;
            }
            match self.store.delete_pr(&pr.key()).await {
                Ok(()) => n += 1,
                Err(e) => tracing::warn!(pr = %pr.key(), error = %e, "delete old PR failed"),
            }
        }
        if n > 0 {
            self.publish(orochi_core::Event::InboxChanged);
        }
        n
    }

    /// Delete snapshot refs of tasks done longer ago than the retention period.
    pub async fn prune_expired_snapshots(&self) -> usize {
        let days = i64::from(self.config().snapshot_retention_days);
        let cutoff = now() - chrono::Duration::days(days);
        let tasks = match self
            .store
            .list_tasks(&TaskFilter {
                archived: ArchivedFilter::All,
                ..Default::default()
            })
            .await
        {
            Ok(t) => t,
            Err(_) => return 0,
        };
        let mut n = 0;
        for t in tasks {
            if t.done_at.is_none_or(|d| d > cutoff) {
                continue;
            }
            if let Ok(repo) = self.store.get_repo(&t.repo_id).await {
                match orochi_git::prune_snapshots(&repo.bare_path, t.id.as_str()).await {
                    Ok(k) => n += k,
                    Err(e) => tracing::warn!(error = %e, "prune failed"),
                }
            }
        }
        n
    }
}
