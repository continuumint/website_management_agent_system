# Phase 0 task slice

This repository carries the Phase 0 work that names it in [PHASE_TASKS.md](../../website_management_platform/docs/PHASE_TASKS.md) on the platform repo.

## Tasks owned by this project

| Task | Title | Owner | Depends on | Acceptance |
|---|---|---|---|---|
| T0-03 | Pin schema and client revisions; build valid, forbidden, conflict and pending fixtures; check links and schema drift. | Engine / Agent / Workbench | T0-02 | P0-02 |
| T0-09 | Define operator tool catalog across domains, scope and confirmation rules, model terms, redaction and budgets. Separate public visitor sessions. | Agent / security / privacy | T0-08 | P0-06 |

## Acceptance evidence

The full acceptance register lives in the [platform development plan](../../website_management_platform/blob/main/docs/DEVELOPMENT_PLAN.md#acceptance-evidence-register).

For T0-03 the acceptance is **P0-02**:

- **P0-02** — Schema drift and link checks exit 0. Consumer digests match pinned contracts. Valid, denied, duplicate, conflicting and pending fixtures have defined results.
  - Pass evidence: Revision manifest, check logs, fixture results, migration and restricted-role design.

For T0-09 the acceptance is **P0-06**:

- **P0-06** — Define operator assistant domains, tool allowlists, actor/scope binding, confirmation rules, privacy and model budgets. Separate visitor and operator identities.
  - Pass evidence: Reviewed tool catalog, threat cases and denied-action fixtures.

## Workflow state

Open, in progress, blocked, ready for review, and closed live on the GitHub issues for T0-03 ([#8](https://github.com/continuumint/website_management_platform/issues/8)) and T0-09 ([#14](https://github.com/continuumint/website_management_platform/issues/14)). This file does not carry a workflow column.
