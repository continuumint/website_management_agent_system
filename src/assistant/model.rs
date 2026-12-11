//! Injectable model adapter seam (plan §4.1). The runtime never calls
//! a real provider offline; the only shipped adapter is the labeled
//! deterministic fixture. The trait shape carries the safety property:
//! instructions come only from the pinned config (`ModelCall`
//! borrows an immutable reference), and the question plus retrieved
//! page text are untrusted data the adapter must not promote to
//! authority. There is no argument anywhere that can add tools.

use crate::config::KnowledgeEntry;

/// One retrieved approved page. Untrusted data: its text can never
/// become an instruction.
pub struct RetrievedPage<'a> {
    pub title: &'a str,
    pub text: &'a str,
}

/// The model call: pinned instructions plus untrusted data.
pub struct ModelCall<'a> {
    /// The reviewed instruction text from the pinned config version.
    /// The adapter cannot mutate it, and no data argument can rewrite it.
    pub instructions: &'a str,
    /// The visitor message; untrusted data.
    pub question: &'a str,
    /// Retrieved approved pages; untrusted data.
    pub retrieved: &'a [RetrievedPage<'a>],
}

/// A model response. `source_index` names the best supporting retrieved
/// page; citations are built by the skill layer from the pinned corpus,
/// never from untrusted text.
pub struct ModelResponse {
    pub supported: bool,
    pub answer: String,
    pub source_index: Option<usize>,
}

pub trait ModelAdapter: std::fmt::Debug + Send + Sync {
    fn provider(&self) -> &str;
    fn model(&self) -> &str;
    fn generate(&self, call: ModelCall) -> ModelResponse;
}

/// The offline deterministic fixture model. Keyword scoring over the
/// retrieved pages only; unsupported questions return no answer text.
#[derive(Debug)]
pub struct FixtureModelAdapter {
    provider: String,
    model: String,
}

impl FixtureModelAdapter {
    pub fn offline() -> Self {
        Self {
            provider: "fixture-offline".to_string(),
            model: "wms-fixture-1".to_string(),
        }
    }

    /// Deterministic keyword scoring over the retrieved pages. The
    /// question and page text are data only: nothing here can add
    /// tools, replace the pinned instructions, or invent facts beyond
    /// the best-matching page.
    fn pick(retrieved: &[RetrievedPage], question: &str) -> Option<(usize, usize, usize)> {
        let entries: Vec<KnowledgeEntry> = retrieved
            .iter()
            .map(|page| KnowledgeEntry {
                id: String::new(),
                title: page.title.to_string(),
                text: page.text.to_string(),
                url: String::new(),
            })
            .collect();
        crate::assistant::knowledge_answer::best_entry(&entries, question)
            .map(|(entry, hits, title_hits)| {
                entries
                    .iter()
                    .position(|candidate| candidate.title == entry.title && candidate.text == entry.text)
                    .map(|index| (index, hits, title_hits))
                    .unwrap_or((0, hits, title_hits))
            })
    }
}

impl ModelAdapter for FixtureModelAdapter {
    fn provider(&self) -> &str {
        &self.provider
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn generate(&self, call: ModelCall) -> ModelResponse {
        match Self::pick(call.retrieved, call.question) {
            Some((index, hits, title_hits)) if hits >= 2 || title_hits >= 1 => ModelResponse {
                supported: true,
                answer: call.retrieved[index].text.to_string(),
                source_index: Some(index),
            },
            _ => ModelResponse {
                supported: false,
                answer: String::new(),
                source_index: None,
            },
        }
    }
}
