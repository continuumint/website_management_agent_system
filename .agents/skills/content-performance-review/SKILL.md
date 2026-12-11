# content-performance-review

Execution skill of the Assistant orchestrator (contract v0.6, E-08,
A-07). Authors a content insight (`createContentInsight`: hypothesis +
windows + verbatim confounder notes) over recorded evidence, and reads
the observation/insight/proposal listings.

## Preconditions
- Every referenced geo observation and metrics snapshot was recorded
  in this tenant partition (missing -> `CONFLICT`, foreign partition
  -> `TENANT_SCOPE_INVALID`); the runtime pre-validates the listing.
- The insight NEVER asserts causal improvement from before/after
  windows (plan §8): the payload carries the hypothesis, both windows
  and the confounder notes verbatim, and no causal field exists.

## Invocation
```
wms performance insight --site <site> --hypothesis <hypothesis> \
  --observation-uuids <uuid,uuid> --metrics-snapshot-uuids <uuid,uuid> \
  [--baseline-version <uuid>] \
  [--baseline-window-start <iso> --baseline-window-end <iso> \
   --comparison-window-start <iso> --comparison-window-end <iso> \
   --confounder-notes <file.json>] [--json]
```

## Behavior
- Windows are validated as pairs (start not after end; `CONFLICT`);
  they are stored verbatim, unchanged baseline over comparison.
- The hypothesis is stored as given; the agent does not rewrite it
  into a causal claim and does not derive a verdict.
- Evidence uuids must exist in-partition; the runtime gates on
  `geoObservationList` before writing, the engine enforces the same.
- Reads: `geoObservationList`, `contentInsightList`,
  `enhancementProposalList` (plus the person-recorded
  `githubRepositoryList` / `domainAssignmentList` mappings) carry pages
  of stored rows; the runtime renders them without interpretation.

## Output
`--json`: `insightUuid`, `hypothesis`, baseline/comparison windows,
`baselineContentVersionUuid`, `confounderNotes`, `evidenceCount`.
Exit 0. Interpretation of an insight stays with the human reviewer.
