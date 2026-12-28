# Phase 0 tool catalog additions

This file holds the Phase 0 tool catalog additions that live in the
Agent. The cross-project record at
`website_management_platform/docs/PHASE_0_OPERATOR_TOOL_CATALOG.md`
references this file.

## Agent tools that exist today

| Tool | Source | What it does |
|---|---|---|
| `knowledge-answer` | `src/assistant/session.rs:167` | Creates a session, generates a fixture answer, no engine write |
| `lead-review` | `src/assistant/lead_review.rs:65` | Creates a session, prepares a lead review |
| `lead-submit` | `src/assistant/lead_submit.rs:67` | Creates a session, prepares a handoff, submits the four outcome writes |
| `lead-reconcile` | `src/assistant/lead_reconcile.rs:54` | Reads a handoff, calls Marketing receipt lookup, reconciles |

The tool allowlist `["lead_submit"]` lives at `src/assistant/pin.rs:66`.

## Confirmation digest

`config_version_uuid`, `consent_policy_version`, `contact_purpose`,
`fields (name→value, values included)`, `session_uuid`, `site_uuid`.
SHA-256 over canonical JSON (`src/assistant/lead_review.rs:122-141`,
`src/config.rs:17-49`). The Phase 0 review recommends binding the
actor into the digest as well; that is an open follow-up.

## Visitor and operator separation

A visitor token hashes to an `AssistantSessionModel` row owned by
the calling agent or operator principal. The Engine never sees the
visitor as a principal; `utils/actors.py:313-317` rejects a visitor
principal with `FORBIDDEN`.

## Fault switches (offline simulator only)

`WMS_OFFLINE_FAULTS=drop_intake_response,drop_receipt_lookup,reject_intake,expire_sessions,expire_leases,fail_outcome_writes,fail_outcome_writes_after_intake`
(`src/cli.rs:900-913`, `src/simulated.rs:613-629`). The live
transport refuses `WMS_OFFLINE_FAULTS` (`src/cli.rs:920-927`).

## Phase 0 tool catalog (draft)

The Phase 0 draft tool catalog lives at
`website_management_platform/drafts/p0_06_tool_catalog.json` and is
validated by `python checks.py p0-06`. The Agent files named here
implement every tool the catalog declares.

## Threat cases

The Phase 0 threat cases live at
`website_management_platform/drafts/p0_06_threat_cases.json`. Each
case maps to an existing fixture or skill named in the Agent
codebase.
