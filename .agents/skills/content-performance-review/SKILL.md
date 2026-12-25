---
name: content-performance-review
description: "Record a performance insight: a hypothesis with its evidence, time windows and confounders, using wms performance insight."
---

# content-performance-review

Records what the evidence suggests about a page. **It never claims that a change caused an improvement.** The reader decides what the evidence means.

## Before you start

Every observation and metrics snapshot you cite must already be recorded for this tenant. A missing one returns `CONFLICT`; one from another tenant returns `TENANT_SCOPE_INVALID`.

## Command

```sh
wms performance insight --site <site> --hypothesis "<hypothesis>" \
  --observation-uuids <uuid,uuid> --metrics-snapshot-uuids <uuid,uuid> \
  [--baseline-version <uuid>] \
  [--baseline-window-start <iso> --baseline-window-end <iso>] \
  [--comparison-window-start <iso> --comparison-window-end <iso>] \
  [--confounder-notes @<file.json>] [--apply]
```

Without `--apply`, this is a preview.

Pass JSON as text, or as `@file.json`. The `@` is required for a file.

## Rules

- Give both ends of a time window. The start must not be after the end.
- Write down anything else that could explain the change, such as campaigns, season or small samples.
- The hypothesis, windows and notes are stored exactly as given.

## Result

`insightUuid`, `hypothesis`, the time windows, `baselineContentVersionUuid`, `confounderNotes`, `evidenceCount`. Exit code 0.
