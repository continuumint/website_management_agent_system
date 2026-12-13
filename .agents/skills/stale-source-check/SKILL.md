---
name: stale-source-check
description: Flagging sources by the recorded completeness vocabulary (complete=false, missingSources) and only a configured staleness threshold; PAUSED by default (E-ANA-01, A-07).
---

# stale-source-check

A monitoring schedule. Its default state is PAUSED: it does nothing
until an operator enables it for the session.

## Default state

- `wms monitoring schedules` lists it PAUSED.
- Enable explicitly (recorded operator action):
  `wms monitoring enable --schedule stale-source-check`
  (recorded to `<state-dir>/monitoring-schedules.json`).
- Disable: `wms monitoring disable --schedule stale-source-check`.

## Trigger

`wms monitoring run stale --site <site-uuid> [--stale-after-hours N]`
(after enabling). A run of a paused schedule refuses with exit 1.

## Data sources

Only recorded engine rows are read, never written. The report reads
`metricsSnapshotList(MetricsSnapshotList)` and flags on the recorded
E-ANA-01 vocabulary exactly as persisted:

- `complete=false` — the recorded completeness flag.
- non-empty `missingSources` — the recorded gap list.
- `stale-window` — only when `--stale-after-hours` was configured on
  the run AND the recorded `windowEnd` is older than the threshold.

## Honesty rule

Without `--stale-after-hours` the report records
`staleAfterHours: "not configured"` and fires no age flag; there is
no silent default threshold. The `complete` flag and the gap list are
reported exactly as recorded; missing data is reported as missing,
and nothing synthesizes completeness or a threshold.
