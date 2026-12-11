# geo-observe

Execution skill of the Assistant orchestrator (contract v0.6, E-08,
A-07). Records one GEO citation observation (`recordGeoObservation`):
what a query cohort met when retrieving or citing site content on a
given surface.

## Preconditions
- Hash-verified business policy resolves the contracted operations.
- `status` is reported exactly as observed: `cited | not-observed |
  unavailable | not-checked`. Unavailability is never converted into a
  visibility score or a zero (plan §8, E-ANA-01).

## Invocation
```
wms performance observe --site <site> --query-cohort <cohort> \
  --status <cited|not-observed|unavailable|not-checked> \
  [--citation-refs <ref,ref> --locale <locale> --surface <surface> \
   --observed-at <iso-8601> --evidence-notes <file.json>] [--json]
```

## Behavior
- The status is persisted exactly; the evidence notes are stored
  verbatim and never interpreted.
- An identical call (site, cohort, locale, surface, status,
  observed_at) replays the stored row (`replayed = true`); the
  observation hash dedupes, never duplicating evidence.
- Citations record optional provenance; empty refs are dropped.
- The observation never asserts an outcome beyond what was reported.

## Output
`--json`: `observationUuid`, `observationHash`, `status`,
`observedAt`, `citationRefs`, `replayed`. Exit 0. Preview (`--apply`
omitted) renders the exact request with no write.
