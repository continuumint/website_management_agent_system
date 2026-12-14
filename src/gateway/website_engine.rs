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
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;

use std::sync::Arc;

use super::{GatewayCall, Transport};
use crate::exit_codes::{EngineErrorPayload, WmsError};

// The engine's `JSONString` scalar inputs ship as JSON *text* on the
// wire: graphene re-parses the string (`parse_value` requires
// `str`), so a bare JSON object in the variables map is refused.
// Typed callers pass `Value`; these serializers emit its canonical
// text.
fn json_string_input<S: Serializer>(value: &Value, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&value.to_string())
}

fn optional_json_string_input<S: Serializer>(
    value: &Option<Value>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match value {
        Some(inner) => serializer.serialize_some(&inner.to_string()),
        None => serializer.serialize_none(),
    }
}

fn json_string_list_input<S: Serializer>(
    values: &Vec<Value>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(values.iter().map(|value| value.to_string()))
}
fn flexible_json_value(value: Value) -> Value {
    match value {
        // The engine serializes `JSONString` outputs as JSON text;
        // the offline twin returns structured JSON. Accept both.
        Value::String(text) => serde_json::from_str(&text).unwrap_or(Value::String(text)),
        other => other,
    }
}

fn optional_json_value_output<'de, D>(deserializer: D) -> Result<Option<Value>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize as _;
    let value = Value::deserialize(deserializer)?;
    if value.is_null() {
        return Ok(None);
    }
    Ok(Some(flexible_json_value(value)))
}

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
    #[serde(deserialize_with = "optional_json_value_output")]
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
    #[serde(deserialize_with = "optional_json_value_output")]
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

/// Engine `ReleaseManifestType` (contract v0.4, E-06). A frozen,
/// hash-deduped release proposal; `manifestHash` binds the exact
/// item set for the human decision.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct ReleaseManifest {
    pub partition_key: Option<String>,
    pub manifest_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub target_uuid: Option<String>,
    pub title: Option<String>,
    pub status: Option<String>,
    pub manifest_hash: Option<String>,
    pub item_count: Option<i64>,
    pub frozen_by: Option<String>,
    pub frozen_at: Option<String>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

/// Engine `ReleaseManifestListType` page envelope.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct ReleaseManifestList {
    pub page_size: Option<i64>,
    pub page_number: Option<i64>,
    pub total: Option<i64>,
    pub release_manifest_list: Option<Vec<ReleaseManifest>>,
}

/// Engine `ReleaseItemType` — one exact-version binding of a frozen
/// manifest.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct ReleaseItem {
    pub partition_key: Option<String>,
    pub item_uuid: Option<String>,
    pub manifest_uuid: Option<String>,
    pub item_index: Option<i64>,
    pub item_type: Option<String>,
    pub subject_uuid: Option<String>,
    pub subject_hash: Option<String>,
    pub exact_version: Option<String>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

/// Engine `ReleaseItemListType` page envelope.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct ReleaseItemList {
    pub page_size: Option<i64>,
    pub page_number: Option<i64>,
    pub total: Option<i64>,
    pub release_item_list: Option<Vec<ReleaseItem>>,
}

/// Engine `DeployRunType` — one fenced single-writer deploy claim.
/// The plaintext fence token exists only in the `beginDeployRun`
/// response; stored rows carry its SHA-256 hash.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct DeployRun {
    pub partition_key: Option<String>,
    pub deploy_run_uuid: Option<String>,
    pub manifest_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub target_uuid: Option<String>,
    pub manifest_hash: Option<String>,
    pub status: Option<String>,
    pub outcome: Option<String>,
    #[serde(deserialize_with = "optional_json_value_output")]
    pub evidence: Option<Value>,
    pub fence_token: Option<String>,
    pub fence_token_hash: Option<String>,
    pub lease_seconds: Option<i64>,
    pub lease_expires_at: Option<String>,
    pub started_by: Option<String>,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

/// Engine `DeployRunListType` page envelope.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct DeployRunList {
    pub page_size: Option<i64>,
    pub page_number: Option<i64>,
    pub total: Option<i64>,
    pub deploy_run_list: Option<Vec<DeployRun>>,
}

/// Engine `ProviderDeploymentType`. The `signature` is the tenant
/// HMAC over the canonical observation; the observation hash replays.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct ProviderDeployment {
    pub partition_key: Option<String>,
    pub provider_uuid: Option<String>,
    pub deploy_run_uuid: Option<String>,
    pub observation_hash: Option<String>,
    #[serde(deserialize_with = "optional_json_value_output")]
    pub observation: Option<Value>,
    pub signature: Option<String>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}


/// Engine `GEOObservationType` (contract v0.6, E-08). The reported
/// status is stored exactly by the engine (`cited | not-observed |
/// unavailable | not-checked`); unavailability is never converted into
/// a score or a zero, and this struct carries it verbatim.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct GeoObservation {
    pub partition_key: Option<String>,
    pub observation_hash: Option<String>,
    pub observation_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub query_cohort: Option<String>,
    pub locale: Option<String>,
    pub surface: Option<String>,
    pub status: Option<String>,
    pub observed_at: Option<String>,
    pub citation_refs: Option<Vec<String>>,
    #[serde(deserialize_with = "optional_json_value_output")]
    pub evidence_notes: Option<Value>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

/// Engine `GEOObservationListType` page envelope.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct GeoObservationList {
    pub page_size: Option<i64>,
    pub page_number: Option<i64>,
    pub total: Option<i64>,
    pub geo_observation_list: Option<Vec<GeoObservation>>,
}

/// Engine `ContentInsightType`. Windows and confounder notes are
/// stored verbatim by the engine; no causal-improvement field exists.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct ContentInsight {
    pub partition_key: Option<String>,
    pub insight_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub hypothesis: Option<String>,
    pub baseline_window_start: Option<String>,
    pub baseline_window_end: Option<String>,
    pub comparison_window_start: Option<String>,
    pub comparison_window_end: Option<String>,
    pub baseline_content_version_uuid: Option<String>,
    #[serde(deserialize_with = "optional_json_value_output")]
    pub confounder_notes: Option<Value>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

/// Engine `ContentInsightListType` page envelope.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct ContentInsightList {
    pub page_size: Option<i64>,
    pub page_number: Option<i64>,
    pub total: Option<i64>,
    pub content_insight_list: Option<Vec<ContentInsight>>,
}

/// Engine `InsightEvidenceType` (contract v0.8): one row of the
/// insight/evidence join, as recorded at `createContentInsight` time.
/// `evidence_type` is `metrics_snapshot` or `geo_observation`;
/// `evidence_uuid` names the referenced snapshot or observation. The
/// read never aggregates across rows.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct InsightEvidence {
    pub partition_key: Option<String>,
    pub insight_uuid: Option<String>,
    pub evidence_type: Option<String>,
    pub evidence_uuid: Option<String>,
}

/// Engine `EnhancementProposalType`. `status` stays `proposed`: a
/// proposal is an evidence-bound draft routed to human review; it is
/// never accepted or applied on any agent surface.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct EnhancementProposal {
    pub partition_key: Option<String>,
    pub proposal_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub insight_uuid: Option<String>,
    pub baseline_content_version_uuid: Option<String>,
    pub target_content_version_uuid: Option<String>,
    pub proposed_text: Option<String>,
    #[serde(deserialize_with = "optional_json_value_output")]
    pub limitations: Option<Value>,
    pub status: Option<String>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

/// Engine `EnhancementProposalListType` page envelope.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct EnhancementProposalList {
    pub page_size: Option<i64>,
    pub page_number: Option<i64>,
    pub total: Option<i64>,
    pub enhancement_proposal_list: Option<Vec<EnhancementProposal>>,
}

/// Engine `GithubRepositoryType` — an authorized mapping record only:
/// no production, provisioning or provider action of any kind.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct GithubRepository {
    pub partition_key: Option<String>,
    pub repository_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub repo_owner: Option<String>,
    pub repo_name: Option<String>,
    pub mapping_notes: Option<Value>,
    pub duplicate_window_hours: Option<i64>,
    pub status: Option<String>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

/// Engine `GithubRepositoryListType` page envelope.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct GithubRepositoryList {
    pub page_size: Option<i64>,
    pub page_number: Option<i64>,
    pub total: Option<i64>,
    pub github_repository_list: Option<Vec<GithubRepository>>,
}

/// Engine `DomainAssignmentType` — an authorized mapping record only.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct DomainAssignment {
    pub partition_key: Option<String>,
    pub assignment_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub domain: Option<String>,
    pub provider: Option<String>,
    pub mapping_notes: Option<Value>,
    pub duplicate_window_hours: Option<i64>,
    pub status: Option<String>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

/// Engine `DomainAssignmentListType` page envelope.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct DomainAssignmentList {
    pub page_size: Option<i64>,
    pub page_number: Option<i64>,
    pub total: Option<i64>,
    pub domain_assignment_list: Option<Vec<DomainAssignment>>,
}

// ---------------------------------------------------------------------------
// Release integrity arguments (contract v0.4, E-06).
// ---------------------------------------------------------------------------

/// Engine release item shape rendered as one canonical JSON string
/// per item: every item binds its exact version (subject uuid,
/// 64-hex content hash, exact version string).
// ---------------------------------------------------------------------------
// Locales/measurement row types (contract v0.5, SDL-authoritative).
// ---------------------------------------------------------------------------

/// Engine `TranslationPolicyVersionType` — the site's current policy
/// pointer plus the engine-computed locale counts.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct TranslationPolicyVersion {
    pub partition_key: Option<String>,
    pub policy_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub version: Option<i64>,
    pub required_locales: Option<Vec<String>>,
    pub optional_locales: Option<Vec<String>>,
    pub stale_after_hours: Option<i64>,
    pub status: Option<String>,
    pub superseded_by_uuid: Option<String>,
    pub required_locale_count: Option<i64>,
    pub optional_locale_count: Option<i64>,
    pub has_required_locales: Option<bool>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

/// Engine `ArtifactType` — one generated artifact with its provenance.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct Artifact {
    pub partition_key: Option<String>,
    pub artifact_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub kind: Option<String>,
    pub locale: Option<String>,
    pub generated_from_policy_uuid: Option<String>,
    pub generated_from_content_version_uuids: Option<Vec<String>>,
    pub content_hash: Option<String>,
    pub content: Option<String>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

/// Engine `ArtifactListType` page envelope.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct ArtifactList {
    pub page_size: Option<i64>,
    pub page_number: Option<i64>,
    pub total: Option<i64>,
    pub artifact_list: Option<Vec<Artifact>>,
}

/// Engine `AnalyticsConnectionType` — the person-provisioned source
/// mapping read by the agent; `credentialRef` is a reference, never
/// key material.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct AnalyticsConnection {
    pub partition_key: Option<String>,
    pub connection_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub source: Option<String>,
    pub property_ref: Option<String>,
    pub credential_ref: Option<String>,
    #[serde(deserialize_with = "optional_json_value_output")]
    pub mapping_notes: Option<Value>,
    pub duplicate_window_hours: Option<i64>,
    pub status: Option<String>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

/// Engine `AnalyticsConnectionListType` page envelope.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct AnalyticsConnectionList {
    pub page_size: Option<i64>,
    pub page_number: Option<i64>,
    pub total: Option<i64>,
    pub analytics_connection_list: Option<Vec<AnalyticsConnection>>,
}

/// Engine `MetricsSnapshotType` — an analytics window snapshot.
/// `complete` and `missingSources` are persisted exactly (E-ANA-01).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct MetricsSnapshot {
    pub partition_key: Option<String>,
    pub snapshot_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub analytics_connection_uuid: Option<String>,
    pub source: Option<String>,
    pub window_start: Option<String>,
    pub window_end: Option<String>,
    pub timezone: Option<String>,
    #[serde(deserialize_with = "optional_json_value_output")]
    pub data: Option<Value>,
    pub complete: Option<bool>,
    pub missing_sources: Option<Vec<String>>,
    pub snapshot_hash: Option<String>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

/// Engine `MetricsSnapshotListType` page envelope.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct MetricsSnapshotList {
    pub page_size: Option<i64>,
    pub page_number: Option<i64>,
    pub total: Option<i64>,
    pub metrics_snapshot_list: Option<Vec<MetricsSnapshot>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseItemBinding {
    pub item_type: String,
    pub subject_uuid: String,
    pub subject_hash: String,
    pub exact_version: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FreezeReleaseManifestArgs {
    pub site_uuid: String,
    pub target_uuid: String,
    pub title: String,
    /// One canonical JSON string per item (engine contract:
    /// `[JSONString]` entries with exact-version bindings).
    pub items: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BeginDeployRunArgs {
    pub manifest_uuid: String,
    pub expected_manifest_hash: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenewDeployLeaseArgs {
    pub deploy_run_uuid: String,
    /// The plaintext fence token from the run's `beginDeployRun`
    /// response; ships once, never logged or stored by this runtime.
    pub fence_token: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompleteDeployRunArgs {
    pub deploy_run_uuid: String,
    pub fence_token: String,
    /// One of the engine's `DEPLOY_OUTCOMES`: `completed`, `failed`,
    /// `unknown`.
    pub outcome: String,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "optional_json_string_input"
    )]
    pub evidence: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppendProviderDeploymentArgs {
    pub deploy_run_uuid: String,
    pub fence_token: String,
    /// The provider observation as a JSON string; its HMAC is the
    /// signature, so an unsigned callback can never be recorded.
    pub observation: String,
    pub signature: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeployRunsByManifestArgs {
    pub manifest_uuid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_number: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseItemsByManifestArgs {
    pub manifest_uuid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_number: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseManifestQueryArgs {
    pub manifest_uuid: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseManifestListArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_number: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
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
/// Engine `leadHandoffList` arguments (SDL-authoritative, contract
/// v0.2/§7): parked handoffs sweep by recovery state and site.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LeadHandoffListArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery_state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_uuid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_uuid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_number: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

/// Engine `leadHandoffList` page envelope (SDL field `leadHandoffList`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct LeadHandoffList {
    pub page_size: Option<i64>,
    pub page_number: Option<i64>,
    pub total: Option<i64>,
    pub lead_handoff_list: Option<Vec<LeadHandoff>>,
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
    #[serde(serialize_with = "json_string_input")]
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
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "optional_json_string_input"
    )]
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
    /// One document entry (engine contract: `[JSONString]` entries
    /// with at least `slug`).
    #[serde(serialize_with = "json_string_list_input")]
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

// -- improvement/operations arguments (contract v0.6, E-08) ----------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GeoObservationListArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_uuid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_number: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentInsightListArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_uuid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_number: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InsightEvidenceForInsightArgs {
    pub insight_uuid: String,
    /// Accepted by the engine's v0.8 field for forward compatibility
    /// and ignored: the read returns every row of one insight.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_number: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnhancementProposalListArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_uuid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_number: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GithubRepositoryListArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_uuid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_number: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DomainAssignmentListArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_uuid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_number: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

/// Record one GEO citation observation. `status` is persisted exactly
/// by the engine (`cited | not-observed | unavailable | not-checked`);
/// unavailability is never converted into a visibility score or a zero.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordGeoObservationArgs {
    pub site_uuid: String,
    pub query_cohort: String,
    pub status: String,
    /// Optional provenance; the frozen contract list type is non-null.
    pub citation_refs: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<String>,
    /// Persisted verbatim by the engine, never interpreted.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "optional_json_string_input"
    )]
    pub evidence_notes: Option<Value>,
}

/// Interpret recorded evidence. Windows and confounder notes are
/// stored verbatim by the engine, and no causal-improvement field
/// exists on the payload; the hypothesis stays a non-causal statement.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateContentInsightArgs {
    pub site_uuid: String,
    pub hypothesis: String,
    pub geo_observation_uuids: Vec<String>,
    pub metrics_snapshot_uuids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseline_window_start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseline_window_end: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comparison_window_start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comparison_window_end: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseline_content_version_uuid: Option<String>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "optional_json_string_input"
    )]
    pub confounder_notes: Option<Value>,
}

/// Author an evidence-bound enhancement draft bound to the exact
/// insight and baseline version. A proposal is routed to human review;
/// proposing text is the agent's authorship, never a decision.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateEnhancementProposalArgs {
    pub site_uuid: String,
    pub insight_uuid: String,
    pub baseline_content_version_uuid: String,
    pub proposed_text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_content_version_uuid: Option<String>,
    /// Stored verbatim with the draft; the limits of the evidence.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "optional_json_string_input"
    )]
    pub limitations: Option<Value>,
}

// ---------------------------------------------------------------------------
// Social surface (contract v0.7, E-09).
//
// Agent-allowed authoring and publication-driving ops only.
// `linkSocialAccount` is a person-only provisioning surface (the
// engine FORBIDDEN-guards it for agent principals), so no argument
// struct, payload or client method exists for it here; the agent
// reads the resulting connections through `socialAccountsBySite`.
// ---------------------------------------------------------------------------

/// Engine `SocialAccountConnectionType`: a person-recorded platform
/// binding; `credential_ref` is a reference, never the secret.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct SocialAccountConnection {
    pub partition_key: Option<String>,
    pub connection_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub tenant_uuid: Option<String>,
    pub platform: Option<String>,
    pub account_handle: Option<String>,
    pub credential_ref: Option<String>,
    pub mapping_notes: Option<Value>,
    pub status: Option<String>,
    pub linked_by: Option<String>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct SocialAccountConnectionList {
    pub page_size: Option<i64>,
    pub page_number: Option<i64>,
    pub total: Option<i64>,
    pub social_account_connection_list: Option<Vec<SocialAccountConnection>>,
}

/// Engine `SocialPostDraftType`: a revisable draft; freezing copies
/// it into an immutable version.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct SocialPostDraft {
    pub partition_key: Option<String>,
    pub draft_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub tenant_uuid: Option<String>,
    pub platform: Option<String>,
    pub body: Option<String>,
    pub media_refs: Option<Vec<String>>,
    pub link_metadata: Option<Value>,
    pub status: Option<String>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct SocialPostDraftList {
    pub page_size: Option<i64>,
    pub page_number: Option<i64>,
    pub total: Option<i64>,
    pub social_post_draft_list: Option<Vec<SocialPostDraft>>,
}

/// Engine `SocialPostVersionType`: an immutable frozen copy carrying
/// the platform-bound `post_hash`; decisions bind this hash, so a
/// later draft edit freezes to a different (unauthorized) hash.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct SocialPostVersion {
    pub partition_key: Option<String>,
    pub version_uuid: Option<String>,
    pub draft_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub tenant_uuid: Option<String>,
    pub platform: Option<String>,
    pub body: Option<String>,
    pub media_refs: Option<Vec<String>>,
    pub link_metadata: Option<Value>,
    pub post_hash: Option<String>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct SocialPostVersionList {
    pub page_size: Option<i64>,
    pub page_number: Option<i64>,
    pub total: Option<i64>,
    pub social_post_version_list: Option<Vec<SocialPostVersion>>,
}

/// Engine `SocialPublicationType`: one fenced claim per (version,
/// destination). `fence_token` is present ONLY on the begin response;
/// the engine stores just its hash.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct SocialPublication {
    pub partition_key: Option<String>,
    pub publication_uuid: Option<String>,
    pub version_uuid: Option<String>,
    pub draft_uuid: Option<String>,
    pub site_uuid: Option<String>,
    pub destination: Option<String>,
    pub platform: Option<String>,
    pub post_hash: Option<String>,
    pub status: Option<String>,
    pub outcome: Option<String>,
    pub provider_refs: Option<Vec<String>>,
    #[serde(deserialize_with = "optional_json_value_output")]
    pub observation_evidence: Option<Value>,
    pub fence_token: Option<String>,
    pub fence_token_hash: Option<String>,
    #[serde(deserialize_with = "optional_json_value_output")]
    pub reconciliation: Option<Value>,
    pub lease_seconds: Option<i64>,
    pub lease_expires_at: Option<String>,
    pub started_by: Option<String>,
    pub completed_at: Option<String>,
    pub revision: Option<i64>,
    pub created_by: Option<String>,
    pub created_at: Option<String>,
    pub updated_by: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct SocialPublicationList {
    pub page_size: Option<i64>,
    pub page_number: Option<i64>,
    pub total: Option<i64>,
    pub social_publication_list: Option<Vec<SocialPublication>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SocialPostDraftsBySiteArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_uuid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_number: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SocialPostVersionsByDraftArgs {
    pub draft_uuid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_number: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SocialPublicationsByVersionArgs {
    pub version_uuid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_number: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SocialAccountsBySiteArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_uuid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_number: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

/// Author one social post draft. The platform is one of the engine's
/// `SOCIAL_PLATFORMS` (linkedin|x|bluesky, else CONFLICT); media refs
/// are required by the SDL (may be empty).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateSocialPostDraftArgs {
    pub site_uuid: String,
    pub platform: String,
    pub body: String,
    pub media_refs: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_metadata: Option<Value>,
}

/// Freeze one draft into an immutable version. A stale draft
/// revision is STALE_SUBJECT; an identical content freeze replays.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FreezeSocialPostVersionArgs {
    pub draft_uuid: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_draft_revision: Option<i64>,
}

/// Begin one fenced publication claim for (version, destination).
/// The engine requires a recorded human approve decision whose
/// subject hash equals the exact post hash AND whose destination
/// equals this destination; the agent never fabricates one.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BeginSocialPublicationArgs {
    pub version_uuid: String,
    pub destination: String,
    pub expected_post_hash: String,
}

/// Record one fenced worker observation. `result` is one of the
/// engine's `PUBLICATION_RESULTS` (posted|failed|unknown); `unknown`
/// parks the publication in pending_reconciliation (never a
/// failure). Posted requires a durable provider ref.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordSocialPublicationObservationArgs {
    pub publication_uuid: String,
    /// The plaintext fence token from the begin response; ships once.
    pub fence_token: String,
    pub result: String,
    pub provider_refs: Vec<String>,
    #[serde(serialize_with = "json_string_input")]
    pub observation: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

/// Reconcile one parked publication. `finding` is one of the engine's
/// `RECONCILIATION_FINDINGS`: posted resolves, not-found and
/// still-ambiguous record evidence but keep the publication parked
/// (absence cannot be proven).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconcileSocialPublicationArgs {
    pub publication_uuid: String,
    pub fence_token: String,
    pub finding: String,
    pub provider_refs: Vec<String>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "optional_json_string_input"
    )]
    pub evidence: Option<Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateSocialPostDraftPayload {
    pub social_post_draft: Option<SocialPostDraft>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FreezeSocialPostVersionPayload {
    pub social_post_version: Option<SocialPostVersion>,
    pub replayed: Option<bool>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BeginSocialPublicationPayload {
    pub social_publication: Option<SocialPublication>,
    pub replayed: Option<bool>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecordSocialPublicationObservationPayload {
    pub social_publication: Option<SocialPublication>,
    pub replayed: Option<bool>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReconcileSocialPublicationPayload {
    pub social_publication: Option<SocialPublication>,
    pub error: Option<EngineErrorPayload>,
}

// Mutation payloads for the v0.6 improvement/operations surface (frozen shapes).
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
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FreezeReleaseManifestPayload {
    pub release_manifest: Option<ReleaseManifest>,
    pub replayed: Option<bool>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BeginDeployRunPayload {
    pub deploy_run: Option<DeployRun>,
    pub replayed: Option<bool>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RenewDeployLeasePayload {
    pub deploy_run: Option<DeployRun>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompleteDeployRunPayload {
    pub deploy_run: Option<DeployRun>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AppendProviderDeploymentPayload {
    pub provider_deployment: Option<ProviderDeployment>,
    pub replayed: Option<bool>,
    pub error: Option<EngineErrorPayload>,
}

// ---------------------------------------------------------------------------
// Improvement/operations payloads (frozen shapes, contract v0.6).

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecordGeoObservationPayload {
    pub geo_observation: Option<GeoObservation>,
    pub replayed: Option<bool>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateContentInsightPayload {
    pub content_insight: Option<ContentInsight>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateEnhancementProposalPayload {
    pub enhancement_proposal: Option<EnhancementProposal>,
    pub error: Option<EngineErrorPayload>,
}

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
        // SDL single-read shape: the handoff type comes back directly
        // (no wrapper object and no payload-level error field).
        ("leadHandoff", "LeadHandoff") => concat!(
            "query LeadHandoff($handoffUuid: String!) {",
            " leadHandoff(handoffUuid: $handoffUuid)",
            " { partitionKey handoffUuid sessionUuid siteUuid marketingConnectionUuid submissionKey confirmedPayloadHmac consentPolicyVersion remoteReceiptReference recoveryState revision createdAt updatedAt }",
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
        // SDL single-read shape: the document type comes back
        // directly (no wrapper object and no payload-level error).
        ("contentDocument", "ContentDocument") => concat!(
            "query ContentDocument($documentUuid: ID!) {",
            " contentDocument(documentUuid: $documentUuid)",
            " { partitionKey documentUuid siteUuid collectionUuid slug title documentType source revision }",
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
        ("freezeReleaseManifest", "FreezeReleaseManifest") => concat!(
            "mutation FreezeReleaseManifest($siteUuid: String!, $targetUuid: String!, $title: String!, $items: [String]!) {",
            " freezeReleaseManifest(siteUuid: $siteUuid, targetUuid: $targetUuid, title: $title, items: $items)",
            " { releaseManifest { partitionKey manifestUuid siteUuid targetUuid title status manifestHash itemCount frozenBy frozenAt revision } replayed error { code message } }",
            "}"
        ),
        ("beginDeployRun", "BeginDeployRun") => concat!(
            "mutation BeginDeployRun($manifestUuid: ID!, $expectedManifestHash: String!) {",
            " beginDeployRun(manifestUuid: $manifestUuid, expectedManifestHash: $expectedManifestHash)",
            " { deployRun { partitionKey deployRunUuid manifestUuid siteUuid targetUuid manifestHash status outcome evidence fenceToken fenceTokenHash leaseSeconds leaseExpiresAt startedBy startedAt completedAt revision } replayed error { code message } }",
            "}"
        ),
        ("renewDeployLease", "RenewDeployLease") => concat!(
            "mutation RenewDeployLease($deployRunUuid: ID!, $fenceToken: String!) {",
            " renewDeployLease(deployRunUuid: $deployRunUuid, fenceToken: $fenceToken)",
            " { deployRun { partitionKey deployRunUuid manifestUuid siteUuid targetUuid manifestHash status outcome evidence fenceTokenHash leaseSeconds leaseExpiresAt startedBy startedAt completedAt revision } error { code message } }",
            "}"
        ),
        ("completeDeployRun", "CompleteDeployRun") => concat!(
            "mutation CompleteDeployRun($deployRunUuid: ID!, $fenceToken: String!, $outcome: String!, $evidence: JSONString) {",
            " completeDeployRun(deployRunUuid: $deployRunUuid, fenceToken: $fenceToken, outcome: $outcome, evidence: $evidence)",
            " { deployRun { partitionKey deployRunUuid manifestUuid siteUuid targetUuid manifestHash status outcome evidence fenceTokenHash leaseSeconds leaseExpiresAt startedBy startedAt completedAt revision } error { code message } }",
            "}"
        ),
        ("appendProviderDeployment", "AppendProviderDeployment") => concat!(
            "mutation AppendProviderDeployment($deployRunUuid: ID!, $fenceToken: String!, $observation: JSONString!, $signature: String!) {",
            " appendProviderDeployment(deployRunUuid: $deployRunUuid, fenceToken: $fenceToken, observation: $observation, signature: $signature)",
            " { providerDeployment { partitionKey providerUuid deployRunUuid observationHash observation signature revision } replayed error { code message } }",
            "}"
        ),
        // The SDL returns the manifest type directly for this read
        // (no wrapper object and no payload-level error field).
        ("releaseManifest", "ReleaseManifest") => concat!(
            "query ReleaseManifest($manifestUuid: ID!) {",
            " releaseManifest(manifestUuid: $manifestUuid)",
            " { partitionKey manifestUuid siteUuid targetUuid title status manifestHash itemCount frozenBy frozenAt revision }",
            "}"
        ),
        ("releaseManifestList", "ReleaseManifestList") => concat!(
            "query ReleaseManifestList($status: String, $pageNumber: Int, $limit: Int) {",
            " releaseManifestList(status: $status, pageNumber: $pageNumber, limit: $limit)",
            " { pageSize pageNumber total releaseManifestList { partitionKey manifestUuid siteUuid targetUuid title status manifestHash itemCount frozenBy frozenAt revision } }",
            "}"
        ),
        ("releaseItemsByManifest", "ReleaseItemsByManifest") => concat!(
            "query ReleaseItemsByManifest($manifestUuid: ID!, $pageNumber: Int, $limit: Int) {",
            " releaseItemsByManifest(manifestUuid: $manifestUuid, pageNumber: $pageNumber, limit: $limit)",
            " { pageSize pageNumber total releaseItemList { partitionKey itemUuid manifestUuid itemIndex itemType subjectUuid subjectHash exactVersion revision } }",
            "}"
        ),
        ("deployRunsByManifest", "DeployRunsByManifest") => concat!(
            "query DeployRunsByManifest($manifestUuid: ID!, $pageNumber: Int, $limit: Int) {",
            " deployRunsByManifest(manifestUuid: $manifestUuid, pageNumber: $pageNumber, limit: $limit)",
            " { pageSize pageNumber total deployRunList { partitionKey deployRunUuid manifestUuid siteUuid targetUuid manifestHash status outcome evidence fenceTokenHash leaseSeconds leaseExpiresAt startedBy startedAt completedAt revision } }",
            "}"
        ),
        ("recordGeoObservation", "RecordGEOObservation") => concat!(
            "mutation RecordGEOObservation($siteUuid: String!, $queryCohort: String!, $status: String!, $citationRefs: [String]!, $locale: String, $surface: String, $observedAt: DateTime, $evidenceNotes: JSONString) {",
            " recordGeoObservation(siteUuid: $siteUuid, queryCohort: $queryCohort, status: $status, citationRefs: $citationRefs, locale: $locale, surface: $surface, observedAt: $observedAt, evidenceNotes: $evidenceNotes)",
            " { geoObservation { partitionKey observationHash observationUuid siteUuid queryCohort locale surface status observedAt citationRefs evidenceNotes revision } replayed error { code message } }",
            "}"
        ),
        ("createContentInsight", "CreateContentInsight") => concat!(
            "mutation CreateContentInsight($siteUuid: String!, $hypothesis: String!, $geoObservationUuids: [String]!, $metricsSnapshotUuids: [String]!, $baselineWindowStart: DateTime, $baselineWindowEnd: DateTime, $comparisonWindowStart: DateTime, $comparisonWindowEnd: DateTime, $baselineContentVersionUuid: String, $confounderNotes: JSONString) {",
            " createContentInsight(siteUuid: $siteUuid, hypothesis: $hypothesis, geoObservationUuids: $geoObservationUuids, metricsSnapshotUuids: $metricsSnapshotUuids, baselineWindowStart: $baselineWindowStart, baselineWindowEnd: $baselineWindowEnd, comparisonWindowStart: $comparisonWindowStart, comparisonWindowEnd: $comparisonWindowEnd, baselineContentVersionUuid: $baselineContentVersionUuid, confounderNotes: $confounderNotes)",
            " { contentInsight { partitionKey insightUuid siteUuid hypothesis baselineWindowStart baselineWindowEnd comparisonWindowStart comparisonWindowEnd baselineContentVersionUuid confounderNotes revision } error { code message } }",
            "}"
        ),
        ("createEnhancementProposal", "CreateEnhancementProposal") => concat!(
            "mutation CreateEnhancementProposal($siteUuid: String!, $insightUuid: String!, $baselineContentVersionUuid: String!, $proposedText: String!, $targetContentVersionUuid: String, $limitations: JSONString) {",
            " createEnhancementProposal(siteUuid: $siteUuid, insightUuid: $insightUuid, baselineContentVersionUuid: $baselineContentVersionUuid, proposedText: $proposedText, targetContentVersionUuid: $targetContentVersionUuid, limitations: $limitations)",
            " { enhancementProposal { partitionKey proposalUuid siteUuid insightUuid baselineContentVersionUuid targetContentVersionUuid proposedText limitations status revision } error { code message } }",
            "}"
        ),
        // `acceptEnhancementProposal`, `linkGithubRepository` and
        // `assignDomain` are deliberately absent: acceptance is a
        // HUMAN-ONLY mutation (HUMAN_DECISION_MUTATIONS), and repository/
        // domain provisioning is person-only (provisioning is never
        // agent-allowed). The engine rejects agent principals with
        // FORBIDDEN, and `approvedBy` exists on `acceptEnhancementProposal`
        // only as a rejection trap for forged callers.
        ("geoObservationList", "GEOObservationList") => concat!(
            "query GEOObservationList($siteUuid: String, $status: String, $pageNumber: Int, $limit: Int) {",
            " geoObservationList(siteUuid: $siteUuid, status: $status, pageNumber: $pageNumber, limit: $limit)",
            " { pageSize pageNumber total geoObservationList { partitionKey observationHash observationUuid siteUuid queryCohort locale surface status observedAt citationRefs evidenceNotes revision } }",
            "}"
        ),
        ("contentInsightList", "ContentInsightList") => concat!(
            "query ContentInsightList($siteUuid: String, $pageNumber: Int, $limit: Int) {",
            " contentInsightList(siteUuid: $siteUuid, pageNumber: $pageNumber, limit: $limit)",
            " { pageSize pageNumber total contentInsightList { partitionKey insightUuid siteUuid hypothesis baselineWindowStart baselineWindowEnd comparisonWindowStart comparisonWindowEnd baselineContentVersionUuid confounderNotes revision } }",
            "}"
        ),
        ("insightEvidenceForInsight", "InsightEvidence") => concat!(
            "query InsightEvidenceForInsight($insightUuid: ID!, $pageNumber: Int, $limit: Int) {",
            " insightEvidenceForInsight(insightUuid: $insightUuid, pageNumber: $pageNumber, limit: $limit)",
            " { partitionKey insightUuid evidenceType evidenceUuid }",
            "}"
        ),
        ("enhancementProposalList", "EnhancementProposalList") => concat!(
            "query EnhancementProposalList($siteUuid: String, $status: String, $pageNumber: Int, $limit: Int) {",
            " enhancementProposalList(siteUuid: $siteUuid, status: $status, pageNumber: $pageNumber, limit: $limit)",
            " { pageSize pageNumber total enhancementProposalList { partitionKey proposalUuid siteUuid insightUuid baselineContentVersionUuid targetContentVersionUuid proposedText limitations status revision } }",
            "}"
        ),
        ("githubRepositoryList", "GithubRepositoryList") => concat!(
            "query GithubRepositoryList($siteUuid: String, $pageNumber: Int, $limit: Int) {",
            " githubRepositoryList(siteUuid: $siteUuid, pageNumber: $pageNumber, limit: $limit)",
            " { pageSize pageNumber total githubRepositoryList { partitionKey repositoryUuid siteUuid repoOwner repoName mappingNotes duplicateWindowHours status revision } }",
            "}"
        ),
        ("domainAssignmentList", "DomainAssignmentList") => concat!(
            "query DomainAssignmentList($siteUuid: String, $pageNumber: Int, $limit: Int) {",
            " domainAssignmentList(siteUuid: $siteUuid, pageNumber: $pageNumber, limit: $limit)",
            " { pageSize pageNumber total domainAssignmentList { partitionKey assignmentUuid siteUuid domain provider mappingNotes duplicateWindowHours status revision } }",
            "}"
        ),
        // Locales/measurement surface (contract v0.5): reads and
        // agent-allowed contract mutations only. Secret-shaped
        // credential values are rejected engine-side; snapshots keep
        // `complete` and `missingSources` verbatim (E-ANA-01).
        ("translationPolicyForSite", "TranslationPolicyVersion") => concat!(
            "query TranslationPolicyVersion($siteUuid: String!) {",
            " translationPolicyForSite(siteUuid: $siteUuid)",
            " { partitionKey policyUuid siteUuid version requiredLocales optionalLocales staleAfterHours status supersededByUuid requiredLocaleCount optionalLocaleCount hasRequiredLocales revision }",
            "}"
        ),
        ("artifactList", "ArtifactList") => concat!(
            "query ArtifactList($siteUuid: String, $kind: String, $pageNumber: Int, $limit: Int) {",
            " artifactList(siteUuid: $siteUuid, kind: $kind, pageNumber: $pageNumber, limit: $limit)",
            " { pageSize pageNumber total artifactList { partitionKey artifactUuid siteUuid kind locale generatedFromPolicyUuid generatedFromContentVersionUuids contentHash content revision } }",
            "}"
        ),
        ("analyticsConnectionList", "AnalyticsConnectionList") => concat!(
            "query AnalyticsConnectionList($siteUuid: String, $pageNumber: Int, $limit: Int) {",
            " analyticsConnectionList(siteUuid: $siteUuid, pageNumber: $pageNumber, limit: $limit)",
            " { pageSize pageNumber total analyticsConnectionList { partitionKey connectionUuid siteUuid source propertyRef credentialRef mappingNotes duplicateWindowHours status revision } }",
            "}"
        ),
        ("metricsSnapshotList", "MetricsSnapshotList") => concat!(
            "query MetricsSnapshotList($siteUuid: String, $source: String, $pageNumber: Int, $limit: Int) {",
            " metricsSnapshotList(siteUuid: $siteUuid, source: $source, pageNumber: $pageNumber, limit: $limit)",
            " { pageSize pageNumber total metricsSnapshotList { partitionKey snapshotUuid siteUuid analyticsConnectionUuid source windowStart windowEnd timezone data complete missingSources snapshotHash revision } }",
            "}"
        ),
        ("leadHandoffList", "LeadHandoffList") => concat!(
            "query LeadHandoffList($recoveryState: String, $sessionUuid: String, $siteUuid: String, $pageNumber: Int, $limit: Int) {",
            " leadHandoffList(recoveryState: $recoveryState, sessionUuid: $sessionUuid, siteUuid: $siteUuid, pageNumber: $pageNumber, limit: $limit)",
            " { pageSize pageNumber total leadHandoffList { partitionKey handoffUuid sessionUuid siteUuid marketingConnectionUuid submissionKey confirmedPayloadHmac consentPolicyVersion remoteReceiptReference recoveryState revision createdBy createdAt updatedBy updatedAt } }",
            "}"
        ),
        ("putTranslationPolicyVersion", "PutTranslationPolicyVersion") => concat!(
            "mutation PutTranslationPolicyVersion($siteUuid: String!, $requiredLocales: [String]!, $optionalLocales: [String]!, $staleAfterHours: Int, $expectedRevision: Int) {",
            " putTranslationPolicyVersion(siteUuid: $siteUuid, requiredLocales: $requiredLocales, optionalLocales: $optionalLocales, staleAfterHours: $staleAfterHours, expectedRevision: $expectedRevision)",
            " { translationPolicyVersion { partitionKey policyUuid siteUuid version requiredLocales optionalLocales staleAfterHours status supersededByUuid requiredLocaleCount optionalLocaleCount hasRequiredLocales revision } error { code message } }",
            "}"
        ),
        ("putArtifact", "PutArtifact") => concat!(
            "mutation PutArtifact($siteUuid: String!, $kind: String!, $locale: String, $generatedFromPolicyUuid: String, $generatedFromContentVersionUuids: [String]!, $content: String!) {",
            " putArtifact(siteUuid: $siteUuid, kind: $kind, locale: $locale, generatedFromPolicyUuid: $generatedFromPolicyUuid, generatedFromContentVersionUuids: $generatedFromContentVersionUuids, content: $content)",
            " { artifact { partitionKey artifactUuid siteUuid kind locale generatedFromPolicyUuid generatedFromContentVersionUuids contentHash content revision } replayed error { code message } }",
            "}"
        ),
        ("createAnalyticsConnection", "CreateAnalyticsConnection") => concat!(
            "mutation CreateAnalyticsConnection($siteUuid: String!, $source: String!, $propertyRef: String!, $credentialRef: String!, $mappingNotes: JSONString, $duplicateWindowHours: Int) {",
            " createAnalyticsConnection(siteUuid: $siteUuid, source: $source, propertyRef: $propertyRef, credentialRef: $credentialRef, mappingNotes: $mappingNotes, duplicateWindowHours: $duplicateWindowHours)",
            " { analyticsConnection { partitionKey connectionUuid siteUuid source propertyRef credentialRef mappingNotes duplicateWindowHours status revision } replayed error { code message } }",
            "}"
        ),
        ("recordMetricsSnapshot", "RecordMetricsSnapshot") => concat!(
            "mutation RecordMetricsSnapshot($siteUuid: String!, $source: String!, $windowStart: DateTime, $windowEnd: DateTime, $timezone: String!, $data: JSONString!, $complete: Boolean!, $missingSources: [String]!, $analyticsConnectionUuid: String!) {",
            " recordMetricsSnapshot(siteUuid: $siteUuid, source: $source, windowStart: $windowStart, windowEnd: $windowEnd, timezone: $timezone, data: $data, complete: $complete, missingSources: $missingSources, analyticsConnectionUuid: $analyticsConnectionUuid)",
            " { metricsSnapshot { partitionKey snapshotUuid siteUuid analyticsConnectionUuid source windowStart windowEnd timezone data complete missingSources snapshotHash revision } replayed error { code message } }",
            "}"
        ),
        // Social surface (contract v0.7, E-09): agent-allowed ops
        // only; `linkSocialAccount` stays person-only and has no
        // document here.
        ("createSocialPostDraft", "CreateSocialPostDraft") => concat!(
            "mutation CreateSocialPostDraft($siteUuid: String!, $platform: String!, $body: String!, $mediaRefs: [String]!, $linkMetadata: JSONString) {",
            " createSocialPostDraft(siteUuid: $siteUuid, platform: $platform, body: $body, mediaRefs: $mediaRefs, linkMetadata: $linkMetadata)",
            " { socialPostDraft { partitionKey draftUuid siteUuid tenantUuid platform body mediaRefs linkMetadata status revision } error { code message } }",
            "}"
        ),
        ("freezeSocialPostVersion", "FreezeSocialPostVersion") => concat!(
            "mutation FreezeSocialPostVersion($draftUuid: ID!, $expectedDraftRevision: Int) {",
            " freezeSocialPostVersion(draftUuid: $draftUuid, expectedDraftRevision: $expectedDraftRevision)",
            " { socialPostVersion { partitionKey versionUuid draftUuid siteUuid platform body mediaRefs linkMetadata postHash revision } replayed error { code message } }",
            "}"
        ),
        ("beginSocialPublication", "BeginSocialPublication") => concat!(
            "mutation BeginSocialPublication($versionUuid: ID!, $destination: String!, $expectedPostHash: String!) {",
            " beginSocialPublication(versionUuid: $versionUuid, destination: $destination, expectedPostHash: $expectedPostHash)",
 " { socialPublication { partitionKey publicationUuid versionUuid destination platform postHash status fenceToken fenceTokenHash leaseSeconds } replayed error { code message } }",
"}"
        ),
        ("recordSocialPublicationObservation", "RecordSocialPublicationObservation") => concat!(
            "mutation RecordSocialPublicationObservation($publicationUuid: ID!, $fenceToken: String!, $result: String!, $providerRefs: [String]!, $observation: JSONString!, $signature: String) {",
            " recordSocialPublicationObservation(publicationUuid: $publicationUuid, fenceToken: $fenceToken, result: $result, providerRefs: $providerRefs, observation: $observation, signature: $signature)",
            " { socialPublication { partitionKey publicationUuid status outcome providerRefs observationEvidence fenceTokenHash revision } replayed error { code message } }",
            "}"
        ),
        ("reconcileSocialPublication", "ReconcileSocialPublication") => concat!(
            "mutation ReconcileSocialPublication($publicationUuid: ID!, $fenceToken: String!, $finding: String!, $providerRefs: [String]!, $evidence: JSONString) {",
            " reconcileSocialPublication(publicationUuid: $publicationUuid, fenceToken: $fenceToken, finding: $finding, providerRefs: $providerRefs, evidence: $evidence)",
 " { socialPublication { partitionKey publicationUuid status outcome providerRefs observationEvidence fenceTokenHash completedAt reconciliation revision } error { code message } }",
"}"
        ),
        ("socialPostDraftsBySite", "SocialPostDraftList") => concat!(
            "query SocialPostDraftList($siteUuid: String, $pageNumber: Int, $limit: Int) {",
            " socialPostDraftsBySite(siteUuid: $siteUuid, pageNumber: $pageNumber, limit: $limit)",
            " { pageSize pageNumber total socialPostDraftList { partitionKey draftUuid siteUuid platform body mediaRefs status revision } }",
            "}"
        ),
        ("socialPostVersionsByDraft", "SocialPostVersionList") => concat!(
            "query SocialPostVersionList($draftUuid: ID!, $pageNumber: Int, $limit: Int) {",
            " socialPostVersionsByDraft(draftUuid: $draftUuid, pageNumber: $pageNumber, limit: $limit)",
            " { pageSize pageNumber total socialPostVersionList { partitionKey versionUuid draftUuid platform body postHash revision } }",
            "}"
        ),
        ("socialPublicationsByVersion", "SocialPublicationList") => concat!(
            "query SocialPublicationList($versionUuid: ID!, $pageNumber: Int, $limit: Int) {",
            " socialPublicationsByVersion(versionUuid: $versionUuid, pageNumber: $pageNumber, limit: $limit)",
            " { pageSize pageNumber total socialPublicationList { partitionKey publicationUuid versionUuid destination platform status outcome providerRefs fenceTokenHash reconciliation } }",
            "}"
        ),
        ("socialAccountsBySite", "SocialAccountConnectionList") => concat!(
            "query SocialAccountConnectionList($siteUuid: String, $pageNumber: Int, $limit: Int) {",
            " socialAccountsBySite(siteUuid: $siteUuid, pageNumber: $pageNumber, limit: $limit)",
            " { pageSize pageNumber total socialAccountConnectionList { partitionKey connectionUuid siteUuid platform accountHandle credentialRef status linkedBy revision } }",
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
// Locales/measurement args and payloads (contract v0.5, SDL-exact).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PutTranslationPolicyVersionPayload {
    pub translation_policy_version: Option<TranslationPolicyVersion>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PutArtifactPayload {
    pub artifact: Option<Artifact>,
    pub replayed: Option<bool>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateAnalyticsConnectionPayload {
    pub analytics_connection: Option<AnalyticsConnection>,
    pub replayed: Option<bool>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecordMetricsSnapshotPayload {
    pub metrics_snapshot: Option<MetricsSnapshot>,
    pub replayed: Option<bool>,
    pub error: Option<EngineErrorPayload>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslationPolicyForSiteArgs {
    pub site_uuid: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PutTranslationPolicyVersionArgs {
    pub site_uuid: String,
    pub required_locales: Vec<String>,
    pub optional_locales: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stale_after_hours: Option<i64>,
    /// Compare-and-set against the current policy pointer's revision;
    /// a stale `expected_revision` is rejected by the engine.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PutArtifactArgs {
    pub site_uuid: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generated_from_policy_uuid: Option<String>,
    pub generated_from_content_version_uuids: Vec<String>,
    pub content: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateAnalyticsConnectionArgs {
    pub site_uuid: String,
    pub source: String,
    pub property_ref: String,
    /// A secret *reference* (vault pointer). Raw key material of a
    /// secret shape is rejected by the engine (CONFLICT) and is never
    /// accepted here.
    pub credential_ref: String,
    #[serde(skip_serializing_if = "Option::is_none", serialize_with = "optional_json_string_input")]
    pub mapping_notes: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duplicate_window_hours: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordMetricsSnapshotArgs {
    pub site_uuid: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_end: Option<String>,
    pub timezone: String,
    #[serde(serialize_with = "json_string_input")]
    pub data: Value,
    /// Persisted exactly: `false` never becomes `true` engine-side
    /// (E-ANA-01).
    pub complete: bool,
    /// Persisted exactly; the empty vector means no gaps.
    pub missing_sources: Vec<String>,
    pub analytics_connection_uuid: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactListArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_uuid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_number: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalyticsConnectionListArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_uuid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_number: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricsSnapshotListArgs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_uuid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_number: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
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
        self.execute::<Option<LeadHandoff>>("leadHandoff", "LeadHandoff", variables)
            .await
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

    // -- release integrity operations (contract v0.4, E-06) --------------

    /// Freeze one release manifest. A same-content retry replays the
    /// stored manifest; an edited item set freezes to a different
    /// content hash, which implicitly invalidates any prior approval.
    pub async fn freeze_release_manifest(
        &self,
        args: FreezeReleaseManifestArgs,
    ) -> Result<(Option<ReleaseManifest>, bool), WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<FreezeReleaseManifestPayload>(
                "freezeReleaseManifest",
                "FreezeReleaseManifest",
                variables,
            )
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok((payload.release_manifest, payload.replayed.unwrap_or(false))),
        }
    }

    /// `Ok((deploy_run, replayed))`. On the first claim the run row
    /// carries the plaintext fence token exactly once; every later
    /// response (a replayed claim) has it absent.
    pub async fn begin_deploy_run(
        &self,
        args: BeginDeployRunArgs,
    ) -> Result<(Option<DeployRun>, bool), WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<BeginDeployRunPayload>("beginDeployRun", "BeginDeployRun", variables)
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok((payload.deploy_run, payload.replayed.unwrap_or(false))),
        }
    }

    pub async fn renew_deploy_lease(
        &self,
        args: RenewDeployLeaseArgs,
    ) -> Result<Option<DeployRun>, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<RenewDeployLeasePayload>("renewDeployLease", "RenewDeployLease", variables)
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok(payload.deploy_run),
        }
    }

    /// A fenced outcome write. `unknown` (or a valid worker past its
    /// lease) parks the run in `pending_reconciliation`; the engine
    /// never auto-marks a deploy failed.
    pub async fn complete_deploy_run(
        &self,
        args: CompleteDeployRunArgs,
    ) -> Result<Option<DeployRun>, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<CompleteDeployRunPayload>("completeDeployRun", "CompleteDeployRun", variables)
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok(payload.deploy_run),
        }
    }

    /// Append one HMAC-signed provider observation. The engine
    /// verifies the signature against the tenant HMAC secret before
    /// storing; an identical observation hash replays the row.
    pub async fn append_provider_deployment(
        &self,
        args: AppendProviderDeploymentArgs,
    ) -> Result<(Option<ProviderDeployment>, bool), WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<AppendProviderDeploymentPayload>(
                "appendProviderDeployment",
                "AppendProviderDeployment",
                variables,
            )
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok((
                payload.provider_deployment,
                payload.replayed.unwrap_or(false),
            )),
        }
    }

    pub async fn release_manifest(
        &self,
        args: ReleaseManifestQueryArgs,
    ) -> Result<Option<ReleaseManifest>, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<Option<ReleaseManifest>>("releaseManifest", "ReleaseManifest", variables)
            .await?;
        Ok(payload)
    }

    pub async fn release_manifest_list(
        &self,
        args: ReleaseManifestListArgs,
    ) -> Result<ReleaseManifestList, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        self.execute::<ReleaseManifestList>("releaseManifestList", "ReleaseManifestList", variables)
            .await
    }

    pub async fn release_items_by_manifest(
        &self,
        args: ReleaseItemsByManifestArgs,
    ) -> Result<ReleaseItemList, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        self.execute::<ReleaseItemList>(
            "releaseItemsByManifest",
            "ReleaseItemsByManifest",
            variables,
        )
        .await
    }

    pub async fn deploy_runs_by_manifest(
        &self,
        args: DeployRunsByManifestArgs,
    ) -> Result<DeployRunList, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        self.execute::<DeployRunList>(
            "deployRunsByManifest",
            "DeployRunsByManifest",
            variables,
        )
        .await
    }

    // -- improvement/operations (contract v0.6, E-08) -------------------

    /// Record one GEO citation observation; an identical observation
    /// replays the stored row. The engine persists `status` exactly.
    pub async fn record_geo_observation(
        &self,
        args: RecordGeoObservationArgs,
    ) -> Result<(Option<GeoObservation>, bool), WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<RecordGeoObservationPayload>(
                "recordGeoObservation",
                "RecordGEOObservation",
                variables,
            )
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok((payload.geo_observation, payload.replayed.unwrap_or(false))),
        }
    }

    /// Author a content insight over recorded evidence. Every evidence
    /// uuid must exist in the same tenant partition (missing ->
    /// CONFLICT, foreign partition -> TENANT_SCOPE_INVALID); windows
    /// and confounder notes are stored verbatim.
    pub async fn create_content_insight(
        &self,
        args: CreateContentInsightArgs,
    ) -> Result<Option<ContentInsight>, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<CreateContentInsightPayload>(
                "createContentInsight",
                "CreateContentInsight",
                variables,
            )
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok(payload.content_insight),
        }
    }

    /// Author an evidence-bound enhancement draft. The draft is bound
    /// to the exact insight and baseline version and stays `proposed`
    /// until a person acts on it.
    pub async fn create_enhancement_proposal(
        &self,
        args: CreateEnhancementProposalArgs,
    ) -> Result<Option<EnhancementProposal>, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<CreateEnhancementProposalPayload>(
                "createEnhancementProposal",
                "CreateEnhancementProposal",
                variables,
            )
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok(payload.enhancement_proposal),
        }
    }

    pub async fn geo_observation_list(
        &self,
        args: GeoObservationListArgs,
    ) -> Result<GeoObservationList, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        self.execute::<GeoObservationList>("geoObservationList", "GEOObservationList", variables)
            .await
    }

    pub async fn content_insight_list(
        &self,
        args: ContentInsightListArgs,
    ) -> Result<ContentInsightList, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        self.execute::<ContentInsightList>("contentInsightList", "ContentInsightList", variables)
            .await
    }

    /// The evidence join rows of one content insight, ordered by
    /// `evidence_type` then `evidence_uuid`. A `insightUuid` outside
    /// the caller's tenant partition (or unknown to it) yields no
    /// rows: RLS on the join table hides them. `page_number`/`limit`
    /// are accepted and ignored; the set per insight is small.
    pub async fn insight_evidence_for_insight(
        &self,
        args: InsightEvidenceForInsightArgs,
    ) -> Result<Vec<InsightEvidence>, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        self.execute::<Vec<InsightEvidence>>(
            "insightEvidenceForInsight",
            "InsightEvidence",
            variables,
        )
        .await
    }

    pub async fn enhancement_proposal_list(
        &self,
        args: EnhancementProposalListArgs,
    ) -> Result<EnhancementProposalList, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        self.execute::<EnhancementProposalList>(
            "enhancementProposalList",
            "EnhancementProposalList",
            variables,
        )
        .await
    }

    pub async fn github_repository_list(
        &self,
        args: GithubRepositoryListArgs,
    ) -> Result<GithubRepositoryList, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        self
            .execute::<GithubRepositoryList>("githubRepositoryList", "GithubRepositoryList", variables)
            .await
    }

    pub async fn domain_assignment_list(
        &self,
        args: DomainAssignmentListArgs,
    ) -> Result<DomainAssignmentList, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        self
            .execute::<DomainAssignmentList>("domainAssignmentList", "DomainAssignmentList", variables)
            .await
    }

    /// Engine `leadHandoffList`: non-PII handoff rows filtered by
    /// recovery state (the parked-reconciliation read path). No PII
    /// exists on this surface; rows carry identifiers and state only.
    pub async fn lead_handoff_list(
        &self,
        args: LeadHandoffListArgs,
    ) -> Result<LeadHandoffList, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        self
            .execute::<LeadHandoffList>("leadHandoffList", "LeadHandoffList", variables)
            .await
    }

    pub async fn social_post_drafts_by_site(
        &self,
        args: SocialPostDraftsBySiteArgs,
    ) -> Result<SocialPostDraftList, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        self
            .execute::<SocialPostDraftList>("socialPostDraftsBySite", "SocialPostDraftList", variables)
            .await
    }

    pub async fn social_post_versions_by_draft(
        &self,
        args: SocialPostVersionsByDraftArgs,
    ) -> Result<SocialPostVersionList, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        self
            .execute::<SocialPostVersionList>("socialPostVersionsByDraft", "SocialPostVersionList", variables)
            .await
    }

    pub async fn social_publications_by_version(
        &self,
        args: SocialPublicationsByVersionArgs,
    ) -> Result<SocialPublicationList, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        self
            .execute::<SocialPublicationList>("socialPublicationsByVersion", "SocialPublicationList", variables)
            .await
    }

    pub async fn social_accounts_by_site(
        &self,
        args: SocialAccountsBySiteArgs,
    ) -> Result<SocialAccountConnectionList, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        self
            .execute::<SocialAccountConnectionList>("socialAccountsBySite", "SocialAccountConnectionList", variables)
            .await
    }

    /// Agent-allowed: authoring a draft never needs a human decision.
    pub async fn create_social_post_draft(
        &self,
        args: CreateSocialPostDraftArgs,
    ) -> Result<Option<SocialPostDraft>, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<CreateSocialPostDraftPayload>("createSocialPostDraft", "CreateSocialPostDraft", variables)
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok(payload.social_post_draft),
        }
    }

    /// Agent-allowed: freezing is authorship; the review request it
    /// submits is what routes the human decision.
    pub async fn freeze_social_post_version(
        &self,
        args: FreezeSocialPostVersionArgs,
    ) -> Result<(Option<SocialPostVersion>, bool), WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<FreezeSocialPostVersionPayload>("freezeSocialPostVersion", "FreezeSocialPostVersion", variables)
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok((payload.social_post_version, payload.replayed.unwrap_or(false))),
        }
    }

    /// Agent-allowed: the begin gate is the engine-side decision
    /// check; the agent may assume a covered decision exists when
    /// begin succeeds and NEVER fabricates one.
    pub async fn begin_social_publication(
        &self,
        args: BeginSocialPublicationArgs,
    ) -> Result<(Option<SocialPublication>, bool), WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<BeginSocialPublicationPayload>("beginSocialPublication", "BeginSocialPublication", variables)
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok((payload.social_publication, payload.replayed.unwrap_or(false))),
        }
    }

    /// Agent-allowed: the fenced worker records what it observed;
    /// `unknown` parks, it never auto-fails.
    pub async fn record_social_publication_observation(
        &self,
        args: RecordSocialPublicationObservationArgs,
    ) -> Result<(Option<SocialPublication>, bool), WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<RecordSocialPublicationObservationPayload>(
                "recordSocialPublicationObservation",
                "RecordSocialPublicationObservation",
                variables,
            )
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok((payload.social_publication, payload.replayed.unwrap_or(false))),
        }
    }

    // -- locales/measurement (contract v0.5) ---------------------------

    /// Read the site's current translation policy pointer, including
    /// the engine-computed locale counts.
    pub async fn translation_policy_for_site(
        &self,
        args: TranslationPolicyForSiteArgs,
    ) -> Result<Option<TranslationPolicyVersion>, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        self.execute::<Option<TranslationPolicyVersion>>(
            "translationPolicyForSite",
            "TranslationPolicyVersion",
            variables,
        )
        .await
    }

    /// Supersede or first-create the site's translation policy. The
    /// write is a compare-and-set on the current pointer's revision;
    /// a stale `expected_revision` fails with a structured error.
    pub async fn put_translation_policy_version(
        &self,
        args: PutTranslationPolicyVersionArgs,
    ) -> Result<Option<TranslationPolicyVersion>, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<PutTranslationPolicyVersionPayload>(
                "putTranslationPolicyVersion",
                "PutTranslationPolicyVersion",
                variables,
            )
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok(payload.translation_policy_version),
        }
    }

    /// Write one generated artifact with its generation provenance. A
    /// byte-identical artifact (same kind, site, locale, content
    /// hash) replays the stored row and creates no duplicate.
    pub async fn put_artifact(
        &self,
        args: PutArtifactArgs,
    ) -> Result<(Option<Artifact>, bool), WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<PutArtifactPayload>("putArtifact", "PutArtifact", variables)
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok((payload.artifact, payload.replayed.unwrap_or(false))),
        }
    }

    /// Create one analytics source mapping. `credential_ref` must be
    /// a vault-style reference; a secret-shaped raw credential is
    /// rejected engine-side (CONFLICT).
    pub async fn create_analytics_connection(
        &self,
        args: CreateAnalyticsConnectionArgs,
    ) -> Result<(Option<AnalyticsConnection>, bool), WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<CreateAnalyticsConnectionPayload>(
                "createAnalyticsConnection",
                "CreateAnalyticsConnection",
                variables,
            )
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok((payload.analytics_connection, payload.replayed.unwrap_or(false))),
        }
    }

    /// Record one analytics window snapshot. `complete` and
    /// `missing_sources` are persisted exactly (E-ANA-01): an
    /// incomplete snapshot with reported gap sources stays incomplete
    /// and keeps its gaps verbatim.
    pub async fn record_metrics_snapshot(
        &self,
        args: RecordMetricsSnapshotArgs,
    ) -> Result<(Option<MetricsSnapshot>, bool), WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<RecordMetricsSnapshotPayload>(
                "recordMetricsSnapshot",
                "RecordMetricsSnapshot",
                variables,
            )
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok((payload.metrics_snapshot, payload.replayed.unwrap_or(false))),
        }
    }

    /// List generated artifacts (site/kind filters, paged).
    pub async fn artifact_list(
        &self,
        args: ArtifactListArgs,
    ) -> Result<ArtifactList, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        self.execute::<ArtifactList>("artifactList", "ArtifactList", variables)
            .await
    }

    /// List person-provisioned analytics connections (paged).
    pub async fn analytics_connection_list(
        &self,
        args: AnalyticsConnectionListArgs,
    ) -> Result<AnalyticsConnectionList, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        self
            .execute::<AnalyticsConnectionList>(
                "analyticsConnectionList",
                "AnalyticsConnectionList",
                variables,
            )
            .await
    }

    /// List recorded analytics snapshots (site/source filters, paged).
    pub async fn metrics_snapshot_list(
        &self,
        args: MetricsSnapshotListArgs,
    ) -> Result<MetricsSnapshotList, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        self
            .execute::<MetricsSnapshotList>("metricsSnapshotList", "MetricsSnapshotList", variables)
            .await
    }

    /// Agent-allowed: reconciliation is separate fenced work; a
    /// not-found finding keeps the publication parked.
    pub async fn reconcile_social_publication(
        &self,
        args: ReconcileSocialPublicationArgs,
    ) -> Result<Option<SocialPublication>, WmsError> {
        let variables = serde_json::to_value(args).expect("serialize args");
        let payload = self
            .execute::<ReconcileSocialPublicationPayload>(
                "reconcileSocialPublication",
                "ReconcileSocialPublication",
                variables,
            )
            .await?;
        match payload.error {
            Some(error) => Err(error.into_wms_error()),
            None => Ok(payload.social_publication),
        }
    }

    // `linkSocialAccount` is intentionally NOT exposed as a client
    // method: binding a social account is a person-only provisioning
    // surface. The engine rejects agent principals with FORBIDDEN, so
    // the agent surface carries no link argument struct, payload, or
    // method; the agent reads person-recorded connections through
    // `socialAccountsBySite` instead.
    // `acceptEnhancementProposal` is intentionally NOT exposed as a
    // client method: accepting a proposal is a human decision. The
    // engine puts `acceptEnhancementProposal` in
    // HUMAN_DECISION_MUTATIONS, rejects agent principals with
    // FORBIDDEN, and its `approvedBy` argument exists only as a
    // rejection trap for forged callers.
    //
    // `linkGithubRepository` and `assignDomain` are intentionally NOT
    // exposed either: provisioning mappings are person-only (the agent
    // never performs provisioning); the agent reads the resulting
    // mapping records through githubRepositoryList and
    // domainAssignmentList instead.
    // `recordContentDecision` is intentionally NOT exposed as a
    // client method: deciding a content review is a human act in the
    // workbench. The engine rejects agent principals with FORBIDDEN,
    // and `approved_by` exists on the argument surface only as a
    // rejection trap for forged callers.
}
