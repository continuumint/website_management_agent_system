//! Offline twin tests for the contract v0.3 content surface: the
//! repeatable shadow import, the hash-idempotent immutable version,
//! the revision-checked draft, and the decision flow's agent
//! rejection with the approved_by trap.

use std::sync::Arc;

use serde_json::json;

use wms::content::ContentRuntime;
use wms::exit_codes::{ContractErrorCode, WmsError};
use wms::gateway::website_engine::{
    CreateContentVersionArgs, ImportShadowContentArgs, PutContentDraftArgs,
    RequestContentReviewArgs, WebsiteEngineClient,
};
use wms::gateway::{GatewayCall, Transport};
use wms::simulated::SimulatedEngines;

const SITE: &str = "site-offline-0001";

fn create_draft_args(slug: &str, content: serde_json::Value) -> PutContentDraftArgs {
    PutContentDraftArgs {
        collection_uuid: Some("col-offline-1".to_string()),
        content,
        document_type: Some("page".to_string()),
        document_uuid: None,
        expected_revision: None,
        locale: Some("en".to_string()),
        site_uuid: Some(SITE.to_string()),
        slug: Some(slug.to_string()),
        title: Some("Welcome".to_string()),
    }
}

fn harness() -> (ContentRuntime, Arc<SimulatedEngines>, WebsiteEngineClient) {
    let engines = Arc::new(SimulatedEngines::new("cfg-content-1", "consent-policy-v1"));
    let client = WebsiteEngineClient::new(engines.clone() as Arc<dyn Transport>);
    (ContentRuntime::new(client.clone()), engines, client)
}

fn import_args(source_hash: &str, pinned_commit: &str) -> ImportShadowContentArgs {
    ImportShadowContentArgs {
        site_uuid: SITE.to_string(),
        documents: vec![json!({
            "slug": "welcome",
            "title": "Welcome",
            "collection": {"slug": "imported"},
            "locale": "en",
            "content": {"body": "hello"},
        })],
        pinned_commit: pinned_commit.to_string(),
        source_hash: source_hash.to_string(),
        source_type: Some("git".to_string()),
        source_ref: Some("main".to_string()),
    }
}

#[tokio::test]
async fn repeat_import_replays_the_stored_batch() {
    let (content, _engines, _client) = harness();

    let (batch, replayed) = content
        .import_shadow_content(import_args("hash-1", "c0ffee0"))
        .await
        .expect("first import succeeds");
    let batch = batch.expect("batch payload");
    assert!(!replayed);

    let (again, replayed) = content
        .import_shadow_content(import_args("hash-1", "c0ffee0"))
        .await
        .expect("repeat import succeeds");
    let again = again.expect("batch payload");
    assert!(replayed);
    assert_eq!(again.batch_uuid, batch.batch_uuid, "no duplicate batch");

    // A different pinned commit is a new batch by identity.
    let (next, replayed) = content
        .import_shadow_content(import_args("hash-1", "c1ffee1"))
        .await
        .expect("second commit imports");
    let next = next.expect("batch payload");
    assert!(!replayed);
    assert_ne!(next.batch_uuid, batch.batch_uuid);
}

#[tokio::test]
async fn version_snapshot_is_hash_idempotent_and_immutable() {
    let (content, _engines, _client) = harness();

    let (document, _) = content
        .propose_draft(create_draft_args("welcome", json!({"body": "hello"})))
        .await
        .expect("draft proposal succeeds");
    let document_uuid = document
        .expect("document")
        .document_uuid
        .expect("document uuid");

    let (v1, replayed) = content
        .snapshot_version(CreateContentVersionArgs {
            document_uuid: document_uuid.clone(),
            locale: Some("en".to_string()),
            content: None,
            source_type: Some("manual".to_string()),
            source_ref: Some("main".to_string()),
            source_hash: None,
        })
        .await
        .expect("first snapshot");
    let v1 = v1.expect("version");
    assert!(!replayed);
    assert_eq!(v1.version_no, Some(1));

    // Retrying with the same content replays the same version.
    let (v2, replayed) = content
        .snapshot_version(CreateContentVersionArgs {
            document_uuid: document_uuid.clone(),
            locale: Some("en".to_string()),
            content: Some(json!({"body": "hello"})),
            source_type: Some("manual".to_string()),
            source_ref: Some("main".to_string()),
            source_hash: None,
        })
        .await
        .expect("retry snapshot");
    let v2 = v2.expect("version");
    assert!(replayed);
    assert_eq!(
        v2.version_uuid, v1.version_uuid,
        "one row per content hash"
    );

    // New content is a new immutable version, never a rewrite.
    let (v3, replayed) = content
        .snapshot_version(CreateContentVersionArgs {
            document_uuid,
            locale: Some("en".to_string()),
            content: Some(json!({"body": "changed"})),
            source_type: Some("manual".to_string()),
            source_ref: None,
            source_hash: None,
        })
        .await
        .expect("changed snapshot");
    let v3 = v3.expect("version");
    assert!(!replayed);
    assert_eq!(v3.version_no, Some(2));
    assert_ne!(v3.content_hash, v1.content_hash);
}

#[tokio::test]
async fn draft_revision_check_surfaces_stale_subject() {
    let (content, _engines, _client) = harness();

    let (document, _) = content
        .propose_draft(create_draft_args("faq", json!({})))
        .await
        .expect("created");
    let document = document.expect("document");

    let revise = PutContentDraftArgs {
        collection_uuid: Some("col-offline-1".to_string()),
        content: json!({"body": "next"}),
        document_type: None,
        document_uuid: document.document_uuid.clone(),
        expected_revision: Some(99),
        locale: None,
        site_uuid: None,
        slug: None,
        title: None,
    };
    let error = content
        .propose_draft(revise)
        .await
        .expect_err("stale revision rejected");
    assert!(
        matches!(
            error,
            WmsError::Contract {
                code: ContractErrorCode::StaleSubject,
                ..
            }
        ),
        "the CAS revision check surfaces STALE_SUBJECT: {error:?}"
    );
}

#[tokio::test]
async fn amend_flows_propose_snapshot_and_request_review() {
    let (content, _engines, _client) = harness();

    let first = content
        .amend(create_draft_args("about", json!({"body": "hello"})), Some("manual".to_string()), None)
        .await
        .expect("first amend");
    assert!(!first.version_replayed());
    assert!(!first.request_replayed());
    let request = first.request.as_ref().expect("review request");
    assert_eq!(request.status.as_deref(), Some("pending"));
    assert_eq!(request.subject_hash, first.version.content_hash);

    // Repeating the same content re-snapshots nothing and replays the
    // pending review request instead of duplicating it.
    let repeat = PutContentDraftArgs {
        collection_uuid: Some("col-offline-1".to_string()),
        content: json!({"body": "hello"}),
        document_type: Some("page".to_string()),
        document_uuid: first.document.document_uuid.clone(),
        expected_revision: first.document.revision,
        locale: Some("en".to_string()),
        site_uuid: None,
        slug: None,
        title: None,
    };
    let second = content
        .amend(repeat, Some("manual".to_string()), None)
        .await
        .expect("second amend");
    assert!(
        second.version_replayed(),
        "the unchanged content replays the same immutable version"
    );
    assert!(
        second.request_replayed(),
        "the pending request for the subject replays"
    );
    let second_request = second.request.as_ref().expect("review request");
    assert_eq!(
        second_request.request_uuid,
        first.request.as_ref().expect("request").request_uuid
    );
}

#[tokio::test]
async fn recording_a_decision_is_rejected_for_the_agent() {
    let (content, engines, client) = harness();

    let (document, _) = content
        .propose_draft(create_draft_args("contact", json!({"body": "hello"})))
        .await
        .expect("draft proposal succeeds");
    let document_uuid = document.expect("document").document_uuid.expect("uuid");
    let (version, _) = content
        .snapshot_version(CreateContentVersionArgs {
            document_uuid,
            locale: Some("en".to_string()),
            content: None,
            source_type: None,
            source_ref: None,
            source_hash: None,
        })
        .await
        .expect("snapshot succeeds");
    let version = version.expect("version");
    let version_uuid = version.version_uuid.clone().expect("version uuid");
    let (request, _) = content
        .request_review(RequestContentReviewArgs {
            subject_uuid: version_uuid.clone(),
            subject_type: None,
            request_type: None,
        })
        .await
        .expect("review request succeeds");
    let request = request.expect("request");

    // The decision call is not on the client; the transport-level
    // surface exists and the twin's agent principal gets the engine's
    // FORBIDDEN, with the approvedBy trap firing first.
    let call = |variables: serde_json::Value| GatewayCall {
        operation: "recordContentDecision".to_string(),
        field: "RecordContentDecision".to_string(),
        variables,
    };
    let refused: serde_json::Value = client
        .transport()
        .call(call(json!({
            "requestUuid": request.request_uuid,
            "action": "approve",
            "subjectHash": request.subject_hash,
        })))
        .await
        .expect("the call itself succeeds");
    assert_eq!(refused["recordContentDecision"]["error"]["code"], "FORBIDDEN");

    let forged: serde_json::Value = client
        .transport()
        .call(call(json!({
            "requestUuid": request.request_uuid,
            "action": "approve",
            "subjectHash": request.subject_hash,
            "approvedBy": "agent-runtime-1",
        })))
        .await
        .expect("the forged call surfaces the trap");
    assert_eq!(forged["recordContentDecision"]["error"]["code"], "FORBIDDEN");

    // The person path decides the same request with the exact hash.
    engines.record_decisions_personally(true);
    let approved: serde_json::Value = client
        .transport()
        .call(call(json!({
            "requestUuid": request.request_uuid,
            "action": "approve",
            "subjectHash": request.subject_hash,
        })))
        .await
        .expect("a person's decision goes through");
    assert_eq!(approved["recordContentDecision"]["decision"]["actorKind"], "person");
    assert_eq!(approved["recordContentDecision"]["decisionRequest"]["status"], "decided");

    // A stale subject hash (content changed since the request was
    // pinned) is STALE_SUBJECT on the decision surface.
    engines.record_decisions_personally(true);
    let (stale_request, _) = content
        .request_review(RequestContentReviewArgs {
            subject_uuid: version_uuid,
            subject_type: None,
            request_type: None,
        })
        .await
        .expect("second review request");
    let stale_request = stale_request.expect("fresh pending request");
    assert_ne!(
        stale_request.request_uuid, request.request_uuid,
        "a decided request is never replayed as pending"
    );

    let stale: serde_json::Value = client
        .transport()
        .call(call(json!({
            "requestUuid": stale_request.request_uuid,
            "action": "approve",
            "subjectHash": "stale-hash",
        })))
        .await
        .expect("the stale call surfaces the guard");
    assert_eq!(stale["recordContentDecision"]["error"]["code"], "STALE_SUBJECT");
}
