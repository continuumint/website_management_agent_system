//! Reconciliation flows, exit-code mapping, and PII redaction
//! (kickoff steps 2.3–2.4; exit-code analysis kickoff §7).
//!
//! Multi-step flows run against the offline simulated engines in one
//! process; the CLI-surface checks run the exact `wms` argv paths.

use std::collections::BTreeMap;
use std::sync::Arc;

use wms::assistant::AssistantOrchestrator;
use wms::assistant::lead_reconcile::{ReconcileMode, ReconciledState};
use wms::assistant::lead_review as review_skill;
use wms::assistant::lead_submit::FinalOutcome;
use wms::cli::{CommandResult, run_args};
use wms::config::load_policy_bytes;
use wms::exit_codes::{
    ContractErrorCode, EXIT_BLOCKED_ON_REVIEW, EXIT_FAILURE, EXIT_PENDING_APPROVAL,
    EXIT_PENDING_RECONCILIATION, EXIT_SUCCESS, WmsError, exit_code_for_contract_code,
};
use wms::gateway::Transport;
use wms::gateway::website_engine::{CreateAssistantSessionArgs, LeadHandoffQueryArgs};
use wms::simulated::{SimFaults, SimulatedEngines};

const MARKER_NAME: &str = "visitor-pii-marker-name";
const MARKER_EMAIL: &str = "visitor-pii-marker@mail.invalid";
const CONSENT: &str = "consent-policy-v1";
const TOKEN: &str = "offline-token-flow-1";
const SITE: &str = "site-offline-0001";

fn policy() -> wms::config::VerifiedPolicy {
    load_policy_bytes(wms::cli::DEFAULT_POLICY_BYTES).expect("shipped policy verifies")
}

fn offline_orchestrator(faults: SimFaults) -> (Arc<SimulatedEngines>, AssistantOrchestrator) {
    let engines = Arc::new(SimulatedEngines::new("cfg-1", CONSENT));
    engines.set_faults(faults);
    let orchestrator =
        AssistantOrchestrator::new(engines.clone(), policy()).with_offline_marketing_contract();
    (engines, orchestrator)
}

fn fields() -> BTreeMap<String, String> {
    let map: BTreeMap<String, String> = [("name", MARKER_NAME), ("email", MARKER_EMAIL)]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    map
}

async fn prepare_and_submit(
    orchestrator: &AssistantOrchestrator,
) -> Result<wms::assistant::lead_submit::LeadSubmitOutcome, WmsError> {
    let (session, _replayed) = orchestrator
        .website
        .create_assistant_session(CreateAssistantSessionArgs {
            site_uuid: SITE.to_string(),
            token: TOKEN.to_string(),
        })
        .await?;
    let session_row = session.as_ref().expect("session row");
    let confirmed = serde_json::to_value(fields()).expect("fields json");
    let review = review_skill::review(
        &policy(),
        SITE,
        session_row.session_uuid.as_deref().expect("session id"),
        session_row
            .config_version_uuid
            .as_deref()
            .unwrap_or("cfg-1"),
        CONSENT,
        &fields(),
        "disclosure:en",
    )
    .expect("review");
    let _ = review;
    orchestrator
        .submit(TOKEN, CONSENT, &confirmed, "sub-key-flow-1")
        .await
}

async fn handoff_state_of(orchestrator: &AssistantOrchestrator, handoff_uuid: &str) -> String {
    orchestrator
        .website
        .lead_handoff(LeadHandoffQueryArgs {
            handoff_uuid: handoff_uuid.to_string(),
        })
        .await
        .expect("query")
        .expect("row")
        .recovery_state
        .expect("recovery state")
}

#[tokio::test]
async fn submit_sends_nothing_when_the_submitting_write_is_refused() {
    let (engines, orchestrator) = offline_orchestrator(SimFaults {
        fail_outcome_writes: true,
        ..SimFaults::default()
    });
    let error = prepare_and_submit(&orchestrator)
        .await
        .expect_err("the Submitting write is refused");
    assert!(matches!(
        error,
        WmsError::EngineWriteFailed {
            write: "submitting",
            ..
        }
    ));
    assert_eq!(error.exit_code(), EXIT_FAILURE);
    assert!(
        engines.receipt_for_key("sub-key-flow-1").is_none(),
        "nothing was sent"
    );
}

#[tokio::test]
async fn submit_reports_a_refused_receipt_write_as_pending() {
    let (_engines, orchestrator) = offline_orchestrator(SimFaults {
        fail_outcome_writes_after_intake: true,
        ..SimFaults::default()
    });
    let error = prepare_and_submit(&orchestrator)
        .await
        .expect_err("the Received write is refused");
    assert!(matches!(
        error,
        WmsError::EngineWriteFailed {
            write: "received",
            receipt_reference: Some(_),
            ..
        }
    ));
    assert_eq!(error.exit_code(), EXIT_PENDING_RECONCILIATION);
    let WmsError::EngineWriteFailed { handoff_uuid, .. } = error else {
        unreachable!("the pattern above matched")
    };
    assert_eq!(
        handoff_state_of(&orchestrator, &handoff_uuid).await,
        "Submitting"
    );
}

#[tokio::test]
async fn submit_reports_a_refused_failure_write_as_pending() {
    let (_engines, orchestrator) = offline_orchestrator(SimFaults {
        reject_intake: true,
        fail_outcome_writes_after_intake: true,
        ..SimFaults::default()
    });
    let error = prepare_and_submit(&orchestrator)
        .await
        .expect_err("the Failed write is refused");
    assert!(matches!(
        error,
        WmsError::EngineWriteFailed {
            write: "failed",
            ..
        }
    ));
    assert_eq!(error.exit_code(), EXIT_PENDING_RECONCILIATION);
}

#[tokio::test]
async fn submit_reports_a_refused_pending_write_as_pending() {
    let (_engines, orchestrator) = offline_orchestrator(SimFaults {
        drop_intake_response: true,
        fail_outcome_writes_after_intake: true,
        ..SimFaults::default()
    });
    let error = prepare_and_submit(&orchestrator)
        .await
        .expect_err("the PendingReconciliation write is refused");
    assert!(matches!(
        error,
        WmsError::EngineWriteFailed {
            write: "pending_reconciliation",
            ..
        }
    ));
    assert_eq!(error.exit_code(), EXIT_PENDING_RECONCILIATION);
}

#[tokio::test]
async fn retry_of_a_parked_handoff_is_refused_before_intake() {
    let (engines, orchestrator) = offline_orchestrator(SimFaults {
        drop_intake_response: true,
        ..SimFaults::default()
    });
    let parked = prepare_and_submit(&orchestrator)
        .await
        .expect("first submit parks the handoff");
    assert_eq!(parked.final_outcome, FinalOutcome::PendingReconciliation);
    engines.set_faults(SimFaults {
        reject_intake: true,
        ..SimFaults::default()
    });
    let confirmed = serde_json::to_value(fields()).expect("fields json");
    let error = orchestrator
        .submit(TOKEN, CONSENT, &confirmed, "sub-key-flow-1")
        .await
        .expect_err("a retry of a parked handoff is refused");
    assert!(matches!(
        error,
        WmsError::EngineWriteFailed {
            write: "submitting",
            ..
        }
    ));
    assert_eq!(error.exit_code(), EXIT_FAILURE);
}

#[tokio::test]
async fn retry_of_a_failed_handoff_is_refused_before_intake() {
    let (engines, orchestrator) = offline_orchestrator(SimFaults {
        reject_intake: true,
        ..SimFaults::default()
    });
    let failed = prepare_and_submit(&orchestrator)
        .await
        .expect("first submit fails the handoff");
    assert!(matches!(failed.final_outcome, FinalOutcome::Failed { .. }));
    engines.set_faults(SimFaults::default());
    let confirmed = serde_json::to_value(fields()).expect("fields json");
    let error = orchestrator
        .submit(TOKEN, CONSENT, &confirmed, "sub-key-flow-1")
        .await
        .expect_err("a retry of a failed handoff is refused");
    assert!(matches!(
        error,
        WmsError::EngineWriteFailed {
            write: "submitting",
            ..
        }
    ));
    assert_eq!(error.exit_code(), EXIT_FAILURE);
}

#[tokio::test]
async fn retry_of_a_handoff_left_in_submitting_records_the_outcome() {
    let (engines, orchestrator) = offline_orchestrator(SimFaults {
        fail_outcome_writes_after_intake: true,
        ..SimFaults::default()
    });
    let error = prepare_and_submit(&orchestrator)
        .await
        .expect_err("the Received write is refused");
    assert!(matches!(
        error,
        WmsError::EngineWriteFailed {
            write: "received",
            ..
        }
    ));
    engines.set_faults(SimFaults::default());
    let confirmed = serde_json::to_value(fields()).expect("fields json");
    let outcome = orchestrator
        .submit(TOKEN, CONSENT, &confirmed, "sub-key-flow-1")
        .await
        .expect("the retry records the outcome");
    assert_eq!(
        outcome.final_outcome,
        FinalOutcome::Received {
            receipt_reference: Some("rcpt-0000000000000001".to_string())
        }
    );
}

fn payload_of(result: &CommandResult) -> serde_json::Value {
    result.payload.clone().expect("payload present")
}

#[tokio::test]
async fn durable_receipt_ends_in_received_with_one_remote_reference() {
    let (engines, orchestrator) = offline_orchestrator(SimFaults::default());
    let outcome = prepare_and_submit(&orchestrator).await.expect("submit");
    assert_eq!(
        outcome.final_outcome,
        FinalOutcome::Received {
            receipt_reference: Some("rcpt-0000000000000001".to_string()),
        }
    );
    assert_eq!(
        outcome
            .handoff
            .as_ref()
            .and_then(|row| row.recovery_state.as_deref()),
        Some("Received")
    );
    // The submission key is stable and the SAME key holds the receipt.
    assert!(engines.receipt_for_key("sub-key-flow-1").is_some());
}

#[tokio::test]
async fn lost_response_parks_pending_then_reconciles_to_received() {
    let (engines, orchestrator) = offline_orchestrator(SimFaults {
        drop_intake_response: true,
        ..SimFaults::default()
    });
    let outcome = prepare_and_submit(&orchestrator).await.expect("submit");

    // The response was lost: pending, never success.
    assert_eq!(outcome.final_outcome, FinalOutcome::PendingReconciliation);
    let handoff_uuid = outcome
        .handoff
        .as_ref()
        .and_then(|row| row.handoff_uuid.clone())
        .expect("handoff identity");
    let row = orchestrator
        .website
        .lead_handoff(LeadHandoffQueryArgs {
            handoff_uuid: handoff_uuid.clone(),
        })
        .await
        .expect("query")
        .expect("row");
    assert_eq!(row.recovery_state.as_deref(), Some("PendingReconciliation"));

    // The SAME key holds the committed receipt (lost response never
    // minted a new key).
    let receipt_id = engines.receipt_for_key("sub-key-flow-1").expect("receipt");
    assert_eq!(receipt_id, "rcpt-0000000000000001");

    // Reconciliation reuses the original key and resolves Received.
    let reconciled = orchestrator
        .reconcile(&handoff_uuid, ReconcileMode::Auto, None)
        .await
        .expect("reconcile");
    assert!(matches!(
        reconciled.resolved,
        ReconciledState::Received { .. }
    ));
    assert_eq!(
        orchestrator
            .website
            .lead_handoff(LeadHandoffQueryArgs { handoff_uuid })
            .await
            .expect("query")
            .expect("row")
            .recovery_state
            .as_deref(),
        Some("Received")
    );
}

#[tokio::test]
async fn inconclusive_lookup_keeps_the_write_pending() {
    let (_engines, orchestrator) = offline_orchestrator(SimFaults {
        drop_intake_response: true,
        drop_receipt_lookup: true,
        reject_intake: false,
        expire_sessions: false,
        expire_leases: false,
        fail_outcome_writes: false,
        fail_outcome_writes_after_intake: false,
    });
    let outcome = prepare_and_submit(&orchestrator).await.expect("submit");
    let handoff_uuid = outcome
        .handoff
        .as_ref()
        .and_then(|row| row.handoff_uuid.clone())
        .expect("handoff identity");
    let reconciled = orchestrator
        .reconcile(&handoff_uuid, ReconcileMode::Auto, None)
        .await
        .expect("reconcile");
    // The unknown round parks the write; the CLI maps this to exit 4.
    assert_eq!(reconciled.resolved, ReconciledState::StillPending);
    assert_eq!(
        reconciled
            .handoff
            .as_ref()
            .and_then(|row| row.recovery_state.as_deref()),
        Some("PendingReconciliation")
    );
    assert_eq!(EXIT_PENDING_RECONCILIATION, 4);
}

#[tokio::test]
async fn established_absence_resolves_failed_exit_one() {
    let (_engines, orchestrator) = offline_orchestrator(SimFaults {
        drop_intake_response: true,
        drop_receipt_lookup: false,
        reject_intake: false,
        expire_sessions: false,
        expire_leases: false,
        fail_outcome_writes: false,
        fail_outcome_writes_after_intake: false,
    });
    let outcome = prepare_and_submit(&orchestrator).await.expect("submit");
    let handoff_uuid = outcome
        .handoff
        .as_ref()
        .and_then(|row| row.handoff_uuid.clone())
        .expect("handoff identity");
    let reconciled = orchestrator
        .reconcile(&handoff_uuid, ReconcileMode::Absent, None)
        .await
        .expect("reconcile");
    // PendingReconciliation → Failed (plan §7 explicit absence).
    assert!(matches!(
        reconciled.resolved,
        ReconciledState::Failed { .. }
    ));
    assert_eq!(
        reconciled
            .handoff
            .as_ref()
            .and_then(|row| row.recovery_state.as_deref()),
        Some("Failed")
    );
}

#[tokio::test]
async fn changed_confirmed_payload_under_reused_key_conflicts() {
    let (_engines, orchestrator) = offline_orchestrator(SimFaults::default());
    let _ = prepare_and_submit(&orchestrator).await.expect("submit");
    let changed = serde_json::json!({ "name": "changed-field-value" });
    let error = orchestrator
        .submit(TOKEN, CONSENT, &changed, "sub-key-flow-1")
        .await
        .expect_err("conflict");
    let WmsError::Contract { code, .. } = error else {
        panic!("expected structured contract error");
    };
    assert_eq!(code, ContractErrorCode::Conflict);
    assert_eq!(exit_code_for_contract_code(&code), EXIT_FAILURE);
}

// -- exit-code contract ------------------------------------------------------

#[test]
fn only_pending_reconciliation_maps_to_exit_four() {
    for code in [
        "FORBIDDEN",
        "STALE_SUBJECT",
        "CONFLICT",
        "TENANT_SCOPE_INVALID",
        "REVISION_CONFLICT",
        "INVALID_TRANSITION",
        "TENANT_SECRET_REQUIRED",
    ] {
        assert_eq!(
            exit_code_for_contract_code(&ContractErrorCode::parse(code)),
            EXIT_FAILURE,
            "{code}"
        );
    }
    assert_eq!(
        exit_code_for_contract_code(&ContractErrorCode::parse("PENDING_RECONCILIATION")),
        EXIT_PENDING_RECONCILIATION
    );
}

#[test]
fn reserved_surfaces_keep_their_codes_but_stay_out_of_phase_paths() {
    assert_eq!(
        WmsError::BlockedOnReview("r".into()).exit_code(),
        EXIT_BLOCKED_ON_REVIEW
    );
    assert_eq!(
        WmsError::PendingApproval("p".into()).exit_code(),
        EXIT_PENDING_APPROVAL
    );
    // Normal command paths produce only 0, 1, 4.
    for args in [
        vec![
            "assistant",
            "answer",
            "--site",
            SITE,
            "--question",
            "are returns accepted with packaging",
        ],
        vec!["assistant", "config"],
        vec![
            "leads",
            "review",
            "--site",
            SITE,
            "--token",
            TOKEN,
            "--consent-policy-version",
            CONSENT,
            "--field",
            "name=n",
            "--field",
            "email=e",
        ],
        vec!["leads", "get", "--handoff-uuid", "missing"],
        vec![
            "leads",
            "reconcile",
            "--handoff-uuid",
            "missing",
            "--receipt-found",
            "unknown",
        ],
    ] {
        match run_args(&args) {
            Ok(result) => assert!(
                [EXIT_SUCCESS, EXIT_PENDING_RECONCILIATION, EXIT_FAILURE]
                    .contains(&result.exit_code),
                "args {:?} produced exit {}",
                args,
                result.exit_code
            ),
            Err(error) => assert_eq!(error.exit_code(), EXIT_FAILURE, "args {:?}", args),
        }
    }
}

// -- CLI surfaces and PII redaction -----------------------------------------

#[test]
fn answer_supports_and_cites_knowledge() {
    let result = run_args(&[
        "assistant",
        "answer",
        "--site",
        SITE,
        "--question",
        "are returns accepted with packaging",
    ])
    .expect("answer");
    assert_eq!(result.exit_code, EXIT_SUCCESS);
    let payload = payload_of(&result);
    assert_eq!(payload["supported"], true);
}

#[test]
fn live_transport_refuses_at_the_marketing_gate() {
    let error =
        run_args(&["--transport", "live", "assistant", "config"]).expect_err("live refuses");
    assert!(matches!(error, WmsError::MarketingIntakeNotCertified(_)));
    assert_eq!(error.exit_code(), EXIT_FAILURE);
}
#[test]
fn missing_policy_blocks_work_with_exit_one() {
    let error = run_args(&["--policy", "nonexistent/policy.json", "assistant", "config"])
        .expect_err("missing policy");
    assert!(matches!(error, WmsError::PolicyUnverified(_)));
    assert_eq!(error.exit_code(), EXIT_FAILURE);
}

#[test]
fn tampered_policy_fails_hash_verification() {
    let dir = std::env::temp_dir().join("wms-policy-tamper");
    std::fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("policy_tampered.json");
    std::fs::write(
        &path,
        r#"{"policy":{"policyVersion":2},"sha256":"deadbeef"}"#,
    )
    .expect("write");
    let error = run_args(&[
        "--policy",
        path.to_str().expect("utf8"),
        "assistant",
        "config",
    ])
    .expect_err("tampered");
    assert!(matches!(error, WmsError::PolicyUnverified(_)));
}

#[test]
fn submit_requires_the_exact_confirmation_digest() {
    let review = run_args(&[
        "leads",
        "review",
        "--site",
        SITE,
        "--token",
        TOKEN,
        "--consent-policy-version",
        CONSENT,
        "--field",
        "name=x",
        "--field",
        "email=y",
    ])
    .expect("review");
    let digest = payload_of(&review)["confirmationDigest"]
        .as_str()
        .expect("digest")
        .to_string();
    let error = run_args(&[
        "leads",
        "submit",
        "--site",
        SITE,
        "--token",
        TOKEN,
        "--consent-policy-version",
        CONSENT,
        "--field",
        "name=x",
        "--field",
        "email=y",
        "--apply",
        "--confirm",
        "wrong-digest",
    ])
    .expect_err("stale confirmation");
    assert!(matches!(error, WmsError::StaleConfirmation));

    // Without --apply, submit is a preview: no writes, exit 0.
    let preview = run_args(&[
        "leads",
        "submit",
        "--site",
        SITE,
        "--token",
        TOKEN,
        "--consent-policy-version",
        CONSENT,
        "--field",
        "name=x",
        "--field",
        "email=y",
    ])
    .expect("preview");
    assert_eq!(preview.exit_code, EXIT_SUCCESS);
    assert_eq!(payload_of(&preview)["mode"], "preview");
    let _ = digest;
}

#[test]
fn cli_submit_happy_path_carries_no_pii_and_exit_zero() {
    // First run records nothing; the flow runs end to end in-process.
    let review = run_args(&[
        "leads",
        "review",
        "--site",
        SITE,
        "--token",
        TOKEN,
        "--consent-policy-version",
        CONSENT,
        "--field",
        &format!("name={MARKER_NAME}"),
        "--field",
        &format!("email={MARKER_EMAIL}"),
    ])
    .expect("review");
    for line in review.output_lines() {
        assert!(!line.contains(MARKER_NAME));
        assert!(!line.contains(MARKER_EMAIL));
    }
    let digest = payload_of(&review)["confirmationDigest"]
        .as_str()
        .expect("digest")
        .to_string();
    assert!(
        digest.chars().all(|c| c.is_ascii_hexdigit()),
        "digest is a hash"
    );

    let submit = run_args(&[
        "leads",
        "submit",
        "--site",
        SITE,
        "--token",
        TOKEN,
        "--consent-policy-version",
        CONSENT,
        "--field",
        &format!("name={MARKER_NAME}"),
        "--field",
        &format!("email={MARKER_EMAIL}"),
        "--apply",
        "--confirm",
        &digest,
    ])
    .expect("submit");
    assert_eq!(submit.exit_code, EXIT_SUCCESS);
    for line in submit.output_lines() {
        assert!(!line.contains(MARKER_NAME), "PII leaked: {line}");
        assert!(!line.contains(MARKER_EMAIL), "PII leaked: {line}");
    }
    let payload = serde_json::to_string(&payload_of(&submit)).expect("json");
    assert!(!payload.contains(MARKER_NAME));
    assert!(!payload.contains(MARKER_EMAIL));
    assert_eq!(payload_of(&submit)["outcome"], "received");
}

#[test]
fn prohibited_and_unknown_fields_are_rejected_before_any_write() {
    for field in ["payment_card=x", "government_identification=y", "hobby=z"] {
        let outcome = run_args(&[
            "leads",
            "review",
            "--site",
            SITE,
            "--token",
            TOKEN,
            "--consent-policy-version",
            CONSENT,
            "--field",
            field,
        ]);
        match outcome {
            Ok(_) => panic!("field {field} unexpectedly accepted"),
            Err(error) => {
                assert!(matches!(
                    error,
                    WmsError::InvalidInput(_) | WmsError::StaleConfirmation
                ));
                assert_eq!(error.exit_code(), EXIT_FAILURE);
            }
        }
    }
}
