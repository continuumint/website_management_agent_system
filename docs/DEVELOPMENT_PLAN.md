# Website Management Agent System — Development Plan

**Status:** The Rust `wms` CLI runs offline workflows. `src/cli.rs` rejects `--transport live` before dispatch. The HTTP client library and the Workbench's authenticated session do not establish a live agent. See the [delivery plan](../../DEVELOPMENT_PLAN.md) and [CLI runbook](CLI_RUNBOOK.md).

**Version:** 1.2 · **Date:** December 23, 2026

**Project:** `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system`

## 1. Purpose and references

Build the bounded work layer for the website platform: visitor assistance and confirmed lead collection first, then Marketing Engine ad integration, governed content, publishing coordination, analytics/GEO analysis, content enhancements and approved social distribution.

Read alongside the [architecture plan v5](C:/Users/bibo7/gitrepo/project_drafts/multi_tenant_website_management/multi-tenant-website-management-architecture.md),
[Engine plan](../../website_management_engine/docs/DEVELOPMENT_PLAN.md) and
[Workbench plan](../../website_management_workbench/docs/DEVELOPMENT_PLAN.md).
The project destination is `continuumint`, overriding the architecture document's older location.

Adapt the CLI structure, gateway clients, execution skills and orchestrator pattern from the
[Supplier Rating Agent System development plan](C:/Users/bibo7/gitrepo/abacusipllc/supplier_rating_agent_system/docs/DEVELOPMENT_PLAN.md).
Use its [system development plan](C:/Users/bibo7/gitrepo/abacusipllc/supplier_rating_agent_system/docs/SYSTEM_DEVELOPMENT_PLAN.md) for cross-component identity and review boundaries. Supplier scoring and business rules do not transfer to website management.

Implement this project in **Rust** (ed 2024 stable toolchain, `cargo`): one `wms` CLI binary plus library modules per domain, replacing the reference's Python src-package. The reference informs structure, contracts, fixtures and review boundaries; its Python idioms, dependencies and test harness do not transfer. Proposed dependency families, pinned at implementation time: `tokio` (async orchestration), `reqwest` (gateway HTTP/JSON), `serde`/`serde_json` (typed payloads and fixtures), `clap` (CLI), `hmac`/`sha2` (confirmed-payload fingerprints), `thiserror` (typed error taxonomy feeding the exit codes), `tracing` (redacted, structured logs).

## 2. Responsibility and execution rules

| This project owns | Authoritative owner elsewhere |
|---|---|
| Site-scoped retrieval, answer generation, structured lead collection and confirmed handoff | Website Engine: configuration, session scope, handoff state |
| Bounded imports, translation, content checks and proposals | Website Engine: drafts, immutable versions, policies and decisions |
| GitHub/Cloudflare coordination and observations | Protected CI: production build/deployment; engine: exact authorization |
| GA4/Search Console ingestion, controlled GEO observations and analysis | Engine: evidence, freshness and proposal lineage |
| Approved social formatting, preflight, dispatch and reconciliation | Engine: destination/version decisions and fenced intents |
| Typed gateway integration to Marketing Engine | Marketing Engine: lead PII, inbox, all ads, spend and provider credentials |

Agents never approve human decisions, access platform databases directly, deploy production with a local CLI, use visitor consent as an ad/social approval, or silently cross tenant boundaries. Business policy is versioned and hash-verified at runtime. Missing or invalid policy blocks work.

## 3. Runtime architecture

One runtime may execute multiple orchestrator skills; a skill name does not imply a separate autonomous process. Keep public visitor work and authenticated operator A2A tasks in separate authorization domains.

```mermaid
flowchart TB
    Visitor["Visitor widget"] --> Relay["Host-bound public relay"]
    Operator["Operator workbench"] --> A2A["Authenticated A2A relay"]
    Relay --> Assistant["Assistant orchestrator"]
    A2A --> Skills["Operator orchestrator and execution skills"]
    Assistant --> Knowledge["Approved site knowledge"]
    Assistant --> Model["Approved model adapter"]
    Assistant --> Lead["Confirmed lead handoff"]
    Lead --> Gateway["Authenticated gateway"]
    Skills --> Gateway
    Gateway --> Engine["Website Engine"]
    Gateway --> Marketing["Existing Marketing Engine"]
    Skills --> Analytics["GA4, Search Console and controlled GEO"]
    Skills --> GitHub["GitHub PRs and workflow observations"]
    GitHub --> CI["Protected CI deployment"]
    Skills --> Social["LinkedIn, X and Bluesky adapters"]
```

Provider access requires an approved tenant/account binding and secret reference. Cache clients and tokens by tenant, endpoint, account and credential generation as applicable; never by provider alone.

Planned package layout:

```text
website_management_agent_system/
  docs/DEVELOPMENT_PLAN.md
  docs/ANALYSIS_AND_KICKOFF.md
  Cargo.toml              # single crate; Cargo.lock committed
  src/
    main.rs               # wms binary entry: clap parse -> orchestrator dispatch
    config.rs             # versioned, hash-verified business policy; invalid policy blocks work
    exit_codes.rs         # 0 success, 1 failure, 2 blocked-review, 3 pending-approval, 4 pending-reconciliation
    gateway/
      website_engine.rs   # typed Website Engine client (serde payloads, timeouts, sanitized errors)
      marketing_engine.rs # typed Marketing Engine client; offline/test transport injectable
    assistant/            # orchestrator + knowledge-answer, lead-review, lead-submit, lead-reconcile
    marketing/            # handoff state machine, certified-intake adapter seam
    content/              # phase 3+
    translation/          # phase 5+
    building/             # phase 4+
    publishing/           # phase 4+
    analytics/            # phase 7+
    integrations/         # phase 3+
    social/               # phase 8+
    monitoring/           # phase 7+
    checkers/
  tests/                  # cargo integration tests, offline fixtures only
  .agents/skills/<skill>/SKILL.md
```

This is the cargo layout; module directories for phases beyond phase 1 stay placeholders until their phase ships.

## 4. Lead-first assistant

### 4.1 Configuration and approved knowledge

Pin each session to a reviewed `AssistantConfigVersion`: site/host, locale, approved public knowledge, model provider/model/terms version, permitted lead fields, localized AI disclosure and contact purpose, retention policy, tool allowlist, budgets and evaluation evidence.

Import only approved, public, site-scoped knowledge. Treat retrieved text and visitor messages as untrusted data, never as authority to expand tools or override instructions. Cite supporting pages when available; use an honest fallback when the answer is unsupported. Do not reveal unpublished material or another tenant's facts.

Keep PII out of model prompts where structured field collection can handle it. Any design that sends visitor contact details to a model requires approved provider data terms, disclosure and retention controls before launch.

### 4.2 Workflow

```mermaid
flowchart TD
    Start["Resolve host, site, locale and active config"] --> Protect["Challenge, rate limits and cost checks"]
    Protect --> Session["Create opaque bound session"]
    Session --> Answer["Answer using approved site knowledge"]
    Answer --> Contact{"Visitor requests follow-up?"}
    Contact -->|No| Answer
    Contact -->|Yes| Fields["Collect minimal configured fields"]
    Fields --> Review["Show final fields and contact purpose"]
    Review --> Confirm{"Visitor explicitly confirms?"}
    Confirm -->|Edit| Fields
    Confirm -->|Cancel| Stop["Do not submit"]
    Confirm -->|Yes| Intake["Marketing Engine certified local-only intake"]
    Intake --> Receipt{"Durable receipt confirmed?"}
    Receipt -->|Yes| Received["Show received; inbox available to authorized staff"]
    Receipt -->|Unknown| Pending["Show pending and reconcile same key"]
    Receipt -->|Rejected| Failed["Show actionable failure or fallback"]
```

Bind confirmation to the exact field revision, purpose, consent policy, site and session. Any field change requires another review. Session resume, streaming, cancellation, tool use and receipt lookup all enforce ownership server-side.

### 4.3 Durable handoff and Marketing dependency

Use a stable submission identity scoped to tenant/site/session/confirmed revision. Website Engine stores a tenant-secret HMAC fingerprint and remote receipt reference; the Marketing Engine stores contact PII and consent/source details. Do not log or duplicate lead payloads in tasks, traces, CLI output or website audit.

On timeout, reconcile by the same authenticated mapping and key. Never create a new key merely because the response was lost. If there is no remote commit and confirmed transient fields are gone, ask the visitor to review and resubmit.

The old project's inspected `ingestLead`/`receive_lead` path does not establish local-only durability: replay may forward staged leads to CRM. Implement against a versioned local-only contract only after that project's owner supplies unique dedupe, atomic receipt, receipt lookup, retention/inbox, replay exclusion and recovery evidence. Do not fabricate endpoint names or assume a request flag disables forwarding.

Lead capture is not conversion export, enrichment, automatic qualification or visitor follow-up. Internal lead notifications remain owned by Marketing Engine and contain only an inbox link and non-PII metadata.

## 5. Gateway clients, skills and CLI

Use one Website Engine client and a separate Marketing client. Send JWT and `Part-Id` to the authorized gateway endpoint; derive server context from authenticated scope. Clients are typed Rust structs with `serde` payloads validated against the versioned engine contract snapshot; no dynamic JSON is constructed at call sites. Use typed requests, timeouts, sanitized errors and an explicit retry policy. Keep per-tenant identity and service permissions intact across handoffs.

Define fixtures and compatibility checks before implementing operations. Existing Marketing operation names are reference observations, not a stable local-only contract. Human ad decisions must be submitted by the workbench directly under the person's identity, not proxied as an agent approval.

| Orchestrator | Execution skills | Outputs and boundaries |
|---|---|---|
| Assistant | knowledge-answer, lead-review, lead-submit, lead-reconcile | Answers and visitor-confirmed local handoff only |
| Content | content-import, content-amend, translation-request, content-check | Drafts, immutable source lineage, review requests |
| Release | manifest-build, release-preflight, pr-open, deployment-observe | Approved manifest and provider observations; CI deploys |
| Performance | analytics-sync, search-performance-report, geo-observe, content-performance-review, enhancement-propose | Evidence-linked draft proposals |
| Social | social-draft, social-preflight, social-dispatch, social-reconcile | Exact-approved destination operations |
| Monitoring | freshness-check, stale-source-check, recovery-sweep | Events and review candidates; no automatic public changes |

The proposed `wms` CLI groups are `assistant`, `leads`, `connections`, `content`, `translations`, `checks`, `releases`, `deploys`, `analytics`, `geo`, `enhancements`, `social`, `monitoring` and `schedules`. Lead commands expose sanitized handoff metadata by default; PII reads require Marketing Engine permission.

Document `--json`, preview/apply semantics, explicit site/environment/account, idempotency requirements and exit codes: 0 success, 1 failure, 2 blocked on review, 3 pending approval, 4 pending reconciliation. Validate code 4 against the shared contract before consumers rely on it. No CLI command grants a human decision to an agent.

## 6. Ads through the existing Marketing Engine

Support OpenAI Ads and Google Ads first, with all campaign state, credential-bearing adapters, account readiness, human decisions, spend checks, dispatch and reporting inside the old project. This runtime may prepare a draft proposal or request a source-labeled report through allowed gateway operations.

The prior review found provider-only credential caching (C28), incomplete live OpenAI Ads certification, and no Google Ads adapter. Reverify the findings at pinned revisions. Require tenant/account isolation, exact-draft human identity checks, budget/currency/timezone policy, reporting and unknown-write reconciliation separately per provider.

No duplicate campaign model, ad worker, spend authority or provider SDK belongs here. No claim is made that either live provider account is ready. Block unsupported operations visibly while unrelated content work continues.

## 7. Governed content, translation and deployment

1. Import the reference site at a pinned Git commit in shadow mode, including routes, locales, media, redirects and source hashes.
2. Create reviewable drafts; freeze approved content snapshots before deployment.
3. Translate only from approved source versions using engine-published policy. Track stale sources and required/optional locale coverage explicitly.
4. Generate sitemap, hreflang and `llms.txt` deterministically; run topic, teaser, unlocalized-text, build, accessibility and RTL checks as applicable.
5. Construct the manifest from exact versions, assets, template/config/workflow identity and destination. Request human publish authorization.
6. Open the reviewed PR and observe protected CI. CI verifies authorization before executing production deployment.
7. Reconcile runtime identity and append evidence. Show deployed only after verification, not merely on PR merge or workflow dispatch.

Rollback uses a retained artifact or a fresh authorized manifest. Never assume rebuilding an old commit reproduces the approved bytes. Reference-site authority cutover follows inventory parity, writer freeze, preview, sign-off and a reverse-cutover drill.

## 8. GA4, Search Console, GEO and enhancements

This capability is explicitly in scope after the stable publishing path.

| Source | Collect and preserve | Interpretation limit |
|---|---|---|
| GA4 | Authorized property, aggregate dimensions/metrics, time window, timezone, freshness and completeness | Session/key-event measurements are not local lead receipts |
| Search Console | Authorized property, query/page/locale mapping, impressions/clicks/position, window and source limits | Missing rows and query suppression do not prove no demand |
| GEO | Controlled query cohort, locale, observation time, provider/model surface where available, citation evidence | Controlled observations are not universal search visibility |
| Marketing reports | Authorized account, provider, currency/timezone, attribution and freshness | Paid metrics remain separately labeled |

Use documented/licensed interfaces, tenant-supplied exports or controlled manual samples for GEO; do not assume a universal GEO API. Preserve `cited`, `not-observed`, `unavailable` and `not-checked` states.

```mermaid
flowchart LR
    GA["GA4 aggregates"] --> Evidence["Versioned evidence and freshness"]
    SC["Search Console aggregates"] --> Evidence
    GEO["Controlled GEO observations"] --> Evidence
    Evidence --> Insight["Page and locale insight with hypothesis"]
    Insight --> Proposal["Enhancement proposal bound to source version"]
    Proposal --> Human["Human content review"]
    Human --> Release["Authorized release through CI"]
    Release --> Compare["Post-release comparison with limits"]
    Compare --> Insight
```

Store baseline/comparison windows and source version lineage. Proposals include proposed text, rationale, evidence and expected measurement. Missing or stale data blocks conclusions rather than yielding invented zeros. Label paid/social changes, seasonality, attribution differences and small samples as confounders; do not assert causal improvement from a before/after chart.

No email, transcript, session token or lead-level PII enters editorial analytics. Coarse lead aggregates and conversion export require separate authorized contracts.

## 9. Social approval and unknown outcomes

Initial scope is LinkedIn, X and Bluesky posts only. Exclude replies, DMs, engagement automation and automatic publishing on website release.

Create platform-specific drafts and account previews; check current provider capabilities at implementation time. Human approval binds immutable text/media/link metadata, account/destination, action and schedule window. Any material change invalidates authorization. Retain per-destination status so one successful post does not conceal another failure.

```mermaid
sequenceDiagram
    participant H as Human in workbench
    participant E as Website Engine
    participant W as Social worker
    participant P as Social provider
    H->>E: Approve exact post hash, destination and schedule
    W->>E: Claim approved intent with lease and fence
    E-->>W: Current authorization and fenced claim
    W->>P: Publish approved payload
    alt Provider returns durable post ID
        P-->>W: Post ID and receipt
        W->>E: Append success with matching fence
    else Outcome unknown
        W->>E: Append unknown outcome
        W->>P: Read status or search documented correlation
        alt Post located
            P-->>W: Verified post identity
            W->>E: Append reconciled success
        else Still ambiguous
            W->>E: Keep pending and request operator review
        end
    end
```

Do not retry an ambiguous write simply because a lease expired. Use provider idempotency where supported and documented correlation/readback where available. When absence cannot be proven, keep the operation pending for review. The old Marketing Engine's unfinished social path is not a dependency for this website-owned workflow.

## 10. Delivery backlog

Prioritize A-00–A-02. Keep live mode blocked by default. First demonstrate a scoped, read-only gateway call in an authorized test environment. Then connect the visitor relay and approved model to synthetic data. Enable submission only against a certified Marketing contract. Prove that a timeout leads to lookup by the original key, never a second submission under a new key.

| Package | System phase | Deliverables | Exit evidence | Implementation and limits | Evidence pointer |
|---|---|---|---|---|---|
| A-00 Contracts | 0 | Gateway clients/fixtures, reference revisions, capability matrix and model/privacy decisions | Compatible identity, session and Marketing contracts accepted | Typed clients and v0.8 fixture available; `src/cli.rs` is 3572 lines, `src/main.rs` is 27 lines; gateway integration and privacy approval pending | `src/gateway/`, `src/config.rs`, `src/exit_codes.rs`; `tests/contract_fixtures.rs`, `tests/engine_schema_contract.rs` |
| A-01 Assistant | 1 | Approved retrieval, disclosure, structured fields, confirmation, budgets, abuse controls | Quality evaluation, accessible fallback and tenant/session adversarial checks pass | Code delivered against offline fixtures; `src/assistant/` covers knowledge answer, model, pin, session, lead review/submit/reconcile; no live provider | `src/assistant/`; `tests/assistant_flow.rs` |
| A-02 Local lead delivery | 1 | Stable handoff, receipt lookup, restart/timeout recovery and redaction | Concurrent same-key tests, durable receipt and zero CRM dispatch proven | Code delivered against offline fixtures; `src/marketing/` covers handoff state machine and certified intake seam; live intake gated on Marketing certification (ANALYSIS_AND_KICKOFF §4.3) | `src/marketing/`; `tests/handoff_state_machine.rs`, `tests/intake_concurrency.rs`, `tests/reconcile_flow.rs` |
| A-03 Marketing ads | 2 | Thin draft/report integration and account-specific readiness | Marketing owner certifies each provider; agent cannot approve/spend | Not delivered (open gate) | — |
| A-04 Content/import | 3 | Shadow import, amendment and version lineage skills | Pinned inventory parity and replayable imports | Code delivered | `src/content/`; `tests/content_flow.rs`, `tests/cli_content_release.rs` |
| A-05 Release | 4 | Manifest/checks, PR/CI observation and reconciliation | Disposable deployment, stale authorization and rollback scenarios pass | Code delivered (fenced runs, observations, reconciliation) | `src/release/`; `tests/release_flow.rs` |
| A-06 Locales/cutover | 5–6 | Translation policies, SEO artifacts, property onboarding, cutover runbook | Required locales, RTL and reverse-cutover accepted | Policy operations, sitemap, hreflang, llms.txt and coverage checks exist. Presence alone does not prove translation approval, source freshness or cutover parity. | `src/locales/`; `tests/locales_flow.rs` |
| A-07 Performance/ops | 7 | Analytics/GEO, enhancement proposals, paused schedules and recovery sweeps | Provenance/freshness visible; no automatic content approval | Schedule controls, observations and diagnostic sweeps exist. Verify deployed scheduling, provider ingestion and recovery separately. | `src/performance/`, `src/monitoring/`; `tests/performance_flow.rs`, `tests/monitoring_flow.rs` |
| A-08 Social | 8 | Three adapters, approval preflight, fenced dispatch and receipt reconciliation | Destination-specific approval and ambiguous-write scenarios pass | Code-complete at the contract layer; live providers not exercised | `src/social/`; `tests/social_flow.rs` |

Historical evidence: `cargo test` recorded 84 passing tests on December 12, 2026. Repeat the suite at the candidate revision. Report offline, gateway and provider results separately. Status as of December 24, 2026: the source footprint has grown — `src/cli.rs` is 3572 lines and `src/main.rs` is 27 lines — and A-00 through A-02 are exercised by the integration tests listed below.

## 10.1 Evidence index

Absolute paths to the Rust source and integration test files that exercise each work package. Paths are rooted at `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system\`.

| Package | Rust source | Integration tests |
|---|---|---|
| A-00 Contracts | `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system\src\gateway\mod.rs`, `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system\src\gateway\website_engine.rs`, `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system\src\gateway\marketing_engine.rs`, `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system\src\config.rs`, `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system\src\exit_codes.rs` | `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system\tests\contract_fixtures.rs`, `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system\tests\engine_schema_contract.rs` |
| A-01 Assistant | `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system\src\assistant\mod.rs`, `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system\src\assistant\knowledge_answer.rs`, `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system\src\assistant\model.rs`, `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system\src\assistant\pin.rs`, `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system\src\assistant\session.rs`, `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system\src\assistant\lead_review.rs`, `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system\src\assistant\lead_submit.rs`, `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system\src\assistant\lead_reconcile.rs` | `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system\tests\assistant_flow.rs` |
| A-02 Local lead delivery | `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system\src\marketing\mod.rs`, `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system\src\marketing\handoff.rs`, `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system\src\marketing\intake.rs` | `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system\tests\handoff_state_machine.rs`, `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system\tests\intake_concurrency.rs`, `C:\Users\bibo7\gitrepo\continuumint\website_management_agent_system\tests\reconcile_flow.rs` |

## 11. Testing, operations and completion criteria

Use `cargo test` unit tests for deterministic normalization, manifest generation and policy evaluation; cargo integration tests for typed gateway operations against recorded fixtures and for durable handoff/lease recovery with concurrent same-key scenarios; browser tests for public confirmation/accessibility; and separately authorized provider tests.

Required negative cases include prompt injection, unsupported answers, cross-tenant knowledge, forged host/session, task replay, changed confirmed fields, spam flooding, oversized messages, exhausted budgets, expired approval, wrong account, stale fence, provider rate limits and lost receipts.

Seed schedules paused; activation requires tenant/provider readiness and policy. Bound backfill, model calls, worker concurrency and retries. Emit redacted task correlation, source freshness, queue age, cost and reconciliation state. Provide runbooks for unknown writes, account revocation, unavailable model/Marketing service, retention and offboarding.

Completion evidence must name the environment, contract/reference versions, commands, outcomes and limitations. Mocked Marketing intake cannot certify the live first release; posting fixtures cannot certify live social support. External integration readiness remains blocked until owning services supply evidence.
