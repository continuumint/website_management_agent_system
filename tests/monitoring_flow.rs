//! CLI-level tests for the `wms monitoring` group (plan §7, A-07),
//! driven through the shared offline twin (`run_args_with`). They pin
//! the paused-by-default schedule registry, the guarded run (a run of
//! a paused schedule refuses with exit 1), the explicit recorded
//! enable/disable operator action in the separate state file, the
//! E-ANA-01 honesty rule (freshness never invents a window; stale
//! flags exactly the recorded completeness vocabulary and never
//! defaults a threshold), and the evidence-only sweep (parked rows
//! are reported with pointers; no mutation call reaches the twin).

use std::sync::Arc;

use serde_json::{json, Value};

use wms::cli::{run_args_with, schedule_id_from_spelling, DEFAULT_POLICY_BYTES};
use wms::config::load_policy_bytes;
use wms::exit_codes::{EXIT_FAILURE, EXIT_SUCCESS};
use wms::gateway::website_engine::{
    BeginDeployRunArgs, CompleteDeployRunArgs, CreateAnalyticsConnectionArgs,
    CreateAssistantSessionArgs, DecisionRequestListArgs, FreezeReleaseManifestArgs,
    PrepareLeadHandoffArgs, RecordLeadHandoffOutcomeArgs, RecordMetricsSnapshotArgs,
    ReleaseItemBinding, WebsiteEngineClient,
};
use wms::gateway::{GatewayCall, Transport};
use wms::release::ReleaseRuntime;
use wms::simulated::SimulatedEngines;

const SITE: &str = "site-offline-0001";
const TARGET: &str = "target-prod-1";
const TITLE: &str = "monitoring-sweep-seed";
const CONSENT: &str = "consent-policy-v1";

fn shared_engines(name: &str) -> Arc<SimulatedEngines> {
    Arc::new(SimulatedEngines::new(
        &format!("cfg-monitoring-{name}"),
        CONSENT,
    ))
}

fn state_dir(name: &str) -> String {
    let dir = std::env::temp_dir().join(format!("wms-monitoring-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir.to_string_lossy().to_string()
}

fn client_of(engines: &Arc<SimulatedEngines>) -> WebsiteEngineClient {
    WebsiteEngineClient::new(engines.clone() as Arc<dyn Transport>)
}

fn tokio_rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
}

fn step(engines: &Arc<SimulatedEngines>, args: &[&str]) -> wms::cli::CommandResult {
    result_or_panic(engines, args, |error| {
        panic!("CLI args {args:?} failed: {error}")
    })
}

/// Refusal paths (`InvalidInput`) surface as Err with their exit code.
fn step_refusal(engines: &Arc<SimulatedEngines>, args: &[&str], expected: i32) {
    match run_args_with(engines, args) {
        Ok(result) => panic!("CLI args {args:?} unexpectedly succeeded: {result:?}"),
        Err(error) => {
            assert_eq!(
                error.exit_code(), expected,
                "exit code for {args:?}: {error}"
            );
        }
    }
}

fn result_or_panic(
    engines: &Arc<SimulatedEngines>,
    args: &[&str],
    on_error: impl FnOnce(wms::exit_codes::WmsError) -> wms::cli::CommandResult,
) -> wms::cli::CommandResult {
    match run_args_with(engines, args) {
        Ok(result) => result,
        Err(error) => on_error(error),
    }
}

fn step_exit(engines: &Arc<SimulatedEngines>, args: &[&str], expected: i32) -> wms::cli::CommandResult {
    let result = step(engines, args);
    assert_eq!(
        result.exit_code, expected,
        "exit code contract for {args:?}: {:?}",
        result.lines
    );
    result
}

fn payload_of(result: &wms::cli::CommandResult) -> &Value {
    result.payload.as_ref().expect("command payload")
}

/// `wms monitoring run <spelling> --json` against the given state dir.
fn run_json(engines: &Arc<SimulatedEngines>, spelling: &str, state_dir: &str) -> wms::cli::CommandResult {
    step(
        engines,
        &[
            "monitoring",
            "run",
            "--schedule",
            spelling,
            "--json",
            "--state-dir",
            state_dir,
        ],
    )
}

/// Seed one parked marketing handoff (Prepared -> Submitting ->
/// PendingReconciliation through the real outcome surface).
/// Returns the parked handoff uuid.
fn seed_parked_marketing(_engines: &Arc<SimulatedEngines>, client: &WebsiteEngineClient) -> String {
    tokio_rt().block_on(async {
        let (session, _replayed) = client
            .create_assistant_session(CreateAssistantSessionArgs {
                site_uuid: SITE.to_string(),
                token: "monitoring-sweep-token".to_string(),
            })
            .await
            .expect("session");
        let _ = session;
        let (handoff, _replayed) = client
            .prepare_lead_handoff(PrepareLeadHandoffArgs {
                token: "monitoring-sweep-token".to_string(),
                consent_policy_version: CONSENT.to_string(),
                confirmed_payload: json!({
                    "name_purpose": "reply-to-visitor",
                    "message_purpose": "requested-quote",
                }),
                submission_key: Some("sub-monitoring-sweep".to_string()),
            })
            .await
            .expect("prepared handoff");
        let handoff_uuid = handoff.expect("row").handoff_uuid.expect("uuid");
        let parked = client
            .record_lead_handoff_outcome(RecordLeadHandoffOutcomeArgs {
                handoff_uuid: handoff_uuid.clone(),
                outcome: "submitting".to_string(),
                remote_receipt_reference: None,
                expected_revision: None,
            })
            .await
            .expect("submitting outcome");
        let parked = parked.expect("handoff present");
        let parked_uuid = parked.handoff_uuid.clone().expect("uuid");
        let parked = client
            .record_lead_handoff_outcome(RecordLeadHandoffOutcomeArgs {
                handoff_uuid: parked_uuid.clone(),
                outcome: "pending_reconciliation".to_string(),
                remote_receipt_reference: None,
                expected_revision: None,
            })
            .await
            .expect("parked outcome");
        let parked = parked.expect("handoff present");
        assert_eq!(
            parked.recovery_state.as_deref(),
            Some("PendingReconciliation")
        );
        parked_uuid
    })
}

/// Seed one parked release deploy run (freeze -> human decision ->
/// begin -> complete unknown): the run parks at
/// `pending_reconciliation`, EXACTLY the state the sweep walks.
fn seed_parked_release(engines: &Arc<SimulatedEngines>, client: &WebsiteEngineClient) -> String {
    tokio_rt().block_on(async {
        let binding = ReleaseItemBinding {
            item_type: "content_version".to_string(),
            subject_uuid: "version-sweep-seed".to_string(),
            subject_hash: "a".repeat(64),
            exact_version: "1".to_string(),
        };
        // The engine's item spellings are snake_case JSON strings.
        let item_string = wms::config::canonical_json(&serde_json::json!({
            "item_type": "content_version",
            "subject_uuid": "version-sweep-seed",
            "subject_hash": "a".repeat(64),
            "exact_version": "1",
        }));
        let (manifest, _replayed) = client
            .freeze_release_manifest(FreezeReleaseManifestArgs {
                site_uuid: SITE.to_string(),
                target_uuid: TARGET.to_string(),
                title: TITLE.to_string(),
                items: vec![item_string],
            })
            .await
            .expect("frozen manifest");
        let manifest = manifest.expect("manifest row");
        let manifest_uuid = manifest.manifest_uuid.clone().expect("uuid");
        let manifest_hash = manifest.manifest_hash.clone().expect("hash");
        // The human approves the exact frozen hash on the decision
        // surface (the agent has no approve operation).
        engines.record_decisions_personally(true);
        let pending = client
            .decision_request_list(DecisionRequestListArgs {
                status: Some("pending".to_string()),
                page_number: None,
                limit: None,
            })
            .await
            .expect("pending requests");
        let request_uuid = pending
            .decision_request_list
            .expect("list")
            .iter()
            .find(|request| request.subject_uuid.as_deref() == Some(manifest_uuid.as_str()))
            .and_then(|request| request.request_uuid.clone())
            .expect("pending release manifest review")
            .to_string();
        engines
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
            .expect("recorded decision");
        let (claim, _replayed) = client
            .begin_deploy_run(BeginDeployRunArgs {
                manifest_uuid: manifest_uuid.clone(),
                expected_manifest_hash: ReleaseRuntime::manifest_hash_for(
                    SITE,
                    TARGET,
                    TITLE,
                    &[binding],
                ),
            })
            .await
            .expect("claimed run");
        let claim = claim.expect("claim row");
        let run_uuid = claim.deploy_run_uuid.clone().expect("uuid");
        let run_fence = claim.fence_token.clone().expect("fence token");
        let parked = client
            .complete_deploy_run(CompleteDeployRunArgs {
                deploy_run_uuid: run_uuid.clone(),
                fence_token: run_fence,
                outcome: "unknown".to_string(),
                evidence: Some(json!({"note": "provider outcome lost"})),
            })
            .await
            .expect("completed run");
        let parked = parked.expect("run row");
        assert_eq!(parked.status.as_deref(), Some("pending_reconciliation"));
        run_uuid
    })
}

#[test]
fn schedule_spellings_resolve_to_the_registered_ids() {
    assert_eq!(
        schedule_id_from_spelling("freshness").expect("spelling"),
        "freshness-check"
    );
    assert_eq!(schedule_id_from_spelling("stale").expect("spelling"), "stale-source-check");
    assert_eq!(schedule_id_from_spelling("sweep").expect("spelling"), "recovery-sweep");
    assert!(schedule_id_from_spelling("daily-digest").is_err());
}

#[test]
fn schedules_start_paused_and_refuse_runs() {
    let engines = shared_engines("paused");
    let state = state_dir("paused");
    let listing = step_exit(
        &engines,
        &["monitoring", "schedules", "--json", "--state-dir", &state],
        EXIT_SUCCESS,
    );
    let payload = payload_of(&listing).clone();
    for schedule in payload["schedules"].as_array().expect("registry") {
        assert_eq!(schedule["defaultState"], "PAUSED", "{schedule}");
        assert_eq!(schedule["state"]["enabled"], false, "{schedule}");
        assert_eq!(schedule["state"]["enabledAt"], Value::Null, "{schedule}");
    }
    let schedule_ids: Vec<&str> = payload["schedules"]
        .as_array()
        .expect("registry")
        .iter()
        .filter_map(|entry| entry["scheduleId"].as_str())
        .collect();
    assert!(schedule_ids.contains(&"freshness-check"));
    assert!(schedule_ids.contains(&"stale-source-check"));
    assert!(schedule_ids.contains(&"recovery-sweep"));
    // A run before any enable refuses with exit 1.
    step_refusal(
        &engines,
        &["monitoring", "run", "--schedule", "sweep", "--state-dir", &state],
        EXIT_FAILURE,
    );
    step_refusal(
        &engines,
        &[
            "monitoring",
            "run",
            "--schedule",
            "freshness",
            "--state-dir",
            &state,
        ],
        EXIT_FAILURE,
    );
}

#[test]
fn enable_records_the_operator_action_and_guards_runs() {
    let engines = shared_engines("enable");
    let state = state_dir("enable");
    step_exit(
        &engines,
        &[
            "monitoring",
            "enable",
            "--schedule",
            "freshness-check",
            "--json",
            "--state-dir",
            &state,
        ],
        EXIT_SUCCESS,
    );
    // The enable is persisted as an explicit recorded action in the
    // monitoring state file (its own file, never the fence file).
    let state_file = std::path::Path::new(&state).join("monitoring-schedules.json");
    let persisted: Value =
        serde_json::from_str(&std::fs::read_to_string(&state_file).expect("state file"))
            .expect("schedule state");
    assert_eq!(persisted["freshness-check"]["enabled"], true);
    assert!(persisted["freshness-check"]["enabled_at"].is_string());
    let state_fences = std::path::Path::new(&state).join("fence-tokens.json");
    assert!(!state_fences.exists(), "fence file untouched by monitoring");
    // Disable returns the schedule to the paused default.
    step_exit(
        &engines,
        &[
            "monitoring",
            "disable",
            "--schedule",
            "freshness-check",
            "--state-dir",
            &state,
        ],
        EXIT_SUCCESS,
    );
    let persisted: Value =
        serde_json::from_str(&std::fs::read_to_string(&state_file).expect("state file"))
            .expect("schedule state");
    assert_eq!(persisted["freshness-check"]["enabled"], false);
    step_refusal(
        &engines,
        &[
            "monitoring",
            "run",
            "--schedule",
            "freshness",
            "--state-dir",
            &state,
        ],
        EXIT_FAILURE,
    );
}

#[test]
fn freshness_never_invents_a_window_and_runs_data_only() {
    let engines = shared_engines("freshness");
    let client = client_of(&engines);
    let state = state_dir("freshness");
    let (connection_uuid, _replayed) = tokio_rt()
        .block_on(client.create_analytics_connection(CreateAnalyticsConnectionArgs {
            site_uuid: SITE.to_string(),
            source: "ga4".to_string(),
            property_ref: "ga4:properties/123".to_string(),
            credential_ref: "vault:analytics/ga4-key".to_string(),
            mapping_notes: None,
            duplicate_window_hours: None,
        }))
        .expect("connection");
    let connection_uuid = connection_uuid.expect("row").connection_uuid.expect("uuid");
    // Two snapshots through the real write surface: one with NO
    // recorded window, one with a recorded dated window and the
    // incomplete E-ANA-01 vocabulary.
    let (windowless_uuid, dated_uuid, mutations_before) = tokio_rt().block_on(async {
        let (windowless, _r1) = client
            .record_metrics_snapshot(RecordMetricsSnapshotArgs {
                site_uuid: SITE.to_string(),
                source: "plausible".to_string(),
                window_start: None,
                window_end: None,
                timezone: "UTC".to_string(),
                data: json!({"pageviews": 5}),
                complete: true,
                missing_sources: vec![],
                analytics_connection_uuid: connection_uuid.clone(),
            })
            .await
            .expect("record windowless snapshot");
        let (instant, _r2) = client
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
            .expect("record incomplete snapshot");
        (
            windowless.expect("row").snapshot_uuid.expect("uuid").to_string(),
            instant.expect("row").snapshot_uuid.expect("uuid").to_string(),
            engines.mutation_calls(),
        )
    });
    let _ = (windowless_uuid.as_str(), dated_uuid.as_str());
    step_exit(
        &engines,
        &[
            "monitoring",
            "enable",
            "--schedule",
            "freshness-check",
            "--state-dir",
            &state,
        ],
        EXIT_SUCCESS,
    );
    let run = step_exit(
        &engines,
        &[
            "monitoring",
            "run",
            "--schedule",
            "freshness",
            "--site",
            SITE,
            "--json",
            "--state-dir",
            &state,
        ],
        EXIT_SUCCESS,
    );
    let report = payload_of(&run)["report"].clone();
    let snapshots = report["snapshots"].as_array().expect("snapshot readings");
    // The windowless row: the window is reported absent and nothing
    // is invented in its place.
    let windowless = snapshots
        .iter()
        .find(|reading| reading["snapshotUuid"] == json!(windowless_uuid))
        .expect("windowless reading");
    assert_eq!(windowless["windowEnd"], Value::Null);
    assert_eq!(windowless["freshness"], "no-window");
    assert_eq!(windowless["ageSeconds"], Value::Null);
    // The dated row: the recorded window is reported verbatim, age
    // derived from it, never adjusted.
    let dated = snapshots
        .iter()
        .find(|reading| reading["snapshotUuid"] == json!(dated_uuid))
        .expect("dated reading");
    assert_eq!(dated["windowEnd"], json!("2026-12-01T23:59:59Z"));
    assert_eq!(dated["freshness"], "recorded");
    assert!(
        dated["ageSeconds"]
            .as_i64()
            .map(|age| age > 24 * 3600)
            .unwrap_or(false),
        "age is derived from the recorded window: {dated}"
    );
    // Data-only: the run reached no mutation call.
    assert_eq!(
        engines.mutation_calls(),
        mutations_before,
        "freshness run is read-only over the twin"
    );
}

#[test]
fn stale_flags_exactly_the_recorded_vocabulary() {
    let engines = shared_engines("stale");
    let client = client_of(&engines);
    let state = state_dir("stale");
    let (connection_uuid, _replayed) = tokio_rt()
        .block_on(client.create_analytics_connection(CreateAnalyticsConnectionArgs {
            site_uuid: SITE.to_string(),
            source: "ga4".to_string(),
            property_ref: "ga4:properties/123".to_string(),
            credential_ref: "vault:analytics/ga4-key".to_string(),
            mapping_notes: None,
            duplicate_window_hours: None,
        }))
        .expect("connection");
    let connection_uuid = connection_uuid.expect("row").connection_uuid.expect("uuid");
    let (incomplete_uuid, fresh_window_uuid) = tokio_rt().block_on(async {
        let (incomplete, _r1) = client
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
            .expect("record incomplete snapshot");
        let (fresh, _r2) = client
            .record_metrics_snapshot(RecordMetricsSnapshotArgs {
                site_uuid: SITE.to_string(),
                source: "plausible".to_string(),
                window_start: Some("2026-12-10T00:00:00Z".to_string()),
                window_end: Some("2026-12-11T23:59:59Z".to_string()),
                timezone: "UTC".to_string(),
                data: json!({"pageviews": 200}),
                complete: true,
                missing_sources: vec![],
                analytics_connection_uuid: connection_uuid.clone(),
            })
            .await
            .expect("record complete snapshot");
        (
            incomplete.expect("row").snapshot_uuid.expect("uuid").to_string(),
            fresh.expect("row").snapshot_uuid.expect("uuid").to_string(),
        )
    });
    let mutations_before = engines.mutation_calls();
    step_exit(
        &engines,
        &[
            "monitoring",
            "enable",
            "--schedule",
            "stale-source-check",
            "--state-dir",
            &state,
        ],
        EXIT_SUCCESS,
    );
    // Without a threshold the report records `not configured` and
    // flags only the incomplete vocabulary.
    let run = run_json(&engines, "stale", &state);
    let report = payload_of(&run)["report"].clone();
    assert_eq!(report["staleAfterHours"], json!("not configured"));
    let flagged = report["flagged"].as_array().expect("flagged");
    assert_eq!(flagged.len(), 1, "no threshold, so no age flag: {report}");
    assert_eq!(flagged[0]["snapshotUuid"], json!(incomplete_uuid));
    assert_eq!(flagged[0]["complete"], json!(false));
    assert_eq!(
        flagged[0]["missingSources"],
        json!(["search-console"])
    );
    // With an explicit threshold the aged complete snapshot flags on
    // the window age only; the threshold is the operator's input.
    let run = step_exit(
        &engines,
        &[
            "monitoring",
            "run",
            "--schedule",
            "stale",
            "--stale-after-hours",
            "24",
            "--json",
            "--state-dir",
            &state,
        ],
        EXIT_SUCCESS,
    );
    let report = payload_of(&run)["report"].clone();
    assert_eq!(report["staleAfterHours"], json!(24));
    let flagged = report["flagged"].as_array().expect("flagged");
    assert_eq!(flagged.len(), 2, "{report}");
    assert!(
        flagged
            .iter()
            .any(|entry| entry["snapshotUuid"] == json!(fresh_window_uuid)),
        "the aged complete snapshot flags on its recorded window only: {report}"
    );
    let fresh_flag = flagged
        .iter()
        .find(|entry| entry["snapshotUuid"] == json!(fresh_window_uuid))
        .expect("aged flag");
    assert_eq!(fresh_flag["complete"], json!(true));
    assert_eq!(fresh_flag["missingSources"], json!([]));
    assert_eq!(
        engines.mutation_calls(),
        mutations_before,
        "stale run is read-only over the twin"
    );
}

#[test]
fn sweep_reports_parked_rows_and_changes_nothing() {
    let engines = shared_engines("sweep");
    let client = client_of(&engines);
    let state = state_dir("sweep");
    let parked_run_uuid = seed_parked_release(&engines, &client);
    let parked_handoff_uuid = seed_parked_marketing(&engines, &client);
    let mutations_before = engines.mutation_calls();
    step_exit(
        &engines,
        &[
            "monitoring",
            "enable",
            "--schedule",
            "recovery-sweep",
            "--state-dir",
            &state,
        ],
        EXIT_SUCCESS,
    );
    // Findings are the expected product: exit 0 even when rows are
    // parked, with the `--json` payload carrying them.
    let run = step_exit(
        &engines,
        &[
            "monitoring",
            "run",
            "--schedule",
            "sweep",
            "--json",
            "--state-dir",
            &state,
        ],
        EXIT_SUCCESS,
    );
    let report = payload_of(&run)["report"].clone();
    let release = report["release"].as_array().expect("release findings");
    assert_eq!(release.len(), 1, "{report}");
    assert_eq!(release[0]["subjectUuid"], json!(parked_run_uuid));
    assert_eq!(release[0]["state"], json!("pending_reconciliation"));
    assert!(
        release[0]["pointer"]["deployRunUuid"] == json!(parked_run_uuid)
            && release[0]["pointer"]["manifestUuid"].is_string(),
        "the pointer locates the parked row: {report}"
    );
    let marketing = report["marketing"].as_array().expect("marketing findings");
    assert_eq!(marketing.len(), 1, "{report}");
    assert_eq!(marketing[0]["subjectUuid"], json!(parked_handoff_uuid));
    assert_eq!(marketing[0]["state"], json!("PendingReconciliation"));
    assert!(report["social"].as_array().expect("social findings").is_empty());
    assert_eq!(report["totalFindings"], json!(2));
    // Evidence-only: the sweep reached no mutation call, so the parked
    // rows are exactly as parked as before (same store contents).
    assert_eq!(
        engines.mutation_calls(),
        mutations_before,
        "the sweep resolved, published, or retried nothing"
    );
}

#[test]
fn monitoring_queries_are_policy_covered_without_resealing() {
    let policy = load_policy_bytes(DEFAULT_POLICY_BYTES).expect("shipped policy verifies");
    let queries: &[String] = &policy.policy.contract.query_operations;
    let mutations: &[String] = &policy.policy.contract.mutation_operations;
    // Every operation the monitoring runtime drives is a query AND
    // already on the frozen policy envelope's query list: the
    // operation lists did not change, so the policy envelope needs
    // NO reseal; if either list drifts, this assertion names the ops.
    for operation in [
        "metricsSnapshotList",
        "geoObservationList",
        "releaseManifestList",
        "deployRunsByManifest",
        "socialPostDraftsBySite",
        "socialPostVersionsByDraft",
        "socialPublicationsByVersion",
        "leadHandoffList",
    ] {
        assert!(
            queries.iter().any(|listed| listed == operation),
            "monitoring query {operation} must stay on the policy envelope"
        );
        assert!(
            !mutations.iter().any(|listed| listed == operation),
            "monitoring never mutates: {operation} must not be a mutation op"
        );
    }
}
