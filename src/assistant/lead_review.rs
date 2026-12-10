//! `lead-review` skill: shows the final field revision and the contact
//! purpose, then binds confirmation to the exact field revision,
//! purpose, consent policy, site, and session (plan §4.2).
//!
//! Field *values* never leave this module through logs, tracing, or
//! rendered output; only field names, the confirmation digest, and the
//! purpose text flow outward (plan §4.3).

use std::collections::BTreeMap;

use serde_json::Value;

use crate::config::{AssistantPolicy, VerifiedPolicy, content_hash};
use crate::exit_codes::WmsError;

#[derive(Debug, Clone, PartialEq)]
pub struct LeadReviewResult {
    /// Field names only — values stay out of every printed surface.
    pub field_names: Vec<String>,
    pub contact_purpose: String,
    pub consent_policy_version: String,
    pub site_uuid: String,
    pub session_uuid: String,
    pub config_version_uuid: String,
    /// Confirmation digest over {siteUuid, sessionUuid,
    /// configVersionUuid, consentPolicyVersion, contactPurpose,
    /// fields} in canonical JSON; submitting requires the exact
    /// digest, and any field change produces a different one.
    pub confirmation_digest: String,
    pub disclosure_version: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LeadFieldCheck {
    Permitted,
    UnknownField,
    Prohibited { category: String },
}

/// Validate one field name against the allowlist plus prohibited
/// sensitive categories (policy-only; no PII involved).
pub fn check_field(assistant: &AssistantPolicy, name: &str) -> LeadFieldCheck {
    if assistant
        .prohibited_lead_categories
        .iter()
        .any(|cat| name == cat)
    {
        return LeadFieldCheck::Prohibited {
            category: name.to_string(),
        };
    }
    if assistant
        .permitted_lead_fields
        .iter()
        .any(|field| field == name)
    {
        LeadFieldCheck::Permitted
    } else {
        LeadFieldCheck::UnknownField
    }
}

/// Build the review for the exact field revision. `fields` carries
/// name → value pairs; values are digested, never returned.
pub fn review(
    policy: &VerifiedPolicy,
    site_uuid: &str,
    session_uuid: &str,
    config_version_uuid: &str,
    consent_policy_version: &str,
    fields: &BTreeMap<String, String>,
    disclosure_version: &str,
) -> Result<LeadReviewResult, WmsError> {
    let assistant = &policy.policy.assistant;
    let mut field_names = Vec::new();
    for name in fields.keys() {
        match check_field(assistant, name) {
            LeadFieldCheck::Permitted => {
                if field_names.len() as u32 >= assistant.max_lead_fields {
                    return Err(WmsError::InvalidInput(format!(
                        "field budget exceeded: at most {} lead fields are permitted",
                        assistant.max_lead_fields
                    )));
                }
                field_names.push(name.clone());
            }
            check => {
                return Err(match check {
                    LeadFieldCheck::Prohibited { category } => WmsError::InvalidInput(format!(
                        "field {name:?} is a prohibited sensitive category ({category}); it cannot be collected"
                    )),
                    _ => WmsError::InvalidInput(format!(
                        "field {name:?} is not in the policy permitted-lead-fields allowlist"
                    )),
                });
            }
        }
    }
    let purpose = &assistant.contact_purpose;
    let confirmation_digest = confirmation_digest(
        site_uuid,
        session_uuid,
        config_version_uuid,
        consent_policy_version,
        purpose,
        fields,
    );
    Ok(LeadReviewResult {
        field_names,
        contact_purpose: purpose.clone(),
        consent_policy_version: consent_policy_version.to_string(),
        site_uuid: site_uuid.to_string(),
        session_uuid: session_uuid.to_string(),
        config_version_uuid: config_version_uuid.to_string(),
        confirmation_digest,
        disclosure_version: disclosure_version.to_string(),
    })
}

/// Recompute the digest for a submitted confirmation; mismatch means
/// the fields changed after review and another review is required.
pub fn confirmation_digest(
    site_uuid: &str,
    session_uuid: &str,
    config_version_uuid: &str,
    consent_policy_version: &str,
    contact_purpose: &str,
    fields: &BTreeMap<String, String>,
) -> String {
    let field_values: BTreeMap<&String, &String> = fields.iter().collect();
    let binding = serde_json::json!({
        "configVersionUuid": config_version_uuid,
        "consentPolicyVersion": consent_policy_version,
        "contactPurpose": contact_purpose,
        "fields": field_values,
        "sessionUuid": session_uuid,
        "siteUuid": site_uuid,
    });
    content_hash(&binding)
}

/// Parse `name=value` CLI field tokens; the value may be empty.
pub fn parse_field_token(token: &str) -> Result<(String, String), WmsError> {
    let Some((name, value)) = token.split_once('=') else {
        return Err(WmsError::InvalidInput(format!(
            "field token {token:?} must be `name=value`"
        )));
    };
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err(WmsError::InvalidInput("field name is empty".to_string()));
    }
    Ok((name, value.to_string()))
}

#[allow(dead_code)]
fn value_debug_only(value: &Value) {
    // Confirmed payloads may exist only in the structured collection
    // path; nothing in this module serializes them for display.
    let _ = value;
}
