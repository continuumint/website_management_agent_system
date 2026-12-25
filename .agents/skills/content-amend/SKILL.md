---
name: content-amend
description: "Draft or revise a content document, freeze the version and ask a person to review it, using wms content amend."
---

# content-amend

Does three things in order: saves the draft, freezes it as a version that cannot change, and asks a person to review that exact version.

**You never record the review decision.** A person does that in the Workbench, and the Engine refuses agents.

## Command

```sh
wms content amend --site <site> --collection <collection-uuid> \
  --slug <slug> --title <title> [--locale <locale>] \
  [--document-uuid <uuid> --expected-revision <n>] \
  --content @content.json [--apply]
```

Without `--apply`, this is a preview. `--content` takes JSON text or `@file.json`.

## Rules

- **New document:** leave out `--document-uuid`. If the slug is already used in the collection, the result is `TENANT_SCOPE_INVALID`.
- **Existing document:** pass `--document-uuid` and the revision you read. `STALE_SUBJECT` means that someone changed it; read it again.
- Unchanged content returns the existing version. Changed content creates a new one.
- Repeating the command returns the open review request, not a second one.

## Result

`documentUuid`, `revision`, `versionUuid`, `contentHash`, `versionNo`, `versionReplayed`, `requestUuid`, `status`, `requestReplayed`. Exit code 0.
