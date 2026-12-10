//! Offline intake store: the deterministic stand-in for the Marketing
//! Engine's local-only lead intake (kickoff §4.3 items 3–4).
//!
//! Contract semantics it encodes (the fixes the legacy path lacks):
//! - a unique tenant-scoped transport idempotency key (insert-once
//!   under one lock, no check-then-insert race);
//! - the same key with the same confirmed payload is idempotent and
//!   returns the ORIGINAL receipt (never mints a new one);
//! - the same key with a changed confirmed payload is a `CONFLICT`;
//! - an atomic lead-plus-receipt commit;
//! - authorized receipt lookup with no CRM side effects.
//!
//! No PII is stored: the store keys on the non-PII submission key and
//! the payload content hash, exactly as the fingerprint-only design
//! requires.

use std::collections::BTreeMap;
use std::sync::Mutex;

const INTAKE_SOURCE: &str = "website_chat";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IntakeError {
    #[error("CONFLICT: submission key {0} was already used for a different confirmed payload")]
    PayloadConflict(String),
    #[error("internal: intake store poisoned")]
    Poisoned,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntakeReceipt {
    pub receipt_id: String,
    pub submission_key: String,
    pub payload_sha256: String,
    pub source: String,
    /// Deterministic commit ordinal; the clock is simulated, not wall
    /// time, so fixtures and tests are reproducible.
    pub committed_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct IntakeEntry {
    receipt: IntakeReceipt,
}

/// Shared store. Safe for concurrent same-key submissions: each
/// `commit` is a single atomic map operation under one lock, so N
/// racing threads yield one receipt.
pub struct IntakeStore {
    entries: Mutex<BTreeMap<String, IntakeEntry>>,
    receipt_counter: std::sync::atomic::AtomicU64,
}

impl Default for IntakeStore {
    fn default() -> Self {
        Self::new()
    }
}

impl IntakeStore {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(BTreeMap::new()),
            receipt_counter: std::sync::atomic::AtomicU64::new(1),
        }
    }

    /// Commit-or-return-existing (atomic): the same key with the same
    /// payload hash resolves to the original receipt; a changed
    /// payload under a reused key is a CONFLICT.
    pub fn commit(
        &self,
        submission_key: &str,
        payload_sha256: &str,
    ) -> Result<(IntakeReceipt, bool), IntakeError> {
        let mut entries = self.entries.lock().map_err(|_| IntakeError::Poisoned)?;
        if let Some(entry) = entries.get(submission_key) {
            if entry.receipt.payload_sha256 == payload_sha256 {
                return Ok((entry.receipt.clone(), false));
            }
            return Err(IntakeError::PayloadConflict(submission_key.to_string()));
        }
        let ordinal = self
            .receipt_counter
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let receipt = IntakeReceipt {
            receipt_id: format!("rcpt-{ordinal:016x}"),
            submission_key: submission_key.to_string(),
            payload_sha256: payload_sha256.to_string(),
            source: INTAKE_SOURCE.to_string(),
            committed_at: ordinal,
        };
        let inserted = entries.insert(
            submission_key.to_string(),
            IntakeEntry {
                receipt: receipt.clone(),
            },
        );
        debug_assert!(inserted.is_none(), "unique key enforced atomically");
        Ok((receipt, true))
    }

    /// Authorized receipt lookup by the same key. Returns an explicit
    /// absence as `None` — never a fabricated retry and never a CRM
    /// side effect.
    pub fn lookup(&self, submission_key: &str) -> Option<IntakeReceipt> {
        self.entries
            .lock()
            .ok()?
            .get(submission_key)
            .map(|entry| entry.receipt.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_is_idempotent_for_same_key_and_payload() {
        let store = IntakeStore::new();
        let (first, created) = store.commit("k", "h").expect("commit");
        let (second, replayed) = store.commit("k", "h").expect("replay");
        assert!(created);
        assert!(!replayed);
        assert_eq!(first, second);
    }

    #[test]
    fn changed_payload_under_reused_key_conflicts() {
        let store = IntakeStore::new();
        store.commit("k", "hash-one").expect("commit");
        let error = store.commit("k", "hash-two").unwrap_err();
        assert!(matches!(error, IntakeError::PayloadConflict(_)));
    }

    #[test]
    fn lookup_returns_explicit_absence_as_none() {
        let store = IntakeStore::new();
        assert!(store.lookup("missing").is_none());
    }
}
