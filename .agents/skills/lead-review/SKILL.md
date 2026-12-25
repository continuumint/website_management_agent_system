---
name: lead-review
description: "Show a visitor the final contact fields and purpose, and get a confirmation code, using wms leads review."
---

# lead-review

Shows what will be sent and why, before anything is submitted. The code it returns is tied to these exact fields, the purpose, the consent policy, the site and the session.

## Command

```sh
wms leads review --site <site> --token <visitor-token> \
  --consent-policy-version <version> --field name=<value> [--field ...]
```

## Rules

- **Never show, log or trace a field's value.** Show names and purpose only.
- Fields that are not permitted, or in a prohibited category such as payment cards, government ID, health or biometric data, are refused with exit code 1.
- Any change to a field needs a new review and a new code.
- Nothing is submitted here. If the visitor cancels, stop.

## Result

`fields` (names only), `contactPurpose`, `consentPolicyVersion`, `confirmationDigest`, `confirmationRequired`. Exit code 0.

Next: [lead-submit](../lead-submit/SKILL.md).
