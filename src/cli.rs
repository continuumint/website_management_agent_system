//! `wms` CLI: assistant, leads, content and release groups with
//! preview/apply semantics, `--json` output, and the frozen exit-code
//! contract.
//!
//! Commands (kickoff §3; skills `.agents/skills/**`): `wms assistant
//! answer|config`, `wms leads review|submit|reconcile|get`,
//! `wms content import|propose|version|request-review|amend`, and
//! `wms release build-preflight|freeze|begin|renew|complete|observe|reconcile`.
//! Contact values are never rendered; `leads review` shows field names
//! plus purpose only.
//!
//! Preview/apply: every write command defaults to preview (renders
//! the exact requests it WOULD make and validates input locally with
//! NO engine call or persisted state change); `--apply` executes.
//! Fence tokens: `release begin` persists the plaintext token to the
//! local state file `<state-dir>/fence-tokens.json` (default
//! state dir `.wms-state`, `--state-dir` to override; mode 0600 on
//! unix). The token is read back for renew/complete/observe or passed
//! explicitly via `--fence-token`; it is never rendered in output,
//! payloads, or logs. Exit codes flow through `exit_codes.rs`
//! (success 0, contract/policy failure 1, unknown-outcome complete or
//! a parked run 4).

use std::collections::BTreeMap;
use std::sync::Arc;

use clap::Parser;

use crate::config::{VerifiedPolicy, load_policy_bytes};
use crate::exit_codes::{EXIT_FAILURE, EXIT_PENDING_RECONCILIATION, EXIT_SUCCESS, WmsError};
use crate::simulated::{SimFaults, SimulatedEngines, SIM_TENANT_SECRET};

use crate::assistant::{
    AssistantOrchestrator, knowledge_answer,
    lead_reconcile::{LeadReconcileOutcome, ReconcileMode, ReconciledState},
    lead_review::{self, LeadReviewResult},
    lead_submit::{FinalOutcome, LeadSubmitOutcome},
};
use crate::content::ContentRuntime;
use crate::locales::LocalesRuntime;
use crate::monitoring::{self, MonitoringRuntime, ScheduleState};
use crate::performance::PerformanceRuntime;
use crate::social::SocialRuntime;
use crate::gateway::Transport;
use crate::gateway::website_engine::{ArtifactListArgs, PutTranslationPolicyVersionArgs};
use crate::release::{phase_of, DeployRunPhase, ReleaseRuntime};
use crate::gateway::website_engine::TranslationPolicyVersion;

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
    /// Agent content surface (E-05): shadow import, draft proposal,
    /// immutable version snapshot, review request. The human decision
    /// is made in the workbench and is NOT on this surface.
    Content {
        #[command(subcommand)]
        cmd: ContentCmd,
    },
    /// Agent release surface (E-06): manifest freeze and fenced
    /// deploys. The human approve decision stays on the decision
    /// surface.
    Release {
        #[command(subcommand)]
        cmd: ReleaseCmd,
    },
    /// Agent performance surface (contract v0.6): GEO observations,
    /// insights and enhancement drafts. Authoring only: acceptance is
    /// human-only and provisioning is never on this surface.
    Performance {
        #[command(subcommand)]
        cmd: PerformanceCmd,
    },
    /// Agent social surface (contract v0.7, E-09): drafts, frozen
    /// versions, fenced per-destination publications, observations
    /// and reconciliation. Account linking is person-only and never
    /// on this surface; a publication begins only against the
    /// engine-recorded human decision.
    Social {
        #[command(subcommand)]
        cmd: SocialCmd,
    },
    /// Agent locales surface (contract v0.5, A-06): translation
    /// policy versions, deterministic artifact generation with
    /// provenance, and read-only cutover preflight. Generation is
    /// replayable; cutover never auto-publishes.
    Locales {
        #[command(subcommand)]
        cmd: LocalesCmd,
    },
    /// Agent monitoring surface (plan §7, A-07): paused-by-default
    /// schedules with evidence-only checks and sweeps. A run of a
    /// schedule not enabled for this session refuses (exit 1);
    /// enabling records the explicit operator action in
    /// `<state-dir>/monitoring-schedules.json` (a separate state
    /// file, like the fence-token file). Runs are data-only: they
    /// record findings and review pointers, never a publish, a
    /// completion, or a retry.
    Monitoring {
        #[command(subcommand)]
        cmd: MonitoringCmd,
    },
}

/// The scheduling alias spelling accepted alongside the full
/// registered id.
pub fn schedule_id_from_spelling(spelling: &str) -> Result<&'static str, WmsError> {
    match spelling.trim() {
        "freshness" | "freshness-check" => Ok(monitoring::FRESHNESS_CHECK),
        "stale" | "stale-source-check" => Ok(monitoring::STALE_SOURCE_CHECK),
        "sweep" | "recovery-sweep" => Ok(monitoring::RECOVERY_SWEEP),
        other => Err(WmsError::InvalidInput(format!(
            "unknown schedule {other:?}; expected freshness|stale|sweep or the registered id"
        ))),
    }
}

/// Agent monitoring commands (plan §7, A-07). Every schedule starts
/// PAUSED; `enable`/`disable` record the explicit operator action,
/// `run` is guarded and data-only.
#[derive(Debug, Parser)]
pub enum MonitoringCmd {
    /// List registered schedules with their current state.
    Schedules {
        #[arg(long = "state-dir", default_value = DEFAULT_STATE_DIR)]
        state_dir: String,
        #[arg(long)]
        json: bool,
    },
    /// Enable one schedule for this session (explicit operator
    /// action, recorded to the monitoring state file).
    Enable {
        #[arg(long)]
        schedule: String,
        #[arg(long = "state-dir", default_value = DEFAULT_STATE_DIR)]
        state_dir: String,
        #[arg(long)]
        json: bool,
    },
    /// Disable one schedule (back to the paused default).
    Disable {
        #[arg(long)]
        schedule: String,
        #[arg(long = "state-dir", default_value = DEFAULT_STATE_DIR)]
        state_dir: String,
        #[arg(long)]
        json: bool,
    },
    /// Run one schedule (freshness|stale|sweep). Refuses (exit 1)
    /// unless the schedule is enabled for this session; an enabled
    /// run derives its findings from recorded engine rows only.
    Run {
        #[arg(long)]
        schedule: String,
        /// Site scope; monitoring lists cover the partition when
        /// omitted.
        #[arg(long)]
        site: Option<String>,
        /// Staleness threshold in hours for `stale`; without it the
        /// report records `not configured` (never a silent default).
        #[arg(long = "stale-after-hours")]
        stale_after_hours: Option<i64>,
        #[arg(long = "state-dir", default_value = DEFAULT_STATE_DIR)]
        state_dir: String,
        #[arg(long)]
        json: bool,
    },
}

/// Every content write defaults to preview (renders the exact
/// requests it WOULD make, validates input locally, no engine call);
/// `--apply` executes.
#[derive(Debug, Parser)]
pub enum ContentCmd {
    /// Land one pinned-commit shadow content batch (repeatable).
    Import {
        #[arg(long)]
        site: String,
        /// Repeating the same `--pinned-commit --source-hash` replays
        /// the stored batch with `replayed = true`.
        #[arg(long)]
        pinned_commit: String,
        #[arg(long)]
        source_hash: String,
        #[arg(long)]
        source_ref: Option<String>,
        #[arg(long, default_value = "git")]
        source_type: String,
        /// JSON file holding the document array (each entry needs a
        /// slug).
        #[arg(long)]
        documents: String,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
    },
    /// Propose or revise one document draft.
    Propose {
        #[arg(long)]
        site: String,
        #[arg(long)]
        collection: String,
        #[arg(long)]
        slug: String,
        #[arg(long)]
        title: String,
        #[arg(long = "document-uuid")]
        document_uuid: Option<String>,
        /// Revising an existing draft is revision-checked; a stale
        /// value is STALE_SUBJECT.
        #[arg(long)]
        expected_revision: Option<i64>,
        #[arg(long, default_value = "en")]
        locale: String,
        #[arg(long = "document-type", default_value = "page")]
        document_type: String,
        /// Draft content JSON: inline JSON, or `@file.json`.
        #[arg(long)]
        content: String,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
    },
    /// Snapshot one document's locale draft as an immutable content
    /// version (hash-keyed: a retry replays instead of duplicating).
    Version {
        #[arg(long)]
        document: String,
        #[arg(long, default_value = "en")]
        locale: String,
        #[arg(long, default_value = "manual")]
        source_type: String,
        #[arg(long, default_value = "agent")]
        source_ref: String,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
    },
    /// Ask a human to review one content version. Any principal may
    /// request; only a person in the workbench may decide.
    RequestReview {
        #[arg(long)]
        subject: String,
        #[arg(long = "subject-type", default_value = "content_version")]
        subject_type: String,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
    },
    /// One amend flow: propose the draft, snapshot the version, and
    /// request human review of that exact version hash.
    Amend {
        #[arg(long)]
        site: String,
        #[arg(long)]
        collection: String,
        #[arg(long)]
        slug: String,
        #[arg(long)]
        title: String,
        #[arg(long = "document-uuid")]
        document_uuid: Option<String>,
        #[arg(long)]
        expected_revision: Option<i64>,
        #[arg(long, default_value = "en")]
        locale: String,
        #[arg(long = "document-type", default_value = "page")]
        document_type: String,
        /// Draft content JSON: inline JSON, or `@file.json`.
        #[arg(long)]
        content: String,
        #[arg(long)]
        version_source_type: Option<String>,
        #[arg(long)]
        version_source_ref: Option<String>,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
    },
}

/// Agent performance surface (contract v0.6): GEO observations,
/// content insights and enhancement drafts. Every write defaults to
/// preview; `--apply` executes. No command accepts a proposal and none
/// performs provisioning: acceptance is human-only and provisioning is
/// person-only.
#[derive(Debug, Parser)]
pub enum PerformanceCmd {
    /// Record one GEO citation observation (`recordGeoObservation`).
    /// The status is persisted exactly; an identical call replays.
    Observe {
        #[arg(long)]
        site: String,
        #[arg(long = "query-cohort")]
        query_cohort: String,
        /// Persisted exactly: cited | not-observed | unavailable |
        /// not-checked (unavailability is never converted to a score).
        #[arg(long)]
        status: String,
        /// Comma-separated citation refs (optional provenance).
        #[arg(long = "citation-refs", default_value = "")]
        citation_refs: String,
        #[arg(long)]
        locale: Option<String>,
        #[arg(long)]
        surface: Option<String>,
        /// ISO-8601 timestamp for the observation.
        #[arg(long = "observed-at")]
        observed_at: Option<String>,
        /// Evidence notes JSON: inline JSON, or `@file.json`.
        #[arg(long = "evidence-notes")]
        evidence_notes: Option<String>,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
    },
    /// Author a content insight over recorded evidence
    /// (`createContentInsight`). Windows and confounder notes are
    /// stored verbatim; the hypothesis is stored as given, never
    /// rewritten into a causal claim.
    Insight {
        #[arg(long)]
        site: String,
        #[arg(long)]
        hypothesis: String,
        /// Comma-separated geo observation uuids (must be recorded).
        #[arg(long = "observation-uuids")]
        observation_uuids: String,
        /// Comma-separated metrics snapshot uuids.
        #[arg(long = "metrics-snapshot-uuids")]
        metrics_snapshot_uuids: String,
        #[arg(long = "baseline-window-start")]
        baseline_window_start: Option<String>,
        #[arg(long = "baseline-window-end")]
        baseline_window_end: Option<String>,
        #[arg(long = "comparison-window-start")]
        comparison_window_start: Option<String>,
        #[arg(long = "comparison-window-end")]
        comparison_window_end: Option<String>,
        /// The baseline content version binding, if the evidence has one.
        #[arg(long = "baseline-version")]
        baseline_version: Option<String>,
        /// Confounder notes JSON: inline JSON, or `@file.json`.
        #[arg(long = "confounder-notes")]
        confounder_notes: Option<String>,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
    },
    /// Author an evidence-bound enhancement draft
    /// (`createEnhancementProposal`). The draft stays `proposed` and
    /// is routed to human review; no command accepts it.
    Propose {
        #[arg(long)]
        site: String,
        #[arg(long)]
        insight: String,
        #[arg(long = "baseline-version")]
        baseline_version: String,
        /// Proposed text: inline string, or `@file.txt`.
        #[arg(long = "proposed-text")]
        proposed_text: String,
        /// Optional target version; the proposal binds it exactly.
        #[arg(long = "target-version")]
        target_version: Option<String>,
        /// Limitations JSON: inline JSON, or `@file.json`.
        #[arg(long)]
        limitations: Option<String>,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
    },
}
/// Agent social surface (contract v0.7, E-09). Every write defaults
/// to preview; `--apply` executes. The publication fence token
/// persists to `<state-dir>/fence-tokens.json` and is never rendered.
/// `social begin` never fabricates the human decision (the engine
/// gates it); `social reconcile` never resolves a not-found claim.
#[derive(Debug, Parser)]
pub enum SocialCmd {
    /// Author one draft (`createSocialPostDraft`).
    Draft {
        #[arg(long)]
        site: String,
        #[arg(long)]
        platform: String,
        /// Inline text or an `@file` path.
        #[arg(long)]
        body: String,
        #[arg(long, default_value = "")]
        media_refs: String,
        /// JSON file or inline object holding the link metadata.
        #[arg(long)]
        link_metadata: Option<String>,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
    },
    /// Freeze one draft into an immutable version
    /// (`freezeSocialPostVersion`); the frozen post hash is what the
    /// human decision binds. A stale `--expected-draft-revision` is
    /// STALE_SUBJECT (a draft edit changed the subject).
    Freeze {
        #[arg(long)]
        draft: String,
        #[arg(long)]
        expected_draft_revision: Option<i64>,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
    },
    /// Claim the fenced per-destination publication
    /// (`beginSocialPublication`). The engine requires the recorded
    /// human decision bound to the exact post hash AND this
    /// destination; the CLI never fabricates one. The plaintext fence
    /// token ships once and persists to the state file.
    Begin {
        #[arg(long)]
        version: String,
        #[arg(long)]
        post_hash: String,
        #[arg(long)]
        destination: String,
        #[arg(long = "state-dir", default_value = DEFAULT_STATE_DIR)]
        state_dir: String,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
    },
    /// Record one fenced provider outcome
    /// (`recordSocialPublicationObservation`). posted requires a
    /// durable provider ref; unknown parks the publication (never an
    /// auto-failure) and requires reconciliation afterwards.
    Observe {
        #[arg(long)]
        publication: String,
        #[arg(long = "fence-token")]
        fence: Option<String>,
        #[arg(long = "state-dir", default_value = DEFAULT_STATE_DIR)]
        state_dir: String,
        /// posted | failed | unknown.
        #[arg(long)]
        result: String,
        #[arg(long = "provider-refs", default_value = "")]
        provider_refs: String,
        /// JSON object or `@file` with what the provider returned.
        #[arg(long)]
        observation: String,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
    },
    /// Reconcile a parked publication (`reconcileSocialPublication`).
    /// posted resolves; not-found and still-ambiguous record the
    /// finding as evidence and KEEP the publication pending (exit 4
    /// shows the parked run).
    Reconcile {
        #[arg(long)]
        publication: String,
        #[arg(long = "fence-token")]
        fence: Option<String>,
        #[arg(long = "state-dir", default_value = DEFAULT_STATE_DIR)]
        state_dir: String,
        /// posted | not-found | still-ambiguous.
        #[arg(long)]
        finding: String,
        #[arg(long = "provider-refs", default_value = "")]
        provider_refs: String,
        #[arg(long)]
        evidence: Option<String>,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
    },
}

/// Agent locales surface (contract v0.5, A-06). Default is preview;
/// `--apply` executes. Cutover preflight is read-only and NEVER
/// publishes: cutover is a human-reviewed release decision.
#[derive(Debug, Parser)]
pub enum LocalesCmd {
    /// Translation policy versions: the compare-and-set pointer every
    /// other locales command reads. `put` is preview by default and
    /// `--apply` executes.
    Policy {
        #[command(subcommand)]
        action: LocalesPolicyAction,
    },
    /// Generated artifacts: deterministically derived from the policy
    /// plus the recorded content versions, published with provenance.
    /// `generate` is preview by default; the engine dedupes by content
    /// hash, so re-running replays.
    Artifact {
        #[command(subcommand)]
        action: LocalesArtifactAction,
    },
    /// Cutover preflight: report required-locale coverage of the
    /// current content versions as data. Read-only; the report never
    /// publishes or promotes anything. Exit 0 when covered, 1 when
    /// a required locale is missing (the gaps are in `--json`).
    Preflight {
        #[arg(long)]
        site: String,
        #[arg(long)]
        json: bool,
    },
}

/// Locales policy actions (compare-and-set pointer surface).
#[derive(Debug, Parser)]
pub enum LocalesPolicyAction {
    /// Show the site's current translation policy with the
    /// engine-computed locale counts.
    Get {
        #[arg(long)]
        site: String,
        #[arg(long)]
        json: bool,
    },
    /// Supersede the translation policy (compare-and-set on the
    /// current pointer's revision; a stale `--expected-revision` is
    /// rejected by the engine). Default preview; `--apply` executes.
    Put {
        #[arg(long)]
        site: String,
        #[arg(long = "required")]
        required: String,
        #[arg(long = "optional", default_value = "")]
        optional: String,
        #[arg(long = "stale-after-hours")]
        stale_after_hours: Option<i64>,
        #[arg(long = "expected-revision")]
        expected_revision: Option<i64>,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
    },
}

/// Locales artifact actions (deterministic generation + provenance).
#[derive(Debug, Parser)]
pub enum LocalesArtifactAction {
    /// Generate the sitemap / llms_txt / hreflang_map drafts and
    /// publish them with provenance (`putArtifact`).
    Generate {
        #[arg(long)]
        site: String,
        #[arg(long = "origin")]
        origin: String,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
    },
    /// List generated artifacts (site/kind filters, paged).
    List {
        #[arg(long)]
        site: Option<String>,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

/// Every release write defaults to preview; `--apply` executes. The
/// plaintext fence token persists to `<state-dir>/fence-tokens.json`
/// and is never rendered.
#[derive(Debug, Parser)]
pub enum ReleaseCmd {
    /// Validate release item bindings locally and show the manifest
    /// hash an identical freeze would produce (no engine call).
    BuildPreflight {
        #[arg(long)]
        site: String,
        #[arg(long)]
        target: String,
        #[arg(long)]
        title: String,
        /// One release item per flag:
        /// `<version-uuid>:<64-hex-content-hash>:<version-number>`.
        #[arg(long = "item")]
        items: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Freeze the release manifest: a PROPOSAL awaiting a human
    /// approve decision on the exact manifest hash.
    Freeze {
        #[arg(long)]
        site: String,
        #[arg(long)]
        target: String,
        #[arg(long)]
        title: String,
        #[arg(long = "item")]
        items: Vec<String>,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
    },
    /// Claim the fenced deploy run on the approved manifest hash. The
    /// plaintext fence token ships once and persists to the state file.
    Begin {
        #[arg(long)]
        manifest: String,
        #[arg(long = "manifest-hash")]
        manifest_hash: String,
        #[arg(long = "state-dir", default_value = DEFAULT_STATE_DIR)]
        state_dir: String,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
    },
    /// Renew the deploy lease on the claimed run.
    Renew {
        #[arg(long)]
        run: String,
        #[arg(long = "state-dir", default_value = DEFAULT_STATE_DIR)]
        state_dir: String,
        /// Explicit token override; otherwise read from the state file.
        #[arg(long = "fence-token")]
        fence: Option<String>,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
    },
    /// Complete the deploy run. Outcome `unknown` parks the run in
    /// `pending_reconciliation` (exit 4); reconciliation is separate
    /// work via `release reconcile`, never a blind retry.
    Complete {
        #[arg(long)]
        run: String,
        /// One of `completed|failed|unknown`.
        #[arg(long)]
        outcome: String,
        /// Optional evidence JSON: inline JSON, or `@file.json`.
        #[arg(long)]
        evidence: Option<String>,
        #[arg(long = "state-dir", default_value = DEFAULT_STATE_DIR)]
        state_dir: String,
        #[arg(long = "fence-token")]
        fence: Option<String>,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
    },
    /// Append one HMAC-signed provider observation to the claimed run.
    Observe {
        #[arg(long)]
        run: String,
        /// Observation JSON: inline JSON, or `@file.json`.
        #[arg(long)]
        observation: String,
        #[arg(long = "state-dir", default_value = DEFAULT_STATE_DIR)]
        state_dir: String,
        #[arg(long = "fence-token")]
        fence: Option<String>,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
    },
    /// Read the reconcile state: re-read the runs for the manifest and
    /// phase each one. A parked run is shown AS PARKED (exit 4);
    /// nothing is retried here.
    Reconcile {
        #[arg(long)]
        manifest: String,
        #[arg(long)]
        json: bool,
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

/// The resolved runtime: verified policy plus the wired orchestrator
/// and the content/release runtimes.
pub struct Runtime {
    pub policy: VerifiedPolicy,
    pub orchestrator: AssistantOrchestrator,
    /// The content runtime over the same transport.
    pub content: ContentRuntime,
    /// The release runtime over the same transport (offline tenant
    /// HMAC secret; live transport refuses before this is used).
    pub release: ReleaseRuntime,
    /// The performance runtime over the same transport.
    pub performance: PerformanceRuntime,
    /// The social runtime over the same transport (contract v0.7).
    pub social: SocialRuntime,
    /// The locales runtime over the same transport (contract v0.5).
    pub locales: LocalesRuntime,
    /// The offline engines when `--transport offline` (demo/test
    /// introspection); `None` for other transports.
    pub offline: Option<Arc<SimulatedEngines>>,
}

/// One runtime over caller-held offline engines (multi-step CLI test
/// harness entry; the engines are per-process, never networked).
fn runtime_from_engines(policy: VerifiedPolicy, engines: Arc<SimulatedEngines>) -> Runtime {
    let orchestrator = AssistantOrchestrator::new(engines.clone() as Arc<dyn Transport>, policy.clone())
        .with_offline_marketing_contract();
    let content = ContentRuntime::new(orchestrator.website.clone());
    let release = ReleaseRuntime::new(orchestrator.website.clone(), SIM_TENANT_SECRET.to_vec());
    let performance = PerformanceRuntime::new(orchestrator.website.clone());
    let social = SocialRuntime::new(orchestrator.website.clone(), SIM_TENANT_SECRET.to_vec());
    let locales = LocalesRuntime::new(orchestrator.website.clone());
    Runtime {
        policy,
        orchestrator,
        content,
        release,
        performance,
        social,
        locales,
        offline: Some(engines),
    }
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
                    expire_leases: names.contains(&"expire_leases"),
                    fail_outcome_writes: names.contains(&"fail_outcome_writes"),
                    fail_outcome_writes_after_intake: names
                        .contains(&"fail_outcome_writes_after_intake"),
                });
            }
            Ok(runtime_from_engines(policy, engines))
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
        Command::Content { cmd } => run_content(&runtime, cmd),
        Command::Release { cmd } => run_release(&runtime, cmd),
        Command::Performance { cmd } => run_performance(&runtime, cmd),
        Command::Social { cmd } => run_social(&runtime, cmd),
        Command::Locales { cmd } => run_locales(&runtime, cmd),
        Command::Monitoring { cmd } => run_monitoring(&runtime, cmd),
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

/// Run one argv slice against a SHARED offline engine set (test
/// harness entry so multi-step CLI flows share per-process state).
pub fn run_args_with(
    engines: &Arc<SimulatedEngines>,
    args: &[&str],
) -> Result<CommandResult, WmsError> {
    let argv = std::iter::once("wms".to_string())
        .chain(args.iter().map(|arg| arg.to_string()))
        .collect::<Vec<_>>();
    let cli =
        Cli::try_parse_from(argv).map_err(|error| WmsError::InvalidInput(error.to_string()))?;
    let policy = load_policy(&cli)?;
    run_parsed_without_runtime(Ok(cli), policy, engines.clone())
}

fn run_parsed_without_runtime(
    cli: Result<Cli, WmsError>,
    policy: VerifiedPolicy,
    engines: Arc<SimulatedEngines>,
) -> Result<CommandResult, WmsError> {
    let cli = cli?;
    let runtime = runtime_from_engines(policy, engines);
    match &cli.command {
        Command::Assistant { cmd } => run_assistant(&runtime, cmd),
        Command::Leads { cmd } => run_leads(&runtime, cmd),
        Command::Content { cmd } => run_content(&runtime, cmd),
        Command::Release { cmd } => run_release(&runtime, cmd),
        Command::Performance { cmd } => run_performance(&runtime, cmd),
        Command::Social { cmd } => run_social(&runtime, cmd),
        Command::Locales { cmd } => run_locales(&runtime, cmd),
        Command::Monitoring { cmd } => run_monitoring(&runtime, cmd),
    }
}

// -- locales group -----------------------------------------------------------

fn run_locales(
    runtime: &Runtime,
    cmd: &LocalesCmd,
) -> Result<CommandResult, WmsError> {
    match cmd {
        LocalesCmd::Policy { action } => run_locales_policy(runtime, action),
        LocalesCmd::Artifact { action } => run_locales_artifact(runtime, action),
        LocalesCmd::Preflight { site, json } => run_locales_preflight(runtime, site, *json),
    }
}

fn run_locales_policy(
    runtime: &Runtime,
    action: &LocalesPolicyAction,
) -> Result<CommandResult, WmsError> {
    match action {
        LocalesPolicyAction::Get { site, json } => {
            let tokio = tokio_blocking();
            let policy = tokio.block_on(runtime.locales.read_policy(site))?;
            let payload = serde_json::json!({ "policy": policy });
            if *json {
                return Ok(CommandResult::ok(Vec::new(), payload));
            }
            let lines = match &policy {
                Some(policy) => vec![
                    render_policy_line(policy),
                    format!(
                        "required=[{}] optional=[{}] counts={}+{} hasRequired={:?}",
                        policy.required_locales.clone().unwrap_or_default().join(","),
                        policy.optional_locales.clone().unwrap_or_default().join(","),
                        policy.required_locale_count.unwrap_or(0),
                        policy.optional_locale_count.unwrap_or(0),
                        policy.has_required_locales,
                    ),
                ],
                None => vec![format!("policy: none for site {site:?}")],
            };
            Ok(CommandResult::ok(lines, payload))
        }
        LocalesPolicyAction::Put { site, required, optional, stale_after_hours, expected_revision, apply, json } => {
            let required = split_csv_list(required, "--required")?;
            if required.is_empty() {
                return Err(WmsError::InvalidInput(
                    "a translation policy needs at least one required locale".to_string(),
                ));
            }
            let optional = split_csv_list(optional, "--optional")?;
            if !*apply {
                return Ok(CommandResult::ok(
                    vec![
                        preview_header(),
                        "operation: putTranslationPolicyVersion (compare-and-set on the current pointer revision)".to_string(),
                        render_policy_plan(site, &required, &optional, *stale_after_hours, *expected_revision),
                    ],
                    serde_json::json!({
                        "mode": "preview",
                        "operation": "putTranslationPolicyVersion",
                        "siteUuid": site,
                        "requiredLocales": required,
                        "optionalLocales": optional,
                        "staleAfterHours": stale_after_hours,
                        "expectedRevision": expected_revision,
                    }),
                ));
            }
            let tokio = tokio_blocking();
            let policy = tokio.block_on(async {
                runtime
                    .locales
                    .put_policy(PutTranslationPolicyVersionArgs {
                        site_uuid: site.clone(),
                        required_locales: required.clone(),
                        optional_locales: optional.clone(),
                        stale_after_hours: *stale_after_hours,
                        expected_revision: *expected_revision,
                    })
                    .await
            })?;
            let payload = serde_json::json!({ "policy": policy });
            if *json {
                return Ok(CommandResult::ok(Vec::new(), payload));
            }
            Ok(CommandResult::ok(
                vec![render_policy_line(&policy)],
                payload,
            ))
        }
    }
}

fn run_locales_artifact(
    runtime: &Runtime,
    action: &LocalesArtifactAction,
) -> Result<CommandResult, WmsError> {
    match action {
        LocalesArtifactAction::Generate { site, origin, apply, json } => {
            if origin.trim().is_empty() {
                return Err(WmsError::InvalidInput("--origin must be non-empty".to_string()));
            }
            if !*apply {
                return Ok(CommandResult::ok(
                    vec![
                        preview_header(),
                        "operation: putArtifact (deterministic drafts; engine dedupes by content hash)".to_string(),
                        format!("site={site} origin={origin} generation=pure (policy + content versions, no engine call)"),
                    ],
                    serde_json::json!({
                        "mode": "preview",
                        "operation": "putArtifact",
                        "siteUuid": site,
                        "origin": origin,
                    }),
                ));
            }
            let tokio = tokio_blocking();
            let generated = tokio.block_on(async {
                runtime
                    .locales
                    .generate_artifacts(site, origin.trim_end_matches('/'))
                    .await
            })?;
            let payload = serde_json::json!({
                "siteUuid": site,
                "artifacts": generated.iter().map(|item| serde_json::json!({
                    "kind": item.draft.kind,
                    "locale": item.draft.locale,
                    "contentHash": item.draft.content_hash,
                    "artifactUuid": item.artifact.artifact_uuid,
                    "generatedFromContentVersionUuids": item.draft.generated_from_version_uuids,
                    "replayed": item.replayed,
                })).collect::<Vec<_>>(),
            });
            if *json {
                return Ok(CommandResult::ok(Vec::new(), payload));
            }
            let mut lines = vec![format!(
                "published {} artifact(s) for site={site}:",
                generated.len()
            )];
            lines.extend(generated.iter().map(render_generated_line));
            Ok(CommandResult::ok(lines, payload))
        }
        LocalesArtifactAction::List { site, kind, json } => {
            let tokio = tokio_blocking();
            let page = tokio.block_on(runtime.locales.artifact_list(ArtifactListArgs {
                site_uuid: site.clone(),
                kind: kind.clone(),
                page_number: None,
                limit: None,
            }))?;
            let items = page.artifact_list.unwrap_or_default();
            let payload = serde_json::json!({
                "total": page.total,
                "artifacts": items.iter().map(|artifact| serde_json::json!({
                    "artifactUuid": artifact.artifact_uuid,
                    "kind": artifact.kind,
                    "locale": artifact.locale,
                    "contentHash": artifact.content_hash,
                    "generatedFromPolicyUuid": artifact.generated_from_policy_uuid,
                    "content": artifact.content,
                })).collect::<Vec<_>>(),
            });
            if *json {
                return Ok(CommandResult::ok(Vec::new(), payload));
            }
            let mut lines = vec![format!(
                "artifacts total={:?} (site={:?} kind={:?}):",
                page.total,
                site,
                kind,
            )];
            lines.extend(items.iter().map(|artifact| {
                format!(
                    "artifact={:?} kind={:?} locale={:?} hash={:?}",
                    artifact.artifact_uuid.clone().unwrap_or_default(),
                    artifact.kind.clone().unwrap_or_default(),
                    artifact.locale.clone().unwrap_or_default(),
                    artifact.content_hash.clone().unwrap_or_default(),
                )
            }));
            Ok(CommandResult::ok(lines, payload))
        }
    }
}

fn run_locales_preflight(
    runtime: &Runtime,
    site: &str,
    json: bool,
) -> Result<CommandResult, WmsError> {
    let tokio = tokio_blocking();
    let report = tokio.block_on(runtime.locales.cutover_preflight(site))?;
            let payload = serde_json::json!({
                "siteUuid": report.site_uuid,
                "policyUuid": report.policy.policy_uuid,
                "requiredLocales": report.required_locales,
                "coveredDocuments": report.covered_documents,
                "gaps": report.gaps,
                "ready": report.is_ready(),
            });
    if json {
        return Ok(CommandResult::with_exit(
            Vec::new(),
            payload,
            if report.is_ready() { EXIT_SUCCESS } else { EXIT_FAILURE },
        ));
    }
    let mut exit_code = EXIT_SUCCESS;
    let mut lines = vec![
        render_policy_line(&report.policy),
        format!(
            "preflight: required=[{}] covered_documents={}",
            report.required_locales.join(","),
            report.covered_documents,
        ),
    ];
    for gap in &report.gaps {
        lines.push(format!(
            "gap: document={:?} slug={:?} locale={:?}: {}",
            gap.document_uuid,
            gap.slug.clone().unwrap_or_default(),
            gap.locale,
            gap.reason,
        ));
    }
    if report.is_ready() {
        lines.push("preflight: all required locales covered; cutover decision stays with the human release surface".to_string());
    } else {
        exit_code = EXIT_FAILURE;
        lines.push(format!(
            "preflight: {} required-locale gap(s); publish nothing (cutover is a human decision)",
            report.gaps.len(),
        ));
    }
    Ok(CommandResult::with_exit(lines, payload, exit_code))
}

fn render_policy_plan(
    _site: &str,
    required: &[String],
    optional: &[String],
    stale_after_hours: Option<i64>,
    expected_revision: Option<i64>,
) -> String {
    format!(
        "policy: required=[{}] optional=[{}] stale_after_hours={:?} expected_revision={:?}",
        required.join(","),
        optional.join(","),
        stale_after_hours,
        expected_revision,
    )
}

fn render_policy_line(policy: &TranslationPolicyVersion) -> String {
    format!(
        "policy uuid={:?} version={} revision={} status={:?}",
        policy.policy_uuid.clone().unwrap_or_default(),
        policy.version.unwrap_or(0),
        policy.revision.unwrap_or(0),
        policy.status.clone().unwrap_or_default(),
    )
}

fn render_generated_line(item: &crate::locales::GeneratedArtifact) -> String {
    format!(
        "artifact={:?} kind={:?} locale={:?} hash={:?} versions={} replayed={}",
        item.artifact.artifact_uuid.clone().unwrap_or_default(),
        item.draft.kind,
        item.draft.locale.clone().unwrap_or_default(),
        item.draft.content_hash,
        item.draft.generated_from_version_uuids.len(),
        item.replayed,
    )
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
                // Config-pinned, protect-gated session runtime: forged
                // sites/tokens are refused with structured codes at
                // the engine boundary; oversized messages and an
                // exhausted session budget are refused before any
                // model or handoff work.
                let mut visitor = crate::assistant::session::SessionRuntime::open(
                    &runtime.orchestrator.website,
                    &runtime.policy,
                    DEFAULT_CONSENT_POLICY_VERSION,
                    site,
                    &question_session_token(question),
                    locale,
                )
                .await?;
                let result = visitor.answer(question).await?;
                render_answer(
                    &result,
                    &visitor.session_uuid,
                    &visitor.pin.config_version_uuid,
                    *json,
                )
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

// -- content and release group ------------------------------------------------

pub const DEFAULT_STATE_DIR: &str = ".wms-state";

const FENCE_STATE_FILE: &str = "fence-tokens.json";

fn fence_state_path(state_dir: &str) -> std::path::PathBuf {
    std::path::Path::new(state_dir).join(FENCE_STATE_FILE)
}

/// Persist one plaintext fence token to the local state file. The
/// token is never rendered, logged, or returned (mode 0600 on unix).
fn save_fence_token(
    state_dir: &str,
    deploy_run_uuid: &str,
    fence_token: &str,
) -> Result<String, WmsError> {
    let path = fence_state_path(state_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            WmsError::InvalidInput(format!("state dir {state_dir:?} not creatable: {error}"))
        })?;
    }
    let mut tokens: BTreeMap<String, String> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    tokens.insert(deploy_run_uuid.to_string(), fence_token.to_string());
    let bytes = serde_json::to_vec_pretty(&tokens).expect("fence state serializes");
    #[cfg(unix)]
    {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)
            .map_err(|error| {
                WmsError::InvalidInput(format!("fence state {path:?} unwritable: {error}"))
            })?;
        file.write_all(&bytes).map_err(|error| {
            WmsError::InvalidInput(format!("fence state {path:?} unwritable: {error}"))
        })?;
    }
    #[cfg(not(unix))]
    std::fs::write(&path, &bytes)
        .map_err(|error| WmsError::InvalidInput(format!("fence state {path:?} unwritable: {error}")))?;
    Ok(path.display().to_string())
}

/// Read one plaintext fence token from the local state file (never
/// rendered).
fn load_fence_token(state_dir: &str, deploy_run_uuid: &str) -> Option<String> {
    let text = std::fs::read_to_string(fence_state_path(state_dir)).ok()?;
    let tokens: BTreeMap<String, String> = serde_json::from_str(&text).ok()?;
    tokens.get(deploy_run_uuid).cloned()
}

/// The presented token: the explicit `--fence-token` or the state
/// file. Missing both is bad input (exit 1).
fn resolve_fence(
    state_dir: &str,
    deploy_run_uuid: &str,
    explicit: &Option<String>,
) -> Result<String, WmsError> {
    if let Some(token) = explicit {
        return Ok(token.clone());
    }
    load_fence_token(state_dir, deploy_run_uuid).ok_or_else(|| {
        WmsError::InvalidInput(format!(
            "no fence token for deploy run {deploy_run_uuid}; pass --fence-token or reclaim with `wms release begin` (state dir {state_dir:?})"
        ))
    })
}

// -- monitoring group (plan §7, A-07) ----------------------------------------

const MONITORING_STATE_FILE: &str = "monitoring-schedules.json";

fn monitoring_state_path(state_dir: &str) -> std::path::PathBuf {
    std::path::Path::new(state_dir).join(MONITORING_STATE_FILE)
}

/// Load the persisted schedule registry (paused by default; an absent
/// file means every schedule is paused).
fn load_schedule_state(state_dir: &str) -> BTreeMap<String, ScheduleState> {
    std::fs::read_to_string(monitoring_state_path(state_dir))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Persist the schedule registry as its own state file (never the
/// fence-token file; mode 0600 on unix).
fn save_schedule_state(
    state_dir: &str,
    schedules: &BTreeMap<String, ScheduleState>,
) -> Result<String, WmsError> {
    let path = monitoring_state_path(state_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            WmsError::InvalidInput(format!("state dir {state_dir:?} not creatable: {error}"))
        })?;
    }
    let bytes = serde_json::to_vec_pretty(schedules).expect("schedule state serializes");
    #[cfg(unix)]
    {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)
            .map_err(|error| {
                WmsError::InvalidInput(format!("schedule state {path:?} unwritable: {error}"))
            })?;
        file.write_all(&bytes).map_err(|error| {
            WmsError::InvalidInput(format!("schedule state {path:?} unwritable: {error}"))
        })?;
    }
    #[cfg(not(unix))]
    std::fs::write(&path, &bytes)
        .map_err(|error| WmsError::InvalidInput(format!("schedule state {path:?} unwritable: {error}")))?;
    Ok(path.display().to_string())
}

/// `wms monitoring`: list, enable, disable and guarded data-only runs.
fn run_monitoring(runtime: &Runtime, cmd: &MonitoringCmd) -> Result<CommandResult, WmsError> {
    let client = runtime.orchestrator.website.clone();
    match cmd {
        MonitoringCmd::Schedules { state_dir, json } => {
            let schedules =
                MonitoringRuntime::new(client, load_schedule_state(state_dir));
            let registered = schedules.list_schedules();
            let payload = serde_json::json!({ "schedules": registered });
            if *json {
                return Ok(CommandResult::ok(Vec::new(), payload));
            }
            let lines = registered
                .iter()
                .map(|schedule| {
                    let state = if schedule.state.enabled {
                        format!("enabled at {:?}", schedule.state.enabled_at)
                    } else {
                        "PAUSED".to_string()
                    };
                    format!(
                        "schedule={} default={} state={state}",
                        schedule.schedule_id, schedule.default_state
                    )
                })
                .collect();
            Ok(CommandResult::ok(lines, payload))
        }
        MonitoringCmd::Enable { schedule, state_dir, json }
        | MonitoringCmd::Disable { schedule, state_dir, json } => {
            let enable = matches!(cmd, MonitoringCmd::Enable { .. });
            let schedule_id = schedule_id_from_spelling(schedule)?;
            let schedules =
                MonitoringRuntime::new(client, load_schedule_state(state_dir));
            let state = if enable {
                schedules.enable(schedule_id)?
            } else {
                schedules.disable(schedule_id)?
            };
            let state_file = save_schedule_state(state_dir, &schedules.schedule_state())?;
            let payload = serde_json::json!({
                "scheduleId": schedule_id,
                "state": state,
                "stateFile": state_file,
            });
            if *json {
                return Ok(CommandResult::ok(Vec::new(), payload));
            }
            let rendered = if enable {
                format!("enabled at {:?}", state.enabled_at.unwrap_or_default())
            } else {
                "PAUSED".to_string()
            };
            Ok(CommandResult::ok(
                vec![
                    format!("schedule={schedule_id} {rendered} (operator action recorded)"),
                    format!("stateFile={state_file}"),
                ],
                payload,
            ))
        }
        MonitoringCmd::Run {
            schedule,
            site,
            stale_after_hours,
            state_dir,
            json,
        } => {
            let schedule_id = schedule_id_from_spelling(schedule)?;
            let schedules =
                MonitoringRuntime::new(client, load_schedule_state(state_dir));
            // The guard: a paused schedule refuses with exit 1.
            schedules.require_enabled(schedule_id)?;
            let tokio = tokio_blocking();
            let (lines, payload) = match schedule_id {
                monitoring::FRESHNESS_CHECK => {
                    let report = tokio
                        .block_on(schedules.freshness_check(site.as_deref().unwrap_or_default()))?;
                    if *json {
                        return Ok(CommandResult::ok(
                            Vec::new(),
                            serde_json::json!({ "scheduleId": schedule_id, "report": report }),
                        ));
                    }
                    let mut lines = vec![format!(
                        "freshness-check site={:?} snapshots={}",
                        report.site_uuid,
                        report.snapshots.len()
                    )];
                    for reading in &report.snapshots {
                        lines.push(format!(
                            "snapshot={} source={} windowEnd={} freshness={} ageSeconds={:?}",
                            reading.snapshot_uuid,
                            reading.source,
                            reading.window_end.as_deref().unwrap_or("absent"),
                            reading.freshness,
                            reading.age_seconds,
                        ));
                    }
                    for observation in &report.observations {
                        lines.push(format!(
                            "observation={} status={} observedAt={} ageSeconds={:?}",
                            observation.observation_uuid,
                            observation.status,
                            observation.observed_at.as_deref().unwrap_or("absent"),
                            observation.age_seconds,
                        ));
                    }
                    (lines, serde_json::json!({ "scheduleId": schedule_id, "report": report }))
                }
                monitoring::STALE_SOURCE_CHECK => {
                    let report = tokio
                        .block_on(schedules.stale_source_check(
                            site.as_deref().unwrap_or_default(),
                            *stale_after_hours,
                        ))?;
                    if *json {
                        return Ok(CommandResult::ok(
                            Vec::new(),
                            serde_json::json!({ "scheduleId": schedule_id, "report": report }),
                        ));
                    }
                    let mut lines = vec![format!(
                        "stale-source-check site={:?} staleAfterHours={} flagged={}",
                        report.site_uuid,
                        report.stale_after_hours,
                        report.flagged.len()
                    )];
                    for flag in &report.flagged {
                        lines.push(format!(
                            "flagged snapshot={} source={} complete={:?} missingSources={:?}",
                            flag.snapshot_uuid,
                            flag.source,
                            flag.complete,
                            flag.missing_sources,
                        ));
                    }
                    (lines, serde_json::json!({ "scheduleId": schedule_id, "report": report }))
                }
                monitoring::RECOVERY_SWEEP => {
                    let report = tokio.block_on(schedules.recovery_sweep(site.clone()))?;
                    if *json {
                        return Ok(CommandResult::ok(
                            Vec::new(),
                            serde_json::json!({ "scheduleId": schedule_id, "report": report }),
                        ));
                    }
                    // Findings are the expected product: exit 0 with
                    // the parked pointers listed (see the exit table).
                    let mut lines = vec![format!(
                        "recovery-sweep site={:?} findings={}",
                        report.site_uuid, report.total_findings
                    )];
                    for finding in report
                        .release
                        .iter()
                        .chain(report.social.iter())
                        .chain(report.marketing.iter())
                    {
                        lines.push(format!(
                            "finding surface={} subject={} state={}",
                            finding.surface, finding.subject_uuid,
                            finding.state.as_deref().unwrap_or("(recorded)")
                        ));
                    }
                    (lines, serde_json::json!({ "scheduleId": schedule_id, "report": report }))
                }
                _ => {
                    return Err(WmsError::InvalidInput(format!(
                        "unreachable: schedule {schedule_id:?} is not a runnable spelling"
                    )))
                }
            };
            Ok(CommandResult::ok(lines, payload))
        }
    }
}

/// `--content`/`--observation`/`--evidence` value: `@file.json` reads
/// the file, otherwise the value is inline JSON.
fn parse_json_arg(value: &str, what: &str) -> Result<serde_json::Value, WmsError> {
    let text = match value.strip_prefix('@') {
        Some(path) => std::fs::read_to_string(path).map_err(|error| {
            WmsError::InvalidInput(format!("{what} file {path:?} unreadable: {error}"))
        })?,
        None => value.to_string(),
    };
    serde_json::from_str(&text)
        .map_err(|error| WmsError::InvalidInput(format!("{what} is not valid JSON: {error}")))
}

/// The import document array from a JSON file; every entry must carry
/// a slug (engine contract), checked before any engine call.
fn parse_documents_arg(path: &str) -> Result<Vec<serde_json::Value>, WmsError> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| WmsError::InvalidInput(format!("documents file {path:?} unreadable: {error}")))?;
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|error| WmsError::InvalidInput(format!("documents file is not valid JSON: {error}")))?;
    let items = match value {
        serde_json::Value::Array(items) => items,
        other => vec![other],
    };
    for item in &items {
        if item.get("slug").and_then(serde_json::Value::as_str).is_none() {
            return Err(WmsError::InvalidInput(
                "every imported document entry must carry a slug".to_string(),
            ));
        }
    }
    Ok(items)
}

/// `<version-uuid>:<64-hex-content-hash>:<version-number>` per item.
fn parse_release_items(
    tokens: &[String],
) -> Result<Vec<crate::gateway::website_engine::ReleaseItemBinding>, WmsError> {
    tokens
        .iter()
        .map(|token| {
            let parts: Vec<&str> = token.split(':').collect();
            if parts.len() != 3 {
                return Err(WmsError::InvalidInput(format!(
                    "release item {token:?} must be <version-uuid>:<content-hash>:<version-number>"
                )));
            }
            Ok(crate::gateway::website_engine::ReleaseItemBinding {
                item_type: "content_version".to_string(),
                subject_uuid: parts[0].to_string(),
                subject_hash: parts[1].to_string(),
                exact_version: parts[2].to_string(),
            })
        })
        .collect()
}

fn preview_header() -> String {
    "preview (no writes performed): pass --apply to run".to_string()
}

use crate::gateway::website_engine::{
    ContentDocument, ContentVersion, DecisionRequest, DeployRun, ImportBatch, ReleaseManifest,
};

fn render_content_import(batch: &ImportBatch, replayed: bool, json: bool) -> CommandResult {
    let payload = serde_json::json!({
        "batchUuid": batch.batch_uuid,
        "dedupeKey": batch.dedupe_key,
        "documentCount": batch.document_count,
        "replayed": replayed,
    });
    if json {
    return CommandResult::with_exit(Vec::new(), payload, EXIT_SUCCESS);
    }
    let lines = vec![
        format!(
            "batch={:?} documents={} replayed={}",
            batch.batch_uuid.clone().unwrap_or_default(),
            batch.document_count.clone().unwrap_or_default(),
            replayed
        ),
        format!("dedupe_key={:?}", batch.dedupe_key.clone().unwrap_or_default()),
    ];
    CommandResult::ok(lines, payload)
}

fn render_content_document(document: &ContentDocument, json: bool) -> CommandResult {
    let payload = serde_json::json!({
        "documentUuid": document.document_uuid,
        "revision": document.revision,
        "slug": document.slug,
        "title": document.title,
    });
    if json {
    return CommandResult::with_exit(Vec::new(), payload, EXIT_SUCCESS);
    }
    let lines = vec![format!(
        "document={:?} revision={} slug={:?}",
        document.document_uuid.clone().unwrap_or_default(),
        document.revision.clone().unwrap_or_default(),
        document.slug.clone().unwrap_or_default()
    )];
    CommandResult::ok(lines, payload)
}

fn render_content_version(
    version: &ContentVersion,
    replayed: bool,
    json: bool,
) -> CommandResult {
    let payload = serde_json::json!({
        "versionUuid": version.version_uuid,
        "contentHash": version.content_hash,
        "versionNo": version.version_no,
        "replayed": replayed,
    });
    if json {
    return CommandResult::with_exit(Vec::new(), payload, EXIT_SUCCESS);
    }
    let lines = vec![
        format!(
            "version={:?} version_no={} replayed={}",
            version.version_uuid.clone().unwrap_or_default(),
            version.version_no.clone().unwrap_or_default(),
            replayed
        ),
        format!(
            "content_hash={:?}",
            version.content_hash.as_deref().unwrap_or("-")
        ),
    ];
    CommandResult::ok(lines, payload)
}

fn render_content_review(
    request: &DecisionRequest,
    replayed: bool,
    json: bool,
) -> CommandResult {
    let payload = serde_json::json!({
        "requestUuid": request.request_uuid,
        "status": request.status,
        "subjectUuid": request.subject_uuid,
        "requestReplayed": replayed,
    });
    if json {
    return CommandResult::with_exit(Vec::new(), payload, EXIT_SUCCESS);
    }
    let lines = vec![
        format!(
            "request={:?} status={:?} replayed={}",
            request.request_uuid.clone().unwrap_or_default(),
            request.status.clone().unwrap_or_default(),
            replayed
        ),
        "the decision is made by a person in the workbench, not by this surface".to_string(),
    ];
    CommandResult::ok(lines, payload)
}

fn run_content(runtime: &Runtime, cmd: &ContentCmd) -> Result<CommandResult, WmsError> {
    match cmd {
        ContentCmd::Import {
            site,
            pinned_commit,
            source_hash,
            source_ref,
            source_type,
            documents,
            apply,
            json,
        } => {
            let docs = parse_documents_arg(documents)?;
            if !*apply {
                return Ok(CommandResult::ok(
                    vec![
                        preview_header(),
                        format!("operation: importShadowContent site={site} pinned_commit={pinned_commit}"),
                        format!(
                            "source: type={source_type} ref={:?} hash={source_hash}",
                            source_ref.as_deref().unwrap_or("-")
                        ),
                        format!("documents: {} entries from {documents:?}", docs.len()),
                    ],
                    serde_json::json!({ "mode": "preview", "operation": "importShadowContent", "documentCount": docs.len() }),
                ));
            }
            let tokio = tokio_blocking();
            let (batch, replayed) = tokio.block_on(async {
                runtime
                    .content
                    .import_shadow_content(crate::gateway::website_engine::ImportShadowContentArgs {
                        site_uuid: site.clone(),
                        documents: docs,
                        pinned_commit: pinned_commit.clone(),
                        source_hash: source_hash.clone(),
                        source_type: Some(source_type.clone()),
                        source_ref: source_ref.clone(),
                    })
                    .await
            })?;
            batch
                .as_ref()
                .map(|batch| render_content_import(batch, replayed, *json))
                .ok_or_else(|| {
                    WmsError::Transport("importShadowContent returned no batch".to_string())
                })
        }
        ContentCmd::Propose {
            site,
            collection,
            slug,
            title,
            document_uuid,
            expected_revision,
            locale,
            document_type,
            content,
            apply,
            json,
        } => {
            let content_value = parse_json_arg(content, "content")?;
            let draft_args = crate::gateway::website_engine::PutContentDraftArgs {
                collection_uuid: Some(collection.clone()),
                content: content_value,
                document_type: Some(document_type.clone()),
                document_uuid: document_uuid.clone(),
                expected_revision: *expected_revision,
                locale: Some(locale.clone()),
                site_uuid: Some(site.clone()),
                slug: Some(slug.clone()),
                title: Some(title.clone()),
            };
            if !*apply {
                return Ok(CommandResult::ok(
                    vec![
                        preview_header(),
                        "operation: putContentDraft (site, collection, slug, title, locale)"
                            .to_string(),
                        format!(
                            "draft: site={site} collection={collection} slug={slug} locale={locale} type={document_type}"
                        ),
                        match (document_uuid.as_deref(), expected_revision) {
                            (Some(uuid), Some(rev)) => format!(
                                "revise: document={uuid} expected_revision={rev} (a stale value is STALE_SUBJECT)"
                            ),
                            (Some(uuid), None) => format!("revise: document={uuid}"),
                            (None, _) => "create: one new document in the collection".to_string(),
                        },
                    ],
                    serde_json::json!({ "mode": "preview", "operation": "putContentDraft", "slug": slug }),
                ));
            }
            let tokio = tokio_blocking();
            let (document, _locale_content) =
                tokio.block_on(async { runtime.content.propose_draft(draft_args).await })?;
            let document = document.ok_or_else(|| {
                WmsError::Transport("putContentDraft returned no content document".to_string())
            })?;
            Ok(render_content_document(&document, *json))
        }
        ContentCmd::Version {
            document,
            locale,
            source_type,
            source_ref,
            apply,
            json,
        } => {
            if !*apply {
                return Ok(CommandResult::ok(
                    vec![
                        preview_header(),
                        format!("operation: createContentVersion document={document} locale={locale}"),
                        "resulting state: one immutable version keyed by the draft content hash"
                            .to_string(),
                    ],
                    serde_json::json!({ "mode": "preview", "operation": "createContentVersion", "documentUuid": document }),
                ));
            }
            let tokio = tokio_blocking();
            let (version, replayed) = tokio.block_on(async {
                runtime
                    .content
                    .snapshot_version(crate::gateway::website_engine::CreateContentVersionArgs {
                        document_uuid: document.clone(),
                        locale: Some(locale.clone()),
                        content: None,
                        source_type: Some(source_type.clone()),
                        source_ref: Some(source_ref.clone()),
                        source_hash: None,
                    })
                    .await
            })?;
            version
                .as_ref()
                .map(|version| render_content_version(version, replayed, *json))
                .ok_or_else(|| {
                    WmsError::Transport("createContentVersion returned no version".to_string())
                })
        }
        ContentCmd::RequestReview {
            subject,
            subject_type,
            apply,
            json,
        } => {
            if !*apply {
                return Ok(CommandResult::ok(
                    vec![
                        preview_header(),
                        format!(
                            "operation: requestContentReview subject={subject} subject_type={subject_type}"
                        ),
                        "resulting state: one pending review request a person resolves in the workbench"
                            .to_string(),
                    ],
                    serde_json::json!({ "mode": "preview", "operation": "requestContentReview", "subjectUuid": subject }),
                ));
            }
            let tokio = tokio_blocking();
            let (request, replayed) = tokio.block_on(async {
                runtime
                    .content
                    .request_review(crate::gateway::website_engine::RequestContentReviewArgs {
                        subject_uuid: subject.clone(),
                        subject_type: Some(subject_type.clone()),
                        request_type: None,
                    })
                    .await
            })?;
            request
                .as_ref()
                .map(|request| render_content_review(request, replayed, *json))
                .ok_or_else(|| {
                    WmsError::Transport("requestContentReview returned no request".to_string())
                })
        }
        ContentCmd::Amend {
            site,
            collection,
            slug,
            title,
            document_uuid,
            expected_revision,
            locale,
            document_type,
            content,
            version_source_type,
            version_source_ref,
            apply,
            json,
        } => {
            let content_value = parse_json_arg(content, "content")?;
            let draft_args = crate::gateway::website_engine::PutContentDraftArgs {
                collection_uuid: Some(collection.clone()),
                content: content_value,
                document_type: Some(document_type.clone()),
                document_uuid: document_uuid.clone(),
                expected_revision: *expected_revision,
                locale: Some(locale.clone()),
                site_uuid: Some(site.clone()),
                slug: Some(slug.clone()),
                title: Some(title.clone()),
            };
            if !*apply {
                return Ok(CommandResult::ok(
                    vec![
                        preview_header(),
                        "composed operations:".to_string(),
                        format!(
                            "  1/3 putContentDraft (site={site} collection={collection} slug={slug} locale={locale})"
                        ),
                        "  2/3 createContentVersion (document from step 1; immutable, content-hash keyed)"
                            .to_string(),
                        "  3/3 requestContentReview (subject = the step 2 version, type content_version)"
                            .to_string(),
                        "resulting state: draft revised, one version plus one pending human review"
                            .to_string(),
                    ],
                    serde_json::json!({ "mode": "preview", "operation": ["putContentDraft", "createContentVersion", "requestContentReview"], "slug": slug }),
                ));
            }
            let tokio = tokio_blocking();
            let amended = tokio.block_on(async {
                runtime
                    .content
                    .amend(draft_args, version_source_type.clone(), version_source_ref.clone())
                    .await
            })?;
            let payload = serde_json::json!({
                "documentUuid": amended.document.document_uuid,
                "revision": amended.document.revision,
                "versionUuid": amended.version.version_uuid,
                "contentHash": amended.version.content_hash,
                "versionNo": amended.version.version_no,
                "versionReplayed": amended.version_replayed(),
                "requestUuid": amended.request.as_ref().and_then(|r| r.request_uuid.clone()),
                "status": amended.request.as_ref().and_then(|r| r.status.clone()),
                "requestReplayed": amended.request_replayed(),
            });
            if *json {
                return Ok(CommandResult::with_exit(Vec::new(), payload, EXIT_SUCCESS));
            }
            let lines = vec![
                format!(
                    "document={:?} revision={}",
                    amended.document.document_uuid.clone().unwrap_or_default(),
                    amended.document.revision.clone().unwrap_or_default()
                ),
                format!(
                    "version={:?} content_hash={:?} version_no={} replayed={}",
                    amended.version.version_uuid.clone().unwrap_or_default(),
                    amended.version.content_hash.as_deref().unwrap_or("-"),
                    amended.version.version_no.clone().unwrap_or_default(),
                    amended.version_replayed()
                ),
                format!(
                    "review={:?} status={:?} replayed={}",
                    amended
                        .request
                        .as_ref()
                        .and_then(|r| r.request_uuid.clone())
                        .unwrap_or_default(),
                    amended
                        .request
                        .as_ref()
                        .and_then(|r| r.status.clone())
                        .unwrap_or_default(),
                    amended.request_replayed()
                ),
            ];
            Ok(CommandResult::ok(lines, payload))
        }
    }
}

fn render_freeze(
    manifest: &ReleaseManifest,
    replayed: bool,
    item_count: usize,
    json: bool,
) -> Result<CommandResult, WmsError> {
    let payload = serde_json::json!({
        "manifestUuid": manifest.manifest_uuid,
        "manifestHash": manifest.manifest_hash,
        "itemCount": manifest.item_count.clone().unwrap_or(item_count as i64),
        "replayed": replayed,
    });
    if json {
        return Ok(CommandResult::with_exit(Vec::new(), payload, EXIT_SUCCESS));
    }
    let lines = vec![
        format!(
            "manifest={:?} replayed={}",
            manifest.manifest_uuid.clone().unwrap_or_default(),
            replayed
        ),
        format!(
            "manifest_hash={:?}",
            manifest.manifest_hash.as_deref().unwrap_or("-")
        ),
        "the frozen manifest is a proposal; a person approves it on the decision surface"
            .to_string(),
    ];
    Ok(CommandResult::ok(lines, payload))
}

fn render_deploy_run(run: &DeployRun, json: bool) -> Result<CommandResult, WmsError> {
    let exit = match phase_of(run) {
        DeployRunPhase::PendingReconciliation => EXIT_PENDING_RECONCILIATION,
        _ => EXIT_SUCCESS,
    };
    let payload = serde_json::json!({
        "deployRunUuid": run.deploy_run_uuid,
        "status": run.status,
        "outcome": run.outcome,
        "leaseExpiresAt": run.lease_expires_at,
        "evidence": run.evidence,
    });
    if json {
        return Ok(CommandResult::with_exit(Vec::new(), payload, exit));
    }
    let lines = vec![
        format!(
            "run={:?} status={:?} outcome={:?}",
            run.deploy_run_uuid.clone().unwrap_or_default(),
            run.status.clone().unwrap_or_default(),
            run.outcome.clone().unwrap_or_default()
        ),
        format!(
            "lease_expires={:?}",
            run.lease_expires_at.clone().unwrap_or_default()
        ),
    ];
    Ok(CommandResult::with_exit(lines, payload, exit))
}

fn run_release(runtime: &Runtime, cmd: &ReleaseCmd) -> Result<CommandResult, WmsError> {
    match cmd {
        ReleaseCmd::BuildPreflight {
            site,
            target,
            title,
            items,
            json,
        } => {
            let bindings = parse_release_items(items)?;
            runtime.release.preflight(&bindings)?;
            let manifest_hash = ReleaseRuntime::manifest_hash_for(site, target, title, &bindings);
            let payload = serde_json::json!({
                "site": site,
                "target": target,
                "itemCount": bindings.len(),
                "manifestHash": manifest_hash,
            });
            if *json {
                return Ok(CommandResult::with_exit(Vec::new(), payload, EXIT_SUCCESS));
            }
            let lines = vec![
                "preflight (local validation only; no engine call)".to_string(),
                format!("site={site} target={target} items={}", bindings.len()),
                format!("manifest_hash={manifest_hash}"),
                "an identical freeze produces this exact hash, approved by a person on the decision surface"
                    .to_string(),
            ];
            Ok(CommandResult::ok(lines, payload))
        }
        ReleaseCmd::Freeze {
            site,
            target,
            title,
            items,
            apply,
            json,
        } => {
            let bindings = parse_release_items(items)?;
            let item_count = bindings.len();
            if !*apply {
                runtime.release.preflight(&bindings)?;
                let manifest_hash =
                    ReleaseRuntime::manifest_hash_for(site, target, title, &bindings);
                return Ok(CommandResult::ok(
                    vec![
                        preview_header(),
                        format!(
                            "operation: freezeReleaseManifest site={site} target={target} title={title}"
                        ),
                        format!("items: {item_count} exact-version binding(s)"),
                        format!(
                            "resulting state: manifest_hash={manifest_hash} awaiting human approval"
                        ),
                    ],
                    serde_json::json!({ "mode": "preview", "operation": "freezeReleaseManifest", "manifestHash": manifest_hash }),
                ));
            }
            let tokio = tokio_blocking();
            let frozen = tokio
                .block_on(async { runtime.release.freeze(site, target, title, &bindings).await })?;
            render_freeze(&frozen.manifest, frozen.replayed, item_count, *json)
        }
        ReleaseCmd::Begin {
            manifest,
            manifest_hash,
            state_dir,
            apply,
            json,
        } => {
            if !*apply {
                return Ok(CommandResult::ok(
                    vec![
                        preview_header(),
                        format!("operation: beginDeployRun manifest={manifest}"),
                        format!(
                            "resulting state: one running deploy claim; the minted fence token persists to {:?} and is never rendered",
                            fence_state_path(state_dir).display().to_string()
                        ),
                    ],
                    serde_json::json!({ "mode": "preview", "operation": "beginDeployRun", "manifestUuid": manifest }),
                ));
            }
            let tokio = tokio_blocking();
            let claim = tokio.block_on(async {
                runtime
                    .release
                    .begin_deploy_run(manifest, manifest_hash)
                    .await
            })?;
            let run = claim.run;
            let mut lines = vec![format!(
                "run={:?} status={:?} replayed={}",
                run.deploy_run_uuid.clone().unwrap_or_default(),
                run.status.clone().unwrap_or_default(),
                claim.replayed
            )];
            if let (Some(token), Some(run_uuid)) = (&run.fence_token, &run.deploy_run_uuid) {
                let stored_path = save_fence_token(state_dir, run_uuid, token)?;
                lines.push(format!(
                    "fence_token persisted to {stored_path} (never rendered)"
                ));
            }
            let payload = serde_json::json!({
                "deployRunUuid": run.deploy_run_uuid,
                "manifestUuid": run.manifest_uuid,
                "status": run.status,
                "leaseExpiresAt": run.lease_expires_at,
                "replayed": claim.replayed,
                "fenceStatePath": fence_state_path(state_dir).display().to_string(),
            });
            if *json {
                return Ok(CommandResult::with_exit(Vec::new(), payload, EXIT_SUCCESS));
            }
            Ok(CommandResult::ok(lines, payload))
        }
        ReleaseCmd::Renew {
            run: run_uuid,
            state_dir,
            fence,
            apply,
            json,
        } => {
            let fence_source = if fence.is_some() { "explicit" } else { "state file" };
            if !*apply {
                return Ok(CommandResult::ok(
                    vec![
                        preview_header(),
                        format!("operation: renewDeployLease run={run_uuid}"),
                        format!("fence token source: {fence_source} (value never rendered)"),
                    ],
                    serde_json::json!({ "mode": "preview", "operation": "renewDeployLease", "deployRunUuid": run_uuid }),
                ));
            }
            let token = resolve_fence(state_dir, run_uuid, fence)?;
            runtime.release.hold_fence(run_uuid, &token);
            let tokio = tokio_blocking();
            let renewed = tokio
                .block_on(async { runtime.release.renew_deploy_lease(run_uuid).await })?;
            render_deploy_run(&renewed, *json)
        }
        ReleaseCmd::Complete {
            run: run_uuid,
            outcome: run_outcome,
            evidence,
            state_dir,
            fence,
            apply,
            json,
        } => {
            let evidence_value = match evidence.as_deref() {
                None => None,
                Some(raw) => Some(parse_json_arg(raw, "evidence")?),
            };
            let fence_source = if fence.is_some() { "explicit" } else { "state file" };
            if !*apply {
                return Ok(CommandResult::ok(
                    vec![
                        preview_header(),
                        format!(
                            "operation: completeDeployRun run={run_uuid} outcome={run_outcome}"
                        ),
                        format!("fence token source: {fence_source} (value never rendered)"),
                        "resulting state: completed|failed|unknown; unknown parks the run (exit 4)"
                            .to_string(),
                    ],
                    serde_json::json!({ "mode": "preview", "operation": "completeDeployRun", "deployRunUuid": run_uuid, "outcome": run_outcome }),
                ));
            }
            let token = resolve_fence(state_dir, run_uuid, fence)?;
            runtime.release.hold_fence(run_uuid, &token);
            let tokio = tokio_blocking();
            let completed = tokio.block_on(async {
                runtime
                    .release
                    .complete_deploy_run(run_uuid, run_outcome, evidence_value)
                    .await
            })?;
            render_deploy_run(&completed, *json)
        }
        ReleaseCmd::Observe {
            run: run_uuid,
            observation,
            state_dir,
            fence,
            apply,
            json,
        } => {
            let observation_value = parse_json_arg(observation, "observation")?;
            if !*apply {
                return Ok(CommandResult::ok(
                    vec![
                        preview_header(),
                        format!("operation: appendProviderDeployment run={run_uuid}"),
                        "the observation is signed with the tenant HMAC; identical observations replay"
                            .to_string(),
                    ],
                    serde_json::json!({ "mode": "preview", "operation": "appendProviderDeployment", "deployRunUuid": run_uuid }),
                ));
            }
            let token = resolve_fence(state_dir, run_uuid, fence)?;
            runtime.release.hold_fence(run_uuid, &token);
            let tokio = tokio_blocking();
            let (observed, replayed) = tokio.block_on(async {
                runtime.release.observe(run_uuid, &observation_value).await
            })?;
            let observed = observed.ok_or_else(|| {
                WmsError::Transport(
                    "appendProviderDeployment returned no observation".to_string(),
                )
            })?;
            let payload = serde_json::json!({
                "providerUuid": observed.provider_uuid,
                "observationHash": observed.observation_hash,
                "replayed": replayed,
            });
            if *json {
                return Ok(CommandResult::with_exit(Vec::new(), payload, EXIT_SUCCESS));
            }
            let lines = vec![format!(
                "observation_hash={:?} replayed={}",
                observed.observation_hash.clone().unwrap_or_default(),
                replayed
            )];
            Ok(CommandResult::ok(lines, payload))
        }
        ReleaseCmd::Reconcile { manifest, json } => {
            let tokio = tokio_blocking();
            let runs = tokio.block_on(async { runtime.release.reconcile_state(manifest).await })?;
            let rows = runs.deploy_run_list.clone().unwrap_or_default();
            let parked = rows
                .iter()
                .filter(|row| matches!(phase_of(row), DeployRunPhase::PendingReconciliation))
                .count();
            let exit = if parked > 0 {
                EXIT_PENDING_RECONCILIATION
            } else {
                EXIT_SUCCESS
            };
            let payload = serde_json::json!({
                "manifestUuid": manifest,
                "parked": parked,
                "runs": rows.iter().map(|row| serde_json::json!({
                    "deployRunUuid": row.deploy_run_uuid,
                    "status": row.status,
                    "outcome": row.outcome,
                    "evidence": row.evidence,
                })).collect::<Vec<serde_json::Value>>(),
            });
            if *json {
                return Ok(CommandResult::with_exit(Vec::new(), payload, exit));
            }
            let mut lines = rows
                .iter()
                .map(|row| {
                    format!(
                        "run={:?} status={:?} outcome={:?}",
                        row.deploy_run_uuid.clone().unwrap_or_default(),
                        row.status.clone().unwrap_or_default(),
                        row.outcome.clone().unwrap_or_default()
                    )
                })
                .collect::<Vec<_>>();
            lines.push(if parked > 0 {
                format!(
                    "{parked} run(s) parked in pending_reconciliation; reconciliation is separate work, not a retry"
                )
            } else {
                "no parked runs; reconciliation complete".to_string()
            });
            Ok(CommandResult::with_exit(lines, payload, exit))
        }
    }
}

// -- performance group (contract v0.6, A-07) --------------------------------

fn split_csv_list(value: &str, what: &str) -> Result<Vec<String>, WmsError> {
    let items: Vec<String> = value
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect();
    if value.trim().is_empty() {
        return Ok(Vec::new());
    }
    if items.is_empty() {
        return Err(WmsError::InvalidInput(format!(
            "{what} carried no usable entries"
        )));
    }
    Ok(items)
}
fn read_text_arg(value: &str, what: &str) -> Result<String, WmsError> {
    match value.strip_prefix('@') {
        Some(path) => std::fs::read_to_string(path)
            .map_err(|error| WmsError::InvalidInput(format!("{what} file {path:?} unreadable: {error}"))),
        None => Ok(value.to_string()),
    }
}
fn render_observation(outcome: &ObservationOutcome, json: bool) -> CommandResult {
    let observation = &outcome.observation;
    let payload = serde_json::json!({
        "observationUuid": observation.observation_uuid,
        "observationHash": observation.observation_hash,
        "siteUuid": observation.site_uuid,
        "queryCohort": observation.query_cohort,
        "status": observation.status,
        "observedAt": observation.observed_at,
        "citationRefs": observation.citation_refs,
        "replayed": outcome.replayed,
    });
    if json {
    return CommandResult::with_exit(Vec::new(), payload, EXIT_SUCCESS);
    }
    let lines = vec![
        format!(
            "observation={:?} status={:?} cohort={:?} replayed={}",
            observation.observation_uuid.clone().unwrap_or_default(),
            observation.status.clone().unwrap_or_default(),
            observation.query_cohort.clone().unwrap_or_default(),
            outcome.replayed,
        ),
        format!(
            "citations=[{}] recorded_at={:?}",
            observation
                .citation_refs
                .clone()
                .unwrap_or_default()
                .join(","),
            observation.observed_at.clone().unwrap_or_default(),
        ),
    ];
    CommandResult::ok(lines, payload)
}
fn render_insight(outcome: &InsightOutcome, json: bool) -> CommandResult {
    let insight = &outcome.insight;
    let payload = serde_json::json!({
        "insightUuid": insight.insight_uuid,
        "siteUuid": insight.site_uuid,
        "hypothesis": insight.hypothesis,
        "baselineWindowStart": insight.baseline_window_start,
        "baselineWindowEnd": insight.baseline_window_end,
        "comparisonWindowStart": insight.comparison_window_start,
        "comparisonWindowEnd": insight.comparison_window_end,
        "baselineContentVersionUuid": insight.baseline_content_version_uuid,
        "confounderNotes": insight.confounder_notes,
        "evidenceCount": outcome.evidence.len(),
    });
    if json {
    return CommandResult::with_exit(Vec::new(), payload, EXIT_SUCCESS);
    }
    let lines = vec![
        format!(
            "insight={:?} hypothesis={:?}",
            insight.insight_uuid.clone().unwrap_or_default(),
            insight.hypothesis.clone().unwrap_or_default(),
        ),
        format!(
            "baseline_window={:?}..{:?} comparison_window={:?}..{:?}",
            insight.baseline_window_start.clone().unwrap_or_default(),
            insight.baseline_window_end.clone().unwrap_or_default(),
            insight.comparison_window_start.clone().unwrap_or_default(),
            insight.comparison_window_end.clone().unwrap_or_default(),
        ),
        format!(
            "confounders={} evidence_count={}",
            if insight.confounder_notes.is_some() { "stored verbatim" } else { "none" },
            outcome.evidence.len(),
        ),
        "note: the insight records the stated hypothesis and windows verbatim; outcomes are routed to human review".to_string(),
    ];
    CommandResult::ok(lines, payload)
}
fn render_proposal(outcome: &ProposalOutcome, json: bool) -> CommandResult {
    let proposal = &outcome.proposal;
    let payload = serde_json::json!({
        "proposalUuid": proposal.proposal_uuid,
        "insightUuid": proposal.insight_uuid,
        "baselineContentVersionUuid": proposal.baseline_content_version_uuid,
        "targetContentVersionUuid": proposal.target_content_version_uuid,
        "status": proposal.status,
        "limitations": proposal.limitations,
    });
    if json {
    return CommandResult::with_exit(Vec::new(), payload, EXIT_SUCCESS);
    }
    let lines = vec![
        format!(
            "proposal={:?} status={:?} (routed to human review; no agent path accepts it)",
            proposal.proposal_uuid.clone().unwrap_or_default(),
            proposal.status.clone().unwrap_or_default(),
        ),
        format!(
            "binds insight={:?} baseline={:?} target={:?}",
            proposal.insight_uuid.clone().unwrap_or_default(),
            proposal.baseline_content_version_uuid.clone().unwrap_or_default(),
            proposal.target_content_version_uuid.clone().unwrap_or_default(),
        ),
        format!(
            "limitations={}",
            if proposal.limitations.is_some() { "stored verbatim" } else { "none" },
        ),
    ];
    CommandResult::ok(lines, payload)
}

use crate::performance::{InsightOutcome, ObservationOutcome, ProposalOutcome};

use crate::gateway::website_engine::{
    CreateContentInsightArgs, CreateEnhancementProposalArgs, RecordGeoObservationArgs,
};

/// The engine's persisted-exactly observation statuses (plan §8:
/// unavailability is never converted into a score or a zero).
const OBSERVATION_STATUSES: [&str; 4] =
    ["cited", "not-observed", "unavailable", "not-checked"];

fn run_performance(runtime: &Runtime, cmd: &PerformanceCmd) -> Result<CommandResult, WmsError> {
    match cmd {
        PerformanceCmd::Observe {
            site,
            query_cohort,
            status,
            citation_refs,
            locale,
            surface,
            observed_at,
            evidence_notes,
            apply,
            json,
        } => {
            if !OBSERVATION_STATUSES.contains(&status.as_str()) {
                return Err(WmsError::InvalidInput(format!(
                    "status must be one of ['cited', 'not-observed', 'unavailable', \
                     'not-checked']; got {status:?}"
                )));
            }
            let citations = split_csv_list(citation_refs, "--citation-refs")?;
            let notes = match evidence_notes.as_deref() {
                Some(raw) => Some(parse_json_arg(raw, "evidence notes")?),
                None => None,
            };
            if !*apply {
                return Ok(CommandResult::ok(
                    vec![
                        preview_header(),
                        "operation: recordGeoObservation (status is persisted exactly)".to_string(),
                        format!("observation: site={site} cohort={query_cohort:?} status={status:?}"),
                        format!("citations: [{}] notes: {}", citations.join(","), notes.is_some()),
                    ],
                    serde_json::json!({
                        "mode": "preview",
                        "operation": "recordGeoObservation",
                        "status": status,
                        "citationRefs": citations,
                    }),
                ));
            }
            let tokio = tokio_blocking();
            let outcome = tokio.block_on(async {
                runtime
                    .performance
                    .record_observation(RecordGeoObservationArgs {
                        site_uuid: site.clone(),
                        query_cohort: query_cohort.clone(),
                        status: status.clone(),
                        citation_refs: citations.clone(),
                        locale: locale.clone(),
                        surface: surface.clone(),
                        observed_at: observed_at.clone(),
                        evidence_notes: notes,
                    })
                    .await
            })?;
            Ok(render_observation(&outcome, *json))
        }
        PerformanceCmd::Insight {
            site,
            hypothesis,
            observation_uuids,
            metrics_snapshot_uuids,
            baseline_window_start,
            baseline_window_end,
            comparison_window_start,
            comparison_window_end,
            baseline_version,
            confounder_notes,
            apply,
            json,
        } => {
            let hypothesis = hypothesis.trim().to_string();
            if hypothesis.is_empty() {
                return Err(WmsError::InvalidInput("hypothesis must be non-empty".to_string()));
            }
            let observations = split_csv_list(observation_uuids, "--observation-uuids")?;
            if observations.is_empty() {
                return Err(WmsError::InvalidInput(
                    "an insight must reference at least one recorded geo observation \
                     (--observation-uuids)"
                        .to_string(),
                ));
            }
            let metrics = split_csv_list(metrics_snapshot_uuids, "--metrics-snapshot-uuids")?;
            let confounders = match confounder_notes.as_deref() {
                Some(raw) => Some(parse_json_arg(raw, "confounder notes")?),
                None => None,
            };
            if !*apply {
                return Ok(CommandResult::ok(
                    vec![
                        preview_header(),
                        "operation: createContentInsight (windows and confounder notes stored \
                         verbatim)"
                            .to_string(),
                        format!("insight: site={site} hypothesis={hypothesis:?}"),
                        format!(
                            "evidence: observations=[{}] metrics=[{}]",
                            observations.join(","),
                            metrics.join(","),
                        ),
                        format!(
                            "windows: baseline={baseline_window_start:?}..{baseline_window_end:?} \
                             comparison={comparison_window_start:?}..{comparison_window_end:?}"
                        ),
                    ],
                    serde_json::json!({
                        "mode": "preview",
                        "operation": "createContentInsight",
                        "observationUuids": observations,
                        "metricsSnapshotUuids": metrics,
                    }),
                ));
            }
            let tokio = tokio_blocking();
            let outcome = tokio.block_on(async {
                runtime
                    .performance
                    .build_insight(CreateContentInsightArgs {
                        site_uuid: site.clone(),
                        hypothesis: hypothesis.clone(),
                        geo_observation_uuids: observations.clone(),
                        metrics_snapshot_uuids: metrics.clone(),
                        baseline_window_start: baseline_window_start.clone(),
                        baseline_window_end: baseline_window_end.clone(),
                        comparison_window_start: comparison_window_start.clone(),
                        comparison_window_end: comparison_window_end.clone(),
                        baseline_content_version_uuid: baseline_version.clone(),
                        confounder_notes: confounders,
                    })
                    .await
            })?;
            Ok(render_insight(&outcome, *json))
        }
        PerformanceCmd::Propose {
            site,
            insight,
            baseline_version,
            proposed_text,
            target_version,
            limitations,
            apply,
            json,
        } => {
            let text = read_text_arg(proposed_text, "proposed text")?;
            let text = text.trim().to_string();
            if text.is_empty() {
                return Err(WmsError::InvalidInput("proposed_text must be non-empty".to_string()));
            }
            let limits = match limitations.as_deref() {
                Some(raw) => Some(parse_json_arg(raw, "limitations")?),
                None => None,
            };
            if !*apply {
                return Ok(CommandResult::ok(
                    vec![
                        preview_header(),
                        "operation: createEnhancementProposal (an evidence-bound draft routed to \
                         human review; no command accepts it)"
                            .to_string(),
                        format!("proposal: site={site} insight={insight:?}"),
                        format!("binds: baseline={baseline_version:?} target={target_version:?}"),
                        format!("proposed_text: {} chars, limitations: {}", text.len(), limits.is_some()),
                    ],
                    serde_json::json!({
                        "mode": "preview",
                        "operation": "createEnhancementProposal",
                        "insightUuid": insight,
                        "baselineContentVersionUuid": baseline_version,
                    }),
                ));
            }
            let tokio = tokio_blocking();
            let outcome = tokio.block_on(async {
                runtime
                    .performance
                    .propose_enhancement(CreateEnhancementProposalArgs {
                        site_uuid: site.clone(),
                        insight_uuid: insight.clone(),
                        baseline_content_version_uuid: baseline_version.clone(),
                        proposed_text: text,
                        target_content_version_uuid: target_version.clone(),
                        limitations: limits,
                    })
                    .await
            })?;
            Ok(render_proposal(&outcome, *json))
        }
    }
}

// -- social group (contract v0.7, E-09) --------------------------------------

use serde_json::Value;
use crate::gateway::website_engine::{
    BeginSocialPublicationArgs, CreateSocialPostDraftArgs, FreezeSocialPostVersionArgs,
    SocialPublication,
};

const SOCIAL_RESULTS: [&str; 3] = ["posted", "failed", "unknown"];
const SOCIAL_FINDINGS: [&str; 3] = ["posted", "not-found", "still-ambiguous"];

fn render_social_publication(publication: &SocialPublication, json: bool) -> CommandResult {
    let payload = serde_json::json!({
        "publicationUuid": publication.publication_uuid,
        "versionUuid": publication.version_uuid,
        "draftUuid": publication.draft_uuid,
        "destination": publication.destination,
        "platform": publication.platform,
        "postHash": publication.post_hash,
        "status": publication.status,
        "outcome": publication.outcome,
        "providerRefs": publication.provider_refs,
        "reconciliation": publication.reconciliation,
        "fenceTokenHash": publication.fence_token_hash,
    });
    if json {
    return CommandResult::with_exit(Vec::new(), payload, EXIT_SUCCESS);
    }
    let lines = vec![
        format!(
            "publication={:?} status={:?} outcome={:?} destination={:?}",
            publication.publication_uuid.clone().unwrap_or_default(),
            publication.status.clone().unwrap_or_default(),
            publication.outcome.clone().unwrap_or_default(),
            publication.destination.clone().unwrap_or_default(),
        ),
        format!(
            "version={:?} postHash={:?} providerRefs=[{}]",
            publication.version_uuid.clone().unwrap_or_default(),
            publication.post_hash.clone().unwrap_or_default(),
            publication
                .provider_refs
                .clone()
                .unwrap_or_default()
                .join(","),
        ),
    ];
    CommandResult::ok(lines, payload)
}

fn run_social(runtime: &Runtime, cmd: &SocialCmd) -> Result<CommandResult, WmsError> {
    let tokio = tokio_blocking();
    match cmd {
        SocialCmd::Draft {
            site,
            platform,
            body,
            media_refs,
            link_metadata,
            apply,
            json,
        } => {
            let body = read_text_arg(body, "body")?;
            let refs = split_csv_list(media_refs, "--media-refs")?;
            let link_metadata = match link_metadata.as_deref() {
                Some(raw) => Some(parse_json_arg(raw, "link metadata")?),
                None => None,
            };
            if !*apply {
                return Ok(CommandResult::ok(
                    vec![
                        preview_header(),
                        "operation: createSocialPostDraft (authoring needs no human decision)".to_string(),
                        format!(
                            "draft: site={site} platform={platform} mediaRefs=[{}]",
                            refs.join(",")
                        ),
                        format!(
                            "body: {} chars; link metadata: {}",
                            body.chars().count(),
                            link_metadata.is_some()
                        ),
                    ],
                    serde_json::json!({
                        "mode": "preview",
                        "operation": "createSocialPostDraft",
                        "siteUuid": site,
                        "platform": platform,
                    }),
                ));
            }
            let draft = tokio.block_on(async {
                runtime
                    .social
                    .create_draft(CreateSocialPostDraftArgs {
                        site_uuid: site.clone(),
                        platform: platform.clone(),
                        body,
                        media_refs: refs,
                        link_metadata,
                    })
                    .await
            })?;
            let payload = serde_json::json!({
                "draftUuid": draft.draft_uuid,
                "siteUuid": draft.site_uuid,
                "platform": draft.platform,
                "status": draft.status,
                "revision": draft.revision,
            });
            if *json {
                return Ok(CommandResult::with_exit(Vec::new(), payload, EXIT_SUCCESS));
            }
            let lines = vec![
                format!(
                    "draft={:?} status={:?} platform={:?} revision={}",
                    draft.draft_uuid.clone().unwrap_or_default(),
                    draft.status.clone().unwrap_or_default(),
                    draft.platform.clone().unwrap_or_default(),
                    draft.revision.clone().unwrap_or_default(),
                ),
                "(next: wms social freeze --draft <uuid> to bind the exact post hash for review)".to_string(),
            ];
            Ok(CommandResult::ok(lines, payload))
        }
        SocialCmd::Freeze {
            draft,
            expected_draft_revision,
            apply,
            json,
        } => {
            if !*apply {
                return Ok(CommandResult::ok(
                    vec![
                        preview_header(),
                        "operation: freezeSocialPostVersion (freezing submits the review request; the decision stays human)".to_string(),
                        format!("freeze: draft={draft} expectedRevision={expected_draft_revision:?}"),
                    ],
                    serde_json::json!({
                        "mode": "preview",
                        "operation": "freezeSocialPostVersion",
                        "draftUuid": draft,
                    }),
                ));
            }
            let (version, replayed) = tokio.block_on(async {
                runtime
                    .social
                    .freeze_draft(FreezeSocialPostVersionArgs {
                        draft_uuid: draft.clone(),
                        expected_draft_revision: *expected_draft_revision,
                    })
                    .await
            })?;
            let payload = serde_json::json!({
                "versionUuid": version.version_uuid,
                "draftUuid": version.draft_uuid,
                "postHash": version.post_hash,
                "platform": version.platform,
                "replayed": replayed,
            });
            if *json {
                return Ok(CommandResult::with_exit(Vec::new(), payload, EXIT_SUCCESS));
            }
            let lines = vec![
                format!(
                    "version={:?} postHash={:?} replayed={}",
                    version.version_uuid.clone().unwrap_or_default(),
                    version.post_hash.clone().unwrap_or_default(),
                    replayed,
                ),
                "(decisions bind this post hash; a later draft edit freezes to a different hash and voids prior authorization)".to_string(),
            ];
            Ok(CommandResult::ok(lines, payload))
        }
        SocialCmd::Begin {
            version,
            post_hash,
            destination,
            state_dir,
            apply,
            json,
        } => {
            if !*apply {
                return Ok(CommandResult::ok(
                    vec![
                        preview_header(),
                        "operation: beginSocialPublication (engine-gated on the recorded human decision for the exact post hash AND destination)".to_string(),
                        format!(
                            "begin: version={version} destination={destination} expectedPostHash={post_hash}"
                        ),
                    ],
                    serde_json::json!({
                        "mode": "preview",
                        "operation": "beginSocialPublication",
                        "versionUuid": version,
                        "destination": destination,
                    }),
                ));
            }
            let claim = tokio.block_on(async {
                runtime
                    .social
                    .begin_publication(BeginSocialPublicationArgs {
                        version_uuid: version.clone(),
                        destination: destination.clone(),
                        expected_post_hash: post_hash.clone(),
                    })
                    .await
            })?;
            let publication = &claim.publication;
            if let (Some(publication_uuid), Some(fence_token)) = (
                publication.publication_uuid.as_deref(),
                publication.fence_token.as_deref(),
            ) {
                save_fence_token(state_dir, publication_uuid, fence_token)?;
            }
            let payload = serde_json::json!({
                "publicationUuid": publication.publication_uuid,
                "versionUuid": publication.version_uuid,
                "destination": publication.destination,
                "platform": publication.platform,
                "status": publication.status,
                "fenceTokenHash": publication.fence_token_hash,
                "replayed": claim.replayed,
            });
            if *json {
                return Ok(CommandResult::with_exit(Vec::new(), payload, EXIT_SUCCESS));
            }
            let lines = vec![
                format!(
                    "publication={:?} status={:?} destination={:?} replayed={}",
                    publication.publication_uuid.clone().unwrap_or_default(),
                    publication.status.clone().unwrap_or_default(),
                    publication.destination.clone().unwrap_or_default(),
                    claim.replayed,
                ),
                format!(
                    "fence token persisted (never rendered) to {}",
                    fence_state_path(state_dir).display(),
                ),
            ];
            Ok(CommandResult::ok(lines, payload))
        }
        SocialCmd::Observe {
            publication,
            fence,
            state_dir,
            result,
            provider_refs,
            observation,
            apply,
            json,
        } => {
            if !SOCIAL_RESULTS.contains(&result.as_str()) {
                return Err(WmsError::InvalidInput(format!(
                    "result must be one of {SOCIAL_RESULTS:?}; got {result:?}"
                )));
            }
            let refs = split_csv_list(provider_refs, "--provider-refs")?;
            let observation = parse_json_arg(observation, "observation")?;
            if !*apply {
                return Ok(CommandResult::ok(
                    vec![
                        preview_header(),
                        "operation: recordSocialPublicationObservation (result is persisted exactly; unknown parks, never an auto-failure)".to_string(),
                        format!(
                            "observe: publication={publication} result={result} providerRefs=[{}]",
                            refs.join(",")
                        ),
                    ],
                    serde_json::json!({
                        "mode": "preview",
                        "operation": "recordSocialPublicationObservation",
                        "publicationUuid": publication,
                        "result": result,
                    }),
                ));
            }
            let token = resolve_fence(state_dir, publication, fence)?;
            let updated = tokio.block_on(async {
                runtime
                    .social
                    .observe(publication, Some(&token), result, refs.clone(), &observation)
                    .await
            })?;
            let mut render = render_social_publication(&updated, *json);
            if result == "unknown" {
                // Exit stays 0: the observation recorded; the PARKED
                // state is handed to the operator for reconciliation.
                render
                    .lines
                    .push(format!(
                        "parked: publication {publication} is pending_reconciliation; reconcile before any fenced retry",
                    ));
            }
            Ok(render)
        }
        SocialCmd::Reconcile {
            publication,
            fence,
            state_dir,
            finding,
            provider_refs,
            evidence,
            apply,
            json,
        } => {
            if !SOCIAL_FINDINGS.contains(&finding.as_str()) {
                return Err(WmsError::InvalidInput(format!(
                    "finding must be one of {SOCIAL_FINDINGS:?}; got {finding:?}"
                )));
            }
            let refs = split_csv_list(provider_refs, "--provider-refs")?;
            let evidence = match evidence.as_deref() {
                Some(raw) => Some(parse_json_arg(raw, "evidence")?),
                None => None,
            };
            if !*apply {
                return Ok(CommandResult::ok(
                    vec![
                        preview_header(),
                        "operation: reconcileSocialPublication (posted resolves; not-found and still-ambiguous STAY pending with the finding recorded)".to_string(),
                        format!(
                            "reconcile: publication={publication} finding={finding} providerRefs=[{}]",
                            refs.join(",")
                        ),
                    ],
                    serde_json::json!({
                        "mode": "preview",
                        "operation": "reconcileSocialPublication",
                        "publicationUuid": publication,
                        "finding": finding,
                    }),
                ));
            }
            let token = resolve_fence(state_dir, publication, fence)?;
            let updated = tokio.block_on(async {
                runtime
                    .social
                    .reconcile(publication, Some(&token), finding, refs, evidence)
                    .await
            })?;
            let mut render = render_social_publication(&updated, *json);
            if updated.status.as_deref() == Some("pending_reconciliation") {
                render.exit_code = EXIT_PENDING_RECONCILIATION;
                if let Some(map) = render.payload.as_mut().and_then(Value::as_object_mut) {
                    map.insert("parked".to_string(), serde_json::json!(true));
                }
                render
                    .lines
                    .push(format!(
                        "parked: publication {publication} stays pending_reconciliation ({finding} cannot prove the write landed); exit {}",
                        render.exit_code,
                    ));
            }
            if *json {
                return Ok(CommandResult::with_exit(
                    Vec::new(),
                    render.payload.unwrap_or(serde_json::json!({})),
                    render.exit_code,
                ));
            }
            Ok(render)
        }
    }
}
