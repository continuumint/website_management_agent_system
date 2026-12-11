# content-amend

Execution skill of the Assistant orchestrator (contract v0.3, E-05,
A-04). Amends a content document: propose the draft
(`putContentDraft`), snapshot the immutable version
(`createContentVersion`), then request human review of that exact
version hash (`requestContentReview`).

## Preconditions
- Hash-verified business policy resolves the contracted operations.
- Agents are allowed to propose drafts; recording the review decision
  is NOT on this skill or any agent surface. A person decides in the
  workbench. The engine rejects agent principals with `FORBIDDEN`,
  and its `approved_by` argument exists only as a rejection trap for
  forged callers.

## Invocation
```
wms content amend --site <site> --collection <collection-uuid> \
  --slug <slug> --title <title> --locale <locale> \
  [--document-uuid <uuid> --expected-revision <n>] --content <file.json> [--json]
```

## Behavior
- Creating a draft requires `siteUuid`, `collectionUuid`, `slug` and
  `title`; an existing slug in the same collection is
  `TENANT_SCOPE_INVALID` unless `documentUuid` is passed.
- Revising an existing draft is revision-checked (`expectedRevision`
  over the document revision); a stale value is `STALE_SUBJECT`.
- The version snapshot is keyed by content hash: a retried amend with
  unchanged content replays (`replayed = true`) instead of duplicating
  a version; changed content becomes a new immutable version (`versionNo +1`).
- The review request pins the version's content hash; a still-pending
  request over the same subject replays instead of duplicating.

## Output
`--json`: `documentUuid`, `revision`, `versionUuid`, `contentHash`,
`versionNo`, `versionReplayed`, `requestUuid`, `status`, `requestReplayed`.
Exit 0. The decision itself arrives later, from the workbench.
