---
name: lead-submit
description: "Hand over a lead that the visitor has confirmed, using wms leads submit. Offline only until Marketing is certified."
---

# lead-submit

Hands a confirmed lead to Marketing and records the outcome in the Engine.

**This works only against simulated services.** Live intake is refused until Marketing's owner proves that it stays local.

## Before you start

You need the confirmation code from [lead-review](../lead-review/SKILL.md) for exactly these fields.

## Command

```sh
wms leads submit --site <site> --token <visitor-token> \
  --consent-policy-version <version> --field name=<value> [--field ...] \
  [--submission-key <key>] [--apply --confirm <code>]
```

Without `--apply`, this is a preview.

## Exit codes

| Code | Meaning | Next step |
|---|---|---|
| 0 | Marketing returned a receipt, or the preview is valid | Done |
| 1 | Refused, or bad input | Tell the visitor what to fix |
| 4 | Result unknown | Use [lead-reconcile](../lead-reconcile/SKILL.md). **Do not submit again or change the key.** |

## Rules

- Keep the submission key. Every retry and lookup uses it.
- Different data under the same key returns `CONFLICT`.
- Never print or log contact values. The Engine stores only a fingerprint.
- "Received" means that Marketing has the lead. It does not mean that anyone has contacted the visitor.

## Result

`recoveryState`, `handoffUuid`, `submissionKey`, `remoteReceiptReference`, `outcome`.

> **Known defect:** errors from recording the outcome in the Engine are ignored, so "received" does not prove that the Engine stored the receipt.
