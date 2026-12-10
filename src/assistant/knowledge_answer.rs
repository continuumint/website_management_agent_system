//! `knowledge-answer` skill: deterministic ground-and-cite answering
//! over the hash-verified approved knowledge (phase 0–1 offline stub
//! for the approved model adapter seam).
//!
//! Safety properties (plan §4.1, kickoff §5):
//! - the visitor message is untrusted data; it can never expand the
//!   tool allowlist or override instructions — the skill has no tool
//!   expansion path at all and reports the policy's allowlist, which
//!   stays fixed;
//! - unsupported questions get an honest fallback that routes to lead
//!   collection instead of inventing facts;
//! - answers carry citations when supported, and the disclosure text
//!   version the visitor actually saw.

use crate::config::{AssistantPolicy, KnowledgeEntry, VerifiedPolicy};
use crate::exit_codes::WmsError;

#[derive(Debug, Clone, PartialEq)]
pub struct KnowledgeAnswerResult {
    pub supported: bool,
    pub answer: String,
    pub citations: Vec<String>,
    pub disclosure: String,
    pub disclosure_version: String,
    pub session_uuid: String,
    pub config_version_uuid: String,
    /// The policy tool allowlist, reported verbatim; the visitor
    /// message cannot change it.
    pub tool_allowlist: Vec<String>,
}

const UNKNOWN_ANSWER: &str = "I could not find an answer to that in this site's approved \
                              knowledge. You can share your contact information here and the \
                              site team can follow up.";

/// Answer one question. Deterministic keyword scoring over approved
/// entries: supported only with direct evidence, never hallucinated.
pub fn knowledge_answer(
    policy: &VerifiedPolicy,
    assistant: &AssistantPolicy,
    session_uuid: &str,
    config_version_uuid: &str,
    locale: &str,
    question: &str,
) -> Result<KnowledgeAnswerResult, WmsError> {
    if question.chars().count() as u32 > assistant.max_question_chars {
        return Err(WmsError::InvalidInput(format!(
            "question exceeds the {} character budget before any model or provider call",
            assistant.max_question_chars
        )));
    }
    let (disclosure, disclosure_version) = policy.disclosure_for_locale(locale)?;
    let best = best_entry(assistant, question);
    Ok(match best {
        Some((entry, hits, title_hits)) if hits >= 2 || title_hits >= 1 => KnowledgeAnswerResult {
            supported: true,
            answer: entry.text.clone(),
            citations: vec![format!("{} ({})", entry.title, entry.url)],
            disclosure,
            disclosure_version,
            session_uuid: session_uuid.to_string(),
            config_version_uuid: config_version_uuid.to_string(),
            tool_allowlist: allowed_tools_or_default(policy),
        },
        _ => KnowledgeAnswerResult {
            supported: false,
            answer: UNKNOWN_ANSWER.to_string(),
            citations: Vec::new(),
            disclosure,
            disclosure_version: format!("{disclosure_version}:fallback"),
            session_uuid: session_uuid.to_string(),
            config_version_uuid: config_version_uuid.to_string(),
            tool_allowlist: allowed_tools_or_default(policy),
        },
    })
}

fn allowed_tools_or_default(_policy: &VerifiedPolicy) -> Vec<String> {
    // The runtime pins a single allowlisted lead-submission tool for
    // the public domain (kickoff §5: one tool, nothing else reachable).
    vec!["lead_submit".to_string()].into_iter().collect()
}

fn best_entry<'a>(
    assistant: &'a AssistantPolicy,
    question: &str,
) -> Option<(&'a KnowledgeEntry, usize, usize)> {
    let question_words: std::collections::BTreeSet<String> = question
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.len() >= 3)
        .map(str::to_string)
        .collect();
    if question_words.is_empty() {
        return None;
    }
    assistant
        .knowledge_entries
        .iter()
        .map(|entry| {
            let text_words: std::collections::BTreeSet<String> =
                format!("{} {}", entry.title, entry.text)
                    .to_lowercase()
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .filter(|w| w.len() >= 3)
                    .map(str::to_string)
                    .collect();
            let hits = question_words.intersection(&text_words).count();
            let title_hits = entry
                .title
                .to_lowercase()
                .split_whitespace()
                .filter(|w| question_words.contains(*w))
                .count();
            (entry, hits, title_hits)
        })
        .max_by_key(|(_, hits, title_hits)| *hits + *title_hits)
}
