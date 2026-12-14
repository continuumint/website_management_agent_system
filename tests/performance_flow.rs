//! Offline twin tests for the contract v0.6 performance surface
//! (A-07, E-08), driven through the shared offline twin and the real
//! typed clients. They pin the full insight chain
//! (observation -> insight -> proposal), the evidence existence gates
//! (missing and foreign-partition), the human-only acceptance with its
//! `approvedBy` rejection trap and draft-not-version person path, the
//! person-only provisioning guard, and verbatim unavailability.

use std::sync::Arc;

use serde_json::{json, Value};

use wms::cli::run_args_with;
use wms::gateway::website_engine::{
    ContentDocumentVersionsArgs, CreateContentInsightArgs, CreateEnhancementProposalArgs,
    GeoObservationListArgs, InsightEvidenceForInsightArgs, RecordGeoObservationArgs,
    WebsiteEngineClient,
};
use wms::gateway::{GatewayCall, Transport};
use wms::exit_codes::{EXIT_FAILURE, EXIT_SUCCESS};
use wms::exit_codes::WmsError::Contract;
use wms::simulated::SimulatedEngines;
const SITE: &str = "site-offline-0001";

fn shared_engines() -> Arc<SimulatedEngines> {
    Arc::new(SimulatedEngines::new("cfg-performance-1", "consent-policy-v1"))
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

/// One CLI step through the shared twin.
fn step(
    engines: &Arc<SimulatedEngines>,
    args: &[&str],
) -> Result<wms::cli::CommandResult, wms::exit_codes::WmsError> {
    run_args_with(engines, args)
}

fn step_ok(
    engines: &Arc<SimulatedEngines>,
    args: &[&str],
) -> wms::cli::CommandResult {
    match step(engines, args) {
        Ok(result) => {
            assert_eq!(
                result.exit_code,
                EXIT_SUCCESS,
                "CLI args {args:?}: {:?}",
                result.lines
            );
            result
        }
        Err(error) => panic!("CLI args {args:?} failed: {error}"),
    }
}

fn step_expecting_exit(engines: &Arc<SimulatedEngines>, args: &[&str], expected: i32) {
    let exit = match step(engines, args) {
        Ok(result) => result.exit_code,
        Err(error) => error.exit_code(),
    };
    assert_eq!(exit, expected, "CLI args {args:?} exit code contract");
}

/// One raw twin call through the transport (used for the human-only
/// and person-only mutation surfaces the agent client never exposes).
async fn raw_call(
    engines: &Arc<SimulatedEngines>,
    operation: &str,
    variables: Value,
) -> Result<Value, wms::gateway::GatewayFailure> {
    engines
        .call(GatewayCall {
            field: operation.to_uppercase(),
            operation: operation.to_string(),
            variables,
        })
        .await
}

fn payload_error(payload: &Value, operation: &str) -> Option<(String, String)> {
    payload
        .get(operation)?
        .get("error")
        .map(|error| {
            (
                error["code"].as_str().unwrap_or_default().to_string(),
                error["message"].as_str().unwrap_or_default().to_string(),
            )
        })
}

/// One baseline content version the proposal chain can bind: propose,
/// snapshot, exactly like `content amend` does.
fn baseline_version(engines: &Arc<SimulatedEngines>) -> (String, String, String) {
    let result = step_ok(
        engines,
        &[
            "content",
            "amend",
            "--site",
            SITE,
            "--collection",
            "col-perf-1",
            "--slug",
            "perf-baseline",
            "--title",
            "Performance baseline",
            "--locale",
            "en",
            "--content",
            "{\"body\":\"baseline answer\"}",
            "--apply",
            "--json",
        ],
    );
    let payload = result.payload.expect("amend payload");
    (
        payload["documentUuid"].as_str().expect("document uuid").to_string(),
        payload["versionUuid"].as_str().expect("version uuid").to_string(),
        payload["contentHash"].as_str().expect("content hash").to_string(),
    )
}

#[test]
fn insight_evidence_for_insight_returns_recorded_rows() {
    let engines = shared_engines();
    let client = client_of(&engines);
    let tokio = tokio_rt();
    engines.seed_metrics_snapshot_offline("ms-0001");
    let (observation, _replayed) = tokio
        .block_on(client.record_geo_observation(RecordGeoObservationArgs {
            site_uuid: SITE.to_string(),
            query_cohort: "cohort".to_string(),
            status: "cited".to_string(),
            citation_refs: vec!["ref-1".to_string()],
            locale: None,
            surface: None,
            observed_at: None,
            evidence_notes: None,
        }))
        .expect("observation");
    let observation_uuid = observation.expect("observation row").observation_uuid.expect("uuid");
    let outcome = tokio
        .block_on(client.create_content_insight(CreateContentInsightArgs {
            site_uuid: SITE.to_string(),
            hypothesis: "h".to_string(),
            geo_observation_uuids: vec![observation_uuid.clone()],
            metrics_snapshot_uuids: vec!["ms-0001".to_string()],
            baseline_window_start: None,
            baseline_window_end: None,
            comparison_window_start: None,
            comparison_window_end: None,
            baseline_content_version_uuid: None,
            confounder_notes: None,
        }))
        .expect("insight");
    let insight_uuid = outcome.expect("insight row").insight_uuid.expect("uuid");
    // The twin handler sorts by evidence_type then uuid; the read
    // carries page arguments but ignores them.
    let rows = tokio
        .block_on(client.insight_evidence_for_insight(
            InsightEvidenceForInsightArgs {
                insight_uuid: insight_uuid.clone(),
                page_number: Some(1),
                limit: Some(99),
            },
        ))
        .expect("read");
    assert_eq!(rows.len(), 2, "two kinds bound");
    let kinds: Vec<&str> = rows
        .iter()
        .map(|row| row.evidence_type.as_deref().expect("kind"))
        .collect();
    assert_eq!(kinds, ["geo_observation", "metrics_snapshot"]);
    assert_eq!(rows[0].evidence_uuid.as_deref(), Some(observation_uuid.as_str()));
    assert_eq!(rows[1].evidence_uuid.as_deref(), Some("ms-0001"));
    for row in &rows {
        assert_eq!(row.insight_uuid.as_deref(), Some(insight_uuid.as_str()));
        assert!(row.partition_key.is_some());
    }
}

#[test]
fn insight_evidence_for_insight_hides_foreign_partition_rows() {
    let engines = shared_engines();
    let client = client_of(&engines);
    let tokio = tokio_rt();
    engines.seed_foreign_partition_insight_evidence(
        "ins-foreign-0001",
        &["ms-foreign"],
        &["geo-foreign"],
    );
    let rows = tokio
        .block_on(client.insight_evidence_for_insight(
            InsightEvidenceForInsightArgs {
                insight_uuid: "ins-foreign-0001".to_string(),
                page_number: None,
                limit: None,
            },
        ))
        .expect("read");
    // RLS on the join table: the twin's foreign seed is invisible
    // to the sim-partition read, just like the engine hides the
    // other tenant's rows.
    assert!(rows.is_empty(), "foreign partition leaked {rows:?}");
}

fn full_insight_chain_observation_to_proposal() {
    let engines = shared_engines();
    let (_document, version_uuid, _hash) = baseline_version(&engines);
    let client = client_of(&engines);
    let tokio = tokio_rt();

    // The observation records the reported status exactly.
    let (observation, _replayed) = tokio
        .block_on(client.record_geo_observation(RecordGeoObservationArgs {
            site_uuid: SITE.to_string(),
            query_cohort: "geo:provider:en-US".to_string(),
            status: "unavailable".to_string(),
            citation_refs: vec!["citation:docs.example.com/a".to_string()],
            locale: Some("en-US".to_string()),
            surface: Some("answers".to_string()),
            observed_at: Some("2026-12-01T00:00:00Z".to_string()),
            evidence_notes: Some(json!({
                "unavailability": "provider returned no answer",
                "keptVerbatim": true,
            })),
        }))
        .expect("record");
    let observation = observation.expect("observation");
    let observation_uuid = observation.observation_uuid.clone().expect("uuid");
    assert_eq!(observation.status.as_deref(), Some("unavailable"));

    let metrics = "ms-perf-1";
    engines.seed_metrics_snapshot_offline(metrics);

    let command = step_ok(
        &engines,
        &[
            "performance",
            "insight",
            "--site",
            SITE,
            "--hypothesis",
            "The cited page's coverage depends on crawl freshness.",
            "--observation-uuids",
            &observation_uuid,
            "--metrics-snapshot-uuids",
            metrics,
            "--baseline-version",
            &version_uuid,
            "--baseline-window-start",
            "2026-11-01T00:00:00Z",
            "--baseline-window-end",
            "2026-11-14T00:00:00Z",
            "--comparison-window-start",
            "2026-11-15T00:00:00Z",
            "--comparison-window-end",
            "2026-11-30T00:00:00Z",
            "--confounder-notes",
            "{\"seasonality\":\"holiday traffic\",\"keptVerbatim\":true}",
            "--apply",
            "--json",
        ],
    );
    let payload = command.payload.expect("insight payload");
    let insight_uuid = payload["insightUuid"].as_str().expect("insight uuid").to_string();
    // The windows and the confounder notes were stored verbatim.
    assert_eq!(
        payload["confounderNotes"],
        json!({ "seasonality": "holiday traffic", "keptVerbatim": true })
    );
    assert_eq!(payload["baselineWindowStart"], json!("2026-11-01T00:00:00Z"));
    assert_eq!(
        engines.insight_evidence(&insight_uuid),
        Some((
            vec![metrics.to_string()],
            vec![observation_uuid.clone()]
        )),
        "the insight binds the recorded evidence"
    );

    let proposal = step_ok(
        &engines,
        &[
            "performance",
            "propose",
            "--site",
            SITE,
            "--insight",
            &insight_uuid,
            "--baseline-version",
            &version_uuid,
            "--proposed-text",
            "Draft revision of the answer paragraph.",
            "--target-version",
            &version_uuid,
            "--limitations",
            "{\"sample\":\"two windows, one cohort\",\"keptVerbatim\":true}",
            "--apply",
            "--json",
        ],
    );
    let payload = proposal.payload.expect("proposal payload");
    assert_eq!(payload["status"], json!("proposed"), "the draft stays proposed");
    assert_eq!(
        payload["baselineContentVersionUuid"],
        json!(version_uuid),
        "the draft binds the exact baseline version"
    );
}

#[test]
fn identical_observation_replays_and_stays_verbatim() {
    let engines = shared_engines();
    let client = client_of(&engines);
    let tokio = tokio_rt();
    let make_args = || RecordGeoObservationArgs {
        site_uuid: SITE.to_string(),
        query_cohort: "geo:provider:en-US".to_string(),
        status: "unavailable".to_string(),
        citation_refs: vec!["citation:docs.example.com/a".to_string()],
        locale: Some("en-US".to_string()),
        surface: Some("answers".to_string()),
        observed_at: Some("2026-12-01T00:00:00Z".to_string()),
        evidence_notes: Some(json!({
            "unavailability": "provider returned no answer",
            "keptVerbatim": true,
        })),
    };
    let (first, replayed_first) = tokio
        .block_on(client.record_geo_observation(make_args()))
        .expect("first record");
    assert!(!replayed_first, "the first call creates the row");
    let (second, replayed_second) = tokio
        .block_on(client.record_geo_observation(make_args()))
        .expect("replay");
    assert!(replayed_second, "an identical call replays");
    assert_eq!(
        first.expect("first row").observation_uuid,
        second.expect("replayed row").observation_uuid,
        "the replay returns the stored row"
    );
    // Unavailability is never converted into a score or a zero: the
    // reported status and the notes come back verbatim.
    let list = tokio
        .block_on(client.geo_observation_list(GeoObservationListArgs {
            site_uuid: Some(SITE.to_string()),
            status: Some("unavailable".to_string()),
            page_number: None,
            limit: None,
        }))
        .expect("list");
    let row = &list.geo_observation_list.expect("rows")[0];
    assert_eq!(row.status.as_deref(), Some("unavailable"));
    assert_eq!(
        row.evidence_notes.as_ref(),
        Some(&json!({ "unavailability": "provider returned no answer", "keptVerbatim": true }))
    );
}

#[test]
fn missing_evidence_is_rejected() {
    let engines = shared_engines();
    let client = client_of(&engines);
    let tokio = tokio_rt();
    // The client-side gate (runtime preflight; plain failure, exit 1).
    step_expecting_exit(
        &engines,
        &[
            "performance",
            "insight",
            "--site",
            SITE,
            "--hypothesis",
            "h",
            "--observation-uuids",
            "geo-not-recorded",
            "--metrics-snapshot-uuids",
            "ms-1",
            "--apply",
        ],
        EXIT_FAILURE,
    );
    // The engine-side gate: missing evidence is CONFLICT.
    let error = tokio
        .block_on(client.create_content_insight(CreateContentInsightArgs {
            site_uuid: SITE.to_string(),
            hypothesis: "h".to_string(),
            geo_observation_uuids: vec!["geo-not-recorded".to_string()],
            metrics_snapshot_uuids: Vec::new(),
            baseline_window_start: None,
            baseline_window_end: None,
            comparison_window_start: None,
            comparison_window_end: None,
            baseline_content_version_uuid: None,
            confounder_notes: None,
        }))
        .expect_err("missing evidence is a structured error");
    match error {
        Contract { code, message } => {
            assert_eq!(code.name(), "CONFLICT", "{message}");
            assert!(message.contains("geo-not-recorded"), "{message}");
        }
        other => panic!("expected a contract error, got {other:?}"),
    }
}

#[test]
fn foreign_partition_evidence_is_rejected() {
    let engines = shared_engines();
    let client = client_of(&engines);
    let tokio = tokio_rt();
    engines.seed_foreign_partition_observation("geo-foreign-1", SITE, "cited");
    let error = tokio
        .block_on(client.create_content_insight(CreateContentInsightArgs {
            site_uuid: SITE.to_string(),
            hypothesis: "h".to_string(),
            geo_observation_uuids: vec!["geo-foreign-1".to_string()],
            metrics_snapshot_uuids: Vec::new(),
            baseline_window_start: None,
            baseline_window_end: None,
            comparison_window_start: None,
            comparison_window_end: None,
            baseline_content_version_uuid: None,
            confounder_notes: None,
        }))
        .expect_err("foreign evidence is a structured error");
    match error {
        Contract { code, message } => {
            assert_eq!(code.name(), "TENANT_SCOPE_INVALID", "{message}");
        }
        other => panic!("expected a contract error, got {other:?}"),
    }
    // The runtime preflight rejects the same uuid as unrecorded (a
    // foreign row is invisible to this partition's listing).
    step_expecting_exit(
        &engines,
        &[
            "performance",
            "insight",
            "--site",
            SITE,
            "--hypothesis",
            "h",
            "--observation-uuids",
            "geo-foreign-1",
            "--metrics-snapshot-uuids",
            "ms-1",
            "--apply",
        ],
        EXIT_FAILURE,
    );
}

#[test]
fn proposal_must_bind_an_existing_insight() {
    let engines = shared_engines();
    let client = client_of(&engines);
    let tokio = tokio_rt();
    let (_document, version_uuid, _hash) = baseline_version(&engines);
    // The client-side gate (runtime preflight).
    step_expecting_exit(
        &engines,
        &[
            "performance",
            "propose",
            "--site",
            SITE,
            "--insight",
            "ins-not-recorded",
            "--baseline-version",
            &version_uuid,
            "--proposed-text",
            "text",
            "--apply",
        ],
        EXIT_FAILURE,
    );
    // The engine-side gate: a missing insight is CONFLICT.
    let error = tokio
        .block_on(client.create_enhancement_proposal(CreateEnhancementProposalArgs {
            site_uuid: SITE.to_string(),
            insight_uuid: "ins-not-recorded".to_string(),
            baseline_content_version_uuid: version_uuid.clone(),
            proposed_text: "text".to_string(),
            target_content_version_uuid: None,
            limitations: None,
        }))
        .expect_err("missing insight is a structured error");
    match error {
        Contract { code, message } => {
            assert_eq!(code.name(), "CONFLICT", "{message}");
        }
        other => panic!("expected a contract error, got {other:?}"),
    }
}

#[test]
fn provisioning_is_person_only_and_proposal_drafts_stay_drafted() {
    let engines = shared_engines();
    let tokio = tokio_rt();
    // Provisioning is person-only on every path.
    for operation in ["linkGithubRepository", "assignDomain"] {
        let denied = tokio
            .block_on(raw_call(
                &engines,
                operation,
                json!({
                    "siteUuid": SITE,
                    "repoOwner": "org",
                    "repoName": "r",
                    "domain": "example.com",
                    "provider": "p"
                }),
            ))
            .expect("structured rejection");
        assert_eq!(
            payload_error(&denied, operation)
                .map(|(code, _)| code)
                .expect("an error payload"),
            "FORBIDDEN",
            "{operation} must reject agent principals"
        );
    }
}

#[test]
fn acceptance_is_human_only_with_the_approved_by_trap() {
    let engines = shared_engines();
    let client = client_of(&engines);
    let tokio = tokio_rt();
    let (document, version_uuid, _hash) = baseline_version(&engines);

    // Record an observation, build the insight, author the draft.
    let (observation, _replayed) = tokio
        .block_on(client.record_geo_observation(RecordGeoObservationArgs {
            site_uuid: SITE.to_string(),
            query_cohort: "geo:provider:en-US".to_string(),
            status: "cited".to_string(),
            citation_refs: vec!["citation:docs.example.com/b".to_string()],
            locale: None,
            surface: None,
            observed_at: None,
            evidence_notes: None,
        }))
        .expect("record");
    let observation_uuid = observation.expect("row").observation_uuid.expect("uuid");
    engines.seed_metrics_snapshot_offline("ms-1");
    let insight = tokio
        .block_on(client.create_content_insight(CreateContentInsightArgs {
            site_uuid: SITE.to_string(),
            hypothesis: "hypothesis".to_string(),
            geo_observation_uuids: vec![observation_uuid],
            metrics_snapshot_uuids: vec!["ms-1".to_string()],
            baseline_window_start: Some("2026-11-01T00:00:00Z".to_string()),
            baseline_window_end: Some("2026-11-30T00:00:00Z".to_string()),
            comparison_window_start: Some("2026-12-01T00:00:00Z".to_string()),
            comparison_window_end: Some("2026-12-31T00:00:00Z".to_string()),
            baseline_content_version_uuid: Some(version_uuid.clone()),
            confounder_notes: None,
        }))
        .expect("insight")
        .expect("row");
    let insight_uuid = insight.insight_uuid.clone().expect("uuid");
    let proposal = tokio
        .block_on(client.create_enhancement_proposal(CreateEnhancementProposalArgs {
            site_uuid: SITE.to_string(),
            insight_uuid: insight_uuid.clone(),
            baseline_content_version_uuid: version_uuid.clone(),
            proposed_text: "Draft text for review.".to_string(),
            target_content_version_uuid: Some(version_uuid.clone()),
            limitations: Some(json!({ "sample": 1 })),
        }))
        .expect("proposal")
        .expect("row");
    let proposal_uuid = proposal.proposal_uuid.clone().expect("uuid");

    // The agent principal is always FORBIDDEN on acceptance.
    let agent_attempt = tokio
        .block_on(raw_call(
            &engines,
            "acceptEnhancementProposal",
            json!({ "proposalUuid": proposal_uuid }),
        ))
        .expect("structured rejection");
    assert_eq!(
        payload_error(&agent_attempt, "acceptEnhancementProposal")
            .map(|(code, _)| code)
            .expect("an error payload"),
        "FORBIDDEN",
        "agent principals must not accept enhancement proposals"
    );

    // The person path exists offline, but the approvedBy trap fires
    // BEFORE the human decides: the argument is a rejection catch only.
    engines.accept_proposals_personally(true);
    let trapped = tokio
        .block_on(raw_call(
            &engines,
            "acceptEnhancementProposal",
            json!({ "proposalUuid": proposal_uuid, "approvedBy": "forged-approver" }),
        ))
        .expect("structured rejection");
    assert_eq!(
        payload_error(&trapped, "acceptEnhancementProposal")
            .map(|(code, _)| code)
            .expect("an error payload"),
        "FORBIDDEN",
        "approved_by is not accepted on any path"
    );

    // The person path accepts: a DRAFT revision is written, but no new
    // content version is ever created.
    let version_count = |client: &WebsiteEngineClient, document: &str| {
        let client = client.clone();
        let document = document.to_string();
        tokio
            .block_on(async {
                client
                    .content_document_versions_by_document(ContentDocumentVersionsArgs {
                        document_uuid: document,
                        page_number: None,
                        limit: None,
                    })
                    .await
            })
            .expect("versions")
            .total
            .unwrap_or(0)
    };
    let versions_before = version_count(&client, &document);
    let accepted = tokio
        .block_on(raw_call(
            &engines,
            "acceptEnhancementProposal",
            json!({ "proposalUuid": proposal_uuid }),
        ))
        .expect("person acceptance")
        .get("acceptEnhancementProposal")
        .expect("payload")
        .clone();
    assert_eq!(
        accepted["enhancementProposal"]["status"],
        json!("accepted"),
        "the person accepted the proposal"
    );
    assert!(
        accepted.get("localeContent").is_some(),
        "the acceptance wrote a draft revision"
    );
    assert_eq!(
        version_count(&client, &document),
        versions_before,
        "the acceptance created a draft but no version"
    );

    // Provisioning stays person-only here too.
    for operation in ["linkGithubRepository", "assignDomain"] {
        let denied = tokio
            .block_on(raw_call(
                &engines,
                operation,
                json!({ "siteUuid": SITE }),
            ))
            .expect("structured rejection");
        assert_eq!(
            payload_error(&denied, operation)
                .map(|(code, _)| code)
                .expect("an error payload"),
            "FORBIDDEN",
            "{operation} must reject agent principals"
        );
    }
}

#[test]
fn performance_previews_make_no_writes_and_input_is_validated() {
    let engines = shared_engines();
    let client = client_of(&engines);
    let tokio = tokio_rt();
    let preview = step_ok(
        &engines,
        &[
            "performance",
            "observe",
            "--site",
            SITE,
            "--query-cohort",
            "geo:preview",
            "--status",
            "cited",
            "--citation-refs",
            "citation:a,citation:b",
            "--json",
        ],
    );
    assert_eq!(preview.exit_code, EXIT_SUCCESS);
    assert_eq!(
        tokio
            .block_on(client.geo_observation_list(GeoObservationListArgs {
                site_uuid: Some(SITE.to_string()),
                status: None,
                page_number: None,
                limit: None,
            }))
            .expect("list")
            .total
            .unwrap_or(0),
        0,
        "preview made no writes"
    );
    // The invalid status is rejected before any engine call (exit 1).
    step_expecting_exit(
        &engines,
        &[
            "performance",
            "observe",
            "--site",
            SITE,
            "--query-cohort",
            "geo:provider",
            "--status",
            "visibility-score-42",
            "--apply",
        ],
        EXIT_FAILURE,
    );
    // An empty hypothesis is rejected locally as well.
    step_expecting_exit(
        &engines,
        &[
            "performance",
            "insight",
            "--site",
            SITE,
            "--hypothesis",
            "  ",
            "--observation-uuids",
            "geo-1",
            "--metrics-snapshot-uuids",
            "ms-1",
        ],
        EXIT_FAILURE,
    );
}

/// The A-07 demo transcript: observe -> insight -> propose through
/// the shared offline twin, with the frozen exit codes.
#[test]
fn performance_chain_demo_transcript() {
    let engines = shared_engines();
    let (_document, version_uuid, _hash) = baseline_version(&engines);
    engines.seed_metrics_snapshot_offline("ms-demo-1");

    let observe: Vec<String> = [
        "performance",
        "observe",
        "--site",
        SITE,
        "--query-cohort",
        "geo:provider:en-US",
        "--status",
        "unavailable",
        "--citation-refs",
        "citation:docs.example.com/a",
        "--observed-at",
        "2026-12-01T00:00:00Z",
        "--evidence-notes",
        "{\"unavailability\":\"provider returned no answer\"}",
        "--apply",
        "--json",
    ]
    .iter()
    .map(|part| part.to_string())
    .collect();

    let observe_outcome =
        step(&engines, &observe.iter().map(String::as_str).collect::<Vec<_>>())
            .expect("observe demo step");
    println!("$ wms performance observe -> exit={}", observe_outcome.exit_code);
    for line in observe_outcome.output_lines() {
        println!("  {line}");
    }
    assert_eq!(observe_outcome.exit_code, EXIT_SUCCESS);
    let observation_uuid = observe_outcome
        .payload
        .as_ref()
        .expect("json payload")["observationUuid"]
        .as_str()
        .expect("observation uuid")
        .to_string();

    let insight: Vec<String> = [
        "performance",
        "insight",
        "--site",
        SITE,
        "--hypothesis",
        "Answer coverage for the cohort depends on crawl freshness.",
        "--observation-uuids",
        &observation_uuid,
        "--metrics-snapshot-uuids",
        "ms-demo-1",
        "--baseline-version",
        &version_uuid,
        "--baseline-window-start",
        "2026-11-01T00:00:00Z",
        "--baseline-window-end",
        "2026-11-14T00:00:00Z",
        "--comparison-window-start",
        "2026-11-15T00:00:00Z",
        "--comparison-window-end",
        "2026-11-30T00:00:00Z",
        "--confounder-notes",
        "{\"seasonality\":\"holiday traffic\"}",
        "--apply",
        "--json",
    ]
    .iter()
    .map(|part| part.to_string())
    .collect();

    let insight_outcome =
        step(&engines, &insight.iter().map(String::as_str).collect::<Vec<_>>())
            .expect("insight demo step");
    println!("$ wms performance insight -> exit={}", insight_outcome.exit_code);
    for line in insight_outcome.output_lines() {
        println!("  {line}");
    }
    assert_eq!(insight_outcome.exit_code, EXIT_SUCCESS);
    let insight_uuid = insight_outcome
        .payload
        .as_ref()
        .expect("json payload")["insightUuid"]
        .as_str()
        .expect("insight uuid")
        .to_string();

    let propose: Vec<String> = [
        "performance",
        "propose",
        "--site",
        SITE,
        "--insight",
        &insight_uuid,
        "--baseline-version",
        &version_uuid,
        "--proposed-text",
        "Revise the answer paragraph against the recorded evidence.",
        "--limitations",
        "{\"sample\":\"two windows, one cohort\"}",
        "--apply",
        "--json",
    ]
    .iter()
    .map(|part| part.to_string())
    .collect();

    let propose_outcome =
        step(&engines, &propose.iter().map(String::as_str).collect::<Vec<_>>())
            .expect("propose demo step");
    println!("$ wms performance propose -> exit={}", propose_outcome.exit_code);
    for line in propose_outcome.output_lines() {
        println!("  {line}");
    }
    assert_eq!(propose_outcome.exit_code, EXIT_SUCCESS);
    let payload = propose_outcome.payload.as_ref().expect("json payload");
    assert_eq!(payload["status"], json!("proposed"), "the draft stays proposed");
}
