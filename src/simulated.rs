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

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::config::{canonical_json, content_hash};
use crate::gateway::website_engine::HandoffOutcome;
use crate::gateway::{GatewayCall, GatewayFailure, Transport, TransportFuture};
use crate::marketing::handoff::{HandoffState, assert_transition};
use crate::marketing::intake::{IntakeError, IntakeStore};

/// Simulated clock base (2026-12-10T00:00:00Z) in unix seconds.
const SIM_TIME_BASE_SECONDS: u64 = 1796841600;
/// Every mutation operation the twin implements; the counter behind
/// `mutation_calls` ticks only for these.
const TWIN_MUTATION_OPERATIONS: [&str; 31] = [
    "createAssistantSession",
    "expireAssistantSession",
    "prepareLeadHandoff",
    "recordLeadHandoffOutcome",
    "reconcileLeadHandoff",
    "putContentDraft",
    "createContentVersion",
    "importShadowContent",
    "requestContentReview",
    "recordContentDecision",
    "freezeReleaseManifest",
    "beginDeployRun",
    "renewDeployLease",
    "completeDeployRun",
    "appendProviderDeployment",
    "recordGeoObservation",
    "createContentInsight",
    "createEnhancementProposal",
    "acceptEnhancementProposal",
    "linkGithubRepository",
    "assignDomain",
    "createSocialPostDraft",
    "freezeSocialPostVersion",
    "beginSocialPublication",
    "recordSocialPublicationObservation",
    "reconcileSocialPublication",
    "linkSocialAccount",
    "putTranslationPolicyVersion",
    "putArtifact",
    "createAnalyticsConnection",
    "recordMetricsSnapshot",
];

/// HMAC token-secret for the offline tenant.
pub const SIM_TENANT_SECRET: &[u8] = b"wms-offline-fixture-tenant-secret";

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

/// Content/decision/release state behind one lock: each op mutates it
/// as the engine's single transaction does.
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
    /// Recorded decisions keyed by `subject_type#subject_hash` (the
    /// v0.3 human decision surface binding subject hashes exactly).
    approval_by_subject: BTreeMap<String, String>,
}
/// The single offline tenant partition the twin serves.
const SIM_PARTITION: &str = "part-offline-1";

/// The engine's persisted-exactly statuses for a GEO observation.
const GEO_OBSERVATION_STATUSES: [&str; 4] =
    ["cited", "not-observed", "unavailable", "not-checked"];

#[derive(Debug, Clone)]
struct SimGeoObservation {
    observation_uuid: String,
    site_uuid: String,
    query_cohort: String,
    locale: Option<String>,
    surface: Option<String>,
    status: String,
    observed_at: Option<String>,
    citation_refs: Vec<String>,
    evidence_notes: Option<Value>,
    observation_hash: String,
    partition_key: String,
    revision: i64,
    ordinal: u64,
}

#[derive(Debug, Clone)]
struct SimContentInsight {
    insight_uuid: String,
    site_uuid: String,
    hypothesis: String,
    baseline_window_start: Option<String>,
    baseline_window_end: Option<String>,
    comparison_window_start: Option<String>,
    comparison_window_end: Option<String>,
    baseline_content_version_uuid: Option<String>,
    confounder_notes: Option<Value>,
    metrics_snapshot_uuids: Vec<String>,
    geo_observation_uuids: Vec<String>,
    partition_key: String,
    revision: i64,
    ordinal: u64,
}

#[derive(Debug, Clone)]
struct SimEnhancementProposal {
    proposal_uuid: String,
    site_uuid: String,
    insight_uuid: String,
    baseline_content_version_uuid: String,
    target_content_version_uuid: Option<String>,
    proposed_text: String,
    limitations: Option<Value>,
    status: String,
    partition_key: String,
    revision: i64,
    ordinal: u64,
}

/// One `wme_insight_evidence` join row (contract v0.8 read): the
/// evidence kind recorded at insertion plus the referenced uuid.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct SimInsightEvidence {
    evidence_type: String,
    evidence_uuid: String,
}

/// Improvement/operations state (contract v0.6, E-08): observations
/// replay on their observation hash, insights bind evidence, and
/// proposals stay drafts until a person accepts them.
#[derive(Debug, Default)]
struct SimImprovementStore {
    observations: BTreeMap<String, SimGeoObservation>,
    observation_by_hash: BTreeMap<String, String>,
    insights: BTreeMap<String, SimContentInsight>,
    /// Insight evidence join rows keyed by (partition, insight uuid):
    /// the read is scoped to the serving partition, as RLS is.
    evidence_rows: BTreeMap<(String, String), Vec<SimInsightEvidence>>,
    proposals: BTreeMap<String, SimEnhancementProposal>,
    /// Metrics snapshot uuids registered as valid evidence (scenario
    /// control; see `seed_metrics_snapshot_offline`).
    metrics_snapshot_uuids: BTreeSet<String>,
}

#[derive(Debug, Clone)]
struct SimReleaseManifest {
    manifest_uuid: String,
    site_uuid: String,
    target_uuid: String,
    title: String,
    manifest_hash: String,
    frozen_by: String,
    item_count: i64,
    revision: i64,
    ordinal: u64,
}

#[derive(Debug, Clone)]
struct SimReleaseItem {
    item_uuid: String,
    manifest_uuid: String,
    item_index: i64,
    item_type: String,
    subject_uuid: String,
    subject_hash: String,
    exact_version: String,
    ordinal: u64,
}

#[derive(Debug, Clone)]
struct SimDeployRun {
    deploy_run_uuid: String,
    manifest_uuid: String,
    site_uuid: String,
    target_uuid: String,
    manifest_hash: String,
    status: String,
    outcome: Option<String>,
    evidence: Option<Value>,
    /// Only the SHA-256 is stored; the plaintext token ships once in
    /// the `beginDeployRun` response and never from the twin again.
    fence_token_hash: String,
    lease_seconds: i64,
    lease_expires_ordinal: u64,
    started_by: String,
    started_ordinal: u64,
    completed_ordinal: Option<u64>,
    revision: i64,
    created_ordinal: u64,
}

#[derive(Debug, Clone)]
struct SimProviderObservation {
    provider_uuid: String,
    deploy_run_uuid: String,
    observation_hash: String,
    observation: String,
    signature: String,
    revision: i64,
    ordinal: u64,
}

/// The engine's release repositories mirrored in one lock: manifests
/// dedupe on their content hash, at most one deploy claim exists per
/// manifest, and observations replay on an identical hash.
#[derive(Debug, Default)]
struct SimReleaseStore {
    manifests: BTreeMap<String, SimReleaseManifest>,
    manifest_by_hash: BTreeMap<String, String>,
    items: BTreeMap<String, Vec<SimReleaseItem>>,
    deploy_runs: BTreeMap<String, SimDeployRun>,
    run_by_manifest: BTreeMap<String, String>,
    observations: BTreeMap<String, SimProviderObservation>,
    observation_by_hash: BTreeMap<String, String>,
}

/// Social state (contract v0.7, E-09) mirrored from the engine.
#[derive(Debug, Clone)]
struct SimSocialDraft {
    draft_uuid: String,
    site_uuid: String,
    tenant_uuid: String,
    platform: String,
    body: String,
    media_refs: Vec<String>,
    link_metadata: Option<Value>,
    status: String,
    revision: i64,
    ordinal: u64,
}

#[derive(Debug, Clone)]
struct SimSocialVersion {
    version_uuid: String,
    draft_uuid: String,
    site_uuid: String,
    platform: String,
    body: String,
    media_refs: Vec<String>,
    link_metadata: Option<Value>,
    post_hash: String,
    revision: i64,
    ordinal: u64,
}

#[derive(Debug, Clone)]
struct SimSocialPublication {
    publication_uuid: String,
    version_uuid: String,
    draft_uuid: String,
    site_uuid: String,
    destination: String,
    platform: String,
    post_hash: String,
    status: String,
    outcome: Option<String>,
    provider_refs: Vec<String>,
    observation_evidence: Option<Value>,
    fence_token_hash: String,
    lease_seconds: i64,
    reconciliation: Option<Value>,
    revision: i64,
    ordinal: u64,
}

#[derive(Debug, Clone)]
struct SimSocialAccount {
    connection_uuid: String,
    site_uuid: String,
    platform: String,
    account_handle: String,
    credential_ref: String,
    status: String,
    revision: i64,
    ordinal: u64,
}

/// Social state, at most one claim per (version, destination),
/// version dedupe per (draft, content hash), and approvals keyed
/// `(version_uuid, post_hash, destination)` exactly as the engine's
/// `require_approved_decision` filters them.
#[derive(Debug, Default)]
struct SimSocialStore {
    accounts: BTreeMap<String, SimSocialAccount>,
    drafts: BTreeMap<String, SimSocialDraft>,
    versions: BTreeMap<String, SimSocialVersion>,
    version_by_draft_hash: BTreeMap<String, String>,
    publications: BTreeMap<String, SimSocialPublication>,
    publication_by_version_destination: BTreeMap<String, String>,
    observations: BTreeMap<String, Value>,
    approvals: BTreeMap<(String, String, String), String>,
}

/// The engine's `SOCIAL_PLATFORMS` / `PUBLICATION_RESULTS` /
/// `RECONCILIATION_FINDINGS` spellings.
pub const SOCIAL_PLATFORMS: [&str; 3] = ["linkedin", "x", "bluesky"];
pub const SOCIAL_PUBLICATION_RESULTS: [&str; 3] = ["posted", "failed", "unknown"];
pub const SOCIAL_RECONCILIATION_FINDINGS: [&str; 3] = ["posted", "not-found", "still-ambiguous"];
/// Engine `SOCIAL_LEASE_SECONDS`.
pub const SOCIAL_LEASE_SECONDS: i64 = 600;

/// The platform-bound post content hash (engine
/// `social_post_hash.social_post_hash`): body + media + link
/// metadata. A later draft edit freezes to a different hash, so prior
/// authorization (decisions bind the hash) is implicitly void.
pub fn social_post_hash(
    platform: &str,
    body: &str,
    media_refs: &[String],
    link_metadata: Option<&Value>,
) -> String {
    crate::config::content_hash(&serde_json::json!({
        "platform": platform,
        "body": body,
        "media_refs": media_refs,
        "link_metadata": link_metadata,
    }))
}
// ---------------------------------------------------------------------------
// Locales/measurement state (contract v0.5, E-ANA-01): policy versions
// are pointer-versioned with revision CAS, artifacts dedupe on their
// content hash with provenance, and snapshots persist `complete` and
// `missingSources` exactly as reported.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct SimTranslationPolicyVersion {
    policy_uuid: String,
    site_uuid: String,
    version: i64,
    required_locales: Vec<String>,
    optional_locales: Vec<String>,
    stale_after_hours: Option<i64>,
    status: String,
    superseded_by_uuid: Option<String>,
    revision: i64,
}

#[derive(Debug, Clone)]
struct SimArtifact {
    artifact_uuid: String,
    site_uuid: String,
    kind: String,
    locale: Option<String>,
    generated_from_policy_uuid: Option<String>,
    generated_from_content_version_uuids: Vec<String>,
    content_hash: String,
    content: String,
}

#[derive(Debug, Clone)]
struct SimAnalyticsConnection {
    connection_uuid: String,
    site_uuid: String,
    source: String,
    property_ref: String,
    credential_ref: String,
    mapping_notes: Option<Value>,
    duplicate_window_hours: Option<i64>,
    status: String,
    revision: i64,
}

#[derive(Debug, Clone)]
struct SimMetricsSnapshot {
    snapshot_uuid: String,
    site_uuid: String,
    analytics_connection_uuid: String,
    source: String,
    window_start: Option<String>,
    window_end: Option<String>,
    timezone: String,
    data: Option<Value>,
    complete: bool,
    missing_sources: Vec<String>,
    snapshot_hash: String,
}

#[derive(Debug, Default)]
struct SimLocalesStore {
    policy_by_site: BTreeMap<String, SimTranslationPolicyVersion>,
    artifacts: BTreeMap<String, SimArtifact>,
    artifact_by_key: BTreeMap<String, String>,
    analytics: BTreeMap<String, SimAnalyticsConnection>,
    connection_by_key: BTreeMap<String, String>,
    snapshots: BTreeMap<String, SimMetricsSnapshot>,
    snapshot_by_key: BTreeMap<String, String>,
}

/// Live key-material shapes (`credentialRef` must be a vault-style
/// reference, never a raw credential).
const SECRET_SHAPED_CREDENTIAL_PREFIXES: [&str; 8] = [
    "sk_live_", "sk_test_", "sk-proj-", "AKIA", "xoxb-", "xoxp-", "ghp_", "github_pat_",
];

fn credential_ref_is_secret_shaped(reference: &str) -> bool {
    let trimmed = reference.trim();
    if SECRET_SHAPED_CREDENTIAL_PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
    {
        return true;
    }
    // A long base64/hex blob with no vault-style separator is raw
    // key material, not a reference.
    trimmed.len() >= 32
        && !trimmed.contains(':')
        && !trimmed.contains('/')
        && trimmed
            .chars()
            .all(|character| {
                character.is_ascii_alphanumeric()
                    || matches!(character, '-' | '_' | '=' | '+')
            })
}

fn bytes_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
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
    /// Every deploy lease counts as expired (pending-reconciliation
    /// path for a valid fenced worker).
    pub expire_leases: bool,
    pub fail_outcome_writes: bool,
    /// Every outcome write except `submitting` is refused.
    pub fail_outcome_writes_after_intake: bool,
}

/// Simulated engines.
pub struct SimulatedEngines {
    config: SimConfigVersion,
    sessions: Mutex<BTreeMap<String, SimSession>>,
    session_by_token_hash: Mutex<BTreeMap<String, String>>,
    handoffs: Mutex<BTreeMap<String, SimHandoff>>,
    handoff_by_key: Mutex<BTreeMap<String, String>>,
    faults: Mutex<SimFaults>,
    marketing: IntakeStore,
    clock: AtomicU64,
    content: Mutex<SimContentStore>,
    /// Release-integrity state (contract v0.4, E-06) behind the same
    /// single-writer lock discipline as the content store.
    release: Mutex<SimReleaseStore>,
    /// `recordContentDecision` acts as the gateway person principal
    /// while this is set. Offline the twin serves the agent runtime,
    /// so the default is the engine's agent rejection.
    decision_as_person: Mutex<bool>,
    /// The workbench person principal for `acceptEnhancementProposal`
    /// while this is set (offline scenario control; the twin serves
    /// the agent runtime, so the default is the engine's rejection).
    acceptance_as_person: Mutex<bool>,
    /// Improvement/operations state (contract v0.6, E-08) behind the
    /// same single-writer lock discipline as the content store.
    improvement: Mutex<SimImprovementStore>,
    /// Social state (contract v0.7, E-09) behind the same
    /// single-writer lock discipline as the content store.
    social: Mutex<SimSocialStore>,
    /// Locales/measurement state (contract v0.5, E-ANA-01) behind the
    /// same single-writer lock discipline as the content store.
    locales: Mutex<SimLocalesStore>,
    /// Count of mutation operations this twin executed, for tests
    /// that prove a data-only run reached no mutation.
    mutations: AtomicU64,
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
            release: Mutex::new(SimReleaseStore::default()),
            decision_as_person: Mutex::new(false),
            improvement: Mutex::new(SimImprovementStore::default()),
            social: Mutex::new(SimSocialStore::default()),
            locales: Mutex::new(SimLocalesStore::default()),
            acceptance_as_person: Mutex::new(false),
            mutations: AtomicU64::new(0),
        }
    }

    /// Test hook: how many mutation operations the twin has run.
    pub fn mutation_calls(&self) -> u64 {
        self.mutations.load(Ordering::Relaxed)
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

        let submission_key = provided_key.unwrap_or_else(|| format!("sub-{:016x}", self.tick()));
        // One critical section covers the key-index lookup and both
        // inserts, mirroring the engine's unique `submission_key`
        // constraint: N racing same-key prepares yield one handoff row.
        // The pair is always taken handoffs → key index, never reversed.
        let mut handoffs = self.handoffs.lock().expect("handoffs");
        let mut key_index = self.handoff_by_key.lock().expect("key index");
        if let Some(existing_uuid) = key_index.get(&submission_key).cloned() {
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
        handoffs.insert(handoff.handoff_uuid.clone(), handoff.clone());
        key_index.insert(submission_key, handoff.handoff_uuid.clone());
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
        let faults = self.faults.lock().expect("faults").clone();
        if faults.fail_outcome_writes
            || (faults.fail_outcome_writes_after_intake && outcome_raw.as_str() != "submitting")
        {
            return Ok(Self::error_envelope(
                "recordLeadHandoffOutcome",
                Self::structured_error(
                    "CONFLICT",
                    "simulated refusal of an outcome write".to_string(),
                ),
            ));
        }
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
                Ok(serde_json::json!({ "leadHandoff": value }))
            }
            // SDL shape: the handoff type comes back directly; a miss
            // is a null (or a raised error on the live engine).
            None => Ok(serde_json::json!({ "leadHandoff": null })),
        }
    }

    /// Engine `leadHandoffList`: handoff rows filtered by recovery
    /// state and site (the parked-reconciliation read path).
    fn op_query_lead_handoff_list(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let recovery_state = Self::opt_string_arg(variables, "recoveryState");
        let site_uuid = Self::opt_string_arg(variables, "siteUuid");
        let (limit, page, total, items) = {
            let handoffs = self.handoffs.lock().expect("handoffs");
            let items: Vec<Value> = handoffs
                .values()
                .filter(|handoff| {
                    recovery_state
                        .as_deref()
                        .map_or(true, |state| handoff.recovery_state.as_str() == state)
                        && site_uuid.as_deref().map_or(true, |site| handoff.site_uuid == site)
                })
                .map(Self::handoff_value)
                .collect();
            Self::paginate(
                items,
                Self::opt_i64(variables, "pageNumber"),
                Self::opt_i64(variables, "limit"),
            )
        };
        Ok(serde_json::json!({
            "leadHandoffList": {
                "pageSize": limit,
                "pageNumber": page,
                "total": total,
                "leadHandoffList": items,
            }
        }))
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
        let content = json_scalar_arg(variables, "content").unwrap_or(Value::Null);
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
        let content = json_scalar_arg(variables, "content")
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
            .unwrap_or_default()
            .into_iter()
            .map(|entry| match entry {
                Value::String(text) => serde_json::from_str(&text)
                    .unwrap_or_else(|_| Value::String(text.clone())),
                other => other,
            })
            .collect();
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

    /// `requestContentReview`: pin the subject's content hash (the
    /// post hash for a social_post_version); a still-pending request
    /// over the same subject replays instead of duplicating, so a
    /// decided subject re-requests per destination.
    fn op_request_content_review(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let subject_uuid = string_arg(variables, "subjectUuid");
        let subject_type = variables
            .get("subjectType")
            .and_then(Value::as_str)
            .unwrap_or("content_version")
            .to_string();
        if subject_type != "content_version" && subject_type != "social_post_version" {
            return Ok(Self::error_envelope(
                "requestContentReview",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    format!("unsupported review subject_type {subject_type:?}"),
                ),
            ));
        }
        // Social subjects resolve in the social store (the same lock
        // order as the freeze op uses).
        let social_subject: Option<(String, String)> =
            if subject_type == "social_post_version" {
                let social = self.social.lock().expect("social store");
                social
                    .versions
                    .get(&subject_uuid)
                    .map(|version| (version.site_uuid.clone(), version.post_hash.clone()))
            } else {
                None
            };
        let mut store = self.content.lock().expect("content store");
        let (site_uuid, subject_hash) = match social_subject {
            Some(pair) => pair,
            None => {
                let Some(version) = store.versions.get(&subject_uuid) else {
                    return Ok(Self::error_envelope(
                        "requestContentReview",
                        Self::structured_error(
                            "TENANT_SCOPE_INVALID",
                            "the requested version does not exist in this tenant partition",
                        ),
                    ));
                };
                (version.site_uuid.clone(), version.content_hash.clone())
            }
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
            site_uuid,
            subject_type,
            subject_uuid: subject_uuid.clone(),
            subject_hash,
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
        let subject_key = format!("{}#{}", request.subject_type, request.subject_hash);
        let decision_request_value = Self::decision_request_value(request);
        request.revision += 1;
        // Social binding mirror: an approve/reject decision for a
        // social_post_version subject also lands at
        // `(version_uuid, post_hash, destination)` exactly as the
        // engine's `require_approved_decision` filter needs. A
        // decision recorded without a destination can never match a
        // begin (destinations are non-empty), mirroring the engine.
        let social_binding = (request.subject_type == "social_post_version").then(|| {
            (
                request.subject_uuid.clone(),
                request.subject_hash.clone(),
                Self::opt_string_arg(variables, "destination").unwrap_or_default(),
            )
        });
        store.approval_by_subject.insert(subject_key, action.clone());
        drop(store);
        if let Some((subject_uuid, subject_hash, destination)) = social_binding {
            self.social
                .lock()
                .expect("social store")
                .approvals
                .insert((subject_uuid, subject_hash, destination), action);
        }
        Ok(serde_json::json!({
            "recordContentDecision": {
                "decisionRequest": decision_request_value,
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

    // -- release integrity operations (contract v0.4, E-06) --------------

    /// The engine's `manifest_hash_for`: sha256 over canonical JSON
    /// with the items sorted by their exact-version binding.
    fn manifest_hash_for(
        site_uuid: &str,
        target_uuid: &str,
        title: &str,
        items: &[Value],
    ) -> String {
        let mut sorted: Vec<&Value> = items.iter().collect();
        sorted.sort_by_key(|item| {
            (
                item.get("subject_uuid").and_then(Value::as_str).unwrap_or("").to_string(),
                item.get("subject_hash").and_then(Value::as_str).unwrap_or("").to_string(),
                item.get("exact_version").and_then(Value::as_str).unwrap_or("").to_string(),
            )
        });
        let list: Vec<Value> = sorted.into_iter().cloned().collect();
        content_hash(&serde_json::json!({
            "site_uuid": site_uuid,
            "target_uuid": target_uuid,
            "title": title,
            "items": list,
        }))
    }

    fn is_64_hex(value: &str) -> bool {
        value.len() == 64
            && value
                .chars()
                .all(|c| c.is_ascii_hexdigit())
    }

    fn fence_token_hash(token: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(token.as_bytes());
        let digest = hasher.finalize();
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// The provider-observation HMAC over the canonical serialization
    /// of the PARSED observation (engine `crypto.hmac_payload`): the
    /// engine verifies the signature over the object the JSONString
    /// argument parses to, never over its wire text.
    pub fn provider_observation_hmac(secret: &[u8], observation: &str) -> String {
        let parsed: Value = serde_json::from_str(observation).unwrap_or(Value::Null);
        Self::hmac_value(secret, &parsed)
    }

    fn hmac_value(secret: &[u8], value: &Value) -> String {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(secret)
            .expect("HMAC accepts any key length");
        mac.update(canonical_json(value).as_bytes());
        let bytes = mac.finalize().into_bytes();
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn release_manifest_value(manifest: &SimReleaseManifest) -> Value {
        serde_json::json!({
            "partitionKey": "part-offline-1",
            "manifestUuid": manifest.manifest_uuid,
            "siteUuid": manifest.site_uuid,
            "targetUuid": manifest.target_uuid,
            "title": manifest.title,
            "status": "frozen",
            "manifestHash": manifest.manifest_hash,
            "itemCount": manifest.item_count,
            "frozenBy": manifest.frozen_by,
            "frozenAt": iso_from_ordinal(manifest.ordinal),
            "revision": manifest.revision,
            "createdBy": "sim-actor",
            "createdAt": iso_from_ordinal(manifest.ordinal),
            "updatedBy": "sim-actor",
            "updatedAt": iso_from_ordinal(manifest.ordinal),
        })
    }

    fn release_item_value(item: &SimReleaseItem) -> Value {
        serde_json::json!({
            "partitionKey": "part-offline-1",
            "itemUuid": item.item_uuid,
            "manifestUuid": item.manifest_uuid,
            "itemIndex": item.item_index,
            "itemType": item.item_type,
            "subjectUuid": item.subject_uuid,
            "subjectHash": item.subject_hash,
            "exactVersion": item.exact_version,
            "revision": 1,
            "createdBy": "sim-actor",
            "createdAt": iso_from_ordinal(item.ordinal),
            "updatedBy": "sim-actor",
            "updatedAt": iso_from_ordinal(item.ordinal),
        })
    }

    fn deploy_run_value(run: &SimDeployRun, fence_token: Option<&str>) -> Value {
        let started_at = iso_from_ordinal(run.started_ordinal);
        serde_json::json!({
            "partitionKey": "part-offline-1",
            "deployRunUuid": run.deploy_run_uuid,
            "manifestUuid": run.manifest_uuid,
            "siteUuid": run.site_uuid,
            "targetUuid": run.target_uuid,
            "manifestHash": run.manifest_hash,
            "status": run.status,
            "outcome": run.outcome,
            "evidence": run.evidence,
            "fenceToken": fence_token,
            "fenceTokenHash": run.fence_token_hash,
            "leaseSeconds": run.lease_seconds,
            "leaseExpiresAt": iso_from_ordinal(run.lease_expires_ordinal),
            "startedBy": run.started_by,
            "startedAt": started_at,
            "completedAt": run.completed_ordinal.map(iso_from_ordinal),
            "revision": run.revision,
            "createdBy": "sim-actor",
            "createdAt": iso_from_ordinal(run.created_ordinal),
            "updatedBy": "sim-actor",
            "updatedAt": iso_from_ordinal(run.created_ordinal),
        })
    }

    fn provider_observation_value(observation: &SimProviderObservation) -> Value {
        serde_json::json!({
            "partitionKey": "part-offline-1",
            "providerUuid": observation.provider_uuid,
            "deployRunUuid": observation.deploy_run_uuid,
            "observationHash": observation.observation_hash,
            "observation": observation.observation,
            "signature": observation.signature,
            "revision": observation.revision,
            "createdBy": "sim-actor",
            "createdAt": iso_from_ordinal(observation.ordinal),
            "updatedBy": "sim-actor",
            "updatedAt": iso_from_ordinal(observation.ordinal),
        })
    }

    /// `parse_release_items` boundary check (E-REL-01): every item is a
    /// JSON object binding subject_uuid, a 64-hex subject_hash and an
    /// exact_version; item_type is pinned to `content_version`; at
    /// least one item.
    fn parse_release_items(raw_items: Vec<Value>) -> Result<Vec<Value>, Value> {
        if raw_items.is_empty() {
            return Err(Self::structured_error(
                "CONFLICT",
                "a release manifest requires at least one item",
            ));
        }
        let mut items = Vec::new();
        for raw in raw_items {
            let Some(item) = raw.as_str().and_then(|text| serde_json::from_str::<Value>(text).ok())
            else {
                return Err(Self::structured_error(
                    "CONFLICT",
                    "release item is not valid JSON",
                ));
            };
            let Some(object) = item.as_object() else {
                return Err(Self::structured_error(
                    "CONFLICT",
                    "each release item must be a JSON object",
                ));
            };
            if object.get("item_type").and_then(Value::as_str) != Some("content_version") {
                return Err(Self::structured_error(
                    "CONFLICT",
                    "release item item_type must be 'content_version'",
                ));
            }
            for key in ["subject_uuid", "subject_hash", "exact_version"] {
                let Some(value) = object.get(key).and_then(Value::as_str) else {
                    return Err(Self::structured_error(
                        "CONFLICT",
                        format!(
                            "release item is missing its exact-version binding {key:?}"
                        ),
                    ));
                };
                if key == "subject_hash" && !Self::is_64_hex(value) {
                    return Err(Self::structured_error(
                        "CONFLICT",
                        "release item subject_hash must be a 64-character hex content hash",
                    ));
                }
                if value.trim().is_empty() {
                    return Err(Self::structured_error(
                        "CONFLICT",
                        format!("release item binding {key:?} must not be empty"),
                    ));
                }
            }
            items.push(item);
        }
        Ok(items)
    }

    fn op_freeze_release_manifest(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let site_uuid = string_arg(variables, "siteUuid");
        let target_uuid = string_arg(variables, "targetUuid");
        let title = string_arg(variables, "title");
        let raw_items = variables
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if site_uuid != self.config.site_uuid {
            return Ok(Self::error_envelope(
                "freezeReleaseManifest",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    format!("site {site_uuid:?} does not exist in this tenant partition"),
                ),
            ));
        }
        let items = match Self::parse_release_items(raw_items) {
            Ok(items) => items,
            Err(error) => return Ok(Self::error_envelope("freezeReleaseManifest", error)),
        };
        let manifest_hash = Self::manifest_hash_for(&site_uuid, &target_uuid, &title, &items);
        let mut release = self.release.lock().expect("release store");
        if let Some(existing_uuid) = release.manifest_by_hash.get(&manifest_hash).cloned() {
            let manifest = release.manifests.get(&existing_uuid).expect("indexed");
            return Ok(serde_json::json!({
                "freezeReleaseManifest": {
                    "releaseManifest": Self::release_manifest_value(manifest),
                    "replayed": true,
                }
            }));
        }
        let manifest_uuid = format!("man-{:016x}", self.tick());
        let manifest = SimReleaseManifest {
            manifest_uuid: manifest_uuid.clone(),
            site_uuid: site_uuid.clone(),
            target_uuid: target_uuid.clone(),
            title,
            manifest_hash: manifest_hash.clone(),
            frozen_by: "sim-actor".to_string(),
            item_count: items.len() as i64,
            revision: 1,
            ordinal: self.tick(),
        };
        let mut release_items = Vec::new();
        for (index, item) in items.iter().enumerate() {
            release_items.push(SimReleaseItem {
                item_uuid: format!("rit-{:016x}", self.tick()),
                manifest_uuid: manifest_uuid.clone(),
                item_index: index as i64,
                item_type: item.get("item_type").and_then(Value::as_str).unwrap_or("").to_string(),
                subject_uuid: item.get("subject_uuid").and_then(Value::as_str).unwrap_or("").to_string(),
                subject_hash: item.get("subject_hash").and_then(Value::as_str).unwrap_or("").to_string(),
                exact_version: item.get("exact_version").and_then(Value::as_str).unwrap_or("").to_string(),
                ordinal: self.tick(),
            });
        }
        // The v0.3 decision surface is the only approval path: freeze
        // submits the pending release_manifest_review request bound to
        // the exact manifest hash.
        let request = SimDecisionRequest {
            request_uuid: format!("req-{:016x}", self.tick()),
            site_uuid: site_uuid.clone(),
            subject_type: "release_manifest".to_string(),
            subject_uuid: manifest_uuid.clone(),
            subject_hash: manifest_hash.clone(),
            request_type: "release_manifest_review".to_string(),
            requested_by: "sim-actor".to_string(),
            status: "pending".to_string(),
            resolved_decision_uuid: None,
            revision: 1,
            ordinal: self.tick(),
        };
        let mut store = self.content.lock().expect("content store");
        store
            .requests
            .insert(request.request_uuid.clone(), request.clone());
        store
            .pending_request_by_subject
            .insert(manifest_uuid.clone(), request.request_uuid.clone());
        drop(store);
        release
            .manifests
            .insert(manifest_uuid.clone(), manifest.clone());
        release
            .manifest_by_hash
            .insert(manifest_hash, manifest_uuid.clone());
        release.items.insert(manifest_uuid.clone(), release_items);
        Ok(serde_json::json!({
            "freezeReleaseManifest": {
                "releaseManifest": Self::release_manifest_value(&manifest),
                "replayed": false,
            }
        }))
    }

    fn op_begin_deploy_run(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let manifest_uuid = string_arg(variables, "manifestUuid");
        let expected_hash = string_arg(variables, "expectedManifestHash");
        let mut release = self.release.lock().expect("release store");
        let Some(manifest) = release.manifests.get(&manifest_uuid).cloned() else {
            return Ok(Self::error_envelope(
                "beginDeployRun",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    "release manifest does not exist in this tenant partition",
                ),
            ));
        };
        if expected_hash != manifest.manifest_hash {
            return Ok(Self::error_envelope(
                "beginDeployRun",
                Self::structured_error(
                    "STALE_SUBJECT",
                    "expected_manifest_hash does not match the frozen manifest content hash; the caller is acting on a stale subject",
                ),
            ));
        }
        let approved = {
            let store = self.content.lock().expect("content store");
            store
                .approval_by_subject
                .get(&format!("release_manifest#{}", manifest.manifest_hash))
                .map(|action| action.as_str().to_string())
        };
        if approved.as_deref() != Some("approve") {
            return Ok(Self::error_envelope(
                "beginDeployRun",
                Self::structured_error(
                    "FORBIDDEN",
                    "no recorded human decision approves the exact manifest hash; decide the manifest's pending release request through recordContentDecision before deploying",
                ),
            ));
        }
        if let Some(existing_uuid) = release.run_by_manifest.get(&manifest_uuid).cloned() {
            let run = release.deploy_runs.get(&existing_uuid).expect("indexed");
            return Ok(serde_json::json!({
                "beginDeployRun": {
                    "deployRun": Self::deploy_run_value(run, None),
                    "replayed": true,
                }
            }));
        }
        let fence_token = format!("fence-{:016x}{:016x}", self.tick(), self.tick() + 1);
        let run = SimDeployRun {
            deploy_run_uuid: format!("dep-{:016x}", self.tick()),
            manifest_uuid: manifest_uuid.clone(),
            site_uuid: manifest.site_uuid.clone(),
            target_uuid: manifest.target_uuid.clone(),
            manifest_hash: manifest.manifest_hash.clone(),
            status: "running".to_string(),
            outcome: None,
            evidence: None,
            fence_token_hash: Self::fence_token_hash(&fence_token),
            lease_seconds: 600,
            lease_expires_ordinal: self.tick() + self.lease_ordinal_span(),
            started_by: "sim-actor".to_string(),
            started_ordinal: self.tick(),
            completed_ordinal: None,
            revision: 1,
            created_ordinal: self.tick(),
        };
        release
            .run_by_manifest
            .insert(manifest_uuid, run.deploy_run_uuid.clone());
        release
            .deploy_runs
            .insert(run.deploy_run_uuid.clone(), run.clone());
        // The plaintext token leaves exactly once, in this response.
        Ok(serde_json::json!({
            "beginDeployRun": {
                "deployRun": Self::deploy_run_value(&run, Some(&fence_token)),
                "replayed": false,
            }
        }))
    }

    /// Lease span in the twin's 10-second clock ordinals (600 s).
    fn lease_ordinal_span(&self) -> u64 {
        60
    }

    fn lease_expired(&self, run: &SimDeployRun) -> bool {
        self.faults.lock().expect("faults").expire_leases
            || self.clock_now() > run.lease_expires_ordinal
    }

    fn clock_now(&self) -> u64 {
        self.clock.load(Ordering::SeqCst)
    }

    fn op_renew_deploy_lease(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let deploy_run_uuid = string_arg(variables, "deployRunUuid");
        let fence_token = string_arg(variables, "fenceToken");
        let mut release = self.release.lock().expect("release store");
        let Some(run) = release.deploy_runs.get_mut(&deploy_run_uuid) else {
            return Ok(Self::error_envelope(
                "renewDeployLease",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    "deploy run does not exist in this tenant partition",
                ),
            ));
        };
        if run.fence_token_hash != Self::fence_token_hash(&fence_token) {
            return Ok(Self::error_envelope(
                "renewDeployLease",
                Self::structured_error(
                    "FORBIDDEN",
                    "the presented fence token does not match the current deploy claim; the caller is not the fenced worker",
                ),
            ));
        }
        if run.status != "running" && run.status != "pending_reconciliation" {
            return Ok(Self::error_envelope(
                "renewDeployLease",
                Self::structured_error(
                    "INVALID_TRANSITION",
                    format!("deploy run is {}; no lease is renewable on a terminal run", run.status),
                ),
            ));
        }
        run.lease_expires_ordinal = self.clock_now() + self.lease_ordinal_span();
        run.revision += 1;
        Ok(serde_json::json!({
            "renewDeployLease": {
                "deployRun": Self::deploy_run_value(run, None),
            }
        }))
    }

    fn op_complete_deploy_run(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let deploy_run_uuid = string_arg(variables, "deployRunUuid");
        let fence_token = string_arg(variables, "fenceToken");
        let outcome = string_arg(variables, "outcome");
        let evidence = json_scalar_arg(variables, "evidence").filter(|v| !v.is_null());
        if outcome != "completed" && outcome != "failed" && outcome != "unknown" {
            return Ok(Self::error_envelope(
                "completeDeployRun",
                Self::structured_error(
                    "CONFLICT",
                    "outcome must be one of ('completed', 'failed', 'unknown')",
                ),
            ));
        }
        let mut release = self.release.lock().expect("release store");
        let Some(run) = release.deploy_runs.get_mut(&deploy_run_uuid) else {
            return Ok(Self::error_envelope(
                "completeDeployRun",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    "deploy run does not exist in this tenant partition",
                ),
            ));
        };
        if run.fence_token_hash != Self::fence_token_hash(&fence_token) {
            return Ok(Self::error_envelope(
                "completeDeployRun",
                Self::structured_error(
                    "FORBIDDEN",
                    "the presented fence token does not match the current deploy claim; the caller is not the fenced worker",
                ),
            ));
        }
        if run.status == "completed" || run.status == "failed" {
            let recorded = run.outcome.clone().unwrap_or_default();
            if recorded == outcome {
                return Ok(serde_json::json!({
                    "completeDeployRun": {
                        "deployRun": Self::deploy_run_value(run, None),
                    }
                }));
            }
            return Ok(Self::error_envelope(
                "completeDeployRun",
                Self::structured_error(
                    "CONFLICT",
                    format!("deploy run already completed with outcome {recorded}; {outcome:?} conflicts"),
                ),
            ));
        }
        if run.status == "pending_reconciliation" {
            return Ok(Self::error_envelope(
                "completeDeployRun",
                Self::structured_error(
                    "CONFLICT",
                    "deploy run is pending reconciliation; completing it requires the reconciliation path, not another fenced attempt",
                ),
            ));
        }
        let expired = self.lease_expired(run);
        let provided = evidence.is_some();
        let mut merged = evidence.unwrap_or(Value::Object(serde_json::Map::new()));
        let parked = outcome == "unknown" || expired;
        if parked {
            // Plan §7: lease expiry alone does not prove the write
            // failed. The run parks in pending_reconciliation; no
            // fenced path ever auto-marks it failed.
            run.status = "pending_reconciliation".to_string();
            run.outcome = None;
            if outcome != "unknown" {
                merged["claimed_outcome"] = Value::String(outcome.clone());
            }
            if expired {
                merged["lease_expired"] = Value::Bool(true);
            }
            run.evidence = Some(merged);
        } else {
            run.status = outcome.clone();
            run.outcome = Some(outcome.clone());
            run.completed_ordinal = Some(self.tick());
            run.evidence = if provided { Some(merged) } else { None };
        }
        run.revision += 1;
        Ok(serde_json::json!({
            "completeDeployRun": {
                "deployRun": Self::deploy_run_value(run, None),
            }
        }))
    }

    fn op_append_provider_observation(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let deploy_run_uuid = string_arg(variables, "deployRunUuid");
        let fence_token = string_arg(variables, "fenceToken");
        let observation = string_arg(variables, "observation");
        let signature = string_arg(variables, "signature");
        let mut release = self.release.lock().expect("release store");
        let Some(run) = release.deploy_runs.get(&deploy_run_uuid) else {
            return Ok(Self::error_envelope(
                "appendProviderDeployment",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    "deploy run does not exist in this tenant partition",
                ),
            ));
        };
        if run.fence_token_hash != Self::fence_token_hash(&fence_token) {
            return Ok(Self::error_envelope(
                "appendProviderDeployment",
                Self::structured_error(
                    "FORBIDDEN",
                    "the presented fence token does not match the current deploy claim; the caller is not the fenced worker",
                ),
            ));
        }
        if run.status == "completed" || run.status == "failed" {
            return Ok(Self::error_envelope(
                "appendProviderDeployment",
                Self::structured_error(
                    "INVALID_TRANSITION",
                    format!("deploy run is {}; no further observations attach to a terminal run", run.status),
                ),
            ));
        }
        let expected = Self::provider_observation_hmac(SIM_TENANT_SECRET, &observation);
        if expected != signature.trim().to_lowercase() {
            return Ok(Self::error_envelope(
                "appendProviderDeployment",
                Self::structured_error(
                    "FORBIDDEN",
                    "provider observation signature does not verify against the tenant HMAC secret reference; the callback is refused, never stored",
                ),
            ));
        }
        let parsed_observation: Value = serde_json::from_str(&observation).unwrap_or(Value::Null);
        let observation_hash = content_hash(&parsed_observation);
        if let Some(existing_uuid) = release.observation_by_hash.get(&observation_hash).cloned() {
            let existing = release.observations.get(&existing_uuid).expect("indexed");
            return Ok(serde_json::json!({
                "appendProviderDeployment": {
                    "providerDeployment": Self::provider_observation_value(existing),
                    "replayed": true,
                }
            }));
        }
        let row = SimProviderObservation {
            provider_uuid: format!("prd-{:016x}", self.tick()),
            deploy_run_uuid,
            observation_hash,
            observation,
            signature,
            revision: 1,
            ordinal: self.tick(),
        };
        release
            .observation_by_hash
            .insert(row.observation_hash.clone(), row.provider_uuid.clone());
        release
            .observations
            .insert(row.provider_uuid.clone(), row.clone());
        Ok(serde_json::json!({
            "appendProviderDeployment": {
                "providerDeployment": Self::provider_observation_value(&row),
                "replayed": false,
            }
        }))
    }

    fn op_query_release_manifest(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let manifest_uuid = string_arg(variables, "manifestUuid");
        let release = self.release.lock().expect("release store");
        let value = release
            .manifests
            .get(&manifest_uuid)
            .map(Self::release_manifest_value);
        // SDL shape: the manifest type comes back directly; an unknown
        // uuid is a raised miss (HTTP-level errors, no data key).
        Ok(value.ok_or(GatewayFailure::BadEnvelope)?)
    }

    fn op_query_release_manifest_list(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let status = variables.get("status").and_then(Value::as_str);
        let (limit, page, total, items) = {
            let release = self.release.lock().expect("release store");
            let items: Vec<Value> = release
                .manifests
                .values()
                // The twin freezes manifests only into `frozen`; the
                // engine's list filter passes the status spelling
                // through unchanged.
                .filter(|_manifest| status.map_or(true, |s| s == "frozen"))
                .map(Self::release_manifest_value)
                .collect();
            Self::paginate(
                items,
                Self::opt_i64(variables, "pageNumber"),
                Self::opt_i64(variables, "limit"),
            )
        };
        Ok(serde_json::json!({
            "releaseManifestList": {
                "pageSize": limit,
                "pageNumber": page,
                "total": total,
                "releaseManifestList": items,
            }
        }))
    }

    fn op_query_release_items(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let manifest_uuid = string_arg(variables, "manifestUuid");
        let (limit, page, total, items) = {
            let release = self.release.lock().expect("release store");
            let items: Vec<Value> = release
                .items
                .get(&manifest_uuid)
                .map(|items| {
                    items
                        .iter()
                        .map(Self::release_item_value)
                        .collect()
                })
                .unwrap_or_default();
            Self::paginate(
                items,
                Self::opt_i64(variables, "pageNumber"),
                Self::opt_i64(variables, "limit"),
            )
        };
        Ok(serde_json::json!({
            "releaseItemsByManifest": {
                "pageSize": limit,
                "pageNumber": page,
                "total": total,
                "releaseItemList": items,
            }
        }))
    }

    fn op_query_deploy_runs(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let manifest_uuid = string_arg(variables, "manifestUuid");
        let (limit, page, total, items) = {
            let release = self.release.lock().expect("release store");
            let items: Vec<Value> = release
                .deploy_runs
                .values()
                .filter(|run| run.manifest_uuid == manifest_uuid)
                .map(|run| Self::deploy_run_value(run, None))
                .collect();
            Self::paginate(
                items,
                Self::opt_i64(variables, "pageNumber"),
                Self::opt_i64(variables, "limit"),
            )
        };
        Ok(serde_json::json!({
            "deployRunsByManifest": {
                "pageSize": limit,
                "pageNumber": page,
                "total": total,
                "deployRunList": items,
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
    /// The evidence bound to one recorded insight (test/demo
    /// introspection only; the metrics and geo uuids are stored
    /// verbatim with the insight row).
    pub fn insight_evidence(
        &self,
        insight_uuid: &str,
    ) -> Option<(Vec<String>, Vec<String>)> {
        let store = self.improvement.lock().expect("improvement store");
        store
            .insights
            .get(insight_uuid)
            .map(|insight| {
                (
                    insight.metrics_snapshot_uuids.clone(),
                    insight.geo_observation_uuids.clone(),
                )
            })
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

    fn social_draft_value(draft: &SimSocialDraft) -> Value {
        serde_json::json!({
            "partitionKey": SIM_PARTITION,
            "draftUuid": draft.draft_uuid,
            "siteUuid": draft.site_uuid,
            "tenantUuid": draft.tenant_uuid,
            "platform": draft.platform,
            "body": draft.body,
            "mediaRefs": draft.media_refs,
            "linkMetadata": draft.link_metadata,
            "status": draft.status,
            "revision": draft.revision,
            "createdBy": "sim-actor",
            "createdAt": iso_from_ordinal(draft.ordinal),
            "updatedBy": "sim-actor",
            "updatedAt": iso_from_ordinal(draft.ordinal),
        })
    }

    fn social_version_value(version: &SimSocialVersion) -> Value {
        serde_json::json!({
            "partitionKey": SIM_PARTITION,
            "versionUuid": version.version_uuid,
            "draftUuid": version.draft_uuid,
            "siteUuid": version.site_uuid,
            "tenantUuid": "tenant-offline-1",
            "platform": version.platform,
            "body": version.body,
            "mediaRefs": version.media_refs,
            "linkMetadata": version.link_metadata,
            "postHash": version.post_hash,
            "revision": version.revision,
            "createdBy": "sim-actor",
            "createdAt": iso_from_ordinal(version.ordinal),
            "updatedBy": "sim-actor",
            "updatedAt": iso_from_ordinal(version.ordinal),
        })
    }

    fn social_account_value(account: &SimSocialAccount) -> Value {
        serde_json::json!({
            "partitionKey": SIM_PARTITION,
            "connectionUuid": account.connection_uuid,
            "siteUuid": account.site_uuid,
            "tenantUuid": "tenant-offline-1",
            "platform": account.platform,
            "accountHandle": account.account_handle,
            "credentialRef": account.credential_ref,
            "status": account.status,
            "linkedBy": "sim-person",
            "revision": account.revision,
            "createdBy": "sim-person",
            "createdAt": iso_from_ordinal(account.ordinal),
            "updatedBy": "sim-person",
            "updatedAt": iso_from_ordinal(account.ordinal),
        })
    }

    /// The stored publication row; the plaintext fence token exists
    /// only in the begin response (engine `begin_publication` ships
    /// it once and stores just its hash).
    fn social_publication_value(
        publication: &SimSocialPublication,
        fence_token: Option<&str>,
    ) -> Value {
        serde_json::json!({
            "partitionKey": SIM_PARTITION,
            "publicationUuid": publication.publication_uuid,
            "versionUuid": publication.version_uuid,
            "draftUuid": publication.draft_uuid,
            "siteUuid": publication.site_uuid,
            "destination": publication.destination,
            "platform": publication.platform,
            "postHash": publication.post_hash,
            "status": publication.status,
            "outcome": publication.outcome,
            "providerRefs": publication.provider_refs,
            "observationEvidence": publication.observation_evidence,
            "fenceToken": fence_token,
            "fenceTokenHash": publication.fence_token_hash,
            "reconciliation": publication.reconciliation,
            "leaseSeconds": publication.lease_seconds,
            "startedBy": "sim-actor",
            "revision": publication.revision,
            "createdBy": "sim-actor",
            "createdAt": iso_from_ordinal(publication.ordinal),
            "updatedBy": "sim-actor",
            "updatedAt": iso_from_ordinal(publication.ordinal),
        })
    }
    /// A destination names its platform, optionally followed by an
    /// account handle (`platform` or `platform:handle`; engine
    /// `social._parse_destination`). The error value is the
    /// structured payload for `error_envelope`.
    fn parse_destination(destination: &str) -> Result<(String, Option<String>), Value> {
        let text = destination.trim();
        if text.is_empty() {
            return Err(Self::structured_error(
                "CONFLICT",
                "destination is required on a social publication",
            ));
        }
        let (platform, handle) = match text.split_once(':') {
            Some((platform, handle)) => (
                platform.trim().to_lowercase(),
                Some(handle.trim()).map(str::to_string),
            ),
            None => (text.to_lowercase(), None),
        };
        if !SOCIAL_PLATFORMS.contains(&platform.as_str()) {
            return Err(Self::structured_error(
                "CONFLICT",
                format!("destination platform must be one of {SOCIAL_PLATFORMS:?}; got {platform:?}"),
            ));
        }
        Ok((platform, handle))
    }

    fn op_create_social_post_draft(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let platform = string_arg(variables, "platform").trim().to_lowercase();
        if !SOCIAL_PLATFORMS.contains(&platform.as_str()) {
            return Ok(Self::error_envelope(
                "createSocialPostDraft",
                Self::structured_error(
                    "CONFLICT",
                    format!("platform must be one of {SOCIAL_PLATFORMS:?}; got {platform:?}"),
                ),
            ));
        }
        let body = string_arg(variables, "body");
        if body.trim().is_empty() {
            return Ok(Self::error_envelope(
                "createSocialPostDraft",
                Self::structured_error(
                    "CONFLICT",
                    "a social post draft requires a non-empty body",
                ),
            ));
        }
        let media_refs = Self::opt_string_list(variables, "mediaRefs");
        let mut store = self.social.lock().expect("social store");
        let draft = SimSocialDraft {
            draft_uuid: format!("sdraft-{:016x}", self.tick()),
            site_uuid: string_arg(variables, "siteUuid"),
            tenant_uuid: "tenant-offline-1".to_string(),
            platform,
            body,
            media_refs,
            link_metadata: variables.get("linkMetadata").cloned().filter(|v| !v.is_null()),
            status: "draft".to_string(),
            revision: 1,
            ordinal: self.tick(),
        };
        store.drafts.insert(draft.draft_uuid.clone(), draft.clone());
        Ok(serde_json::json!({
            "createSocialPostDraft": {
                "socialPostDraft": Self::social_draft_value(&draft),
            }
        }))
    }

    fn op_freeze_social_post_version(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let draft_uuid = string_arg(variables, "draftUuid");
        let mut store = self.social.lock().expect("social store");
        let Some(draft) = store.drafts.get(&draft_uuid).cloned() else {
            return Ok(Self::error_envelope(
                "freezeSocialPostVersion",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    format!("social post draft {draft_uuid:?} does not exist in this tenant partition"),
                ),
            ));
        };
        if let Some(expected) = Self::opt_i64(variables, "expectedDraftRevision") {
            if expected != draft.revision {
                return Ok(Self::error_envelope(
                    "freezeSocialPostVersion",
                    Self::structured_error(
                        "STALE_SUBJECT",
                        format!(
                            "the draft changed since it was read (expected revision {expected}, found {}); the caller is acting on a stale subject",
                            draft.revision
                        ),
                    ),
                ));
            }
        }
        if !SOCIAL_PLATFORMS.contains(&draft.platform.as_str()) {
            return Ok(Self::error_envelope(
                "freezeSocialPostVersion",
                Self::structured_error(
                    "CONFLICT",
                    format!("draft platform must be one of {SOCIAL_PLATFORMS:?}; got {:?}", draft.platform),
                ),
            ));
        }
        let post_hash =
            social_post_hash(&draft.platform, &draft.body, &draft.media_refs, draft.link_metadata.as_ref());
        let dedupe_key = format!("{}#{}", draft.draft_uuid, post_hash);
        if let Some(existing_uuid) = store.version_by_draft_hash.get(&dedupe_key).cloned() {
            let existing = store.versions.get(&existing_uuid).expect("indexed");
            return Ok(serde_json::json!({
                "freezeSocialPostVersion": {
                    "socialPostVersion": Self::social_version_value(existing),
                    "replayed": true,
                }
            }));
        }
        let version = SimSocialVersion {
            version_uuid: format!("sver-{:016x}", self.tick()),
            draft_uuid: draft.draft_uuid.clone(),
            site_uuid: draft.site_uuid.clone(),
            platform: draft.platform.clone(),
            body: draft.body.clone(),
            media_refs: draft.media_refs.clone(),
            link_metadata: draft.link_metadata.clone(),
            post_hash,
            revision: 0,
            ordinal: self.tick(),
        };
        store
            .version_by_draft_hash
            .insert(dedupe_key, version.version_uuid.clone());
        store.versions.insert(version.version_uuid.clone(), version.clone());
        // Freezing submits the pending human review request bound to
        // the exact post hash (engine `freeze_version`); the agent
        // never records the decision itself.
        {
            let mut content = self.content.lock().expect("content store");
            let request = SimDecisionRequest {
                request_uuid: format!("req-{:016x}", self.tick()),
                site_uuid: draft.site_uuid.clone(),
                subject_type: "social_post_version".to_string(),
                subject_uuid: version.version_uuid.clone(),
                subject_hash: version.post_hash.clone(),
                request_type: "social_post_review".to_string(),
                requested_by: "sim-actor".to_string(),
                status: "pending".to_string(),
                resolved_decision_uuid: None,
                revision: 1,
                ordinal: self.tick(),
            };
            content
                .requests
                .insert(request.request_uuid.clone(), request.clone());
            content
                .pending_request_by_subject
                .insert(version.version_uuid.clone(), request.request_uuid.clone());
        }
        Ok(serde_json::json!({
            "freezeSocialPostVersion": {
                "socialPostVersion": Self::social_version_value(&version),
                "replayed": false,
            }
        }))
    }

    fn op_begin_social_publication(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let version_uuid = string_arg(variables, "versionUuid");
        let destination_raw = string_arg(variables, "destination");
        let expected = string_arg(variables, "expectedPostHash");
        let mut store = self.social.lock().expect("social store");
        let Some(version) = store.versions.get(&version_uuid).cloned() else {
            return Ok(Self::error_envelope(
                "beginSocialPublication",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    format!("social post version {version_uuid:?} does not exist in this tenant partition"),
                ),
            ));
        };
        if expected != version.post_hash {
            return Ok(Self::error_envelope(
                "beginSocialPublication",
                Self::structured_error(
                    "STALE_SUBJECT",
                    "expected_post_hash does not match the frozen post content hash; the caller is acting on a stale subject (a draft edit freezes to a different hash and voids prior authorization)",
                ),
            ));
        }
        let (platform, handle) = match Self::parse_destination(&destination_raw) {
            Ok(parsed) => parsed,
            Err(failure) => {
                return Ok(Self::error_envelope("beginSocialPublication", failure));
            }
        };
        if platform != version.platform {
            let connected = handle.as_deref().map_or(false, |account_handle| {
                store.accounts.values().any(|account| {
                    account.platform == platform && account.account_handle == account_handle
                })
            });
            if !connected {
                return Ok(Self::error_envelope(
                    "beginSocialPublication",
                    Self::structured_error(
                        "CONFLICT",
                        format!(
                            "destination platform {platform:?} does not match the version platform {:?} and does not name an account connected in this tenant partition",
                            version.platform
                        ),
                    ),
                ));
            }
        }
        // The gate the agent may assume but never satisfy itself: a
        // recorded human approve decision matching the exact post
        // hash AND this destination (engine `require_approved_decision`).
        if store
            .approvals
            .get(&(version_uuid.clone(), version.post_hash.clone(), destination_raw.clone()))
            .map(String::as_str)
            != Some("approve")
        {
            return Ok(Self::error_envelope(
                "beginSocialPublication",
                Self::structured_error(
                    "FORBIDDEN",
                    "no recorded human decision approves the exact post hash for this destination; request review through requestContentReview (subject_type social_post_version) and decide the pending request through recordContentDecision binding the exact destination",
                ),
            ));
        }
        // One independent claim per destination (E-SOC-01): a retry
        // of the same (version, destination) replays; another
        // destination mints its own row and fence token.
        let index_key = format!("{}#{}", version_uuid, destination_raw);
        if let Some(existing_uuid) = store.publication_by_version_destination.get(&index_key).cloned() {
            let existing = store.publications.get(&existing_uuid).expect("indexed");
            return Ok(serde_json::json!({
                "beginSocialPublication": {
                    "socialPublication": Self::social_publication_value(existing, None),
                    "replayed": true,
                }
            }));
        }
        let fence_token = format!("fence-{:016x}{:016x}", self.tick(), self.tick() + 1);
        let publication = SimSocialPublication {
            publication_uuid: format!("spub-{:016x}", self.tick()),
            version_uuid: version.version_uuid.clone(),
            draft_uuid: version.draft_uuid.clone(),
            site_uuid: version.site_uuid.clone(),
            destination: destination_raw.clone(),
            platform: version.platform.clone(),
            post_hash: version.post_hash.clone(),
            status: "running".to_string(),
            outcome: None,
            provider_refs: Vec::new(),
            observation_evidence: None,
            fence_token_hash: Self::fence_token_hash(&fence_token),
            lease_seconds: SOCIAL_LEASE_SECONDS,
            reconciliation: None,
            revision: 0,
            ordinal: self.tick(),
        };
        store
            .publication_by_version_destination
            .insert(index_key, publication.publication_uuid.clone());
        store
            .publications
            .insert(publication.publication_uuid.clone(), publication.clone());
        Ok(serde_json::json!({
            "beginSocialPublication": {
                "socialPublication": Self::social_publication_value(&publication, Some(&fence_token)),
                "replayed": false,
            }
        }))
    }

    fn op_record_social_observation(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let publication_uuid = string_arg(variables, "publicationUuid");
        let fence_token = string_arg(variables, "fenceToken");
        let result = string_arg(variables, "result").trim().to_string();
        let provider_refs = Self::opt_string_list(variables, "providerRefs");
        if !SOCIAL_PUBLICATION_RESULTS.contains(&result.as_str()) {
            return Ok(Self::error_envelope(
                "recordSocialPublicationObservation",
                Self::structured_error(
                    "CONFLICT",
                    format!("result must be one of {SOCIAL_PUBLICATION_RESULTS:?}; got {result:?}"),
                ),
            ));
        }
        let observation = json_scalar_arg(variables, "observation").unwrap_or(Value::Null);
        let mut store = self.social.lock().expect("social store");
        let observation_hash = crate::config::content_hash(&observation);
        // The engine order at this boundary: require the row, verify
        // the fence, then replay on an identical observation hash
        // (before any status transition gate).
        let Some(publication) = store.publications.get(&publication_uuid) else {
            return Ok(Self::error_envelope(
                "recordSocialPublicationObservation",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    format!("social publication {publication_uuid:?} does not exist in this tenant partition"),
                ),
            ));
        };
        if publication.fence_token_hash != Self::fence_token_hash(&fence_token) {
            return Ok(Self::error_envelope(
                "recordSocialPublicationObservation",
                Self::structured_error(
                    "FORBIDDEN",
                    "the presented fence token does not match the current publication claim; the caller is not the fenced worker",
                ),
            ));
        }
        if store
            .observations
            .values()
            .any(|stored| {
                stored.get("observationHash").and_then(Value::as_str) == Some(observation_hash.as_str())
            })
        {
            return Ok(serde_json::json!({
                "recordSocialPublicationObservation": {
                    "socialPublication": Self::social_publication_value(publication, None),
                    "replayed": true,
                }
            }));
        }
        let Some(publication) = store.publications.get_mut(&publication_uuid) else {
            return Ok(Self::error_envelope(
                "recordSocialPublicationObservation",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    format!("social publication {publication_uuid:?} does not exist in this tenant partition"),
                ),
            ));
        };
        if publication.status == "posted" || publication.status == "failed" {
            return Ok(Self::error_envelope(
                "recordSocialPublicationObservation",
                Self::structured_error(
                    "INVALID_TRANSITION",
                    format!(
                        "publication {publication_uuid:?} is {}; no further observations attach to a terminal publication",
                        publication.status
                    ),
                ),
            ));
        }
        if publication.status == "pending_reconciliation" {
            return Ok(Self::error_envelope(
                "recordSocialPublicationObservation",
                Self::structured_error(
                    "CONFLICT",
                    format!(
                        "publication {publication_uuid:?} is pending reconciliation; recording another fenced attempt requires the reconciliation path, not a blind retry"
                    ),
                ),
            ));
        }
        // posted demands the durable provider ref (the written proof);
        // unknown parks the publication, it never marks the write
        // failed (E-SOC-01).
        if result == "posted" && provider_refs.is_empty() {
            return Ok(Self::error_envelope(
                "recordSocialPublicationObservation",
                Self::structured_error(
                    "CONFLICT",
                    "a posted publication verdict requires at least one durable provider reference (the proof it was written)",
                ),
            ));
        }
        publication.revision += 1;
        match result.as_str() {
            "posted" => {
                publication.status = "posted".to_string();
                publication.outcome = Some("posted".to_string());
                publication.provider_refs = {
                    let merged: std::collections::BTreeSet<String> = publication
                        .provider_refs
                        .iter()
                        .cloned()
                        .chain(provider_refs.iter().cloned())
                        .collect();
                    merged.into_iter().collect()
                };
            }
            "failed" => {
                publication.status = "failed".to_string();
                publication.outcome = Some("failed".to_string());
                publication.observation_evidence = Some(observation.clone());
            }
            _ => {
                // Not a failure: the write's fate is genuinely
                // unresolved; park with the evidence stored verbatim.
                publication.status = "pending_reconciliation".to_string();
                publication.outcome = None;
                publication.observation_evidence = Some(observation.clone());
            }
        }
        let updated = Self::social_publication_value(publication, None);
        store.observations.insert(
            format!("sobs-{:016x}", self.tick()),
            serde_json::json!({
                "observationHash": observation_hash,
                "result": result,
                "providerRefs": provider_refs,
            }),
        );
        Ok(serde_json::json!({
            "recordSocialPublicationObservation": {
                "socialPublication": updated,
                "replayed": false,
            }
        }))
    }

    fn op_reconcile_social_publication(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let publication_uuid = string_arg(variables, "publicationUuid");
        let fence_token = string_arg(variables, "fenceToken");
        let finding = string_arg(variables, "finding").trim().to_string();
        let provider_refs = Self::opt_string_list(variables, "providerRefs");
        if !SOCIAL_RECONCILIATION_FINDINGS.contains(&finding.as_str()) {
            return Ok(Self::error_envelope(
                "reconcileSocialPublication",
                Self::structured_error(
                    "CONFLICT",
                    format!("finding must be one of {SOCIAL_RECONCILIATION_FINDINGS:?}; got {finding:?}"),
                ),
            ));
        }
        let evidence = json_scalar_arg(variables, "evidence").filter(|value| !value.is_null());
        let mut store = self.social.lock().expect("social store");
        let Some(publication) = store.publications.get_mut(&publication_uuid) else {
            return Ok(Self::error_envelope(
                "reconcileSocialPublication",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    format!("social publication {publication_uuid:?} does not exist in this tenant partition"),
                ),
            ));
        };
        if publication.fence_token_hash != Self::fence_token_hash(&fence_token) {
            return Ok(Self::error_envelope(
                "reconcileSocialPublication",
                Self::structured_error(
                    "FORBIDDEN",
                    "the presented fence token does not match the current publication claim; the caller is not the fenced worker",
                ),
            ));
        }
        if publication.status != "pending_reconciliation" {
            return Ok(Self::error_envelope(
                "reconcileSocialPublication",
                Self::structured_error(
                    "CONFLICT",
                    format!(
                        "publication {publication_uuid:?} is {}; reconciliation applies to pending_reconciliation publications only",
                        publication.status
                    ),
                ),
            ));
        }
        if finding == "posted" {
            if provider_refs.is_empty() {
                return Ok(Self::error_envelope(
                    "reconcileSocialPublication",
                    Self::structured_error(
                        "CONFLICT",
                        "a posted reconciliation finding requires at least one durable provider reference",
                    ),
                ));
            }
            publication.status = "posted".to_string();
            publication.outcome = Some("posted".to_string());
            publication.provider_refs = {
                let merged: std::collections::BTreeSet<String> = publication
                    .provider_refs
                    .iter()
                    .cloned()
                    .chain(provider_refs.iter().cloned())
                    .collect();
                merged.into_iter().collect()
            };
            publication.reconciliation = Some(serde_json::json!({
                "finding": finding,
                "providerRefs": provider_refs,
                "evidence": evidence,
                "reconciledBy": "sim-actor",
                "complete": true,
            }));
        } else {
            // not-found cannot prove absence, and still-ambiguous is
            // ambiguity: record the finding as evidence and KEEP the
            // publication parked (plan §9, never a silent retry).
            publication.reconciliation = Some(serde_json::json!({
                "finding": finding,
                "providerRefs": provider_refs,
                "evidence": evidence,
                "reconciledBy": "sim-actor",
                "complete": false,
            }));
        }
        publication.revision += 1;
        Ok(serde_json::json!({
            "reconcileSocialPublication": {
                "socialPublication": Self::social_publication_value(publication, None),
            }
        }))
    }

    /// Person-only provisioning surface: the twin serves the agent
    /// runtime, so the engine's first guard (person principal) always
    /// rejects; the agent surface carries no client method either.
    fn op_social_link_guard(&self) -> Result<Value, GatewayFailure> {
        Ok(Self::error_envelope(
            "linkSocialAccount",
            Self::structured_error(
                "FORBIDDEN",
                "linkSocialAccount is a person-only provisioning surface; agent principals cannot bind social accounts",
            ),
        ))
    }

    fn op_query_social_drafts(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let site_uuid = Self::opt_string_arg(variables, "siteUuid");
        let (limit, page, total, items) = {
            let store = self.social.lock().expect("social store");
            let items: Vec<Value> = store
                .drafts
                .values()
                .filter(|draft| site_uuid.as_deref().map_or(true, |s| draft.site_uuid == s))
                .map(Self::social_draft_value)
                .collect();
            Self::paginate(items, Self::opt_i64(variables, "pageNumber"), Self::opt_i64(variables, "limit"))
        };
        Ok(serde_json::json!({
            "socialPostDraftsBySite": {
                "pageSize": limit,
                "pageNumber": page,
                "total": total,
                "socialPostDraftList": items,
            }
        }))
    }

    fn op_query_social_versions(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let draft_uuid = string_arg(variables, "draftUuid");
        let (limit, page, total, items) = {
            let store = self.social.lock().expect("social store");
            let items: Vec<Value> = store
                .versions
                .values()
                .filter(|version| version.draft_uuid == draft_uuid)
                .map(Self::social_version_value)
                .collect();
            Self::paginate(items, Self::opt_i64(variables, "pageNumber"), Self::opt_i64(variables, "limit"))
        };
        Ok(serde_json::json!({
            "socialPostVersionsByDraft": {
                "pageSize": limit,
                "pageNumber": page,
                "total": total,
                "socialPostVersionList": items,
            }
        }))
    }

    fn op_query_social_publications(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let version_uuid = string_arg(variables, "versionUuid");
        let (limit, page, total, items) = {
            let store = self.social.lock().expect("social store");
            let items: Vec<Value> = store
                .publications
                .values()
                .filter(|publication| publication.version_uuid == version_uuid)
                .map(|publication| Self::social_publication_value(publication, None))
                .collect();
            Self::paginate(items, Self::opt_i64(variables, "pageNumber"), Self::opt_i64(variables, "limit"))
        };
        Ok(serde_json::json!({
            "socialPublicationsByVersion": {
                "pageSize": limit,
                "pageNumber": page,
                "total": total,
                "socialPublicationList": items,
            }
        }))
    }

    fn op_query_social_accounts(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let site_uuid = Self::opt_string_arg(variables, "siteUuid");
        let (limit, page, total, items) = {
            let store = self.social.lock().expect("social store");
            let items: Vec<Value> = store
                .accounts
                .values()
                .filter(|account| site_uuid.as_deref().map_or(true, |s| account.site_uuid == s))
                .map(Self::social_account_value)
                .collect();
            Self::paginate(items, Self::opt_i64(variables, "pageNumber"), Self::opt_i64(variables, "limit"))
        };
        Ok(serde_json::json!({
            "socialAccountsBySite": {
                "pageSize": limit,
                "pageNumber": page,
                "total": total,
                "socialAccountConnectionList": items,
            }
        }))
    }

    // -- locales/measurement twin (contract v0.5, E-ANA-01) ------------

    fn translation_policy_value(policy: &SimTranslationPolicyVersion) -> Value {
        serde_json::json!({
            "partitionKey": SIM_PARTITION,
            "policyUuid": policy.policy_uuid,
            "siteUuid": policy.site_uuid,
            "version": policy.version,
            "requiredLocales": policy.required_locales,
            "optionalLocales": policy.optional_locales,
            "staleAfterHours": policy.stale_after_hours,
            "status": policy.status,
            "supersededByUuid": policy.superseded_by_uuid,
            "requiredLocaleCount": policy.required_locales.len(),
            "optionalLocaleCount": policy.optional_locales.len(),
            "hasRequiredLocales": !policy.required_locales.is_empty(),
            "revision": policy.revision,
        })
    }

    fn artifact_value(artifact: &SimArtifact) -> Value {
        serde_json::json!({
            "partitionKey": SIM_PARTITION,
            "artifactUuid": artifact.artifact_uuid,
            "siteUuid": artifact.site_uuid,
            "kind": artifact.kind,
            "locale": artifact.locale,
            "generatedFromPolicyUuid": artifact.generated_from_policy_uuid,
            "generatedFromContentVersionUuids": artifact.generated_from_content_version_uuids,
            "contentHash": artifact.content_hash,
            "content": artifact.content,
            "revision": 0,
        })
    }

    fn analytics_connection_value(connection: &SimAnalyticsConnection) -> Value {
        serde_json::json!({
            "partitionKey": SIM_PARTITION,
            "connectionUuid": connection.connection_uuid,
            "siteUuid": connection.site_uuid,
            "source": connection.source,
            "propertyRef": connection.property_ref,
            "credentialRef": connection.credential_ref,
            "mappingNotes": connection.mapping_notes,
            "duplicateWindowHours": connection.duplicate_window_hours,
            "status": connection.status,
            "revision": connection.revision,
        })
    }

    fn metrics_snapshot_value(snapshot: &SimMetricsSnapshot) -> Value {
        serde_json::json!({
            "partitionKey": SIM_PARTITION,
            "snapshotUuid": snapshot.snapshot_uuid,
            "siteUuid": snapshot.site_uuid,
            "analyticsConnectionUuid": snapshot.analytics_connection_uuid,
            "source": snapshot.source,
            "windowStart": snapshot.window_start,
            "windowEnd": snapshot.window_end,
            "timezone": snapshot.timezone,
            "data": snapshot.data,
            "complete": snapshot.complete,
            "missingSources": snapshot.missing_sources,
            "snapshotHash": snapshot.snapshot_hash,
            "revision": 0,
        })
    }

    fn artifact_content_key(kind: &str, content: &str) -> String {
        let digest = Sha256::digest(content.as_bytes());
        format!("{}\u{1}{}", kind, bytes_hex(digest.as_slice()))
    }

    fn op_put_translation_policy_version(
        &self,
        variables: &Value,
    ) -> Result<Value, GatewayFailure> {
        let site_uuid = string_arg(variables, "siteUuid").trim().to_string();
        if site_uuid.is_empty() {
            return Ok(Self::error_envelope(
                "putTranslationPolicyVersion",
                Self::structured_error("CONFLICT", "siteUuid must be non-empty"),
            ));
        }
        let required = Self::opt_string_list(variables, "requiredLocales");
        let optional = Self::opt_string_list(variables, "optionalLocales");
        let expected_revision = Self::opt_i64(variables, "expectedRevision");
        let stale_after_hours = Self::opt_i64(variables, "staleAfterHours");
        let mut store = self.locales.lock().expect("locales store");
        if let Some(expected) = expected_revision {
            let stale = store
                .policy_by_site
                .get(&site_uuid)
                .map_or(expected != 0, |current| current.revision != expected);
            if stale {
                return Ok(Self::error_envelope(
                    "putTranslationPolicyVersion",
                    Self::structured_error(
                        "REVISION_CONFLICT",
                        "expectedRevision does not match the current policy pointer",
                    ),
                ));
            }
        }
        let previous = store.policy_by_site.get(&site_uuid).cloned();
        let policy_uuid = format!("tpv-{:016x}", self.tick());
        let revision = previous.as_ref().map_or(1, |current| current.revision + 1);
        let version = previous.as_ref().map_or(1, |current| current.version + 1);
        if let Some(current) = store.policy_by_site.get_mut(&site_uuid) {
            current.status = "superseded".to_string();
            current.superseded_by_uuid = Some(policy_uuid.clone());
        }
        let policy = SimTranslationPolicyVersion {
            policy_uuid: policy_uuid.clone(),
            site_uuid: site_uuid.clone(),
            version,
            required_locales: required,
            optional_locales: optional,
            stale_after_hours,
            status: "active".to_string(),
            superseded_by_uuid: None,
            revision,
        };
        let value = Self::translation_policy_value(&policy);
        store.policy_by_site.insert(site_uuid, policy);
        Ok(serde_json::json!({
            "putTranslationPolicyVersion": {
                "translationPolicyVersion": value,
            }
        }))
    }

    fn op_query_translation_policy(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let site_uuid = string_arg(variables, "siteUuid");
        let value = self
            .locales
            .lock()
            .expect("locales store")
            .policy_by_site
            .get(&site_uuid)
            .map(Self::translation_policy_value);
        Ok(serde_json::json!({ "translationPolicyForSite": value }))
    }

    fn op_put_artifact(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let site_uuid = string_arg(variables, "siteUuid").trim().to_string();
        let kind = string_arg(variables, "kind").trim().to_string();
        let content = string_arg(variables, "content");
        if site_uuid.is_empty() || kind.is_empty() || content.is_empty() {
            return Ok(Self::error_envelope(
                "putArtifact",
                Self::structured_error("CONFLICT", "siteUuid, kind and content must be non-empty"),
            ));
        }
        let locale = Self::opt_string_arg(variables, "locale");
        let generated_from_policy_uuid = Self::opt_string_arg(variables, "generatedFromPolicyUuid");
        let generated_from_content_version_uuids =
            Self::opt_string_list(variables, "generatedFromContentVersionUuids");
        let content_hash = Self::artifact_content_key(&kind, &content);
        let mut store = self.locales.lock().expect("locales store");
        let artifact_key = format!(
            "{site_uuid}\u{1}{}\u{1}{content_hash}",
            locale.clone().unwrap_or_default(),
        );
        if let Some(existing_uuid) = store.artifact_by_key.get(&artifact_key).cloned() {
            let artifact = store.artifacts.get(&existing_uuid).expect("indexed artifact");
            return Ok(serde_json::json!({
                "putArtifact": {
                    "artifact": Self::artifact_value(artifact),
                    "replayed": true,
                }
            }));
        }
        let artifact = SimArtifact {
            artifact_uuid: format!("art-{:016x}", self.tick()),
            site_uuid: site_uuid.clone(),
            kind,
            locale,
            generated_from_policy_uuid,
            generated_from_content_version_uuids,
            content_hash,
            content,
        };
        let value = Self::artifact_value(&artifact);
        store
            .artifact_by_key
            .insert(artifact_key, artifact.artifact_uuid.clone());
        store.artifacts.insert(artifact.artifact_uuid.clone(), artifact);
        Ok(serde_json::json!({
            "putArtifact": { "artifact": value, "replayed": false }
        }))
    }

    fn op_create_analytics_connection(
        &self,
        variables: &Value,
    ) -> Result<Value, GatewayFailure> {
        let site_uuid = string_arg(variables, "siteUuid").trim().to_string();
        let source = string_arg(variables, "source").trim().to_string();
        let property_ref = string_arg(variables, "propertyRef").trim().to_string();
        let credential_ref = string_arg(variables, "credentialRef").trim().to_string();
        if site_uuid.is_empty() || source.is_empty() || property_ref.is_empty() {
            return Ok(Self::error_envelope(
                "createAnalyticsConnection",
                Self::structured_error("CONFLICT", "siteUuid, source and propertyRef must be non-empty"),
            ));
        }
        if credential_ref_is_secret_shaped(&credential_ref) {
            return Ok(Self::error_envelope(
                "createAnalyticsConnection",
                Self::structured_error(
                    "CONFLICT",
                    "credentialRef must be a vault-style reference, not raw credential material",
                ),
            ));
        }
        let mapping_notes = json_scalar_arg(variables, "mappingNotes");
        let duplicate_window_hours = Self::opt_i64(variables, "duplicateWindowHours");
        let mut store = self.locales.lock().expect("locales store");
        let connection_key = format!("{site_uuid}\u{1}{source}\u{1}{property_ref}");
        if let Some(existing_uuid) = store.connection_by_key.get(&connection_key).cloned() {
            let connection = store.analytics.get(&existing_uuid).expect("indexed connection");
            return Ok(serde_json::json!({
                "createAnalyticsConnection": {
                    "analyticsConnection": Self::analytics_connection_value(connection),
                    "replayed": true,
                }
            }));
        }
        let connection = SimAnalyticsConnection {
            connection_uuid: format!("acon-{:016x}", self.tick()),
            site_uuid,
            source,
            property_ref,
            credential_ref,
            mapping_notes,
            duplicate_window_hours,
            status: "active".to_string(),
            revision: 0,
        };
        let value = Self::analytics_connection_value(&connection);
        store
            .connection_by_key
            .insert(connection_key, connection.connection_uuid.clone());
        store
            .analytics
            .insert(connection.connection_uuid.clone(), connection);
        Ok(serde_json::json!({
            "createAnalyticsConnection": { "analyticsConnection": value, "replayed": false }
        }))
    }

    fn op_record_metrics_snapshot(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let site_uuid = string_arg(variables, "siteUuid").trim().to_string();
        let source = string_arg(variables, "source").trim().to_string();
        let timezone = string_arg(variables, "timezone").trim().to_string();
        if site_uuid.is_empty() || source.is_empty() {
            return Ok(Self::error_envelope(
                "recordMetricsSnapshot",
                Self::structured_error("CONFLICT", "siteUuid and source must be non-empty"),
            ));
        }
        if timezone.is_empty() {
            return Ok(Self::error_envelope(
                "recordMetricsSnapshot",
                Self::structured_error("CONFLICT", "timezone must be non-empty"),
            ));
        }
        let analytics_connection_uuid =
            string_arg(variables, "analyticsConnectionUuid").trim().to_string();
        // `complete` and `missingSources` persist EXACTLY as
        // reported (E-ANA-01): nulls stay absent, an empty gap list
        // stays empty, and no completeness is ever inferred.
        let complete = variables.get("complete").and_then(Value::as_bool);
        let missing_sources = variables
            .get("missingSources")
            .and_then(Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect::<Vec<String>>()
            })
            .unwrap_or_default();
        let window_start = Self::opt_string_arg(variables, "windowStart");
        let window_end = Self::opt_string_arg(variables, "windowEnd");
        let data = json_scalar_arg(variables, "data");
        let mut store = self.locales.lock().expect("locales store");
        if !analytics_connection_uuid.is_empty()
            && !store.analytics.contains_key(&analytics_connection_uuid)
        {
            return Ok(Self::error_envelope(
                "recordMetricsSnapshot",
                Self::structured_error(
                    "CONFLICT",
                    format!("unknown analytics connection {analytics_connection_uuid:?}"),
                ),
            ));
        }
        let snapshot_hash = crate::config::content_hash(&serde_json::json!({
            "analytics_connection_uuid": analytics_connection_uuid,
            "complete": complete,
            "data": data,
            "missing_sources": missing_sources,
            "site_uuid": site_uuid,
            "source": source,
            "timezone": timezone,
            "window_end": window_end,
            "window_start": window_start,
        }));
        let snapshot_key = format!(
            "{site_uuid}\u{1}{source}\u{1}{}\u{1}{}\u{1}{snapshot_hash}",
            window_start.clone().unwrap_or_default(),
            window_end.clone().unwrap_or_default(),
        );
        if let Some(existing_uuid) = store.snapshot_by_key.get(&snapshot_key).cloned() {
            let snapshot = store.snapshots.get(&existing_uuid).expect("indexed snapshot");
            return Ok(serde_json::json!({
                "recordMetricsSnapshot": {
                    "metricsSnapshot": Self::metrics_snapshot_value(snapshot),
                    "replayed": true,
                }
            }));
        }
        let snapshot_uuid = format!("msnp-{:016x}", self.tick());
        let snapshot = SimMetricsSnapshot {
            snapshot_uuid: snapshot_uuid.clone(),
            site_uuid,
            analytics_connection_uuid,
            source: source.clone(),
            window_start,
            window_end,
            timezone,
            data,
            complete: complete.unwrap_or(false),
            missing_sources,
            snapshot_hash,
        };
        let value = Self::metrics_snapshot_value(&snapshot);
        store.snapshot_by_key.insert(snapshot_key, snapshot_uuid.clone());
        store.snapshots.insert(snapshot_uuid.clone(), snapshot);
        drop(store);
        // Snapshots become valid insight evidence immediately.
        self.improvement
            .lock()
            .expect("improvement store")
            .metrics_snapshot_uuids
            .insert(snapshot_uuid);
        Ok(serde_json::json!({
            "recordMetricsSnapshot": { "metricsSnapshot": value, "replayed": false }
        }))
    }

    fn op_query_artifact_list(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let site_uuid = Self::opt_string_arg(variables, "siteUuid");
        let kind = Self::opt_string_arg(variables, "kind");
        let (limit, page, total, items) = {
            let store = self.locales.lock().expect("locales store");
            let items: Vec<Value> = store
                .artifacts
                .values()
                .filter(|artifact| {
                    site_uuid.as_deref().map_or(true, |site| artifact.site_uuid == site)
                        && kind.as_deref().map_or(true, |kind| artifact.kind == kind)
                })
                .map(Self::artifact_value)
                .collect();
            Self::paginate(
                items,
                Self::opt_i64(variables, "pageNumber"),
                Self::opt_i64(variables, "limit"),
            )
        };
        Ok(serde_json::json!({
            "artifactList": {
                "pageSize": limit,
                "pageNumber": page,
                "total": total,
                "artifactList": items,
            }
        }))
    }

    fn op_query_analytics_connection_list(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let site_uuid = Self::opt_string_arg(variables, "siteUuid");
        let (limit, page, total, items) = {
            let store = self.locales.lock().expect("locales store");
            let items: Vec<Value> = store
                .analytics
                .values()
                .filter(|connection| {
                    site_uuid.as_deref().map_or(true, |site| connection.site_uuid == site)
                })
                .map(Self::analytics_connection_value)
                .collect();
            Self::paginate(
                items,
                Self::opt_i64(variables, "pageNumber"),
                Self::opt_i64(variables, "limit"),
            )
        };
        Ok(serde_json::json!({
            "analyticsConnectionList": {
                "pageSize": limit,
                "pageNumber": page,
                "total": total,
                "analyticsConnectionList": items,
            }
        }))
    }

    fn op_query_metrics_snapshot_list(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let site_uuid = Self::opt_string_arg(variables, "siteUuid");
        let source = Self::opt_string_arg(variables, "source");
        let (limit, page, total, items) = {
            let store = self.locales.lock().expect("locales store");
            let items: Vec<Value> = store
                .snapshots
                .values()
                .filter(|snapshot| {
                    site_uuid.as_deref().map_or(true, |site| snapshot.site_uuid == site)
                        && source.as_deref().map_or(true, |source| snapshot.source == source)
                })
                .map(Self::metrics_snapshot_value)
                .collect();
            Self::paginate(
                items,
                Self::opt_i64(variables, "pageNumber"),
                Self::opt_i64(variables, "limit"),
            )
        };
        Ok(serde_json::json!({
            "metricsSnapshotList": {
                "pageSize": limit,
                "pageNumber": page,
                "total": total,
                "metricsSnapshotList": items,
            }
        }))
    }

    fn dispatch(&self, operation: &str, variables: &Value) -> Result<Value, GatewayFailure> {
        // Mutation accounting for the twin's test helpers only; the
        // real gate is each operation's own agent rejection path.
        if TWIN_MUTATION_OPERATIONS.contains(&operation) {
            self.mutations.fetch_add(1, Ordering::Relaxed);
        }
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
            "freezeReleaseManifest" => self.op_freeze_release_manifest(variables),
            "beginDeployRun" => self.op_begin_deploy_run(variables),
            "renewDeployLease" => self.op_renew_deploy_lease(variables),
            "completeDeployRun" => self.op_complete_deploy_run(variables),
            "appendProviderDeployment" => self.op_append_provider_observation(variables),
            "releaseManifest" => self.op_query_release_manifest(variables),
            "releaseManifestList" => self.op_query_release_manifest_list(variables),
            "releaseItemsByManifest" => self.op_query_release_items(variables),
            "deployRunsByManifest" => self.op_query_deploy_runs(variables),
            "decisionRequestList" => self.op_query_decision_requests(variables),
            "leadHandoff" => self.op_query_lead_handoff(variables),
            "leadHandoffList" => self.op_query_lead_handoff_list(variables),
            crate::marketing::OFFLINE_FIXTURE_INTAKE_OPERATION => self.op_intake(variables),
            crate::marketing::OFFLINE_FIXTURE_LOOKUP_OPERATION => self.op_lookup_receipt(variables),
            "recordGeoObservation" => self.op_record_geo_observation(variables),
            "createContentInsight" => self.op_create_content_insight(variables),
            "createEnhancementProposal" => self.op_create_enhancement_proposal(variables),
            "acceptEnhancementProposal" => self.op_accept_enhancement_proposal(variables),
            "linkGithubRepository" => self.op_provisioning_guard("linkGithubRepository"),
            "assignDomain" => self.op_provisioning_guard("assignDomain"),
            "geoObservationList" => self.op_query_geo_observation_list(variables),
            "contentInsightList" => self.op_query_content_insight_list(variables),
            "insightEvidenceForInsight" => self.op_query_insight_evidence_for_insight(variables),
            "enhancementProposalList" => self.op_query_enhancement_proposal_list(variables),
            "githubRepositoryList" => self.op_query_github_repository_list(variables),
            "domainAssignmentList" => self.op_query_domain_assignment_list(variables),
            "createSocialPostDraft" => self.op_create_social_post_draft(variables),
            "freezeSocialPostVersion" => self.op_freeze_social_post_version(variables),
            "beginSocialPublication" => self.op_begin_social_publication(variables),
            "recordSocialPublicationObservation" => self.op_record_social_observation(variables),
            "reconcileSocialPublication" => self.op_reconcile_social_publication(variables),
            "linkSocialAccount" => self.op_social_link_guard(),
            "socialPostDraftsBySite" => self.op_query_social_drafts(variables),
            "socialPostVersionsByDraft" => self.op_query_social_versions(variables),
            "socialPublicationsByVersion" => self.op_query_social_publications(variables),
            "translationPolicyForSite" => self.op_query_translation_policy(variables),
            "artifactList" => self.op_query_artifact_list(variables),
            "analyticsConnectionList" => self.op_query_analytics_connection_list(variables),
            "metricsSnapshotList" => self.op_query_metrics_snapshot_list(variables),
            "putTranslationPolicyVersion" => self.op_put_translation_policy_version(variables),
            "putArtifact" => self.op_put_artifact(variables),
            "createAnalyticsConnection" => self.op_create_analytics_connection(variables),
            "recordMetricsSnapshot" => self.op_record_metrics_snapshot(variables),
            "socialAccountsBySite" => self.op_query_social_accounts(variables),
            other => Err(GatewayFailure::UnsupportedOperation(other.to_string())),
        }
    }
    fn opt_string_list(variables: &Value, key: &str) -> Vec<String> {
        variables
            .get(key)
            .and_then(Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|entry| !entry.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    }

    // -- improvement/operations twin (contract v0.6, E-08) ------------

    /// Flip the offline twin into the workbench person principal for
    /// `acceptEnhancementProposal` (offline scenario control mirroring
    /// `record_decisions_personally`; production transports derive the
    /// principal gateway-side).
    /// Offline stand-in for the person-only `linkSocialAccount`
    /// surface: scenario control seeds a connection exactly as the
    /// workbench person would link it, so tests can drive the
    /// cross-platform destination gate. Seeded rows appear in
    /// `socialAccountsBySite` like person-recorded ones.
    pub fn record_social_account_personally(
        &self,
        site_uuid: &str,
        platform: &str,
        account_handle: &str,
        credential_ref: &str,
    ) {
        let mut store = self.social.lock().expect("social store");
        let account = SimSocialAccount {
            connection_uuid: format!("sacc-{:016x}", self.tick()),
            site_uuid: site_uuid.to_string(),
            platform: platform.to_string(),
            account_handle: account_handle.to_string(),
            credential_ref: credential_ref.to_string(),
            status: "linked".to_string(),
            revision: 1,
            ordinal: self.tick(),
        };
        store.accounts.insert(account.connection_uuid.clone(), account);
    }

    /// Offline stand-in for a workbench-side draft edit: bumping the
    /// revision and content is what makes the NEXT freeze produce a
    /// different post hash, voiding prior authorization (decisions
    /// bind the hash). Production drafts are edited only by persons
    /// through the engine's draft surface.
    pub fn edit_social_post_draft_offline(&self, draft_uuid: &str, body: &str) {
        let mut store = self.social.lock().expect("social store");
        if let Some(draft) = store.drafts.get_mut(draft_uuid) {
            draft.body = body.to_string();
            draft.revision += 1;
        }
    }
    pub fn accept_proposals_personally(&self, on: bool) {
        *self
            .acceptance_as_person
            .lock()
            .expect("acceptance persona") = on;
    }

    /// Register a metrics snapshot uuid (offline scenario control:
    /// seed evidence the same way the agent's `recordMetricsSnapshot`
    /// write does, without the full snapshot record).
    pub fn seed_metrics_snapshot_offline(&self, snapshot_uuid: &str) {
        self.improvement
            .lock()
            .expect("improvement store")
            .metrics_snapshot_uuids
            .insert(snapshot_uuid.to_string());
    }

    /// Plant one geo observation row for a FOREIGN tenant partition
    /// (offline scenario control: the twin serves one partition, so a
    /// wrong-partition owner is only distinguishable when planted).
    pub fn seed_foreign_partition_observation(
        &self,
        observation_uuid: &str,
        site_uuid: &str,
        status: &str,
    ) {
        let mut store = self.improvement.lock().expect("improvement store");
        store.observations.insert(
            observation_uuid.to_string(),
            SimGeoObservation {
                observation_uuid: observation_uuid.to_string(),
                site_uuid: site_uuid.to_string(),
                query_cohort: "seeded".to_string(),
                locale: None,
                surface: None,
                status: status.to_string(),
                observed_at: None,
                citation_refs: Vec::new(),
                evidence_notes: None,
                observation_hash: format!("seeded-{observation_uuid}"),
                partition_key: "part-foreign-9".to_string(),
                revision: 0,
                ordinal: self.tick(),
            },
        );
    }

    /// Plant evidence join rows for a FOREIGN tenant partition's
    /// insight (offline scenario control: the twin serves one
    /// partition, so a same-uuid insight of another tenant is only
    /// distinguishable when planted).
    pub fn seed_foreign_partition_insight_evidence(
        &self,
        insight_uuid: &str,
        metrics_snapshot_uuids: &[&str],
        geo_observation_uuids: &[&str],
    ) {
        let mut rows = Vec::new();
        for (evidence_type, uuids) in [
            ("metrics_snapshot", metrics_snapshot_uuids),
            ("geo_observation", geo_observation_uuids),
        ] {
            rows.extend(uuids.iter().map(|uuid| SimInsightEvidence {
                evidence_type: evidence_type.to_string(),
                evidence_uuid: (*uuid).to_string(),
            }));
        }
        self.improvement
            .lock()
            .expect("improvement store")
            .evidence_rows
            .insert(("part-foreign-9".to_string(), insight_uuid.to_string()), rows);
    }

    fn geo_observation_value(observation: &SimGeoObservation) -> Value {
        serde_json::json!({
            "partitionKey": observation.partition_key,
            "observationHash": observation.observation_hash,
            "observationUuid": observation.observation_uuid,
            "siteUuid": observation.site_uuid,
            "queryCohort": observation.query_cohort,
            "locale": observation.locale,
            "surface": observation.surface,
            "status": observation.status,
            "observedAt": observation.observed_at,
            "citationRefs": observation.citation_refs,
            "evidenceNotes": observation.evidence_notes,
            "revision": observation.revision,
            "createdBy": "sim-actor",
            "createdAt": iso_from_ordinal(observation.ordinal),
            "updatedBy": "sim-actor",
            "updatedAt": iso_from_ordinal(observation.ordinal),
        })
    }

    fn content_insight_value(insight: &SimContentInsight) -> Value {
        serde_json::json!({
            "partitionKey": insight.partition_key,
            "insightUuid": insight.insight_uuid,
            "siteUuid": insight.site_uuid,
            "hypothesis": insight.hypothesis,
            "baselineWindowStart": insight.baseline_window_start,
            "baselineWindowEnd": insight.baseline_window_end,
            "comparisonWindowStart": insight.comparison_window_start,
            "comparisonWindowEnd": insight.comparison_window_end,
            "baselineContentVersionUuid": insight.baseline_content_version_uuid,
            "confounderNotes": insight.confounder_notes,
            "revision": insight.revision,
            "createdBy": "sim-actor",
            "createdAt": iso_from_ordinal(insight.ordinal),
            "updatedBy": "sim-actor",
            "updatedAt": iso_from_ordinal(insight.ordinal),
        })
    }

    fn enhancement_proposal_value(proposal: &SimEnhancementProposal) -> Value {
        serde_json::json!({
            "partitionKey": proposal.partition_key,
            "proposalUuid": proposal.proposal_uuid,
            "siteUuid": proposal.site_uuid,
            "insightUuid": proposal.insight_uuid,
            "baselineContentVersionUuid": proposal.baseline_content_version_uuid,
            "targetContentVersionUuid": proposal.target_content_version_uuid,
            "proposedText": proposal.proposed_text,
            "limitations": proposal.limitations,
            "status": proposal.status,
            "revision": proposal.revision,
            "createdBy": "sim-actor",
            "createdAt": iso_from_ordinal(proposal.ordinal),
            "updatedBy": "sim-actor",
            "updatedAt": iso_from_ordinal(proposal.ordinal),
        })
    }

    /// The engine's `observation_hash_for`: canonical hash over
    /// (site, cohort, locale, surface, status, observed_at). An
    /// identical call replays the stored row.
    fn geo_observation_hash(variables: &Value) -> String {
        content_hash(&serde_json::json!({
            "site_uuid": string_arg(variables, "siteUuid"),
            "query_cohort": string_arg(variables, "queryCohort").trim(),
            "locale": Self::opt_string_arg(variables, "locale"),
            "surface": Self::opt_string_arg(variables, "surface"),
            "status": string_arg(variables, "status").trim(),
            "observed_at": Self::opt_string_arg(variables, "observedAt"),
        }))
    }

    fn op_record_geo_observation(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let status = string_arg(variables, "status").trim().to_string();
        if !GEO_OBSERVATION_STATUSES.contains(&status.as_str()) {
            return Ok(Self::error_envelope(
                "recordGeoObservation",
                Self::structured_error(
                    "CONFLICT",
                    format!(
                        "status must be one of ['cited', 'not-observed', 'unavailable', 'not-checked']; got {status:?}"
                    ),
                ),
            ));
        }
        let hash = Self::geo_observation_hash(variables);
        let mut store = self.improvement.lock().expect("improvement store");
        if let Some(existing) = store.observation_by_hash.get(&hash).cloned() {
            let row = store.observations.get(&existing).expect("indexed observation");
            return Ok(serde_json::json!({
                "recordGeoObservation": {
                    "geoObservation": Self::geo_observation_value(row),
                    "replayed": true,
                }
            }));
        }
        let observation = SimGeoObservation {
            observation_uuid: format!("geo-{:016x}", self.tick()),
            site_uuid: string_arg(variables, "siteUuid"),
            query_cohort: string_arg(variables, "queryCohort").trim().to_string(),
            locale: Self::opt_string_arg(variables, "locale"),
            surface: Self::opt_string_arg(variables, "surface"),
            status,
            observed_at: Self::opt_string_arg(variables, "observedAt"),
            citation_refs: variables
                .get("citationRefs")
                .and_then(Value::as_array)
                .map(|refs| {
                    refs.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|reference| !reference.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default(),
            evidence_notes: json_scalar_arg(variables, "evidenceNotes"),
            observation_hash: hash,
            partition_key: SIM_PARTITION.to_string(),
            revision: 0,
            ordinal: self.tick(),
        };
        let value = Self::geo_observation_value(&observation);
        store
            .observation_by_hash
            .insert(observation.observation_hash.clone(), observation.observation_uuid.clone());
        store
            .observations
            .insert(observation.observation_uuid.clone(), observation);
        Ok(serde_json::json!({
            "recordGeoObservation": { "geoObservation": value, "replayed": false }
        }))
    }

    fn op_create_content_insight(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let hypothesis = string_arg(variables, "hypothesis").trim().to_string();
        if hypothesis.is_empty() {
            return Ok(Self::error_envelope(
                "createContentInsight",
                Self::structured_error("CONFLICT", "hypothesis must be non-empty"),
            ));
        }
        let (baseline_start, baseline_end) = (
            Self::opt_string_arg(variables, "baselineWindowStart"),
            Self::opt_string_arg(variables, "baselineWindowEnd"),
        );
        let (comparison_start, comparison_end) = (
            Self::opt_string_arg(variables, "comparisonWindowStart"),
            Self::opt_string_arg(variables, "comparisonWindowEnd"),
        );
        for (start, end, label) in [
            (&baseline_start, &baseline_end, "baseline_window"),
            (&comparison_start, &comparison_end, "comparison_window"),
        ] {
            if let (Some(start), Some(end)) = (start, end) {
                if start > end {
                    return Ok(Self::error_envelope(
                        "createContentInsight",
                        Self::structured_error(
                            "CONFLICT",
                            format!("{label}_start must not be after {label}_end"),
                        ),
                    ));
                }
            }
        }
        let joins = [
            (
                "metrics_snapshot",
                Self::opt_string_list(variables, "metricsSnapshotUuids"),
            ),
            (
                "geo_observation",
                Self::opt_string_list(variables, "geoObservationUuids"),
            ),
        ];
        let (metrics_snapshot_uuids, geo_observation_uuids) =
            (joins[0].1.clone(), joins[1].1.clone());
        let mut store = self.improvement.lock().expect("improvement store");
        for (evidence_type, uuids) in joins {
            for uuid in uuids {
                if evidence_type == "geo_observation" {
                    let Some(row) = store.observations.get(&uuid).cloned() else {
                        return Ok(Self::error_envelope(
                            "createContentInsight",
                            Self::structured_error(
                                "CONFLICT",
                                format!("geo_observation {uuid:?} does not exist"),
                            ),
                        ));
                    };
                    if row.partition_key != SIM_PARTITION {
                        return Ok(Self::error_envelope(
                            "createContentInsight",
                            Self::structured_error(
                                "TENANT_SCOPE_INVALID",
                                format!(
                                    "geo_observation {uuid:?} belongs to another tenant partition"
                                ),
                            ),
                        ));
                    }
                } else if !store.metrics_snapshot_uuids.contains(&uuid) {
                    return Ok(Self::error_envelope(
                        "createContentInsight",
                        Self::structured_error(
                            "CONFLICT",
                            format!("metrics_snapshot {uuid:?} does not exist"),
                        ),
                    ));
                }
            }
        }
        let insight_uuid = format!("ins-{:016x}", self.tick());
        let evidence_rows = store.evidence_rows.entry((SIM_PARTITION.to_string(), insight_uuid.clone())).or_default();
        for (evidence_type, uuids) in [
            ("metrics_snapshot", &metrics_snapshot_uuids),
            ("geo_observation", &geo_observation_uuids),
        ] {
            evidence_rows.extend(uuids.iter().map(|uuid| SimInsightEvidence {
                evidence_type: evidence_type.to_string(),
                evidence_uuid: uuid.clone(),
            }));
        }
        let insight = SimContentInsight {
            insight_uuid,
            site_uuid: string_arg(variables, "siteUuid"),
            hypothesis,
            baseline_window_start: baseline_start,
            baseline_window_end: baseline_end,
            comparison_window_start: comparison_start,
            comparison_window_end: comparison_end,
            baseline_content_version_uuid: Self::opt_string_arg(
                variables,
                "baselineContentVersionUuid",
            ),
            confounder_notes: json_scalar_arg(variables, "confounderNotes"),
            metrics_snapshot_uuids,
            geo_observation_uuids,
            partition_key: SIM_PARTITION.to_string(),
            revision: 0,
            ordinal: self.tick(),
        };
        let value = Self::content_insight_value(&insight);
        store
            .insights
            .insert(insight.insight_uuid.clone(), insight);
        Ok(serde_json::json!({
            "createContentInsight": { "contentInsight": value }
        }))
    }

    fn op_query_insight_evidence_for_insight(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let insight_uuid = string_arg(variables, "insightUuid");
        let store = self.improvement.lock().expect("improvement store");
        // `pageNumber`/`limit` are accepted and ignored, like the
        // engine's resolver; rows come back in its order.
        let mut rows = store
            .evidence_rows
            .get(&(SIM_PARTITION.to_string(), insight_uuid.clone()))
            .cloned()
            .unwrap_or_default();
        rows.sort();
        let rows: Vec<Value> = rows
            .iter()
            .map(|row| {
                serde_json::json!({
                    "partitionKey": SIM_PARTITION,
                    "insightUuid": &insight_uuid,
                    "evidenceType": row.evidence_type,
                    "evidenceUuid": row.evidence_uuid,
                })
            })
            .collect();
        Ok(serde_json::json!({
            "insightEvidenceForInsight": rows
        }))
    }

    fn op_create_enhancement_proposal(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let insight_uuid = string_arg(variables, "insightUuid");
        let mut store = self.improvement.lock().expect("improvement store");
        let insight = match store.insights.get(&insight_uuid).cloned() {
            Some(insight) if insight.partition_key == SIM_PARTITION => insight,
            Some(_) => {
                return Ok(Self::error_envelope(
                    "createEnhancementProposal",
                    Self::structured_error(
                        "TENANT_SCOPE_INVALID",
                        format!(
                            "content insight {insight_uuid:?} belongs to another tenant partition"
                        ),
                    ),
                ));
            }
            None => {
                return Ok(Self::error_envelope(
                    "createEnhancementProposal",
                    Self::structured_error(
                        "CONFLICT",
                        format!("content insight {insight_uuid:?} does not exist"),
                    ),
                ));
            }
        };
        let baseline_uuid = string_arg(variables, "baselineContentVersionUuid");
        let target_uuid = Self::opt_string_arg(variables, "targetContentVersionUuid");
        {
            let content = self.content.lock().expect("content store");
            for uuid in [Some(&baseline_uuid), target_uuid.as_ref()] {
                if let Some(uuid) = uuid {
                    if !content.versions.contains_key(uuid) {
                        return Ok(Self::error_envelope(
                            "createEnhancementProposal",
                            Self::structured_error(
                                "CONFLICT",
                                format!("content version {uuid:?} does not exist"),
                            ),
                        ));
                    }
                }
            }
        }
        let proposed_text = string_arg(variables, "proposedText").trim().to_string();
        if proposed_text.is_empty() {
            return Ok(Self::error_envelope(
                "createEnhancementProposal",
                Self::structured_error("CONFLICT", "proposed_text must be non-empty"),
            ));
        }
        // Stale-chain guard: a changed recorded insight baseline
        // invalidates the proposal's own binding (an insight that
        // recorded no baseline leaves the proposal binding governing).
        if let Some(recorded) = &insight.baseline_content_version_uuid {
            if recorded != &baseline_uuid {
                return Ok(Self::error_envelope(
                    "createEnhancementProposal",
                    Self::structured_error(
                        "STALE_SUBJECT",
                        format!(
                            "insight {insight_uuid:?} moved off the baseline the proposal bound"
                        ),
                    ),
                ));
            }
        }
        let proposal = SimEnhancementProposal {
            proposal_uuid: format!("prp-{:016x}", self.tick()),
            site_uuid: string_arg(variables, "siteUuid"),
            insight_uuid,
            baseline_content_version_uuid: baseline_uuid,
            target_content_version_uuid: target_uuid,
            proposed_text,
            limitations: json_scalar_arg(variables, "limitations"),
            // A proposal is an evidence-bound draft routed to human
            // review; the twin never flips it to accepted on this path.
            status: "proposed".to_string(),
            partition_key: SIM_PARTITION.to_string(),
            revision: 0,
            ordinal: self.tick(),
        };
        let value = Self::enhancement_proposal_value(&proposal);
        store
            .proposals
            .insert(proposal.proposal_uuid.clone(), proposal);
        Ok(serde_json::json!({
            "createEnhancementProposal": { "enhancementProposal": value }
        }))
    }

    /// Person-path `acceptEnhancementProposal` (the human in the
    /// workbench): flips the proposal to `accepted` under the CAS
    /// revision guard and writes the proposed text as a DRAFT
    /// revision (a draft, never a new content version). The approvedBy
    /// trap fires before any guard ordering shortcut; agent principals
    /// are always FORBIDDEN.
    fn op_accept_enhancement_proposal(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        if !*self
            .acceptance_as_person
            .lock()
            .expect("acceptance persona")
        {
            return Ok(Self::error_envelope(
                "acceptEnhancementProposal",
                Self::structured_error(
                    "FORBIDDEN",
                    "agent principals must not accept enhancement proposals; \
                     a person accepts in the workbench (HUMAN_DECISION_MUTATIONS)",
                ),
            ));
        }
        if Self::opt_string_arg(variables, "approvedBy").is_some() {
            return Ok(Self::error_envelope(
                "acceptEnhancementProposal",
                Self::structured_error(
                    "FORBIDDEN",
                    "approved_by is not accepted; the acceptance authority is the \
                     authenticated gateway principal",
                ),
            ));
        }
        let proposal_uuid = string_arg(variables, "proposalUuid");
        let mut store = self.improvement.lock().expect("improvement store");
        let Some(proposal) = store.proposals.get(&proposal_uuid).cloned() else {
            return Ok(Self::error_envelope(
                "acceptEnhancementProposal",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    format!(
                        "enhancement proposal {proposal_uuid:?} is not usable in this tenant partition"
                    ),
                ),
            ));
        };
        if proposal.partition_key != SIM_PARTITION {
            return Ok(Self::error_envelope(
                "acceptEnhancementProposal",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    "the enhancement proposal belongs to another tenant partition",
                ),
            ));
        }
        if let Some(expected) = Self::opt_i64(variables, "expectedRevision") {
            if proposal.revision != expected {
                return Ok(Self::error_envelope(
                    "acceptEnhancementProposal",
                    Self::structured_error(
                        "STALE_SUBJECT",
                        format!(
                            "enhancement proposal {proposal_uuid:?} changed since it was read (expected revision {expected}, found {})",
                            proposal.revision
                        ),
                    ),
                ));
            }
        }
        if proposal.status != "proposed" {
            let status = proposal.status.clone();
            return Ok(Self::error_envelope(
                "acceptEnhancementProposal",
                Self::structured_error(
                    "STALE_SUBJECT",
                    format!(
                        "enhancement proposal {proposal_uuid:?} is no longer proposed (status {status})"
                    ),
                ),
            ));
        }
        let Some(insight) = store.insights.get(&proposal.insight_uuid).cloned() else {
            return Ok(Self::error_envelope(
                "acceptEnhancementProposal",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    "the proposal's content insight is not in this tenant partition",
                ),
            ));
        };
        if insight.baseline_content_version_uuid.as_deref()
            != Some(proposal.baseline_content_version_uuid.as_str())
        {
            return Ok(Self::error_envelope(
                "acceptEnhancementProposal",
                Self::structured_error(
                    "STALE_SUBJECT",
                    format!(
                        "insight {:?} moved off the baseline the proposal bound",
                        proposal.insight_uuid
                    ),
                ),
            ));
        }
        // The proposal is only as good as the chain it bound.
        let mut content = self.content.lock().expect("content store");
        let version_uuid = proposal
            .target_content_version_uuid
            .clone()
            .unwrap_or_else(|| proposal.baseline_content_version_uuid.clone());
        let Some(version) = content.versions.get(&version_uuid).cloned() else {
            return Ok(Self::error_envelope(
                "acceptEnhancementProposal",
                Self::structured_error(
                    "STALE_SUBJECT",
                    "the version the proposal was bound to is gone; the proposal is stale",
                ),
            ));
        };
        let Some(document) = content.documents.get(&version.document_uuid) else {
            return Ok(Self::error_envelope(
                "acceptEnhancementProposal",
                Self::structured_error(
                    "TENANT_SCOPE_INVALID",
                    "the proposal's baseline document no longer exists in this tenant partition",
                ),
            ));
        };
        let locale_content = SimLocaleContent {
            locale_content_uuid: format!("loc-{:016x}", self.tick()),
            site_uuid: proposal.site_uuid.clone(),
            document_uuid: document.document_uuid.clone(),
            locale: version.locale.clone(),
            content: serde_json::json!({ "body": proposal.proposed_text }),
            revision: 1,
            ordinal: self.tick(),
        };
        let locale_value = serde_json::json!({
            "partitionKey": SIM_PARTITION,
            "localeContentUuid": locale_content.locale_content_uuid,
            "siteUuid": locale_content.site_uuid,
            "documentUuid": locale_content.document_uuid,
            "locale": locale_content.locale,
            "status": "draft",
            "content": locale_content.content,
            "revision": locale_content.revision,
            "source": "accept_enhancement_proposal",
        });
        let document_value = Self::content_document_value(document);
        content
            .locale_contents
            .insert(locale_content.locale_content_uuid.clone(), locale_content);
        let document = content
            .documents
            .get_mut(&version.document_uuid)
            .expect("checked above");
        document.revision += 1;
        let proposal = store
            .proposals
            .get_mut(&proposal_uuid)
            .expect("checked above");
        proposal.status = "accepted".to_string();
        proposal.revision += 1;
        let proposal_value = Self::enhancement_proposal_value(proposal);
        Ok(serde_json::json!({
            "acceptEnhancementProposal": {
                "enhancementProposal": proposal_value,
                "contentDocument": document_value,
                "localeContent": locale_value,
            }
        }))
    }

    /// Provisioning (`linkGithubRepository` / `assignDomain`) is
    /// person-only: the agent surface never performs mapping writes.
    fn op_provisioning_guard(&self, operation: &str) -> Result<Value, GatewayFailure> {
        Ok(Self::error_envelope(
            operation,
            Self::structured_error(
                "FORBIDDEN",
                format!(
                    "{operation} is person-only provisioning; agent principals must not \
                     perform provisioning mappings"
                ),
            ),
        ))
    }

    fn op_query_geo_observation_list(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let site_uuid = Self::opt_string_arg(variables, "siteUuid");
        let status = Self::opt_string_arg(variables, "status");
        let (limit, page, total, items) = {
            let store = self.improvement.lock().expect("improvement store");
            let items: Vec<Value> = store
                .observations
                .values()
                .filter(|observation| {
                    observation.partition_key == SIM_PARTITION
                        && site_uuid.as_deref().map_or(true, |s| observation.site_uuid == s)
                        && status.as_deref().map_or(true, |s| observation.status == s)
                })
                .map(|observation| Self::geo_observation_value(observation))
                .collect();
            Self::paginate(
                items,
                Self::opt_i64(variables, "pageNumber"),
                Self::opt_i64(variables, "limit"),
            )
        };
        Ok(serde_json::json!({
            "geoObservationList": {
                "pageSize": limit,
                "pageNumber": page,
                "total": total,
                "geoObservationList": items,
            }
        }))
    }

    fn op_query_content_insight_list(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let site_uuid = Self::opt_string_arg(variables, "siteUuid");
        let (limit, page, total, items) = {
            let store = self.improvement.lock().expect("improvement store");
            let items: Vec<Value> = store
                .insights
                .values()
                .filter(|insight| {
                    insight.partition_key == SIM_PARTITION
                        && site_uuid.as_deref().map_or(true, |s| insight.site_uuid == s)
                })
                .map(|insight| Self::content_insight_value(insight))
                .collect();
            Self::paginate(
                items,
                Self::opt_i64(variables, "pageNumber"),
                Self::opt_i64(variables, "limit"),
            )
        };
        Ok(serde_json::json!({
            "contentInsightList": {
                "pageSize": limit,
                "pageNumber": page,
                "total": total,
                "contentInsightList": items,
            }
        }))
    }

    fn op_query_enhancement_proposal_list(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let site_uuid = Self::opt_string_arg(variables, "siteUuid");
        let status = Self::opt_string_arg(variables, "status");
        let (limit, page, total, items) = {
            let store = self.improvement.lock().expect("improvement store");
            let items: Vec<Value> = store
                .proposals
                .values()
                .filter(|proposal| {
                    proposal.partition_key == SIM_PARTITION
                        && site_uuid.as_deref().map_or(true, |s| proposal.site_uuid == s)
                        && status.as_deref().map_or(true, |s| proposal.status == s)
                })
                .map(|proposal| Self::enhancement_proposal_value(proposal))
                .collect();
            Self::paginate(
                items,
                Self::opt_i64(variables, "pageNumber"),
                Self::opt_i64(variables, "limit"),
            )
        };
        Ok(serde_json::json!({
            "enhancementProposalList": {
                "pageSize": limit,
                "pageNumber": page,
                "total": total,
                "enhancementProposalList": items,
            }
        }))
    }

    fn op_query_github_repository_list(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let (limit, page, total, items) = Self::paginate(
            Vec::new(),
            Self::opt_i64(variables, "pageNumber"),
            Self::opt_i64(variables, "limit"),
        );
        Ok(serde_json::json!({
            "githubRepositoryList": {
                "pageSize": limit,
                "pageNumber": page,
                "total": total,
                "githubRepositoryList": items,
            }
        }))
    }

    fn op_query_domain_assignment_list(&self, variables: &Value) -> Result<Value, GatewayFailure> {
        let (limit, page, total, items) = Self::paginate(
            Vec::new(),
            Self::opt_i64(variables, "pageNumber"),
            Self::opt_i64(variables, "limit"),
        );
        Ok(serde_json::json!({
            "domainAssignmentList": {
                "pageSize": limit,
                "pageNumber": page,
                "total": total,
                "domainAssignmentList": items,
            }
        }))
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
/// The engine's `JSONString` inputs ship as JSON *text* and are
/// re-parsed server side; the twin accepts either spelling so typed
/// wire calls and raw-variable callers converge on the same value.
fn json_scalar_arg(variables: &Value, key: &str) -> Option<Value> {
    variables.get(key).map(|value| match value {
        Value::String(text) => serde_json::from_str(text)
            .unwrap_or_else(|_| Value::String(text.clone())),
        other => other.clone(),
    })
}
