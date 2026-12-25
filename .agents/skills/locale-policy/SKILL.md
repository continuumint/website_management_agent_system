---
name: locale-policy
description: "Read or replace a site's required and optional languages, using wms locales policy."
---

# locale-policy

Reads or replaces the translation policy: which languages a site must have and which are optional.

## Command

```sh
wms locales policy get --site <site>
wms locales policy put --site <site> --required <loc,loc> \
  [--optional <loc,loc>] [--stale-after-hours <hours>] \
  [--expected-revision <n>] [--apply]
```

Without `--apply`, `put` is a preview.

## Rules

- Name at least one required language.
- To replace a policy, first run `get` and pass its revision as `--expected-revision`. If someone changed it in the meantime, nothing is saved and the exit code is 1. Read it again.
- The Engine counts the languages. Do not work out the counts yourself.

## Result

`policy`, with its ID, version, revision, status, languages and counts. If there is no policy, `get` says so.
