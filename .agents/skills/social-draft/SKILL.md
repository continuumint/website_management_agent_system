---
name: social-draft
description: "Write a social post draft for LinkedIn, X or Bluesky and freeze it for human review, using wms social draft and freeze."
---

# social-draft

Writes a post and freezes it as a version that a person can approve. **You never approve posts, link accounts or contact a social network.**

## Steps

1. **Write the draft.** The platform must be `linkedin`, `x` or `bluesky`.

   ```sh
   wms social draft --site <site> --platform <platform> --body "<text>" \
     [--media-refs <refs>] [--link-metadata <json>] [--apply]
   ```

   For longer text, use `--body @file`.

2. **Freeze it,** with the draft revision you reviewed.

   ```sh
   wms social freeze --draft <uuid> --expected-draft-revision <n> [--apply]
   ```

3. **Keep the `postHash`.** The approval applies to that hash only.

Without `--apply`, both commands are previews.

## Rules

- `STALE_SUBJECT` means that the draft changed. Read it again before you freeze it.
- Any edit gives a new hash, and the earlier approval no longer applies.
- Never invent or simulate a decision.

Next: [social-preflight](../social-preflight/SKILL.md).
