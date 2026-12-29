//! Whose code a task's checkout holds. This is the one place that decides it; everything that
//! would run project code or hand out credentials asks here: worktree preparation, session
//! launch and resume, setup and teardown hooks, and the daemon's hook dispatch.
//!
//! A checkout is untrusted in a review or triage task, in any task started by an untrusted one,
//! and in any task on a PR whose head is in a fork that is not the user's own. A task made for a
//! PR checks out its head, so it is untrusted unless the head is known to be in the base
//! repository or in the user's fork. A task that started on a branch of its own and got a PR
//! later stays as it is until that PR's head is known to be elsewhere.

use crate::state::AppState;
use orochi_core::transcript::SystemLevel;
use orochi_core::{Repo, SessionId, Task, TaskId, TaskPr};
use std::sync::Arc;

/// Why a task's checkout is untrusted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Untrusted {
    /// Review and triage tasks.
    Review,
    /// PR `pr`'s head is in `owner`'s fork.
    Fork { pr: u64, owner: String },
    /// Whose code PR `pr` holds cannot be told.
    Unknown { pr: u64, why: Unknown },
    /// Found so before, and recorded on the task or its worktree.
    Marked,
}

/// Why a PR's code could not be placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unknown {
    NotSynced,
    NoHeadRepo,
    NoLogin,
    /// The database could not be read.
    Error,
}

impl Untrusted {
    /// What the task is told.
    pub(crate) fn reason(&self) -> String {
        match self {
            Untrusted::Review => "it reviews someone else's code".into(),
            Untrusted::Fork { pr, owner } => format!("PR #{pr} comes from {owner}'s fork"),
            Untrusted::Unknown { pr, why } => match why {
                Unknown::NotSynced => {
                    format!("orochi has not synced PR #{pr}, so whose code it holds is unknown")
                }
                Unknown::NoHeadRepo => format!(
                    "the repository PR #{pr} comes from is gone, so whose code it holds is unknown"
                ),
                Unknown::NoLogin => format!(
                    "your login on the forge is unknown, so PR #{pr}'s fork cannot be told from yours"
                ),
                Unknown::Error => format!("orochi could not check whose code PR #{pr} holds"),
            },
            Untrusted::Marked => "it was recorded as untrusted earlier".into(),
        }
    }
}

/// Where a PR's head is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PrHead {
    /// A branch of the base repository, or of the user's own fork.
    Own,
    /// Someone else's fork.
    Fork(String),
    /// The forge names no head repository (a deleted fork).
    NoHeadRepo,
    /// Not the base repository, and the user's login is unknown.
    NoLogin,
}

/// Place the head of a PR of `base_repo` (`owner/name`). `login` is the user's on that forge.
pub(crate) fn pr_head(base_repo: &str, head_repo: Option<&str>, login: Option<&str>) -> PrHead {
    let Some((head, (owner, _))) = head_repo.and_then(|h| Some((h, h.split_once('/')?))) else {
        return PrHead::NoHeadRepo;
    };
    if head.eq_ignore_ascii_case(base_repo) {
        return PrHead::Own;
    }
    match login.filter(|l| !l.is_empty()) {
        None => PrHead::NoLogin,
        Some(l) if l.eq_ignore_ascii_case(owner) => PrHead::Own,
        Some(_) => PrHead::Fork(owner.to_string()),
    }
}

impl AppState {
    /// The user's login on forge `id`: the connected client's, else the one stored last.
    pub(crate) async fn forge_login(&self, id: &str) -> Option<String> {
        if let Some(me) = self.forge_runtime(id).and_then(|rt| rt.status().me) {
            return Some(me);
        }
        self.store.get_forge_state(id).await.ok().flatten()?.me
    }

    /// Where the head of `pr`, linked by a task of `repo`, is, as the mirror knows it. `None`:
    /// not synced. A head in `repo` itself is the user's own whatever repo the PR is in.
    pub(crate) async fn mirrored_head(
        &self,
        repo: &Repo,
        pr: &TaskPr,
    ) -> Result<Option<PrHead>, orochi_store::StoreError> {
        let forge = repo
            .forge_id
            .clone()
            .or_else(|| self.forge_for_repo(repo).map(|rt| rt.cfg.id.clone()));
        let own = repo.full_name.as_deref();
        let (Some(forge), Some(_)) = (forge, pr.full_repo(own)) else {
            return Ok(None);
        };
        let prs = self
            .store
            .list_prs(&orochi_store::PrFilter {
                forge: Some(forge.clone()),
                state: None,
            })
            .await?;
        let Some(pr) = prs
            .iter()
            .find(|p| pr.is(own, &p.key().full_repo(), p.number))
        else {
            return Ok(None);
        };
        let row = self.store.get_pr_row(&pr.key()).await?;
        let head = row.detail["head_repo"].as_str();
        if let (Some(h), Some(own)) = (head, own) {
            if h.eq_ignore_ascii_case(own) {
                return Ok(Some(PrHead::Own));
            }
        }
        let login = self.forge_login(&forge).await;
        Ok(Some(pr_head(&pr.key().full_repo(), head, login.as_deref())))
    }

    /// Judge `pr` for `task`. `checked_out`: the task's checkout was made from its head,
    /// so not knowing where that is means untrusted.
    async fn judge_pr(&self, task: &Task, pr: &TaskPr, checked_out: bool) -> Option<Untrusted> {
        let number = pr.number;
        let unknown = |why| Untrusted::Unknown { pr: number, why };
        let head = match self.store.get_repo(&task.repo_id).await {
            Ok(repo) => self.mirrored_head(&repo, pr).await,
            Err(e) => Err(e),
        };
        let found = match head {
            Ok(Some(PrHead::Own)) => return None,
            Ok(None) => return checked_out.then(|| unknown(Unknown::NotSynced)),
            Ok(Some(PrHead::Fork(owner))) => Untrusted::Fork { pr: number, owner },
            Ok(Some(PrHead::NoHeadRepo)) => unknown(Unknown::NoHeadRepo),
            Ok(Some(PrHead::NoLogin)) => unknown(Unknown::NoLogin),
            Err(e) => {
                tracing::warn!(task = %task.id, pr = number, error = %e,
                    "cannot tell whose code a PR holds; treating it as untrusted");
                return Some(unknown(Unknown::Error));
            }
        };
        // What cannot change is recorded, so switching branches or losing the PR's details
        // later does not clear it.
        let lasting = matches!(found, Untrusted::Fork { .. })
            || (!checked_out
                && matches!(
                    found,
                    Untrusted::Unknown {
                        why: Unknown::NoHeadRepo,
                        ..
                    }
                ));
        if lasting {
            if let Err(e) = self.store.set_task_untrusted(&task.id).await {
                tracing::warn!(task = %task.id, error = %e, "recording an untrusted task failed");
            }
        }
        Some(found)
    }

    /// Why `task`'s checkout is untrusted; `None`: it is the user's own code.
    pub(crate) async fn untrusted(&self, task: &Task) -> Option<Untrusted> {
        if task.kind.untrusted_checkout() {
            return Some(Untrusted::Review);
        }
        let Ok(record) = self.store.task_trust(&task.id).await else {
            return Some(Untrusted::Marked);
        };
        // The stored task may be newer than the caller's (a PR linked since).
        let linked = match self.store.get_task(&task.id).await {
            Ok(t) => t.pr(),
            Err(_) => task.pr(),
        };
        let checkout = record.checkout_pr.map(TaskPr::from);
        if let Some(pr) = &checkout {
            if let Some(why) = self.judge_pr(task, pr, true).await {
                return Some(why);
            }
        }
        if let Some(pr) = linked.filter(|l| Some(l) != checkout.as_ref()) {
            if let Some(why) = self.judge_pr(task, &pr, false).await {
                return Some(why);
            }
        }
        if record.untrusted {
            return Some(Untrusted::Marked);
        }
        if let Ok(Some(slot)) = self.store.slot_for_task(&task.id).await {
            if orochi_git::is_untrusted_checkout(&slot.path).await {
                return Some(Untrusted::Marked);
            }
        }
        None
    }

    /// [`Self::untrusted`] for a task known only by id. One that no longer exists holds no
    /// checkout.
    pub(crate) async fn untrusted_id(&self, task_id: &TaskId) -> bool {
        match self.store.get_task(task_id).await {
            Ok(t) => self.untrusted(&t).await.is_some(),
            Err(orochi_store::StoreError::NotFound(_)) => false,
            Err(_) => true,
        }
    }

    /// Whether what `task`'s agent writes, and whatever it starts, is to be taken as
    /// untrusted: the task is, or that cannot be told.
    pub(crate) async fn untrusted_source(&self, task: &Task) -> bool {
        // [`Self::untrusted`] goes on without these two when they cannot be read.
        if self.store.get_task(&task.id).await.is_err()
            || self.store.slot_for_task(&task.id).await.is_err()
        {
            return true;
        }
        self.untrusted(task).await.is_some()
    }

    /// Take from an untrusted task what was handed out while it was trusted: its agent socket,
    /// and the terminal and `!` commands started with an SSH agent. (Its session is restarted by
    /// [`Self::enforce_trust`].)
    async fn revoke_ssh_agent(&self, task_id: &TaskId) {
        self.close_ssh_agent(task_id);
        self.kill_trusted_shells(task_id);
        self.close_trusted_terminal(task_id).await;
    }

    /// How to prepare a worktree of `task` on a branch of its own.
    pub(crate) async fn checkout_for(&self, task: &Task) -> orochi_git::Checkout {
        match self.untrusted(task).await {
            Some(_) => orochi_git::Checkout::Untrusted,
            None => orochi_git::Checkout::Own,
        }
    }

    /// How to prepare a worktree of `task` from the head of PR `number`, which is recorded.
    pub(crate) async fn checkout_for_pr(&self, task: &Task, number: u64) -> orochi_git::Checkout {
        if let Err(e) = self.store.set_checkout_pr(&task.id, number).await {
            tracing::warn!(task = %task.id, error = %e, "recording the checked out PR failed");
            return orochi_git::Checkout::Untrusted;
        }
        if self.untrusted(task).await.is_some()
            || self.judge_pr(task, &number.into(), true).await.is_some()
        {
            orochi_git::Checkout::Untrusted
        } else {
            orochi_git::Checkout::Own
        }
    }

    /// [`Self::untrusted`], applied to what is on disk and in the transcript: the worktree of an
    /// untrusted task is marked (which is what keeps its teardown hook, and the hooks `orochi
    /// hook-repo` dispatches, from running), and the task is told once.
    pub(crate) async fn settle_trust(
        &self,
        task: &Task,
        session: Option<&SessionId>,
    ) -> Option<Untrusted> {
        let why = self.untrusted(task).await?;
        self.revoke_ssh_agent(&task.id).await;
        if let Ok(Some(slot)) = self.store.slot_for_task(&task.id).await {
            if orochi_git::is_worktree_root(&slot.path).await {
                if let Err(e) = orochi_git::set_untrusted_checkout(&slot.path, true).await {
                    tracing::warn!(task = %task.id, error = %e, "marking the worktree failed");
                }
            }
        }
        // Review and triage tasks are always so: nothing to tell.
        if !task.kind.untrusted_checkout()
            && self
                .store
                .claim_untrusted_note(&task.id)
                .await
                .unwrap_or(false)
        {
            let text = format!(
                "This task runs untrusted: {}. Setup and teardown hooks and the project's Claude \
                 settings, hooks and MCP servers are skipped, and it gets no SSH agent.",
                why.reason()
            );
            self.system_note(&task.id, session, SystemLevel::Warning, text)
                .await;
        }
        Some(why)
    }

    /// After something that can change whose code a task holds (a PR linked to it, a worktree
    /// prepared): settle it, and restart a session that was launched trusted.
    pub(crate) async fn enforce_trust(self: &Arc<Self>, task_id: &TaskId) {
        let Ok(task) = self.store.get_task(task_id).await else {
            return;
        };
        if task.done_at.is_some() {
            return;
        }
        let session = self
            .store
            .latest_session_for_task(task_id)
            .await
            .ok()
            .flatten()
            .map(|s| s.id);
        if self.settle_trust(&task, session.as_ref()).await.is_none() {
            return;
        }
        if let Some(h) = self.session_handle(task_id) {
            if !h.untrusted {
                self.restart_untrusted(h);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pr_head_is_the_users_own_only_when_known_to_be() {
        let at = |head, login| pr_head("Acme/Widgets", head, login);
        assert_eq!(at(Some("acme/widgets"), None), PrHead::Own);
        assert_eq!(at(Some("acme/widgets"), Some("me")), PrHead::Own);
        assert_eq!(at(Some("Me/widgets"), Some("mE")), PrHead::Own);
        assert_eq!(
            at(Some("carol/widgets"), Some("me")),
            PrHead::Fork("carol".into())
        );
        // A repository of the same owner under another name is a fork of the base repository
        // only when the owner is the user.
        assert_eq!(
            at(Some("acme/widgets-2"), Some("me")),
            PrHead::Fork("acme".into())
        );
        assert_eq!(at(Some("me/widgets"), None), PrHead::NoLogin);
        assert_eq!(at(Some("me/widgets"), Some("")), PrHead::NoLogin);
        assert_eq!(at(None, Some("me")), PrHead::NoHeadRepo);
        assert_eq!(at(Some("widgets"), Some("widgets")), PrHead::NoHeadRepo);
    }
}
