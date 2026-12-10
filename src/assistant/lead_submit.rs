//! `lead-submit` skill: the confirmed local handoff flow.
//!
//! Order of writes (engine plan §6 sequence diagram):
//! 1. `prepareLeadHandoff` mints (or reuses) the stable submission key
//!    and binds the HMAC of the exact confirmed payload — the key is
//!    never regenerated because a response was lost;
//! 2. `recordLeadHandoffOutcome` moves the handoff to `Submitting`;
//! 3. certified local-only intake with the SAME key;
//! 4. durable receipt → `Received`; definite structured rejection →
//!    `Failed` (exit 1); lost/unknown response →
//!    `PendingReconciliation` (exit 4), and reconciliation reuses the
//!    original key.
//!
//! Contact values flow only into the typed intake arguments; nothing
//! here logs, traces, or echoes them.

use serde_json::Value;

use crate::assistant::AssistantOrchestrator;
use crate::config::content_hash;
use crate::exit_codes::WmsError;
use crate::gateway::marketing_engine::IntakeRequest;
use crate::gateway::website_engine::{
    LeadHandoff, PrepareLeadHandoffArgs, RecordLeadHandoffOutcomeArgs,
};

#[derive(Debug, Clone, PartialEq)]
pub enum FinalOutcome {
    Received { receipt_reference: Option<String> },
    PendingReconciliation,
    Failed { message: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct LeadSubmitOutcome {
    pub handoff: Option<LeadHandoff>,
    pub submission_key: String,
    pub final_outcome: FinalOutcome,
}

/// Mint the agent-side submission key (client-side so an exact retry
/// can reuse it; the engine accepts an optional key).
pub fn mint_submission_key() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

impl AssistantOrchestrator {
    pub async fn submit(
        &self,
        token: &str,
        consent_policy_version: &str,
        confirmed_payload: &Value,
        submission_key: &str,
    ) -> Result<LeadSubmitOutcome, WmsError> {
        // The hard gate first: refuse before any write when live local
        // intake is not certified (kickoff §4.3).
        self.marketing.ensure_live_intake_certified()?;

        let (handoff, _replayed) = self
            .website
            .prepare_lead_handoff(PrepareLeadHandoffArgs {
                token: token.to_string(),
                consent_policy_version: consent_policy_version.to_string(),
                confirmed_payload: confirmed_payload.clone(),
                submission_key: Some(submission_key.to_string()),
            })
            .await?;
        let handoff_uuid = handoff
            .as_ref()
            .and_then(|row| row.handoff_uuid.clone())
            .ok_or_else(|| WmsError::Transport("prepare returned no handoff row".to_string()))?;

        // Prepared → Submitting.
        let submitting = self
            .website
            .record_lead_handoff_outcome(RecordLeadHandoffOutcomeArgs {
                handoff_uuid: handoff_uuid.clone(),
                outcome: "submitting".to_string(),
                remote_receipt_reference: None,
                expected_revision: None,
            })
            .await
            .ok()
            .flatten()
            .or_else(|| handoff.clone());

        let payload_sha256 = content_hash(confirmed_payload);
        match self
            .marketing
            .intake(IntakeRequest {
                submission_key: submission_key.to_string(),
                payload_sha256,
                consent_policy_version: consent_policy_version.to_string(),
                confirmed_payload: confirmed_payload.clone(),
                source: "website_chat".to_string(),
            })
            .await
        {
            Ok((Some(receipt), _replayed)) => {
                // Durable receipt → Received: the engine requires the
                // durable remote receipt reference.
                let received = self
                    .website
                    .record_lead_handoff_outcome(RecordLeadHandoffOutcomeArgs {
                        handoff_uuid,
                        outcome: "received".to_string(),
                        remote_receipt_reference: Some(receipt.receipt_id.clone()),
                        expected_revision: None,
                    })
                    .await
                    .ok()
                    .flatten();
                Ok(LeadSubmitOutcome {
                    handoff: received.or(submitting),
                    submission_key: submission_key.to_string(),
                    final_outcome: FinalOutcome::Received {
                        receipt_reference: Some(receipt.receipt_id),
                    },
                })
            }
            Ok((None, _)) => Err(WmsError::Transport(
                "intake returned no receipt and no error payload".to_string(),
            )),
            // Definite structured rejection → Failed (exit 1).
            Err(WmsError::Contract { code, message }) => {
                let failed = self
                    .website
                    .record_lead_handoff_outcome(RecordLeadHandoffOutcomeArgs {
                        handoff_uuid,
                        outcome: "failed".to_string(),
                        remote_receipt_reference: None,
                        expected_revision: None,
                    })
                    .await
                    .ok()
                    .flatten();
                Ok(LeadSubmitOutcome {
                    handoff: failed.or(submitting),
                    submission_key: submission_key.to_string(),
                    final_outcome: FinalOutcome::Failed {
                        message: format!("{code}: {message}"),
                    },
                })
            }
            // Response lost or unusable → the write's outcome is
            // unknown: PendingReconciliation (exit 4), never success,
            // and the SAME key stays for reconciliation.
            Err(_error) => {
                let parked = self
                    .website
                    .record_lead_handoff_outcome(RecordLeadHandoffOutcomeArgs {
                        handoff_uuid,
                        outcome: "pending_reconciliation".to_string(),
                        remote_receipt_reference: None,
                        expected_revision: None,
                    })
                    .await
                    .ok()
                    .flatten();
                tracing::debug!(
                    target: "wms::lead",
                    "intake outcome unknown; handoff parked for reconciliation (sanitized)"
                );
                Ok(LeadSubmitOutcome {
                    handoff: parked.or(submitting),
                    submission_key: submission_key.to_string(),
                    final_outcome: FinalOutcome::PendingReconciliation,
                })
            }
        }
    }
}
