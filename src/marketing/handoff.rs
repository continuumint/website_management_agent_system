//! The lead-handoff state machine (engine plan §7), encoded as a
//! transition table the agent runtime, the offline simulated engines,
//! and the intake store all consult.
//!
//! States: `Prepared → Submitting → Received | PendingReconciliation |
//! Failed`, with `Cancelled` and the explicit safe recovery `Failed →
//! Prepared`. `Received` and `Cancelled` are terminal. Same-state
//! writes are idempotent replays, not transitions.
//!
//! A lost response is `PendingReconciliation`, never success, never a
//! new key. `PendingReconciliation → Received` on a found receipt,
//! `→ Failed` on an established absence.

use std::collections::BTreeSet;

/// Plan §7 / engine `HANDOFF_STATES` spellings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HandoffState {
    Prepared,
    Submitting,
    Received,
    PendingReconciliation,
    Failed,
    Cancelled,
}

impl HandoffState {
    pub fn as_str(self) -> &'static str {
        match self {
            HandoffState::Prepared => "Prepared",
            HandoffState::Submitting => "Submitting",
            HandoffState::Received => "Received",
            HandoffState::PendingReconciliation => "PendingReconciliation",
            HandoffState::Failed => "Failed",
            HandoffState::Cancelled => "Cancelled",
        }
    }

    fn all() -> [Self; 6] {
        [
            Self::Prepared,
            Self::Submitting,
            Self::Received,
            Self::PendingReconciliation,
            Self::Failed,
            Self::Cancelled,
        ]
    }

    /// Parse the engine's `recovery_state` spelling; unknown spellings
    /// are invalid input, never silently coerced.
    pub fn parse(raw: &str) -> Option<Self> {
        Self::all().into_iter().find(|state| state.as_str() == raw)
    }
}

impl std::fmt::Display for HandoffState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

/// Legal transitions (engine `HANDOFF_ALLOWED`).
pub const HANDOFF_ALLOWED: &[(HandoffState, &[HandoffState])] = &[
    (
        HandoffState::Prepared,
        &[HandoffState::Submitting, HandoffState::Cancelled],
    ),
    (
        HandoffState::Submitting,
        &[
            HandoffState::Received,
            HandoffState::PendingReconciliation,
            HandoffState::Failed,
        ],
    ),
    (
        HandoffState::PendingReconciliation,
        &[HandoffState::Received, HandoffState::Failed],
    ),
    (HandoffState::Failed, &[HandoffState::Prepared]),
    (HandoffState::Received, &[]),
    (HandoffState::Cancelled, &[]),
];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TransitionError {
    #[error(
        "INVALID_TRANSITION: handoff state {from} → {to} is not a permitted transition (plan §7)"
    )]
    InvalidTransition {
        from: &'static str,
        to: &'static str,
    },
    #[error("unknown handoff state {0}")]
    UnknownState(String),
}

/// Whether `from → to` is legal. Same-state writes are idempotent
/// replays and permitted (`Ok(true)` signals a same-state replay).
pub fn assert_transition(from: HandoffState, to: HandoffState) -> Result<bool, TransitionError> {
    if from == to {
        return Ok(true);
    }
    let target = HANDOFF_ALLOWED
        .iter()
        .find(|(source, _)| *source == from)
        .map(|(_, targets)| *targets);
    match target {
        Some(targets) if targets.contains(&to) => Ok(false),
        _ => Err(TransitionError::InvalidTransition {
            from: from.as_str(),
            to: to.as_str(),
        }),
    }
}

/// Every `(from, to)` pair the engine's transition table refuses; used
/// by the state-machine matrix test so legality is asserted both ways.
pub fn all_states() -> impl Iterator<Item = HandoffState> {
    HandoffState::all().into_iter()
}

/// The set of legal targets for one state (matrix-test helper).
pub fn legal_targets(from: HandoffState) -> BTreeSet<HandoffState> {
    HANDOFF_ALLOWED
        .iter()
        .find(|(source, _)| *source == from)
        .map(|(_, targets)| targets.iter().copied().collect())
        .unwrap_or_default()
}
