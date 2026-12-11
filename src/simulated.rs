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
        }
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
