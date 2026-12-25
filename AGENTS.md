# AGENTS.md — `website_management_agent_system`
> Shared baseline: see [CODING_STANDARDS.md](CODING_STANDARDS.md). This is a **Rust** workspace (`cargo`); the cross-project rules in `CODING_STANDARDS.md` apply, with the Rust-specific overrides in this file.

Guidance for AI coding agents and developers. The [development plan](docs/DEVELOPMENT_PLAN.md) (v1.1, 2026-12-10) is authoritative for scope, package status, and verification. The [operator runbook](docs/CLI_RUNBOOK.md) (v1.0, 2026-12-11) is authoritative for command layout, build, and the offline exercise walkthrough. Architecture v5 lives in [`project_drafts/multi_tenant_website_management/multi-tenant-website-management-architecture.md`](../project_drafts/multi_tenant_website_management/multi-tenant-website-management-architecture.md). Companion packages are the [Engine](../website_management_engine/docs/DEVELOPMENT_PLAN.md), the [Workbench](../website_management_workbench/docs/DEVELOPMENT_PLAN.md), and the [Identity engine](../website_management_identity_engine/docs/DEVELOPMENT_PLAN.md).

## What this repo is

The bounded work layer for the website platform. Visitor assistance and confirmed lead collection first, then Marketing Engine ad integration, governed content, publishing coordination, analytics/GEO analysis, content enhancements, and approved social distribution. **One `wms` CLI binary plus library modules per domain.** The agent never approves human decisions, never accesses platform databases directly, never deploys production with a local CLI, never uses visitor consent as an ad/social approval, and never silently crosses tenant boundaries.

Delivered through phases 0–1 as the Rust `wms` runtime, plus the content (A-04), release (A-05), performance (A-07 surface) and social (A-08) contract layers. **NOT delivered:** live Marketing intake, live social providers, live gateway session for the workbench, the A2A runtime, and any real model provider. Live transport is explicitly refused; see §Live-mode policy below.

## Setup

```bash
cargo build
cargo test
```

`.cargo/config.toml` pins the MSVC toolchain for this workstation (no system-wide Windows SDK): it puts the real `link.exe` first on `PATH`, stages `LIB` from the extracted SDK (`WinSdk/um/x64`, `WinSdk/ucrt/x64`) and binds `[target.x86_64-pc-windows-msvc] linker` explicitly. Do not delete the config block; a clean clone relies on it. On non-Windows hosts use the host's stable Rust toolchain; the config block is no-op there.

The policy file `config/policy_v1.json` is **hash-verified at load**; a mismatch is a hard stop, exit 1.

## Testing

```bash
cargo test
```

All 15 suites pass — 84 tests, 0 failed (2026-12-12). Largest suites: 14×2, 11, 9, 7, 6×2, 5, 3×3, 2, 1 (two suites have 0 own tests — doc/lib targets). Doc-tests are part of the run. Tests run **offline only**; the agent's HTTP transport exists as a library but `--transport live` refuses to start (§Live-mode policy).

The wave-16 acceptance suites in `tests/phase_1_acceptance.rs` are the canonical evidence per package:
- `test_a00_contract_compatibility_v07_v08` — typed ops round-trip the v0.7 snapshot; `insightEvidenceForInsight` returns zero rows for cross-partition uuid.
- `test_a01_tenant_session_adversarial_checks` — forged host/session, prompt injection, exhausted budgets, expired approval, spam flooding all reject deterministically.
- `test_a02_durable_handoff_and_zero_crm_dispatch` — concurrent same-key intake produces one remote receipt; restart/timeout reconcile the same key; no website-source CRM dispatch.

## Layout

```text
website_management_agent_system/
  src/
    cli.rs                # command layout, --transport, exit-code mapping
    config.rs             # config loading; policy hash verification
    exit_codes.rs         # typed exit code taxonomy
    gateway/              # HTTP/JSON clients against the SilvaEngine gateway
    assistant/            # A-01: retrieval, disclosure, confirmation, budgets, abuse controls
    leads/                # A-02: review, submit, reconcile, get; PII redaction
    content/              # A-04: draft/version/import wrappers
    release/              # A-05: GitHub/Cloudflare coordination primitives
    performance/          # A-07: GA4/Search Console ingestion; GEO observations
    social/               # A-08: formatting, preflight, dispatch, reconciliation contracts
    simulated.rs          # in-process simulated engines for offline mode
  config/policy_v1.json   # hash-verified policy
  tests/                  # cargo integration + acceptance suites
  docs/                   # DEVELOPMENT_PLAN.md, CLI_RUNBOOK.md, ANALYSIS_AND_KICKOFF.md
```

## Non-negotiable invariants

1. **Gateway-only persistence.** No direct database access. No provider calls except through the gateway. No local CLI may deploy production. No visitor consent is used as an ad/social approval.
2. **Actor policy is server-side.** Agent/scheduler principals are denied every entry in `HUMAN_DECISION_MUTATIONS` (which lives in the engine; the agent mirrors it). `putAssistantConfigVersion`, `activateAssistantConfig`, `recordContentDecision`, `acceptEnhancementProposal`, `linkSocialAccount` — all refused to agent/scheduler principals unconditionally. A mutation that wishes to be agent-allowed must be added to `AGENT_ALLOWED` and tested.
3. **Fence tokens are one-way and hashed.** `beginDeployRun` / `beginSocialPublication` return the token once; only the hash is stored. Every fenced mutation (`renewDeployLease`, `completeDeployRun`, `appendProviderDeployment`, `recordSocialPublicationObservation`, `reconcileSocialPublication`) passes the token through `check_fence`, which raises `FORBIDDEN` on hash mismatch. A stale worker is not the fenced owner.
4. **Unknown-write reconciliation is explicit.** Lease expiry alone never proves a write failed. `completeDeployRun` records `unknown`; `renewDeployLease` on an expired lease parks the run in `pending_reconciliation`. Reconciliation reconciles the same identity before retry.
5. **Policy hash is verified at load.** `config/policy_v1.json` is hash-pinned on every CLI startup. A change blocks startup. There is no override.
7. **Live-mode policy.** `--transport live` refuses to start before command dispatch. Every live engine-only agent command must go through an explicit composition path; the blanket refusal exists to force that composition, not to forbid live work.
8. **No PII in logs or CLI output.** `leads review`, `leads submit`, `leads get` are sanitized by default — field names only, values never rendered. Any code path that might print a receipt field containing email/phone/text must redact to `[redacted: E-PII-01]` even in debug logs.
9. **Tenant derivation from authenticated claims.** Tenant and merchant scope come from validated, authorized claims and ownership — never a request argument, agent definition, tool parameter, execution ID, or browser state. Preserve the caller and effective tenant through LLM/tool rounds, MCP dispatch, orchestration, A2A children, retries, queued/resumed work, streams, audit records, caches, and storage keys. Missing or invalid scope fails closed.
10. **Typed ops only.** The agent's `gateway/` clients expose typed ops, not raw HTTP. Fixture envelopes are part of the public surface; changing an envelope shape is a contract change.
11. **Twin dispatch.** Where the engine exposes both a v0.7 and v0.8 read (e.g. `insightEvidenceForInsight`), the agent must dispatch both via the same typed op and pin both into the v0.7 SDL coverage audit (`tests/engine_schema_contract.rs`).
12. **Exit-code taxonomy.** Every command path returns a typed exit code from `src/exit_codes.rs`. Tests assert the code, not the message. New failure modes require a new code, not a string change.

## Implementation rules

**Commands.**
- Every write command defaults to **preview**: it renders the exact requests it *would* make and validates input locally with no engine call and no persisted state. `--apply` executes.
- `--json` is accepted everywhere; the JSON payload is carried in the library `CommandResult.payload` (tests/workbench consume it). A command in `--json` mode with rendered lines suppressed prints nothing and exits with the same code.
- `--state-dir` overrides the fence-token state directory.

**Tooling.**
- Use the dependency families pinned in the plan: `tokio`, `reqwest`, `serde`/`serde_json`, `clap`, `hmac`/`sha2`, `thiserror`, `tracing`. Do not add new dependencies without recording the rationale in `docs/DEVELOPMENT_PLAN.md` §10 first.
- Errors flow through `thiserror`-typed enums feeding `src/exit_codes.rs`. No string-error returns.
- Logs use `tracing` with redaction at the field level; never log the body of a confirmed-payload fingerprint.

**Identifier handling.**
- `recommendations.plan_uuid` and `opportunity_uuid` are historical columns retained because `services/decisions` (in the engine) folds them into the approved-decision content hash. New code stops writing them; they are no longer exposed or listable over GraphQL. The retained compatibility surface is the two columns and the two hash inputs.

## Working conventions

- Follow `CODING_STANDARDS.md` for CI, pre-commit, and worktree rules; this file does not duplicate them.
- `cargo fmt` before committing; `cargo clippy -- -D warnings` is part of the CI gate (mirror the engine's two-suite pattern when adding the equivalent).
- Stage files by name; never `git add -A`.
- Any new package (A-03, A-06, A-09 etc.) must add a wave-16-style acceptance scenario before it claims "code-complete." Fixture-only code does not certify.
- The agent's HTTP transport (`src/gateway/`) is allowed to exist and be unit-tested. Production wiring is not.
