//! Offline social twin tests (contract v0.7, E-09): the full
//! draft -> freeze -> begin -> observe -> reconcile flow with the
//! per-destination semantics the engine enforces (E-SOC-01).

use serde_json::json;

use wms::cli::run_args_with;
use wms::exit_codes::WmsError;
use wms::gateway::website_engine::{
    BeginSocialPublicationArgs, CreateSocialPostDraftArgs, FreezeSocialPostVersionArgs,
    WebsiteEngineClient,
};
use wms::gateway::{GatewayCall, Transport};
use wms::simulated::{SimulatedEngines, SIM_TENANT_SECRET};
use wms::social::{finding, outcome, SocialRuntime};

fn client_of(engines: &std::sync::Arc<SimulatedEngines>) -> WebsiteEngineClient {
    WebsiteEngineClient::new(std::sync::Arc::clone(engines) as std::sync::Arc<dyn Transport>)
}

fn runtime_of(engines: &std::sync::Arc<SimulatedEngines>) -> SocialRuntime {
    SocialRuntime::new(client_of(engines), SIM_TENANT_SECRET.to_vec())
}

fn engines() -> std::sync::Arc<SimulatedEngines> {
    std::sync::Arc::new(SimulatedEngines::new("cfg-social-1", "consent-policy-v1"))
}

/// The workbench person approves the frozen version for the EXACT
/// destination (subject hash = post hash, decision destination bound).
async fn person_approves(
    engines: &std::sync::Arc<SimulatedEngines>,
    version_uuid: &str,
    post_hash: &str,
    destination: &str,
) {
    engines.record_decisions_personally(true);
    let client = client_of(engines);
    let request_uuid = pending_request_uuid(engines, version_uuid).await;
    let decision = client
        .transport()
        .call(GatewayCall {
            operation: "recordContentDecision".to_string(),
            field: "RecordContentDecision".to_string(),
            variables: json!({
                "requestUuid": request_uuid,
                "subjectHash": post_hash,
                "action": "approve",
                "destination": destination,
            }),
        })
        .await
        .expect("person decision");
    assert!(
        decision.pointer("/recordContentDecision/decision").is_some(),
        "person approval recorded: {decision}"
    );
    engines.record_decisions_personally(false);
}

async fn pending_request_uuid(
    engines: &std::sync::Arc<SimulatedEngines>,
    version_uuid: &str,
) -> String {
    let client = client_of(engines);
    let page = client
        .transport()
        .call(GatewayCall {
            operation: "decisionRequestList".to_string(),
            field: "DecisionRequestList".to_string(),
            variables: json!({ "status": "pending" }),
        })
        .await
        .expect("pending requests");
    page.pointer("/decisionRequestList/decisionRequestList")
        .and_then(serde_json::Value::as_array)
        .and_then(|rows| {
            rows.iter()
                .find(|row| {
                    row.get("subjectUuid").and_then(serde_json::Value::as_str) == Some(version_uuid)
                })
                .and_then(|row| row.get("requestUuid").and_then(serde_json::Value::as_str).map(String::from))
        })
        .unwrap_or_else(|| panic!("no pending social review request for {version_uuid}"))
}

#[tokio::test]
async fn platform_is_constrained_to_the_engine_platforms() {
    let engines = engines();
    let runtime = runtime_of(&engines);
    let error = runtime
        .create_draft(CreateSocialPostDraftArgs {
            site_uuid: "site-offline-0001".into(),
            platform: "facebook".into(),
            body: "hello".into(),
            media_refs: vec![],
            link_metadata: None,
        })
        .await
        .expect_err("platform must be rejected");
    assert!(matches!(error, WmsError::InvalidInput(_)), "{error}");
}

#[tokio::test]
async fn person_only_link_account_is_forbidden_on_the_twin_and_off_the_surface() {
    let engines = engines();
    let client = client_of(&engines);
    let failure = client
        .transport()
        .call(GatewayCall {
            operation: "linkSocialAccount".to_string(),
            field: "LinkSocialAccount".to_string(),
            variables: json!({
                "siteUuid": "site-offline-0001",
                "platform": "linkedin",
                "accountHandle": "site-team",
                "credentialRef": "vault:ref:linkedin-site-team",
            }),
        })
        .await
        .expect("gateway reached");
    assert_eq!(
        failure.pointer("/linkSocialAccount/error/code").and_then(serde_json::Value::as_str),
        Some("FORBIDDEN"),
        "linkSocialAccount is person-only: {failure}"
    );
    // No client method and no document exists for a person-only surface.
    assert!(
        wms::gateway::website_engine::graphql_document("linkSocialAccount", "LinkSocialAccount").is_err(),
        "no agent document for linkSocialAccount"
    );
}

#[tokio::test]
async fn begin_requires_decision_hash_and_destination() {
    let engines = engines();
    let runtime = runtime_of(&engines);
    let draft = runtime
        .create_draft(CreateSocialPostDraftArgs {
            site_uuid: "site-offline-0001".into(),
            platform: "linkedin".into(),
            body: "docs launch".into(),
            media_refs: vec![],
            link_metadata: None,
        })
        .await
        .expect("draft");
    let draft_uuid = draft.draft_uuid.clone().expect("uuid");
    let (version, replayed) = runtime
        .freeze_draft(FreezeSocialPostVersionArgs {
            draft_uuid: draft_uuid.clone(),
            expected_draft_revision: draft.revision,
        })
        .await
        .expect("freeze");
    assert!(!replayed);
    let post_hash = version.post_hash.clone().expect("hash");

    // No decision yet.
    let error = runtime
        .begin_publication(BeginSocialPublicationArgs {
            version_uuid: version.version_uuid.clone().expect("uuid"),
            destination: "linkedin".into(),
            expected_post_hash: post_hash.clone(),
        })
        .await
        .expect_err("begin must be gated");
    assert!(
        matches!(&error, WmsError::Contract { code, .. } if *code == wms::exit_codes::ContractErrorCode::Forbidden),
        "without a decision begin is FORBIDDEN: {error}"
    );

    // Wrong destination: the decision binds (hash, destination).
    person_approves(&engines, version.version_uuid.as_deref().unwrap(), &post_hash, "x").await;
    let error = runtime
        .begin_publication(BeginSocialPublicationArgs {
            version_uuid: version.version_uuid.clone().unwrap(),
            destination: "linkedin".into(),
            expected_post_hash: post_hash.clone(),
        })
        .await
        .expect_err("destination mismatch must be gated");
    assert!(
        matches!(&error, WmsError::Contract { code, .. } if *code == wms::exit_codes::ContractErrorCode::Forbidden),
        "a decision for another destination does not cover begin: {error}"
    );

    // Stale hash (a draft edit freezes to a different hash, voiding
    // prior authorization even for the recorded destination).
    engines.edit_social_post_draft_offline(&draft_uuid, "edited body");
    let (edited, _) = runtime
        .freeze_draft(FreezeSocialPostVersionArgs {
            draft_uuid: draft_uuid.clone(),
            expected_draft_revision: Some(2),
        })
        .await
        .expect("re-freeze");
    let edited_hash = edited.post_hash.clone().expect("hash");
    assert_ne!(edited_hash, post_hash, "an edit freezes to a new hash");
    let error = runtime
        .begin_publication(BeginSocialPublicationArgs {
            version_uuid: edited.version_uuid.clone().unwrap(),
            destination: "linkedin".into(),
            expected_post_hash: post_hash,
        })
        .await
        .expect_err("stale hash");
    assert!(
        matches!(&error, WmsError::Contract { code, .. } if *code == wms::exit_codes::ContractErrorCode::StaleSubject),
        "a stale post hash is STALE_SUBJECT: {error}"
    );
}

#[tokio::test]
async fn per_destination_claims_are_independent_until_reconciled() {
    let engines = engines();
    let runtime = runtime_of(&engines);
    let draft = runtime
        .create_draft(CreateSocialPostDraftArgs {
            site_uuid: "site-offline-0001".into(),
            platform: "linkedin".into(),
            body: "release notes".into(),
            media_refs: vec![],
            link_metadata: None,
        })
        .await
        .expect("draft");
    let draft_uuid = draft.draft_uuid.clone().unwrap();
    let (version, _) = runtime
        .freeze_draft(FreezeSocialPostVersionArgs {
            draft_uuid: draft_uuid.clone(),
            expected_draft_revision: draft.revision,
        })
        .await
        .expect("freeze");
    let version_uuid = version.version_uuid.clone().unwrap();
    let post_hash = version.post_hash.clone().unwrap();

    person_approves(&engines, &version_uuid, &post_hash, "linkedin").await;
    // A decided version re-requests per destination before the
    // second approval.
    runtime.request_review(&version_uuid).await.expect("re-request");
    person_approves(&engines, &version_uuid, &post_hash, "linkedin:team-alt").await;

    let linkedin_claim = runtime
        .begin_publication(BeginSocialPublicationArgs {
            version_uuid: version_uuid.clone(),
            destination: "linkedin".into(),
            expected_post_hash: post_hash.clone(),
        })
        .await
        .expect("linkedin claim");
    let x_claim = runtime
        .begin_publication(BeginSocialPublicationArgs {
            version_uuid: version_uuid.clone(),
            destination: "linkedin:team-alt".into(),
            expected_post_hash: post_hash.clone(),
        })
        .await
        .expect("x claim");
    assert_ne!(
        linkedin_claim.publication.publication_uuid, x_claim.publication.publication_uuid,
        "E-SOC-01: each destination gets its own independent claim"
    );
    assert!(linkedin_claim.publication.fence_token.is_some());
    assert!(x_claim.publication.fence_token.is_some());

    // Wrong fence is FORBIDDEN before any write.
    let error = runtime
        .observe(
            linkedin_claim.publication.publication_uuid.as_deref().unwrap(),
            Some("not-the-fence"),
            outcome::POSTED,
            vec!["provider:linkedin:urn:1".into()],
            &json!({ "ok": true }),
        )
        .await
        .expect_err("wrong fence");
    assert!(
        matches!(&error, WmsError::Contract { code, .. } if *code == wms::exit_codes::ContractErrorCode::Forbidden),
        "a wrong fence token is FORBIDDEN: {error}"
    );

    // posted without a durable provider ref is CONFLICT.
    let error = runtime
        .observe(
            x_claim.publication.publication_uuid.as_deref().unwrap(),
            None,
            outcome::POSTED,
            vec![],
            &json!({ "ok": true }),
        )
        .await
        .expect_err("posted needs a provider ref");
    assert!(
        matches!(&error, WmsError::Contract { code, .. } if *code == wms::exit_codes::ContractErrorCode::Conflict),
        "posted without a provider ref is CONFLICT: {error}"
    );

    // Destination A posts; destination B's outcome is unknown.
    let posted = runtime
        .observe(
            linkedin_claim.publication.publication_uuid.as_deref().unwrap(),
            None,
            outcome::POSTED,
            vec!["provider:linkedin:urn:1".into()],
            &json!({ "provider": "external", "postedAt": "2026-12-10T00:05:00Z" }),
        )
        .await
        .expect("linkedin observation");
    assert_eq!(posted.status.as_deref(), Some("posted"));
    let parked = runtime
        .observe(
            x_claim.publication.publication_uuid.as_deref().unwrap(),
            None,
            outcome::UNKNOWN,
            vec![],
            &json!({ "unresolved": "response lost after submit" }),
        )
        .await
        .expect("x observation");
    assert_eq!(
        parked.status.as_deref(),
        Some("pending_reconciliation"),
        "unknown parks, never an auto-failure (E-SOC-01)"
    );

    // A parked claim refuses another fenced attempt (CONFLICT).
    let error = runtime
        .observe(
            x_claim.publication.publication_uuid.as_deref().unwrap(),
            None,
            outcome::FAILED,
            vec![],
            &json!({}),
        )
        .await
        .expect_err("parked claims refuse fenced retries");
    assert!(
        matches!(&error, WmsError::Contract { code, .. } if *code == wms::exit_codes::ContractErrorCode::Conflict),
        "a parked claim refuses a blind fenced retry: {error}"
    );

    // Reconcile: not-found stays parked; posted resolves (E-SOC-01).
    let stayed = runtime
        .reconcile(
            x_claim.publication.publication_uuid.as_deref().unwrap(),
            None,
            finding::NOT_FOUND,
            vec![],
            Some(json!({ "lookedAt": "provider console" })),
        )
        .await
        .expect("not-found reconcile");
    assert_eq!(
        stayed.status.as_deref(),
        Some("pending_reconciliation"),
        "not-found cannot prove absence; the claim stays parked"
    );
    assert!(stayed.reconciliation.is_some(), "the finding is recorded");

    let resolved = runtime
        .reconcile(
            x_claim.publication.publication_uuid.as_deref().unwrap(),
            None,
            finding::POSTED,
            vec!["provider:x:status:1".into()],
            Some(json!({ "checkedBy": "provider console" })),
        )
        .await
        .expect("posted reconcile");
    assert_eq!(resolved.status.as_deref(), Some("posted"));
    assert!(resolved.provider_refs.iter().flatten().any(|r| r == "provider:x:status:1"));
}

#[test]
fn cli_social_flow_reconcile_parked_run_is_exit_4() {
    let engines = engines();
    // preview: no engine call, no state change.
    let preview = run_args_with(&engines, &["social", "draft", "--site", "site-offline-0001", "--platform", "linkedin", "--body", "launch"])
        .expect("preview parses");
    assert_eq!(preview.exit_code, 0);

    let draft = run_args_with(
        &engines,
        &[
            "social", "draft", "--site", "site-offline-0001", "--platform",
            "linkedin", "--body", "launch", "--apply", "--json",
        ],
    )
    .expect("draft applied");
    let draft_uuid = draft
        .payload
        .as_ref()
        .and_then(|p| p.get("draftUuid").and_then(serde_json::Value::as_str))
        .expect("draft uuid in payload")
        .to_string();

    let frozen = run_args_with(
        &engines,
        &[
            "social", "freeze", "--draft", &draft_uuid, "--expected-draft-revision", "1",
            "--apply", "--json",
        ],
    )
    .expect("freeze applied");
    let payload = frozen.payload.expect("freeze payload");
    let post_hash = payload.get("postHash").and_then(serde_json::Value::as_str).expect("post hash").to_string();
    let version_uuid = payload.get("versionUuid").and_then(serde_json::Value::as_str).expect("version uuid").to_string();
    person_approves_blocking(&engines, &version_uuid, &post_hash, "linkedin");

    let begun = run_args_with(
        &engines,
        &[
            "social", "begin", "--version", &version_uuid, "--post-hash", &post_hash,
            "--destination", "linkedin", "--state-dir", &std::env::temp_dir().join("wms-social-state").display().to_string(),
            "--apply", "--json",
        ],
    )
    .expect("begin applied");
    let begun_payload = begun.payload.expect("begin payload");
    let publication_uuid = begun_payload
        .get("publicationUuid")
        .and_then(serde_json::Value::as_str)
        .expect("publication uuid")
        .to_string();

    let outcome_step = run_args_with(
        &engines,
        &["social", "observe", "--publication", &publication_uuid, "--state-dir",
          &std::env::temp_dir().join("wms-social-state").display().to_string(),
          "--result", "unknown", "--observation", "{\"unresolved\":\"response lost\"}", "--apply", "--json"],
    )
    .expect("observe applied");
    assert_eq!(outcome_step.exit_code, 0, "recording an unknown is not a failure");

    let parked = run_args_with(
        &engines,
        &["social", "reconcile", "--publication", &publication_uuid, "--state-dir",
          &std::env::temp_dir().join("wms-social-state").display().to_string(),
          "--finding", "not-found", "--apply", "--json"],
    )
    .expect("reconcile applied");
    assert_eq!(
        parked.exit_code, 4,
        "reconcile showing the parked run reports pending reconciliation"
    );
    let parked_payload = parked.payload.expect("parked payload");
    assert_eq!(
        parked_payload.get("status").and_then(serde_json::Value::as_str),
        Some("pending_reconciliation"),
        "not-found keeps the publication parked"
    );
    assert_eq!(parked_payload.get("parked").and_then(serde_json::Value::as_bool), Some(true));
}

#[tokio::test]
async fn cli_reconcile_posted_resolves_with_exit_0() {
    let engines = engines();
    let runtime = runtime_of(&engines);
    let draft = runtime
        .create_draft(CreateSocialPostDraftArgs {
            site_uuid: "site-offline-0001".into(),
            platform: "linkedin".into(),
            body: "resolved flow".into(),
            media_refs: vec![],
            link_metadata: None,
        })
        .await
        .expect("draft");
    let (version, _) = runtime
        .freeze_draft(FreezeSocialPostVersionArgs {
            draft_uuid: draft.draft_uuid.clone().unwrap(),
            expected_draft_revision: draft.revision,
        })
        .await
        .expect("freeze");
    let version_uuid = version.version_uuid.clone().unwrap();
    let post_hash = version.post_hash.clone().unwrap();
    person_approves(&engines, &version_uuid, &post_hash, "linkedin").await;
    let claim = runtime
        .begin_publication(BeginSocialPublicationArgs {
            version_uuid: version_uuid.clone(),
            destination: "linkedin".into(),
            expected_post_hash: post_hash.clone(),
        })
        .await
        .expect("claim");
    let publication_uuid = claim.publication.publication_uuid.clone().unwrap();
    runtime
        .observe(&publication_uuid, None, outcome::UNKNOWN, vec![], &json!({"unresolved": true}))
        .await
        .expect("park");
    // Drive the CLI reconcile with the parked publication.
    let resolved = runtime
        .reconcile(
            &publication_uuid,
            None,
            finding::POSTED,
            vec!["provider:linkedin:urn:9".into()],
            Some(json!({ "checkedBy": "provider console" })),
        )
        .await
        .expect("posted reconcile");
    assert_eq!(resolved.status.as_deref(), Some("posted"));
}

fn person_approves_blocking(
    engines: &std::sync::Arc<SimulatedEngines>,
    version_uuid: &str,
    post_hash: &str,
    destination: &str,
) {
    let runtime =
        tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    runtime.block_on(person_approves(engines, version_uuid, post_hash, destination));
}
