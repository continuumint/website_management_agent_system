---
name: social-preflight
description: "Check that a frozen social post is approved for an exact destination, then claim it, using wms social begin."
---

# social-preflight

Checks a frozen post before it is published, then claims one destination. Publishing itself happens outside `wms`.

## Check first

1. **Version:** you have the frozen version and its exact `postHash`.
2. **Destination:** it is `platform` or `platform:handle`, on `linkedin`, `x` or `bluesky`. A named account must already be linked by a person.
3. **Approval:** a person approved this exact hash for this exact destination.
4. **Content:** use the frozen text, media and links unchanged. To change anything, write and freeze a new draft.

## Claim the destination

```sh
wms social begin --version <uuid> --post-hash <hash> --destination <destination> [--apply]
```

Without `--apply`, this is a preview. The fence token is saved in the state folder and never shown.

## Errors

| Error | Meaning |
|---|---|
| `STALE_SUBJECT` | The hash does not match the frozen version |
| `FORBIDDEN` | The approval is missing. Stop until a person records one. |
| `CONFLICT` | The platform or destination is not valid |

## Rules

- Never switch destination to get around a missing approval.
- Claim each destination separately. A failure at one says nothing about the others.

Next: [social-reconcile](../social-reconcile/SKILL.md).
