//! The task status state machine: one pure function from everything that decides where a task
//! stands to the single [`TaskStatus`] every client, notification and the inbox go by. Whose
//! move it is ([`Turn`]) and whether the task needs me follow from that status.
//!
//! Inputs are cheap facts the store already has (rows, the PR mirror) plus one lazily
//! recorded one: [`Shipped`], a local git check run only when a work task's turn ends `done`.

use crate::model::{AgentState, TaskKind, Turn};
use crate::pr::{PrState, ReviewDecision};
use crate::status::AgentStatus;
use serde::{Deserialize, Serialize};

/// Where a task stands. Served as `TaskView.status`; see docs/api.md "Task status".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    /// Archived (implies done).
    Archived,
    /// Marked done by me.
    Done,
    /// The first session is being prepared (clone / worktree / spawn; `TaskView.starting`).
    Starting,
    /// A permission request (or an `AskUserQuestion`) awaits my decision.
    NeedsApproval,
    /// The agent is working.
    Running,
    /// The agent is running but held in the `ci_status` tool, waiting for checks.
    WaitingOnCi,
    /// The agent asked a question or wants a go-ahead.
    NeedsInput,
    /// The agent cannot continue without something outside its control.
    Blocked,
    /// The agent's last turn errored.
    Errored,
    /// The linked PR is merged: the end of the line.
    Merged,
    /// The agent is waiting on something external that resolves by itself.
    Waiting,
    /// A finished review of an open PR that is not mine, and I have not reviewed its head
    /// commit yet: my verdict is next.
    YourVerdict,
    /// A finished review of an open PR that is not mine, and I have reviewed its head commit:
    /// the author's move (new commits make it my verdict again).
    WaitingOnAuthor,
    /// A finished review with nothing left for me to do.
    ReviewSubmitted,
    /// Done, but uncommitted changes or commits on no remote.
    Unpushed,
    /// Done and pushed, but no PR yet.
    NoPr,
    /// Done, PR open, waiting on review.
    InReview,
    /// The PR is in the merge queue: GitHub merges it when its turn comes.
    Queued,
    /// In review, and the PR has merge conflicts.
    Conflicts,
    /// In review, and the PR's CI is failing.
    CiFailed,
    /// In review, and a reviewer requested changes.
    ChangesRequested,
    /// In review, and the PR is approved.
    Approved,
    /// Done with nothing to ship (no changes, no worktree): ready for my review.
    Ready,
    /// A session that ended a turn without a verdict.
    Idle,
    /// The session was stopped.
    Stopped,
    /// No session yet.
    New,
}

/// Where a `done` work task's commits stood when its turn ended (local git only, no fetch).
/// Recorded lazily at that turn end, cleared with the agent's verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shipped {
    /// Uncommitted changes, or commits on no remote ref.
    Unpushed,
    /// Pushed and ahead of the default branch, with no PR.
    NoPr,
    /// Pushed, with a PR.
    Pushed,
}

impl Shipped {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "unpushed" => Some(Self::Unpushed),
            "no_pr" => Some(Self::NoPr),
            "pushed" => Some(Self::Pushed),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unpushed => "unpushed",
            Self::NoPr => "no_pr",
            Self::Pushed => "pushed",
        }
    }
}

/// What the PR mirror knows about the task's linked PR.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PrFacts {
    pub state: PrState,
    /// Open with merge conflicts (`pr::pr_has_conflicts`).
    pub conflicts: bool,
    /// Open with failing CI.
    pub ci_failed: bool,
    /// Open with CI finished green (every check passed).
    pub ci_passed: bool,
    /// Open and in the merge queue.
    pub queued: bool,
    pub review: ReviewDecision,
    /// I authored it.
    pub mine: bool,
    /// I submitted a review (approve, request changes or comment) of the PR's head commit.
    pub i_reviewed_head: bool,
}

/// Everything [`TaskStatus::derive`] looks at; the store fills it from its rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusInputs {
    pub kind: TaskKind,
    pub archived: bool,
    pub done: bool,
    /// The first session is being prepared.
    pub starting: bool,
    pub pending_permissions: u32,
    /// State of the task's latest session, if any.
    pub agent_state: Option<AgentState>,
    /// The running agent is held in the `ci_status` tool.
    pub waiting_on_ci: bool,
    /// The agent's end-of-turn verdict (cleared when a new turn starts).
    pub verdict: Option<AgentStatus>,
    /// See [`Shipped`]; only meaningful with `verdict == Some(Done)`.
    pub shipped: Option<Shipped>,
    /// The task has a linked PR (`pr_number`), whether or not the mirror has it.
    pub has_pr: bool,
    /// The linked PR, when the mirror has it.
    pub pr: Option<PrFacts>,
}

impl Default for StatusInputs {
    fn default() -> Self {
        Self {
            kind: TaskKind::Work,
            archived: false,
            done: false,
            starting: false,
            pending_permissions: 0,
            agent_state: None,
            waiting_on_ci: false,
            verdict: None,
            shipped: None,
            has_pr: false,
            pr: None,
        }
    }
}

impl TaskStatus {
    /// The state machine. Earlier rules win:
    ///
    /// 1. archived, done (mine), starting
    /// 2. a pending permission
    /// 3. the agent is working (or held waiting on CI)
    /// 4. the agent needs me: a question, blocked, an error
    /// 5. the linked PR is merged; a work task's open PR is in the merge queue (unless `done`,
    ///    which refines to the same)
    /// 6. the agent's verdict: `waiting` (refined by PR facts once the PR's CI has settled or
    ///    it conflicts), or `done` refined by review / ship / PR facts
    /// 7. otherwise the session's state (idle / stopped / none yet)
    pub fn derive(i: &StatusInputs) -> Self {
        use TaskStatus as S;
        if i.archived {
            return S::Archived;
        }
        if i.done {
            return S::Done;
        }
        if i.starting && i.agent_state.is_none() {
            return S::Starting;
        }
        if i.pending_permissions > 0 || i.agent_state == Some(AgentState::WaitingPermission) {
            return S::NeedsApproval;
        }
        if i.agent_state == Some(AgentState::Running) {
            return if i.waiting_on_ci {
                S::WaitingOnCi
            } else {
                S::Running
            };
        }
        match i.verdict {
            Some(AgentStatus::NeedsInput) => return S::NeedsInput,
            Some(AgentStatus::Blocked) => return S::Blocked,
            _ => {}
        }
        if i.agent_state == Some(AgentState::WaitingInput) {
            return S::NeedsInput;
        }
        if i.agent_state == Some(AgentState::Errored) {
            return S::Errored;
        }
        let pr = i.pr.unwrap_or_default();
        if i.pr.is_some_and(|p| p.state == PrState::Merged) {
            return S::Merged;
        }
        // The forge outranks a soft verdict: a work task whose open PR sits in the merge queue
        // is there whatever the agent last said (`idle`, `waiting`, none), as with `done` below.
        let open_pr = i.has_pr && i.pr.is_some_and(|p| p.state == PrState::Open);
        if open_pr
            && pr.queued
            && i.kind != TaskKind::Review
            && i.verdict != Some(AgentStatus::Done)
        {
            return S::Queued;
        }
        match i.verdict {
            // `waiting` usually means "on CI": once the PR's CI has settled (or a conflict keeps
            // it from running) the PR says more than the stale verdict, so refine it like `done`.
            // While CI is pending or has not started, the agent's word stands.
            Some(AgentStatus::Waiting)
                if open_pr
                    && i.kind != TaskKind::Review
                    && (pr.conflicts || pr.ci_failed || pr.ci_passed) =>
            {
                pr_status(&pr)
            }
            Some(AgentStatus::Waiting) => S::Waiting,
            Some(AgentStatus::Idle) => match i.agent_state {
                Some(AgentState::Stopped) => S::Stopped,
                _ => S::Idle,
            },
            Some(AgentStatus::Done) if i.kind == TaskKind::Review => {
                // Not in the mirror (yet): assume it is still open.
                let open = i.pr.is_none_or(|p| p.state == PrState::Open);
                if i.has_pr && open && !pr.mine {
                    if pr.i_reviewed_head {
                        S::WaitingOnAuthor
                    } else {
                        S::YourVerdict
                    }
                } else {
                    S::ReviewSubmitted
                }
            }
            Some(AgentStatus::Done) => match i.shipped {
                Some(Shipped::Unpushed) => S::Unpushed,
                Some(Shipped::NoPr) if !i.has_pr => S::NoPr,
                // A PR linked after the turn ended makes a `no_pr` task "in review".
                Some(Shipped::NoPr) | Some(Shipped::Pushed) => pr_status(&pr),
                None => S::Ready,
            },
            // Returned above; listed so the match stays exhaustive.
            Some(AgentStatus::NeedsInput) => S::NeedsInput,
            Some(AgentStatus::Blocked) => S::Blocked,
            None => match i.agent_state {
                Some(AgentState::Stopped) => S::Stopped,
                Some(_) => S::Idle,
                None => S::New,
            },
        }
    }

    /// Whose move it is.
    pub fn turn(self) -> Turn {
        use TaskStatus as S;
        match self {
            S::Archived | S::Done => Turn::Nobody,
            S::Starting | S::Running => Turn::Agent,
            S::WaitingOnCi | S::Waiting | S::InReview | S::WaitingOnAuthor | S::Queued => {
                Turn::Others
            }
            _ => Turn::Me,
        }
    }

    /// Something only I can unblock: an `agent_needs_me` inbox item, and a push notification
    /// when the agent's turn ends here.
    pub fn needs_me(self) -> bool {
        matches!(
            self,
            Self::NeedsApproval | Self::NeedsInput | Self::Errored | Self::YourVerdict
        )
    }

    /// Lower-case label, used for notifications (clients have their own wording).
    pub fn label(self) -> &'static str {
        use TaskStatus as S;
        match self {
            S::Archived => "archived",
            S::Done => "done",
            S::Starting => "starting",
            S::NeedsApproval => "needs approval",
            S::Running => "running",
            S::WaitingOnCi => "waiting on CI",
            S::NeedsInput => "needs your input",
            S::Blocked => "blocked",
            S::Errored => "errored",
            S::Merged => "merged",
            S::Waiting => "waiting",
            S::YourVerdict => "your verdict",
            S::WaitingOnAuthor => "waiting on author",
            S::ReviewSubmitted => "review submitted",
            S::Unpushed => "ready to push",
            S::NoPr => "ready for PR",
            S::InReview => "waiting on review",
            S::Queued => "in merge queue",
            S::Conflicts => "merge conflict",
            S::CiFailed => "CI failed",
            S::ChangesRequested => "changes requested",
            S::Approved => "approved",
            S::Ready => "ready for review",
            S::Idle => "idle",
            S::Stopped => "stopped",
            S::New => "new",
        }
    }
}

/// Where a work task with an open PR stands, from the PR alone.
fn pr_status(pr: &PrFacts) -> TaskStatus {
    use TaskStatus as S;
    if pr.queued {
        S::Queued
    } else if pr.conflicts {
        S::Conflicts
    } else if pr.ci_failed {
        S::CiFailed
    } else if pr.review == ReviewDecision::ChangesRequested {
        S::ChangesRequested
    } else if pr.review == ReviewDecision::Approved {
        S::Approved
    } else {
        S::InReview
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AgentState as A;
    use TaskStatus as S;

    fn d(i: StatusInputs) -> S {
        S::derive(&i)
    }

    fn idle_done() -> StatusInputs {
        StatusInputs {
            agent_state: Some(A::Idle),
            verdict: Some(AgentStatus::Done),
            ..Default::default()
        }
    }

    fn open_pr() -> PrFacts {
        PrFacts::default()
    }

    #[test]
    fn lifecycle_basics() {
        assert_eq!(d(StatusInputs::default()), S::New);
        let starting = StatusInputs {
            starting: true,
            ..Default::default()
        };
        assert_eq!(d(starting), S::Starting);
        let running = StatusInputs {
            agent_state: Some(A::Running),
            ..Default::default()
        };
        assert_eq!(d(running), S::Running);
        assert_eq!(
            d(StatusInputs {
                waiting_on_ci: true,
                ..running
            }),
            S::WaitingOnCi
        );
        for (st, want) in [
            (A::Idle, S::Idle),
            (A::Stopped, S::Stopped),
            (A::Errored, S::Errored),
            (A::WaitingInput, S::NeedsInput),
            (A::WaitingPermission, S::NeedsApproval),
        ] {
            let i = StatusInputs {
                agent_state: Some(st),
                ..Default::default()
            };
            assert_eq!(d(i), want, "{st:?}");
        }
    }

    #[test]
    fn mine_beats_everything() {
        let busy = StatusInputs {
            pending_permissions: 2,
            agent_state: Some(A::Running),
            ..Default::default()
        };
        assert_eq!(d(StatusInputs { done: true, ..busy }), S::Done);
        assert_eq!(
            d(StatusInputs {
                archived: true,
                done: true,
                ..busy
            }),
            S::Archived
        );
        assert_eq!(d(busy), S::NeedsApproval);
    }

    #[test]
    fn verdicts() {
        for (v, want) in [
            (AgentStatus::NeedsInput, S::NeedsInput),
            (AgentStatus::Blocked, S::Blocked),
            (AgentStatus::Waiting, S::Waiting),
            (AgentStatus::Done, S::Ready),
            (AgentStatus::Idle, S::Idle),
        ] {
            let i = StatusInputs {
                verdict: Some(v),
                ..idle_done()
            };
            assert_eq!(d(i), want, "{v:?}");
        }
    }

    #[test]
    fn merged_ends_the_story_unless_the_agent_needs_me() {
        let merged = Some(PrFacts {
            state: PrState::Merged,
            ..Default::default()
        });
        let base = StatusInputs {
            has_pr: true,
            pr: merged,
            shipped: Some(Shipped::Unpushed),
            ..idle_done()
        };
        assert_eq!(d(base), S::Merged);
        let review = StatusInputs {
            kind: TaskKind::Review,
            ..base
        };
        assert_eq!(d(review), S::Merged);
        let waiting = StatusInputs {
            verdict: Some(AgentStatus::Waiting),
            ..base
        };
        assert_eq!(d(waiting), S::Merged);
        let asks = StatusInputs {
            verdict: Some(AgentStatus::NeedsInput),
            agent_state: Some(A::WaitingInput),
            ..base
        };
        assert_eq!(d(asks), S::NeedsInput);
        let running = StatusInputs {
            agent_state: Some(A::Running),
            verdict: None,
            ..base
        };
        assert_eq!(d(running), S::Running);
    }

    #[test]
    fn shipping() {
        let ship = |shipped, has_pr, pr| {
            d(StatusInputs {
                shipped,
                has_pr,
                pr,
                ..idle_done()
            })
        };
        assert_eq!(ship(None, false, None), S::Ready);
        assert_eq!(
            ship(Some(Shipped::Unpushed), true, Some(open_pr())),
            S::Unpushed
        );
        assert_eq!(ship(Some(Shipped::NoPr), false, None), S::NoPr);
        // A PR linked after the turn ended.
        assert_eq!(ship(Some(Shipped::NoPr), true, None), S::InReview);
        assert_eq!(ship(Some(Shipped::Pushed), true, None), S::InReview);
        let pr = |f: fn(&mut PrFacts)| {
            let mut p = open_pr();
            f(&mut p);
            ship(Some(Shipped::Pushed), true, Some(p))
        };
        assert_eq!(pr(|p| p.review = ReviewDecision::Approved), S::Approved);
        // In the merge queue beats everything else about an open PR.
        assert_eq!(
            pr(|p| {
                p.review = ReviewDecision::Approved;
                p.queued = true
            }),
            S::Queued
        );
        assert_eq!(
            pr(|p| p.review = ReviewDecision::ChangesRequested),
            S::ChangesRequested
        );
        assert_eq!(
            pr(|p| {
                p.review = ReviewDecision::Approved;
                p.ci_failed = true
            }),
            S::CiFailed
        );
        assert_eq!(
            pr(|p| {
                p.ci_failed = true;
                p.conflicts = true
            }),
            S::Conflicts
        );
    }

    #[test]
    fn merge_queue_outranks_a_soft_verdict() {
        let queued = PrFacts {
            queued: true,
            review: ReviewDecision::Approved,
            ci_passed: true,
            ..open_pr()
        };
        let with = |verdict, agent_state| {
            d(StatusInputs {
                verdict,
                agent_state,
                has_pr: true,
                pr: Some(queued),
                ..Default::default()
            })
        };
        // The agent said `idle` or `waiting` (or nothing): the queue is where it stands.
        assert_eq!(with(Some(AgentStatus::Idle), Some(A::Idle)), S::Queued);
        assert_eq!(with(Some(AgentStatus::Waiting), Some(A::Idle)), S::Queued);
        assert_eq!(with(None, Some(A::Idle)), S::Queued);
        assert_eq!(with(None, Some(A::Stopped)), S::Queued);
        assert_eq!(
            with(Some(AgentStatus::Done), Some(A::Idle)),
            S::Ready,
            "done goes by ship state"
        );
        // Still the agent's turn, or it needs me: those win.
        assert_eq!(with(None, Some(A::Running)), S::Running);
        assert_eq!(
            with(Some(AgentStatus::NeedsInput), Some(A::WaitingInput)),
            S::NeedsInput
        );
        assert_eq!(with(Some(AgentStatus::Blocked), Some(A::Idle)), S::Blocked);
        // Left the queue (dequeued, or merged).
        let left = |state, queued| {
            d(StatusInputs {
                verdict: Some(AgentStatus::Idle),
                agent_state: Some(A::Idle),
                has_pr: true,
                pr: Some(PrFacts {
                    state,
                    queued,
                    ..open_pr()
                }),
                ..Default::default()
            })
        };
        assert_eq!(left(PrState::Open, false), S::Idle);
        assert_eq!(left(PrState::Merged, false), S::Merged);
        // A review task of someone's queued PR is not mine to ship.
        let review = StatusInputs {
            kind: TaskKind::Review,
            verdict: Some(AgentStatus::Idle),
            agent_state: Some(A::Idle),
            has_pr: true,
            pr: Some(queued),
            ..Default::default()
        };
        assert_eq!(d(review), S::Idle);
    }

    #[test]
    fn waiting_gives_way_once_ci_has_settled() {
        let waiting = |f: fn(&mut PrFacts)| {
            let mut p = open_pr();
            f(&mut p);
            d(StatusInputs {
                verdict: Some(AgentStatus::Waiting),
                agent_state: Some(A::Idle),
                has_pr: true,
                pr: Some(p),
                ..Default::default()
            })
        };
        // CI pending or not started: the agent's word stands.
        assert_eq!(waiting(|_| {}), S::Waiting);
        assert_eq!(waiting(|p| p.review = ReviewDecision::Approved), S::Waiting);
        // CI settled: the PR says where it stands.
        assert_eq!(waiting(|p| p.ci_passed = true), S::InReview);
        assert_eq!(
            waiting(|p| {
                p.ci_passed = true;
                p.review = ReviewDecision::Approved
            }),
            S::Approved
        );
        assert_eq!(waiting(|p| p.ci_failed = true), S::CiFailed);
        // A conflict keeps CI from starting at all.
        assert_eq!(waiting(|p| p.conflicts = true), S::Conflicts);
        // No PR in the mirror yet, or no PR: still waiting.
        let bare = |has_pr| {
            d(StatusInputs {
                verdict: Some(AgentStatus::Waiting),
                agent_state: Some(A::Idle),
                has_pr,
                pr: None,
                ..Default::default()
            })
        };
        assert_eq!(bare(true), S::Waiting);
        assert_eq!(bare(false), S::Waiting);
    }

    #[test]
    fn review_verdict() {
        let review = |pr: Option<PrFacts>, has_pr| {
            d(StatusInputs {
                kind: TaskKind::Review,
                has_pr,
                pr,
                ..idle_done()
            })
        };
        assert_eq!(review(Some(open_pr()), true), S::YourVerdict);
        assert_eq!(review(None, false), S::ReviewSubmitted);
        // Not in the mirror (yet): still my verdict.
        assert_eq!(review(None, true), S::YourVerdict);
        // I reviewed the head: the author's move, not mine.
        let gave = PrFacts {
            i_reviewed_head: true,
            ..open_pr()
        };
        assert_eq!(review(Some(gave), true), S::WaitingOnAuthor);
        let mine = PrFacts {
            mine: true,
            ..open_pr()
        };
        assert_eq!(review(Some(mine), true), S::ReviewSubmitted);
        let closed = PrFacts {
            state: PrState::Closed,
            ..open_pr()
        };
        assert_eq!(review(Some(closed), true), S::ReviewSubmitted);
        // Stopped after the review also waits for my verdict.
        let stopped = StatusInputs {
            kind: TaskKind::Review,
            has_pr: true,
            pr: Some(open_pr()),
            agent_state: Some(A::Stopped),
            ..idle_done()
        };
        assert_eq!(d(stopped), S::YourVerdict);
    }

    #[test]
    fn turn_and_needs_me() {
        assert_eq!(S::Done.turn(), Turn::Nobody);
        assert_eq!(S::Archived.turn(), Turn::Nobody);
        assert_eq!(S::Running.turn(), Turn::Agent);
        assert_eq!(S::Starting.turn(), Turn::Agent);
        for s in [
            S::WaitingOnCi,
            S::Waiting,
            S::InReview,
            S::WaitingOnAuthor,
            S::Queued,
        ] {
            assert_eq!(s.turn(), Turn::Others, "{s:?}");
        }
        for s in [S::NeedsApproval, S::NeedsInput, S::Idle, S::New, S::Ready] {
            assert_eq!(s.turn(), Turn::Me, "{s:?}");
        }
        for s in [S::NeedsApproval, S::NeedsInput, S::Errored, S::YourVerdict] {
            assert!(s.needs_me(), "{s:?}");
        }
        for s in [
            S::Idle,
            S::Ready,
            S::Blocked,
            S::Merged,
            S::Waiting,
            S::WaitingOnAuthor,
        ] {
            assert!(!s.needs_me(), "{s:?}");
        }
    }

    #[test]
    fn wire_names() {
        assert_eq!(
            serde_json::to_string(&S::ChangesRequested).unwrap(),
            "\"changes_requested\""
        );
        assert_eq!(
            serde_json::to_string(&S::WaitingOnCi).unwrap(),
            "\"waiting_on_ci\""
        );
        for s in [Shipped::Unpushed, Shipped::NoPr, Shipped::Pushed] {
            assert_eq!(Shipped::parse(s.as_str()), Some(s));
        }
    }
}
