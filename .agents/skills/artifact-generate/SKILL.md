# artifact-generate

Execution skill of the Agent orchestrator (contract v0.5, A-06).
Generates the deterministic locale artifacts (per-locale `sitemap`,
`llms_txt`, `hreflang_map`) from the translation policy plus the
content versions already recorded by the content runtime, then
publishes them with provenance (`putArtifact`).

## Preconditions
- A translation policy pointer exists for the site
  (`wms locales policy put` when none exists).
- Content versions exist for the locales being rendered; a locale
  with no recorded versions simply produces no sitemap.
- Generation is pure: identical policy + content versions produce
  byte-identical content, so regeneration needs no engine call and
  the engine's content-hash dedupe replays existing rows.

## Invocation
```
wms locales artifact generate --site <site> --origin <https://origin> \
  [--apply] [--json]
wms locales artifact list [--site <site>] [--kind <kind>] [--json]
```

## Behavior
- Artifacts bind provenance: `generatedFromPolicyUuid` and the exact
  `generatedFromContentVersionUuids` they were rendered from.
- `generate` without `--apply` previews; `--apply` executes.
- Re-running generation replays every artifact (`replayed = true`)
  and creates no duplicates; a changed policy or content version is
  what produces a new row.
- Publishing is an ordinary contract mutation, not a deploy: no
  release manifest, target or deploy run is touched here.

## Output
`--json`: per artifact `kind`, `locale`, `contentHash`,
`artifactUuid`, `generatedFromContentVersionUuids`, `replayed`.
Exit 0; preview renders the planned run with no write.
