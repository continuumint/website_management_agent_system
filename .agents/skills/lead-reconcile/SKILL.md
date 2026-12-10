# lead-reconcile

Execution skill of the Assistant orchestrator (plan §5, kickoff §4.3).
Resolves a pending handoff against the ORIGINAL submission key.

## Preconditions
- A handoff in `PendingReconciliation` (a lost response).
- Receipt lookup by the same key under the mapped tenant; lookup never
  has CRM side effects (kickoff §4.3 item 4 — fixture-only until
  certification).

## Invocation
```
wms leads reconcile --handoff-uuid <uuid> [--receipt-found auto|found|absent|unknown] \
  [--receipt-reference <ref>] [--json]
wms leads get --handoff-uuid <uuid> [--json]
```

## Behavior
- Found → the handoff records Received with the durable receipt
  reference (exit 0).
- Explicit absence → `Failed`; the confirmed transient fields are gone
  and no remote commit exists, so ask the visitor to review and
  resubmit (exit 1). PII is never reconstructed from logs.
- Unknown/inconclusive → the outcome-unknown write stays pending
  (exit 4); do NOT resubmit; the key is unchanged.
- `auto` (default) lets the receipt lookup decide; a failed lookup
  forwards an inconclusive round rather than a false absence.

## Output
`--json`: `recoveryState`, `handoffUuid`, `resolved`,
`remoteReceiptReference`.
