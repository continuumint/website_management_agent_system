# lead-review

Execution skill of the Assistant orchestrator (plan §5, kickoff §4.2).
Shows the final field revision and contact purpose, then binds
confirmation to the exact field revision, purpose, consent policy,
site, and session.

## Preconditions
- Hash-verified policy resolves the permitted-lead-fields allowlist,
  prohibited categories, contact purpose, and disclosure.

## Invocation
```
wms leads review --site <site> --token <visitor-token> \
  --consent-policy-version <v> [--field name=<value>]... [--json]
```

## Behavior
- Field values are NEVER rendered, logged, or traced; output shows
  field names plus purpose only (plan §4.3).
- Fields outside the allowlist, or in a prohibited category
  (`payment_card`, `government_identification`, `health_record`,
  `biometric` in the shipped policy), are rejected (exit 1).
- Prints a `confirmation_digest` bound to the exact revision; any field
  change produces a different digest and requires another review.
- CANCEL semantics: without an explicit `--apply --confirm <digest>`,
  nothing is submitted.

## Output
`--json`: `fields` (names), `contactPurpose`, `consentPolicyVersion`,
`confirmationDigest`, `confirmationRequired`. Exit 0.
