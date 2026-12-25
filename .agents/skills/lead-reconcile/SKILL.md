---
name: lead-reconcile
description: "Settle a lead handoff whose result is unknown by looking up its original submission key, using wms leads reconcile."
---

# lead-reconcile

Use this after `wms leads submit` returns exit code 4. It finds out whether Marketing received the lead, using the original key.

## Command

```sh
wms leads get --handoff-uuid <uuid>
wms leads reconcile --handoff-uuid <uuid> \
  [--receipt-found auto|found|absent|unknown] [--receipt-reference <ref>]
```

**`reconcile` has no preview.** The default, `auto`, looks up the receipt.

Use `found` or `absent` only when you have evidence from Marketing. A failed lookup is `unknown`, not `absent`.

## Outcomes

| Finding | Recorded as | Exit code | Next step |
|---|---|---|---|
| Receipt found | Received | 0 | Done |
| Confirmed absent | Failed | 1 | Ask the visitor to review and submit again |
| Unclear | Still pending | 4 | Try later with the same key. **Do not submit again.** |

## Rules

- The lookup must not send anything to a CRM.
- Never rebuild contact details from logs.

## Result

`recoveryState`, `handoffUuid`, `resolved`, `remoteReceiptReference`.
