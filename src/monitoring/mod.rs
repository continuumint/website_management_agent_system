//! Agent monitoring surface (plan §7, A-07): paused-by-default
//! schedule runtime with evidence-only sweeps.
//!
//! Three schedules are registered in the agent's monitoring registry,
//! mirroring the engine's paused-registry pattern (E-03): a schedule
//! exists but does nothing until an operator explicitly enables it
//! for this session, and the enable/disable action is recorded. A run
//! of an enabled schedule is a read: it derives findings from
//! recorded engine rows. It never publishes, never completes a parked
//! write, and never re-dispatches a reconciliation; reconciliation
//! stays the existing explicit reconcile commands.
//!
//! Honesty rule (E-ANA-01): findings derive only from recorded data
//! (metrics snapshot windows and completeness flags, GEO observation
//! timestamps, parked reconciliation states). Missing or absent data
//! is reported as missing; nothing here synthesizes a value, a
//! window, or a threshold. Without a configured staleness threshold
//! the stale check says `not configured` instead of picking a silent
//! default.

use std::collections::BTreeMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::exit_codes::WmsError;
use crate::gateway::website_engine::{
    DeployRunsByManifestArgs, GeoObservationListArgs, MetricsSnapshot, MetricsSnapshotListArgs,
    LeadHandoffListArgs, ReleaseManifestListArgs,
    SocialPostDraftsBySiteArgs, SocialPostVersionsByDraftArgs, SocialPublicationsByVersionArgs,
    WebsiteEngineClient,
};
use crate::release::{phase_of, DeployRunPhase};

/// The registered schedule ids (plan §7 Monitoring row).
pub const FRESHNESS_CHECK: &str = "freshness-check";
pub const STALE_SOURCE_CHECK: &str = "stale-source-check";
pub const RECOVERY_SWEEP: &str = "recovery-sweep";

/// The monitoring registry: every schedule starts paused.
pub const REGISTERED_SCHEDULES: [(&str, &str); 3] = [
    (
        FRESHNESS_CHECK,
        "per-source freshness over recorded metrics snapshot windows and GEO observation timestamps",
    ),
    (
        STALE_SOURCE_CHECK,
        "sources flagged incomplete (complete=false / non-empty missingSources) or older than a configured threshold",
    ),
    (
        RECOVERY_SWEEP,
        "evidence-only enumeration of parked reconciliation states across release, social and marketing handoffs",
    ),
];

/// One schedule's persisted state (schedule-id keyed JSON in the
/// monitoring state file, like the fence-token state file).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScheduleState {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled_at: Option<String>,
}

/// One registered schedule with its current state (paused by default).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisteredSchedule {
    pub schedule_id: String,
    pub description: String,
    pub default_state: &'static str,
    pub state: ScheduleState,
}

/// One per-source freshness reading.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FreshnessReading {
    pub snapshot_uuid: String,
    pub source: String,
    /// The recorded `windowEnd` verbatim; `null` when none was
    /// recorded. Absence is never turned into a window.
    pub window_end: Option<String>,
    /// Seconds between the recorded window end and the check time,
    /// present only when a window was recorded and parses.
    pub age_seconds: Option<i64>,
    /// `recorded` when a window end was recorded, `no-window` when it
    /// was not recorded, `unparsable-window` when it carries no
    /// parseable timestamp. Nothing synthesizes either of the latter.
    pub freshness: &'static str,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FreshnessReport {
    pub site_uuid: String,
    pub snapshots: Vec<FreshnessReading>,
    pub observations: Vec<GEOFreshness>,
}

/// One GEO-observation freshness reading.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GEOFreshness {
    pub observation_uuid: String,
    pub status: String,
    pub observed_at: Option<String>,
    pub age_seconds: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StaleFlag {
    pub snapshot_uuid: String,
    pub source: String,
    pub complete: Option<bool>,
    pub missing_sources: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StaleReport {
    pub site_uuid: String,
    /// The threshold as configured on the run, or the explicit string
    /// `not configured` when none was given (never a silent default).
    pub stale_after_hours: serde_json::Value,
    pub flagged: Vec<StaleFlag>,
}

/// One parked reconciliation pointer: an explicit coordinate locating
/// the parked row. Never a resolution and never a retry.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SweepFinding {
    pub surface: &'static str,
    pub subject_uuid: String,
    pub site_uuid: Option<String>,
    pub state: Option<String>,
    pub pointer: serde_json::Value,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SweepReport {
    pub site_uuid: Option<String>,
    pub release: Vec<SweepFinding>,
    pub social: Vec<SweepFinding>,
    pub marketing: Vec<SweepFinding>,
    /// Count of parked rows found; findings are the expected product
    /// (exit 0 with `--json` carrying them), never a failure.
    pub total_findings: i64,
}

/// Agent monitoring operations over the typed engine client. Every
/// check is a query; the only state this runtime persists is the
/// schedule registry's own enable/disable record.
pub struct MonitoringRuntime {
    client: WebsiteEngineClient,
    /// Persisted schedule state (loaded from the monitoring state
    /// file); paused by default.
    schedules: Mutex<BTreeMap<String, ScheduleState>>,
}

/// An ISO-8601 `Z` timestamp of the engine's recorded form parsed to
/// unix seconds (engine form: `YYYY-MM-DDTHH:MM:SS[.fff]Z`).
fn parse_iso_z(text: &str) -> Option<i64> {
    let trimmed = text.trim();
    let (date, time) = trimmed.split_once('T')?;
    let time = time.strip_suffix('Z')?;
    let (hms, _) = match time.split_once('.') {
        Some((hms, fraction)) => (hms, fraction.len()),
        None => (time, 0),
    };
    let mut date_parts = date.split('-');
    let year: i64 = date_parts.next()?.parse().ok()?;
    let month: i64 = date_parts.next()?.parse().ok()?;
    let day: i64 = date_parts.next()?.parse().ok()?;
    let mut time_parts = hms.split(':');
    let hour: i64 = time_parts.next()?.parse().ok()?;
    let minute: i64 = time_parts.next()?.parse().ok()?;
    let second: i64 = time_parts.next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second)
}

/// Howard Hinnant's `days_from_civil` for a proleptic Gregorian date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Inverse of `days_from_civil` (proleptic Gregorian).
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn wall_clock_rfc3339() -> (i64, String) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    let days = now.div_euclid(86_400);
    let secs = now.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let stamp = format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        secs / 3_600,
        (secs % 3_600) / 60,
        secs % 60
    );
    (now, stamp)
}

impl MonitoringRuntime {
    pub fn new(client: WebsiteEngineClient, schedules: BTreeMap<String, ScheduleState>) -> Self {
        Self {
            client,
            schedules: Mutex::new(schedules),
        }
    }

    /// The persisted schedule map (the CLI writes it back to the
    /// monitoring state file after an enable/disable).
    pub fn schedule_state(&self) -> BTreeMap<String, ScheduleState> {
        self.schedules.lock().expect("schedule state").clone()
    }

    /// Every registered schedule with its current state.
    pub fn list_schedules(&self) -> Vec<RegisteredSchedule> {
        let state = self.schedules.lock().expect("schedule state");
        REGISTERED_SCHEDULES
            .iter()
            .map(|(id, description)| RegisteredSchedule {
                schedule_id: (*id).to_string(),
                description: (*description).to_string(),
                default_state: "PAUSED",
                state: state.get(*id).cloned().unwrap_or_default(),
            })
            .collect()
    }

    fn require_registered(schedule_id: &str) -> Result<(), WmsError> {
        if REGISTERED_SCHEDULES.iter().any(|(id, _)| *id == schedule_id) {
            Ok(())
        } else {
            let registered = REGISTERED_SCHEDULES
                .iter()
                .map(|(id, _)| (*id).to_string())
                .collect::<Vec<_>>()
                .join(", ");
            Err(WmsError::InvalidInput(format!(
                "unknown schedule {schedule_id:?}; registered schedules are {registered}"
            )))
        }
    }

    /// Record an explicit operator enable against this session. The
    /// schedule must be registered; enabling is never inferred.
    pub fn enable(&self, schedule_id: &str) -> Result<ScheduleState, WmsError> {
        Self::require_registered(schedule_id)?;
        let now = wall_clock_rfc3339().1;
        let mut schedules = self.schedules.lock().expect("schedule state");
        let state = schedules.entry(schedule_id.to_string()).or_default();
        state.enabled = true;
        state.enabled_at = Some(now);
        Ok(state.clone())
    }

    /// Record an explicit operator disable (back to the pause).
    pub fn disable(&self, schedule_id: &str) -> Result<ScheduleState, WmsError> {
        Self::require_registered(schedule_id)?;
        let now = wall_clock_rfc3339().1;
        let mut schedules = self.schedules.lock().expect("schedule state");
        let state = schedules.entry(schedule_id.to_string()).or_default();
        state.enabled = false;
        state.enabled_at = None;
        state.disabled_at = Some(now);
        Ok(state.clone())
    }

    /// The run guard: a schedule not enabled for this session refuses
    /// (CLI exit 1) with the paused message.
    pub fn require_enabled(&self, schedule_id: &str) -> Result<(), WmsError> {
        Self::require_registered(schedule_id)?;
        let enabled = self
            .schedules
            .lock()
            .expect("schedule state")
            .get(schedule_id)
            .map(|state| state.enabled)
            .unwrap_or(false);
        if enabled {
            Ok(())
        } else {
            Err(WmsError::InvalidInput(format!(
                "schedule {schedule_id:?} is PAUSED; enable it explicitly with `wms monitoring enable --schedule {schedule_id}` before running it"
            )))
        }
    }

    /// Freshness over recorded measurement rows: per metrics snapshot
    /// the recorded `windowEnd` (absence reported as `no-window`,
    /// never invented) and per GEO observation the recorded
    /// `observedAt` timestamp. Reads only.
    pub async fn freshness_check(&self, site_uuid: &str) -> Result<FreshnessReport, WmsError> {
        let now = wall_clock_rfc3339().0;
        let snapshots = self
            .client
            .metrics_snapshot_list(MetricsSnapshotListArgs {
                site_uuid: Some(site_uuid.to_string()),
                source: None,
                page_number: None,
                limit: None,
            })
            .await?;
        let readings = snapshots
            .metrics_snapshot_list
            .unwrap_or_default()
            .iter()
            .map(|snapshot| freshness_reading(snapshot, now))
            .collect();
        let observations = self
            .client
            .geo_observation_list(GeoObservationListArgs {
                site_uuid: Some(site_uuid.to_string()),
                status: None,
                page_number: None,
                limit: None,
            })
            .await?;
        let observation_readings = observations
            .geo_observation_list
            .unwrap_or_default()
            .iter()
            .map(|observation| GEOFreshness {
                observation_uuid: observation.observation_uuid.clone().unwrap_or_default(),
                status: observation.status.clone().unwrap_or_default(),
                observed_at: observation.observed_at.clone(),
                age_seconds: observation
                    .observed_at
                    .as_deref()
                    .and_then(parse_iso_z)
                    .map(|observed| now - observed),
            })
            .collect();
        Ok(FreshnessReport {
            site_uuid: site_uuid.to_string(),
            snapshots: readings,
            observations: observation_readings,
        })
    }

    /// Stale-source check over recorded snapshots. Incompleteness is
    /// the recorded `complete=false` flag and non-empty
    /// `missingSources` list (E-ANA-01 vocabulary). Age staleness is
    /// flagged ONLY under an explicitly configured threshold; with
    /// none, the report says `not configured` and no age flag fires.
    pub async fn stale_source_check(
        &self,
        site_uuid: &str,
        stale_after_hours: Option<i64>,
    ) -> Result<StaleReport, WmsError> {
        let now = wall_clock_rfc3339().0;
        let snapshots = self
            .client
            .metrics_snapshot_list(MetricsSnapshotListArgs {
                site_uuid: Some(site_uuid.to_string()),
                source: None,
                page_number: None,
                limit: None,
            })
            .await?;
        let threshold_seconds = stale_after_hours.map(|hours| hours * 3_600);
        let mut flagged = Vec::new();
        for snapshot in snapshots.metrics_snapshot_list.unwrap_or_default() {
            let complete = snapshot.complete;
            let missing_sources = snapshot.missing_sources.clone().unwrap_or_default();
            let window_age = snapshot
                .window_end
                .as_deref()
                .and_then(parse_iso_z)
                .map(|end| now - end);
            let mut reasons = Vec::new();
            if complete == Some(false) {
                reasons.push("complete=false");
            }
            if !missing_sources.is_empty() {
                reasons.push("missing-sources");
            }
            if let (Some(age), Some(threshold)) = (window_age, threshold_seconds) {
                if age > threshold {
                    reasons.push("stale-window");
                }
            }
            if !reasons.is_empty() {
                flagged.push(StaleFlag {
                    snapshot_uuid: snapshot.snapshot_uuid.clone().unwrap_or_default(),
                    source: snapshot.source.clone().unwrap_or_default(),
                    complete,
                    missing_sources,
                });
            }
        }
        Ok(StaleReport {
            site_uuid: site_uuid.to_string(),
            stale_after_hours: match stale_after_hours {
                Some(hours) => serde_json::Value::from(hours),
                None => serde_json::Value::from("not configured"),
            },
            flagged,
        })
    }

    /// Evidence-only sweep of parked reconciliation rows across
    /// release deploy runs, social publications and lead handoffs.
    /// Every client call here is a query: the sweep never calls a
    /// mutation, so a parked row found is recorded as a pointer for
    /// the operator and nothing else changes.
    pub async fn recovery_sweep(&self, site_uuid: Option<String>) -> Result<SweepReport, WmsError> {
        let mut report = SweepReport {
            site_uuid: site_uuid.clone(),
            ..SweepReport::default()
        };
        report.release = self.sweep_release().await?;
        report.social = self.sweep_social().await?;
        report.marketing = self.sweep_marketing().await?;
        report.total_findings =
            (report.release.len() + report.social.len() + report.marketing.len()) as i64;
        Ok(report)
    }

    async fn sweep_release(&self) -> Result<Vec<SweepFinding>, WmsError> {
        let manifests = self
            .client
            .release_manifest_list(ReleaseManifestListArgs {
                status: None,
                page_number: None,
                limit: None,
            })
            .await?;
        let mut findings = Vec::new();
        for manifest in manifests.release_manifest_list.unwrap_or_default() {
            let manifest_uuid = manifest.manifest_uuid.clone().unwrap_or_default();
            if manifest_uuid.is_empty() {
                continue;
            }
            let runs = self
                .client
                .deploy_runs_by_manifest(DeployRunsByManifestArgs {
                    manifest_uuid: manifest_uuid.clone(),
                    page_number: None,
                    limit: None,
                })
                .await?;
            for run in runs.deploy_run_list.unwrap_or_default() {
                if phase_of(&run) == DeployRunPhase::PendingReconciliation {
                    findings.push(SweepFinding {
                        surface: "release",
                        subject_uuid: run.deploy_run_uuid.clone().unwrap_or_default(),
                        site_uuid: run.site_uuid.clone(),
                        state: run.status.clone(),
                        pointer: serde_json::json!({
                            "deployRunUuid": run.deploy_run_uuid,
                            "manifestUuid": manifest_uuid,
                            "outcome": run.outcome,
                        }),
                    });
                }
            }
        }
        Ok(findings)
    }

    async fn sweep_social(&self) -> Result<Vec<SweepFinding>, WmsError> {
        // The engine indexes publications per (draft -> version), so
        // the sweep walks the engine's own indexing paths.
        let drafts = self
            .client
            .social_post_drafts_by_site(SocialPostDraftsBySiteArgs {
                site_uuid: None,
                page_number: None,
                limit: None,
            })
            .await?;
        let mut findings = Vec::new();
        for draft in drafts.social_post_draft_list.unwrap_or_default() {
            let draft_uuid = draft.draft_uuid.clone().unwrap_or_default();
            if draft_uuid.is_empty() {
                continue;
            }
            let versions = self
                .client
                .social_post_versions_by_draft(SocialPostVersionsByDraftArgs {
                    draft_uuid: draft_uuid.clone(),
                    page_number: None,
                    limit: None,
                })
                .await?;
            for version in versions.social_post_version_list.unwrap_or_default() {
                let version_uuid = version.version_uuid.clone().unwrap_or_default();
                if version_uuid.is_empty() {
                    continue;
                }
                let publications = self
                    .client
                    .social_publications_by_version(SocialPublicationsByVersionArgs {
                        version_uuid: version_uuid.clone(),
                        page_number: None,
                        limit: None,
                    })
                    .await?;
                for publication in publications.social_publication_list.unwrap_or_default() {
                    if publication.status.as_deref() == Some("pending_reconciliation") {
                        findings.push(SweepFinding {
                            surface: "social",
                            subject_uuid: publication.publication_uuid.clone().unwrap_or_default(),
                            site_uuid: publication.site_uuid.clone(),
                            state: publication.status.clone(),
                            pointer: serde_json::json!({
                                "publicationUuid": publication.publication_uuid,
                                "versionUuid": version_uuid,
                                "destination": publication.destination,
                            }),
                        });
                    }
                }
            }
        }
        Ok(findings)
    }

    async fn sweep_marketing(&self) -> Result<Vec<SweepFinding>, WmsError> {
        let handoffs = self
            .client
            .lead_handoff_list(LeadHandoffListArgs {
                recovery_state: Some("PendingReconciliation".to_string()),
                session_uuid: None,
                site_uuid: None,
                page_number: None,
                limit: None,
            })
            .await?;
        Ok(handoffs
            .lead_handoff_list
            .unwrap_or_default()
            .into_iter()
            .map(|handoff| SweepFinding {
                surface: "marketing",
                subject_uuid: handoff.handoff_uuid.clone().unwrap_or_default(),
                site_uuid: handoff.site_uuid.clone(),
                state: handoff.recovery_state.clone(),
                pointer: serde_json::json!({
                    "handoffUuid": handoff.handoff_uuid,
                    "sessionUuid": handoff.session_uuid,
                }),
            })
            .collect())
    }
}

fn freshness_reading(snapshot: &MetricsSnapshot, now: i64) -> FreshnessReading {
    let window_end = snapshot.window_end.clone();
    let (age_seconds, freshness) = match window_end.as_deref() {
        None => (None, "no-window"),
        Some(text) => match parse_iso_z(text) {
            Some(end) => (Some(now - end), "recorded"),
            None => (None, "unparsable-window"),
        },
    };
    FreshnessReading {
        snapshot_uuid: snapshot.snapshot_uuid.clone().unwrap_or_default(),
        source: snapshot.source.clone().unwrap_or_default(),
        window_end,
        age_seconds,
        freshness,
    }
}
