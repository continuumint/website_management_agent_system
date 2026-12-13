---
name: recovery-sweep
description: An evidence-only enumeration of parked reconciliation states across release, social and marketing handoffs; PAUSED by default (plan §7 A-07).
---

# recovery-sweep

A monitoring schedule. Its default state is PAUSED: it does nothing
until an operator enables it for the session.

## Default state

- `wms monitoring schedules` lists it PAUSED.
- Enable explicitly (recorded operator action):
  `wms monitoring enable --schedule recovery-sweep`
  (recorded to `<state-dir>/monitoring-schedules.json`).
- Disable: `wms monitoring disable --schedule recovery-sweep`.

## Trigger

`wms monitoring run sweep [--site <site-uuid>]` (after enabling).
A run of a paused schedule refuses with exit 1.

## Data sources

Only recorded engine rows are read, never written. The sweep reads:
- release: `releaseManifestList` and each manifest's
  `deployRunsByManifest`, matching runs parked at
  `pending_reconciliation`;
- social: `socialPostDraftsBySite` → `socialPostVersionsByDraft` →
  `socialPublicationsByVersion`, matching publications parked at
  `pending_reconciliation`;
- marketing: `leadHandoffList(recoveryState: PendingReconciliation)`.

## Evidence-only rule

Findings are recorded pointers (surface, subject uuid, state, and a
pointer object locating the row). The sweep carries no mutation path:
it never completes a deploy run, never resolves or retries a social
publication, never reconciles a lead handoff, and never re-dispatches
any write. Reconciliation stays the existing explicit commands
(`wms release reconcile`, `wms social reconcile`, `wms leads
reconcile`), which a person runs after reviewing the pointers.

## Exit behavior

A sweep with parked findings still exits 0: findings ARE the expected
product, and the `--json` payload carries them. Absence or
inconclusiveness is reported as such; the sweep never proves a write
failed and never concludes success from a finding.
