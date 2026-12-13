# cutover-preflight

Read-only execution skill of the Agent orchestrator (contract v0.5,
A-06). Reports, as data, where a required locale has no current
content version, so the cutover decision stays with the human
release surface.

## Preconditions
- A translation policy pointer exists (its required locales are the
  checklist).
- The content runtime's recorded versions are the only coverage
  input; nothing is inferred from drafts or unreviewed state.

## Invocation
```
wms locales preflight --site <site> [--json]
```

## Behavior
- Coverage is per document per required locale. A required locale no
  document covers at all reports one site-wide gap
  (`documentUuid: "*"`), not one per document.
- Gaps are data only: the report NEVER publishes, promotes, freezes
  a manifest, or starts a deploy. Cutover is a human-reviewed
  release decision and there is no auto-publish path here.
- Exit 0 when every required locale is covered; exit 1 when gaps
  exist (the gaps are carried in `--json` as data).

## Output
`--json`: `policyUuid`, `requiredLocales`, `coveredDocuments`,
`gaps[]` (documentUuid, slug, locale, reason), `ready`.
