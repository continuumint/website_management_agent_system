---
name: freshness-check
description: Reading per-source freshness from recorded metrics snapshot windows and GEO observation timestamps; PAUSED by default (plan §7 A-07).
---

# freshness-check

A monitoring schedule. Its default state is PAUSED: it does nothing
until an operator enables it for the session.

## Default state

- Registered paused. Verify with
  `wms monitoring schedules` (every schedule lists `PAUSED`).
- Enabling is an explicit operator action and is recorded:
  `wms monitoring enable --schedule freshness-check`
  (recorded to `<state-dir>/monitoring-schedules.json`; the action
  and its timestamp are the record of who enabled it).
- Disable the same way with `wms monitoring disable --schedule
  freshness-check`.

## Trigger

`wms monitoring run freshness --site <site-uuid>` (after enabling).
A run of a paused schedule refuses with exit 1.

## Data sources

Only recorded engine rows are read, never written:

- `metricsSnapshotList`: per snapshot the recorded `windowEnd`.
- `geoObservationList(GEOObservationList)`: per observation the
  recorded `observedAt` timestamp and status.

## Honesty rule

The report derives age only from a recorded window: age =
check-time − the recorded `windowEnd`. A snapshot with no recorded
window is reported `no-window` with the window `absent`; it is never
invented, inferred, or back-dated. A window whose timestamp does not
parse is reported `unparsable-window`. Missing data is reported as
missing.
