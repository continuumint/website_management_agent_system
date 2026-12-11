# manifest-build

Execution skill of the Assistant orchestrator (contract v0.4, E-06,
A-05). Builds a release manifest from pinned content versions and
freezes it through `freezeReleaseManifest` over the typed gateway
client. A frozen manifest is a PROPOSAL: it waits for a human approve
decision on the v0.3 decision surface.

## Preconditions
- Hash-verified business policy resolves `freezeReleaseManifest` on
  `policy.contract.mutationOperations`.
- The content versions to release are pinned: each carries a
  `versionUuid`, a 64-hex `contentHash`, and a `versionNo`.
- The release binds one site and one authorized deployment target
  (`siteUuid`, `targetUuid`).

## Invocation
`wms release manifest build` via `ReleaseRuntime`
(`src/release/mod.rs`): `build_item_bindings` -> `preflight` ->
`freeze`.

## Behavior
- Every release item binds its exact version: `item_type` is pinned
  to `content_version`, with `subject_uuid`, `subject_hash` (64-hex)
  and `exact_version`. A binding that cannot be constructed locally
  is an error before any engine call.
- Local preflight validates the bindings; the manifest content hash is
  computed locally (canonical JSON; items sorted by their binding) and
  compared against the engine's returned `manifestHash`.
- Hash dedupe: an identical freeze replays the stored manifest
  (`replayed = true`) and creates no duplicates.
- An edited item set freezes to a DIFFERENT hash, which the v0.3
  decision surface does not authorize: edits implicitly invalidate
  affected approval. There is no new approval path.
- `recordContentDecision` is NOT exposed on this surface; the approve
  decision is recorded by a person in the workbench.

## Output
`--json`: `manifestUuid`, `manifestHash`, `itemCount`, `replayed`.
Exit 0. Offline, the twin (`simulated.rs`) mirrors the same shapes with
deterministic timestamps.
