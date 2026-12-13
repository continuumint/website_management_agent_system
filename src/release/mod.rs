//! Agent release surface (contract v0.4, A-05, E-06).
//!
//! The agent runtime is the WORKER side of the release flow. It
//! freezes manifests (proposals), drives fenced deploy claims, and
//! appends signed provider observations. The human authorization
//! itself stays on the contract v0.3 decision surface: only a person
//! in the workbench can record the approve decision that unlocks
//! `beginDeployRun`, so no decision-recording operation exists here.
//!
//! Fence discipline: the plaintext token ships exactly once in the
//! `beginDeployRun` response; the engine stores only its SHA-256. The
//! runtime keeps the plaintext token for its own renew/complete/
//! observe calls and never returns it from a later read.

use std::collections::BTreeMap;
use std::sync::Mutex;

use serde_json::Value;

use crate::config::{canonical_json, content_hash};
use crate::exit_codes::{ContractErrorCode, WmsError};
use crate::gateway::website_engine::{
    AppendProviderDeploymentArgs, BeginDeployRunArgs, CompleteDeployRunArgs, ContentVersion,
    DeployRun, DeployRunList, DeployRunsByManifestArgs, FreezeReleaseManifestArgs,
    ProviderDeployment, ReleaseItemBinding, ReleaseManifest, RenewDeployLeaseArgs,
    WebsiteEngineClient,
};
use hmac::{Hmac, Mac};
use sha2::Sha256;

/// Engine `DEPLOY_OUTCOMES` spellings for callers.
pub mod outcome {
    pub const COMPLETED: &str = "completed";
    pub const FAILED: &str = "failed";
    pub const UNKNOWN: &str = "unknown";
}

/// Release deploy lifecycle statuses mirrored from the engine.
#[derive(Debug, PartialEq, Eq)]
pub enum DeployRunPhase {
    Running,
    PendingReconciliation,
    Completed,
    Failed,
    /// Any other engine status spelling.
    Other(String),
}

impl DeployRunPhase {
    fn parse(status: Option<&str>) -> Self {
        match status {
            Some("running") => Self::Running,
            Some("pending_reconciliation") => Self::PendingReconciliation,
            Some("completed") => Self::Completed,
            Some("failed") => Self::Failed,
            Some(other) => Self::Other(other.to_string()),
            None => Self::Other(String::new()),
        }
    }
}

/// Phase a stored run for reconcile decisions; used with the
/// reconcile-state read path.
pub fn phase_of(run: &DeployRun) -> DeployRunPhase {
    DeployRunPhase::parse(run.status.as_deref())
}

/// One frozen release outcome: the stored manifest plus whether the
/// engine replayed it (`true` = an identical manifest already existed;
/// the manifest content hash dedupes).
#[derive(Debug, Clone)]
pub struct FrozenManifest {
    pub manifest: ReleaseManifest,
    pub replayed: bool,
    /// The locally computed content hash; byte-identical to the
    /// engine's `manifestHash` (engine `manifest_hash_for`).
    pub local_manifest_hash: String,
}

impl FrozenManifest {
    /// The authoritative manifest content hash.
    pub fn manifest_hash(&self) -> &str {
        self.manifest
            .manifest_hash
            .as_deref()
            .unwrap_or(self.local_manifest_hash.as_str())
    }
}

/// One claimed deploy run. The fence token is available exactly once,
/// on the claim; a replayed claim has no token to hand out.
#[derive(Debug, Clone)]
pub struct DeployClaim {
    pub run: DeployRun,
    pub replayed: bool,
}

/// Agent release operations over the typed engine client. The human
/// approve decision is recorded by a person through
/// `recordContentDecision` against the manifest's pending review
/// request; this runtime can observe that decision only through the
/// gates the engine enforces.
pub struct ReleaseRuntime {
    client: WebsiteEngineClient,
    /// Tenant HMAC key material for signing provider observations.
    hmac_secret: Vec<u8>,
    /// Plaintext fence tokens by deploy-run uuid. The engine ships the
    /// token once per claim; the runtime persists it so renew,
    /// complete and observe calls never re-mint or re-receive one.
    fences: Mutex<BTreeMap<String, String>>,
}

impl ReleaseRuntime {
    /// Present an externally held plaintext fence token for this run.
    /// The CLI persists the minted token to its local state file
    /// between invocations and hands it back here; the token is never
    /// logged, echoed, or returned from a later read.
    pub fn hold_fence(&self, deploy_run_uuid: &str, fence_token: &str) {
        self.fences
            .lock()
            .expect("fence tokens")
            .insert(deploy_run_uuid.to_string(), fence_token.to_string());
    }
    pub fn new(client: WebsiteEngineClient, hmac_secret: Vec<u8>) -> Self {
        Self {
            client,
            hmac_secret,
            fences: Mutex::new(BTreeMap::new()),
        }
    }

    /// The exact-version binding for one pinned content version: the
    /// item binds the version uuid, its 64-hex content hash and its
    /// version number.
    pub fn build_item_bindings(versions: &[ContentVersion]) -> Vec<ReleaseItemBinding> {
        versions
            .iter()
            .filter_map(|version| {
                let subject_uuid = version.version_uuid.clone()?;
                let subject_hash = version.content_hash.clone()?;
                let exact_version = version.version_no?.to_string();
                Some(ReleaseItemBinding {
                    item_type: "content_version".to_string(),
                    subject_uuid,
                    subject_hash,
                    exact_version,
                })
            })
            .collect()
    }

    /// The manifest content hash, byte-identical to the engine's
    /// `manifest_hash_for`: canonical JSON over site, target, title,
    /// and the items sorted by their exact-version binding.
    pub fn manifest_hash_for(
        site_uuid: &str,
        target_uuid: &str,
        title: &str,
        bindings: &[ReleaseItemBinding],
    ) -> String {
        let mut sorted: Vec<&ReleaseItemBinding> = bindings.iter().collect();
        sorted.sort_by_key(|item| {
            (
                item.subject_uuid.clone(),
                item.subject_hash.clone(),
                item.exact_version.clone(),
            )
        });
        content_hash(&serde_json::json!({
            "site_uuid": site_uuid,
            "target_uuid": target_uuid,
            "title": title,
            "items": sorted
                .into_iter()
                .map(|item| item_binding_json(item))
                .collect::<Vec<Value>>(),
        }))
    }

    fn canonical_item_strings(bindings: &[ReleaseItemBinding]) -> Vec<String> {
        bindings
            .iter()
            .map(|item| {
                canonical_json(&item_binding_json(item))
            })
            .collect()
    }

    /// Local preflight (validate bindings before any engine call):
    /// non-empty bindings, every item a `content_version`, and every
    /// subject hash a 64-hex content hash.
    pub fn preflight(&self, bindings: &[ReleaseItemBinding]) -> Result<(), WmsError> {
        if bindings.is_empty() {
            return Err(WmsError::InvalidInput(
                "a release manifest requires at least one item".to_string(),
            ));
        }
        for binding in bindings {
            if binding.item_type != "content_version" {
                return Err(WmsError::InvalidInput(format!(
                    "release item item_type must be 'content_version'; got {:?}",
                    binding.item_type
                )));
            }
            if binding.subject_uuid.trim().is_empty()
                || binding.exact_version.trim().is_empty()
                || binding.subject_hash.trim().is_empty()
            {
                return Err(WmsError::InvalidInput(format!(
                    "release item {:?} is missing its exact-version binding",
                    binding.subject_uuid
                )));
            }
            if binding.subject_hash.len() != 64
                || !binding.subject_hash.chars().all(|c| c.is_ascii_hexdigit())
            {
                return Err(WmsError::InvalidInput(
                    "release item subject_hash must be a 64-character hex content hash"
                        .to_string(),
                ));
            }
        }
        Ok(())
    }

    /// Freeze one manifest. The engine dedupes on the manifest content
    /// hash: an identical freeze replays, an edited item set freezes
    /// to a different hash (implicitly unauthorized until a person
    /// approves that exact hash).
    pub async fn freeze(
        &self,
        site_uuid: &str,
        target_uuid: &str,
        title: &str,
        bindings: &[ReleaseItemBinding],
    ) -> Result<FrozenManifest, WmsError> {
        self.preflight(bindings)?;
        let expected_hash = Self::manifest_hash_for(site_uuid, target_uuid, title, bindings);
        let (manifest, replayed) = self
            .client
            .freeze_release_manifest(FreezeReleaseManifestArgs {
                site_uuid: site_uuid.to_string(),
                target_uuid: target_uuid.to_string(),
                title: title.to_string(),
                items: Self::canonical_item_strings(bindings),
            })
            .await?;
        let manifest = manifest.ok_or_else(|| {
            WmsError::Transport("freezeReleaseManifest returned no manifest".into())
        })?;
        // Engine drift gate: the stored hash must equal the locally
        // computed one (exact-version binding, canonical order).
        if let Some(stored) = &manifest.manifest_hash {
            if stored != &expected_hash {
                return Err(WmsError::Contract {
                    code: ContractErrorCode::StaleSubject,
                    message: format!(
                        "frozen manifest hash {stored} does not match the locally computed {expected_hash}"
                    ),
                });
            }
        }
        Ok(FrozenManifest {
            manifest,
            replayed,
            local_manifest_hash: expected_hash,
        })
    }

    /// Begin the fenced deploy claim. On the first claim the run row
    /// carries the plaintext fence token, persisted here; a replayed
    /// claim returns the stored run with no token.
    pub async fn begin_deploy_run(
        &self,
        manifest_uuid: &str,
        expected_manifest_hash: &str,
    ) -> Result<DeployClaim, WmsError> {
        let (run, replayed) = self
            .client
            .begin_deploy_run(BeginDeployRunArgs {
                manifest_uuid: manifest_uuid.to_string(),
                expected_manifest_hash: expected_manifest_hash.to_string(),
            })
            .await?;
        let run =
            run.ok_or_else(|| WmsError::Transport("beginDeployRun returned no run".into()))?;
        if let Some(token) = &run.fence_token {
            self.fences
                .lock()
                .expect("fence tokens")
                .insert(run.deploy_run_uuid.clone().unwrap_or_default(), token.clone());
        }
        Ok(DeployClaim { run, replayed })
    }

    fn persisted_fence(&self, deploy_run_uuid: &str) -> Result<String, WmsError> {
        self.fences
            .lock()
            .expect("fence tokens")
            .get(deploy_run_uuid)
            .cloned()
            .ok_or_else(|| {
                WmsError::InvalidInput(format!(
                    "no fence token held for deploy run {deploy_run_uuid}; begin the deploy claim first"
                ))
            })
    }

    pub async fn renew_deploy_lease(&self, deploy_run_uuid: &str) -> Result<DeployRun, WmsError> {
        let fence_token = self.persisted_fence(deploy_run_uuid)?;
        self.client
            .renew_deploy_lease(RenewDeployLeaseArgs {
                deploy_run_uuid: deploy_run_uuid.to_string(),
                fence_token,
            })
            .await?
            .ok_or_else(|| WmsError::Transport("renewDeployLease returned no run".into()))
    }

    pub async fn complete_deploy_run(
        &self,
        deploy_run_uuid: &str,
        outcome: &str,
        evidence: Option<Value>,
    ) -> Result<DeployRun, WmsError> {
        let fence_token = self.persisted_fence(deploy_run_uuid)?;
        self.client
            .complete_deploy_run(CompleteDeployRunArgs {
                deploy_run_uuid: deploy_run_uuid.to_string(),
                fence_token,
                outcome: outcome.to_string(),
                evidence,
            })
            .await?
            .ok_or_else(|| WmsError::Transport("completeDeployRun returned no run".into()))
    }

    /// Append one HMAC-signed provider observation. The signature is
    /// the tenant HMAC over the canonical serialization of the
    /// PARSED observation object (exactly what
    /// `appendProviderDeployment` verifies server side), so no
    /// unsigned callback is ever recorded.
    pub async fn observe(
        &self,
        deploy_run_uuid: &str,
        observation: &Value,
    ) -> Result<(Option<ProviderDeployment>, bool), WmsError> {
        let observation_str = serde_json::to_string(observation)
            .map_err(|error| WmsError::InvalidInput(format!("observation not serializable: {error}")))?;
        let signature = hmac_sha256_hex(&self.hmac_secret, observation);
        let fence_token = self.persisted_fence(deploy_run_uuid)?;
        self.client
            .append_provider_deployment(AppendProviderDeploymentArgs {
                deploy_run_uuid: deploy_run_uuid.to_string(),
                fence_token,
                observation: observation_str,
                signature,
            })
            .await
    }

    /// The reconcile-state read path. Re-reads the runs for a manifest
    /// and lets callers phase each one (`phase_of`); a
    /// `pending_reconciliation` run is returned AS PARKED. There is no
    /// retry here on purpose: plan §7 requires reconciliation to be
    /// separate work, never a blind fenced re-attempt.
    pub async fn reconcile_state(&self, manifest_uuid: &str) -> Result<DeployRunList, WmsError> {
        self.client
            .deploy_runs_by_manifest(DeployRunsByManifestArgs {
                manifest_uuid: manifest_uuid.to_string(),
                page_number: None,
                limit: None,
            })
            .await
    }
}

fn item_binding_json(item: &ReleaseItemBinding) -> Value {
    serde_json::json!({
        "item_type": item.item_type,
        "subject_uuid": item.subject_uuid,
        "subject_hash": item.subject_hash,
        "exact_version": item.exact_version,
    })
}

fn hmac_sha256_hex(secret: &[u8], payload: &Value) -> String {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(canonical_json(payload).as_bytes());
    let bytes = mac.finalize().into_bytes();
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
