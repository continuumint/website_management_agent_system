---
name: social-preflight
description: Preflight a frozen social post version for publication - platform/destination consistency, decision coverage, and what stays external (contract v0.7).
---

# social-preflight

Everything before `wms social begin` happens against the FROZEN version
content, never a live provider. Real provider execution is external to the
agent surface.

## Steps

1. Resolve the frozen version and its exact `postHash` from
   `socialPostVersionsByDraft`; begin rejects a stale
   `expectedPostHash` with STALE_SUBJECT.
2. Check the destination. A destination is `platform` or
   `platform:handle`; its platform must be one of linkedin, x, bluesky
   (else CONFLICT). A cross-platform destination only works when it names
   an account connected in the tenant partition; read person-recorded
   connections through `socialAccountsBySite`.
3. Formatting and attachment work uses the frozen body, media refs and
   link metadata verbatim. Never edit a frozen version; author a new
   draft and freeze instead (that voids prior authorization on purpose).
4. The recorded human decision must cover the exact post hash AND the
   exact destination. The agent cannot create that decision; if
   `wms social begin` fails with FORBIDDEN, the decision is missing and
   the flow stops until a person records it.
5. Begin the claim:
   `wms social begin --version <uuid> --post-hash <hash> --destination <dest> --apply`.
   The plaintext fence token persists to the state file and is never
   rendered; each destination gets its own independent claim (E-SOC-01).

## Rules

- Never retry a begin failure by changing the destination to dodge the
  decision gate.
- Per-destination claims are independent: one destination failing does
  not block or imply the others.
