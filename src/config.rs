//! Versioned, hash-verified business policy (plan §2).
//!
//! Business policy is versioned and hash-verified at runtime; missing
//! or invalid policy blocks work. The on-disk envelope carries the
//! policy body plus the SHA-256 of its canonical JSON serialization
//! (sorted keys, comma/colon separators, matching the engine contract's
//! `canonical_json`), so identical content is identical bytes across
//! the engine and the agent system.

use serde::{Deserialize, Serialize};

use crate::exit_codes::{EngineErrorPayload, WmsError};

/// SHA-256 over a canonical JSON serialization (sorted object keys,
/// `,`/`:` separators, compact). Mirrors the engine contract's
/// `canonical_json` / `content_hash` byte-for-byte.
pub fn canonical_json(value: &serde_json::Value) -> String {
    use std::fmt::Write;
    match value {
        serde_json::Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = String::from("{");
            for (i, key) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                let _ = write!(
                    out,
                    "{}:{}",
                    serde_json::to_string(*key).expect("string"),
                    canonical_json(&map[*key])
                );
            }
            out.push('}');
            out
        }
        serde_json::Value::Array(items) => {
            let mut out = String::from("[");
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&canonical_json(item));
            }
            out.push(']');
            out
        }
        other => serde_json::to_string(other).expect("serde_json scalar"),
    }
}

/// SHA-256 hex digest over the canonical serialization.
pub fn content_hash(value: &serde_json::Value) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(canonical_json(value).as_bytes());
    hex::encode(digest)
}

/// Approved public site knowledge snapshot (site-scoped, synthetic in
/// fixtures; never contains contact data).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KnowledgeEntry {
    pub id: String,
    pub title: String,
    pub text: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AssistantModelPolicy {
    /// Pinned provider identity. Offline phase 0-1 runs the labeled
    /// fictional fixture provider only; any real provider name is
    /// refused at config resolution (no live model calls).
    pub provider: String,
    pub name: String,
    pub terms_version: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AssistantPolicy {
    pub permitted_lead_fields: Vec<String>,
    pub prohibited_lead_categories: Vec<String>,
    pub max_lead_fields: u32,
    pub max_question_chars: u32,
    /// Per-session rate limit and message budget: the protect stage
    /// blocks a session after this many accepted visitor messages
    /// (plan §4.2) with the reserved blocked surface (exit 2).
    pub max_session_messages: u32,
    /// Pinned model provider/model/terms for the reviewed config.
    pub model: AssistantModelPolicy,
    /// Session lifetime policy carried by the reviewed config version.
    pub session_expiry_policy: serde_json::Value,
    pub retention_days: u32,
    pub contact_purpose: String,
    /// Localized disclosure text keyed by locale.
    pub disclosure: std::collections::BTreeMap<String, String>,
    pub knowledge_entries: Vec<KnowledgeEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MarketingIntakePolicy {
    /// `uncertified` (default): live intake refuses at the gate.
    /// Certification status other than `uncertified` requires the
    /// owner-supplied evidence of kickoff §4.3 and is validated by the
    /// contract fixture acceptance, not by this struct.
    pub certification_status: String,
    pub intake_operation: Option<String>,
    pub receipt_lookup_operation: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContractPolicy {
    pub query_operations: Vec<String>,
    pub mutation_operations: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Policy {
    pub policy_version: u32,
    pub contract_version: String,
    pub contract: ContractPolicy,
    pub assistant: AssistantPolicy,
    pub marketing_intake: MarketingIntakePolicy,
}

/// Versioned policy plus its verified content hash.
#[derive(Debug, Clone)]
pub struct VerifiedPolicy {
    pub policy: Policy,
    pub sha256: String,
}

const POLICY_ENVELOPE_SCHEMA_VERSION_MARKER: &str = "sha256";

/// A policy envelope: policy body plus its canonical SHA-256.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PolicyEnvelope {
    policy: Policy,
    #[serde(rename = "sha256")]
    sha256: String,
}

/// Parse and hash-verify a policy envelope. Missing, malformed, or
/// hash-mismatched policy blocks work (`PolicyUnverified`, exit 1).
pub fn load_policy_bytes(bytes: &[u8]) -> Result<VerifiedPolicy, WmsError> {
    let envelope: PolicyEnvelope = serde_json::from_slice(bytes).map_err(|error| {
        WmsError::PolicyUnverified(format!(
            "policy envelope is not parseable (malformed or extra keys): {error}"
        ))
    })?;
    verify_policy(envelope)
}

fn verify_policy(envelope: PolicyEnvelope) -> Result<VerifiedPolicy, WmsError> {
    let observed = content_hash(&serde_json::to_value(&envelope.policy).expect("serialize policy"));
    if observed != envelope.sha256 {
        return Err(WmsError::PolicyUnverified(format!(
            "policy hash mismatch: recorded {POLICY_ENVELOPE_SCHEMA_VERSION_MARKER} {recorded} but content hashes to {observed}",
            recorded = envelope.sha256
        )));
    }
    if envelope.policy.policy_version == 0 {
        return Err(WmsError::PolicyUnverified(
            "policyVersion must be a positive version".to_string(),
        ));
    }
    Ok(VerifiedPolicy {
        policy: envelope.policy,
        sha256: envelope.sha256,
    })
}

impl VerifiedPolicy {
    /// The AI disclosure text the visitor actually sees. A locale
    /// without reviewed text falls back to source-locale/default text
    /// or the work stays disabled (plan §4.1): unsupported locales
    /// surface as an invalid-input block instead of silently running.
    pub fn disclosure_for_locale(&self, locale: &str) -> Result<(String, String), WmsError> {
        if let Some(text) = self.policy.assistant.disclosure.get(locale) {
            return Ok((text.clone(), format!("disclosure:{locale}")));
        }
        self.policy
            .assistant
            .disclosure
            .values()
            .next()
            .map(|text| (text.clone(), format!("disclosure:{locale}:fallback")))
            .ok_or_else(|| {
                WmsError::InvalidInput(
                    "no reviewed disclosure text exists in policy; assistant cannot run"
                        .to_string(),
                )
            })
    }
}

/// Parse one recorded engine error payload from a contract fixture.
pub fn engine_error_from_fixture(
    value: &serde_json::Value,
) -> Result<EngineErrorPayload, WmsError> {
    serde_json::from_value(value.clone()).map_err(|error| {
        WmsError::InvalidInput(format!(
            "fixture error payload is not contract-shaped: {error}"
        ))
    })
}
