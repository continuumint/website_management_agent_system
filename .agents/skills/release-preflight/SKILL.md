# release-preflight

Execution skill of the Assistant orchestrator (contract v0.4, E-06,
A-05). Validates release bindings locally and gates the frozen deploy
claim: `beginDeployRun`, `renewDeployLease`, `completeDeployRun`, all
fence-token guarded.

## Preconditions
- A frozen manifest exists (`ReleaseRuntime.freeze` succeeded).
- The workbench person has recorded the approve decision through
  `recordContentDecision` against the manifest's pending
  `release_manifest_review` request (subject hash = manifest hash).
- The agent runtime holds the plaintext fence token from the first
  `beginDeployRun` claim in one release (persisted per deploy run).

## Invocation
`ReleaseRuntime::begin_deploy_run(manifestUuid, expectedManifestHash)`,
then `renew_deploy_lease` / `complete_deploy_run` on the claim
(`src/release/mod.rs`).

## Behavior
- `beginDeployRun` is hash-gated: an `expected_manifest_hash` that does
  not match the frozen manifest hash is `STALE_SUBJECT` (acting on a
  stale subject).
- `beginDeployRun` is decision-gated: without a recorded human approve
  decision for the EXACT manifest hash it is `FORBIDDEN`; the v0.3
  decision surface is the only approval path.
- The manifest content hash dedupes the claim: a repeated
  `beginDeployRun` on the same manifest replays the existing claim and
  hands out NO second fence token. The plaintext ships exactly once;
  the engine stores only its SHA-256.
- Renew/complete present the fence token; a wrong token is `FORBIDDEN`
  before any write. A terminal run refuses lease renewal
  (`INVALID_TRANSITION`).
- Completing with outcome `unknown` (or past an expired lease) parks
  the run in `pending_reconciliation`. Lease expiry alone does NOT
  prove the write failed; the engine never auto-marks a deploy failed.
  A parked run refuses further fenced completions (`CONFLICT`):
  reconciliation is separate work, never a blind retry.

## Output
`--json`: `deployRunUuid`, `status`, `leaseExpiresAt`, `outcome`,
`evidence`. Exit 0 on success, 4 when the run parked in
`pending_reconciliation`. Offline, the twin (`simulated.rs`) mirrors
the same shapes with deterministic timestamps.
