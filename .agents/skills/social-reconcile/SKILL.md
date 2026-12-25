---
name: social-reconcile
description: "Record the outcome of a social post and settle unknown results without posting again, using wms social observe and reconcile."
---

# social-reconcile

Records what happened to a claimed post, including when nobody knows.

## 1. Record the outcome

```sh
wms social observe --publication <uuid> --result <posted|failed|unknown> \
  [--provider-refs <refs>] --observation '<json>' [--apply]
```

- `posted` needs the provider's reference, such as the post ID. Without one, the result is `CONFLICT`.
- `unknown` leaves the post waiting for reconciliation. No further attempt is allowed.

## 2. Settle an unknown result

Check the provider's account, then record what you found:

```sh
wms social reconcile --publication <uuid> \
  --finding <posted|not-found|still-ambiguous> \
  [--provider-refs <refs>] [--evidence '<json>'] [--apply]
```

| Finding | Effect | Exit code |
|---|---|---|
| `posted` | Settled; needs the provider's reference | 0 |
| `not-found` | Stored as evidence; still pending | 4 |
| `still-ambiguous` | Stored as evidence; still pending | 4 |

Without `--apply`, both commands are previews.

## Rules

- **Not finding a post does not prove that it failed.** It may only be delayed.
- Never post again to settle an unknown result.
- A wrong fence token returns `FORBIDDEN`. Read it from the state folder; never guess it.
- Report every pending post, so that a person can follow it up.
