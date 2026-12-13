//! Offline twin tests for the contract v0.4 release-integrity flow:
//! freeze dedupe with item bindings, the human-decision gate, fence
//! tokens (SHA-256 stored, wrong token FORBIDDEN), the pending-
//! reconciliation parking for unknown outcomes and expired leases,
//! HMAC-verified replayed observations, and the edited-manifest hash
//! staying unauthorized.

use std::sync::Arc;

use serde_json::json;

use wms::content::ContentRuntime;
use wms::exit_codes::{ContractErrorCode, WmsError};
use wms::gateway::website_engine::{
    PutContentDraftArgs, RenewDeployLeaseArgs, WebsiteEngineClient,
};
use wms::gateway::{GatewayCall, Transport};
use wms::release::{phase_of, outcome, ReleaseRuntime};
use wms::simulated::{SimFaults, SimulatedEngines, SIM_TENANT_SECRET};

const SITE: &str = "site-offline-0001";
const TARGET: &str = "target-prod-1";

struct Harness {
    engines: Arc<SimulatedEngines>,
    client: WebsiteEngineClient,
    release: ReleaseRuntime,
    content: ContentRuntime,
}

fn harness() -> Harness {
    let engines = Arc::new(SimulatedEngines::new("cfg-release-1", "consent-policy-v1"));
    let client = WebsiteEngineClient::new(engines.clone() as Arc<dyn Transport>);
    Harness {
        release: ReleaseRuntime::new(client.clone(), SIM_TENANT_SECRET.to_vec()),
        content: ContentRuntime::new(client.clone()),
        client,
        engines,
    }
}

/// Pin one immutable content version through the agent content flow
/// and return its binding inputs (version uuid + 64-hex hash).
async fn pinned_version(harness: &Harness, slug: &str, body: &str) -> (String, String) {
    let (Some(document), Some(locale_content)) = harness
        .content
        .propose_draft(PutContentDraftArgs {
            collection_uuid: Some("col-release-1".to_string()),
            content: json!({ "body": body }),
            document_type: Some("page".to_string()),
            document_uuid: None,
            expected_revision: None,
            locale: Some("en".to_string()),
            site_uuid: Some(SITE.to_string()),
            slug: Some(slug.to_string()),
            title: Some("Release page".to_string()),
        })
        .await
        .expect("draft proposal")
    else {
        panic!("draft proposal returned no document");
    };
    let document_uuid = document.document_uuid.expect("document uuid");
    let locale = locale_content.locale.expect("locale");
    let (version, _) = harness
        .content
        .snapshot_version(wms::gateway::website_engine::CreateContentVersionArgs {
            document_uuid: document_uuid.clone(),
            locale: Some(locale),
            content: None,
            source_type: Some("manual".to_string()),
            source_ref: Some("agent".to_string()),
            source_hash: None,
        })
        .await
        .expect("version snapshot");
    let version = version.expect("version");
    (
        version.version_uuid.expect("version uuid"),
        version.content_hash.expect("content hash"),
    )
}

/// The person path ONLY: `recordContentDecision` is on the v0.3
/// decision surface the agent cannot call, so the flow test drives it
/// as the workbench person through the offline twin's scenario
/// control.
async fn person_approves(harness: &Harness, manifest_uuid: &str, manifest_hash: &str) {
    harness.engines.record_decisions_personally(true);
    let call = harness
        .client
        .transport()
        .call(GatewayCall {
            operation: "decisionRequestList".to_string(),
            field: "DecisionRequestList".to_string(),
            variables: serde_json::json!({ "status": "pending" }),
        })
        .await
        .expect("pending decision requests");
    let requests = call
        .pointer("/decisionRequestList/decisionRequestList")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    let request_uuid = requests
        .iter()
        .find(|request| request.pointer("/subjectUuid").and_then(serde_json::Value::as_str) == Some(manifest_uuid))
        .and_then(|request| request.pointer("/requestUuid").and_then(serde_json::Value::as_str))
        .unwrap_or_else(|| panic!("no pending review request for manifest {manifest_uuid}"))
        .to_string();
    let decision = harness
        .client
        .transport()
        .call(GatewayCall {
            operation: "recordContentDecision".to_string(),
            field: "RecordContentDecision".to_string(),
            variables: json!({
                "requestUuid": request_uuid,
                "subjectHash": manifest_hash,
                "action": "approve",
            }),
        })
        .await
        .expect("person decision");
    assert!(
        decision.pointer("/recordContentDecision/decision").is_some(),
        "person approval recorded: {decision}"
    );
}

fn contract_code(error: &WmsError) -> Option<&ContractErrorCode> {
    match error {
        WmsError::Contract { code, .. } => Some(code),
        _ => None,
    }
}

#[tokio::test]
async fn full_release_flow_park_and_replay() {
    let h = harness();
    let (version_uuid, version_hash) = pinned_version(&h, "home", "hello v1").await;
    let bindings =
        ReleaseRuntime::build_item_bindings(&[make_version_probe(&version_uuid, &version_hash)]);

    h.release.preflight(&bindings).expect("preflight passes");

    // Freeze: first call creates, identical repeat replays on the
    // manifest content hash.
    let frozen = h
        .release
        .freeze(SITE, TARGET, "Release A", &bindings)
        .await
        .expect("freeze");
    assert!(!frozen.replayed);
    let manifest_uuid = frozen.manifest.manifest_uuid.clone().expect("manifest uuid");
    let manifest_hash = frozen.manifest_hash().to_string();
    let repeat = h
        .release
        .freeze(SITE, TARGET, "Release A", &bindings)
        .await
        .expect("freeze replay");
    assert!(repeat.replayed);
    assert_eq!(repeat.manifest_hash(), manifest_hash);

    // beginDeployRun without a recorded human decision is FORBIDDEN:
    // the v0.3 decision surface is the only approval path.
    let unapproved = h
        .release
        .begin_deploy_run(&manifest_uuid, &manifest_hash)
        .await
        .expect_err("must be forbidden");
    assert_eq!(contract_code(&unapproved), Some(&ContractErrorCode::Forbidden));

    person_approves(&h, &manifest_uuid, &manifest_hash).await;

    // Hash gate first: acting on a stale manifest hash is
    // STALE_SUBJECT.
    let stale = h
        .release
        .begin_deploy_run(&manifest_uuid, "aa".repeat(32).as_str())
        .await
        .expect_err("stale hash");
    assert_eq!(contract_code(&stale), Some(&ContractErrorCode::StaleSubject));

    let claim = h
        .release
        .begin_deploy_run(&manifest_uuid, &manifest_hash)
        .await
        .expect("begin");
    assert!(!claim.replayed);
    let deploy_run_uuid = claim
        .run
        .deploy_run_uuid
        .clone()
        .expect("deploy run uuid");
    // The plaintext token ships exactly once, on the claim; a
    // replayed claim hands out nothing.
    assert!(claim.run.fence_token.is_some());
    let replay = h
        .release
        .begin_deploy_run(&manifest_uuid, &manifest_hash)
        .await
        .expect("begin replay");
    assert!(replay.replayed);
    assert!(replay.run.fence_token.is_none());

    h.release
        .renew_deploy_lease(&deploy_run_uuid)
        .await
        .expect("lease renewed");

    // Unknown outcome parks pending reconciliation; the engine never
    // auto-marks failed, and the parked run refuses further fenced
    // completions (no blind retry).
    let parked = h
        .release
        .complete_deploy_run(&deploy_run_uuid, outcome::UNKNOWN, Some(json!({ "note": "no receipt" })))
        .await
        .expect("parked");
    assert_eq!(phase_of(&parked), wms::release::DeployRunPhase::PendingReconciliation);
    assert_eq!(parked.outcome, None);
    let refused = h
        .release
        .complete_deploy_run(&deploy_run_uuid, outcome::COMPLETED, None)
        .await
        .expect_err("parked run refuses fenced retry");
    assert_eq!(contract_code(&refused), Some(&ContractErrorCode::Conflict));

    // Signed observation attaches; the identical observation replays.
    let observation = json!({ "commit": "deadbeef", "target": TARGET });
    let (first, replayed_observation) = h
        .release
        .observe(&deploy_run_uuid, &observation)
        .await
        .expect("signed observation");
    assert!(!replayed_observation);
    assert!(first.is_some());
    let (_, duplicate) = h
        .release
        .observe(&deploy_run_uuid, &observation)
        .await
        .expect("observation replay");
    assert!(duplicate);

    // The reconcile-state read path returns the parked run for
    // reconciliation work; no retry is attempted here.
    let runs = h
        .release
        .reconcile_state(&manifest_uuid)
        .await
        .expect("reconcile state");
    assert_eq!(runs.total, Some(1));
    let stored_run = &runs.deploy_run_list.as_ref().expect("runs")[0];
    assert_eq!(phase_of(stored_run), wms::release::DeployRunPhase::PendingReconciliation);
}

fn make_version_probe(version_uuid: &str, content_hash: &str) -> wms::gateway::website_engine::ContentVersion {
    let mut version = wms::gateway::website_engine::ContentVersion::default();
    version.version_uuid = Some(version_uuid.to_string());
    version.content_hash = Some(content_hash.to_string());
    version.version_no = Some(1);
    version
}

#[tokio::test]
async fn wrong_fence_token_is_rejected_before_any_write() {
    let h = harness();
    let (version_uuid, version_hash) = pinned_version(&h, "about", "about v1").await;
    let bindings =
        ReleaseRuntime::build_item_bindings(&[make_version_probe(&version_uuid, &version_hash)]);
    let frozen = h
        .release
        .freeze(SITE, TARGET, "Release B", &bindings)
        .await
        .expect("freeze");
    let manifest_uuid = frozen.manifest.manifest_uuid.clone().expect("manifest uuid");
    let manifest_hash = frozen.manifest_hash().to_string();
    person_approves(&h, &manifest_uuid, &manifest_hash).await;
    let claim = h
        .release
        .begin_deploy_run(&manifest_uuid, &manifest_hash)
        .await
        .expect("begin");
    let deploy_run_uuid = claim.run.deploy_run_uuid.clone().expect("deploy run uuid");

    for (operation, variables) in [
        (
            "renewDeployLease",
            json!({ "deployRunUuid": deploy_run_uuid, "fenceToken": "forged-token" }),
        ),
        (
            "completeDeployRun",
            json!({ "deployRunUuid": deploy_run_uuid, "fenceToken": "forged-token", "outcome": "completed" }),
        ),
        (
            "appendProviderDeployment",
            json!({
                "deployRunUuid": deploy_run_uuid,
                "fenceToken": "forged-token",
                "observation": "{}",
                "signature": "00".repeat(32),
            }),
        ),
    ] {
        let response = h
            .client
            .transport()
            .call(GatewayCall {
                operation: operation.to_string(),
                field: operation.to_string(),
                variables,
            })
            .await
            .expect("structured response");
        let error = response
            .pointer(format!("/{operation}/error/code").as_str())
            .and_then(serde_json::Value::as_str)
            .unwrap_or_else(|| panic!("{operation}: expected a structured error"));
        assert_eq!(error, "FORBIDDEN", "{operation}: wrong fence must be FORBIDDEN");
    }

    // A fresh unsigned client with no stored fence also refuses.
    let empty = ReleaseRuntime::new(h.client.clone(), SIM_TENANT_SECRET.to_vec());
    let no_fence = empty
        .renew_deploy_lease(&deploy_run_uuid)
        .await
        .expect_err("no fence held");
    assert!(matches!(no_fence, WmsError::InvalidInput(_)));
}

#[tokio::test]
async fn expired_lease_converges_on_pending_reconciliation() {
    let h = harness();
    let (version_uuid, version_hash) = pinned_version(&h, "expired", "expired v1").await;
    let bindings =
        ReleaseRuntime::build_item_bindings(&[make_version_probe(&version_uuid, &version_hash)]);
    let frozen = h
        .release
        .freeze(SITE, TARGET, "Release C", &bindings)
        .await
        .expect("freeze");
    let manifest_uuid = frozen.manifest.manifest_uuid.clone().expect("manifest uuid");
    let manifest_hash = frozen.manifest_hash().to_string();
    person_approves(&h, &manifest_uuid, &manifest_hash).await;
    let claim = h
        .release
        .begin_deploy_run(&manifest_uuid, &manifest_hash)
        .await
        .expect("begin");
    let deploy_run_uuid = claim.run.deploy_run_uuid.clone().expect("deploy run uuid");

    h.engines.set_faults(SimFaults {
        expire_leases: true,
        ..SimFaults::default()
    });
    // A valid fenced worker claiming completion PAST its lease does
    // not declare the write failed: the run parks, the claimed
    // outcome recorded in evidence for reconciliation.
    let parked = h
        .release
        .complete_deploy_run(&deploy_run_uuid, outcome::COMPLETED, Some(json!({ "elapsed": true })))
        .await
        .expect("parked completion");
    assert_eq!(phase_of(&parked), wms::release::DeployRunPhase::PendingReconciliation);
    assert_eq!(parked.outcome, None);
    let evidence = parked.evidence.expect("parking evidence");
    assert_eq!(evidence["claimed_outcome"], "completed");
    assert_eq!(evidence["lease_expired"], true);
}

#[tokio::test]
async fn edited_manifest_hash_stays_unauthorized() {
    let h = harness();
    let (first_uuid, first_hash) = pinned_version(&h, "approved", "approved v1").await;
    let bindings = ReleaseRuntime::build_item_bindings(&[make_version_probe(&first_uuid, &first_hash)]);
    let frozen = h
        .release
        .freeze(SITE, TARGET, "Release D", &bindings)
        .await
        .expect("freeze");
    let manifest_uuid = frozen.manifest.manifest_uuid.clone().expect("manifest uuid");
    let manifest_hash = frozen.manifest_hash().to_string();
    person_approves(&h, &manifest_uuid, &manifest_hash).await;

    // Same title/target but a different (edited) item set freezes to a
    // DIFFERENT content hash; the v0.3 approval bound the old hash.
    let (edited_uuid, edited_hash) = pinned_version(&h, "edited", "edited v1").await;
    let (extra_uuid, extra_hash) = pinned_version(&h, "extra", "extra v1").await;
    let mut edited_bindings = ReleaseRuntime::build_item_bindings(&[
        make_version_probe(&edited_uuid, &edited_hash),
        make_version_probe(&extra_uuid, &extra_hash),
    ]);
    edited_bindings[0].exact_version = "9".to_string();
    let edited_frozen = h
        .release
        .freeze(SITE, TARGET, "Release D", &edited_bindings)
        .await
        .expect("edited freeze");
    assert!(edited_frozen.manifest_hash() != manifest_hash);

    // The edited manifest cannot deploy on its own (unapproved) hash,
    // and the earlier approval never carries over.
    let rejected = h
        .release
        .begin_deploy_run(
            edited_frozen.manifest.manifest_uuid.as_deref().expect("edited uuid"),
            edited_frozen.manifest_hash(),
        )
        .await
        .expect_err("edited manifest must stay unauthorized");
    assert_eq!(contract_code(&rejected), Some(&ContractErrorCode::Forbidden));

    // Unsigned observations are refused and never stored.
    let claim = h
        .release
        .begin_deploy_run(&manifest_uuid, &manifest_hash)
        .await
        .expect("begin");
    let deploy_run_uuid = claim.run.deploy_run_uuid.clone().expect("deploy run uuid");
    let unsigned = h
        .client
        .transport()
        .call(GatewayCall {
            operation: "appendProviderDeployment".to_string(),
            field: "AppendProviderDeployment".to_string(),
            variables: json!({
                "deployRunUuid": deploy_run_uuid,
                "fenceToken": claim.run.fence_token.clone().expect("fence"),
                "observation": "{\"commit\":\"bad\"}",
                "signature": "deadbeef",
            }),
        })
        .await
        .expect("structured response");
    assert_eq!(
        unsigned.pointer("/appendProviderDeployment/error/code").and_then(serde_json::Value::as_str),
        Some("FORBIDDEN"),
        "unsigned observations are refused"
    );
}

/// Direct typed-client guard: renew with the wrong fence refuses with
/// FORBIDDEN and never mutates the run.
#[tokio::test]
async fn typed_renew_with_wrong_fenced_token_is_forbidden() {
    let h = harness();
    let (version_uuid, version_hash) = pinned_version(&h, "fence", "fence v1").await;
    let bindings = ReleaseRuntime::build_item_bindings(&[make_version_probe(&version_uuid, &version_hash)]);
    let frozen = h
        .release
        .freeze(SITE, TARGET, "Release E", &bindings)
        .await
        .expect("freeze");
    let manifest_uuid = frozen.manifest.manifest_uuid.clone().expect("uuid");
    let manifest_hash = frozen.manifest_hash().to_string();
    person_approves(&h, &manifest_uuid, &manifest_hash).await;
    let claim = h
        .release
        .begin_deploy_run(&manifest_uuid, &manifest_hash)
        .await
        .expect("begin");
    let deploy_run_uuid = claim.run.deploy_run_uuid.clone().expect("deploy run uuid");
    let _claimed_token = claim.run.fence_token.clone().expect("fence ships once");
    let wrong = h
        .client
        .renew_deploy_lease(RenewDeployLeaseArgs {
            deploy_run_uuid: deploy_run_uuid.clone(),
            fence_token: "not-the-fence".to_string(),
        })
        .await
        .expect_err("wrong token");
    assert_eq!(contract_code(&wrong), Some(&ContractErrorCode::Forbidden));
    // The run is untouched: the fence check happens before any write.
    let runs = h
        .release
        .reconcile_state(&manifest_uuid)
        .await
        .expect("read back");
    let run = &runs.deploy_run_list.as_ref().expect("runs")[0];
    assert_eq!(phase_of(run), wms::release::DeployRunPhase::Running);
    drop(deploy_run_uuid);
}
/// Regression: `ReleaseRuntime::observe` signs the canonical form the
/// engine verifies (the parsed observation object), so the runtime's
/// own output is accepted by the twin's verification unchanged. With
/// the old string-signed convention this test would have failed with
/// FORBIDDEN, which is exactly what a live release run hit.
#[tokio::test]
async fn runtime_observation_signature_verifies_as_parsed_object() {
    let h = harness();
    let (version_uuid, version_hash) = pinned_version(&h, "signed-observe", "hello v1").await;
    let bindings =
        ReleaseRuntime::build_item_bindings(&[make_version_probe(&version_uuid, &version_hash)]);
    let frozen = h
        .release
        .freeze(SITE, TARGET, "Release Observed", &bindings)
        .await
        .expect("freeze");
    let manifest_uuid = frozen.manifest.manifest_uuid.clone().expect("manifest uuid");
    let manifest_hash = frozen.manifest_hash().to_string();
    person_approves(&h, &manifest_uuid, &manifest_hash).await;
    let claim = h
        .release
        .begin_deploy_run(&manifest_uuid, &manifest_hash)
        .await
        .expect("begin");
    let deploy_run_uuid = claim.run.deploy_run_uuid.clone().expect("deploy run uuid");

    let observation = json!({
        "commit": "deadbeefc0ffee",
        "target": TARGET,
        "bytes": 42,
        "note": "key order must not matter to the signature",
    });
    let (stored, replayed) = h
        .release
        .observe(&deploy_run_uuid, &observation)
        .await
        .expect("the runtime signature must verify against the parsed-object HMAC");
    assert!(!replayed);
    let stored = stored.expect("typed provider deployment returned");
    assert_eq!(
        stored.observation_hash.as_deref(),
        Some(wms::config::content_hash(&observation).as_str()),
        "the twin hashes the parsed object like the live engine"
    );
    assert_eq!(stored.observation.as_ref(), Some(&observation));
}
