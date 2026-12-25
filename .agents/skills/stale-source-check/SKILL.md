---
name: stale-source-check
description: "Flag recorded data sources that are incomplete, or older than a limit you set, using wms monitoring. Paused by default; read-only."
---

# stale-source-check

Flags performance sources that are incomplete or too old.

**It is paused by default** and does nothing until an operator enables it.

## Command

```sh
wms monitoring schedules
wms monitoring enable --schedule stale
wms monitoring run --schedule stale [--site <site-uuid>] \
  [--stale-after-hours <hours>]
wms monitoring disable --schedule stale
```

- Leave out `--site` to cover the whole tenant.
- Running it while it is paused stops with exit code 1.
- `enable` permits a run; it does not start a timer. The setting and its time are saved in `monitoring-schedules.json` in the state folder.

## What it reads

Metrics snapshots, flagged for any of these reasons:

| Flag | Reason |
|---|---|
| `complete=false` | The source was recorded as incomplete |
| `missingSources` | The record lists missing sources |
| `stale-window` | `windowEnd` is older than `--stale-after-hours` |

It never writes to the Engine.

## Rules

- There is no default age limit. Without `--stale-after-hours`, the report says `not configured` and flags nothing for age.
- Report completeness and gaps exactly as recorded. Missing data stays missing.
