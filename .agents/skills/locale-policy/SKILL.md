# locale-policy

Execution skill of the Agent orchestrator (contract v0.5, A-06).
Reads the site's translation policy pointer and superscedes it as a
review-bound, compare-and-set write (`putTranslationPolicyVersion`).
The engine computes the locale counts; the agent never re-derives
them.

## Preconditions
- Hash-verified business policy resolves the contracted operations.
- `required` lists at least one locale; `optional` may be empty.
- Superseding an existing pointer names the CURRENT pointer's
  revision (`--expected-revision`); a stale value is rejected
  engine-side and the write never lands.

## Invocation
```
wms locales policy get --site <site> [--json]
wms locales policy put --site <site> --required <loc,loc> \
  [--optional <loc,loc>] [--stale-after-hours <hours>] \
  [--expected-revision <n>] [--apply] [--json]
```

## Behavior
- `get` reports the pointer with its engine-computed
  required/optional counts, or "none" honestly.
- `put` without `--apply` is a preview: no engine call, no pointer
  movement.
- The write version-guards itself: a correct `--expected-revision`
  advances the pointer to the next version; a stale one fails with a
  structured contract error and exit code 1, and nothing changes.

## Output
`put --apply --json`: `policy` (policyUuid, version, revision,
status, requiredLocales, optionalLocales, counts). Exit 0 on a
landed write, 1 on a stale compare-and-set.
