---
name: deployment-observe
description: "Add signed provider evidence to a claimed deployment and read the state of its runs, using wms release observe and reconcile."
---

# deployment-observe

Records what the hosting provider reported about a deployment, and shows runs whose result is unknown.

## Before you start

- The run is `running` or `pending_reconciliation`.
- You hold its fence token. `begin` saved it in the state folder.

## Command

```sh
wms release observe --run <deploy-run-uuid> --observation '<json>' [--apply]
wms release reconcile --manifest <manifest-uuid>
```

Without `--apply`, `observe` is a preview. `reconcile` only reads.

## Rules

- Each observation is signed with the tenant's key. An unsigned or badly signed one returns `FORBIDDEN` and is not stored.
- Repeating an observation returns the stored one with `replayed = true`.
- A wrong fence token returns `FORBIDDEN`. A finished run accepts no more observations and returns `INVALID_TRANSITION`.
- **Report an unknown result as unknown.** Do not deploy again. A person must check with the provider.

## Result

`observe`: `providerUuid`, `observationHash`, `replayed`. `reconcile`: each run's `deployRunUuid`, `status`, `outcome` and `evidence`. Exit code 4 means that a run still needs reconciliation.
