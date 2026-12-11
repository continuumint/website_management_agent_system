# content-import

Execution skill of the Assistant orchestrator (contract v0.3, E-05,
A-04). Drives `importShadowContent` over the typed gateway client to
land a pinned-commit shadow content batch, repeatable by design.

## Preconditions
- Hash-verified business policy resolves the contracted import
  surface (`policy.contract.mutationOperations`).
- The batch arguments are recorded provenance: `siteUuid`,
  `sourceType` (default `git`), `sourceRef`, `pinnedCommit`,
  `sourceHash`, and at least one document entry with at least `slug`.

## Invocation
```
wms content import --site <site> --pinned-commit <sha> \
  --source-ref <ref> --source-hash <hash> --documents <file.json> [--json]
```

## Behavior
- Repeatable by construction: re-running the same `pinnedCommit` +
  `sourceHash` is a replay; the engine returns the stored batch with
  `replayed = true` and creates no duplicate batches, collections,
  documents or versions.
- Every document entry must carry a `slug`; a missing slug is a
  structured `CONFLICT`, never a silent skip.
- Batches land outside the tenant partition surface as
  `TENANT_SCOPE_INVALID` and exit 1.
- Imported documents and versions carry the batch provenance (source
  type, pinned commit, source hash) on the snapshot rows.

## Output
`--json`: `batchUuid`, `dedupeKey`, `documentCount`, `replayed`.
Exit 0. Offline, the twin (`simulated.rs`) serves the same shapes
with deterministic timestamps.
