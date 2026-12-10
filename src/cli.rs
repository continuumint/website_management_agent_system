//! `wms` CLI: assistant and leads groups, preview/apply semantics,
//! `--json` for leads, and the frozen exit-code contract.
//!
//! Commands (kickoff §3): `wms assistant answer|config` and
//! `wms leads review|submit|reconcile|get`. Contact values are never
//! rendered; `leads review` shows field names plus purpose only.

use std::collections::BTreeMap;
use std::sync::Arc;

use clap::Parser;

use crate::config::{VerifiedPolicy, load_policy_bytes};
use crate::exit_codes::{EXIT_FAILURE, EXIT_PENDING_RECONCILIATION, EXIT_SUCCESS, WmsError};
use crate::simulated::{SimFaults, SimulatedEngines};

use crate::assistant::{
    AssistantOrchestrator, knowledge_answer,
    lead_reconcile::{LeadReconcileOutcome, ReconcileMode, ReconciledState},
    lead_review::{self, LeadReviewResult},
    lead_submit::{FinalOutcome, LeadSubmitOutcome},
};

/// The shipped, hash-verified policy (config/policy_v1.json).
pub const DEFAULT_POLICY_BYTES: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/config/policy_v1.json"
));

/// Fallback consent-policy version for the offline harness.
pub const DEFAULT_CONSENT_POLICY_VERSION: &str = "consent-policy-v1";

#[derive(Debug, Parser)]
#[command(
    name = "wms",
    version,
    about = "Website management agent system: assistant orchestrator and confirmed lead handoff"
)]
pub struct Cli {
    /// Path to the hash-verified business policy envelope. Missing or
    /// invalid policy blocks work (exit 1).
    #[arg(long, value_name = "PATH", default_value = "bundled")]
    pub policy: String,
    /// Offline runs against the in-process simulated engines; live
    /// requires the Marketing certification gate and a reachable
    /// gateway, and is never opened by tests.
    #[arg(long, value_parser = ["offline", "live"], default_value = "offline")]
    pub transport: String,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Parser)]
pub enum Command {
    /// Assistant orchestrator.
    Assistant {
        #[command(subcommand)]
        cmd: AssistantCmd,
    },
    /// Lead handoff: sanitized metadata by default (plan §5).
    Leads {
        #[command(subcommand)]
        cmd: LeadsCmd,
    },
}

#[derive(Debug, Parser)]
pub enum AssistantCmd {
    /// Answer using approved site knowledge.
    Answer {
        #[arg(long)]
        site: String,
        #[arg(long)]
        question: String,
        #[arg(long, default_value = "en")]
        locale: String,
        #[arg(long)]
        json: bool,
    },
    /// Show the pinned, hash-verified policy identity.
    Config {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Parser)]
pub enum LeadsCmd {
    /// Review the exact field revision and contact purpose; prints the
    /// confirmation digest a submit must carry (no values rendered).
    Review {
        #[arg(long)]
        site: String,
        #[arg(long)]
        token: String,
        #[arg(long)]
        consent_policy_version: String,
        #[arg(long = "field")]
        fields: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Submit the confirmed lead. Default is preview (no writes);
    /// `--apply --confirm <digest>` performs the handoff. Exit codes:
    /// 0 received, 1 rejected/bad input, 4 pending reconciliation.
    Submit {
        #[arg(long)]
        site: String,
        #[arg(long)]
        token: String,
        #[arg(long)]
        consent_policy_version: String,
        #[arg(long = "field")]
        fields: Vec<String>,
        #[arg(long)]
        confirm: Option<String>,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        submission_key: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Reconcile a pending handoff against the ORIGINAL key.
    Reconcile {
        #[arg(long)]
        handoff_uuid: String,
        #[arg(long, value_parser = ["auto", "found", "absent", "unknown"], default_value = "auto")]
        receipt_found: String,
        #[arg(long)]
        receipt_reference: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Show the non-PII handoff record.
    Get {
        #[arg(long)]
        handoff_uuid: String,
        #[arg(long)]
        json: bool,
    },
}

/// Parse from OS args (exposed for integration tests).
pub fn parse(args: std::env::ArgsOs) -> Result<Cli, WmsError> {
    Cli::try_parse_from(args).map_err(|error| WmsError::InvalidInput(error.to_string()))
}

/// A command outcome: rendered lines plus the exit code.
#[derive(Debug, Clone, PartialEq)]
pub struct CommandResult {
    pub lines: Vec<String>,
    pub payload: Option<serde_json::Value>,
    pub exit_code: i32,
}

impl CommandResult {
    fn with_exit(lines: Vec<String>, payload: serde_json::Value, exit_code: i32) -> Self {
        Self {
            lines,
            payload: Some(payload),
            exit_code,
        }
    }

    fn ok(lines: Vec<String>, payload: serde_json::Value) -> Self {
        Self::with_exit(lines, payload, EXIT_SUCCESS)
    }

    pub fn output_lines(&self) -> &[String] {
        &self.lines
    }
}

fn parse_fields_map(tokens: &[String]) -> Result<BTreeMap<String, String>, WmsError> {
    let mut fields = BTreeMap::new();
    for token in tokens {
        let (name, value) = lead_review::parse_field_token(token)?;
        if fields.insert(name.clone(), value).is_some() {
            return Err(WmsError::InvalidInput(format!("field {name:?} repeated")));
        }
    }
    Ok(fields)
}

/// The resolved runtime: verified policy plus the wired orchestrator.
pub struct Runtime {
    pub policy: VerifiedPolicy,
    pub orchestrator: AssistantOrchestrator,
    /// The offline engines when `--transport offline` (demo/test
    /// introspection); `None` for other transports.
    pub offline: Option<Arc<SimulatedEngines>>,
}

fn build_runtime(cli: &Cli) -> Result<Runtime, WmsError> {
    let policy = load_policy(cli)?;
    match cli.transport.as_str() {
        "offline" => {
            let engines = Arc::new(SimulatedEngines::new(
                "config-version-offline-1",
                DEFAULT_CONSENT_POLICY_VERSION,
            ));
            // Offline-harness fault scripting: WMS_OFFLINE_FAULTS is a
            // comma-separated list (offline transport only; the live
            // path never reads it).
            if let Ok(csv) = std::env::var("WMS_OFFLINE_FAULTS") {
                let names: Vec<&str> = csv.split(',').collect();
                engines.set_faults(SimFaults {
                    drop_intake_response: names.contains(&"drop_intake_response"),
                    drop_receipt_lookup: names.contains(&"drop_receipt_lookup"),
                    reject_intake: names.contains(&"reject_intake"),
                    expire_sessions: names.contains(&"expire_sessions"),
                });
            }
            let orchestrator = AssistantOrchestrator::new(engines.clone(), policy.clone())
                .with_offline_marketing_contract();
            Ok(Runtime {
                policy,
                orchestrator,
                offline: Some(engines),
            })
        }
        "live" => Err(WmsError::MarketingIntakeNotCertified(
            "live transport requires a reachable gateway and owner-certified contracts; \
             phase 0-1 ships offline fixtures only"
                .to_string(),
        )),
        other => Err(WmsError::InvalidInput(format!(
            "unknown transport {other:?}; expected offline|live"
        ))),
    }
}

fn load_policy(cli: &Cli) -> Result<VerifiedPolicy, WmsError> {
    match cli.policy.as_str() {
        "bundled" | "" => load_policy_bytes(DEFAULT_POLICY_BYTES),
        path => {
            let bytes = std::fs::read(path).map_err(|error| {
                WmsError::PolicyUnverified(format!("policy file {path:?} unreadable: {error}"))
            })?;
            load_policy_bytes(&bytes)
        }
    }
}

/// Entry used by `main` and the integration tests: parse + run.
pub fn run_parsed(cli: Result<Cli, WmsError>) -> Result<CommandResult, WmsError> {
    let cli = cli?;
    let runtime = build_runtime(&cli)?;
    match &cli.command {
        Command::Assistant { cmd } => run_assistant(&runtime, cmd),
        Command::Leads { cmd } => run_leads(&runtime, cmd),
    }
}

/// Run one argv slice offline (test/CI harness entry).
pub fn run_args(args: &[&str]) -> Result<CommandResult, WmsError> {
    let argv = std::iter::once("wms".to_string())
        .chain(args.iter().map(|arg| arg.to_string()))
        .collect::<Vec<_>>();
    let cli =
        Cli::try_parse_from(argv).map_err(|error| WmsError::InvalidInput(error.to_string()))?;
    run_parsed(Ok(cli))
}

fn tokio_blocking() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
}

// -- assistant group --------------------------------------------------------

fn run_assistant(runtime: &Runtime, cmd: &AssistantCmd) -> Result<CommandResult, WmsError> {
    match cmd {
        AssistantCmd::Config { json } => {
            let payload = serde_json::json!({
                "policyVersion": runtime.policy.policy.policy_version,
                "contractVersion": runtime.policy.policy.contract_version,
                "sha256": runtime.policy.sha256,
                "marketingIntake": runtime.policy.policy.marketing_intake.certification_status,
            });
            if *json {
                return Ok(CommandResult::with_exit(Vec::new(), payload, EXIT_SUCCESS));
            }
            let lines = vec![
                format!(
                    "policy_version={} contract_version={} sha256={}",
                    runtime.policy.policy.policy_version,
                    runtime.policy.policy.contract_version,
                    runtime.policy.sha256
                ),
                format!(
                    "marketing_intake_certification={}",
                    runtime.policy.policy.marketing_intake.certification_status
                ),
            ];
            Ok(CommandResult::ok(lines, payload))
        }
        AssistantCmd::Answer {
            site,
            question,
            locale,
            json,
        } => {
            let tokio = tokio_blocking();
            let rendered = tokio.block_on(async {
                // Session creation binds the answer to the site and the
                // site's active config version; forged/unknown hosts and
                // sessions are rejected before any skill runs.
                let (session, _replayed) = runtime
                    .orchestrator
                    .website
                    .create_assistant_session(
                        crate::gateway::website_engine::CreateAssistantSessionArgs {
                            site_uuid: site.clone(),
                            token: question_session_token(question),
                        },
                    )
                    .await?;
                let session_row = session.as_ref().ok_or_else(|| {
                    WmsError::Transport("no assistant session returned".to_string())
                })?;
                let session_uuid = session_row.session_uuid.clone().ok_or_else(|| {
                    WmsError::Transport("session row missing identity".to_string())
                })?;
                let config_uuid = session_row
                    .config_version_uuid
                    .clone()
                    .unwrap_or_else(|| "config-version-offline-1".to_string());
                let result = knowledge_answer::knowledge_answer(
                    &runtime.policy,
                    &runtime.policy.policy.assistant,
                    &session_uuid,
                    &config_uuid,
                    locale,
                    question,
                )?;
                render_answer(&result, &session_uuid, &config_uuid, *json)
            })?;
            Ok(rendered)
        }
    }
}

fn question_session_token(question: &str) -> String {
    // The bound public relay presents an opaque token; the offline CLI
    // derives a stable non-PII stand-in token for determinism.
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    use std::hash::{Hash, Hasher};
    question.hash(&mut hasher);
    format!("offline-token-{:016x}", hasher.finish())
}

fn render_answer(
    result: &knowledge_answer::KnowledgeAnswerResult,
    session_uuid: &str,
    config_uuid: &str,
    json: bool,
) -> Result<CommandResult, WmsError> {
    let payload = serde_json::json!({
        "supported": result.supported,
        "answer": result.answer,
        "citations": result.citations,
        "disclosureVersion": result.disclosure_version,
        "sessionUuid": session_uuid,
        "configVersionUuid": config_uuid,
        "toolAllowlist": result.tool_allowlist,
    });
    if json {
        return Ok(CommandResult::with_exit(Vec::new(), payload, EXIT_SUCCESS));
    }
    let mut lines = vec![format!("disclosure: {}", result.disclosure)];
    if result.supported {
        lines.push(format!("answer: {}", result.answer));
        for citation in &result.citations {
            lines.push(format!("source: {citation}"));
        }
    } else {
        lines.push(format!("answer (unsupported): {}", result.answer));
        lines.push(
            "lead collection is available; run `wms leads review` to collect contact information"
                .to_string(),
        );
    }
    lines.push(format!(
        "session={session_uuid} config={config_uuid} disclosure={}",
        result.disclosure_version
    ));
    Ok(CommandResult::ok(lines, payload))
}

// -- leads group ------------------------------------------------------------

/// A submitted review: the exact revision binding a confirmation.
struct ReviewData {
    result: LeadReviewResult,
    confirmed_payload: serde_json::Value,
}

fn build_review(
    runtime: &Runtime,
    site: &str,
    token: &str,
    consent_policy_version: &str,
    field_tokens: &[String],
) -> Result<ReviewData, WmsError> {
    let fields = parse_fields_map(field_tokens)?;
    let tokio = tokio_blocking();
    let review = tokio.block_on(async {
        let (session, _replayed) = runtime
            .orchestrator
            .website
            .create_assistant_session(crate::gateway::website_engine::CreateAssistantSessionArgs {
                site_uuid: site.to_string(),
                token: token.to_string(),
            })
            .await?;
        let session_row = session
            .as_ref()
            .ok_or_else(|| WmsError::Transport("no assistant session returned".to_string()))?;
        let session_uuid = session_row
            .session_uuid
            .clone()
            .ok_or_else(|| WmsError::Transport("session row missing identity".to_string()))?;
        let config_uuid = session_row
            .config_version_uuid
            .clone()
            .unwrap_or_else(|| "config-version-offline-1".to_string());
        let result = lead_review::review(
            &runtime.policy,
            site,
            &session_uuid,
            &config_uuid,
            consent_policy_version,
            &fields,
            "disclosure:en",
        )?;
        // The exact confirmed field revision: canonicalized JSON of the
        // field map (engine fingerprints the same content server-side).
        let confirmed_payload = serde_json::to_value(&fields).expect("fields json");
        Ok(ReviewData {
            result,
            confirmed_payload,
        })
    })?;
    Ok(review)
}

fn render_review(
    review: &ReviewData,
    consent_policy_version: &str,
    json: bool,
) -> Result<CommandResult, WmsError> {
    let result = &review.result;
    let payload = serde_json::json!({
        "fields": result.field_names,
        "contactPurpose": result.contact_purpose,
        "consentPolicyVersion": consent_policy_version,
        "confirmationDigest": result.confirmation_digest,
        "confirmationRequired": true,
        "sessionUuid": result.session_uuid,
        "configVersionUuid": result.config_version_uuid,
        "disclosureVersion": result.disclosure_version,
    });
    if json {
        return Ok(CommandResult::with_exit(Vec::new(), payload, EXIT_SUCCESS));
    }
    let lines = vec![
        format!("contact_purpose: {}", result.contact_purpose),
        format!(
            "fields (names only; values are never rendered): {}",
            result.field_names.join(", ")
        ),
        format!("consent_policy_version: {consent_policy_version}"),
        format!("disclosure_version: {}", result.disclosure_version),
        format!(
            "explicit confirmation required; submit with --apply --confirm {}",
            result.confirmation_digest
        ),
    ];
    Ok(CommandResult::ok(lines, payload))
}

fn render_submit_outcome(
    outcome: &LeadSubmitOutcome,
    json: bool,
) -> Result<CommandResult, WmsError> {
    let handoff = outcome.handoff.as_ref();
    let recovery_state = handoff
        .and_then(|row| row.recovery_state.as_deref())
        .unwrap_or("unknown");
    let handoff_uuid = handoff
        .and_then(|row| row.handoff_uuid.clone())
        .unwrap_or_default();
    let exit = match &outcome.final_outcome {
        FinalOutcome::Received { .. } => EXIT_SUCCESS,
        FinalOutcome::PendingReconciliation => EXIT_PENDING_RECONCILIATION,
        FinalOutcome::Failed { .. } => EXIT_FAILURE,
    };
    let payload = serde_json::json!({
        "recoveryState": recovery_state,
        "handoffUuid": handoff_uuid,
        "submissionKey": outcome.submission_key,
        "remoteReceiptReference": handoff.and_then(|row| row.remote_receipt_reference.clone()),
        "outcome": match &outcome.final_outcome {
            FinalOutcome::Received { .. } => "received",
            FinalOutcome::PendingReconciliation => "pending_reconciliation",
            FinalOutcome::Failed { .. } => "failed",
        },
    });
    if json {
        return Ok(CommandResult::with_exit(Vec::new(), payload, exit));
    }
    let mut lines = vec![
        format!("handoff={handoff_uuid} state={recovery_state}"),
        format!(
            "submission_key={} (stable across retries and reconciliation)",
            outcome.submission_key
        ),
    ];
    match &outcome.final_outcome {
        FinalOutcome::Received { .. } => {
            lines.push("received: durable receipt confirmed in the Marketing Engine".to_string());
            if let Some(reference) = handoff.and_then(|row| row.remote_receipt_reference.clone()) {
                lines.push(format!("receipt_reference: {reference}"));
            }
        }
        FinalOutcome::PendingReconciliation => {
            lines.push(
                "pending reconciliation: the submit outcome is unknown; do NOT resubmit. \
                 Run `wms leads reconcile` against the same submission key"
                    .to_string(),
            );
        }
        FinalOutcome::Failed { message } => {
            lines.push(format!(
                "failed: definite rejection ({message}); ask the visitor to review and resubmit"
            ));
        }
    }
    Ok(CommandResult::with_exit(lines, payload, exit))
}

fn run_leads(runtime: &Runtime, cmd: &LeadsCmd) -> Result<CommandResult, WmsError> {
    match cmd {
        LeadsCmd::Review {
            site,
            token,
            consent_policy_version,
            fields,
            json,
        } => {
            let review = build_review(runtime, site, token, consent_policy_version, fields)?;
            render_review(&review, consent_policy_version, *json)
        }
        LeadsCmd::Submit {
            site,
            token,
            consent_policy_version,
            fields,
            confirm,
            apply,
            submission_key,
            json,
        } => {
            let review = build_review(runtime, site, token, consent_policy_version, fields)?;
            if let Some(claim) = confirm {
                if *claim != review.result.confirmation_digest {
                    return Err(WmsError::StaleConfirmation);
                }
            } else if *apply {
                return Err(WmsError::InvalidInput(
                    "explicit confirmation required: run `wms leads review` and pass --apply --confirm <digest>"
                        .to_string(),
                ));
            }
            if !*apply {
                return render_submit_preview(&review, consent_policy_version, *json);
            }
            match confirm {
                Some(_) => {}
                None => return Err(WmsError::StaleConfirmation),
            }
            let token_owned = token.clone();
            let consent_owned = consent_policy_version.clone();
            let key = submission_key
                .clone()
                .unwrap_or_else(crate::assistant::lead_submit::mint_submission_key);
            let orchestrator = &runtime.orchestrator;
            let tokio = tokio_blocking();
            let outcome = tokio.block_on(async {
                orchestrator
                    .submit(
                        &token_owned,
                        &consent_owned,
                        &review.confirmed_payload,
                        &key,
                    )
                    .await
            })?;
            // Offline-harness scenario: after a lost submit response,
            // reconcile the SAME key in the same process (in-memory
            // engines are per-process). Live intake never reads this.
            let scenario = std::env::var("WMS_OFFLINE_SCENARIO").as_deref()
                == Ok("reconcile-after-lost-response");
            let outcome = match (&outcome.final_outcome, scenario) {
                (FinalOutcome::PendingReconciliation, true) => {
                    let handoff_uuid = outcome
                        .handoff
                        .as_ref()
                        .and_then(|row| row.handoff_uuid.clone())
                        .ok_or_else(|| {
                            WmsError::Transport("pending handoff without an identity".to_string())
                        })?;
                    let reconciled = tokio.block_on(async {
                        orchestrator
                            .reconcile(&handoff_uuid, ReconcileMode::Auto, None)
                            .await
                    })?;
                    println!(
                        "reconcile handoff={} resolved={:?}",
                        handoff_uuid,
                        match &reconciled.resolved {
                            ReconciledState::Received { .. } => "received",
                            ReconciledState::StillPending => "pending_reconciliation",
                            ReconciledState::Failed { .. } => "failed",
                        }
                    );
                    match reconciled.resolved {
                        ReconciledState::Received { receipt_reference } => LeadSubmitOutcome {
                            final_outcome: FinalOutcome::Received { receipt_reference },
                            handoff: reconciled.handoff,
                            submission_key: outcome.submission_key.clone(),
                        },
                        ReconciledState::Failed { reason } => LeadSubmitOutcome {
                            final_outcome: FinalOutcome::Failed { message: reason },
                            handoff: reconciled.handoff,
                            submission_key: outcome.submission_key.clone(),
                        },
                        ReconciledState::StillPending => outcome,
                    }
                }
                _ => outcome,
            };
            render_submit_outcome(&outcome, *json)
        }
        LeadsCmd::Reconcile {
            handoff_uuid,
            receipt_found,
            receipt_reference,
            json,
        } => {
            let mode = ReconcileMode::parse(receipt_found)?;
            let orchestrator = &runtime.orchestrator;
            let uuid = handoff_uuid.clone();
            let override_reference = receipt_reference.clone();
            let tokio = tokio_blocking();
            let outcome = tokio.block_on(async {
                orchestrator
                    .reconcile(&uuid, mode, override_reference)
                    .await
            })?;
            render_reconcile_outcome(&outcome, *json)
        }
        LeadsCmd::Get { handoff_uuid, json } => {
            let orchestrator = &runtime.orchestrator;
            let uuid = handoff_uuid.clone();
            let tokio = tokio_blocking();
            let row = tokio.block_on(async {
                orchestrator
                    .website
                    .lead_handoff(crate::gateway::website_engine::LeadHandoffQueryArgs {
                        handoff_uuid: uuid.clone(),
                    })
                    .await
            })?;
            let payload = serde_json::to_value(&row)
                .map_err(|error| WmsError::InvalidInput(error.to_string()))?;
            if *json {
                return Ok(CommandResult::with_exit(Vec::new(), payload, EXIT_SUCCESS));
            }
            match &row {
                Some(handoff) => {
                    let lines = vec![
                        format!(
                            "handoff={:?}",
                            handoff.handoff_uuid.as_deref().unwrap_or("-")
                        ),
                        format!(
                            "submission_key={:?}",
                            handoff.submission_key.as_deref().unwrap_or("-")
                        ),
                        format!(
                            "state={:?}",
                            handoff.recovery_state.as_deref().unwrap_or("-")
                        ),
                        format!(
                            "remote_receipt_reference={:?}",
                            handoff.remote_receipt_reference.as_deref().unwrap_or("-")
                        ),
                    ];
                    Ok(CommandResult::ok(lines, payload))
                }
                None => Err(WmsError::InvalidInput(format!(
                    "handoff {handoff_uuid:?} does not exist"
                ))),
            }
        }
    }
}

fn render_submit_preview(
    review: &ReviewData,
    consent_policy_version: &str,
    json: bool,
) -> Result<CommandResult, WmsError> {
    let result = &review.result;
    let payload = serde_json::json!({
        "mode": "preview",
        "writes": [
            "prepareLeadHandoff (mints-or-reuses the stable submission key)",
            "recordLeadHandoffOutcome:submitting",
            "certified local-only intake with the SAME key",
            "recordLeadHandoffOutcome:received|pending_reconciliation|failed",
        ],
        "fields": result.field_names,
        "contactPurpose": result.contact_purpose,
        "consentPolicyVersion": consent_policy_version,
        "confirmationDigest": result.confirmation_digest,
    });
    if json {
        return Ok(CommandResult::with_exit(Vec::new(), payload, EXIT_SUCCESS));
    }
    let lines = vec![
        "preview (no writes performed): pass --apply --confirm <digest> to run".to_string(),
        format!("fields (names only): {}", result.field_names.join(", ")),
        format!("contact_purpose: {}", result.contact_purpose),
        format!("confirmation_digest={}", result.confirmation_digest),
    ];
    Ok(CommandResult::ok(lines, payload))
}

fn render_reconcile_outcome(
    outcome: &LeadReconcileOutcome,
    json: bool,
) -> Result<CommandResult, WmsError> {
    let handoff = outcome.handoff.as_ref();
    let recovery_state = handoff
        .and_then(|row| row.recovery_state.as_deref())
        .unwrap_or("PendingReconciliation");
    let handoff_uuid = handoff
        .and_then(|row| row.handoff_uuid.clone())
        .unwrap_or_default();
    let (exit, resolved, status_line) = match &outcome.resolved {
        ReconciledState::Received { .. } => (
            EXIT_SUCCESS,
            "received",
            "received: the committed receipt resolved against the original key",
        ),
        ReconciledState::StillPending => (
            EXIT_PENDING_RECONCILIATION,
            "pending_reconciliation",
            "pending: no committed receipt and no absence this round; the write stays pending and the key is unchanged",
        ),
        ReconciledState::Failed { .. } => (
            EXIT_FAILURE,
            "failed",
            "failed: absence established; ask the visitor to review and resubmit",
        ),
    };
    let payload = serde_json::json!({
        "recoveryState": recovery_state,
        "handoffUuid": handoff_uuid,
        "resolved": resolved,
        "remoteReceiptReference": handoff.and_then(|row| row.remote_receipt_reference.clone()),
    });
    if json {
        return Ok(CommandResult::with_exit(Vec::new(), payload, exit));
    }
    let lines = vec![
        format!("handoff={handoff_uuid} state={recovery_state}"),
        status_line.to_string(),
    ];
    Ok(CommandResult::with_exit(lines, payload, exit))
}
