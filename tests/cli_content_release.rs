//! CLI-level tests for the `wms content` and `wms release` groups,
//! driven through the shared offline twin (`run_args_with`). They pin
//! the frozen exit-code contract (success 0, contract/policy failure
//! 1, pending reconciliation 4), preview's no-write guarantee, the
//! fence-token state file (the token is never echoed to output), and
//! the amend composition. The human approve step is the workbench
//! person acting through the offline twin's scenario control, exactly
//! as in `release_flow.rs`.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::json;

use wms::cli::{run_args_with, CommandResult};
use wms::exit_codes::{EXIT_FAILURE, EXIT_PENDING_RECONCILIATION, EXIT_SUCCESS};
use wms::gateway::website_engine::{
    ContentDocumentListArgs, DecisionRequestListArgs, ReleaseManifestListArgs,
    WebsiteEngineClient,
};
use wms::gateway::{GatewayCall, Transport};
use wms::simulated::SimulatedEngines;

const SITE: &str = "site-offline-0001";
const TARGET: &str = "target-prod-1";

fn shared_engines() -> Arc<SimulatedEngines> {
    Arc::new(SimulatedEngines::new("cfg-cli-groups-1", "consent-policy-v1"))
}

fn state_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("wms-cli-groups-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn client_of(engines: &Arc<SimulatedEngines>) -> WebsiteEngineClient {
    WebsiteEngineClient::new(engines.clone() as Arc<dyn Transport>)
}

fn argv(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| part.to_string()).collect()
}

/// One CLI step: run, render the demo transcript line, return the outcome.
fn step(engines: &Arc<SimulatedEngines>, parts: &[String]) -> Outcome {
    let refs = parts.iter().map(|part| part.as_str()).collect::<Vec<_>>();
    let outcome = Outcome::Ran(run_args_with(engines, &refs));
    demo(&format!("$ wms {}", parts.join(" ")), &outcome);
    outcome
}

/// Print one CLI step as a demo transcript line.
fn demo(header: &str, outcome: &Outcome) {
    println!("{header}");
    println!("  exit={}", outcome.exit());
    for line in outcome.lines() {
        println!("  {line}");
    }
}

enum Outcome {
    Ran(Result<CommandResult, wms::exit_codes::WmsError>),
}

impl Outcome {
    fn exit(&self) -> i32 {
        match self {
            Outcome::Ran(Ok(result)) => result.exit_code,
            Outcome::Ran(Err(error)) => error.exit_code(),
        }
    }

    fn lines(&self) -> Vec<String> {
        match self {
            Outcome::Ran(Ok(result)) => result.lines.clone(),
            Outcome::Ran(Err(error)) => vec![format!("error: {error}")],
        }
    }

    fn payload(&self) -> &serde_json::Value {
        match self {
            Outcome::Ran(Ok(result)) => result.payload.as_ref().expect("command payload"),
            Outcome::Ran(Err(_)) => panic!("expected a successful command payload"),
        }
    }

    fn expect_exit(&self, expected: i32) {
        assert_eq!(self.exit(), expected, "exit code contract");
    }
}

/// The workbench person approves the EXACT frozen manifest hash on the
/// decision surface (the agent has no approve operation).
async fn person_approves(engines: &Arc<SimulatedEngines>, manifest_uuid: &str, manifest_hash: &str) {
    engines.record_decisions_personally(true);
    let client = client_of(engines);
    let pending = client
        .decision_request_list(DecisionRequestListArgs {
            status: Some("pending".to_string()),
            page_number: None,
            limit: None,
        })
        .await
        .expect("pending decision requests");
    let request_uuid = pending
        .decision_request_list
        .as_ref()
        .expect("decision request list")
        .iter()
        .find(|request| request.subject_uuid.as_deref() == Some(manifest_uuid))
        .and_then(|request| request.request_uuid.clone())
        .unwrap_or_else(|| panic!("no pending review request for manifest {manifest_uuid}"));
    let decision = client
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

#[test]
fn content_amend_composes_version_and_review_via_cli() {
    let engines = shared_engines();
    let amend_args = |extra: &[&str]| {
        let mut parts = argv(&[
            "content",
            "amend",
            "--site",
            SITE,
            "--collection",
            "col-amend-1",
            "--slug",
            "about",
            "--title",
            "About",
            "--locale",
            "en",
            "--content",
            r#"{"body":"hello"}"#,
            "--version-source-type",
            "manual",
        ]);
        parts.extend(extra.iter().map(|part| part.to_string()));
        parts
    };

    let first = step(&engines, &amend_args(&["--apply", "--json"]));
    first.expect_exit(EXIT_SUCCESS);
    let payload = first.payload();
    let document_uuid = payload["documentUuid"].as_str().expect("document uuid").to_string();
    let revision = payload["revision"].as_i64().expect("document revision");
    assert_eq!(payload["versionReplayed"], json!(false));
    assert_eq!(payload["requestReplayed"], json!(false));
    assert_eq!(payload["status"], json!("pending"));
    let content_hash = payload["contentHash"].as_str().expect("content hash");
    assert_eq!(content_hash.len(), 64);

    // Retrying the same amend against the same document revision
    // replays the immutable version and the pending review request.
    let second = step(
        &engines,
        &amend_args(&[
            "--document-uuid",
            document_uuid.as_str(),
            "--expected-revision",
            &revision.to_string(),
            "--apply",
            "--json",
        ]),
    );
    second.expect_exit(EXIT_SUCCESS);
    assert_eq!(second.payload()["versionReplayed"], json!(true));
    assert_eq!(second.payload()["requestReplayed"], json!(true));
}

#[test]
fn release_flow_begin_unknown_complete_exit_4_reconcile_shows_parked() {
    let engines = shared_engines();
    let state = state_dir("release-flow");
    let sdir = state.display().to_string();

    let propose = step(&engines, &argv(&[
        "content", "propose", "--site", SITE, "--collection", "col-release-1",
        "--slug", "home", "--title", "Release page", "--document-type", "page",
        "--content", r#"{"body":"hello v1"}"#, "--apply", "--json",
    ]));
    propose.expect_exit(EXIT_SUCCESS);
    let document_uuid = propose.payload()["documentUuid"].as_str().expect("document uuid");

    let version = step(&engines, &argv(&[
        "content", "version", "--document", document_uuid, "--locale", "en",
        "--apply", "--json",
    ]));
    version.expect_exit(EXIT_SUCCESS);
    let version_uuid = version.payload()["versionUuid"].as_str().expect("version uuid");
    let content_hash = version.payload()["contentHash"].as_str().expect("content hash");
    assert_eq!(version.payload()["versionNo"], json!(1));
    let item = format!("{version_uuid}:{content_hash}:1");

    step(&engines, &argv(&[
        "release", "build-preflight", "--site", SITE, "--target", TARGET,
        "--title", "Release CLI", "--item", &item, "--json",
    ]))
    .expect_exit(EXIT_SUCCESS);

    let freeze_preview = step(&engines, &argv(&[
        "release", "freeze", "--site", SITE, "--target", TARGET,
        "--title", "Release CLI", "--item", &item, "--json",
    ]));
    freeze_preview.expect_exit(EXIT_SUCCESS);
    assert_eq!(freeze_preview.payload()["mode"], json!("preview"));

    let frozen = step(&engines, &argv(&[
        "release", "freeze", "--site", SITE, "--target", TARGET,
        "--title", "Release CLI", "--item", &item, "--apply", "--json",
    ]));
    frozen.expect_exit(EXIT_SUCCESS);
    assert_eq!(frozen.payload()["replayed"], json!(false));
    let manifest_uuid =
        frozen.payload()["manifestUuid"].as_str().expect("manifest uuid").to_string();
    let manifest_hash =
        frozen.payload()["manifestHash"].as_str().expect("manifest hash").to_string();

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
        .block_on(person_approves(&engines, &manifest_uuid, &manifest_hash));

    let claim = step(&engines, &argv(&[
        "release", "begin", "--manifest", &manifest_uuid, "--manifest-hash", &manifest_hash,
        "--state-dir", &sdir, "--apply", "--json",
    ]));
    claim.expect_exit(EXIT_SUCCESS);
    let run_uuid = claim.payload()["deployRunUuid"].as_str().expect("deploy run uuid").to_string();

    // The minted fence token lives only in the state file (mode 0600
    // on unix); no output line ever carries it.
    let state_file = state.join("fence-tokens.json");
    let tokens: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&state_file).expect("fence state file"))
            .expect("fence state parses");
    let token = tokens
        .as_object()
        .and_then(|map| map.get(&run_uuid))
        .and_then(serde_json::Value::as_str)
        .expect("persisted fence token");
    assert!(
        claim.lines().iter().all(|line| !line.contains(token)),
        "the fence token is never echoed to output"
    );

    // A forged token is FORBIDDEN before any write: exit 1.
    step(&engines, &argv(&[
        "release", "complete", "--run", &run_uuid, "--outcome", "completed",
        "--fence-token", "forged-token", "--state-dir", &sdir, "--apply", "--json",
    ]))
    .expect_exit(EXIT_FAILURE);

    // The unknown outcome parks the run: exit 4 (pending
    // reconciliation), never a plain failure.
    let parked = step(&engines, &argv(&[
        "release", "complete", "--run", &run_uuid, "--outcome", "unknown",
        "--evidence", r#"{"note":"no receipt"}"#, "--state-dir", &sdir,
        "--apply", "--json",
    ]));
    parked.expect_exit(EXIT_PENDING_RECONCILIATION);
    assert_eq!(parked.payload()["status"], json!("pending_reconciliation"));

    // A parked run refuses further fenced completions (no blind
    // retry): exit 1.
    step(&engines, &argv(&[
        "release", "complete", "--run", &run_uuid, "--outcome", "completed",
        "--state-dir", &sdir, "--apply", "--json",
    ]))
    .expect_exit(EXIT_FAILURE);

    // The reconcile-state read path shows the parked run AS PARKED and
    // exits 4; nothing is retried here.
    let reconcile = step(&engines, &argv(&[
        "release", "reconcile", "--manifest", &manifest_uuid, "--json",
    ]));
    reconcile.expect_exit(EXIT_PENDING_RECONCILIATION);
    assert_eq!(reconcile.payload()["parked"], json!(1));
    assert_eq!(
        reconcile.payload()["runs"][0]["status"],
        json!("pending_reconciliation")
    );
    assert_eq!(reconcile.payload()["runs"][0]["outcome"], serde_json::Value::Null);

    let _ = std::fs::remove_dir_all(&state);
}

#[test]
fn preview_makes_no_state_change() {
    let engines = shared_engines();
    let client = client_of(&engines);

    let preview = run_args_with(
        &engines,
        &[
            "content",
            "propose",
            "--site",
            SITE,
            "--collection",
            "col-preview-1",
            "--slug",
            "drafted",
            "--title",
            "Drafted",
            "--content",
            r#"{"body":"preview only"}"#,
            "--json",
        ],
    )
    .expect("propose preview runs");
    assert_eq!(preview.exit_code, EXIT_SUCCESS);
    assert_eq!(preview.payload.as_ref().expect("payload")["mode"], json!("preview"));

    let freeze_preview = run_args_with(
        &engines,
        &[
            "release",
            "freeze",
            "--site",
            SITE,
            "--target",
            TARGET,
            "--title",
            "Preview Only",
            "--item",
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef:aa11223344556677889900aabbccddeeff11223344556677889900aabbccddee:1",
            "--json",
        ],
    )
    .expect("freeze preview runs");
    assert_eq!(freeze_preview.exit_code, EXIT_SUCCESS);
    assert_eq!(
        freeze_preview.payload.as_ref().expect("payload")["mode"],
        json!("preview")
    );

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
        .block_on(async {
            let documents = client
                .content_document_list(ContentDocumentListArgs {
                    site_uuid: None,
                    document_type: None,
                    page_number: None,
                    limit: None,
                })
                .await
                .expect("document list");
            assert_eq!(documents.total, Some(0), "preview persisted nothing");
            let manifests = client
                .release_manifest_list(ReleaseManifestListArgs {
                    status: None,
                    page_number: None,
                    limit: None,
                })
                .await
                .expect("manifest list");
            assert_eq!(manifests.total, Some(0), "freeze preview froze nothing");
        });
}
