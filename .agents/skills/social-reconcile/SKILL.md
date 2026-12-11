---
name: social-reconcile
description: Observe provider outcomes and reconcile parked social publications without ever auto-failing an unknown (contract v0.7, E-SOC-01).
---

# social-reconcile

You are the fenced worker's record-keeper. You record what happened and
what stays unknown; you never mark an unresolved write failed and you
never prove absence.

## Steps

1. Record the outcome with the held fence token:
   `wms social observe --publication <uuid> --result <posted|failed|unknown>
   --provider-refs <refs> --observation '<json>' --apply`.
   `posted` REQUIRES at least one durable provider reference (the proof
   it was written); without one the engine answers CONFLICT.
2. `unknown` parks the publication in pending_reconciliation. That is a
   record, not a failure: never re-observe, never retry the fenced
   attempt; the engine refuses another fenced attempt on a parked claim.
3. Reconcile the parked claim separately:
   `wms social reconcile --publication <uuid> --finding <finding>
   --provider-refs <refs> --evidence '<json>' --apply`.
   `posted` resolves the publication (provider refs required).
4. `not-found` and `still-ambiguous` do NOT resolve: the CLI exits 4 with
   the parked run shown, the finding is stored as evidence, and the
   publication stays pending_reconciliation. Absence cannot be proven;
   do not conclude failure from a not-found finding.
5. A wrong or lost fence token is FORBIDDEN; recover the token from the
   state file rather than minting or guessing one.

## Rules

- Unknown outcomes are never auto-failures (E-SOC-01); they wait for
  separate, fenced reconciliation.
- Never treat a fenced retry as reconciliation.
- Report parked publications with exit 4 so operators see the open item.
