---
name: social-draft
description: Author and freeze social post drafts through the wms social surface (contract v0.7). Authoring only; decisions stay human, account linking is person-only.
---

# social-draft

Draft a post on one of the constrained platforms (linkedin | x | bluesky),
freeze it into an immutable version, and hand the frozen post hash to review.
You never decide, never link accounts, never call a provider.

## Steps

1. Confirm the platform is one of linkedin, x, bluesky; anything else is a
   CONFLICT before any engine call.
2. `wms social draft --site <site> --platform <platform> --body "<text>"`
   (preview first, `--apply` to execute). Use `@file` for longer bodies and
   `--media-refs` / `--link-metadata` for attachments and links.
3. Freeze exactly what was reviewed:
   `wms social freeze --draft <uuid> --expected-draft-revision <n>` with
   `--apply`. The frozen row's `postHash` is what any approval binds.
4. If freezing reports STALE_SUBJECT, the draft changed since you read it.
   Re-read the draft, re-freeze the current content, and treat any prior
   approval of an older hash as void (the decision binds the post hash).
5. Read frozen versions with `wms social versions-by-draft`-style reads
   through the runtime; every version row carries its own post hash.

## Rules

- Authoring (draft, freeze) is agent-allowed; the review request freeze
  submits is decided by a person in the workbench.
- A later draft edit freezes to a different post hash; prior authorization
  does not carry over.
- Never fabricate or simulate a decision.
