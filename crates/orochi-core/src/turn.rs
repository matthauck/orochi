//! Pure derivation of the `Turn` axis from task state.

use crate::model::{AgentState, Turn};

/// Everything `derive_turn` needs; callers fill this from the store.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TurnInputs {
    /// Task explicitly marked done (merged/closed/archived by me).
    pub done: bool,
    /// Task has a permission request awaiting my decision.
    pub pending_permission: bool,
    /// State of the task's live/last session, if any.
    pub agent_state: Option<AgentState>,
    /// Waiting on others (CI running, reviewer not yet responded). M3.
    pub waiting_on_others: bool,
    /// The task's first session is still being prepared (worktree / spawn).
    pub starting: bool,
}

/// Derive whose move it is.
///
/// - done => Nobody
/// - pending permission => Me
/// - agent running => Agent
/// - agent waiting/idle/errored/stopped (finished turn) => Me
/// - starting (first session being prepared) => Agent
/// - no session yet => Me (ready for a prompt); holding no worktree slot does not matter
///   (tasks start at the clone root and take worktrees on demand)
/// - otherwise, if waiting on others (CI/review) => Others
pub fn derive_turn(i: &TurnInputs) -> Turn {
    if i.done {
        return Turn::Nobody;
    }
    if i.pending_permission {
        return Turn::Me;
    }
    if i.starting && i.agent_state.is_none() {
        return Turn::Agent;
    }
    match i.agent_state {
        Some(AgentState::Running) => Turn::Agent,
        Some(AgentState::WaitingPermission) => Turn::Me,
        Some(AgentState::WaitingInput) | Some(AgentState::Idle) | Some(AgentState::Errored) => {
            if i.waiting_on_others {
                Turn::Others
            } else {
                Turn::Me
            }
        }
        Some(AgentState::Stopped) | None => {
            if i.waiting_on_others {
                Turn::Others
            } else {
                Turn::Me
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> TurnInputs {
        TurnInputs::default()
    }

    #[test]
    fn starting_without_session_is_agent() {
        let i = TurnInputs {
            starting: true,
            ..base()
        };
        assert_eq!(derive_turn(&i), Turn::Agent);
    }

    #[test]
    fn done_is_nobody_even_with_pending_permission() {
        let i = TurnInputs {
            done: true,
            pending_permission: true,
            ..base()
        };
        assert_eq!(derive_turn(&i), Turn::Nobody);
    }

    #[test]
    fn pending_permission_is_me() {
        let i = TurnInputs {
            pending_permission: true,
            agent_state: Some(AgentState::Running),
            ..base()
        };
        assert_eq!(derive_turn(&i), Turn::Me);
    }

    #[test]
    fn no_slot_does_not_mean_others() {
        // Tasks start at the clone root with no worktree slot; an idle agent is still my move.
        let i = TurnInputs {
            agent_state: Some(AgentState::WaitingInput),
            ..base()
        };
        assert_eq!(derive_turn(&i), Turn::Me);
    }

    #[test]
    fn running_is_agent() {
        let i = TurnInputs {
            agent_state: Some(AgentState::Running),
            ..base()
        };
        assert_eq!(derive_turn(&i), Turn::Agent);
    }

    #[test]
    fn idle_after_finished_turn_is_me() {
        for s in [
            AgentState::Idle,
            AgentState::WaitingInput,
            AgentState::WaitingPermission,
            AgentState::Errored,
            AgentState::Stopped,
        ] {
            let i = TurnInputs {
                agent_state: Some(s),
                ..base()
            };
            assert_eq!(derive_turn(&i), Turn::Me, "{s:?}");
        }
    }

    #[test]
    fn no_session_is_me() {
        assert_eq!(derive_turn(&base()), Turn::Me);
    }

    #[test]
    fn waiting_on_others_when_idle() {
        let i = TurnInputs {
            agent_state: Some(AgentState::Idle),
            waiting_on_others: true,
            ..base()
        };
        assert_eq!(derive_turn(&i), Turn::Others);
    }
}
