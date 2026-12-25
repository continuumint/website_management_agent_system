---
name: release-preflight
description: "Claim an approved release and record its progress under a fence token, using wms release begin, renew and complete."
---

# release-preflight

Claims a deployment that a person has approved, keeps the claim alive and records the result. Protected CI does the deployment itself.

## Before you start

- The manifest is frozen. See [manifest-build](../manifest-build/SKILL.md).
- A person has approved its exact hash in the Workbench.

## Command

```sh
wms release begin --manifest <manifest-uuid> --manifest-hash <hash> [--apply]
wms release renew --run <deploy-run-uuid> [--apply]
wms release complete --run <deploy-run-uuid> \
  --outcome <completed|failed|unknown> [--evidence '<json>'] [--apply]
```

Without `--apply`, each is a preview.

`begin` saves the fence token in the state folder, and the other commands read it from there. **The Engine returns the token only once.** Never print it.

## Errors

| Error | Meaning |
|---|---|
| `STALE_SUBJECT` | The hash is not the frozen one |
| `FORBIDDEN` | No approval for this hash, or the wrong fence token |
| `INVALID_TRANSITION` | The run is already finished |
| `CONFLICT` | The run is waiting for reconciliation |

## Rules

- Repeating `begin` returns the same claim without a new token.
- **An expired lease does not mean that the deployment failed.** The run waits for reconciliation, with exit code 4.
- If you do not know the result, record `unknown`. Never guess, and never deploy again to find out.

## Result

`deployRunUuid`, `status`, `leaseExpiresAt`, `outcome`, `evidence`. Exit code 0, or 4 when the result is unknown. Next: [deployment-observe](../deployment-observe/SKILL.md).
