# Agent development plan

**Status:** offline workflows are built and tested; live use is refused · **Version:** 1.3 · **Updated:** 2026-12-25

This plan defines what the Agent may do, how it handles uncertain results and what each package still has to prove. For platform status and shared terms, see the [delivery plan](../../website_management_platform/docs/DEVELOPMENT_PLAN.md). For commands, see the [CLI runbook](CLI_RUNBOOK.md).

| You want to… | Go to |
|---|---|
| Know what the Agent may do | [2. Responsibilities and rules](#2-responsibilities-and-rules) |
| Follow a visitor's lead | [4. Lead-first assistant](#4-lead-first-assistant) |
| See which skills exist | [5. Clients, skills and commands](#5-clients-skills-and-commands) |
| Check what is delivered | [10. Delivery backlog](#10-delivery-backlog) |
| Find the test for a package | [10.1 Evidence index](#101-evidence-index) |

### Next for the pilot

1. Handle Engine write errors in `lead_submit.rs`. Today the Agent can report "received" although the Engine never stored the receipt.
2. Make one read through the gateway with a real session, in an approved test environment.
3. Connect the visitor relay and an approved model, using made-up data.
4. Enable submission only after Marketing is certified. Prove that a timeout leads to a lookup by the original key.

## 1. Purpose

The Agent is the platform's bounded work layer. Visitor answers and confirmed leads come first. Content, release coordination, performance analysis and social posts build on that. Advertising goes through Marketing.

It is written in **Rust** as one program, `wms`, plus a library with a module for each area.

[Architecture v5](../../../project_drafts/multi_tenant_website_management/multi-tenant-website-management-architecture.md), kept outside this repository, sets the system scope. The command structure and skill pattern follow the Supplier Rating Agent System, another outside project. Its scoring rules and Python code were not reused.

Related plans: [Engine](../../website_management_engine/docs/DEVELOPMENT_PLAN.md) and [Workbench](../../website_management_workbench/docs/DEVELOPMENT_PLAN.md).

## 2. Responsibilities and rules

| This project owns | Authoritative owner elsewhere |
|---|---|
| Site-scoped retrieval, answer generation, structured lead collection and confirmed handoff | Website Engine: configuration, session scope, handoff state |
| Bounded imports, translation, content checks and proposals | Website Engine: drafts, immutable versions, policies and decisions |
| GitHub/Cloudflare coordination and observations | Protected CI: production build/deployment; engine: exact authorization |
| GA4/Search Console ingestion, controlled GEO observations and analysis | Engine: evidence, freshness and proposal lineage |
| Approved social formatting, preflight, dispatch and reconciliation | Engine: destination/version decisions and fenced intents |
| Typed gateway integration to Marketing Engine | Marketing Engine: lead PII, inbox, all ads, spend and provider credentials |

The Agent never:

- approves anything on a person's behalf
- opens a platform database
- deploys to production from the command line
- treats a visitor's consent as approval for ads or social posts
- crosses tenant boundaries

Business policy has a version and a hash. If either is missing or wrong, all work stops.

## 3. Runtime architecture

One program runs every skill; a skill is not a separate process. Visitor work and signed-in operator tasks must have separate permissions.

The diagram shows the target system. The relays, the A2A runtime and every live provider connection are not delivered.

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

See [AGENTS.md](../AGENTS.md#layout) for the source layout.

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

Marketing's current `ingestLead` and `receive_lead` path is not local-only: a replay may forward staged leads to a CRM. Build against a new, versioned contract only after Marketing's owner provides evidence of unique keys, atomic receipts, receipt lookup, retention, a restricted inbox, replay exclusion and recovery. Do not invent operation names or assume that a flag turns forwarding off.

Lead capture is not conversion export, enrichment, automatic qualification or visitor follow-up. Internal lead notifications remain owned by Marketing Engine and contain only an inbox link and non-PII metadata.

## 5. Clients, skills and commands

Use one Website Engine client and a separate Marketing client. Send JWT and `Part-Id` to the authorized gateway endpoint; derive server context from authenticated scope. Clients are typed Rust structs with `serde` payloads validated against the versioned engine contract snapshot; no dynamic JSON is constructed at call sites. Use typed requests, timeouts, sanitized errors and an explicit retry policy. Keep per-tenant identity and service permissions intact across handoffs.

Add recorded examples and contract checks before a new operation. Marketing's current operation names are observations, not a stable contract. A person's advertising decision goes from the Workbench to Marketing under that person's identity, never through the Agent.

The table shows the intended skills. **Skills marked † have no file in `.agents/skills/` yet.**

| Orchestrator | Execution skills | Outputs and boundaries |
|---|---|---|
| Assistant | knowledge-answer, lead-review, lead-submit, lead-reconcile | Answers and visitor-confirmed local handoff only |
| Content | content-import, content-amend, translation-request†, content-check† | Drafts, immutable source lineage, review requests |
| Release | manifest-build, release-preflight, pr-open†, deployment-observe | Approved manifest and provider observations; CI deploys |
| Performance | analytics-sync†, search-performance-report†, geo-observe, content-performance-review, enhancement-propose | Evidence-linked draft proposals |
| Social | social-draft, social-preflight, social-dispatch†, social-reconcile | Exact-approved destination operations |
| Languages | locale-policy, artifact-generate, cutover-preflight | Policies, generated files and a coverage report; never publishes |
| Monitoring | freshness-check, stale-source-check, recovery-sweep | Events and review candidates; no automatic public changes |

The [runbook](CLI_RUNBOOK.md#3-commands) lists the commands that exist: `assistant`, `leads`, `content`, `release`, `performance`, `social`, `locales` and `monitoring`. Reading contact details needs Marketing's permission, and no command does so. No command records a human decision.

Exit codes are 0 for success, 1 for failure, 2 for blocked on review, 3 for waiting on approval and 4 for an unknown result. Consumers must confirm that they handle code 4 before relying on it.

## 6. Ads through the existing Marketing Engine

Support OpenAI Ads and Google Ads first, with all campaign state, credential-bearing adapters, account readiness, human decisions, spend checks, dispatch and reporting inside the old project. This runtime may prepare a draft proposal or request a source-labeled report through allowed gateway operations.

An earlier review of Marketing found credentials cached by provider only (C28), incomplete live certification for OpenAI Ads and no Google Ads adapter. Recheck these at a fixed revision. Require tenant/account isolation, exact-draft human identity checks, budget/currency/timezone policy, reporting and unknown-write reconciliation separately per provider.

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

A-00 to A-02 come first. **"Built" means that the code exists and is tested offline. It does not mean that the package is accepted.**

| Package | System phase | Scope | Status | Accepted when |
|---|---|---|---|---|
| A-00 Contracts | 0 | Typed clients, recorded examples, model and privacy decisions | Built against Engine schema v0.8. Gateway connection and privacy approval are open. | Identity, session and Marketing contracts are agreed |
| A-01 Assistant | 1 | Approved answers, disclosure, confirmation, budgets and abuse limits | Built; no live model | Quality, accessible fallback and hostile-input tests pass |
| A-02 Lead delivery | 1 | Stable handoff, receipt lookup, recovery and redaction | Built; live intake waits for Marketing. Engine write errors are ignored. | Concurrent submissions create one lead, the receipt is durable and nothing reaches a CRM |
| A-03 Marketing ads | 2 | Draft and report integration | Not started | Marketing certifies each provider, and the Agent cannot approve or spend |
| A-04 Content import | 3 | Import, amend and version | Built | The import matches the source site and can be repeated |
| A-05 Release | 4 | Manifests, deployment claims, observations and reconciliation | Built; no real CI or provider | A disposable deployment, a stale approval and a rollback are tested |
| A-06 Languages and cutover | 5–6 | Policies, sitemaps, language maps, `llms.txt` and coverage report | Built; does not prove that translations are approved or current | Required languages, right-to-left layouts and reverse cutover are accepted |
| A-07 Performance and operations | 7 | Observations, proposals, paused schedules and sweeps | Built; no analytics import and no running scheduler | Source and freshness are visible, and nothing is approved automatically |
| A-08 Social | 8 | Drafts, claims, outcomes and reconciliation | Built; no live provider adapter | Approvals per destination and unknown results are tested with each provider |

On 2026-12-25, the offline suite passed all 118 tests. Two of those are the real-Engine checks, which did nothing because no Engine was configured. Run the suite again on the version you intend to release, and report offline, gateway and provider results separately.

### 10.1 Evidence index

Source paths start at `src/` and test paths at `tests/`.

| Package | Source | Tests |
|---|---|---|
| A-00 | `gateway/`, `config.rs`, `exit_codes.rs` | `contract_fixtures.rs`, `engine_schema_contract.rs`, `phase_1_acceptance.rs` |
| A-01 | `assistant/` | `assistant_flow.rs`, `phase_1_acceptance.rs` |
| A-02 | `assistant/lead_*.rs`, `marketing/` | `handoff_state_machine.rs`, `intake_concurrency.rs`, `reconcile_flow.rs`, `phase_1_acceptance.rs` |
| A-03 | None | None |
| A-04 | `content/` | `content_flow.rs`, `cli_content_release.rs` |
| A-05 | `release/` | `release_flow.rs`, `cli_content_release.rs` |
| A-06 | `locales/` | `locales_flow.rs` |
| A-07 | `performance/`, `monitoring/` | `performance_flow.rs`, `monitoring_flow.rs` |
| A-08 | `social/` | `social_flow.rs` |

`real_engine_roundtrip.rs` checks the client against a real Engine test server. It passes without checking anything unless `WMS_ENGINE_URL` is set.

## 11. Testing, operations and completion criteria

Use `cargo test` unit tests for deterministic normalization, manifest generation and policy evaluation; cargo integration tests for typed gateway operations against recorded fixtures and for durable handoff/lease recovery with concurrent same-key scenarios; browser tests for public confirmation/accessibility; and separately authorized provider tests.

Required negative cases include prompt injection, unsupported answers, cross-tenant knowledge, forged host/session, task replay, changed confirmed fields, spam flooding, oversized messages, exhausted budgets, expired approval, wrong account, stale fence, provider rate limits and lost receipts.

Seed schedules paused; activation requires tenant/provider readiness and policy. Bound backfill, model calls, worker concurrency and retries. Emit redacted task correlation, source freshness, queue age, cost and reconciliation state. Provide runbooks for unknown writes, account revocation, unavailable model/Marketing service, retention and offboarding.

Completion evidence must name the environment, contract/reference versions, commands, outcomes and limitations. Mocked Marketing intake cannot certify the live first release; posting fixtures cannot certify live social support. External integration readiness remains blocked until owning services supply evidence.
