//! Concurrent same-key submissions (engine scenario E-LEAD-01).
//!
//! N OS threads submit the SAME submission key with the same confirmed
//! payload: every thread receives the SAME durable receipt (one
//! receipt total, no duplicates, no check-then-insert race). A second
//! test reuses the key with a changed payload and gets a CONFLICT.

use std::sync::Arc;

use wms::marketing::intake::{IntakeError, IntakeStore};

#[test]
fn concurrent_same_key_submissions_produce_one_receipt() {
    const THREADS: usize = 16;
    const SUBMITS_PER_THREAD: usize = 25;
    let store = Arc::new(IntakeStore::new());

    let mut handles = Vec::new();
    for _ in 0..THREADS {
        let store = Arc::clone(&store);
        handles.push(std::thread::spawn(move || {
            let mut receipts = Vec::new();
            for _ in 0..SUBMITS_PER_THREAD {
                let (receipt, created) = store
                    .commit("sub-key-concurrent", "payload-sha-fixed")
                    .expect("commit");
                assert!(!receipt.receipt_id.is_empty());
                receipts.push((receipt.receipt_id, created));
            }
            receipts
        }));
    }

    let mut ids = std::collections::BTreeSet::new();
    let mut created_true = 0usize;
    let mut created_false = 0usize;
    for handle in handles {
        for (receipt_id, created) in handle.join().expect("thread") {
            ids.insert(receipt_id);
            if created {
                created_true += 1;
            } else {
                created_false += 1;
            }
        }
    }

    // Exactly one receipt identity, one create, THREADS*SUBMITS - 1
    // idempotent replays of the original receipt.
    assert_eq!(ids.len(), 1, "one durable receipt under one key");
    assert_eq!(created_true, 1);
    assert_eq!(created_false, THREADS * SUBMITS_PER_THREAD - 1);
}

#[test]
fn changed_payload_under_reused_key_conflicts() {
    let store = IntakeStore::new();
    let (first, created) = store
        .commit("sub-key-change", "payload-sha-a")
        .expect("first commit");
    assert!(created);

    let (replayed, replayed_created) = store
        .commit("sub-key-change", "payload-sha-a")
        .expect("exact replay");
    assert!(!replayed_created);
    assert_eq!(replayed.receipt_id, first.receipt_id);

    let error = store
        .commit("sub-key-change", "payload-sha-b")
        .expect_err("changed payload");
    assert!(matches!(error, IntakeError::PayloadConflict(key) if key == "sub-key-change"));

    // The original receipt survives the conflict untouched.
    let after = store.lookup("sub-key-change").expect("original receipt");
    assert_eq!(after.receipt_id, first.receipt_id);
}

#[test]
fn distinct_keys_get_distinct_receipts() {
    let store = IntakeStore::new();
    let (a, _) = store.commit("key-a", "sha").expect("commit a");
    let (b, _) = store.commit("key-b", "sha").expect("commit b");
    assert_ne!(a.receipt_id, b.receipt_id);
}
