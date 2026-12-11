# enhancement-propose

Execution skill of the Assistant orchestrator (contract v0.6, E-08,
A-07). Authors an evidence-bound enhancement draft
(`createEnhancementProposal`): the proposed text plus its limitations,
bound to the exact insight and baseline content version, routed to
human review.

## Preconditions
- The insight bound by `--insight` was recorded for the site (missing
  -> `CONFLICT`, foreign partition -> `TENANT_SCOPE_INVALID`); the
  proposal binds the exact baseline content version (`String!`).
- If the recorded insight moved off a different baseline, the proposal
  binds to it anyway and the engine marks the chain stale
  (`STALE_SUBJECT`); authoring against a stale chain is refused.

## Invocation
```
wms performance propose --site <site> --insight <insight-uuid> \
  --baseline-version <version-uuid> --proposed-text <text|@file.txt> \
  [--target-version <version-uuid> --limitations <file.json>] [--json]
```

## Behavior
- The proposal is a DRAFT: `status` stays `proposed` on the engine and
  no agent path flips it. Acceptance is a HUMAN-ONLY mutation
  (`acceptEnhancementProposal`), and its `approvedBy` argument is a
  rejection trap for forged callers, not an input.
- `limitations` is stored verbatim with the draft; it records the
  bounds of the evidence, which is what the human reviews against.
- Acceptance (if a person grants it in the workbench) writes the
  proposed text as a DRAFT revision - never a new content version -
  so the human's own review flow stays authoritative.
- Provisioning (`linkGithubRepository` / `assignDomain`) is
  person-only and is NOT on this skill or any agent surface; the
  resulting mapping records are read through
  `githubRepositoryList` / `domainAssignmentList` only.

## Output
`--json`: `proposalUuid`, `insightUuid`,
`baselineContentVersionUuid`, `targetContentVersionUuid`, `status`,
`limitations`. Exit 0. The decision arrives later, from the workbench.
