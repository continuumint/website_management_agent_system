//! Handoff state-machine matrix (engine plan §7).
//!
//! Every (from, to) pair is checked against the transition table the
//! agent runtime, the simulated engines, and the intake store consult.

use wms::marketing::handoff::{
    HANDOFF_ALLOWED, HandoffState, TransitionError, assert_transition, legal_targets,
};

fn s(state: HandoffState) -> String {
    state.as_str().to_string()
}

#[test]
fn every_declared_transition_is_legal() {
    for (from, targets) in HANDOFF_ALLOWED {
        for to in *targets {
            let outcome = assert_transition(*from, *to).expect("declared transition");
            assert!(!outcome, "distinct states are not same-state replays");
        }
    }
}

#[test]
fn same_state_writes_are_idempotent_replays() {
    for from in wms::marketing::handoff::all_states() {
        let replay = assert_transition(from, from).expect("same-state always fine");
        assert!(replay);
    }
}

#[test]
fn every_undeclared_transition_is_invalid() {
    for from_state in HANDOFF_ALLOWED.iter().map(|(from, _)| *from) {
        let legal = legal_targets(from_state);
        for to_state in HANDOFF_ALLOWED.iter().map(|(to, _)| *to) {
            let actual_is_ok = assert_transition(from_state, to_state).is_ok();
            let expected = from_state == to_state || legal.contains(&to_state);
            assert_eq!(
                actual_is_ok,
                expected,
                "transition {} → {} mismatch",
                s(from_state),
                s(to_state)
            );
        }
        // The table and the helper agree on the target count.
        assert_eq!(
            HANDOFF_ALLOWED
                .iter()
                .find(|(from, _)| *from == from_state)
                .map(|(_, targets)| targets.len())
                .expect("table entry"),
            legal.len()
        );
    }
}

#[test]
fn the_lost_response_never_mints_a_new_path_to_received() {
    let submitting = legal_targets(HandoffState::Submitting);
    assert!(submitting.contains(&HandoffState::Received));
    assert!(submitting.contains(&HandoffState::PendingReconciliation));
    assert!(submitting.contains(&HandoffState::Failed));
    assert!(!submitting.contains(&HandoffState::Prepared));
    assert!(!submitting.contains(&HandoffState::Cancelled));

    let pending = legal_targets(HandoffState::PendingReconciliation);
    assert!(pending.contains(&HandoffState::Received));
    assert!(pending.contains(&HandoffState::Failed));
    assert_eq!(pending.len(), 2);
}

#[test]
fn received_and_cancelled_are_terminal() {
    assert_eq!(legal_targets(HandoffState::Received).len(), 0);
    assert_eq!(legal_targets(HandoffState::Cancelled).len(), 0);
}

#[test]
fn failed_recovers_explicitly_to_prepared() {
    let failed = legal_targets(HandoffState::Failed);
    assert_eq!(failed.len(), 1);
    assert!(failed.contains(&HandoffState::Prepared));
}

#[test]
fn invalid_transition_error_is_sanitized() {
    let error = assert_transition(HandoffState::Received, HandoffState::Submitting)
        .expect_err("received is terminal");
    assert!(matches!(error, TransitionError::InvalidTransition { .. }));
    assert!(error.to_string().contains("INVALID_TRANSITION"));
    assert!(error.to_string().contains("plan §7"));
}
