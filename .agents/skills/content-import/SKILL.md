---
name: content-import
description: "Record a batch of source content from one pinned Git commit, using wms content import. Safe to repeat."
---

# content-import

Copies content from one exact Git commit into the Engine for review. It does not change the live site.

## Before you start

You need the commit, a hash of the source and a JSON list of documents. Each document must have a `slug`.

## Command

```sh
wms content import --site <site> --pinned-commit <sha> \
  --source-hash <hash> [--source-ref <ref>] --documents <file.json> [--apply]
```

Without `--apply`, this is a preview. `--source-type` defaults to `git`.

## Rules

- The same commit and hash return the stored batch with `replayed = true`. Nothing is duplicated.
- A document without a `slug` fails the import with `CONFLICT`. It is never skipped silently.
- A site outside your tenant fails with `TENANT_SCOPE_INVALID` and exit code 1.
- Every imported document and version keeps its source type, commit and hash.

## Result

`batchUuid`, `dedupeKey`, `documentCount`, `replayed`. Exit code 0.
