//! Typed Marketing Engine client (plan §5).
//!
//! Restricted to local lead intake and receipt lookup, and only
//! against an operation name that comes from an accepted contract —
//! never a fabricated endpoint. Live Marketing intake stays hard-gated
//! behind the owner-supplied certification evidence (kickoff §4.3):
//! the shipped policy records `certificationStatus: "uncertified"` and
//! calls refuse honestly rather than touching the legacy
//! `ingestLead`/`receive_lead` path.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

use super::Transport;
use crate::exit_codes::{EngineErrorPayload, WmsError};

/// Contract-driven operation names for the Marketing client. Operation
/// names always come from an accepted contract (policy fixture or the
/// offline fixture contract); they are never constructed here.
#[derive(Debug, Clone)]
pub struct MarketingIntakeContract {
    pub intake_operation: Option<String>,
    pub receipt_lookup_operation: Option<String>,
    /// `uncertified`: live use refuses at the gate.
    pub certification_status: String,
}

impl From<crate::config::MarketingIntakePolicy> for MarketingIntakeContract {
    fn from(policy: crate::config::MarketingIntakePolicy) -> Self {
        Self {
            intake_operation: policy.intake_operation,
            receipt_lookup_operation: policy.receipt_lookup_operation,
            certification_status: policy.certification_status,
        }
    }
}

/// Offline-fixture contract metadata: names are valid for the offline
/// harness only and come from `marketing::OFFLINE_FIXTURE_*`; live
/// intake refuses at the gate until the owner certifies.
pub fn offline_fixture_contract() -> MarketingIntakeContract {
    MarketingIntakeContract {
        intake_operation: Some(crate::marketing::OFFLINE_FIXTURE_INTAKE_OPERATION.to_string()),
        receipt_lookup_operation: Some(
            crate::marketing::OFFLINE_FIXTURE_LOOKUP_OPERATION.to_string(),
        ),
        certification_status: crate::marketing::OFFLINE_FIXTURE_INTAKE_CONTRACT
            .certification_status
            .to_string(),
    }
}

/// Receipt retention markers recorded with every intake receipt; the
/// certification evidence requires replay exclusion and blocked CRM
/// forwarding to be explicit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReceiptRetention {
    pub replay_excluded: bool,
    pub crm_forwarding: String,
}

/// Local-only intake receipt (candidate contract fixture shape).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IntakeReceipt {
    pub receipt_id: String,
    pub submission_key: String,
    pub payload_sha256: String,
    pub source: String,
    pub retention: ReceiptRetention,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalLeadIntakePayload {
    pub receipt: Option<IntakeReceipt>,
    pub replayed: Option<bool>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReceiptLookupPayload {
    /// `None`: the lookup could not establish an outcome; the caller
    /// records pending reconciliation rather than an absence.
    pub receipt_found: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt: Option<IntakeReceipt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Typed intake request.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IntakeRequest {
    pub submission_key: String,
    /// Content hash of the canonical confirmed payload; the dedupe
    /// identity for changed-payload conflicts.
    pub payload_sha256: String,
    pub consent_policy_version: String,
    /// The confirmed payload itself; transported to Marketing only
    /// (the intake stores contact PII there by contract), never
    /// logged, echoed, or fingerprinted here.
    pub confirmed_payload: Value,
    pub source: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceiptLookupRequest {
    pub submission_key: String,
}

/// Receipt-lookup outcome against the stable key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReconciliationLookup {
    Found(IntakeReceipt),
    /// Explicit absence: no remote commit exists for the key.
    Absent(String),
    /// The lookup could not establish an outcome.
    Unknown,
}

/// Typed Marketing Engine client over the shared transport seam.
pub struct MarketingEngineClient {
    transport: Arc<dyn Transport>,
    contract: MarketingIntakeContract,
}

impl MarketingEngineClient {
    pub fn new(transport: Arc<dyn Transport>, contract: MarketingIntakeContract) -> Self {
        Self {
            transport,
            contract,
        }
    }

    pub fn contract(&self) -> &MarketingIntakeContract {
        &self.contract
    }

    /// The hard gate: refuse live local intake without owner-supplied
    /// certification evidence (kickoff §4.3). Offline-fixture
    /// transports present an explicit `offline-fixture` contract and
    /// are unaffected.
    pub fn ensure_live_intake_certified(&self) -> Result<(), WmsError> {
        if self.contract.certification_status == "uncertified" {
            return Err(WmsError::MarketingIntakeNotCertified(
                "policy records certificationStatus=uncertified; live intake waits for the \
                 Marketing Engine owner's local-only certification evidence (kickoff §4.3)"
                    .to_string(),
            ));
        }
        if self.contract.intake_operation.is_none() {
            return Err(WmsError::MarketingIntakeNotCertified(
                "no accepted local-only intake operation name exists in the contract".to_string(),
            ));
        }
        Ok(())
    }

    async fn execute<P: DeserializeOwned>(
        &self,
        operation: &str,
        field: String,
        variables: Value,
    ) -> Result<P, WmsError> {
        let data = self
            .transport
            .call(super::GatewayCall {
                operation: operation.to_string(),
                field,
                variables,
            })
            .await
            .map_err(|failure| WmsError::Transport(failure.to_string()))?;
        // The real graphene engines key the wire envelope by the
        // GraphQL field name (the camelCase operation), never by the
        // PascalCase payload class.
        let payload = data.get(operation).ok_or_else(|| {
            WmsError::Transport(format!(
                "gateway envelope is missing the payload for {operation}"
            ))
        })?;
        serde_json::from_value(payload.clone()).map_err(|error| {
            WmsError::Transport(format!(
                "marketing response for {operation} does not match the frozen contract shape: {error}"
            ))
        })
    }

    /// Local-only lead intake with the stable submission key.
    /// `Ok((receipt, replayed))` or a structured contract error.
    pub async fn intake(
        &self,
        request: IntakeRequest,
    ) -> Result<(Option<IntakeReceipt>, bool), WmsError> {
        self.ensure_live_intake_certified()?;
        let operation = self.contract.intake_operation.clone().ok_or_else(|| {
            WmsError::MarketingIntakeNotCertified("no accepted intake operation".to_string())
        })?;
        let payload = self
            .execute::<LocalLeadIntakePayload>(
                &operation,
                field_name_of(&operation),
                serde_json::to_value(request).expect("serialize intake"),
            )
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok((payload.receipt, payload.replayed.unwrap_or(false))),
        }
    }

    /// Authorized receipt lookup by the same key; never a new key.
    /// An unknown outcome is returned as `Unknown` so the caller
    /// records pending reconciliation instead of a false absence.
    pub async fn lookup_receipt(
        &self,
        request: ReceiptLookupRequest,
    ) -> Result<ReconciliationLookup, WmsError> {
        if self.contract.certification_status == "uncertified" {
            return Err(WmsError::MarketingIntakeNotCertified(
                "policy records certificationStatus=uncertified; receipt lookup waits for the \
                 Marketing Engine owner's certification evidence"
                    .to_string(),
            ));
        }
        let operation = self
            .contract
            .receipt_lookup_operation
            .clone()
            .ok_or_else(|| {
                WmsError::MarketingIntakeNotCertified(
                    "no accepted receipt lookup operation".to_string(),
                )
            })?;
        let payload = self
            .execute::<ReceiptLookupPayload>(
                &operation,
                field_name_of(&operation),
                serde_json::to_value(request).expect("serialize lookup"),
            )
            .await?;
        match payload.receipt_found {
            Some(true) => payload
                .receipt
                .map(ReconciliationLookup::Found)
                .ok_or_else(|| {
                    WmsError::Transport(
                        "receipt lookup reported found but carried no receipt".to_string(),
                    )
                }),
            Some(false) => Ok(ReconciliationLookup::Absent(
                payload.reason.unwrap_or_else(|| "no_commit".to_string()),
            )),
            None => Ok(ReconciliationLookup::Unknown),
        }
    }
}

/// The PascalCase payload-class spelling a `GatewayCall` carries; the
/// wire envelope itself is keyed by the camelCase operation name.
fn field_name_of(operation: &str) -> String {
    let mut chars = operation.chars();
    if let Some(first) = chars.next() {
        format!("{}{}", first.to_ascii_uppercase(), chars.as_str())
    } else {
        operation.to_string()
    }
}
