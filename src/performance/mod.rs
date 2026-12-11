//! Agent performance surface (contract v0.6, A-07).
//!
//! The operations the agent runtime is allowed to drive against the
//! frozen engine contract: record GEO citation observations, author
//! content insights over recorded evidence, and draft enhancement
//! proposals bound to the exact insight and baseline version.
//!
//! Plan §8 boundary: the agent records evidence and authors drafts; it
//! never asserts causal improvement from before/after data (the insight
//! payload carries hypothesis, windows and confounders verbatim and no
//! causal field), and it never ACCEPTS a proposal (acceptance is a
//! HUMAN-ONLY mutation, see `acceptEnhancementProposal`) and never
//! performs provisioning writes (`linkGithubRepository` /
//! `assignDomain` are person-only, so no client method exists).

use crate::exit_codes::WmsError;
use crate::gateway::website_engine::{
    ContentInsight, ContentInsightList, ContentInsightListArgs,
    CreateContentInsightArgs, CreateEnhancementProposalArgs,
    EnhancementProposal, EnhancementProposalList, EnhancementProposalListArgs,
    GeoObservation, GeoObservationList, GeoObservationListArgs,
    RecordGeoObservationArgs, WebsiteEngineClient,
};

/// Agent performance operations over the typed engine client. The
/// human accepts or rejects proposals in the workbench; provisioning
/// mappings are recorded by persons, and the agent only reads their
/// resulting list rows.
pub struct PerformanceRuntime {
    client: WebsiteEngineClient,
}

/// One recorded observation: the stored row plus whether an identical
/// call replayed (`true` = the engine returned the existing row and
/// created no duplicate).
#[derive(Debug, Clone)]
pub struct ObservationOutcome {
    pub observation: GeoObservation,
    pub replayed: bool,
}

/// One authored insight: the stored row (windows and confounder notes
/// verbatim, no causal-improvement field).
#[derive(Debug, Clone)]
pub struct InsightOutcome {
    pub insight: ContentInsight,
    /// Geo observations the insight references; each was validated to
    /// exist in this site's partition before the write.
    pub evidence: Vec<GeoObservation>,
}

/// One authored enhancement draft: bound to the exact insight and
/// baseline version, `status` stays `proposed` until a person decides.
#[derive(Debug, Clone)]
pub struct ProposalOutcome {
    pub proposal: EnhancementProposal,
    pub insight: ContentInsight,
}

impl PerformanceRuntime {
    pub fn new(client: WebsiteEngineClient) -> Self {
        Self { client }
    }

    /// Record one GEO citation observation. The reported `status` is
    /// persisted exactly by the engine (`cited | not-observed |
    /// unavailable | not-checked`); unavailability is never converted
    /// into a visibility score or a zero.
    pub async fn record_observation(
        &self,
        args: RecordGeoObservationArgs,
    ) -> Result<ObservationOutcome, WmsError> {
        let (observation, replayed) = self.client.record_geo_observation(args).await?;
        let observation = observation.ok_or_else(|| {
            WmsError::Transport("recordGeoObservation returned no payload".to_string())
        })?;
        Ok(ObservationOutcome {
            observation,
            replayed,
        })
    }

    /// List recorded observations (site/status filters, paged).
    pub async fn ge_observation_list(
        &self,
        args: GeoObservationListArgs,
    ) -> Result<GeoObservationList, WmsError> {
        self.client.geo_observation_list(args).await
    }

    /// List authored insights (paged).
    pub async fn insight_list(
        &self,
        args: ContentInsightListArgs,
    ) -> Result<ContentInsightList, WmsError> {
        self.client.content_insight_list(args).await
    }

    /// List enhancement drafts (site/status filters, paged).
    pub async fn proposal_list(
        &self,
        args: EnhancementProposalListArgs,
    ) -> Result<EnhancementProposalList, WmsError> {
        self.client.enhancement_proposal_list(args).await
    }

    /// Build a content insight over recorded evidence. Every referenced
    /// geo observation uuid is validated to exist (in this site's
    /// listing, in-partition) before the write; the engine enforces the
    /// same gate (missing -> CONFLICT, foreign partition ->
    /// TENANT_SCOPE_INVALID). Windows and confounder notes are forwarded
    /// verbatim; the hypothesis is stored as given, never rewritten into
    /// a causal claim.
    pub async fn build_insight(
        &self,
        args: CreateContentInsightArgs,
    ) -> Result<InsightOutcome, WmsError> {
        let page = self
            .client
            .geo_observation_list(GeoObservationListArgs {
                site_uuid: Some(args.site_uuid.clone()),
                status: None,
                page_number: None,
                limit: None,
            })
            .await?;
        let recorded: Vec<GeoObservation> = page.geo_observation_list.unwrap_or_default();
        let mut evidence = Vec::with_capacity(args.geo_observation_uuids.len());
        for uuid in &args.geo_observation_uuids {
            evidence.push(
                recorded
                    .iter()
                    .find(|observation| observation.observation_uuid.as_deref() == Some(uuid))
                    .ok_or_else(|| {
                        WmsError::InvalidInput(format!(
                            "geo observation {uuid:?} is not recorded for site {:?}; the insight \
                             must reference existing evidence",
                            args.site_uuid
                        ))
                    })?
                    .clone(),
            );
        }
        let insight = self
            .client
            .create_content_insight(args)
            .await?
            .ok_or_else(|| {
                WmsError::Transport("createContentInsight returned no payload".to_string())
            })?;
        Ok(InsightOutcome { insight, evidence })
    }

    /// Author an enhancement draft bound to the exact insight and
    /// baseline version. The draft is evidence-bound: `proposedText`
    /// plus `limitations`, routed to human review; no agent path ever
    /// accepts it.
    pub async fn propose_enhancement(
        &self,
        args: CreateEnhancementProposalArgs,
    ) -> Result<ProposalOutcome, WmsError> {
        let page = self
            .client
            .content_insight_list(ContentInsightListArgs {
                site_uuid: Some(args.site_uuid.clone()),
                page_number: None,
                limit: None,
            })
            .await?;
        let insight = page
            .content_insight_list
            .unwrap_or_default()
            .into_iter()
            .find(|candidate| candidate.insight_uuid.as_deref() == Some(args.insight_uuid.as_str()))
            .ok_or_else(|| {
                WmsError::InvalidInput(format!(
                    "content insight {:?} is not recorded for site {:?}; the proposal must bind \
                     an existing insight",
                    args.insight_uuid, args.site_uuid
                ))
            })?;
        let proposal = self
            .client
            .create_enhancement_proposal(args)
            .await?
            .ok_or_else(|| {
                WmsError::Transport("createEnhancementProposal returned no payload".to_string())
            })?;
        Ok(ProposalOutcome { proposal, insight })
    }
}
