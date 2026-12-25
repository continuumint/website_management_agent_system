---
name: recovery-sweep
description: "List deployments, social posts and lead handoffs whose results are still unknown, using wms monitoring. Paused by default; read-only."
---

# recovery-sweep

Lists work that is waiting for reconciliation, so that a person can follow it up.

**It is paused by default** and does nothing until an operator enables it.

## Command

```sh
wms monitoring schedules
wms monitoring enable --schedule sweep
wms monitoring run --schedule sweep [--site <site-uuid>]
wms monitoring disable --schedule sweep
```

- Leave out `--site` to cover the whole tenant.
- Running it while it is paused stops with exit code 1.
- `enable` permits a run; it does not start a timer. The setting and its time are saved in `monitoring-schedules.json` in the state folder.

## What it reads

- Deployment runs, social publications and lead handoffs recorded as pending reconciliation.

**It does not find handoffs stuck in `Submitting`.** Look for those in the Engine.

It never writes to the Engine.

## Rules

- Report what you find. Never complete, retry, resend or reconcile anything here.
- A finding does not prove that the work failed or succeeded.
- A person reviews each finding, then runs `wms release reconcile`, `wms social reconcile` or `wms leads reconcile`.

## Result

Exit code 0, even when there are findings. Each one names its area, record, state and location.
