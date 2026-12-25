---
name: enhancement-propose
description: "Draft a content improvement tied to a recorded insight and an exact content version, using wms performance propose."
---

# enhancement-propose

Suggests new text for a page and links it to the evidence. **It is only a draft.** A person accepts or rejects it in the Workbench.

## Before you start

- The insight is recorded for this site. A missing one returns `CONFLICT`; one from another tenant returns `TENANT_SCOPE_INVALID`.
- You know the exact content version that the insight describes.

## Command

```sh
wms performance propose --site <site> --insight <insight-uuid> \
  --baseline-version <version-uuid> --proposed-text "<text>" \
  [--target-version <version-uuid>] [--limitations @<file.json>] [--apply]
```

Without `--apply`, this is a preview. `--proposed-text` also takes `@file.txt`. `--limitations` takes JSON text or `@file.json`; the `@` is required for a file.

## Rules

- `STALE_SUBJECT` means that the insight no longer matches that version. Start from current evidence.
- State the limits of the evidence. The reviewer relies on them.
- Accepting a proposal creates a draft revision. That draft still needs its own content review.
- You cannot accept proposals, link repositories or assign domains.

## Result

`proposalUuid`, `insightUuid`, `baselineContentVersionUuid`, `targetContentVersionUuid`, `status`, `limitations`. Exit code 0. The status stays `proposed` until a person decides.
