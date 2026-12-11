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

use std::process::Command;
use std::sync::Arc;

use serde_json::json;

use wms::exit_codes::{ContractErrorCode, EXIT_FAILURE, WmsError};
use wms::gateway::website_engine::{
    ActivateAssistantConfigArgs, CreateAssistantSessionArgs, CreateSiteArgs, CreateTenantArgs,
    PrepareLeadHandoffArgs, PutAssistantConfigVersionArgs, WebsiteEngineClient,
};
use wms::gateway::{HttpTransport, Transport};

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
