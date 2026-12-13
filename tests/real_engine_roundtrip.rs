//! Live roundtrip against the REAL Website Engine behind the local
//! test harness (`wms` typed client over `HttpTransport`, no simulated
//! twin). Skipped unless `WMS_ENGINE_URL` points at the harness
//! endpoint, e.g. `http://127.0.0.1:5599/graphql`.
//!
//! The harness injects the gateway principal from `X-Test-Principal`
//! JSON (`user_id`, `endpoint_id`, `part_id`, `roles`), the exact
//! context keys `utils/actors.py` reads. Guard failures arrive as
//! payload-level `error { code message }`; the test asserts they map
//! to the frozen contract codes and exit codes.
//!
//! `real_engine_roundtrip_proves_v03_to_v07_surfaces` extends the proof
//! to the v0.3-v0.7 typed surfaces (content, release, performance,
//! social). The release stage additionally requires `WMS_TEST_HMAC_KEY`
//! set in BOTH processes (the harness resolves the tenant secret that
//! the test signs provider observations with) and provisions the site's
//! deployment target itself via the engine-side seed path. Person
//! decisions ride one raw `recordContentDecision` harness call under a
//! person principal: the typed client carries no decision method on
//! purpose.

use std::process::Command;
use std::sync::Arc;

use serde_json::json;

use wms::exit_codes::{ContractErrorCode, EXIT_FAILURE, WmsError};
use wms::gateway::website_engine::{
    ActivateAssistantConfigArgs, CreateAssistantSessionArgs, CreateSiteArgs, CreateTenantArgs,
    PrepareLeadHandoffArgs, PutAssistantConfigVersionArgs, WebsiteEngineClient,
};
use wms::gateway::{HttpTransport, Transport};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use wms::config::{canonical_json, content_hash};
use wms::gateway::website_engine::{
    AppendProviderDeploymentArgs, BeginDeployRunArgs, BeginSocialPublicationArgs,
    CompleteDeployRunArgs, ContentDocumentQueryArgs, CreateContentInsightArgs,
    CreateContentVersionArgs, CreateEnhancementProposalArgs, CreateSocialPostDraftArgs,
    DecisionRequestListArgs,
    EnhancementProposalListArgs, FreezeSocialPostVersionArgs, PutContentDraftArgs,
    RecordGeoObservationArgs, RecordSocialPublicationObservationArgs, ReleaseItemsByManifestArgs,
    ReleaseManifestQueryArgs, RequestContentReviewArgs, ReconcileSocialPublicationArgs,
    RenewDeployLeaseArgs, SocialPostVersionsByDraftArgs, SocialPublicationsByVersionArgs,
};
use wms::release::ReleaseRuntime;

const SKIP_MESSAGE: &str =
    "skipping live-engine roundtrip: WMS_ENGINE_URL is not set (set it to the \
     local harness endpoint, e.g. http://127.0.0.1:5599/graphql, to prove the \
     typed client against the real engine)";

fn transport_with_principal(base_url: &str, principal: serde_json::Value) -> Arc<dyn Transport> {
    Arc::new(
        HttpTransport::new(
            base_url.to_string(),
            "harness-endpoint-test".to_string(),
            "harness-part-test".to_string(),
            "test-only-bearer".to_string(),
            HttpTransport::DEFAULT_TIMEOUT,
        )
        .expect("http transport builds")
        .with_test_principal(principal.to_string()),
    )
}

/// The engine contract provisions Marketing connections outside the
/// website GraphQL surface (provisioning path; see
/// `marketing_connection_repo.py`). Seed one active connection for the
/// freshly created site in the engine's own schema so the handoff
/// guard sees recorded evidence, exactly as the engine's own
/// certification tests do.
fn seed_marketing_connection(
    partition_key: &str,
    site_uuid: &str,
    run_uid: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let connection = uuid::Uuid::new_v4().to_string();
    let sql = format!(
        "INSERT INTO wme_marketing_connections \
         (partition_key, connection_uuid, site_uuid, mapped_endpoint, mapped_partition, \
          contract_version, allowed_operations, readiness_evidence, status, revision, \
          created_by, updated_by) \
         VALUES ('{partition_key}', '{connection}', '{site_uuid}', \
         'https://marketing-{run_uid}.test', '{partition_key}', 'v1', \
         '[\"prepareLeadHandoff\"]', '{{}}', 'active', 0, 'provisioning-roundtrip', \
         'provisioning-roundtrip') ON CONFLICT DO NOTHING",
    );
    let output = Command::new("docker")
        .args(["exec", "wme-pg", "psql", "-U", "wme", "-d", "wme", "-c", &sql])
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "marketing-connection provisioning seed failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(())
}

fn expect_payload_error(
    result: Result<(Option<wms::gateway::website_engine::Tenant>, bool), WmsError>,
) -> WmsError {
    match result {
        Ok(_) => panic!("denied mutation unexpectedly succeeded"),
        Err(error) => error,
    }
}

#[tokio::test(flavor = "current_thread")]
async fn real_engine_roundtrip_proves_typed_client() {
    let base_url = match std::env::var("WMS_ENGINE_URL") {
        Ok(url) => url,
        Err(_) => {
            eprintln!("{SKIP_MESSAGE}");
            return;
        }
    };
    let run_uid = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
    let endpoint_id = format!("ep-rt-{run_uid}");
    let part_id = format!("part-rt-{run_uid}");
    let partition = format!("{endpoint_id}#{part_id}");
    let operator = format!("operator:rt-{run_uid}");
    let operator_context = json!({
        "user_id": operator,
        "endpoint_id": endpoint_id,
        "part_id": part_id,
        "roles": ["operator"],
    });
    let client = WebsiteEngineClient::new(transport_with_principal(&base_url, operator_context));

    let tenant_name = format!("Roundtrip Tenant {run_uid}");
    let (tenant, replayed) = client
        .create_tenant(CreateTenantArgs {
            tenant_name: tenant_name.clone(),
            // Environment variable name the harness resolves for HMAC
            // key material (engine `resolve_hmac_key` fallback).
            hmac_secret_ref: "WMS_TEST_HMAC_KEY".to_string(),
            status: None,
        })
        .await
        .expect("createTenant over live transport must succeed");
    let tenant_uuid = tenant
        .as_ref()
        .and_then(|t| t.tenant_uuid.clone())
        .expect("createTenant returns a typed tenant with tenant_uuid");
    assert!(!replayed, "fresh partition must not replay");
    assert_eq!(
        tenant.as_ref().unwrap().tenant_name.as_deref(),
        Some(tenant_name.as_str())
    );
    assert_eq!(
        tenant.as_ref().unwrap().gateway_endpoint_id.as_deref(),
        Some(endpoint_id.as_str())
    );
    assert_eq!(
        tenant.as_ref().unwrap().gateway_part_id.as_deref(),
        Some(part_id.as_str())
    );

    let (replayed_tenant, replayed) = client
        .create_tenant(CreateTenantArgs {
            tenant_name: format!("Second Provision Call {run_uid}"),
            hmac_secret_ref: "WMS_TEST_HMAC_KEY".to_string(),
            status: None,
        })
        .await
        .expect("idempotent createTenant must succeed");
    assert!(replayed, "same partition replays the existing tenant");
    assert_eq!(
        replayed_tenant.and_then(|t| t.tenant_uuid),
        Some(tenant_uuid.clone())
    );

    let origin = format!("https://roundtrip-{run_uid}.test");
    let site = client
        .create_site(CreateSiteArgs {
            origin: origin.clone(),
            allowed_locales: Some(vec!["en".to_string()]),
            source_locale: Some("en".to_string()),
            authority_mode: Some("git-shadow".to_string()),
        })
        .await
        .expect("createSite over live transport must succeed");
    let site = site.expect("createSite returns a typed site");
    let site_uuid = site.site_uuid.clone().expect("site_uuid parses");
    assert_eq!(site.tenant_uuid.as_deref(), Some(tenant_uuid.as_str()));
    assert_eq!(site.origin.as_deref(), Some(origin.as_str()));
    assert_eq!(site.authority_mode.as_deref(), Some("git-shadow"));
    assert_eq!(site.source_locale.as_deref(), Some("en"));

    let config_version = client
        .put_assistant_config_version(PutAssistantConfigVersionArgs {
            site_uuid: site_uuid.clone(),
            consent_policy_version: "consent-v1".to_string(),
            model_provider: "test-provider".to_string(),
            model_name: "test-model".to_string(),
            model_terms_version: "terms-v1".to_string(),
            knowledge_scope: Some(json!({"kind": "none"})),
            allowed_lead_fields: Some(vec!["name".to_string(), "email".to_string()]),
            allowed_tools: Some(vec![]),
            disclosure: Some(json!({"text": "test disclosure"})),
            session_expiry_policy: None,
        })
        .await
        .expect("putAssistantConfigVersion over live transport must succeed");
    let config_version = config_version.expect("typed config version returned");
    let config_version_uuid = config_version
        .config_version_uuid
        .clone()
        .expect("config_version_uuid parses");

    // The engine's pilot readiness gate blocks config activation and
    // handoff preparation without recorded Marketing provisioning
    // evidence; seed it as soon as the site exists.
    seed_marketing_connection(&partition, &site_uuid, &run_uid)
        .expect("marketing-connection provisioning seed");
    client
        .activate_assistant_config(ActivateAssistantConfigArgs {
            site_uuid: site_uuid.clone(),
            config_version_uuid: config_version_uuid.clone(),
            expected_revision: None,
        })
        .await
        .expect("activateAssistantConfig over live transport must succeed");

    let visitor_token = format!("visitor-token-{run_uid}");
    let (session, replayed) = client
        .create_assistant_session(CreateAssistantSessionArgs {
            site_uuid: site_uuid.clone(),
            token: visitor_token.clone(),
        })
        .await
        .expect("createAssistantSession over live transport must succeed");
    let session = session.expect("typed session returned");
    assert!(!replayed, "fresh token must not replay");
    let session_uuid = session.session_uuid.clone().expect("session_uuid parses");
    assert_eq!(session.site_uuid.as_deref(), Some(site_uuid.as_str()));
    assert_eq!(
        session.config_version_uuid.as_deref(),
        Some(config_version_uuid.as_str())
    );
    assert_eq!(session.status.as_deref(), Some("active"));
    assert_eq!(session.owner_principal.as_deref(), Some(operator.as_str()));
    let token_hash = session.token_hash.clone().expect("token_hash parses");
    assert!(!token_hash.is_empty());
    assert_eq!(token_hash.len(), 64, "only the token hash persists");
    assert_ne!(token_hash, visitor_token, "the opaque token is never echoed");


    let confirmed_payload = json!({"name": "Ada Lovelace", "email": "ada@roundtrip.test"});
    let (handoff, replayed) = client
        .prepare_lead_handoff(PrepareLeadHandoffArgs {
            token: visitor_token.clone(),
            consent_policy_version: "consent-v1".to_string(),
            confirmed_payload: confirmed_payload.clone(),
            submission_key: None,
        })
        .await
        .expect("prepareLeadHandoff over live transport must succeed");
    let handoff = handoff.expect("typed handoff returned");
    assert!(!replayed, "fresh lead handoff must not replay");
    let submission_key = handoff
        .submission_key
        .clone()
        .expect("submission_key parses");
    assert_eq!(handoff.session_uuid.as_deref(), Some(session_uuid.as_str()));
    assert_eq!(handoff.site_uuid.as_deref(), Some(site_uuid.as_str()));
    assert_eq!(
        handoff.consent_policy_version.as_deref(),
        Some("consent-v1")
    );
    assert_eq!(
        handoff.recovery_state.as_deref(),
        Some("Prepared"),
        "a fresh handoff is in the Prepared state"
    );
    let hmac_value = handoff
        .confirmed_payload_hmac
        .clone()
        .expect("confirmed_payload_hmac parses");
    assert_eq!(hmac_value.len(), 64, "engine stores the HMAC only");

    let (replayed_handoff, replayed) = client
        .prepare_lead_handoff(PrepareLeadHandoffArgs {
            token: visitor_token.clone(),
            consent_policy_version: "consent-v1".to_string(),
            confirmed_payload: confirmed_payload.clone(),
            submission_key: Some(submission_key.clone()),
        })
        .await
        .expect("idempotent replay must succeed over the live engine");
    assert!(replayed, "same key and payload replays idempotently");
    assert_eq!(
        replayed_handoff.and_then(|h| h.handoff_uuid),
        handoff.handoff_uuid.clone(),
        "replay returns the same handoff, never mints a new key"
    );

    let visitor_context = json!({
        "user_id": format!("visitor:rt-{run_uid}"),
        "endpoint_id": endpoint_id,
        "part_id": part_id,
        "roles": [],
    });
    let denied_client =
        WebsiteEngineClient::new(transport_with_principal(&base_url, visitor_context));
    let denied = expect_payload_error(
        denied_client
            .create_tenant(CreateTenantArgs {
                tenant_name: format!("Denied Tenant {run_uid}"),
                hmac_secret_ref: "WMS_TEST_HMAC_KEY".to_string(),
                status: None,
            })
            .await,
    );
    match &denied {
        WmsError::Contract { code, message } => {
            assert_eq!(*code, ContractErrorCode::Forbidden);
            assert!(!message.is_empty(), "engine returns a guard message");
        }
        other => panic!("expected a mapped contract error, got {other:?}"),
    }
    assert_eq!(
        denied.exit_code(),
        EXIT_FAILURE,
        "FORBIDDEN maps to exit code 1 (frozen exit-code contract)"
    );
}
// -- v0.3-v0.7 typed surfaces: content, release, performance, social -----

const RECORD_CONTENT_DECISION_DOCUMENT: &str = "mutation RecordContentDecision($requestUuid: String!, $action: String!, $subjectHash: String!, $destination: String) { recordContentDecision(requestUuid: $requestUuid, action: $action, subjectHash: $subjectHash, destination: $destination) { decisionRequest { requestUuid subjectType subjectUuid subjectHash status resolvedDecisionUuid } decision { decisionUuid subjectHash action destination decidedBy actorKind } error { code message } } }";

/// One raw `recordContentDecision` harness call. The mutation is the
/// human decision surface (the typed client carries no method on
/// purpose), so the workbench-equivalent person path goes through the
/// harness HTTP surface with the principal the real gateway would
/// inject. Returns the full payload (including a refused call's
/// payload-level `error { code message }`).
async fn record_decision(
    base_url: &str,
    endpoint_id: &str,
    part_id: &str,
    user_id: &str,
    request_uuid: &str,
    subject_hash: &str,
    destination: Option<&str>,
) -> serde_json::Value {
    let principal = json!({
        "user_id": user_id,
        "endpoint_id": endpoint_id,
        "part_id": part_id,
        "roles": ["operator"],
    });
    let response = reqwest::Client::new()
        .post(base_url)
        .header("Authorization", "Bearer test-only-bearer")
        .header("Part-Id", part_id)
        .header("Endpoint-Id", endpoint_id)
        .header("X-Test-Principal", principal.to_string())
        .json(&json!({
            "query": RECORD_CONTENT_DECISION_DOCUMENT,
            "variables": {
                "requestUuid": request_uuid,
                "action": "approve",
                "subjectHash": subject_hash,
                "destination": destination,
            },
        }))
        .send()
        .await
        .expect("recordContentDecision reaches the harness");
    assert!(
        response.status().is_success(),
        "harness returned HTTP {response:?}"
    );
    let envelope: serde_json::Value =
        response.json().await.expect("harness returns a GraphQL envelope");
    envelope
        .get("data")
        .and_then(|data| data.get("recordContentDecision"))
        .cloned()
        .expect("harness returns the recordContentDecision payload")
}

fn expect_contract_error<T>(result: Result<T, WmsError>, expected: ContractErrorCode) {
    match result {
        Ok(_) => panic!("the mutation unexpectedly succeeded; expected {expected:?}"),
        Err(WmsError::Contract { code, .. }) => {
            assert_eq!(
                code, expected,
                "engine returned a different payload-level contract code"
            );
        }
        Err(other) => panic!("expected a payload-level contract error {expected:?}, got {other:?}"),
    }
}

/// Provision the site's deployment target exactly like the engine's
/// own certification tests do (`wme_deployment_targets`, authorized).
fn seed_deployment_target(
    partition_key: &str,
    site_uuid: &str,
    run_uid: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let target_uuid = uuid::Uuid::new_v4().simple().to_string();
    let sql = format!(
        "INSERT INTO wme_deployment_targets \
         (partition_key, target_uuid, site_uuid, provider, account_ref, \
          status, revision, created_by, updated_by) \
         VALUES ('{partition_key}', '{target_uuid}', '{site_uuid}', 'ftp', \
         'roundtrip-{run_uid}', 'authorized', 0, 'provisioning-roundtrip', \
         'provisioning-roundtrip') ON CONFLICT DO NOTHING",
    );
    let output = Command::new("docker")
        .args(["exec", "wme-pg", "psql", "-U", "wme", "-d", "wme", "-c", &sql])
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "deployment-target provisioning seed failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(target_uuid)
}
/// Provision the site's content collection exactly like the engine's
/// own certification tests do (`wme_content_collections`).
fn seed_content_collection(
    partition_key: &str,
    site_uuid: &str,
    run_uid: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let collection_uuid = uuid::Uuid::new_v4().simple().to_string();
    let sql = format!(
        "INSERT INTO wme_content_collections \
         (partition_key, collection_uuid, site_uuid, name, slug, source, \
          revision, created_by, updated_by) \
         VALUES ('{partition_key}', '{collection_uuid}', '{site_uuid}', \
         'Governance Roundtrip {run_uid}', 'governance-{run_uid}', 'manual', 0, \
         'provisioning-roundtrip', 'provisioning-roundtrip') ON CONFLICT DO NOTHING",
    );
    let output = Command::new("docker")
        .args(["exec", "wme-pg", "psql", "-U", "wme", "-d", "wme", "-c", &sql])
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "content-collection provisioning seed failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(collection_uuid)
}

fn sha256_hex(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

/// The tenant HMAC over the canonical serialization of the parsed
/// observation object (`utils/crypto.py: hmac_payload`), which is what
/// `appendProviderDeployment` verifies server side.
fn tenant_hmac_signature(hmac_key: &[u8], observation: &serde_json::Value) -> String {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(hmac_key)
        .expect("HMAC accepts any key length");
    mac.update(canonical_json(observation).as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

#[tokio::test(flavor = "current_thread")]
async fn real_engine_roundtrip_proves_v03_to_v07_surfaces() {
    let base_url = match std::env::var("WMS_ENGINE_URL") {
        Ok(url) => url,
        Err(_) => {
            eprintln!("{SKIP_MESSAGE}");
            return;
        }
    };
    let run_uid = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
    let endpoint_id = format!("ep-rt-{run_uid}");
    let part_id = format!("part-rt-{run_uid}");
    let partition = format!("{endpoint_id}#{part_id}");
    let operator = format!("operator:rt-{run_uid}");
    let agent = format!("agent:rt-{run_uid}");
    let scheduler = format!("scheduler:rt-{run_uid}");

    let client = WebsiteEngineClient::new(transport_with_principal(
        &base_url,
        json!({"user_id": operator.clone(), "endpoint_id": endpoint_id, "part_id": part_id, "roles": ["operator"]}),
    ));
    let agent_client = WebsiteEngineClient::new(transport_with_principal(
        &base_url,
        json!({"user_id": agent.clone(), "endpoint_id": endpoint_id, "part_id": part_id, "roles": ["agent"]}),
    ));
    let scheduler_client = WebsiteEngineClient::new(transport_with_principal(
        &base_url,
        json!({"user_id": scheduler.clone(), "endpoint_id": endpoint_id, "part_id": part_id, "roles": ["scheduler"]}),
    ));

    // Fresh partition per run: everything below lives inside this
    // tenant's RLS scope, so there is no cross-run state to clean.
    let (tenant, replayed) = client
        .create_tenant(CreateTenantArgs {
            tenant_name: format!("Governance Roundtrip {run_uid}"),
            hmac_secret_ref: "WMS_TEST_HMAC_KEY".to_string(),
            status: None,
        })
        .await
        .expect("createTenant over live transport must succeed");
    assert!(!replayed);
    let tenant_uuid = tenant
        .as_ref()
        .and_then(|t| t.tenant_uuid.clone())
        .expect("typed tenant with tenant_uuid");
    let site = client
        .create_site(CreateSiteArgs {
            origin: format!("https://governance-{run_uid}.test"),
            allowed_locales: Some(vec!["en".to_string()]),
            source_locale: Some("en".to_string()),
            authority_mode: Some("git-shadow".to_string()),
        })
        .await
        .expect("createSite over live transport must succeed")
        .expect("typed site returned");
    let site_uuid = site.site_uuid.clone().expect("site_uuid parses");
    assert_eq!(site.tenant_uuid.as_deref(), Some(tenant_uuid.as_str()));

    // -- content (v0.3): draft -> version -> review -> person decision --
    let content = json!({
        "title": format!("Governance Roundtrip {run_uid}"),
        "body": format!("content body {run_uid}"),
    });
    let collection_uuid =
        seed_content_collection(&partition, &site_uuid, &run_uid).expect("content collection seed");
    let (document, locale_content) = agent_client
        .put_content_draft(PutContentDraftArgs {
            collection_uuid: Some(collection_uuid.clone()),
            site_uuid: Some(site_uuid.clone()),
            slug: Some(format!("governance-{run_uid}")),
            title: Some(format!("Governance Roundtrip {run_uid}")),
            document_type: Some("article".to_string()),
            locale: Some("en".to_string()),
            document_uuid: None,
            expected_revision: None,
            content: content.clone(),
        })
        .await
        .expect("putContentDraft over live transport must succeed");
    let document = document.expect("typed content document returned");
    let document_uuid = document.document_uuid.clone().expect("document_uuid parses");
    assert_eq!(document.site_uuid.as_deref(), Some(site_uuid.as_str()));
    assert_eq!(
        document.collection_uuid.as_deref(),
        Some(collection_uuid.as_str())
    );
    assert_eq!(
        document.slug.as_deref(),
        Some(format!("governance-{run_uid}").as_str())
    );
    assert_eq!(document.document_type.as_deref(), Some("article"));
    assert_eq!(document.revision, Some(1), "a created draft starts at revision 1");
    let locale_content = locale_content.expect("typed locale draft returned");
    assert_eq!(
        locale_content.document_uuid.as_deref(),
        Some(document_uuid.as_str())
    );
    assert_eq!(locale_content.locale.as_deref(), Some("en"));
    assert_eq!(locale_content.content.as_ref(), Some(&content));

    // The live engine's day-one actor matrix allows the agent to
    // propose drafts but reserves version snapshots for persons.
    let (version, replayed) = client
        .create_content_version(CreateContentVersionArgs {
            document_uuid: document_uuid.clone(),
            locale: Some("en".to_string()),
            content: None,
            source_type: None,
            source_ref: None,
            source_hash: None,
        })
        .await
        .expect("createContentVersion over live transport must succeed");
    let version = version.expect("typed content version returned");
    assert!(!replayed, "a fresh content hash must not replay");
    let version_uuid = version.version_uuid.clone().expect("version_uuid parses");
    assert_eq!(version.site_uuid.as_deref(), Some(site_uuid.as_str()));
    assert_eq!(version.document_uuid.as_deref(), Some(document_uuid.as_str()));
    assert_eq!(version.version_no, Some(1));
    assert_eq!(version.content.as_ref(), Some(&content));
    assert_eq!(
        version.content_hash.as_deref(),
        Some(content_hash(&version.content.clone().unwrap()).as_str()),
        "the engine binds the canonical content hash"
    );
    assert_eq!(version.source_type.as_deref(), Some("manual"));
    // The SDL single-read shape returns the document type directly.
    let stored_document = client
        .content_document(ContentDocumentQueryArgs {
            document_uuid: document_uuid.clone(),
        })
        .await
        .expect("contentDocument read over live transport must succeed")
        .expect("typed document read returned");
    assert_eq!(
        stored_document.document_uuid.as_deref(),
        Some(document_uuid.as_str())
    );
    assert_eq!(stored_document.slug.as_deref(), document.slug.as_deref());
    let (replayed_version, replayed) = client
        .create_content_version(CreateContentVersionArgs {
            document_uuid: document_uuid.clone(),
            locale: Some("en".to_string()),
            content: None,
            source_type: None,
            source_ref: None,
            source_hash: None,
        })
        .await
        .expect("identical createContentVersion must succeed");
    assert!(replayed, "an identical content hash replays the stored version");
    assert_eq!(
        replayed_version.and_then(|v| v.version_uuid),
        Some(version_uuid.clone())
    );

    let (review_request, replayed) = agent_client
        .request_content_review(RequestContentReviewArgs {
            subject_uuid: version_uuid.clone(),
            subject_type: Some("content_version".to_string()),
            request_type: Some("content_review".to_string()),
        })
        .await
        .expect("requestContentReview over live transport must succeed");
    let review_request = review_request.expect("typed decision request returned");
    assert!(!replayed);
    let review_request_uuid = review_request
        .request_uuid
        .clone()
        .expect("request_uuid parses");
    assert_eq!(review_request.subject_type.as_deref(), Some("content_version"));
    assert_eq!(review_request.subject_uuid.as_deref(), Some(version_uuid.as_str()));
    assert_eq!(
        review_request.subject_hash.as_deref(),
        Some(version.content_hash.as_deref().expect("content hash").to_string().as_str())
    );
    assert_eq!(review_request.status.as_deref(), Some("pending"));
    assert_eq!(review_request.requested_by.as_deref(), Some(agent.as_str()));
    assert!(review_request.resolved_decision_uuid.is_none());

    // The engine rejects agent principals at the human decision
    // surface structurally, even under a human-sounding role.
    let denied = record_decision(
        &base_url,
        &endpoint_id,
        &part_id,
        &agent,
        &review_request_uuid,
        &version.content_hash.clone().unwrap(),
        None,
    )
    .await;
    assert_eq!(
        denied.get("error").and_then(|e| e.get("code")).and_then(|c| c.as_str()),
        Some("FORBIDDEN"),
        "agents are structurally denied at the decision surface: {denied}"
    );

    // A person decides; the decision binds the exact subject hash.
    let decided = record_decision(
        &base_url,
        &endpoint_id,
        &part_id,
        &operator,
        &review_request_uuid,
        &version.content_hash.clone().unwrap(),
        None,
    )
    .await;
    assert!(
        decided.get("error").filter(|error| !error.is_null()).is_none(),
        "the person decision must be accepted: {decided}"
    );
    assert_eq!(decided["decision"]["action"].as_str(), Some("approve"));
    assert_eq!(decided["decision"]["decidedBy"].as_str(), Some(operator.as_str()));
    assert_eq!(decided["decision"]["actorKind"].as_str(), Some("person"));
    assert_eq!(
        decided["decision"]["subjectHash"].as_str(),
        version.content_hash.as_deref()
    );
    assert_eq!(decided["decisionRequest"]["status"].as_str(), Some("decided"));
    assert_eq!(
        decided["decisionRequest"]["resolvedDecisionUuid"].as_str(),
        decided["decision"]["decisionUuid"].as_str()
    );
    let decided_list = client
        .decision_request_list(DecisionRequestListArgs {
            status: Some("decided".to_string()),
            page_number: None,
            limit: None,
        })
        .await
        .expect("decisionRequestList over live transport must succeed");
    assert!(
        decided_list
            .decision_request_list
            .as_deref()
            .expect("typed decision request list")
            .iter()
            .any(|request| {
                request.request_uuid.as_deref() == Some(review_request_uuid.as_str())
                    && request.resolved_decision_uuid.is_some()
            })
    );

    // -- release (v0.4): freeze -> fence -> renew -> signed observe ------
    let hmac_key = std::env::var("WMS_TEST_HMAC_KEY").expect(
        "WMS_TEST_HMAC_KEY must be set in BOTH the engine harness process (tenant \
         secret resolution) and this test process (provider signature)",
    );
    let target_uuid =
        seed_deployment_target(&partition, &site_uuid, &run_uid).expect("deployment target seed");
    let release_runtime = ReleaseRuntime::new(client.clone(), hmac_key.as_bytes().to_vec());
    let bindings = ReleaseRuntime::build_item_bindings(std::slice::from_ref(&version));
    let frozen = release_runtime
        .freeze(
            &site_uuid,
            &target_uuid,
            &format!("Release {run_uid}"),
            &bindings,
        )
        .await
        .expect("freezeReleaseManifest over live transport must succeed");
    assert!(!frozen.replayed, "a fresh item set must not replay");
    let manifest = &frozen.manifest;
    let manifest_uuid = manifest.manifest_uuid.clone().expect("manifest_uuid parses");
    assert_eq!(manifest.status.as_deref(), Some("frozen"));
    assert_eq!(manifest.item_count, Some(1));
    assert_eq!(
        manifest.manifest_hash.as_deref(),
        Some(frozen.manifest_hash())
    );
    assert_eq!(
        manifest.frozen_by.as_deref(),
        Some(operator.as_str()),
        "freezing stays a person/editor act"
    );
    let manifest_hash = frozen.manifest_hash().to_string();

    // The engine itself opens the pending review request at freeze
    // (subject_type release_manifest, bound to the manifest hash); a
    // person decides it before any deploy claim is allowed.
    let pending = client
        .decision_request_list(DecisionRequestListArgs {
            status: Some("pending".to_string()),
            page_number: None,
            limit: None,
        })
        .await
        .expect("pending decisionRequestList over live transport must succeed");
    let manifest_request = pending
        .decision_request_list
        .as_deref()
        .expect("typed pending request list")
        .iter()
        .find(|request| request.subject_uuid.as_deref() == Some(manifest_uuid.as_str()))
        .expect("the engine pends a release_manifest review request at freeze");
    assert_eq!(
        manifest_request.subject_type.as_deref(),
        Some("release_manifest")
    );
    assert_eq!(
        manifest_request.subject_hash.as_deref(),
        Some(manifest_hash.as_str())
    );
    let manifest_request_uuid = manifest_request.request_uuid.clone().expect("request_uuid");
    let decided_manifest = record_decision(
        &base_url,
        &endpoint_id,
        &part_id,
        &operator,
        &manifest_request_uuid,
        &manifest_hash,
        None,
    )
    .await;
    assert!(
        decided_manifest
            .get("error")
            .filter(|error| !error.is_null())
            .is_none(),
        "the manifest decision must be accepted: {decided_manifest}"
    );

    expect_contract_error(
        agent_client.begin_deploy_run(BeginDeployRunArgs {
            manifest_uuid: manifest_uuid.clone(),
            expected_manifest_hash: "f".repeat(64),
        })
        .await,
        ContractErrorCode::StaleSubject,
    );
    let (deploy_run, replayed) = agent_client
        .begin_deploy_run(BeginDeployRunArgs {
            manifest_uuid: manifest_uuid.clone(),
            expected_manifest_hash: manifest_hash.clone(),
        })
        .await
        .expect("beginDeployRun over live transport must succeed");
    let deploy_run = deploy_run.expect("typed deploy run returned");
    assert!(!replayed);
    let deploy_run_uuid = deploy_run
        .deploy_run_uuid
        .clone()
        .expect("deploy_run_uuid parses");
    assert_eq!(deploy_run.status.as_deref(), Some("running"));
    assert_eq!(deploy_run.lease_seconds, Some(600));
    assert_eq!(deploy_run.manifest_hash.as_deref(), Some(manifest_hash.as_str()));
    let fence_token = deploy_run
        .fence_token
        .clone()
        .expect("beginDeployRun ships the plaintext fence token exactly once");
    assert_eq!(
        deploy_run.fence_token_hash.as_deref(),
        Some(sha256_hex(&fence_token).as_str()),
        "only the fence token hash is stored"
    );
    assert_ne!(deploy_run.fence_token_hash.as_deref(), Some(fence_token.as_str()));

    expect_contract_error(
        scheduler_client
            .renew_deploy_lease(RenewDeployLeaseArgs {
                deploy_run_uuid: deploy_run_uuid.clone(),
                fence_token: "f".repeat(64),
            })
            .await,
        ContractErrorCode::Forbidden,
    );
    let renewed = scheduler_client
        .renew_deploy_lease(RenewDeployLeaseArgs {
            deploy_run_uuid: deploy_run_uuid.clone(),
            fence_token: fence_token.clone(),
        })
        .await
        .expect("renewDeployLease over live transport must succeed")
        .expect("typed renewed deploy run returned");
    assert_eq!(renewed.status.as_deref(), Some("running"));
    assert_eq!(renewed.lease_seconds, Some(600));

    let observation = json!({
        "provider": "ftp",
        "artifact_url": format!("s3://governance-{run_uid}/index.html"),
        "bytes": 1234,
    });
    expect_contract_error(
        agent_client
            .append_provider_deployment(AppendProviderDeploymentArgs {
                deploy_run_uuid: deploy_run_uuid.clone(),
                fence_token: fence_token.clone(),
                observation: observation.to_string(),
                signature: "0".repeat(64),
            })
            .await,
        ContractErrorCode::Forbidden,
    );
    let signature = tenant_hmac_signature(hmac_key.as_bytes(), &observation);
    let (provider_deployment, replayed) = agent_client
        .append_provider_deployment(AppendProviderDeploymentArgs {
            deploy_run_uuid: deploy_run_uuid.clone(),
            fence_token: fence_token.clone(),
            observation: observation.to_string(),
            signature: signature.clone(),
        })
        .await
        .expect("appendProviderDeployment over live transport must succeed");
    let provider_deployment = provider_deployment.expect("typed provider deployment returned");
    assert!(!replayed);
    assert_eq!(
        provider_deployment.deploy_run_uuid.as_deref(),
        Some(deploy_run_uuid.as_str())
    );
    assert_eq!(
        provider_deployment.observation_hash.as_deref(),
        Some(content_hash(&observation).as_str()),
        "the engine stores the canonical observation hash"
    );
    assert_eq!(provider_deployment.observation.as_ref(), Some(&observation));
    assert_eq!(provider_deployment.signature.as_deref(), Some(signature.as_str()));

    let completed = agent_client
        .complete_deploy_run(CompleteDeployRunArgs {
            deploy_run_uuid: deploy_run_uuid.clone(),
            fence_token: fence_token.clone(),
            outcome: "completed".to_string(),
            evidence: Some(json!({"provider": "ftp", "check": "passed"})),
        })
        .await
        .expect("completeDeployRun over live transport must succeed")
        .expect("typed completed deploy run returned");
    assert_eq!(completed.status.as_deref(), Some("completed"));
    assert_eq!(completed.outcome.as_deref(), Some("completed"));
    assert!(completed.completed_at.is_some());

    let stored_manifest = agent_client
        .release_manifest(ReleaseManifestQueryArgs {
            manifest_uuid: manifest_uuid.clone(),
        })
        .await
        .expect("releaseManifest over live transport must succeed")
        .expect("typed manifest read returned");
    assert_eq!(
        stored_manifest.manifest_hash.as_deref(),
        Some(manifest_hash.as_str())
    );
    let items = agent_client
        .release_items_by_manifest(ReleaseItemsByManifestArgs {
            manifest_uuid: manifest_uuid.clone(),
            page_number: None,
            limit: None,
        })
        .await
        .expect("releaseItemsByManifest over live transport must succeed");
    let items = items.release_item_list.expect("typed release item list");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].item_index, Some(0));
    assert_eq!(items[0].item_type.as_deref(), Some("content_version"));
    assert_eq!(items[0].subject_uuid.as_deref(), Some(version_uuid.as_str()));
    assert_eq!(
        items[0].subject_hash.as_deref(),
        version.content_hash.as_deref()
    );
    assert_eq!(items[0].exact_version.as_deref(), Some("1"));

    // -- performance (v0.6): observation -> insight -> proposal ----------
    let geo_args = RecordGeoObservationArgs {
        site_uuid: site_uuid.clone(),
        query_cohort: format!("geo-cohort-{run_uid}"),
        status: "cited".to_string(),
        citation_refs: vec![format!("https://governance-{run_uid}.test/citation")],
        locale: Some("en".to_string()),
        surface: Some("web".to_string()),
        observed_at: None,
        evidence_notes: Some(json!({"kind": "roundtrip"})),
    };
    let (geo_observation, replayed) = agent_client
        .record_geo_observation(geo_args.clone())
        .await
        .expect("recordGeoObservation over live transport must succeed");
    let geo_observation = geo_observation.expect("typed geo observation returned");
    assert!(!replayed);
    let geo_observation_uuid = geo_observation
        .observation_uuid
        .clone()
        .expect("observation_uuid parses");
    assert_eq!(geo_observation.site_uuid.as_deref(), Some(site_uuid.as_str()));
    assert_eq!(geo_observation.query_cohort.as_deref(), Some(geo_args.query_cohort.as_str()));
    assert_eq!(
        geo_observation.status.as_deref(),
        Some("cited"),
        "the engine stores the reported status verbatim"
    );
    assert_eq!(
        geo_observation.citation_refs.as_deref().expect("typed citation refs").len(),
        1
    );
    let (replayed_geo, replayed) = agent_client
        .record_geo_observation(geo_args)
        .await
        .expect("identical recordGeoObservation must succeed");
    assert!(replayed, "an identical observation replays the stored row");
    assert_eq!(
        replayed_geo.and_then(|g| g.observation_uuid),
        Some(geo_observation_uuid.clone())
    );

    expect_contract_error(
        agent_client
            .create_content_insight(CreateContentInsightArgs {
                site_uuid: site_uuid.clone(),
                hypothesis: "orphan evidence must be refused".to_string(),
                geo_observation_uuids: vec![uuid::Uuid::new_v4().to_string()],
                metrics_snapshot_uuids: vec![],
                baseline_window_start: None,
                baseline_window_end: None,
                comparison_window_start: None,
                comparison_window_end: None,
                baseline_content_version_uuid: None,
                confounder_notes: None,
            })
            .await,
        ContractErrorCode::Conflict,
    );
    let insight = agent_client
        .create_content_insight(CreateContentInsightArgs {
            site_uuid: site_uuid.clone(),
            hypothesis: format!("citation presence moved for cohort {run_uid}"),
            geo_observation_uuids: vec![geo_observation_uuid.clone()],
            metrics_snapshot_uuids: vec![],
            baseline_window_start: None,
            baseline_window_end: None,
            comparison_window_start: None,
            comparison_window_end: None,
            baseline_content_version_uuid: Some(version_uuid.clone()),
            confounder_notes: Some(json!({"roundtrip": true})),
        })
        .await
        .expect("createContentInsight over live transport must succeed")
        .expect("typed content insight returned");
    let insight_uuid = insight.insight_uuid.clone().expect("insight_uuid parses");
    assert_eq!(
        insight.hypothesis.as_deref(),
        Some(format!("citation presence moved for cohort {run_uid}").as_str())
    );
    assert_eq!(
        insight.baseline_content_version_uuid.as_deref(),
        Some(version_uuid.as_str())
    );
    let proposal = agent_client
        .create_enhancement_proposal(CreateEnhancementProposalArgs {
            site_uuid: site_uuid.clone(),
            insight_uuid: insight_uuid.clone(),
            baseline_content_version_uuid: version_uuid.clone(),
            proposed_text: format!("revised copy for {run_uid}"),
            target_content_version_uuid: None,
            limitations: Some(json!({"evidence": "single-cohort citation observation"})),
        })
        .await
        .expect("createEnhancementProposal over live transport must succeed")
        .expect("typed enhancement proposal returned");
    let proposal_uuid = proposal.proposal_uuid.clone().expect("proposal_uuid parses");
    assert_eq!(
        proposal.status.as_deref(),
        Some("proposed"),
        "a proposal stays bound to human review"
    );
    assert_eq!(proposal.insight_uuid.as_deref(), Some(insight_uuid.as_str()));
    let proposals = agent_client
        .enhancement_proposal_list(EnhancementProposalListArgs {
            site_uuid: Some(site_uuid.clone()),
            status: Some("proposed".to_string()),
            page_number: None,
            limit: None,
        })
        .await
        .expect("enhancementProposalList over live transport must succeed");
    assert!(
        proposals
            .enhancement_proposal_list
            .as_deref()
            .expect("typed proposal list")
            .iter()
            .any(|p| p.proposal_uuid.as_deref() == Some(proposal_uuid.as_str()))
    );

    // -- social (v0.7): draft -> freeze -> destination decision -> ... ---
    let body = format!("round trip announcement {run_uid}");
    let draft = agent_client
        .create_social_post_draft(CreateSocialPostDraftArgs {
            site_uuid: site_uuid.clone(),
            platform: "linkedin".to_string(),
            body: body.clone(),
            media_refs: vec![],
            link_metadata: None,
        })
        .await
        .expect("createSocialPostDraft over live transport must succeed")
        .expect("typed social post draft returned");
    let draft_uuid = draft.draft_uuid.clone().expect("draft_uuid parses");
    assert_eq!(draft.site_uuid.as_deref(), Some(site_uuid.as_str()));
    assert_eq!(draft.platform.as_deref(), Some("linkedin"));
    assert_eq!(draft.body.as_deref(), Some(body.as_str()));
    let draft_revision = draft.revision.expect("draft revision stored");

    expect_contract_error(
        agent_client
            .freeze_social_post_version(FreezeSocialPostVersionArgs {
                draft_uuid: draft_uuid.clone(),
                expected_draft_revision: Some(draft_revision + 5),
            })
            .await,
        ContractErrorCode::StaleSubject,
    );
    let (social_version, replayed) = agent_client
        .freeze_social_post_version(FreezeSocialPostVersionArgs {
            draft_uuid: draft_uuid.clone(),
            expected_draft_revision: Some(draft_revision),
        })
        .await
        .expect("freezeSocialPostVersion over live transport must succeed");
    let social_version = social_version.expect("typed social post version returned");
    assert!(!replayed);
    let social_version_uuid = social_version
        .version_uuid
        .clone()
        .expect("version_uuid parses");
    assert_eq!(social_version.draft_uuid.as_deref(), Some(draft_uuid.as_str()));
    assert_eq!(social_version.body.as_deref(), Some(body.as_str()));
    let post_hash = social_version.post_hash.clone().expect("post_hash parses");
    assert_eq!(post_hash.len(), 64, "the frozen copy carries the post hash");
    let (again, replayed) = agent_client
        .freeze_social_post_version(FreezeSocialPostVersionArgs {
            draft_uuid: draft_uuid.clone(),
            expected_draft_revision: Some(draft_revision),
        })
        .await
        .expect("identical freeze must succeed");
    assert!(replayed, "an identical freeze replays the immutable version");
    assert_eq!(again.and_then(|v| v.version_uuid), Some(social_version_uuid.clone()));
    let versions = agent_client
        .social_post_versions_by_draft(SocialPostVersionsByDraftArgs {
            draft_uuid: draft_uuid.clone(),
            page_number: None,
            limit: None,
        })
        .await
        .expect("socialPostVersionsByDraft over live transport must succeed");
    assert!(
        versions
            .social_post_version_list
            .as_deref()
            .expect("typed version list")
            .iter()
            .any(|v| v.version_uuid.as_deref() == Some(social_version_uuid.as_str()))
    );

    // The freeze itself opens the pending review request bound to the
    // frozen post hash; the person decides that existing request.
    let social_pending = client
        .decision_request_list(DecisionRequestListArgs {
            status: Some("pending".to_string()),
            page_number: None,
            limit: None,
        })
        .await
        .expect("pending social decisionRequestList over live transport must succeed");
    let social_request = social_pending
        .decision_request_list
        .as_deref()
        .expect("typed pending request list")
        .iter()
        .find(|request| request.subject_uuid.as_deref() == Some(social_version_uuid.as_str()))
        .expect("freezing pends a social_post_version review request");
    assert_eq!(social_request.subject_type.as_deref(), Some("social_post_version"));
    assert_eq!(
        social_request.subject_hash.as_deref(),
        Some(post_hash.as_str()),
        "the review request pins the frozen post hash"
    );
    let social_review_uuid = social_request.request_uuid.clone().expect("request_uuid");
    let decided_social = record_decision(
        &base_url,
        &endpoint_id,
        &part_id,
        &operator,
        &social_review_uuid,
        &post_hash,
        Some("linkedin"),
    )
    .await;
    assert!(
        decided_social.get("error").filter(|error| !error.is_null()).is_none(),
        "the destination-bound decision must be accepted: {decided_social}"
    );
    assert_eq!(
        decided_social["decision"]["destination"].as_str(),
        Some("linkedin")
    );

    // Another destination is NOT covered by that decision.
    expect_contract_error(
        agent_client
            .begin_social_publication(BeginSocialPublicationArgs {
                version_uuid: social_version_uuid.clone(),
                destination: "linkedin:second-account".to_string(),
                expected_post_hash: post_hash.clone(),
            })
            .await,
        ContractErrorCode::Forbidden,
    );
    expect_contract_error(
        agent_client
            .begin_social_publication(BeginSocialPublicationArgs {
                version_uuid: social_version_uuid.clone(),
                destination: "linkedin".to_string(),
                expected_post_hash: "0".repeat(64),
            })
            .await,
        ContractErrorCode::StaleSubject,
    );
    let (publication, replayed) = agent_client
        .begin_social_publication(BeginSocialPublicationArgs {
            version_uuid: social_version_uuid.clone(),
            destination: "linkedin".to_string(),
            expected_post_hash: post_hash.clone(),
        })
        .await
        .expect("beginSocialPublication over live transport must succeed");
    let publication = publication.expect("typed social publication returned");
    assert!(!replayed);
    let publication_uuid = publication
        .publication_uuid
        .clone()
        .expect("publication_uuid parses");
    assert_eq!(publication.destination.as_deref(), Some("linkedin"));
    assert_eq!(publication.platform.as_deref(), Some("linkedin"));
    assert_eq!(publication.post_hash.as_deref(), Some(post_hash.as_str()));
    assert_eq!(publication.status.as_deref(), Some("running"));
    let publication_fence = publication
        .fence_token
        .clone()
        .expect("beginSocialPublication ships the plaintext fence token exactly once");
    assert_eq!(
        publication.fence_token_hash.as_deref(),
        Some(sha256_hex(&publication_fence).as_str())
    );

    // The fenced worker observed the write through an unresolved
    // channel: the engine parks the publication instead of failing it.
    // This surface accepts the observation without a signature (the
    // engine verifies the HMAC only when a signature is presented;
    // appendProviderDeployment above required it).
    let (observed, replayed) = agent_client
        .record_social_publication_observation(RecordSocialPublicationObservationArgs {
            publication_uuid: publication_uuid.clone(),
            fence_token: publication_fence.clone(),
            result: "unknown".to_string(),
            provider_refs: vec![],
            observation: json!({"provider": "linkedin", "received": true}),
            signature: None,
        })
        .await
        .expect("recordSocialPublicationObservation over live transport must succeed");
    let observed = observed.expect("typed observed publication returned");
    assert!(!replayed);
    assert_eq!(
        observed.status.as_deref(),
        Some("pending_reconciliation"),
        "unknown parks the publication, never auto-fails it"
    );
    assert!(observed.outcome.is_none());

    let reconciled = scheduler_client
        .reconcile_social_publication(ReconcileSocialPublicationArgs {
            publication_uuid: publication_uuid.clone(),
            fence_token: publication_fence.clone(),
            finding: "posted".to_string(),
            provider_refs: vec![format!("urn:linkedin:post:{run_uid}")],
            evidence: Some(json!({"confirmed_by": "reconciliation worker"})),
        })
        .await
        .expect("reconcileSocialPublication over live transport must succeed")
        .expect("typed reconciled publication returned");
    assert_eq!(reconciled.status.as_deref(), Some("posted"));
    assert_eq!(reconciled.outcome.as_deref(), Some("posted"));
    assert!(
        reconciled
            .provider_refs
            .as_deref()
            .expect("typed provider refs")
            .contains(&format!("urn:linkedin:post:{run_uid}"))
    );
    assert!(reconciled.completed_at.is_some());
    let publications = agent_client
        .social_publications_by_version(SocialPublicationsByVersionArgs {
            version_uuid: social_version_uuid.clone(),
            page_number: None,
            limit: None,
        })
        .await
        .expect("socialPublicationsByVersion over live transport must succeed");
    assert!(
        publications
            .social_publication_list
            .as_deref()
            .expect("typed publication list")
            .iter()
            .any(|p| p.publication_uuid.as_deref() == Some(publication_uuid.as_str())
                && p.status.as_deref() == Some("posted"))
    );
}
