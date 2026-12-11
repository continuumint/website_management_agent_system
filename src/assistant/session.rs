//! Visitor session runtime (plan §4.2). The protected flow, in order:
//!
//! 1. resolve the engine-bound session and its reviewed config pin
//!    (policy-gated, forged site/token/expired session refused at the
//!    engine boundary with structured codes);
//! 2. protect: per-session rate limit and message budget plus the
//!    per-message oversize gate, before any model or handoff work;
//! 3. answer through the pinned model adapter over the pin's
//!    site-scoped approved knowledge with citations or an honest
//!    fallback;
//! 4. structured lead collection limited to the pin's allowlist (field
//!    values never touch the model adapter);
//! 5. revision-bound review/confirm via `lead-review`, and lead
//!    submission via `lead-submit` with receipt-state exit codes.
//!
//! Field values flow only through the typed structured-collection
//! arguments and the engine's HMAC binding; nothing here renders,
//! logs, or echoes them.
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, Mutex};
use serde_json::Value;

use crate::assistant::lead_review;
use crate::assistant::lead_submit::LeadSubmitOutcome;
use crate::assistant::lead_review::LeadReviewResult;
use crate::assistant::model::{ModelCall, ModelAdapter, RetrievedPage};
use crate::assistant::pin::{AssistantConfigPin, resolve_config_pin};
use crate::assistant::knowledge_answer::{KnowledgeAnswerResult, UNKNOWN_ANSWER};
use crate::config::VerifiedPolicy;
use crate::exit_codes::WmsError;


/// Outcome of the structured collection step.
pub struct LeadReviewData {
    pub review: LeadReviewResult,
    /// The exact confirmed field revision as canonical field-map JSON;
    /// the engine fingerprints the same content server-side.
    pub confirmed_payload: Value,
}

static SESSION_MESSAGE_LEDGER: LazyLock<Mutex<BTreeMap<String, u32>>> = LazyLock::new(|| {
    Mutex::new(BTreeMap::new())
});

/// Offline-harness message ledger keyed by the bound session token.
/// Live deployments would move this ledger behind the engine's
/// session-scoped store; the CLI (`--transport offline`) and tests are
/// this runtime's only callers. Returns `Some(used_after_increment)`
/// when the message is accepted under the cap.
fn ledger_accept(token: &str, cap: u32) -> Option<u32> {
    let mut ledger = SESSION_MESSAGE_LEDGER
        .lock()
        .expect("session message ledger");
    let used = ledger.entry(token.to_string()).or_insert(0);
    if *used >= cap {
        None
    } else {
        *used += 1;
        Some(*used)
    }
}

/// Messages accepted so far for the session (test/demo introspection).
pub fn ledger_used(token_hash: &str) -> u32 {
    SESSION_MESSAGE_LEDGER
        .lock()
        .expect("session message ledger")
        .get(token_hash)
        .copied()
        .unwrap_or(0)
}

/// The runtime bound to exactly one engine session and pinned config.
pub struct SessionRuntime {
    pub pin: AssistantConfigPin,
    pub session_uuid: String,
    pub session_replayed: bool,
    token: String,
    policy: VerifiedPolicy,
    consent_policy_version: String,
    locale: String,
    adapter: Arc<dyn ModelAdapter>,
}

impl SessionRuntime {
    /// Resolve the site/config pin and create the opaque bound session.
    /// Forged sites are rejected with TENANT_SCOPE_INVALID and forged
    /// or expired tokens with FORBIDDEN by the engine before any skill.
    pub async fn open(
        website: &crate::gateway::website_engine::WebsiteEngineClient,
        policy: &VerifiedPolicy,
        consent_policy_version: &str,
        site: &str,
        token: &str,
        locale: &str,
    ) -> Result<SessionRuntime, WmsError> {
        let (session, replayed) = website
            .create_assistant_session(crate::gateway::website_engine::CreateAssistantSessionArgs {
                site_uuid: site.to_string(),
                token: token.to_string(),
            })
            .await?;
        let session = session
            .ok_or_else(|| WmsError::Transport("no assistant session returned".to_string()))?;
        let session_uuid = session
            .session_uuid
            .clone()
            .ok_or_else(|| WmsError::Transport("session row missing identity".to_string()))?;
        let config_version_uuid = session
            .config_version_uuid
            .clone()
            .unwrap_or_else(|| "config-version-offline-1".to_string());
        let pin = resolve_config_pin(
            policy,
            site,
            &config_version_uuid,
            consent_policy_version,
        )?;
        // Disclosure must be reviewed for the requested locale before
        // the session is usable (plan §4.1: unsupported locales block).
        policy.disclosure_for_locale(locale)?;
        Ok(SessionRuntime {
            pin,
            session_uuid,
            session_replayed: replayed,
            token: token.to_string(),
            policy: policy.clone(),
            consent_policy_version: consent_policy_version.to_string(),
            locale: locale.to_string(),
            adapter: Arc::new(crate::assistant::model::FixtureModelAdapter::offline()),
        })
    }

    /// Messages accepted so far in this engine session.
    pub fn messages_used(&self) -> u32 {
        ledger_used(&self.token)
    }

    /// Protect stage: per-message oversize gate plus the per-session
    /// rate limit/message budget. Oversize rejects before counting and
    /// never reaches a model or engine write; an exhausted session
    /// budget blocks with the reserved blocked surface (exit 2). This
    /// is an agent-side protect gate, not an engine contract code.
    fn protect(&self, message_chars: u32) -> Result<(), WmsError> {
        let assistant = &self.policy.policy.assistant;
        if message_chars > assistant.max_question_chars {
            return Err(WmsError::InvalidInput(format!(
                "message exceeds the {} character budget before any model or provider call",
                assistant.max_question_chars
            )));
        }
        if ledger_accept(&self.token, self.pin.max_session_messages).is_none() {
            return Err(WmsError::BlockedOnReview(format!(
                "session budget exhausted: at most {} messages per session; \
                 blocked before any model or handoff work",
                self.pin.max_session_messages
            )));
        }
        Ok(())
    }

    /// Answer one question through the pinned adapter. Retrieved text
    /// and the question are untrusted data; citations come only from
    /// the pinned corpus index, and the reported tool allowlist is the
    /// pin's fixed allowlist. Unsupported questions get the honest
    /// fallback routing to lead collection.
    pub async fn answer(&mut self, question: &str) -> Result<KnowledgeAnswerResult, WmsError> {
        self.protect(question.chars().count() as u32)?;
        let retrieved: Vec<RetrievedPage> = self
            .pin
            .knowledge
            .iter()
            .map(|entry| RetrievedPage {
                title: &entry.title,
                text: &entry.text,
            })
            .collect();
        let call = ModelCall {
            instructions: &self.pin.instructions,
            question,
            retrieved: &retrieved,
        };
        // The adapter is constructed to the pinned provider at open;
        // nothing from the question or retrieved text can change this.
        debug_assert_eq!(self.adapter.provider(), self.pin.model_provider);
        let response = self.adapter.generate(call);
        let (disclosure, disclosure_version) = self.policy.disclosure_for_locale(&self.locale)?;
        let mut citations = Vec::new();
        let answer = if response.supported {
            if let Some(index) = response.source_index {
                if let Some(entry) = self.pin.knowledge.get(index) {
                    citations.push(format!("{} ({})", entry.title, entry.url));
                }
            }
            response.answer
        } else {
            UNKNOWN_ANSWER.to_string()
        };
        let disclosure_version = if response.supported {
            disclosure_version
        } else {
            format!("{disclosure_version}:fallback")
        };
        Ok(KnowledgeAnswerResult {
            supported: response.supported,
            answer,
            citations,
            disclosure,
            disclosure_version,
            session_uuid: self.session_uuid.clone(),
            config_version_uuid: self.pin.config_version_uuid.clone(),
            tool_allowlist: self.pin.allowed_tools.clone(),
        })
    }

    /// Structured lead collection limited to the pin's allowlist,
    /// producing the final review bound to the exact field revision.
    /// Field values are only ever passed as typed arguments; they are
    /// never sent to the model adapter.
    pub async fn collect_lead(
        &mut self,
        fields: &BTreeMap<String, String>,
    ) -> Result<LeadReviewData, WmsError> {
        // Structured collection still counts as one visitor turn.
        self.protect("lead_fields".len() as u32)?;
        for name in fields.keys() {
            match lead_review::check_field(&self.policy.policy.assistant, name) {
                lead_review::LeadFieldCheck::Permitted => {}
                lead_review::LeadFieldCheck::Prohibited { category } => {
                    return Err(WmsError::InvalidInput(format!(
                        "field {name:?} is a prohibited sensitive category ({category}); it cannot be collected"
                    )));
                }
                lead_review::LeadFieldCheck::UnknownField => {
                    return Err(WmsError::InvalidInput(format!(
                        "field {name:?} is not in the pinned allowed-lead-fields list"
                    )));
                }
            }
        }
        let (_, disclosure_version) = self.policy.disclosure_for_locale(&self.locale)?;
        let review = lead_review::review(
            &self.policy,
            &self.pin.site_uuid,
            &self.session_uuid,
            &self.pin.config_version_uuid,
            &self.consent_policy_version,
            fields,
            &disclosure_version,
        )?;
        Ok(LeadReviewData {
            confirmed_payload: serde_json::to_value(fields).expect("fields json"),
            review,
        })
    }
}

impl SessionRuntime {
    /// Confirm-then-submit: the confirmation must match the currently
    /// reviewed field revision (any field change produces a different
    /// digest, so it fails with `StaleConfirmation` and requires
    /// another review), then the handoff runs through the lead-submit
    /// skill with receipt-state exit codes (0 received / 1 rejected /
    /// 4 pending reconciliation).
    pub async fn submit_bound(
        &self,
        orchestrator: &crate::assistant::AssistantOrchestrator,
        review: &LeadReviewData,
        confirmation: &str,
        submission_key: &str,
    ) -> Result<LeadSubmitOutcome, WmsError> {
        if confirmation != review.review.confirmation_digest {
            return Err(WmsError::StaleConfirmation);
        }
        orchestrator
            .submit(
                &self.token,
                &self.pin.consent_policy_version,
                &review.confirmed_payload,
                submission_key,
            )
            .await
    }
}

impl SessionRuntime {
    /// The opaque bound session token. Stays in memory only; it never
    /// reaches logs or rendered output.
    pub fn token(&self) -> &str {
        &self.token
    }
}
