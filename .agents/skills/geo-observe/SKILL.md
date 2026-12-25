---
name: geo-observe
description: "Record whether an AI search surface cited the site for a set of queries, using wms performance observe."
---

# geo-observe

Records one observation from one AI search surface: was the site cited?

## Command

```sh
wms performance observe --site <site> --query-cohort "<queries>" \
  --status <status> [--citation-refs <ref,ref>] [--locale <locale>] \
  [--surface <surface>] [--observed-at <iso-8601>] \
  [--evidence-notes @<file.json>] [--apply]
```

Without `--apply`, this is a preview.

Pass JSON as text, or as `@file.json`. The `@` is required for a file.

| Status | Use when |
|---|---|
| `cited` | The answer cited the site |
| `not-observed` | You checked, and the site was not cited |
| `unavailable` | The surface could not be reached |
| `not-checked` | Nobody checked |

## Rules

- Record what you saw. **Never turn "unavailable" or "not checked" into a zero or a score.**
- One observation does not measure overall visibility.
- Repeating the same observation returns the stored one with `replayed = true`.

## Result

`observationUuid`, `observationHash`, `status`, `observedAt`, `citationRefs`, `replayed`. Exit code 0.
