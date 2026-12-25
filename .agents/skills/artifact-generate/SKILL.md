---
name: artifact-generate
description: "Build a site's sitemaps, llms.txt and hreflang map from its translation policy and recorded content, using wms locales artifact."
---

# artifact-generate

Builds one sitemap per language, one `llms.txt` and one `hreflang` map, then stores them with a record of what they were built from. It never deploys them.

## Before you start

- The site has a translation policy. If not, use [locale-policy](../locale-policy/SKILL.md).
- Content versions exist. A language without any gets no sitemap.

## Command

```sh
wms locales artifact generate --site <site> --origin <https://origin> [--apply]
wms locales artifact list [--site <site>] [--kind <kind>]
```

Without `--apply`, `generate` is a preview.

## Rules

- The same policy and content always produce the same files. Running it again returns the stored ones with `replayed = true`.
- Each file records the policy and the exact content versions behind it.
- A stored file is not a published file. Publishing needs a release.

## Result

For each file: `kind`, `locale`, `contentHash`, `artifactUuid`, `generatedFromContentVersionUuids`, `replayed`. Exit code 0.
