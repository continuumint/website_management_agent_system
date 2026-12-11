//! Assistant orchestrator (phase 0–1): one runtime, four execution
//! skills — `knowledge-answer`, `lead-review`, `lead-submit`,
//! `lead-reconcile` (kickoff §3). Every skill runs only after the
//! hash-verified policy resolves; skills return typed results and
//! never log or echo contact PII.

pub mod knowledge_answer;
pub mod lead_reconcile;
pub mod lead_review;
pub mod lead_submit;
pub mod model;
pub mod pin;
pub mod session;
use std::sync::Arc;

use crate::config::VerifiedPolicy;
use crate::gateway::Transport;
use crate::gateway::marketing_engine::MarketingEngineClient;
use crate::gateway::website_engine::WebsiteEngineClient;

pub struct AssistantOrchestrator {
    pub website: WebsiteEngineClient,
    pub marketing: MarketingEngineClient,
    pub policy: VerifiedPolicy,
    transport: Arc<dyn Transport>,
}

impl AssistantOrchestrator {
    pub fn new(transport: Arc<dyn Transport>, policy: VerifiedPolicy) -> Self {
        let marketing = MarketingEngineClient::new(
            Arc::clone(&transport),
            crate::gateway::marketing_engine::MarketingIntakeContract::from(
                policy.policy.marketing_intake.clone(),
            ),
        );
        Self {
            website: WebsiteEngineClient::new(Arc::clone(&transport)),
            marketing,
            policy,
            transport,
        }
    }

    /// The offline demo path swaps in the fixture intake contract
    /// (kickoff §4.3 names are valid offline only). Live intake keeps
    /// refusing until the owner certifies.
    pub fn with_offline_marketing_contract(mut self) -> Self {
        self.marketing = MarketingEngineClient::new(
            Arc::clone(&self.transport),
            crate::gateway::marketing_engine::offline_fixture_contract(),
        );
        self
    }
}
