//! Offline twin tests for the contract v0.5 locales/measurement
//! surface: compare-and-set policy versioning, content-hash artifact
//! dedupe with provenance, the vault-reference credential gate, the
//! verbatim E-ANA-01 snapshot persistence, Cutover preflight gap
//! reporting as data, and the CLI preview/apply contract.

use std::sync::Arc;

use serde_json::json;

use wms::cli;
use wms::content::ContentRuntime;
use wms::exit_codes::{ContractErrorCode, EXIT_FAILURE, EXIT_SUCCESS};
use wms::gateway::website_engine::{
    CreateAnalyticsConnectionArgs, ContentDocumentVersionsArgs, ContentDocumentListArgs,
    PutArtifactArgs, PutContentDraftArgs, PutTranslationPolicyVersionArgs, WebsiteEngineClient,
    RecordMetricsSnapshotArgs,
};
use wms::gateway::Transport;
use wms::locales::LocalesRuntime;
use wms::simulated::SimulatedEngines;

const SITE: &str = "site-offline-0001";

fn harness() -> (Arc<SimulatedEngines>, WebsiteEngineClient) {
    let engines = Arc::new(SimulatedEngines::new("cfg-locales-1", "consent-policy-v1"));
    let client = WebsiteEngineClient::new(engines.clone() as Arc<dyn Transport>);
    (engines, client)
}

fn policy_args(expected_revision: Option<i64>) -> PutTranslationPolicyVersionArgs {
    PutTranslationPolicyVersionArgs {
        site_uuid: SITE.to_string(),
        required_locales: vec!["en".to_string(), "es".to_string()],
        optional_locales: vec!["fr".to_string()],
        stale_after_hours: Some(24),
        expected_revision,
    }
}

#[tokio::test]
async fn stale_cas_revision_is_rejected_with_a_structured_error() {
    let (_engines, client) = harness();
    let locales = LocalesRuntime::new(client.clone());
    let created = locales.put_policy(policy_args(None)).await.expect("first write");
    assert_eq!(created.version, Some(1));
    assert_eq!(created.status.as_deref(), Some("active"));
    // Engine-computed counts, never re-derived client-side.
    assert_eq!(created.required_locale_count, Some(2));
    assert_eq!(created.optional_locale_count, Some(1));
    assert_eq!(created.has_required_locales, Some(true));

    // A compare-and-set that names a pointer that never existed
    // stale-fails closed.
    let error = locales
        .put_policy(policy_args(Some(9)))
        .await
        .expect_err("stale expected_revision must fail");
    match &error {
        wms::exit_codes::WmsError::Contract { code, .. } => {
            assert_eq!(*code, ContractErrorCode::RevisionConflict);
        }
        other => panic!("expected a structured contract error, got {other:?}"),
    }
    assert!(
        matches!(
            &error,
            wms::exit_codes::WmsError::Contract {
                code: ContractErrorCode::RevisionConflict,
                ..
            }
        ),
        "structured error carries REVISION_CONFLICT: {error:?}"
    );

    // The correct compare-and-set advances the pointer to v2/rev2.
    locales
        .put_policy(policy_args(Some(1)))
        .await
        .expect("live CAS write lands");
    // Repeating the SAME expected revision is now stale.
    let replay = locales
        .put_policy(policy_args(Some(1)))
        .await
        .expect_err("revision 1 is now stale");
    assert!(
        matches!(
            &replay,
            wms::exit_codes::WmsError::Contract {
                code: ContractErrorCode::RevisionConflict,
                ..
            }
        ),
        "structured error carries REVISION_CONFLICT: {replay:?}"
    );

    let current = locales
        .read_policy(SITE)
        .await
        .expect("read")
        .expect("policy exists");
    assert_eq!(current.version, Some(2), "only the live CAS write landed");
    // The superseded pointer keeps its history binding.
    assert_eq!(current.status.as_deref(), Some("active"));
}

#[tokio::test]
async fn byte_identical_artifact_replays_with_provenance() {
    let (_engines, client) = harness();
    let locales = LocalesRuntime::new(client.clone());
    let policy = locales
        .put_policy(PutTranslationPolicyVersionArgs {
            site_uuid: SITE.to_string(),
            required_locales: vec!["en".to_string()],
            optional_locales: vec![],
            stale_after_hours: None,
            expected_revision: None,
        })
        .await
        .expect("policy");
    let args = PutArtifactArgs {
        site_uuid: SITE.to_string(),
        kind: "sitemap".to_string(),
        locale: Some("en".to_string()),
        generated_from_policy_uuid: policy.policy_uuid.clone(),
        generated_from_content_version_uuids: vec!["ver-1".to_string()],
        content: "<urlset><url><loc>https://docs.example.com/welcome</loc></url></urlset>"
            .to_string(),
    };
    let (first, first_replayed) = client
        .put_artifact(args.clone())
        .await
        .expect("first put");
    assert_eq!(first_replayed, false);
    let (second, second_replayed) = client.put_artifact(args).await.expect("second put");
    assert_eq!(second_replayed, true);
    // Dedupe is on the content hash: the replay is the SAME row.
    assert_eq!(
        first.and_then(|row| row.artifact_uuid),
        second.and_then(|row| row.artifact_uuid),
    );
    // Provenance survives the replay.
    let page = client
        .artifact_list(wms::gateway::website_engine::ArtifactListArgs {
            site_uuid: Some(SITE.to_string()),
            kind: Some("sitemap".to_string()),
            page_number: None,
            limit: None,
        })
        .await
        .expect("list");
    assert_eq!(page.total, Some(1), "no duplicate rows exist");
    let row = &page.artifact_list.unwrap()[0];
    assert_eq!(row.generated_from_policy_uuid, policy.policy_uuid);
    assert_eq!(
        row.generated_from_content_version_uuids.as_ref().unwrap()[0],
        "ver-1"
    );
}

#[tokio::test]
async fn secret_shaped_credential_refs_are_rejected_as_conflict() {
    let (_engines, client) = harness();
    let locales = LocalesRuntime::new(client.clone());
    let secret_shaped = [
        format!("{}PLACEHOLDER", "sk_live_".repeat(8)),
        format!("{}PLACEHOLDER", "AKIA".repeat(4)),
        format!("{}PLACEHOLDER", "xoxb-".repeat(8)),
        "A".repeat(32),
    ];
    for credential_ref in secret_shaped {
        let error = locales
            .create_analytics_connection(CreateAnalyticsConnectionArgs {
                site_uuid: SITE.to_string(),
                source: "ga4".to_string(),
                property_ref: "ga4:properties/123".to_string(),
                credential_ref: credential_ref.clone(),
                mapping_notes: None,
                duplicate_window_hours: None,
            })
            .await
            .expect_err("secret-shaped credentials must be rejected");
        match &error {
            wms::exit_codes::WmsError::Contract { code, .. } => {
                assert_eq!(*code, ContractErrorCode::Conflict, "{credential_ref:?}");
            }
            other => panic!("expected CONFLICT for {credential_ref:?}, got {other:?}"),
        }
    }
    // A vault-style reference is accepted.
    let (connection, replayed) = locales
        .create_analytics_connection(CreateAnalyticsConnectionArgs {
            site_uuid: SITE.to_string(),
            source: "ga4".to_string(),
            property_ref: "ga4:properties/123".to_string(),
            credential_ref: "vault:analytics/ga4-key".to_string(),
            mapping_notes: Some(json!({"measurementId": "G-0000"})),
            duplicate_window_hours: Some(1),
        })
        .await
        .expect("vault reference accepted");
    assert_eq!(replayed, false);
    assert_eq!(
        connection.and_then(|row| row.credential_ref),
        Some("vault:analytics/ga4-key".to_string()),
    );
}

#[tokio::test]
async fn snapshot_persists_complete_and_missing_sources_verbatim() {
    let (_engines, client) = harness();
    let locales = LocalesRuntime::new(client.clone());
    let (connection, _replayed) = locales
        .create_analytics_connection(CreateAnalyticsConnectionArgs {
            site_uuid: SITE.to_string(),
            source: "ga4".to_string(),
            property_ref: "ga4:properties/123".to_string(),
            credential_ref: "vault:analytics/ga4-key".to_string(),
            mapping_notes: None,
            duplicate_window_hours: None,
        })
        .await
        .expect("connection");
    let connection_uuid = connection.expect("row").connection_uuid.expect("uuid");
    // E-ANA-01: an INCOMPLETE snapshot persists with its gaps exactly
    // as reported, and no completeness is inferred.
    let (snapshot, _replayed) = client
        .record_metrics_snapshot(RecordMetricsSnapshotArgs {
            site_uuid: SITE.to_string(),
            source: "ga4".to_string(),
            window_start: Some("2026-12-01T00:00:00Z".to_string()),
            window_end: Some("2026-12-01T23:59:59Z".to_string()),
            timezone: "UTC".to_string(),
            data: json!({"pageviews": 120}),
            complete: false,
            missing_sources: vec!["search-console".to_string()],
            analytics_connection_uuid: connection_uuid.clone(),
        })
        .await
        .expect("record");
    let snapshot = snapshot.expect("row");
    assert_eq!(snapshot.complete, Some(false));
    assert_eq!(snapshot.missing_sources, Some(vec!["search-console".to_string()]));

    let (complete_snapshot, _replayed2) = client
        .record_metrics_snapshot(RecordMetricsSnapshotArgs {
            site_uuid: SITE.to_string(),
            source: "ga4".to_string(),
            window_start: Some("2026-12-02T00:00:00Z".to_string()),
            window_end: Some("2026-12-02T23:59:59Z".to_string()),
            timezone: "UTC".to_string(),
            data: json!({"pageviews": 200}),
            complete: true,
            missing_sources: vec![],
            analytics_connection_uuid: connection_uuid,
        })
        .await
        .expect("record");
    let complete_snapshot = complete_snapshot.expect("row");
    assert_eq!(complete_snapshot.complete, Some(true));
    assert_eq!(complete_snapshot.missing_sources, Some(vec![]));
}

#[tokio::test]
async fn cutover_preflight_reports_required_locale_gaps_as_data() {
    let (engines, client) = harness();
    let locales = LocalesRuntime::new(client.clone());
    let content = ContentRuntime::new(client.clone());
    locales
        .put_policy(policy_args(None))
        .await
        .expect("policy requires en and es");
    // One document with an `en` version only (the content runtime's
    // amend flow proposes the draft, snapshots the immutable version,
    // and routes the human review).
    content
        .amend(
            draft_args("welcome"),
            Some("agent".to_string()),
            Some("locales-flow".to_string()),
        )
        .await
        .expect("amend");
    let page = client
        .content_document_list(ContentDocumentListArgs {
            site_uuid: Some(SITE.to_string()),
            document_type: None,
            page_number: None,
            limit: None,
        })
        .await
        .expect("documents");
    let document_uuid = page.content_document_list.unwrap()[0]
        .document_uuid
        .clone()
        .expect("uuid");
    let versions = client
        .content_document_versions_by_document(ContentDocumentVersionsArgs {
            document_uuid: document_uuid.clone(),
            page_number: None,
            limit: None,
        })
        .await
        .expect("versions");
    assert_eq!(versions.total, Some(1));

    let report = locales
        .cutover_preflight(SITE)
        .await
        .expect("preflight");
    assert!(!report.is_ready());
    assert_eq!(report.required_locales.len(), 2);
    assert_eq!(report.covered_documents, 0);
    // No document records an `es` version yet: the site-wide gap is
    // one row, not one per document.
    assert_eq!(report.gaps.len(), 1);
    let gap = &report.gaps[0];
    assert_eq!(gap.locale, "es");
    assert_eq!(gap.document_uuid, "*", "site-wide gap is one row");
    let _ = document_uuid;

    // The report is data only: nothing was published.
    let artifacts = client
        .artifact_list(wms::gateway::website_engine::ArtifactListArgs {
            site_uuid: Some(SITE.to_string()),
            kind: None,
            page_number: None,
            limit: None,
        })
        .await
        .expect("artifact list after preflight");
    assert_eq!(artifacts.total, Some(0), "preflight never publishes");
    let _ = engines;
}

#[tokio::test]
async fn generated_artifacts_are_deterministic_and_replay() {
    let (_engines, client) = harness();
    let locales = LocalesRuntime::new(client.clone());
    let content = ContentRuntime::new(client.clone());
    locales
        .put_policy(policy_args(None))
        .await
        .expect("policy");
    content
        .amend(
            draft_args("welcome"),
            Some("agent".to_string()),
            Some("locales-flow".to_string()),
        )
        .await
        .expect("amend");
    let first = locales.generate_artifacts(SITE, "https://docs.example.com").await.expect("generate");
    let kinds: Vec<&str> = first
        .iter()
        .map(|item| item.draft.kind.as_str())
        .collect();
    assert!(kinds.contains(&"sitemap"), "kinds: {kinds:?}");
    assert!(kinds.contains(&"llms_txt"), "kinds: {kinds:?}");
    assert!(kinds.contains(&"hreflang_map"), "kinds: {kinds:?}");
    for item in &first {
        assert_eq!(item.replayed, false);
        assert!(
            !item.draft.generated_from_version_uuids.is_empty(),
            "provenance binds content versions"
        );
        assert_eq!(
            item.artifact.generated_from_policy_uuid,
            locales
                .read_policy(SITE)
                .await
                .expect("policy")
                .and_then(|policy| policy.policy_uuid),
        );
    }
    // Generation is pure: regenerating is byte-identical, so the
    // engine replays every row instead of duplicating.
    let second = locales.generate_artifacts(SITE, "https://docs.example.com").await.expect("regenerate");
    assert_eq!(second.len(), first.len());
    for (first_item, second_item) in first.iter().zip(second.iter()) {
        assert_eq!(first_item.draft.content, second_item.draft.content);
        assert_eq!(second_item.replayed, true);
        assert_eq!(
            first_item.artifact.artifact_uuid,
            second_item.artifact.artifact_uuid,
        );
    }
}

// -- CLI preview/apply ------------------------------------------------------

fn draft_args(slug: &str) -> PutContentDraftArgs {
    PutContentDraftArgs {
        collection_uuid: Some("col-offline-1".to_string()),
        content: json!({"body": "hello"}),
        document_type: Some("page".to_string()),
        document_uuid: None,
        expected_revision: None,
        locale: Some("en".to_string()),
        site_uuid: Some(SITE.to_string()),
        slug: Some(slug.to_string()),
        title: Some("Welcome".to_string()),
    }
}

fn run(engines: &Arc<SimulatedEngines>, args: &[&str]) -> wms::cli::CommandResult {
    cli::run_args_with(engines, args).expect("command runs")
}

#[test]
fn locales_policy_put_is_preview_by_default_then_applies() {
    let engines = Arc::new(SimulatedEngines::new("cfg-cli-1", "consent-policy-v1"));
    let preview = run(
        &engines,
        &[
            "locales", "policy", "put",
            "--site", SITE,
            "--required", "en,es",
            "--optional", "fr",
        ],
    );
    assert_eq!(preview.exit_code, EXIT_SUCCESS);
    let lines = preview.output_lines().join("\n");
    assert!(lines.contains("preview"), "lines: {lines}");
    // The engine has no policy pointer yet: preview never wrote.
    let client =
        WebsiteEngineClient::new(engines.clone() as Arc<dyn Transport>);
    let tokio = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let policy = tokio
        .block_on(client.translation_policy_for_site(
            wms::gateway::website_engine::TranslationPolicyForSiteArgs {
                site_uuid: SITE.to_string(),
            },
        ))
        .expect("read");
    assert!(policy.is_none(), "preview must not write a policy: {policy:?}");

    let applied = run(
        &engines,
        &[
            "locales", "policy", "put",
            "--site", SITE,
            "--required", "en,es",
            "--optional", "fr",
            "--apply",
        ],
    );
    assert_eq!(applied.exit_code, EXIT_SUCCESS);
    let policy = tokio
        .block_on(client.translation_policy_for_site(
            wms::gateway::website_engine::TranslationPolicyForSiteArgs {
                site_uuid: SITE.to_string(),
            },
        ))
        .expect("read")
        .expect("policy written");
    assert_eq!(policy.version, Some(1));

    // A stale compare-and-set surfaces as a structured failure with
    // the frozen exit-code mapping (every contract code but
    // PENDING_RECONCILIATION maps to 1).
    let error = cli::run_args_with(
        &engines,
        &[
            "locales", "policy", "put",
            "--site", SITE,
            "--required", "en,es",
            "--expected-revision", "5",
            "--apply",
        ],
    )
    .expect_err("stale CAS must fail");
    assert_eq!(error.exit_code(), EXIT_FAILURE);
}

#[test]
fn locales_preflight_reports_gaps_without_publishing() {
    let engines = Arc::new(SimulatedEngines::new("cfg-cli-2", "consent-policy-v1"));
    run(
        &engines,
        &[
            "locales", "policy", "put",
            "--site", SITE,
            "--required", "en,es",
            "--apply",
        ],
    );
    let preflight = run(&engines, &["locales", "preflight", "--site", SITE]);
    assert_eq!(
        preflight.exit_code, EXIT_FAILURE,
        "a missing required locale is a failed preflight: {:?}",
        preflight.payload
    );
    let gaps = preflight
        .payload
        .expect("payload")
        .get("gaps")
        .and_then(serde_json::Value::as_array)
        .expect("gap list")
        .len();
    assert!(gaps >= 1, "the es gap is reported as data");
    // Preflight published nothing.
    let client = WebsiteEngineClient::new(engines.clone() as Arc<dyn Transport>);
    let tokio = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let artifacts = tokio
        .block_on(client.artifact_list(
            wms::gateway::website_engine::ArtifactListArgs {
                site_uuid: Some(SITE.to_string()),
                kind: None,
                page_number: None,
                limit: None,
            },
        ))
        .expect("artifacts");
    assert_eq!(artifacts.total, Some(0), "preflight never auto-publishes");
}

#[test]
fn locales_policy_get_reports_a_missing_pointer_honestly() {
    let engines = Arc::new(SimulatedEngines::new("cfg-cli-3", "consent-policy-v1"));
    let result = run(&engines, &["locales", "policy", "get", "--site", SITE]);
    assert_eq!(result.exit_code, EXIT_SUCCESS);
    assert!(result
        .output_lines()
        .iter()
        .any(|line| line.contains("none")), "lines: {:?}", result.output_lines());
}
