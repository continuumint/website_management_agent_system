---
name: freshness-check
description: "Report how old each recorded metric and observation is, using wms monitoring. Paused by default; read-only."
---

# freshness-check

Reports the age of recorded performance data.

**It is paused by default** and does nothing until an operator enables it.

## Command

```sh
wms monitoring schedules
wms monitoring enable --schedule freshness
wms monitoring run --schedule freshness [--site <site-uuid>]
wms monitoring disable --schedule freshness
```

- Leave out `--site` to cover the whole tenant.
- Running it while it is paused stops with exit code 1.
- `enable` permits a run; it does not start a timer. The setting and its time are saved in `monitoring-schedules.json` in the state folder.

## What it reads

- Metrics snapshots: the end of the recorded time window, `windowEnd`.
- AI search observations: the recorded time, `observedAt`, and status.

It never writes to the Engine.

## Rules

- Age is the time of the check minus the recorded time. Never guess a missing one.
- A snapshot without a window is reported as `no-window`.
- A time that cannot be read is reported as `unparsable-window`.
