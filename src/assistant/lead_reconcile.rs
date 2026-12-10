//! `lead-reconcile` skill: reconciliation against the SAME submission
//! key (plan §4.3). A lost response never mints a new key; the
//! lookup's outcome is one of found / explicit absence / unknown.
//! Unknown rounds park the write pending (CLI exit 4); an explicit
//! absence resolves to `Failed` (exit 1) because the confirmed
//! transient fields are gone and no remote commit exists.
//! Reconstructing PII from logs is never attempted.

use crate::assistant::AssistantOrchestrator;
use crate::exit_codes::WmsError;
use crate::gateway::marketing_engine::{ReceiptLookupRequest, ReconciliationLookup};
use crate::gateway::website_engine::{LeadHandoff, LeadHandoffQueryArgs, ReconcileLeadHandoffArgs};

#[derive(Debug, Clone, PartialEq)]
pub enum ReconciledState {
    Received { receipt_reference: Option<String> },
    StillPending,
    Failed { reason: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct LeadReconcileOutcome {
    pub handoff: Option<LeadHandoff>,
    pub resolved: ReconciledState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconcileMode {
    /// Let the lookup decide.
    Auto,
    /// Force a found round (reference supplied or resolvable).
    Found,
    /// Force an explicit-absence round.
    Absent,
    /// Inconclusive round: the write stays pending.
    Unknown,
}

impl ReconcileMode {
    pub fn parse(raw: &str) -> Result<Self, WmsError> {
        match raw {
            "auto" => Ok(Self::Auto),
            "found" => Ok(Self::Found),
            "absent" => Ok(Self::Absent),
            "unknown" => Ok(Self::Unknown),
            other => Err(WmsError::InvalidInput(format!(
                "unknown reconcile mode {other:?}; expected auto|found|absent|unknown"
            ))),
        }
    }
}

impl AssistantOrchestrator {
    pub async fn reconcile(
        &self,
        handoff_uuid: &str,
        mode: ReconcileMode,
        override_reference: Option<String>,
    ) -> Result<LeadReconcileOutcome, WmsError> {
        // The engine owns the record; fetch the stable key from the
        // non-PII handoff row (recovery uses non-PII metadata only).
        let handoff = self
            .website
            .lead_handoff(LeadHandoffQueryArgs {
                handoff_uuid: handoff_uuid.to_string(),
            })
            .await?;
        let submission_key = handoff
            .as_ref()
            .and_then(|row| row.submission_key.clone())
            .ok_or_else(|| {
                WmsError::InvalidInput(format!("handoff {handoff_uuid:?} does not exist"))
            })?;

        let (receipt_found, receipt_reference) = match mode {
            ReconcileMode::Unknown => (None, None),
            ReconcileMode::Found => {
                let reference = match override_reference.clone() {
                    Some(value) => Some(value),
                    None => match self
                        .marketing
                        .lookup_receipt(ReceiptLookupRequest {
                            submission_key: submission_key.clone(),
                        })
                        .await
                        .map_err(|error| WmsError::Transport(error.to_string()))?
                    {
                        ReconciliationLookup::Found(receipt) => Some(receipt.receipt_id),
                        _ => {
                            return Err(WmsError::InvalidInput(
                                "mode=found but no committed receipt exists for the original key"
                                    .to_string(),
                            ));
                        }
                    },
                };
                (Some(true), reference)
            }
            ReconcileMode::Absent => (Some(false), None),
            ReconcileMode::Auto => match self
                .marketing
                .lookup_receipt(ReceiptLookupRequest {
                    submission_key: submission_key.clone(),
                })
                .await
            {
                Ok(ReconciliationLookup::Found(receipt)) => (Some(true), Some(receipt.receipt_id)),
                Ok(ReconciliationLookup::Absent(reason)) => (Some(false), Some(reason)),
                // Lookup failure or an unknown outcome: the agent
                // cannot establish an outcome, so it forwards the
                // inconclusive round (engine parks it, exit 4).
                Ok(ReconciliationLookup::Unknown) => (None, None),
                Err(_) => (None, None),
            },
        };

        // The engine keeps the write pending with the structured
        // PENDING_RECONCILIATION payload for an inconclusive round;
        // every other structured error is surfaced as a failure.
        let reconciled = match self
            .website
            .reconcile_lead_handoff(ReconcileLeadHandoffArgs {
                handoff_uuid: handoff_uuid.to_string(),
                receipt_found,
                remote_receipt_reference: receipt_reference.clone(),
                expected_revision: None,
            })
            .await
        {
            Ok(row) => row,
            Err(error) if error.is_pending_reconciliation() => None,
            Err(error) => return Err(error),
        };

        let resolved = match reconciled
            .as_ref()
            .and_then(|row| row.recovery_state.as_deref())
        {
            Some("Received") => ReconciledState::Received { receipt_reference },
            Some("Failed") => ReconciledState::Failed {
                reason:
                    "explicit absence established; no remote commit exists for the original key"
                        .to_string(),
            },
            _ => ReconciledState::StillPending,
        };
        Ok(LeadReconcileOutcome {
            handoff: reconciled.or(handoff),
            resolved,
        })
    }
}
