# lead-submit

Execution skill of the Assistant orchestrator (plan §5, kickoff §4.3).
Performs the visitor-confirmed local lead handoff.

## Preconditions
- A lead-review confirmation digest for the exact field revision.
- Live Marketing intake stays hard-gated: the live transport refuses
  until the Marketing Engine owner certifies local-only intake
  (kickoff §4.3). Offline runs use the simulated engines.

## Invocation
```
wms leads submit --site <site> --token <visitor-token> \
  --consent-policy-version <v> [--field name=<value>]... \
  [--apply --confirm <digest>] [--submission-key <key>] [--json]
```

## Behavior
- Default is preview (no writes; exit 0).
- `--apply`: `prepareLeadHandoff` (mints or reuses the stable
  submission key, HMACs the exact payload) → `Submitting` → certified
  local-only intake with the SAME key → outcome record.
- Exit codes: `0` durable receipt confirmed; `1` definite structured
  rejection or bad input; `4` outcome unknown (pending reconciliation —
  never resubmit, never mint a new key).
- Contact values flow only into typed intake arguments; never logged,
  echoed, or fingerprinted here (the engine stores the HMAC only).

## Output
`--json`: `recoveryState`, `handoffUuid`, `submissionKey`,
`remoteReceiptReference`, `outcome`.
