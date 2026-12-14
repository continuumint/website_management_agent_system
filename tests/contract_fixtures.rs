//! Contract-fixture validation (kickoff step 0.2, A-00 core).
//!
//! Every recorded fixture must carry the frozen contract's operation
//! name and parse, byte-strictly (unknown fields denied), into the
//! typed structs the gateway clients use. A contract drift on either
//! the engine side or this side fails here.

use std::path::PathBuf;

use wms::cli::DEFAULT_POLICY_BYTES;
use wms::config::load_policy_bytes;
use wms::exit_codes::{ContractErrorCode, EngineErrorPayload};
use wms::gateway::marketing_engine::{LocalLeadIntakePayload, ReceiptLookupPayload};
use wms::gateway::website_engine::{
    ActivateAssistantConfigPayload, AppendProviderDeploymentPayload, AssistantSession,
    BeginDeployRunPayload, CompleteDeployRunPayload,
    ContentDocument, ContentDocumentList, ContentInsightList, ContentVersionList,
    CreateContentInsightPayload, CreateContentVersionPayload, CreateEnhancementProposalPayload,
    DecisionRequestList, DomainAssignmentList, EnhancementProposalList,

    CreateAssistantSessionPayload, CreateSitePayload, CreateTenantPayload, DeployRunList,
    FreezeReleaseManifestPayload,
    GeoObservationList, GithubRepositoryList, ImportShadowContentPayload,
    InsightEvidence,
    LeadHandoff, RecordGeoObservationPayload,
    PrepareLeadHandoffPayload, PutAssistantConfigVersionPayload, PutContentDraftPayload,
    ReleaseItemList, ReleaseManifest, ReleaseManifestList, RenewDeployLeasePayload,
    RequestContentReviewPayload, ReconcileSocialPublicationPayload,
    RecordSocialPublicationObservationPayload, BeginSocialPublicationPayload,
    CreateSocialPostDraftPayload, FreezeSocialPostVersionPayload,
    SocialAccountConnectionList, SocialPostDraftList, SocialPostVersionList,
    SocialPublicationList, Site, Tenant,
    TranslationPolicyVersion,
    ArtifactList, AnalyticsConnectionList, MetricsSnapshotList,
    CreateAnalyticsConnectionPayload, PutArtifactPayload,
    PutTranslationPolicyVersionPayload, RecordMetricsSnapshotPayload,
};
use wms::marketing::handoff::HandoffState;

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/contract")
}

/// The wire envelope key for an operation: the real graphene engines
/// key `data` by the GraphQL field name, the camelCase operation.

#[test]
fn every_fixture_matches_the_frozen_contract() {
    let policy = load_policy_bytes(DEFAULT_POLICY_BYTES).expect("shipped policy verifies");
    let queries = policy.policy.contract.query_operations.clone();
    let mutations = policy.policy.contract.mutation_operations.clone();

    let dir = fixtures_dir();
    let entries = std::fs::read_dir(&dir).expect("fixture directory");
    let mut names = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        names.push(name.clone());
        let raw = std::fs::read(&path).expect("fixture file").to_vec();
        let fixture: serde_json::Value =
            serde_json::from_slice(&raw).expect("fixture is valid JSON");
        assert_eq!(
            fixture
                .get("schemaVersion")
                .and_then(serde_json::Value::as_i64),
            Some(1),
            "fixture {name}: unknown schema version"
        );
        let operation = fixture
            .get("operation")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string();
        assert!(
            queries.contains(&operation)
                || mutations.contains(&operation)
                // Marketing fixture-only intake names (kickoff §4.3:
                // awaiting the accepted contract), namespaced in
                // `marketing::OFFLINE_FIXTURE_*`.
                || operation == wms::marketing::OFFLINE_FIXTURE_INTAKE_OPERATION
                || operation == wms::marketing::OFFLINE_FIXTURE_LOOKUP_OPERATION,
            "fixture {name}: operation {operation:?} is not part of the frozen contract"
        );

        // No PII in fixtures: contact markers must never appear.
        let text = String::from_utf8_lossy(&raw).to_string();
        for marker in ["visitor-marker", "@example.com", "jane@"] {
            assert!(
                !text.contains(marker),
                "fixture {name}: contains PII marker {marker:?}"
            );
        }

        let payload = fixture
            .get("data")
            .and_then(|data| data.get(&operation))
            .cloned()
            .unwrap_or_else(|| {
                panic!("fixture {name}: missing data.{operation}")
            });

        // Strict typed parse per operation (unknown fields denied).
        match operation.as_str() {
            "createAssistantSession" => {
                let parsed: CreateAssistantSessionPayload = parse_payload(&payload, &name);
                assert!(parsed.assistant_session.is_some(), "{name}");
            }
            "prepareLeadHandoff" | "recordLeadHandoffOutcome" | "reconcileLeadHandoff" => {
                let parsed: PrepareLeadHandoffPayload = parse_payload(&payload, &name);
                assert_error_codes(&parsed.error, &name);
                if let Some(handoff) = &parsed.lead_handoff {
                    assert_handoff_states(handoff, &name);
                }
            }
            "leadHandoff" => {
                // SDL single-read shape: the handoff type directly.
                let parsed: Option<LeadHandoff> = parse_payload(&payload, &name);
                drop(parsed);
            }
            "createTenant" => {
                let parsed: CreateTenantPayload = parse_payload(&payload, &name);
                drop(parsed);
            }
            "createSite" => {
                let parsed: CreateSitePayload = parse_payload(&payload, &name);
                assert!(parsed.site.is_some(), "{name}");
            }
            "activateAssistantConfig" => {
                let parsed: ActivateAssistantConfigPayload = parse_payload(&payload, &name);
                assert!(parsed.site.is_some(), "{name}");
                assert!(parsed.assistant_config_version.is_some(), "{name}");
            }
            "putAssistantConfigVersion" => {
                let parsed: PutAssistantConfigVersionPayload = parse_payload(&payload, &name);
                assert!(parsed.assistant_config_version.is_some(), "{name}");
            }
            "localLeadIntake" => {
                let parsed: LocalLeadIntakePayload = parse_payload(&payload, &name);
                assert!(parsed.receipt.is_some(), "{name}");
                let receipt = parsed.receipt.expect("checked");
                assert_eq!(receipt.source, "website_chat");
                assert!(receipt.retention.replay_excluded);
                assert_eq!(receipt.retention.crm_forwarding, "blocked");
            }
            "lookupLocalLeadReceipt" => {
                let parsed: ReceiptLookupPayload = parse_payload(&payload, &name);
                if parsed.receipt_found.unwrap_or(true) {
                    assert!(parsed.receipt.is_some(), "{name}");
                } else if let Some(reason) = &parsed.reason {
                    assert_eq!(reason, "no_commit", "{name}");
                }
            }
            "contentDocument" => {
                let parsed: Option<ContentDocument> = parse_payload(&payload, &name);
                assert!(parsed.is_some(), "{name}");
            }
            "contentDocumentList" => {
                let parsed: ContentDocumentList = parse_payload(&payload, &name);
                assert!(parsed.total.unwrap_or(0) >= 1, "{name}");
            }
            "contentDocumentVersionsByDocument" => {
                let parsed: ContentVersionList = parse_payload(&payload, &name);
                assert!(parsed.total.unwrap_or(0) >= 1, "{name}");
            }
            "decisionRequestList" => {
                let parsed: DecisionRequestList = parse_payload(&payload, &name);
                assert!(parsed.total.unwrap_or(0) >= 1, "{name}");
            }
            "putContentDraft" => {
                let parsed: PutContentDraftPayload = parse_payload(&payload, &name);
                assert!(parsed.content_document.is_some(), "{name}");
                assert!(parsed.locale_content.is_some(), "{name}");
            }
            "createContentVersion" => {
                let parsed: CreateContentVersionPayload = parse_payload(&payload, &name);
                assert!(parsed.content_version.is_some(), "{name}");
                assert_eq!(parsed.replayed, Some(false), "{name}");
            }
            "importShadowContent" => {
                let parsed: ImportShadowContentPayload = parse_payload(&payload, &name);
                assert!(parsed.import_batch.is_some(), "{name}");
                assert_eq!(parsed.replayed, Some(false), "{name}");
            }
            "requestContentReview" => {
                let parsed: RequestContentReviewPayload = parse_payload(&payload, &name);
                assert!(parsed.decision_request.is_some(), "{name}");
                assert!(parsed.replayed.is_some(), "{name}");
            }
            "freezeReleaseManifest" => {
                let parsed: FreezeReleaseManifestPayload = parse_payload(&payload, &name);
                let manifest = parsed.release_manifest.expect("checked");
                assert!(manifest.manifest_hash.is_some(), "{name}");
                assert_eq!(parsed.replayed, Some(false), "{name}");
            }
            "beginDeployRun" => {
                let parsed: BeginDeployRunPayload = parse_payload(&payload, &name);
                let run = parsed.deploy_run.expect("checked");
                // The plaintext fence token ships exactly once here.
                assert!(run.fence_token.is_some(), "{name}");
                assert!(run.fence_token_hash.is_some(), "{name}");
            }
            "renewDeployLease" => {
                let parsed: RenewDeployLeasePayload = parse_payload(&payload, &name);
                let _run = parsed.deploy_run.expect("checked");
            }
            "completeDeployRun" => {
                let parsed: CompleteDeployRunPayload = parse_payload(&payload, &name);
                let run = parsed.deploy_run.expect("checked");
                assert_eq!(run.status.as_deref(), Some("pending_reconciliation"), "{name}");
            }
            "appendProviderDeployment" => {
                let parsed: AppendProviderDeploymentPayload = parse_payload(&payload, &name);
                assert!(parsed.provider_deployment.is_some(), "{name}");
                assert_eq!(parsed.replayed, Some(false), "{name}");
            }
            "recordGeoObservation" => {
                let parsed: RecordGeoObservationPayload = parse_payload(&payload, &name);
                let observation = parsed.geo_observation.expect("checked");
                assert!(observation.observation_uuid.is_some(), "{name}");
                assert!(parsed.replayed.is_some(), "{name}");
                // The reported status and evidence notes are stored
                // exactly; unavailability is never transformed.
                assert_eq!(
                    observation.status.as_deref(),
                    fixture
                        .pointer("/request/status")
                        .and_then(serde_json::Value::as_str),
                    "{name}"
                );
                assert_eq!(
                    observation.evidence_notes.as_ref(),
                    fixture.pointer("/request/evidenceNotes"),
                    "{name}"
                );
            }
            "createContentInsight" => {
                let parsed: CreateContentInsightPayload = parse_payload(&payload, &name);
                let insight = parsed.content_insight.expect("checked");
                // Windows and confounder notes are stored verbatim; no
                // causal-improvement field exists on the payload.
                assert_eq!(
                    insight.baseline_window_start.as_deref(),
                    fixture
                        .pointer("/request/baselineWindowStart")
                        .and_then(serde_json::Value::as_str),
                    "{name}"
                );
                assert_eq!(
                    insight.comparison_window_end.as_deref(),
                    fixture
                        .pointer("/request/comparisonWindowEnd")
                        .and_then(serde_json::Value::as_str),
                    "{name}"
                );
                assert_eq!(
                    insight.confounder_notes.as_ref(),
                    fixture.pointer("/request/confounderNotes"),
                    "{name}"
                );
                let value = serde_json::to_value(&insight).expect("serialization");
                for key in ["causal", "improvement", "lift", "delta"] {
                    assert!(value.get(key).is_none(), "{name}: leaked {key}");
                }
            }
            "createEnhancementProposal" => {
                let parsed: CreateEnhancementProposalPayload = parse_payload(&payload, &name);
                let proposal = parsed.enhancement_proposal.expect("checked");
                assert_eq!(proposal.status.as_deref(), Some("proposed"), "{name}");
                assert_eq!(
                    proposal.baseline_content_version_uuid.as_deref(),
                    fixture
                        .pointer("/request/baselineContentVersionUuid")
                        .and_then(serde_json::Value::as_str),
                    "{name}"
                );
                assert_eq!(
                    proposal.limitations.as_ref(),
                    fixture.pointer("/request/limitations"),
                    "{name}"
                );
            }
            "geoObservationList" => {
                let parsed: GeoObservationList = parse_payload(&payload, &name);
                assert!(parsed.total.unwrap_or(0) >= 1, "{name}");
            }
            "contentInsightList" => {
                let parsed: ContentInsightList = parse_payload(&payload, &name);
                assert!(parsed.total.unwrap_or(0) >= 1, "{name}");
            }

            "insightEvidenceForInsight" => {
                let parsed: Vec<InsightEvidence> = parse_payload(&payload, &name);
                let requested = fixture
                    .pointer("/request/insightUuid")
                    .and_then(serde_json::Value::as_str)
                    .expect("insightUuid requested");
                if name.ends_with(".foreign_tenant.json") {
                    // RLS on the join table: a foreign-partition
                    // insight uuid yields no rows, never an error.
                    assert!(parsed.is_empty(), "{name}: foreign insight leaked evidence");
                    continue;
                }
                assert!(!parsed.is_empty(), "{name}");
                for row in &parsed {
                    assert_eq!(row.insight_uuid.as_deref(), Some(requested), "{name}");
                    // Join rows carry the kind recorded at insertion
                    // and the referenced uuid; nothing is aggregated.
                    assert!(
                        matches!(row.evidence_type.as_deref(), Some("metrics_snapshot" | "geo_observation")),
                        "{name}: unknown evidence type {:?}",
                        row.evidence_type
                    );
                    assert!(row.evidence_uuid.is_some(), "{name}");
                    assert!(row.partition_key.is_some(), "{name}");
                }
                let mut kinds: Vec<&str> = parsed
                    .iter()
                    .map(|row| row.evidence_type.as_deref().expect("checked"))
                    .collect();
                kinds.sort();
                kinds.dedup();
                assert_eq!(kinds, ["geo_observation", "metrics_snapshot"], "{name}");
            }
            "enhancementProposalList" => {
                let parsed: EnhancementProposalList = parse_payload(&payload, &name);
                assert!(parsed.total.unwrap_or(0) >= 1, "{name}");
            }
            "translationPolicyForSite" => {
                // SDL single-read shape: the policy version directly.
                let parsed: Option<TranslationPolicyVersion> = parse_payload(&payload, &name);
                let policy = parsed.expect("checked");
                // The engine computes the locale counts; a fixture
                // that disagrees with its own locale lists is drift.
                assert_eq!(
                    policy.required_locale_count,
                    policy
                        .required_locales
                        .as_ref()
                        .map(|locales| locales.len() as i64),
                    "{name}"
                );
                assert_eq!(
                    policy.optional_locale_count,
                    policy
                        .optional_locales
                        .as_ref()
                        .map(|locales| locales.len() as i64),
                    "{name}"
                );
                assert_eq!(
                    policy.has_required_locales,
                    policy
                        .required_locales
                        .as_ref()
                        .map(|locales| !locales.is_empty()),
                    "{name}"
                );
            }
            "putTranslationPolicyVersion" => {
                let parsed: PutTranslationPolicyVersionPayload = parse_payload(&payload, &name);
                match &parsed.error {
                    Some(error) => {
                        let code = ContractErrorCode::parse(&error.code);
                        assert_eq!(
                            code,
                            ContractErrorCode::RevisionConflict,
                            "{name}"
                        );
                        assert!(parsed.translation_policy_version.is_none(), "{name}");
                    }
                    None => {
                        assert!(parsed.translation_policy_version.is_some(), "{name}");
                    }
                }
            }
            "putArtifact" => {
                let parsed: PutArtifactPayload = parse_payload(&payload, &name);
                let artifact = parsed.artifact.expect("checked");
                assert_eq!(parsed.replayed, Some(false), "{name}");
                // Provenance binds the artifact to its policy and the
                // exact content versions it was generated from.
                assert!(artifact.generated_from_policy_uuid.is_some(), "{name}");
                assert!(
                    !artifact
                        .generated_from_content_version_uuids
                        .unwrap_or_default()
                        .is_empty(),
                    "{name}"
                );
            }
            "createAnalyticsConnection" => {
                let parsed: CreateAnalyticsConnectionPayload = parse_payload(&payload, &name);
                let connection = parsed.analytics_connection.expect("checked");
                assert_eq!(parsed.replayed, Some(false), "{name}");
                // The credential is a vault-style reference, never
                // raw key material.
                assert!(
                    connection.credential_ref.is_some(),
                    "{name}"
                );
            }
            "recordMetricsSnapshot" => {
                let parsed: RecordMetricsSnapshotPayload = parse_payload(&payload, &name);
                let snapshot = parsed.metrics_snapshot.expect("checked");
                assert_eq!(parsed.replayed, Some(false), "{name}");
                // E-ANA-01: complete and missingSources persist
                // exactly as reported, verbatim.
                assert_eq!(
                    snapshot.complete,
                    fixture.pointer("/request/complete").and_then(serde_json::Value::as_bool),
                    "{name}"
                );
                let mut reported: Vec<String> = Vec::new();
                if let Some(entries) =
                    fixture.pointer("/request/missingSources").and_then(serde_json::Value::as_array)
                {
                    reported.extend(entries.iter().filter_map(serde_json::Value::as_str).map(str::to_string));
                }
                assert_eq!(
                    snapshot.missing_sources.as_ref(),
                    (Some(&reported) as Option<&Vec<String>>),
                    "{name}"
                );
            }
            "artifactList" => {
                let parsed: ArtifactList = parse_payload(&payload, &name);
                assert!(parsed.total.unwrap_or(0) >= 1, "{name}");
            }
            "analyticsConnectionList" => {
                let parsed: AnalyticsConnectionList = parse_payload(&payload, &name);
                assert!(parsed.total.unwrap_or(0) >= 1, "{name}");
            }
            "metricsSnapshotList" => {
                let parsed: MetricsSnapshotList = parse_payload(&payload, &name);
                assert!(parsed.total.unwrap_or(0) >= 1, "{name}");
            }
            "githubRepositoryList" => {
                let parsed: GithubRepositoryList = parse_payload(&payload, &name);
                drop(parsed);
            }
            "domainAssignmentList" => {
                let parsed: DomainAssignmentList = parse_payload(&payload, &name);
                drop(parsed);
            }
            "releaseManifest" => {
                let parsed: Option<ReleaseManifest> = parse_payload(&payload, &name);
                assert!(parsed.is_some(), "{name}");
            }
            "releaseManifestList" => {
                let parsed: ReleaseManifestList = parse_payload(&payload, &name);
                assert!(parsed.total.unwrap_or(0) >= 1, "{name}");
            }
            "releaseItemsByManifest" => {
                let parsed: ReleaseItemList = parse_payload(&payload, &name);
                assert!(parsed.total.unwrap_or(0) >= 1, "{name}");
            }
            "deployRunsByManifest" => {
                let parsed: DeployRunList = parse_payload(&payload, &name);
                assert!(parsed.total.unwrap_or(0) >= 1, "{name}");
                // Deploy-run store rows never echo the plaintext fence
                // token; only its hash is carried.
                for run in parsed.deploy_run_list.unwrap_or_default() {
                    assert!(run.fence_token.is_none(), "{name}");
                    assert!(run.fence_token_hash.is_some(), "{name}");
                }
            }
            "createSocialPostDraft" => {
                let parsed: CreateSocialPostDraftPayload = parse_payload(&payload, &name);
                let draft = parsed.social_post_draft.expect("checked");
                assert_eq!(
                    draft.body.as_deref(),
                    fixture.pointer("/request/body").and_then(serde_json::Value::as_str),
                    "{name}"
                );
            }
            "freezeSocialPostVersion" => {
                let parsed: FreezeSocialPostVersionPayload = parse_payload(&payload, &name);
                let version = parsed.social_post_version.expect("checked");
                assert!(version.post_hash.is_some(), "{name}");
                assert_eq!(parsed.replayed, Some(false), "{name}");
            }
            "beginSocialPublication" => {
                let parsed: BeginSocialPublicationPayload = parse_payload(&payload, &name);
                assert_error_codes(&parsed.error, &name);
                if let Some(publication) = &parsed.social_publication {
                    // The plaintext fence token ships exactly once here.
                    assert!(publication.fence_token.is_some(), "{name}");
                    assert!(publication.fence_token_hash.is_some(), "{name}");
                    assert_eq!(parsed.replayed, Some(false), "{name}");
                }
            }
            "recordSocialPublicationObservation" => {
                let parsed: RecordSocialPublicationObservationPayload =
                    parse_payload(&payload, &name);
                let publication = parsed.social_publication.expect("checked");
                let requested = fixture
                    .pointer("/request/result")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let expected = if requested == "unknown" { "pending_reconciliation" } else { requested };
                assert_eq!(publication.status.as_deref(), Some(expected), "{name}");
            }
            "reconcileSocialPublication" => {
                let parsed: ReconcileSocialPublicationPayload = parse_payload(&payload, &name);
                let publication = parsed.social_publication.expect("checked");
                assert_eq!(publication.status.as_deref(), Some("posted"), "{name}");
            }
            "socialPostDraftsBySite" => {
                let parsed: SocialPostDraftList = parse_payload(&payload, &name);
                assert!(parsed.total.unwrap_or(0) >= 1, "{name}");
            }
            "socialPostVersionsByDraft" => {
                let parsed: SocialPostVersionList = parse_payload(&payload, &name);
                assert!(parsed.total.unwrap_or(0) >= 1, "{name}");
            }
            "socialPublicationsByVersion" => {
                let parsed: SocialPublicationList = parse_payload(&payload, &name);
                assert!(parsed.total.unwrap_or(0) >= 1, "{name}");
                // Per-destination claims are independent rows (E-SOC-01).
                let rows = parsed.social_publication_list.unwrap_or_default();
                assert!(rows.len() >= 2, "{name}");
            }
            "socialAccountsBySite" => {
                let parsed: SocialAccountConnectionList = parse_payload(&payload, &name);
                drop(parsed);
            }
            other => panic!("fixture {name}: unhandled operation {other}"),
        }

        // Assistant-session fixtures never carry a plain token, and
        // each session pins only its hash.
        if let Some(session) = fixture.pointer("/data/createAssistantSession/assistantSession") {
            let session: AssistantSession = parse_payload(session, &name);
            assert!(session.token_hash.is_some(), "{name}");
            if fixture
                .pointer("/data/createAssistantSession/assistantSession/token")
                .is_some()
            {
                panic!("fixture {name}: leaked an opaque visitor token");
            }
        }
        let _ = &Site::default();
        let _ = &Tenant::default();
        let _ = HandoffState::parse("Prepared").expect("spelling");
    }
    assert!(
        names.len() >= 15,
        "expected at least 15 contract fixtures, got {names:?}"
    );
}

fn parse_payload<T: serde::de::DeserializeOwned>(payload: &serde_json::Value, name: &str) -> T {
    serde_json::from_value(payload.clone()).unwrap_or_else(|error| {
        panic!("fixture {name}: does not match the frozen contract shape: {error}")
    })
}
fn assert_error_codes(error: &Option<EngineErrorPayload>, name: &str) {
    if let Some(error) = error {
        let code = ContractErrorCode::parse(&error.code);
        assert!(
            matches!(
                code,
                ContractErrorCode::Conflict
                    | ContractErrorCode::PendingReconciliation
                    | ContractErrorCode::Forbidden
                    | ContractErrorCode::TenantScopeInvalid
            ),
            "fixture {name}: unexpected error code"
        );
    }
}

fn assert_handoff_states(handoff: &LeadHandoff, name: &str) {
    if let Some(state) = &handoff.recovery_state {
        assert!(
            HandoffState::parse(state).is_some(),
            "fixture {name}: unknown recovery state {state:?}"
        );
    }
    // The handoff row carries only identity + fingerprint metadata.
    assert!(
        handoff.submission_key.is_some(),
        "fixture {name}: handoff row must carry the stable submission key"
    );
    // No contact-PII field exists on the handoff type by construction;
    // assert no unknown extra keys survived the strict parse.
    let value = serde_json::to_value(handoff).expect("serialization");
    for key in ["email", "phone", "name", "payload", "transcript"] {
        assert!(value.get(key).is_none(), "fixture {name}: leaked {key}");
    }
}
