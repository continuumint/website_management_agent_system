---
name: manifest-build
description: "Check a release's exact content versions and freeze them as a manifest for human approval, using wms release build-preflight and freeze."
---

# manifest-build

Lists the exact content versions in a release and freezes the list. **A frozen manifest is a proposal.** A person must approve that exact hash in the Workbench.

## Before you start

For each content version you need its ID, its 64-character hash and its version number. You also need one site and one deployment target.

## Command

```sh
wms release build-preflight --site <site> --target <target> --title "<title>" \
  --item <version-uuid>:<hash>:<version-number> [--item ...]
wms release freeze --site <site> --target <target> --title "<title>" \
  --item <version-uuid>:<hash>:<version-number> [--item ...] [--apply]
```

1. Run `build-preflight`. It checks the format and shows the hash, and sends nothing.
2. Run `freeze` with the same options. Without `--apply`, it is a preview.
3. Confirm that both hashes match.

## Rules

- The same items return the existing manifest with `replayed = true`.
- Any change gives a new hash, and the earlier approval no longer applies.
- **Check the content yourself.** Neither command confirms that an item exists, is approved or belongs to this site.
- You cannot approve the manifest.

## Result

`manifestUuid`, `manifestHash`, `itemCount`, `replayed`. Exit code 0. Next: [release-preflight](../release-preflight/SKILL.md).
