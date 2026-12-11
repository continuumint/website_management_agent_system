# deployment-observe

Execution skill of the Assistant orchestrator (contract v0.4, E-06,
A-05). Appends HMAC-signed provider observations to a fenced deploy run
(`appendProviderDeployment`) and reads the reconcile state for parked
runs.

## Preconditions
- An active deploy claim exists (`running` or
  `pending_reconciliation`); the runtime holds its fence token.
- The tenant HMAC key material is resolved (reference, never raw
  material, on the argument surface).

## Invocation
`ReleaseRuntime::observe(deployRunUuid, observation)` and
`ReleaseRuntime::reconcile_state(manifestUuid)` with `phase_of`
(`src/release/mod.rs`).

## Behavior
- The signature is the tenant HMAC over the canonical serialization of
  the observation string. The engine verifies it before storing; an
  unsigned or bad-signature callback is `FORBIDDEN` and refused, never
  stored.
- The observation hash replays: a repeated identical observation
  returns the stored row (`replayed = true`), never a duplicate.
- The fence must match the run's stored token hash (wrong token:
  `FORBIDDEN`); terminal runs (`completed`, `failed`) attach no
  further observations (`INVALID_TRANSITION`).
- The reconcile-state read path re-reads `deployRunsByManifest` and
  phases each run. A `pending_reconciliation` run is returned AS
  PARKED: reconciliation is separate human work; there is no retry
  here, and no unsigned fallback.

## Output
`--json`: `providerUuid`, `observationHash`, `replayed`;
`reconcile_state` returns `deployRunUuid`, `status`, `outcome`,
`evidence` per run. Exit 0. Offline, the twin (`simulated.rs`) mirrors
the same shapes with deterministic timestamps.
