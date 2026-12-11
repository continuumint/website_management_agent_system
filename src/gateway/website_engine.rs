//! Typed Website Engine client (plan §5).
//!
//! Every operation is a typed request struct, a static GraphQL
//! document, and a strict response struct mirroring the frozen engine
//! contract (payload field `error { code message }`; structured errors
//! are returned in-band, never as raised exceptions). Field names are
//! the graphene camelCase renderings of the engine's snake_case type
//! attributes; payloads are parsed with unknown fields denied so a
//! contract drift fails loudly instead of silently.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use std::sync::Arc;

use super::{GatewayCall, Transport};
use crate::exit_codes::{EngineErrorPayload, WmsError};

// ---------------------------------------------------------------------------
// Frozen contract types (engine type modules; no invented fields).
// ---------------------------------------------------------------------------

/// Engine `LeadHandoffType` — non-PII handoff metadata only.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct LeadHandoff {
    pub partition_key: Option<String>,
    pub handoff_uuid: Option<String>,
    pub session_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub marketing_connection_uuid: Option<String>,
    pub submission_key: Option<String>,
    pub confirmed_payload_hmac: Option<String>,
    pub consent_policy_version: Option<String>,
    pub remote_receipt_reference: Option<String>,
    pub recovery_state: Option<String>,
    /// Engine revision column; compare-and-set input elsewhere.
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

/// Engine `AssistantSessionType`. Only the token hash is exposed; the
/// opaque token is never stored or echoed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct AssistantSession {
    pub partition_key: Option<String>,
    pub session_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub config_version_uuid: Option<String>,
    pub token_hash: Option<String>,
    pub owner_principal: Option<String>,
    pub status: Option<String>,
    pub expires_at: Option<String>,
    pub expired_at: Option<String>,
    pub bounded_task_refs: Option<Value>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

/// Engine `AssistantConfigVersionType`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct AssistantConfigVersion {
    pub partition_key: Option<String>,
    pub config_version_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub version_no: Option<i64>,
    pub status: Option<String>,
    pub knowledge_scope: Option<Value>,
    pub allowed_lead_fields: Option<Vec<String>>,
    pub allowed_tools: Option<Vec<String>>,
    pub disclosure: Option<Value>,
    pub consent_policy_version: Option<String>,
    pub model_provider: Option<String>,
    pub model_name: Option<String>,
    pub model_terms_version: Option<String>,
    pub session_expiry_policy: Option<Value>,
    pub approved_at: Option<String>,
    pub approved_by: Option<String>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

/// Engine `TenantType`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct Tenant {
    pub partition_key: Option<String>,
    pub tenant_uuid: Option<String>,
    pub tenant_name: Option<String>,
    pub gateway_endpoint_id: Option<String>,
    pub gateway_part_id: Option<String>,
    pub status: Option<String>,
    pub hmac_secret_ref: Option<String>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

/// Engine `SiteType`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct Site {
    pub partition_key: Option<String>,
    pub tenant_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub origin: Option<String>,
    pub allowed_locales: Option<Vec<String>>,
    pub source_locale: Option<String>,
    pub authority_mode: Option<String>,
    pub active_config_version_uuid: Option<String>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
    pub active_assistant_config_version: Option<Value>,
}

/// Engine `ContentDocumentType` (contract v0.3, E-05).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct ContentDocument {
    pub partition_key: Option<String>,
    pub document_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub collection_uuid: Option<String>,
    pub slug: Option<String>,
    pub title: Option<String>,
    pub document_type: Option<String>,
    pub source: Option<String>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

/// Engine `ContentDocumentListType` page envelope.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct ContentDocumentList {
    pub page_size: Option<i64>,
    pub page_number: Option<i64>,
    pub total: Option<i64>,
    pub content_document_list: Option<Vec<ContentDocument>>,
}

/// Engine `LocaleContentType` — the per-locale draft under review.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct LocaleContent {
    pub partition_key: Option<String>,
    pub locale_content_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub document_uuid: Option<String>,
    pub locale: Option<String>,
    pub status: Option<String>,
    pub content: Option<Value>,
    pub source: Option<String>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

/// Engine `ContentVersionType` — one immutable, hash-keyed snapshot.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct ContentVersion {
    pub partition_key: Option<String>,
    pub version_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub document_uuid: Option<String>,
    pub locale_content_uuid: Option<String>,
    pub locale: Option<String>,
    pub version_no: Option<i64>,
    pub content_hash: Option<String>,
    pub content: Option<Value>,
    pub source_type: Option<String>,
    pub source_ref: Option<String>,
    pub source_hash: Option<String>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

/// Engine `ContentVersionListType` page envelope.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct ContentVersionList {
    pub page_size: Option<i64>,
    pub page_number: Option<i64>,
    pub total: Option<i64>,
    pub content_version_list: Option<Vec<ContentVersion>>,
}

/// Engine `DecisionRequestType` — the human-review request row.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct DecisionRequest {
    pub partition_key: Option<String>,
    pub request_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub subject_type: Option<String>,
    pub subject_uuid: Option<String>,
    pub subject_hash: Option<String>,
    pub request_type: Option<String>,
    pub requested_by: Option<String>,
    pub status: Option<String>,
    pub resolved_decision_uuid: Option<String>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

/// Engine `DecisionRequestListType` page envelope.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct DecisionRequestList {
    pub page_size: Option<i64>,
    pub page_number: Option<i64>,
    pub total: Option<i64>,
    pub decision_request_list: Option<Vec<DecisionRequest>>,
}

/// Engine `ImportBatchType` — one pinned-commit shadow import.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct ImportBatch {
    pub partition_key: Option<String>,
    pub batch_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub source_type: Option<String>,
    pub source_ref: Option<String>,
    pub pinned_commit: Option<String>,
    pub source_hash: Option<String>,
    pub document_count: Option<i64>,
    pub status: Option<String>,
    pub dedupe_key: Option<String>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

// ---------------------------------------------------------------------------
// Typed argument structs (engine mutation Arguments classes).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTenantArgs {
    pub tenant_name: String,
    /// Secret *reference*; key material is resolved separately.
    pub hmac_secret_ref: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateSiteArgs {
    pub origin: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_locales: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_locale: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authority_mode: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PutAssistantConfigVersionArgs {
    pub site_uuid: String,
    pub consent_policy_version: String,
    pub model_provider: String,
    pub model_name: String,
    pub model_terms_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub knowledge_scope: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_lead_fields: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_tools: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disclosure: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_expiry_policy: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivateAssistantConfigArgs {
    pub site_uuid: String,
    pub config_version_uuid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateAssistantSessionArgs {
    pub site_uuid: String,
    /// Opaque visitor token from the bound public relay.
    pub token: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpireAssistantSessionArgs {
    pub session_uuid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareLeadHandoffArgs {
    /// The bound visitor session token; only its hash is stored.
    pub token: String,
    pub consent_policy_version: String,
    /// The exact confirmed form fields; fingerprinted and discarded
    /// engine-side. Never logged by this runtime.
    pub confirmed_payload: Value,
    /// Optional: the original key on an exact retry. A lost response
    /// never mints a new key (plan §4.3).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub submission_key: Option<String>,
}

/// Engine `OUTCOME_STATES` spellings (lowercase input, mapped engine
/// side to the plan §7 target states).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum HandoffOutcome {
    Prepared,
    Submitting,
    Received,
    PendingReconciliation,
    Failed,
}

impl HandoffOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            HandoffOutcome::Prepared => "prepared",
            HandoffOutcome::Submitting => "submitting",
            HandoffOutcome::Received => "received",
            HandoffOutcome::PendingReconciliation => "pending_reconciliation",
            HandoffOutcome::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordLeadHandoffOutcomeArgs {
    pub handoff_uuid: String,
    pub outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_receipt_reference: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconcileLeadHandoffArgs {
    pub handoff_uuid: String,
    /// `None` (omitted): the lookup was inconclusive; the
    /// outcome-unknown write stays pending (CLI exit code 4).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt_found: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_receipt_reference: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LeadHandoffQueryArgs {
    pub handoff_uuid: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentDocumentQueryArgs {
    pub document_uuid: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentDocumentListArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_uuid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_number: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentDocumentVersionsArgs {
    pub document_uuid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_number: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionRequestListArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_number: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PutContentDraftArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collection_uuid: Option<String>,
    /// The proposed draft content; required by the frozen contract.
    pub content: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document_uuid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_uuid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateContentVersionArgs {
    pub document_uuid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    /// `None` snapshots the stored draft content verbatim.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_hash: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportShadowContentArgs {
    pub site_uuid: String,
    /// One document entry as a raw JSON object (engine contract:
    /// `[JSONString]` entries with at least `slug`).
    pub documents: Vec<Value>,
    pub pinned_commit: String,
    pub source_hash: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_ref: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestContentReviewArgs {
    pub subject_uuid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_type: Option<String>,
}

// ---------------------------------------------------------------------------
// Mutation payloads (frozen shapes).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MutationErrorOnly {
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PrepareLeadHandoffPayload {
    pub lead_handoff: Option<LeadHandoff>,
    pub replayed: Option<bool>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateAssistantSessionPayload {
    pub assistant_session: Option<AssistantSession>,
    pub replayed: Option<bool>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateTenantPayload {
    pub tenant: Option<Tenant>,
    pub replayed: Option<bool>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateSitePayload {
    pub site: Option<Site>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PutAssistantConfigVersionPayload {
    pub assistant_config_version: Option<AssistantConfigVersion>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActivateAssistantConfigPayload {
    pub site: Option<Site>,
    pub assistant_config_version: Option<AssistantConfigVersion>,
    pub replayed: Option<bool>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LeadHandoffQueryPayload {
    pub lead_handoff: Option<LeadHandoff>,
    pub error: Option<EngineErrorPayload>,
}


// Query payloads mirror the SDL return classes directly: the single
// read returns an optional `ContentDocument`, the list reads return
// their `*ListType` envelope (page size, page number, total, items),
// re-exported above.

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PutContentDraftPayload {
    pub content_document: Option<ContentDocument>,
    pub locale_content: Option<LocaleContent>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateContentVersionPayload {
    pub content_version: Option<ContentVersion>,
    pub replayed: Option<bool>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportShadowContentPayload {
    pub import_batch: Option<ImportBatch>,
    pub replayed: Option<bool>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestContentReviewPayload {
    pub decision_request: Option<DecisionRequest>,
    pub replayed: Option<bool>,
    pub error: Option<EngineErrorPayload>,
}
// ---------------------------------------------------------------------------
// Static GraphQL documents (compile-time contract spelling).
// ---------------------------------------------------------------------------

fn document(operation: &str, field: &str) -> Option<&'static str> {
    Some(match (operation, field) {
        ("createTenant", "CreateTenant") => concat!(
            "mutation CreateTenant($tenantName: String!, $hmacSecretRef: String!, $status: String) {",
            " createTenant(tenantName: $tenantName, hmacSecretRef: $hmacSecretRef, status: $status)",
            " { tenant { partitionKey tenantUuid tenantName gatewayEndpointId gatewayPartId status hmacSecretRef revision } replayed error { code message } }",
            "}"
        ),
        ("createSite", "CreateSite") => concat!(
            "mutation CreateSite($origin: String!, $allowedLocales: [String], $sourceLocale: String, $authorityMode: String) {",
            " createSite(origin: $origin, allowedLocales: $allowedLocales, sourceLocale: $sourceLocale, authorityMode: $authorityMode)",
            " { site { partitionKey tenantUuid siteUuid origin allowedLocales sourceLocale authorityMode activeConfigVersionUuid revision } error { code message } }",
            "}"
        ),
        ("putAssistantConfigVersion", "PutAssistantConfigVersion") => concat!(
            "mutation PutAssistantConfigVersion($siteUuid: String!, $consentPolicyVersion: String!, $modelProvider: String!, $modelName: String!, $modelTermsVersion: String!, $knowledgeScope: GenericScalar, $allowedLeadFields: [String], $allowedTools: [String], $disclosure: GenericScalar, $sessionExpiryPolicy: GenericScalar) {",
            " putAssistantConfigVersion(siteUuid: $siteUuid, consentPolicyVersion: $consentPolicyVersion, modelProvider: $modelProvider, modelName: $modelName, modelTermsVersion: $modelTermsVersion, knowledgeScope: $knowledgeScope, allowedLeadFields: $allowedLeadFields, allowedTools: $allowedTools, disclosure: $disclosure, sessionExpiryPolicy: $sessionExpiryPolicy)",
            " { assistantConfigVersion { partitionKey configVersionUuid siteUuid versionNo status knowledgeScope allowedLeadFields allowedTools disclosure consentPolicyVersion modelProvider modelTermsVersion sessionExpiryPolicy revision } error { code message } }",
            "}"
        ),
        ("activateAssistantConfig", "ActivateAssistantConfig") => concat!(
            "mutation ActivateAssistantConfig($siteUuid: String!, $configVersionUuid: String!, $expectedRevision: Int) {",
            " activateAssistantConfig(siteUuid: $siteUuid, configVersionUuid: $configVersionUuid, expectedRevision: $expectedRevision)",
            " { site { siteUuid activeConfigVersionUuid revision } assistantConfigVersion { configVersionUuid status revision } replayed error { code message } }",
            "}"
        ),
        ("createAssistantSession", "CreateAssistantSession") => concat!(
            "mutation CreateAssistantSession($siteUuid: String!, $token: String!) {",
            " createAssistantSession(siteUuid: $siteUuid, token: $token)",
            " { assistantSession { partitionKey sessionUuid siteUuid configVersionUuid tokenHash ownerPrincipal status expiresAt expiredAt boundedTaskRefs revision } replayed error { code message } }",
            "}"
        ),
        ("expireAssistantSession", "ExpireAssistantSession") => concat!(
            "mutation ExpireAssistantSession($sessionUuid: String!, $expectedRevision: Int) {",
            " expireAssistantSession(sessionUuid: $sessionUuid, expectedRevision: $expectedRevision)",
            " { assistantSession { sessionUuid status expiredAt revision } replayed error { code message } }",
            "}"
        ),
        ("prepareLeadHandoff", "PrepareLeadHandoff") => concat!(
            "mutation PrepareLeadHandoff($token: String!, $consentPolicyVersion: String!, $confirmedPayload: GenericScalar!, $submissionKey: String) {",
            " prepareLeadHandoff(token: $token, consentPolicyVersion: $consentPolicyVersion, confirmedPayload: $confirmedPayload, submissionKey: $submissionKey)",
            " { leadHandoff { partitionKey handoffUuid sessionUuid siteUuid marketingConnectionUuid submissionKey confirmedPayloadHmac consentPolicyVersion remoteReceiptReference recoveryState revision createdAt updatedAt } replayed error { code message } }",
            "}"
        ),
        ("recordLeadHandoffOutcome", "RecordLeadHandoffOutcome") => concat!(
            "mutation RecordLeadHandoffOutcome($handoffUuid: String!, $outcome: String!, $remoteReceiptReference: String, $expectedRevision: Int) {",
            " recordLeadHandoffOutcome(handoffUuid: $handoffUuid, outcome: $outcome, remoteReceiptReference: $remoteReceiptReference, expectedRevision: $expectedRevision)",
            " { leadHandoff { partitionKey handoffUuid sessionUuid siteUuid marketingConnectionUuid submissionKey confirmedPayloadHmac consentPolicyVersion remoteReceiptReference recoveryState revision updatedAt } replayed error { code message } }",
            "}"
        ),
        ("reconcileLeadHandoff", "ReconcileLeadHandoff") => concat!(
            "mutation ReconcileLeadHandoff($handoffUuid: String!, $receiptFound: Boolean, $remoteReceiptReference: String, $expectedRevision: Int) {",
            " reconcileLeadHandoff(handoffUuid: $handoffUuid, receiptFound: $receiptFound, remoteReceiptReference: $remoteReceiptReference, expectedRevision: $expectedRevision)",
            " { leadHandoff { partitionKey handoffUuid sessionUuid siteUuid marketingConnectionUuid submissionKey confirmedPayloadHmac consentPolicyVersion remoteReceiptReference recoveryState revision updatedAt } replayed error { code message } }",
            "}"
        ),
        ("leadHandoff", "LeadHandoff") => concat!(
            "query LeadHandoff($handoffUuid: String!) {",
            " leadHandoff(handoffUuid: $handoffUuid)",
            " { leadHandoff { partitionKey handoffUuid sessionUuid siteUuid marketingConnectionUuid submissionKey confirmedPayloadHmac consentPolicyVersion remoteReceiptReference recoveryState revision createdAt updatedAt } }",
            "}"
        ),
        ("putContentDraft", "PutContentDraft") => concat!(
            "mutation PutContentDraft($documentUuid: String, $siteUuid: String, $collectionUuid: String, $slug: String, $title: String, $documentType: String, $locale: String, $content: JSONString!, $expectedRevision: Int) {",
            " putContentDraft(documentUuid: $documentUuid, siteUuid: $siteUuid, collectionUuid: $collectionUuid, slug: $slug, title: $title, documentType: $documentType, locale: $locale, content: $content, expectedRevision: $expectedRevision)",
            " { contentDocument { partitionKey documentUuid siteUuid collectionUuid slug title documentType source revision } localeContent { partitionKey localeContentUuid siteUuid documentUuid locale status content revision source } error { code message } }",
            "}"
        ),
        ("createContentVersion", "CreateContentVersion") => concat!(
            "mutation CreateContentVersion($documentUuid: String!, $locale: String, $content: JSONString, $sourceType: String, $sourceRef: String, $sourceHash: String) {",
            " createContentVersion(documentUuid: $documentUuid, locale: $locale, content: $content, sourceType: $sourceType, sourceRef: $sourceRef, sourceHash: $sourceHash)",
            " { contentVersion { partitionKey versionUuid siteUuid documentUuid localeContentUuid locale versionNo contentHash content sourceType sourceRef sourceHash revision } replayed error { code message } }",
            "}"
        ),
        ("importShadowContent", "ImportShadowContent") => concat!(
            "mutation ImportShadowContent($siteUuid: String!, $sourceType: String, $sourceRef: String, $pinnedCommit: String!, $sourceHash: String!, $documents: [JSONString]!) {",
            " importShadowContent(siteUuid: $siteUuid, sourceType: $sourceType, sourceRef: $sourceRef, pinnedCommit: $pinnedCommit, sourceHash: $sourceHash, documents: $documents)",
            " { importBatch { partitionKey batchUuid siteUuid sourceType sourceRef pinnedCommit sourceHash documentCount status dedupeKey revision } replayed error { code message } }",
            "}"
        ),
        ("requestContentReview", "RequestContentReview") => concat!(
            "mutation RequestContentReview($subjectUuid: String!, $subjectType: String, $requestType: String) {",
            " requestContentReview(subjectUuid: $subjectUuid, subjectType: $subjectType, requestType: $requestType)",
            " { decisionRequest { partitionKey requestUuid siteUuid subjectType subjectUuid subjectHash requestType requestedBy status resolvedDecisionUuid revision } replayed error { code message } }",
            "}"
        ),
        // `recordContentDecision` is deliberately absent: decisions are
        // recorded by a person in the workbench, never by this agent
        // runtime (the engine rejects agent principals FORBIDDEN).
        ("contentDocument", "ContentDocument") => concat!(
            "query ContentDocument($documentUuid: ID!) {",
            " contentDocument(documentUuid: $documentUuid)",
            " { contentDocument { partitionKey documentUuid siteUuid collectionUuid slug title documentType source revision } }",
            "}"
        ),
        ("contentDocumentList", "ContentDocumentList") => concat!(
            "query ContentDocumentList($siteUuid: String, $documentType: String, $pageNumber: Int, $limit: Int) {",
            " contentDocumentList(siteUuid: $siteUuid, documentType: $documentType, pageNumber: $pageNumber, limit: $limit)",
            " { pageSize pageNumber total contentDocumentList { partitionKey documentUuid siteUuid collectionUuid slug title documentType source revision } }",
            "}"
        ),
        ("contentDocumentVersionsByDocument", "ContentDocumentVersionsByDocument") => concat!(
            "query ContentDocumentVersionsByDocument($documentUuid: ID!, $pageNumber: Int, $limit: Int) {",
            " contentDocumentVersionsByDocument(documentUuid: $documentUuid, pageNumber: $pageNumber, limit: $limit)",
            " { pageSize pageNumber total contentVersionList { partitionKey versionUuid siteUuid documentUuid localeContentUuid locale versionNo contentHash content sourceType sourceRef sourceHash revision } }",
            "}"
        ),
        ("decisionRequestList", "DecisionRequestList") => concat!(
            "query DecisionRequestList($status: String, $pageNumber: Int, $limit: Int) {",
            " decisionRequestList(status: $status, pageNumber: $pageNumber, limit: $limit)",
            " { pageSize pageNumber total decisionRequestList { partitionKey requestUuid siteUuid subjectType subjectUuid subjectHash requestType requestedBy status resolvedDecisionUuid revision } }",
            "}"
        ),
        _ => return None,
    })
}

/// The static GraphQL document for a frozen operation. Returns
/// `UnsupportedOperation` for anything outside the frozen contract
/// instead of inventing a document.
pub fn graphql_document(operation: &str, field: &str) -> Result<&'static str, WmsError> {
    document(operation, field).ok_or_else(|| {
        WmsError::InvalidInput(format!(
            "operation {operation} is not part of the frozen contract"
        ))
    })
}

// ---------------------------------------------------------------------------
// Typed client
// ---------------------------------------------------------------------------

/// Typed client for the frozen Website Engine contract.
#[derive(Clone)]
pub struct WebsiteEngineClient {
    transport: Arc<dyn Transport>,
}

impl WebsiteEngineClient {
    pub fn new(transport: Arc<dyn Transport>) -> Self {
        Self { transport }
    }

    pub fn transport(&self) -> Arc<dyn Transport> {
        Arc::clone(&self.transport)
    }

    async fn execute<P: DeserializeOwned>(
        &self,
        operation: &'static str,
        field: &'static str,
        variables: Value,
    ) -> Result<P, WmsError> {
        let data = self
            .transport
            .call(GatewayCall {
                operation: operation.to_string(),
                field: field.to_string(),
                variables,
            })
            .await
            .map_err(|failure| WmsError::Transport(failure.to_string()))?;
        let payload = data.get(operation).ok_or_else(|| {
            WmsError::Transport(format!(
                "gateway envelope is missing the {operation} payload"
            ))
        })?;
        serde_json::from_value(payload.clone()).map_err(|error| {
            WmsError::Transport(format!(
                "gateway response for {operation} does not match the frozen contract shape: {error}"
            ))
        })
    }

    pub async fn create_tenant(
        &self,
        args: CreateTenantArgs,
    ) -> Result<(Option<Tenant>, bool), WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<CreateTenantPayload>("createTenant", "CreateTenant", variables)
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok((payload.tenant, payload.replayed.unwrap_or(false))),
        }
    }

    pub async fn create_site(&self, args: CreateSiteArgs) -> Result<Option<Site>, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<CreateSitePayload>("createSite", "CreateSite", variables)
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok(payload.site),
        }
    }

    pub async fn put_assistant_config_version(
        &self,
        args: PutAssistantConfigVersionArgs,
    ) -> Result<Option<AssistantConfigVersion>, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<PutAssistantConfigVersionPayload>(
                "putAssistantConfigVersion",
                "PutAssistantConfigVersion",
                variables,
            )
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok(payload.assistant_config_version),
        }
    }

    pub async fn activate_assistant_config(
        &self,
        args: ActivateAssistantConfigArgs,
    ) -> Result<(Option<Site>, Option<AssistantConfigVersion>, bool), WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<ActivateAssistantConfigPayload>(
                "activateAssistantConfig",
                "ActivateAssistantConfig",
                variables,
            )
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok((
                payload.site,
                payload.assistant_config_version,
                payload.replayed.unwrap_or(false),
            )),
        }
    }

    pub async fn create_assistant_session(
        &self,
        args: CreateAssistantSessionArgs,
    ) -> Result<(Option<AssistantSession>, bool), WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<CreateAssistantSessionPayload>(
                "createAssistantSession",
                "CreateAssistantSession",
                variables,
            )
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok((payload.assistant_session, payload.replayed.unwrap_or(false))),
        }
    }

    pub async fn expire_assistant_session(
        &self,
        args: ExpireAssistantSessionArgs,
    ) -> Result<(), WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        self.execute::<MutationErrorOnly>(
            "expireAssistantSession",
            "ExpireAssistantSession",
            variables,
        )
        .await
        .map(|payload| match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok(()),
        })
        .and_then(std::convert::identity)
    }

    /// `Ok((handoff, replayed))` or a structured contract error
    /// (`CONFLICT` on changed payload with a reused key, and so on).
    pub async fn prepare_lead_handoff(
        &self,
        args: PrepareLeadHandoffArgs,
    ) -> Result<(Option<LeadHandoff>, bool), WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<PrepareLeadHandoffPayload>(
                "prepareLeadHandoff",
                "PrepareLeadHandoff",
                variables,
            )
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok((payload.lead_handoff, payload.replayed.unwrap_or(false))),
        }
    }

    pub async fn record_lead_handoff_outcome(
        &self,
        args: RecordLeadHandoffOutcomeArgs,
    ) -> Result<Option<LeadHandoff>, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<PrepareLeadHandoffPayload>(
                "recordLeadHandoffOutcome",
                "RecordLeadHandoffOutcome",
                variables,
            )
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok(payload.lead_handoff),
        }
    }

    /// `None` for `receipt_found` is forwarded as an omitted argument:
    /// the engine keeps the outcome-unknown write pending with the
    /// structured PENDING_RECONCILIATION payload (CLI exit code 4).
    pub async fn reconcile_lead_handoff(
        &self,
        args: ReconcileLeadHandoffArgs,
    ) -> Result<Option<LeadHandoff>, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<PrepareLeadHandoffPayload>(
                "reconcileLeadHandoff",
                "ReconcileLeadHandoff",
                variables,
            )
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok(payload.lead_handoff),
        }
    }

    pub async fn lead_handoff(
        &self,
        args: LeadHandoffQueryArgs,
    ) -> Result<Option<LeadHandoff>, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<LeadHandoffQueryPayload>("leadHandoff", "LeadHandoff", variables)
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok(payload.lead_handoff),

        }
    }
    pub async fn content_document(
        &self,
        args: ContentDocumentQueryArgs,
    ) -> Result<Option<ContentDocument>, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        self.execute::<Option<ContentDocument>>("contentDocument", "ContentDocument", variables)
            .await
    }

    pub async fn content_document_list(
        &self,
        args: ContentDocumentListArgs,
    ) -> Result<ContentDocumentList, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        self.execute::<ContentDocumentList>("contentDocumentList", "ContentDocumentList", variables)
            .await
    }

    pub async fn content_document_versions_by_document(
        &self,
        args: ContentDocumentVersionsArgs,
    ) -> Result<ContentVersionList, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        self.execute::<ContentVersionList>(
            "contentDocumentVersionsByDocument",
            "ContentDocumentVersionsByDocument",
            variables,
        )
        .await
    }

    pub async fn decision_request_list(
        &self,
        args: DecisionRequestListArgs,
    ) -> Result<DecisionRequestList, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        self.execute::<DecisionRequestList>("decisionRequestList", "DecisionRequestList", variables)
            .await
    }

    /// Propose or revise a content draft. Agent principals are allowed
    /// here: the draft is a proposal, a human reviews it later.
    pub async fn put_content_draft(
        &self,
        args: PutContentDraftArgs,
    ) -> Result<(Option<ContentDocument>, Option<LocaleContent>), WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<PutContentDraftPayload>(
                "putContentDraft",
                "PutContentDraft",
                variables,
            )
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok((payload.content_document, payload.locale_content)),
        }
    }

    pub async fn create_content_version(
        &self,
        args: CreateContentVersionArgs,
    ) -> Result<(Option<ContentVersion>, bool), WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<CreateContentVersionPayload>(
                "createContentVersion",
                "CreateContentVersion",
                variables,
            )
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok((payload.content_version, payload.replayed.unwrap_or(false))),
        }
    }

    pub async fn import_shadow_content(
        &self,
        args: ImportShadowContentArgs,
    ) -> Result<(Option<ImportBatch>, bool), WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<ImportShadowContentPayload>(
                "importShadowContent",
                "ImportShadowContent",
                variables,
            )
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok((payload.import_batch, payload.replayed.unwrap_or(false))),
        }
    }

    pub async fn request_content_review(
        &self,
        args: RequestContentReviewArgs,
    ) -> Result<(Option<DecisionRequest>, bool), WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<RequestContentReviewPayload>(
                "requestContentReview",
                "RequestContentReview",
                variables,
            )
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok((payload.decision_request, payload.replayed.unwrap_or(false))),
        }
    }

    // `recordContentDecision` is intentionally NOT exposed as a
    // client method: deciding a content review is a human act in the
    // workbench. The engine rejects agent principals with FORBIDDEN,
    // and `approved_by` exists on the argument surface only as a
    // rejection trap for forged callers.
}
