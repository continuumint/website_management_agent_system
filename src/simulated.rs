//! Offline in-process twin of the Website Engine and the Marketing
//! Engine's local-only intake. Implements `Transport`, so the CLI demo
//! and the integration suite run the real typed clients end to end
//! with no network.
//!
//! The website half mirrors the frozen contract semantics exactly
//! (kickoff §4.1): idempotent same-key prepare with the tenant-secret
//! HMAC over the canonical confirmed payload, `CONFLICT` on a changed
//! payload under a reused key, guarded outcome transitions on the
//! engine's plan §7 table (`HANDOFF_ALLOWED`), `PENDING_RECONCILIATION`
//! for an inconclusive reconcile round, and `Received` requiring a
//! durable receipt reference.
//!
//! Deterministic by construction: timestamps are ordinals over a fixed
//! base, receipts are sequential, and there is no wall clock, so runs
//! and fixtures are reproducible.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::Sha256;

use crate::config::{canonical_json, content_hash};
use crate::gateway::website_engine::HandoffOutcome;
use crate::gateway::{GatewayCall, GatewayFailure, Transport, TransportFuture};
use crate::marketing::handoff::{HandoffState, assert_transition};
use crate::marketing::intake::{IntakeError, IntakeStore};

/// Simulated clock base (2026-12-10T00:00:00Z) in unix seconds.
const SIM_TIME_BASE_SECONDS: u64 = 1796841600;

/// HMAC token-secret for the offline tenant.
const SIM_TENANT_SECRET: &[u8] = b"wms-offline-fixture-tenant-secret";

/// The HMAC mirror of the engine's `prepareLeadHandoff` payload
/// binding: `{consent_policy_version, confirmed_fields,
/// config_version_uuid}` over canonical JSON (engine `crypto.py`).
pub fn lead_handoff_hmac(
    secret: &[u8],
    config_version_uuid: &str,
    consent: &str,
    confirmed: &Value,
) -> String {
    let message = canonical_json(&serde_json::json!({
        "config_version_uuid": config_version_uuid,
        "confirmed_fields": confirmed,
        "consent_policy_version": consent,
    }));
    let mut mac =
        <Hmac<Sha256> as Mac>::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(message.as_bytes());
    let bytes = mac.finalize().into_bytes();
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Convert unix seconds to a UTC civil tuple (y, m, d, H, M, S).
fn civil_from_unix(total: i64) -> (i64, i64, i64, i64, i64, i64) {
    let days = total.div_euclid(86_400);
    let secs_of_day = total.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = year + i64::from(month <= 2);
    (
        year,
        month,
        day,
        secs_of_day / 3600,
        (secs_of_day % 3600) / 60,
        secs_of_day % 60,
    )
}

fn iso_from_ordinal(ordinal: u64) -> String {
    let seconds = (SIM_TIME_BASE_SECONDS + ordinal * 10) as i64;
    let (y, mo, d, h, mi, s) = civil_from_unix(seconds);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
struct SimConfigVersion {
    config_version_uuid: String,
    site_uuid: String,
    consent_policy_version: String,
}

#[derive(Debug, Clone)]
struct SimSession {
    session_uuid: String,
    site_uuid: String,
    config_version_uuid: String,
    token_hash: String,
    owner_principal: String,
    status: String,
    expires_at: String,
    expired_at: Option<String>,
    revision: i64,
}

#[derive(Debug, Clone)]
struct SimHandoff {
    handoff_uuid: String,
    session_uuid: String,
    site_uuid: String,
    marketing_connection_uuid: String,
    submission_key: String,
    confirmed_payload_hmac: String,
    consent_policy_version: String,
    remote_receipt_reference: Option<String>,
    recovery_state: HandoffState,
    revision: i64,
    ordinal: u64,
}

#[derive(Debug, Clone)]
struct SimCollection {
    collection_uuid: String,
}

#[derive(Debug, Clone)]
struct SimContentDocument {
    document_uuid: String,
    site_uuid: String,
    collection_uuid: String,
    slug: String,
    title: String,
    document_type: String,
    source: String,
    revision: i64,
    ordinal: u64,
}

#[derive(Debug, Clone)]
struct SimLocaleContent {
    locale_content_uuid: String,
    site_uuid: String,
    document_uuid: String,
    locale: String,
    content: Value,
    revision: i64,
    ordinal: u64,
}

#[derive(Debug, Clone)]
struct SimContentVersion {
    version_uuid: String,
    site_uuid: String,
    document_uuid: String,
    locale_content_uuid: String,
    locale: String,
    version_no: i64,
    content_hash: String,
    content: Value,
    source_type: String,
    source_ref: Option<String>,
    source_hash: Option<String>,
    revision: i64,
    ordinal: u64,
}

#[derive(Debug, Clone)]
struct SimImportBatch {
    batch_uuid: String,
    site_uuid: String,
    source_type: String,
    source_ref: Option<String>,
    pinned_commit: String,
    source_hash: String,
    document_count: i64,
    dedupe_key: String,
    revision: i64,
    ordinal: u64,
}

#[derive(Debug, Clone)]
struct SimDecisionRequest {
    request_uuid: String,
    site_uuid: String,
    subject_type: String,
    subject_uuid: String,
    subject_hash: String,
    request_type: String,
    requested_by: String,
    status: String,
    resolved_decision_uuid: Option<String>,
    revision: i64,
    ordinal: u64,
}

/// Content/decision state behind one lock: each op mutates it as the
/// engine's single transaction does.
#[derive(Debug, Default)]
struct SimContentStore {
    collections: BTreeMap<String, SimCollection>,
    documents: BTreeMap<String, SimContentDocument>,
    document_by_collection_slug: BTreeMap<String, String>,
    locale_contents: BTreeMap<String, SimLocaleContent>,
    versions: BTreeMap<String, SimContentVersion>,
    version_by_content: BTreeMap<String, String>,
    batches: BTreeMap<String, SimImportBatch>,
    batch_by_dedupe: BTreeMap<String, String>,
    requests: BTreeMap<String, SimDecisionRequest>,
    pending_request_by_subject: BTreeMap<String, String>,
}

/// Scriptable fault switches for the reconciliation scenarios.
#[derive(Debug, Clone, Default)]
pub struct SimFaults {
    /// The intake commit happens but the response is lost (`leads
    /// submit` turns outcome-unknown, exit 4 until reconciled).
    pub drop_intake_response: bool,
    /// The receipt lookup cannot establish an outcome.
    pub drop_receipt_lookup: bool,
    /// Every intake is rejected with a definite failure.
    pub reject_intake: bool,
    /// The bound session counts as expired (FORBIDDEN path).
    pub expire_sessions: bool,
}

/// Simulated engines.
pub struct SimulatedEngines {
    config: SimConfigVersion,
    sessions: Mutex<BTreeMap<String, SimSession>>,
    session_by_token_hash: Mutex<BTreeMap<String, String>>,
    handoffs: Mutex<BTreeMap<String, SimHandoff>>,
    handoff_by_key: Mutex<BTreeMap<String, String>>,
    marketing: IntakeStore,
    faults: Mutex<SimFaults>,
    clock: AtomicU64,
    content: Mutex<SimContentStore>,
    /// `recordContentDecision` acts as the gateway person principal
    /// while this is set. Offline the twin serves the agent runtime,
    /// so the default is the engine's agent rejection.
    decision_as_person: Mutex<bool>,
}

enum OutcomeWriteError {
    NotFound,
    Transition(String),
    Revision(i64, i64),
}

impl SimulatedEngines {
    pub fn new(config_version_uuid: &str, consent_policy_version: &str) -> Self {
        Self {
            config: SimConfigVersion {
                config_version_uuid: config_version_uuid.to_string(),
                site_uuid: "site-offline-0001".to_string(),
                consent_policy_version: consent_policy_version.to_string(),
            },
            sessions: Mutex::new(BTreeMap::new()),
            session_by_token_hash: Mutex::new(BTreeMap::new()),
            handoffs: Mutex::new(BTreeMap::new()),
            handoff_by_key: Mutex::new(BTreeMap::new()),
            marketing: IntakeStore::new(),
            faults: Mutex::new(SimFaults::default()),
            clock: AtomicU64::new(1),
            content: Mutex::new(SimContentStore::default()),
            decision_as_person: Mutex::new(false),
        }
    }

    /// Flip `recordContentDecision` to act as a human-in-the-workbench
    /// principal (offline scenario control; production transports
    /// derive the principal gateway-side).
    pub fn record_decisions_personally(&self, on: bool) {
        *self.decision_as_person.lock().expect("decision persona") = on;
    }

    /// The submission key currently mapped to the durable receipt, if
    /// one exists (test/demo inspection only).
    pub fn receipt_for_key(&self, submission_key: &str) -> Option<String> {
        self.marketing
            .lookup(submission_key)
            .map(|receipt| receipt.receipt_id)
    }

    pub fn marketing_store(&self) -> &IntakeStore {
        &self.marketing
    }

    pub fn set_faults(&self, faults: SimFaults) {
        *self.faults.lock().expect("faults lock") = faults;
    }

    fn tick(&self) -> u64 {
        self.clock.fetch_add(1, Ordering::SeqCst)
    }

    fn now_iso(&self) -> String {
        iso_from_ordinal(self.tick())
    }

    fn structured_error(code: &str, message: impl Into<String>) -> Value {
        let message = message.into();
        serde_json::json!({ "error": { "code": code, "message": &message } })
    }

    fn handoff_value(handoff: &SimHandoff) -> Value {
        serde_json::json!({
            "partitionKey": "part-offline-1",
            "handoffUuid": handoff.handoff_uuid,
            "sessionUuid": handoff.session_uuid,
            "siteUuid": handoff.site_uuid,
            "marketingConnectionUuid": handoff.marketing_connection_uuid,
            "submissionKey": handoff.submission_key,
            "confirmedPayloadHmac": handoff.confirmed_payload_hmac,
            "consentPolicyVersion": handoff.consent_policy_version,
            "remoteReceiptReference": handoff.remote_receipt_reference,
            "recoveryState": handoff.recovery_state.as_str(),
            "revision": handoff.revision,
            "createdBy": "sim-actor",
            "createdAt": iso_from_ordinal(handoff.ordinal),
            "updatedBy": "sim-actor",
            "updatedAt": iso_from_ordinal(handoff.ordinal),
        })
    }

    fn session_value(session: &SimSession) -> Value {
        serde_json::json!({
            "partitionKey": "part-offline-1",
            "sessionUuid": session.session_uuid,
            "siteUuid": session.site_uuid,
            "configVersionUuid": session.config_version_uuid,
            "tokenHash": session.token_hash,
            "ownerPrincipal": session.owner_principal,
            "status": session.status,
            "expiresAt": session.expires_at,
            "expiredAt": session.expired_at,
            "boundedTaskRefs": [],
            "revision": session.revision,
            "createdBy": "sim-actor",
            "createdAt": session.expires_at,
            "updatedBy": "sim-actor",
            "updatedAt": session.expires_at,
        })
    }

    fn receipt_value(receipt: &crate::marketing::intake::IntakeReceipt) -> Value {
        serde_json::json!({
            "receiptId": receipt.receipt_id,
            "submissionKey": receipt.submission_key,
            "payloadSha256": receipt.payload_sha256,
            "source": receipt.source,
            "retention": { "replayExcluded": true, "crmForwarding": "blocked" },
        })
    }

    fn envelope_handoff(operation: &str, handoff: &SimHandoff, replayed: bool) -> Value {
        serde_json::json!({
            operation: {
                "leadHandoff": Self::handoff_value(handoff),
                "replayed": replayed,
            }
        })
    }

    fn error_envelope(operation: &str, error: Value) -> Value {
        serde_json::json!({ operation: error })
    }

    fn session_for_token(&self, token: &str) -> Result<SimSession, Value> {
        let hash = content_hash(&Value::String(token.to_string()));
        let uuid = self
            .session_by_token_hash
            .lock()
            .expect("session index")
            .get(&hash)
            .cloned();
        let Some(uuid) = uuid else {
            return Err(Self::structured_error(
                "FORBIDDEN",
                "no live bound session for this gateway principal",
            ));
        };
        let session = self
            .sessions
            .lock()
            .expect("sessions")
            .get(&uuid)
            .cloned()
            .expect("indexed session exists");
        if self.faults.lock().expect("faults").expire_sessions {
            return Err(Self::structured_error(
                "FORBIDDEN",
                "the bound session is expired; require a new session",
            ));
        }
        if session.status != "active" {
            return Err(Self::structured_error(
                "FORBIDDEN",
                "the bound session is expired; require a new session",
            ));
        }
        Ok(session)
    }

    // -- website engine operations ----------------------------------------

    /// Session creation is idempotent on the token hash, mirroring the
    /// engine's repo semantics (same token replays the same session).
    fn op_create_assistant_session(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let site_uuid = string_arg(variables, "siteUuid");
        if site_uuid != self.config.site_uuid {
            return Ok(Self::error_envelope(
                "createAssistantSession",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    "site does not belong to this tenant partition",
                ),
            ));
        }
        let token = string_arg(variables, "token");
        let token_hash = content_hash(&Value::String(token.clone()));
        if let Some(existing_uuid) = self
            .session_by_token_hash
            .lock()
            .expect("session index")
            .get(&token_hash)
            .cloned()
        {
            let session = self
                .sessions
                .lock()
                .expect("sessions")
                .get(&existing_uuid)
                .cloned()
                .expect("indexed session exists");
            return Ok(serde_json::json!({
                "createAssistantSession": {
                    "assistantSession": Self::session_value(&session),
                    "replayed": true,
                }
            }));
        }
        let session = SimSession {
            session_uuid: format!("sess-{:016x}", self.tick()),
            site_uuid,
            config_version_uuid: self.config.config_version_uuid.clone(),
            token_hash: token_hash.clone(),
            owner_principal: "sim-visitor".to_string(),
            status: "active".to_string(),
            expires_at: iso_from_ordinal(SIM_TIME_BASE_SECONDS / 10 + 360),
            expired_at: None,
            revision: 1,
        };
        self.session_by_token_hash
            .lock()
            .expect("session index")
            .insert(token_hash, session.session_uuid.clone());
        self.sessions
            .lock()
            .expect("sessions")
            .insert(session.session_uuid.clone(), session.clone());
        Ok(serde_json::json!({
            "createAssistantSession": {
                "assistantSession": Self::session_value(&session),
                "replayed": false,
            }
        }))
    }

    fn op_expire_assistant_session(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let session_uuid = string_arg(variables, "sessionUuid");
        let changed = {
            let mut sessions = self.sessions.lock().expect("sessions");
            match sessions.get_mut(&session_uuid) {
                Some(session) if session.status != "expired" => {
                    session.status = "expired".to_string();
                    session.expired_at = Some(self.now_iso());
                    session.revision += 1;
                    true
                }
                _ => false,
            }
        };
        Ok(serde_json::json!({
            "expireAssistantSession": { "replayed": !changed }
        }))
    }

    /// `prepareLeadHandoff`: mint-or-reuse the submission key, HMAC the
    /// payload, CONFLICT on a changed payload under a reused key.
    fn op_prepare_lead_handoff(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let token = string_arg(variables, "token");
        let consent = string_arg(variables, "consentPolicyVersion");
        let confirmed = variables
            .get("confirmedPayload")
            .cloned()
            .unwrap_or(Value::Null);
        let provided_key = variables
            .get("submissionKey")
            .and_then(Value::as_str)
            .map(str::to_string);

        let session = match self.session_for_token(&token) {
            Ok(session) => session,
            Err(error) => return Ok(Self::error_envelope("prepareLeadHandoff", error)),
        };

        let hmac = lead_handoff_hmac(
            SIM_TENANT_SECRET,
            &session.config_version_uuid,
            &consent,
            &confirmed,
        );

        let reused = provided_key.as_ref().and_then(|key| {
            self.handoff_by_key
                .lock()
                .expect("key index")
                .get(key)
                .cloned()
        });
        if let Some(existing_uuid) = reused {
            let handoffs = self.handoffs.lock().expect("handoffs");
            let existing = handoffs
                .get(&existing_uuid)
                .cloned()
                .expect("indexed handoff exists");
            if existing.confirmed_payload_hmac != hmac {
                return Ok(Self::error_envelope(
                    "prepareLeadHandoff",
                    Self::structured_error(
                        "CONFLICT",
                        "submission_key reuse with a different confirmed payload conflicts (E-LEAD-01)",
                    ),
                ));
            }
            return Ok(Self::envelope_handoff(
                "prepareLeadHandoff",
                &existing,
                true,
            ));
        }

        let submission_key = provided_key.unwrap_or_else(|| format!("sub-{:016x}", self.tick()));
        let handoff = SimHandoff {
            handoff_uuid: format!("hand-{:016x}", self.tick()),
            session_uuid: session.session_uuid.clone(),
            site_uuid: session.site_uuid.clone(),
            marketing_connection_uuid: "mconn-offline-1".to_string(),
            submission_key: submission_key.clone(),
            confirmed_payload_hmac: hmac,
            consent_policy_version: consent,
            remote_receipt_reference: None,
            recovery_state: HandoffState::Prepared,
            revision: 1,
            ordinal: self.tick(),
        };
        self.handoffs
            .lock()
            .expect("handoffs")
            .insert(handoff.handoff_uuid.clone(), handoff.clone());
        self.handoff_by_key
            .lock()
            .expect("key index")
            .insert(submission_key, handoff.handoff_uuid.clone());
        Ok(Self::envelope_handoff(
            "prepareLeadHandoff",
            &handoff,
            false,
        ))
    }

    /// Map the lowercase outcome spelling to the plan §7 target state
    /// (engine `OUTCOME_STATES`).
    fn target_state_for(outcome: HandoffOutcome) -> HandoffState {
        match outcome {
            HandoffOutcome::Prepared => HandoffState::Prepared,
            HandoffOutcome::Submitting => HandoffState::Submitting,
            HandoffOutcome::Received => HandoffState::Received,
            HandoffOutcome::PendingReconciliation => HandoffState::PendingReconciliation,
            HandoffOutcome::Failed => HandoffState::Failed,
        }
    }

    fn op_record_outcome(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let handoff_uuid = string_arg(variables, "handoffUuid");
        let outcome_raw = string_arg(variables, "outcome");
        let receipt_reference = variables
            .get("remoteReceiptReference")
            .and_then(Value::as_str)
            .map(str::to_string);
        let expected_revision = variables.get("expectedRevision").and_then(Value::as_i64);

        let outcome = match outcome_raw.as_str() {
            "submitting" => HandoffOutcome::Submitting,
            "received" => HandoffOutcome::Received,
            "pending_reconciliation" => HandoffOutcome::PendingReconciliation,
            "failed" => HandoffOutcome::Failed,
            "prepared" => HandoffOutcome::Prepared,
            other => {
                return Ok(Self::error_envelope(
                    "recordLeadHandoffOutcome",
                    Self::structured_error("CONFLICT", format!("unknown outcome {other:?}")),
                ));
            }
        };
        let target = Self::target_state_for(outcome);
        if target == HandoffState::Received && receipt_reference.is_none() {
            return Ok(Self::error_envelope(
                "recordLeadHandoffOutcome",
                Self::structured_error(
                    "CONFLICT",
                    "a durable remote receipt reference is required to mark a handoff Received",
                ),
            ));
        }
        let write =
            self.apply_guarded_outcome(&handoff_uuid, target, receipt_reference, expected_revision);
        match write {
            Err(OutcomeWriteError::NotFound) => Ok(Self::error_envelope(
                "recordLeadHandoffOutcome",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    "lead handoff does not exist in this tenant partition",
                ),
            )),
            Err(OutcomeWriteError::Transition(message)) => Ok(Self::error_envelope(
                "recordLeadHandoffOutcome",
                Self::structured_error("INVALID_TRANSITION", message),
            )),
            Err(OutcomeWriteError::Revision(expected, found)) => Ok(Self::error_envelope(
                "recordLeadHandoffOutcome",
                Self::structured_error(
                    "REVISION_CONFLICT",
                    format!("expected revision {expected} but the handoff is at revision {found}"),
                ),
            )),
            Ok(()) => {
                let handoffs = self.handoffs.lock().expect("handoffs");
                let handoff = handoffs.get(&handoff_uuid).cloned().expect("still present");
                Ok(Self::envelope_handoff(
                    "recordLeadHandoffOutcome",
                    &handoff,
                    false,
                ))
            }
        }
    }

    fn apply_guarded_outcome(
        &self,
        handoff_uuid: &str,
        target: HandoffState,
        receipt_reference: Option<String>,
        expected_revision: Option<i64>,
    ) -> Result<(), OutcomeWriteError> {
        let mut handoffs = self.handoffs.lock().expect("handoffs");
        let Some(handoff) = handoffs.get_mut(handoff_uuid) else {
            return Err(OutcomeWriteError::NotFound);
        };
        if let Some(expected) = expected_revision {
            if handoff.revision != expected {
                return Err(OutcomeWriteError::Revision(expected, handoff.revision));
            }
        }
        if handoff.recovery_state != target {
            if let Err(transition) = assert_transition(handoff.recovery_state, target) {
                return Err(OutcomeWriteError::Transition(transition.to_string()));
            }
            handoff.recovery_state = target;
            handoff.revision += 1;
        }
        if receipt_reference.is_some() {
            handoff.remote_receipt_reference = receipt_reference;
        }
        Ok(())
    }

    /// `reconcileLeadHandoff`: only from PendingReconciliation; an
    /// omitted `receiptFound` keeps the write pending with the
    /// structured PENDING_RECONCILIATION payload.
    fn op_reconcile(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let handoff_uuid = string_arg(variables, "handoffUuid");
        let receipt_found = variables.get("receiptFound").and_then(Value::as_bool);
        let receipt_reference = variables
            .get("remoteReceiptReference")
            .and_then(Value::as_str)
            .map(str::to_string);
        let expected_revision = variables.get("expectedRevision").and_then(Value::as_i64);

        let current = {
            let handoffs = self.handoffs.lock().expect("handoffs");
            handoffs
                .get(&handoff_uuid)
                .map(|handoff| (handoff.recovery_state, handoff.revision))
        };
        let Some((state, _)) = current else {
            return Ok(Self::error_envelope(
                "reconcileLeadHandoff",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    "lead handoff does not exist in this tenant partition",
                ),
            ));
        };
        if state != HandoffState::PendingReconciliation {
            return Ok(Self::error_envelope(
                "reconcileLeadHandoff",
                Self::structured_error(
                    "CONFLICT",
                    "reconciliation applies only to handoffs in PendingReconciliation",
                ),
            ));
        }
        let Some(receipt_found) = receipt_found else {
            return Ok(Self::error_envelope(
                "reconcileLeadHandoff",
                Self::structured_error(
                    "PENDING_RECONCILIATION",
                    "reconciliation round established neither a committed receipt nor an explicit \
                     absence; the outcome-unknown write stays pending",
                ),
            ));
        };
        if receipt_found && receipt_reference.is_none() {
            return Ok(Self::error_envelope(
                "reconcileLeadHandoff",
                Self::structured_error("CONFLICT", "a found receipt requires its remote reference"),
            ));
        }
        let target = if receipt_found {
            HandoffState::Received
        } else {
            HandoffState::Failed
        };
        let write =
            self.apply_guarded_outcome(&handoff_uuid, target, receipt_reference, expected_revision);
        match write {
            Err(OutcomeWriteError::NotFound) => Ok(Self::error_envelope(
                "reconcileLeadHandoff",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    "lead handoff does not exist in this tenant partition",
                ),
            )),
            Err(OutcomeWriteError::Revision(expected, found)) => Ok(Self::error_envelope(
                "reconcileLeadHandoff",
                Self::structured_error(
                    "REVISION_CONFLICT",
                    format!("expected revision {expected} but the handoff is at revision {found}"),
                ),
            )),
            Err(OutcomeWriteError::Transition(message)) => Ok(Self::error_envelope(
                "reconcileLeadHandoff",
                Self::structured_error("INVALID_TRANSITION", message),
            )),
            Ok(()) => {
                let handoffs = self.handoffs.lock().expect("handoffs");
                let handoff = handoffs.get(&handoff_uuid).cloned().expect("still present");
                Ok(Self::envelope_handoff(
                    "reconcileLeadHandoff",
                    &handoff,
                    false,
                ))
            }
        }
    }

    fn op_query_lead_handoff(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let handoff_uuid = string_arg(variables, "handoffUuid");
        let handoffs = self.handoffs.lock().expect("handoffs");
        match handoffs.get(&handoff_uuid) {
            Some(handoff) => {
                let value = Self::handoff_value(handoff);
                Ok(serde_json::json!({ "leadHandoff": { "leadHandoff": value } }))
            }
            None => Ok(serde_json::json!({ "leadHandoff": { "leadHandoff": null } })),
        }
    }

    // -- content governance operations (contract v0.3, E-05) --------------

    fn content_document_value(document: &SimContentDocument) -> Value {
        serde_json::json!({
            "partitionKey": "part-offline-1",
            "documentUuid": document.document_uuid,
            "siteUuid": document.site_uuid,
            "collectionUuid": document.collection_uuid,
            "slug": document.slug,
            "title": document.title,
            "documentType": document.document_type,
            "source": document.source,
            "revision": document.revision,
            "createdBy": "sim-actor",
            "createdAt": iso_from_ordinal(document.ordinal),
            "updatedBy": "sim-actor",
            "updatedAt": iso_from_ordinal(document.ordinal),
        })
    }

    fn locale_content_value(locale_content: &SimLocaleContent) -> Value {
        serde_json::json!({
            "partitionKey": "part-offline-1",
            "localeContentUuid": locale_content.locale_content_uuid,
            "siteUuid": locale_content.site_uuid,
            "documentUuid": locale_content.document_uuid,
            "locale": locale_content.locale,
            "status": "draft",
            "content": locale_content.content,
            "source": "manual",
            "revision": locale_content.revision,
            "createdBy": "sim-actor",
            "createdAt": iso_from_ordinal(locale_content.ordinal),
            "updatedBy": "sim-actor",
            "updatedAt": iso_from_ordinal(locale_content.ordinal),
        })
    }

    fn version_value(version: &SimContentVersion) -> Value {
        serde_json::json!({
            "partitionKey": "part-offline-1",
            "versionUuid": version.version_uuid,
            "siteUuid": version.site_uuid,
            "documentUuid": version.document_uuid,
            "localeContentUuid": version.locale_content_uuid,
            "locale": version.locale,
            "versionNo": version.version_no,
            "contentHash": version.content_hash,
            "content": version.content,
            "sourceType": version.source_type,
            "sourceRef": version.source_ref,
            "sourceHash": version.source_hash,
            "revision": version.revision,
            "createdBy": "sim-actor",
            "createdAt": iso_from_ordinal(version.ordinal),
            "updatedBy": "sim-actor",
            "updatedAt": iso_from_ordinal(version.ordinal),
        })
    }

    fn batch_value(batch: &SimImportBatch) -> Value {
        serde_json::json!({
            "partitionKey": "part-offline-1",
            "batchUuid": batch.batch_uuid,
            "siteUuid": batch.site_uuid,
            "sourceType": batch.source_type,
            "sourceRef": batch.source_ref,
            "pinnedCommit": batch.pinned_commit,
            "sourceHash": batch.source_hash,
            "documentCount": batch.document_count,
            "status": "completed",
            "dedupeKey": batch.dedupe_key,
            "revision": batch.revision,
            "createdBy": "sim-actor",
            "createdAt": iso_from_ordinal(batch.ordinal),
            "updatedBy": "sim-actor",
            "updatedAt": iso_from_ordinal(batch.ordinal),
        })
    }

    fn decision_request_value(request: &SimDecisionRequest) -> Value {
        serde_json::json!({
            "partitionKey": "part-offline-1",
            "requestUuid": request.request_uuid,
            "siteUuid": request.site_uuid,
            "subjectType": request.subject_type,
            "subjectUuid": request.subject_uuid,
            "subjectHash": request.subject_hash,
            "requestType": request.request_type,
            "requestedBy": request.requested_by,
            "status": request.status,
            "resolvedDecisionUuid": request.resolved_decision_uuid,
            "revision": request.revision,
            "createdBy": "sim-actor",
            "createdAt": iso_from_ordinal(request.ordinal),
            "updatedBy": "sim-actor",
            "updatedAt": iso_from_ordinal(request.ordinal),
        })
    }

    fn opt_i64(variables: &Value, key: &str) -> Option<i64> {
        variables.get(key).and_then(Value::as_i64)
    }

    fn opt_string_arg(variables: &Value, key: &str) -> Option<String> {
        variables
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    }

    fn paginate(
        items: Vec<Value>,
        page: Option<i64>,
        limit: Option<i64>,
    ) -> (i64, i64, i64, Vec<Value>) {
        let page = page.unwrap_or(1).max(1);
        let limit = limit.unwrap_or(20).max(1);
        let total = items.len() as i64;
        let start = (page - 1).saturating_mul(limit);
        let end = (start + limit).min(total);
        (limit, page, total, items[start as usize..end as usize].to_vec())
    }

    /// Create or return the existing immutable, hash-keyed version
    /// snapshot for one document's locale content (engine
    /// `content_version` repo semantics).
    fn snapshot_version(
        &self,
        store: &mut SimContentStore,
        document_uuid: &str,
        locale: &str,
        content: Value,
        source_type: &str,
        source_ref: Option<String>,
        source_hash: Option<String>,
    ) -> (SimContentVersion, bool) {
        let content_hash = content_hash(&content);
        let dedupe_key = format!("{document_uuid}#{locale}#{content_hash}");
        if let Some(existing) = store.version_by_content.get(&dedupe_key).cloned() {
            return (store.versions.get(&existing).expect("indexed").clone(), true);
        }
        let locale_content_uuid = store
            .locale_contents
            .get(&format!("{document_uuid}#{locale}"))
            .expect("draft exists")
            .locale_content_uuid
            .clone();
        let site_uuid = store
            .documents
            .get(document_uuid)
            .expect("document exists")
            .site_uuid
            .clone();
        let version_no = store
            .versions
            .values()
            .filter(|version| version.document_uuid == document_uuid && version.locale == locale)
            .count() as i64
            + 1;
        let version = SimContentVersion {
            version_uuid: format!("ver-{:016x}", self.tick()),
            site_uuid,
            document_uuid: document_uuid.to_string(),
            locale_content_uuid,
            locale: locale.to_string(),
            version_no,
            content_hash,
            content,
            source_type: source_type.to_string(),
            source_ref,
            source_hash,
            revision: 1,
            ordinal: self.tick(),
        };
        store
            .versions
            .insert(version.version_uuid.clone(), version.clone());
        store.version_by_content.insert(dedupe_key, version.version_uuid.clone());
        (version, false)
    }

    /// `putContentDraft`: the document-level CAS revision gate, and
    /// collection/slug uniqueness on creation. Agents may propose.
    fn op_put_content_draft(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let locale = variables
            .get("locale")
            .and_then(Value::as_str)
            .unwrap_or("en")
            .to_string();
        let content = variables.get("content").cloned().unwrap_or(Value::Null);
        let expected_revision = Self::opt_i64(variables, "expectedRevision");
        let mut store = self.content.lock().expect("content store");

        if let Some(document_uuid) = variables.get("documentUuid").and_then(Value::as_str) {
            let Some(existing) = store.documents.get(document_uuid) else {
                return Ok(Self::error_envelope(
                    "putContentDraft",
                    Self::structured_error(
                        "TENANT_SCOPE_INVALID",
                        format!(
                            "content document {document_uuid} does not exist in this tenant partition"
                        ),
                    ),
                ));
            };
            if let Some(expected) = expected_revision {
                if existing.revision != expected {
                    return Ok(Self::error_envelope(
                        "putContentDraft",
                        Self::structured_error(
                            "STALE_SUBJECT",
                            format!(
                                "content document {document_uuid} changed since it was read (expected revision {expected}, found {})",
                                existing.revision
                            ),
                        ),
                    ));
                }
            }
            let mut document = existing.clone();
            let locale_key = format!("{document_uuid}#{locale}");
            let locale_content = match store.locale_contents.get_mut(&locale_key) {
                Some(row) => {
                    row.content = content;
                    row.revision += 1;
                    row.clone()
                }
                None => {
                    let row = SimLocaleContent {
                        locale_content_uuid: format!("loc-{:016x}", self.tick()),
                        site_uuid: document.site_uuid.clone(),
                        document_uuid: document_uuid.to_string(),
                        locale: locale.clone(),
                        content,
                        revision: 1,
                        ordinal: self.tick(),
                    };
                    store.locale_contents.insert(locale_key, row.clone());
                    row
                }
            };
            document.revision += 1;
            store
                .documents
                .insert(document_uuid.to_string(), document.clone());
            return Ok(serde_json::json!({
                "putContentDraft": {
                    "contentDocument": Self::content_document_value(&document),
                    "localeContent": Self::locale_content_value(&locale_content),
                }
            }));
        }

        let site_uuid = variables.get("siteUuid").and_then(Value::as_str).unwrap_or("");
        let collection_uuid =
            variables.get("collectionUuid").and_then(Value::as_str).unwrap_or("");
        let slug = variables.get("slug").and_then(Value::as_str).unwrap_or("");
        let title = variables.get("title").and_then(Value::as_str).unwrap_or("");
        if site_uuid.is_empty() || collection_uuid.is_empty() || slug.is_empty() || title.is_empty()
        {
            return Ok(Self::error_envelope(
                "putContentDraft",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    "creating a draft requires siteUuid, collectionUuid, slug and title",
                ),
            ));
        }
        let key = format!("{collection_uuid}#{slug}");
        if store.document_by_collection_slug.contains_key(&key) {
            return Ok(Self::error_envelope(
                "putContentDraft",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    format!(
                        "a document with slug {slug:?} already exists in this collection; pass documentUuid to revise its draft"
                    ),
                ),
            ));
        }
        let document = SimContentDocument {
            document_uuid: format!("doc-{:016x}", self.tick()),
            site_uuid: site_uuid.to_string(),
            collection_uuid: collection_uuid.to_string(),
            slug: slug.to_string(),
            title: title.to_string(),
            document_type: variables
                .get("documentType")
                .and_then(Value::as_str)
                .unwrap_or("page")
                .to_string(),
            source: "manual".to_string(),
            revision: 1,
            ordinal: self.tick(),
        };
        let locale_content = SimLocaleContent {
            locale_content_uuid: format!("loc-{:016x}", self.tick()),
            site_uuid: site_uuid.to_string(),
            document_uuid: document.document_uuid.clone(),
            locale: locale.clone(),
            content,
            revision: 1,
            ordinal: self.tick(),
        };
        store
            .document_by_collection_slug
            .insert(key, document.document_uuid.clone());
        store.locale_contents.insert(
            format!("{}#{}", document.document_uuid, locale),
            locale_content.clone(),
        );
        store
            .documents
            .insert(document.document_uuid.clone(), document.clone());
        Ok(serde_json::json!({
            "putContentDraft": {
                "contentDocument": Self::content_document_value(&document),
                "localeContent": Self::locale_content_value(&locale_content),
            }
        }))
    }

    /// `createContentVersion`: one immutable content snapshot per
    /// content hash; a lost-response retry replays the same version.
    fn op_create_content_version(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let document_uuid = string_arg(variables, "documentUuid");
        let locale = variables
            .get("locale")
            .and_then(Value::as_str)
            .unwrap_or("en")
            .to_string();
        let mut store = self.content.lock().expect("content store");
        let Some(locale_content) = store
            .locale_contents
            .get(&format!("{document_uuid}#{locale}"))
            .cloned()
        else {
            return Ok(Self::error_envelope(
                "createContentVersion",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    format!(
                        "no draft exists for document {document_uuid:?} in this tenant partition; \
                         snapshot creation snapshots an existing draft"
                    ),
                ),
            ));
        };
        let content = variables
            .get("content")
            .cloned()
            .filter(|value| !value.is_null())
            .unwrap_or_else(|| locale_content.content.clone());
        let (version, replayed) = self.snapshot_version(
            &mut store,
            &document_uuid,
            &locale,
            content,
            variables
                .get("sourceType")
                .and_then(Value::as_str)
                .unwrap_or("manual"),
            Self::opt_string_arg(variables, "sourceRef"),
            Self::opt_string_arg(variables, "sourceHash"),
        );
        Ok(serde_json::json!({
            "createContentVersion": {
                "contentVersion": Self::version_value(&version),
                "replayed": replayed,
            }
        }))
    }

    /// `importShadowContent`: repeatable by construction. The dedupe
    /// key (source type, pinned commit, source hash) turns a repeat
    /// import into a replay: no duplicate batches, documents or
    /// versions.
    fn op_import_shadow_content(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let site_uuid = string_arg(variables, "siteUuid");
        let pinned_commit = string_arg(variables, "pinnedCommit");
        let source_hash = string_arg(variables, "sourceHash");
        let source_type = variables
            .get("sourceType")
            .and_then(Value::as_str)
            .unwrap_or("git")
            .to_string();
        let documents: Vec<Value> = variables
            .get("documents")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if site_uuid != self.config.site_uuid {
            return Ok(Self::error_envelope(
                "importShadowContent",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    format!("site {site_uuid:?} does not exist in this tenant partition"),
                ),
            ));
        }
        if documents.is_empty() {
            return Ok(Self::error_envelope(
                "importShadowContent",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    "importShadowContent needs at least one document entry",
                ),
            ));
        }
        let short_source_hash = source_hash.chars().take(16).collect::<String>();
        let dedupe_key = format!("shadow#{source_type}#{pinned_commit}#{short_source_hash}");
        let mut store = self.content.lock().expect("content store");
        if let Some(existing) = store.batch_by_dedupe.get(&dedupe_key).cloned() {
            let batch = store.batches.get(&existing).expect("indexed batch");
            return Ok(serde_json::json!({
                "importShadowContent": {
                    "importBatch": Self::batch_value(batch),
                    "replayed": true,
                }
            }));
        }
        let source_ref = Self::opt_string_arg(variables, "sourceRef");
        for entry in &documents {
            let slug = entry.get("slug").and_then(Value::as_str).unwrap_or("");
            if slug.is_empty() {
                return Ok(Self::error_envelope(
                    "importShadowContent",
                    Self::structured_error(
                        "CONFLICT",
                        "an imported entry without a slug cannot be placed into the content tree",
                    ),
                ));
            }
            let collection_slug = entry
                .pointer("/collection/slug")
                .and_then(Value::as_str)
                .unwrap_or("imported")
                .to_string();
            let collection_key = format!("{site_uuid}#{collection_slug}");
            let collection_uuid = match store.collections.get(&collection_key) {
                Some(existing) => existing.collection_uuid.clone(),
                None => {
                    let collection_uuid = format!("col-{:016x}", self.tick());
                    store.collections.insert(
                        collection_key,
                        SimCollection { collection_uuid: collection_uuid.clone() },
                    );
                    collection_uuid
                }
            };
            let locale = entry
                .get("locale")
                .and_then(Value::as_str)
                .unwrap_or("en")
                .to_string();
            let content = entry.get("content").cloned().unwrap_or(Value::Null);
            let document_key = format!("{collection_uuid}#{slug}");
            let document_uuid = match store.document_by_collection_slug.get(&document_key).cloned() {
                Some(existing) => {
                    let locale_key = format!("{existing}#{locale}");
                    match store.locale_contents.get_mut(&locale_key) {
                        Some(row) => {
                            row.content = content.clone();
                            row.revision += 1;
                        }
                        None => {
                            let document = store.documents.get(&existing).expect("indexed document");
                            let row = SimLocaleContent {
                                locale_content_uuid: format!("loc-{:016x}", self.tick()),
                                site_uuid: document.site_uuid.clone(),
                                document_uuid: existing.clone(),
                                locale: locale.clone(),
                                content: content.clone(),
                                revision: 1,
                                ordinal: self.tick(),
                            };
                            store.locale_contents.insert(locale_key, row);
                        }
                    }
                    existing.clone()
                }
                None => {
                    let document = SimContentDocument {
                        document_uuid: format!("doc-{:016x}", self.tick()),
                        site_uuid: site_uuid.clone(),
                        collection_uuid: collection_uuid.clone(),
                        slug: slug.to_string(),
                        title: entry
                            .get("title")
                            .and_then(Value::as_str)
                            .unwrap_or(slug)
                            .to_string(),
                        document_type: entry
                            .get("documentType")
                            .and_then(Value::as_str)
                            .unwrap_or("page")
                            .to_string(),
                        source: "shadow_import".to_string(),
                        revision: 1,
                        ordinal: self.tick(),
                    };
                    let locale_content = SimLocaleContent {
                        locale_content_uuid: format!("loc-{:016x}", self.tick()),
                        site_uuid: site_uuid.clone(),
                        document_uuid: document.document_uuid.clone(),
                        locale: locale.clone(),
                        content: content.clone(),
                        revision: 1,
                        ordinal: self.tick(),
                    };
                    store
                        .document_by_collection_slug
                        .insert(document_key, document.document_uuid.clone());
                    store.locale_contents.insert(
                        format!("{}#{}", document.document_uuid, locale),
                        locale_content,
                    );
                    store
                        .documents
                        .insert(document.document_uuid.clone(), document.clone());
                    document.document_uuid
                }
            };
            self.snapshot_version(
                &mut store,
                &document_uuid,
                &locale,
                content,
                &source_type,
                source_ref.clone(),
                Some(source_hash.clone()),
            );
        }
        let batch = SimImportBatch {
            batch_uuid: format!("bat-{:016x}", self.tick()),
            site_uuid,
            source_type,
            source_ref,
            pinned_commit,
            source_hash,
            document_count: documents.len() as i64,
            dedupe_key: dedupe_key.clone(),
            revision: 1,
            ordinal: self.tick(),
        };
        store
            .batches
            .insert(batch.batch_uuid.clone(), batch.clone());
        store.batch_by_dedupe.insert(dedupe_key, batch.batch_uuid.clone());
        Ok(serde_json::json!({
            "importShadowContent": {
                "importBatch": Self::batch_value(&batch),
                "replayed": false,
            }
        }))
    }

    /// `requestContentReview`: pin the subject's content hash; a
    /// still-pending request over the same subject replays instead of
    /// duplicating.
    fn op_request_content_review(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let subject_uuid = string_arg(variables, "subjectUuid");
        let subject_type = variables
            .get("subjectType")
            .and_then(Value::as_str)
            .unwrap_or("content_version")
            .to_string();
        if subject_type != "content_version" {
            return Ok(Self::error_envelope(
                "requestContentReview",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    format!("unsupported review subject_type {subject_type:?}"),
                ),
            ));
        }
        let mut store = self.content.lock().expect("content store");
        let Some(version) = store.versions.get(&subject_uuid).cloned() else {
            return Ok(Self::error_envelope(
                "requestContentReview",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    "the requested content version does not exist in this tenant partition",
                ),
            ));
        };
        if let Some(existing) = store.pending_request_by_subject.get(&subject_uuid).cloned() {
            let request = store.requests.get(&existing).expect("indexed request");
            if request.status == "pending" {
                return Ok(serde_json::json!({
                    "requestContentReview": {
                        "decisionRequest": Self::decision_request_value(request),
                        "replayed": true,
                    }
                }));
            }
        }
        let request = SimDecisionRequest {
            request_uuid: format!("req-{:016x}", self.tick()),
            site_uuid: version.site_uuid.clone(),
            subject_type,
            subject_uuid: subject_uuid.clone(),
            subject_hash: version.content_hash.clone(),
            request_type: variables
                .get("requestType")
                .and_then(Value::as_str)
                .unwrap_or("content_review")
                .to_string(),
            requested_by: "sim-actor".to_string(),
            status: "pending".to_string(),
            resolved_decision_uuid: None,
            revision: 1,
            ordinal: self.tick(),
        };
        store
            .requests
            .insert(request.request_uuid.clone(), request.clone());
        store
            .pending_request_by_subject
            .insert(subject_uuid, request.request_uuid.clone());
        Ok(serde_json::json!({
            "requestContentReview": {
                "decisionRequest": Self::decision_request_value(&request),
                "replayed": false,
            }
        }))
    }

    /// `recordContentDecision`: the offline twin serves the agent
    /// runtime, so the engine's first guard (`authorize`) rejects the
    /// call with FORBIDDEN. The approved_by argument exists on the
    /// surface only as a rejection trap for forged callers; it fires
    /// before the principal guard, exactly as the engine orders it.
    fn op_record_content_decision(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        if Self::opt_string_arg(variables, "approvedBy").is_some() {
            return Ok(Self::error_envelope(
                "recordContentDecision",
                Self::structured_error(
                    "FORBIDDEN",
                    "approved_by is not accepted; the decision authority is the authenticated gateway principal",
                ),
            ));
        }
        if !*self.decision_as_person.lock().expect("decision persona") {
            return Ok(Self::error_envelope(
                "recordContentDecision",
                Self::structured_error(
                    "FORBIDDEN",
                    "agent principals must not record content decisions; the workbench person is the decision authority",
                ),
            ));
        }
        // The person path (offline scenario control): engine repo
        // guard order.
        let request_uuid = string_arg(variables, "requestUuid");
        let mut store = self.content.lock().expect("content store");
        let Some(request) = store.requests.get_mut(&request_uuid) else {
            return Ok(Self::error_envelope(
                "recordContentDecision",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    "decision request does not exist in this tenant partition",
                ),
            ));
        };
        if request.status != "pending" {
            let status = request.status.clone();
            return Ok(Self::error_envelope(
                "recordContentDecision",
                Self::structured_error(
                    "CONFLICT",
                    format!("decision request {request_uuid} is not pending (status {status})"),
                ),
            ));
        }
        if let Some(expected) = Self::opt_i64(variables, "expectedRevision") {
            if request.revision != expected {
                return Ok(Self::error_envelope(
                    "recordContentDecision",
                    Self::structured_error(
                        "STALE_SUBJECT",
                        format!(
                            "decision request {request_uuid} changed since it was read (expected revision {expected}, found {})",
                            request.revision
                        ),
                    ),
                ));
            }
        }
        if string_arg(variables, "subjectHash") != request.subject_hash {
            return Ok(Self::error_envelope(
                "recordContentDecision",
                Self::structured_error(
                    "STALE_SUBJECT",
                    "the presented subject hash no longer matches the requested subject; the subject changed since the review was requested",
                ),
            ));
        }
        let action = string_arg(variables, "action");
        if action != "approve" && action != "reject" {
            return Ok(Self::error_envelope(
                "recordContentDecision",
                Self::structured_error(
                    "FORBIDDEN",
                    "decision action must be one of ('approve', 'reject')",
                ),
            ));
        }
        let decision_uuid = format!("dec-{:016x}", self.tick());
        request.status = "decided".to_string();
        request.resolved_decision_uuid = Some(decision_uuid.clone());
        let decision = serde_json::json!({
            "partitionKey": "part-offline-1",
            "decisionUuid": decision_uuid,
            "siteUuid": request.site_uuid,
            "requestUuid": request.request_uuid,
            "subjectType": request.subject_type,
            "subjectUuid": request.subject_uuid,
            "subjectHash": request.subject_hash,
            "action": action,
            "decidedBy": "sim-person",
            "actorKind": "person",
            "revision": 1,
        });
        request.revision += 1;
        Ok(serde_json::json!({
            "recordContentDecision": {
                "decisionRequest": Self::decision_request_value(request),
                "decision": decision,
            }
        }))
    }

    fn op_query_content_document(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let document_uuid = string_arg(variables, "documentUuid");
        let store = self.content.lock().expect("content store");
        let value = store
            .documents
            .get(&document_uuid)
            .map(Self::content_document_value);
        Ok(serde_json::json!({ "contentDocument": value }))
    }

    fn op_query_content_document_list(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let site_uuid = variables.get("siteUuid").and_then(Value::as_str);
        let document_type = variables.get("documentType").and_then(Value::as_str);
        let (limit, page, total, items) = {
            let store = self.content.lock().expect("content store");
            let items: Vec<Value> = store
                .documents
                .values()
                .filter(|document| {
                    site_uuid.map_or(true, |s| document.site_uuid == s)
                        && document_type.map_or(true, |t| document.document_type == t)
                })
                .map(|document| Self::content_document_value(document))
                .collect();
            Self::paginate(
                items,
                Self::opt_i64(variables, "pageNumber"),
                Self::opt_i64(variables, "limit"),
            )
        };
        Ok(serde_json::json!({
            "contentDocumentList": {
                "pageSize": limit,
                "pageNumber": page,
                "total": total,
                "contentDocumentList": items,
            }
        }))
    }

    fn op_query_content_versions(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let document_uuid = string_arg(variables, "documentUuid");
        let (limit, page, total, items) = {
            let store = self.content.lock().expect("content store");
            let mut items: Vec<(i64, Value)> = store
                .versions
                .values()
                .filter(|version| version.document_uuid == document_uuid)
                .map(|version| (version.version_no, Self::version_value(version)))
                .collect();
            items.sort_by_key(|(version_no, _)| *version_no);
            Self::paginate(
                items.into_iter().map(|(_, value)| value).collect(),
                Self::opt_i64(variables, "pageNumber"),
                Self::opt_i64(variables, "limit"),
            )
        };
        Ok(serde_json::json!({
            "contentDocumentVersionsByDocument": {
                "pageSize": limit,
                "pageNumber": page,
                "total": total,
                "contentVersionList": items,
            }
        }))
    }

    fn op_query_decision_requests(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let status = variables.get("status").and_then(Value::as_str);
        let (limit, page, total, items) = {
            let store = self.content.lock().expect("content store");
            let items: Vec<Value> = store
                .requests
                .values()
                .filter(|request| status.map_or(true, |s| request.status == s))
                .map(|request| Self::decision_request_value(request))
                .collect();
            Self::paginate(
                items,
                Self::opt_i64(variables, "pageNumber"),
                Self::opt_i64(variables, "limit"),
            )
        };
        Ok(serde_json::json!({
            "decisionRequestList": {
                "pageSize": limit,
                "pageNumber": page,
                "total": total,
                "decisionRequestList": items,
            }
        }))
    }

    // -- marketing engine operations --------------------------------------

    /// Local-only intake over the fixture contract names: unique key,
    /// changed-payload conflict, atomic receipt commit.
    fn op_intake(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let faults = self.faults.lock().expect("faults").clone();
        if faults.reject_intake {
            // Definite structured rejection, not a transport
            // failure: the caller records Failed (exit 1), never
            // pending.
            return Ok(Self::error_envelope(
                "localLeadIntake",
                Self::structured_error(
                    "CONFLICT",
                    "local-only intake contract violation; the intake is rejected",
                ),
            ));
        }
        let submission_key = string_arg(variables, "submissionKey");
        let payload_sha256 = string_arg(variables, "payloadSha256");
        match self.marketing.commit(&submission_key, &payload_sha256) {
            Err(IntakeError::PayloadConflict(key)) => Ok(Self::error_envelope(
                "localLeadIntake",
                Self::structured_error(
                    "CONFLICT",
                    format!(
                        "submission key {key} was already used for a different confirmed payload"
                    ),
                ),
            )),
            Err(IntakeError::Poisoned) => Err(GatewayFailure::Unreachable),
            Ok((receipt, created)) => {
                if faults.drop_intake_response {
                    // The commit happened; the response is lost. The
                    // caller must record pending reconciliation, not
                    // success, and must not mint a new key.
                    return Err(GatewayFailure::Unreachable);
                }
                Ok(serde_json::json!({
                    "localLeadIntake": {
                        "receipt": Self::receipt_value(&receipt),
                        "replayed": !created,
                    }
                }))
            }
        }
    }

    fn op_lookup_receipt(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        if self.faults.lock().expect("faults").drop_receipt_lookup {
            return Err(GatewayFailure::Unreachable);
        }
        let submission_key = string_arg(variables, "submissionKey");
        match self.marketing.lookup(&submission_key) {
            Some(receipt) => Ok(serde_json::json!({
                "lookupLocalLeadReceipt": {
                    "receiptFound": true,
                    "receipt": Self::receipt_value(&receipt),
                }
            })),
            None => Ok(serde_json::json!({
                "lookupLocalLeadReceipt": {
                    "receiptFound": false,
                    "reason": "no_commit",
                }
            })),
        }
    }

    fn dispatch(&self, operation: &str, variables: &Value) -> Result<Value, GatewayFailure> {
        match operation {
            "createAssistantSession" => self.op_create_assistant_session(variables),
            "expireAssistantSession" => self.op_expire_assistant_session(variables),
            "prepareLeadHandoff" => self.op_prepare_lead_handoff(variables),
            "recordLeadHandoffOutcome" => self.op_record_outcome(variables),
            "reconcileLeadHandoff" => self.op_reconcile(variables),
            "putContentDraft" => self.op_put_content_draft(variables),
            "createContentVersion" => self.op_create_content_version(variables),
            "importShadowContent" => self.op_import_shadow_content(variables),
            "requestContentReview" => self.op_request_content_review(variables),
            "recordContentDecision" => self.op_record_content_decision(variables),
            "contentDocument" => self.op_query_content_document(variables),
            "contentDocumentList" => self.op_query_content_document_list(variables),
            "contentDocumentVersionsByDocument" => self.op_query_content_versions(variables),
            "decisionRequestList" => self.op_query_decision_requests(variables),
            "leadHandoff" => self.op_query_lead_handoff(variables),
            crate::marketing::OFFLINE_FIXTURE_INTAKE_OPERATION => self.op_intake(variables),
            crate::marketing::OFFLINE_FIXTURE_LOOKUP_OPERATION => self.op_lookup_receipt(variables),
            other => Err(GatewayFailure::UnsupportedOperation(other.to_string())),
        }
    }
}

impl Transport for SimulatedEngines {
    fn call(&self, call: GatewayCall) -> TransportFuture<'_> {
        Box::pin(async move { self.dispatch(&call.operation, &call.variables) })
    }
}

fn string_arg(variables: &Value, key: &str) -> String {
    variables
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}
