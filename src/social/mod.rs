//! Agent social surface (contract v0.7, E-09 / A-08).
//!
//! The agent runtime drives draft -> freeze -> begin -> observe ->
//! reconcile: it authors drafts, freezes immutable versions, claims
//! fenced per-destination publications, records provider outcomes and
//! reconciles parked claims. The human authorizations stay engine-side:
//! `beginSocialPublication` succeeds only against a recorded v0.3
//! decision bound to the exact post hash AND the destination, and this
//! runtime NEVER fabricates one. Real provider execution is external;
//! preflight and formatting happen against the frozen draft content.
//!
//! Fence discipline (mirrors E-06): the plaintext token ships exactly
//! once in the `beginSocialPublication` response; the engine stores
//! only its SHA-256. `linkSocialAccount` is person-only and stays off
//! this surface; the agent reads connections via `socialAccountsBySite`.

use std::collections::BTreeMap;
use std::sync::Mutex;

use serde_json::Value;

use crate::config::{canonical_json, content_hash};
use crate::exit_codes::{ContractErrorCode, WmsError};
use crate::gateway::website_engine::{
    BeginSocialPublicationArgs, CreateSocialPostDraftArgs, FreezeSocialPostVersionArgs,
    ReconcileSocialPublicationArgs, RecordSocialPublicationObservationArgs,
    SocialAccountConnectionList, SocialAccountsBySiteArgs, SocialPostDraft,
    SocialPostDraftList, SocialPostDraftsBySiteArgs, SocialPostVersion, SocialPostVersionList,
    SocialPostVersionsByDraftArgs, SocialPublication, SocialPublicationList,
    SocialPublicationsByVersionArgs, WebsiteEngineClient,
};
use hmac::{Hmac, Mac};
use sha2::Sha256;

/// Engine `PUBLICATION_RESULTS` spellings for callers.
pub mod outcome {
    pub const POSTED: &str = "posted";
    pub const FAILED: &str = "failed";
    pub const UNKNOWN: &str = "unknown";
}

/// Engine `RECONCILIATION_FINDINGS` spellings for callers.
pub mod finding {
    pub const POSTED: &str = "posted";
    pub const NOT_FOUND: &str = "not-found";
    pub const STILL_AMBIGUOUS: &str = "still-ambiguous";
}

/// The engine's constrained platforms (`SOCIAL_PLATFORMS`).
pub const SOCIAL_PLATFORMS: [&str; 3] = ["linkedin", "x", "bluesky"];

/// Publication lifecycle statuses worth discriminating on.
#[derive(Debug, PartialEq, Eq)]
pub enum SocialPublicationPhase {
    Running,
    PendingReconciliation,
    Posted,
    Failed,
    /// Any other engine status spelling.
    Other(String),
}

impl SocialPublicationPhase {
    pub fn parse(status: Option<&str>) -> Self {
        match status {
            Some("running") => Self::Running,
            Some("pending_reconciliation") => Self::PendingReconciliation,
            Some("posted") => Self::Posted,
            Some("failed") => Self::Failed,
            Some(other) => Self::Other(other.to_string()),
            None => Self::Other(String::new()),
        }
    }
}

/// One claimed publication. The fence token is available exactly once
/// on the claim; a replayed claim has no token to hand out.
#[derive(Debug, Clone)]
pub struct SocialClaim {
    pub publication: SocialPublication,
    pub replayed: bool,
}

/// The platform-bound post content hash, byte-identical to the
/// engine's `social_post_hash`: body + media + link metadata. A later
/// draft edit freezes to a different hash, voiding prior
/// authorization (decisions bind the hash).
pub fn post_hash_for(
    platform: &str,
    body: &str,
    media_refs: &[String],
    link_metadata: Option<&Value>,
) -> String {
    content_hash(&serde_json::json!({
        "platform": platform,
        "body": body,
        "media_refs": media_refs,
        "link_metadata": link_metadata,
    }))
}

/// Agent social operations over the typed engine client.
pub struct SocialRuntime {
    client: WebsiteEngineClient,
    /// Tenant HMAC key material for signing provider observations.
    hmac_secret: Vec<u8>,
    /// Plaintext fence tokens by publication uuid, persisted from the
    /// begin response so fenced observe/reconcile calls never re-mint
    /// or re-receive one. The token is never logged or echoed.
    fences: Mutex<BTreeMap<String, String>>,
}

impl SocialRuntime {
    pub fn new(client: WebsiteEngineClient, hmac_secret: Vec<u8>) -> Self {
        Self {
            client,
            hmac_secret,
            fences: Mutex::new(BTreeMap::new()),
        }
    }

    /// Present an externally held plaintext fence token for this
    /// publication (the CLI state file keeps it between invocations).
    pub fn hold_fence(&self, publication_uuid: &str, fence_token: &str) {
        self.fences
            .lock()
            .expect("fence tokens")
            .insert(publication_uuid.to_string(), fence_token.to_string());
    }

    /// The platform-destination consistency preflight the engine
    /// also enforces: a destination naming another platform without a
    /// `platform:handle` form is rejected before any engine call.
    pub fn preflight_destination(&self, destination: &str) -> Result<(), WmsError> {
        let text = destination.trim();
        if text.is_empty() {
            return Err(WmsError::InvalidInput(
                "destination is required on a social publication".to_string(),
            ));
        }
        let platform = text
            .split_once(':')
            .map(|(platform, _)| platform)
            .unwrap_or(text)
            .trim()
            .to_lowercase();
        if !SOCIAL_PLATFORMS.contains(&platform.as_str()) {
            return Err(WmsError::InvalidInput(format!(
                "destination platform must be one of {SOCIAL_PLATFORMS:?}; got {platform:?}"
            )));
        }
        Ok(())
    }

    fn require_platform(&self, platform: &str) -> Result<(), WmsError> {
        if !SOCIAL_PLATFORMS.contains(&platform.trim().to_lowercase().as_str()) {
            return Err(WmsError::InvalidInput(format!(
                "platform must be one of {SOCIAL_PLATFORMS:?}; got {platform:?}"
            )));
        }
        Ok(())
    }

    /// Author one social post draft (agent-allowed; authoring needs
    /// no human decision).
    pub async fn create_draft(
        &self,
        args: CreateSocialPostDraftArgs,
    ) -> Result<SocialPostDraft, WmsError> {
        self.require_platform(&args.platform)?;
        if args.body.trim().is_empty() {
            return Err(WmsError::InvalidInput(
                "a social post draft requires a non-empty body".to_string(),
            ));
        }
        self.client
            .create_social_post_draft(args)
            .await?
            .ok_or_else(|| WmsError::Transport("createSocialPostDraft returned no draft".into()))
    }

    /// Freeze one draft into an immutable version. A stale draft
    /// revision is STALE_SUBJECT (engine `FreezeSocialPostVersion`);
    /// an identical content freeze replays. Freezing submits the
    /// human review request engine-side; the agent never decides it.
    pub async fn freeze_draft(
        &self,
        args: FreezeSocialPostVersionArgs,
    ) -> Result<(SocialPostVersion, bool), WmsError> {
        let (version, replayed) = self.client.freeze_social_post_version(args).await?;
        let version = version
            .ok_or_else(|| WmsError::Transport("freezeSocialPostVersion returned no version".into()))?;
        Ok((version, replayed))
    }

    /// Read the frozen versions of one draft (the hash chain the
    /// decisions bind).
    pub async fn versions_by_draft(
        &self,
        args: SocialPostVersionsByDraftArgs,
    ) -> Result<SocialPostVersionList, WmsError> {
        self.client.social_post_versions_by_draft(args).await
    }

    /// List drafts for a site (paged).
    pub async fn drafts_by_site(
        &self,
        args: SocialPostDraftsBySiteArgs,
    ) -> Result<SocialPostDraftList, WmsError> {
        self.client.social_post_drafts_by_site(args).await
    }

    /// Read the per-destination publications of one version (each
    /// destination is an independent claim, E-SOC-01).
    pub async fn publications_by_version(
        &self,
        args: SocialPublicationsByVersionArgs,
    ) -> Result<SocialPublicationList, WmsError> {
        self.client.social_publications_by_version(args).await
    }

    /// List person-recorded platform connections (paged). Accounts
    /// are linked by persons in the workbench; the agent only reads
    /// the resulting rows.
    pub async fn accounts_by_site(
        &self,
        args: SocialAccountsBySiteArgs,
    ) -> Result<SocialAccountConnectionList, WmsError> {
        self.client.social_accounts_by_site(args).await
    }

    /// Begin the fenced claim for (version, destination). The engine's
    /// gate: recorded approve decision bound to the exact post hash
    /// AND this destination, and a destination platform matching the
    /// version platform (or naming a connected account). A retry of
    /// the same (version, destination) replays without a token.
    pub async fn begin_publication(
        &self,
        args: BeginSocialPublicationArgs,
    ) -> Result<SocialClaim, WmsError> {
        self.preflight_destination(&args.destination)?;
        let (publication, replayed) = self.client.begin_social_publication(args).await?;
        let publication = publication
            .ok_or_else(|| WmsError::Transport("beginSocialPublication returned no claim".into()))?;
        if let Some(token) = &publication.fence_token {
            self.fences
                .lock()
                .expect("fence tokens")
                .insert(publication.publication_uuid.clone().unwrap_or_default(), token.clone());
        }
        Ok(SocialClaim {
            publication,
            replayed,
        })
    }

    fn persisted_fence(&self, publication_uuid: &str) -> Result<String, WmsError> {
        self.fences
            .lock()
            .expect("fence tokens")
            .get(publication_uuid)
            .cloned()
            .ok_or_else(|| {
                WmsError::InvalidInput(format!(
                    "no fence token held for publication {publication_uuid}; begin the publication claim first"
                ))
            })
    }

    /// Request one human review for this frozen version (the post
    /// hash is the review subject). A decided version re-requests per
    /// destination; the agent never records the decision itself.
    pub async fn request_review(&self, version_uuid: &str) -> Result<(), WmsError> {
        self.client
            .request_content_review(crate::gateway::website_engine::RequestContentReviewArgs {
                subject_uuid: version_uuid.to_string(),
                subject_type: Some("social_post_version".to_string()),
                request_type: Some("social_post_review".to_string()),
            })
            .await
            .map(|_| ())
    }

    /// Record one fenced worker observation. `result` is one of
    /// posted|failed|unknown: posted requires a durable provider ref
    /// (the proof it was written); unknown parks the publication in
    /// pending_reconciliation, never an auto-failure (E-SOC-01). The
    /// observation is HMAC-signed with the tenant secret like the
    /// release surface, so an unsigned callback is never recorded.
    pub async fn observe(
        &self,
        publication_uuid: &str,
        fence_token: Option<&str>,
        result: &str,
        provider_refs: Vec<String>,
        observation: &Value,
    ) -> Result<SocialPublication, WmsError> {
        let fence_token = match fence_token {
            Some(token) => token.to_string(),
            None => self.persisted_fence(publication_uuid)?,
        };
        let observation_str = serde_json::to_string(observation)
            .map_err(|error| WmsError::InvalidInput(format!("observation not serializable: {error}")))?;
        let signature = hmac_sha256_hex(&self.hmac_secret, &observation_str);
        self.client
            .record_social_publication_observation(RecordSocialPublicationObservationArgs {
                publication_uuid: publication_uuid.to_string(),
                fence_token,
                result: result.to_string(),
                provider_refs,
                observation: observation.clone(),
                signature: Some(signature),
            })
            .await?
            .0
            .ok_or_else(|| {
                WmsError::Transport("recordSocialPublicationObservation returned no publication".into())
            })
    }

    /// Reconcile one parked publication (separate fenced work, never
    /// a blind re-attempt). A `posted` finding with a provider ref
    /// resolves the publication; `not-found` and `still-ambiguous`
    /// record the finding as evidence and KEEP the publication
    /// pending (absence cannot be proven, plan §9).
    pub async fn reconcile(
        &self,
        publication_uuid: &str,
        fence_token: Option<&str>,
        found: &str,
        provider_refs: Vec<String>,
        evidence: Option<Value>,
    ) -> Result<SocialPublication, WmsError> {
        let fence_token = match fence_token {
            Some(token) => token.to_string(),
            None => self.persisted_fence(publication_uuid)?,
        };
        if found == finding::POSTED && provider_refs.is_empty() {
            return Err(WmsError::Contract {
                code: ContractErrorCode::Conflict,
                message: "a posted reconciliation finding requires at least one durable provider reference".to_string(),
            });
        }
        self.client
            .reconcile_social_publication(ReconcileSocialPublicationArgs {
                publication_uuid: publication_uuid.to_string(),
                fence_token,
                finding: found.to_string(),
                provider_refs,
                evidence,
            })
            .await?
            .ok_or_else(|| {
                WmsError::Transport("reconcileSocialPublication returned no publication".into())
            })
    }
}

fn hmac_sha256_hex(secret: &[u8], payload: &str) -> String {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(canonical_json(&Value::String(payload.to_string())).as_bytes());
    let bytes = mac.finalize().into_bytes();
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
