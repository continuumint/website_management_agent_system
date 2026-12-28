# Phase 1 task notes

Notes recorded as each Phase 1 task is verified against the
acceptance register.

## T1-06: scoped live transport, recovery after timeout

Acceptance IDs P1-02, LEAD-03, LEAD-05.

Existing tests in `tests/phase_1_acceptance.rs` cover the scope:

- `lead_03_e_lead_01_a02_concurrent_same_key_yields_one_lead_and_one_receipt` (LEAD-03)
- `lead_04_a02_website_leads_never_reach_a_crm_route` (P1-02: zero duplicates/forwards)
- `lead_05_e_lead_02_a02_lost_response_recovers_by_the_same_key_after_restart` (LEAD-05)
- `lead_05_a02_marketing_outage_before_commit_stays_pending_then_fails_on_absence` (LEAD-05)
- `lead_05_a02_definite_rejection_fails_with_exit_one_and_resubmits_explicitly` (LEAD-05)

`AssistantOrchestrator::submit` writes the original opaque
submission key before dispatch. Timeouts and ambiguous errors stay
pending. The sweep recovers a stale Submitting by key. Live transport
stays disabled until gateway certification: `--transport live`
refuses before any write.

15 passed on the offline twin. No new code required to meet T1-06.
