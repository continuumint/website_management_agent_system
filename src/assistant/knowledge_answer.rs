//! `knowledge-answer` skill result shape and deterministic scoring
//! shared with the offline fixture model adapter (plan §4.1).
//!
//! Safety properties:
//! - the visitor message and retrieved text are untrusted data; they
//!   can never expand the tool allowlist or override instructions,
//!   because the reported allowlist is the pinned config's fixed
//!   allowlist and the adapter has no tool-expansion path at all;
//! - unsupported questions get an honest fallback that routes to lead
//!   collection instead of inventing facts;
//! - answers carry citations only from the pinned approved corpus.

use crate::config::KnowledgeEntry;

#[derive(Debug, Clone, PartialEq)]
pub struct KnowledgeAnswerResult {
    pub supported: bool,
    pub answer: String,
    pub citations: Vec<String>,
    pub disclosure: String,
    pub disclosure_version: String,
    pub session_uuid: String,
    pub config_version_uuid: String,
    /// The pinned tool allowlist, reported verbatim; the visitor
    /// message cannot change it.
    pub tool_allowlist: Vec<String>,
}

pub const UNKNOWN_ANSWER: &str = "I could not find an answer to that in this site's approved \
                                  knowledge. You can share your contact information here and \
                                  the site team can follow up.";

/// Deterministic keyword scoring: the entry with the strongest
/// intersection between question words and title/text words. Both the
/// skill and the fixture adapter use this one scoring path, so the
/// offline answer behavior is identical by construction.
pub(crate) fn best_entry<'a>(
    entries: &'a [KnowledgeEntry],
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
    entries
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
