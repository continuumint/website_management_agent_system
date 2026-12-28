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

## T1-07: host-bound relay, async widget, answer/decline

Acceptance IDs LEAD-01, LEAD-07, LEAD-09. LEAD-10 (a11y) is owned by the Workbench.

Existing tests in `tests/phase_1_acceptance.rs` and `tests/assistant_eval.rs`
cover the agent-side scope:

- `lead_01_a01_injection_and_cross_tenant_requests_get_no_admin_capability` (LEAD-01)
- `lead_07_a01_quality_evaluation_meets_grounded_and_refusal_targets` (LEAD-07)
- `lead_09_a01_flooding_and_oversize_stop_before_model_and_marketing` (LEAD-09)
- `english_seed_answers_cite_only_the_expected_fixture` (LEAD-07 grounding)
- `english_seed_declines_unknown_questions_without_writes` (LEAD-07 refusal)
- `no_usable_disclosure_blocks_before_opening_a_session` (LEAD-07 disclosure gate)

The async, host-bound relay and the disclosure gate are documented in
`docs/CLI_RUNBOOK.md`. Site/widget work for LEAD-10 lives under
website_management_workbench. No new code required for the agent side
to meet T1-07.

## T1-08: validate structured fields outside prompts

Acceptance IDs LEAD-02, LEAD-08. P1-04 (prompt/log redaction) is
covered by policy; structural inspection of the model context lives
in `tests/assistant_eval.rs`.

Existing tests in `tests/phase_1_acceptance.rs` cover:

- `lead_02_a01_stale_confirmation_and_bad_fields_never_write` (LEAD-02)
- `lead_02_a01_cli_preview_and_unconfirmed_apply_never_write` (LEAD-02)
- `lead_08_a01_non_default_locale_records_the_matching_disclosure_version` (LEAD-08)

Confirmation digest is bound to the exact payload, site, locale and
consent version. Edits invalidate the confirmation. Review expires
on policy change. Telemetry redaction is enforced in the policy
loader. No new code required for the agent side to meet T1-08.
