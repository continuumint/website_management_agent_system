# Website Management Agent System — Analysis and Kickoff (Phases 0–1)

**Status:** Analysis artifact for planning-only input; decomposes A-00, A-01, A-02 into implementable slices.
**Source plan:** `docs/DEVELOPMENT_PLAN.md` (v1.0, 2026-12-10) in this project.
**Scope of this kickoff:** Phases 0–1 only. Packages A-03 through A-08 are out of scope here (reasons in §2).

> **Runtime revision (December 10, 2026):** the agent system is now a Rust cargo project (`wms` CLI). The slices, gates, exit-code analysis and verification intent below remain in force; every Python-specific detail (src-package layout, pytest harness, fixture format, module names) is superseded by `DEVELOPMENT_PLAN.md` v1.1 §1/§3 and is reinterpreted as its Rust equivalent.

## 1. Evidence basis

Everything below was read this session, read-only.

- `website_management_agent_system/docs/DEVELOPMENT_PLAN.md` (assigned plan, in full)
- `website_management_engine/docs/DEVELOPMENT_PLAN.md` (lead contract, state machine, E-LEAD scenarios)
- `C:/Users/bibo7/gitrepo/project_drafts/multi_tenant_website_management/multi-tenant-website-management-architecture.md` (v5; §6 phases, §18 acceptance, §21 lead-first assistant, §21.4 ER model, §21.5 first-release additions)
- Reference implementation `C:/Users/bibo7/gitrepo/abacusipllc/supplier_rating_agent_system`: `AGENTS.md`, `docs/SYSTEM_DEVELOPMENT_PLAN.md`, `src/supplier_rating_agent_system/cli.py`, `src/supplier_rating_agent_system/config.py`, `src/supplier_rating_agent_system/data/rating_engine.py`, `src/supplier_rating_agent_system/tests/conftest.py`, `.agents/skills/rating-orchestrator/SKILL.md`, `.agents/skills/request-handoff/SKILL.md`
- Legacy Marketing Engine gates verified in `C:/Users/bibo7/gitrepo/silvaengine/marketing_engine`: `marketing_engine/handlers/lead_gateway/intake.py`, `marketing_engine/scheduler.py`, `marketing_engine/migrations/alembic/versions/0002_create_lead_intakes.py`, `marketing_engine/integrations/ad/registry.py`, `marketing_engine/mutations/operations.py`, and its `docs/DEVELOPMENT_PLAN.md`

Repos inspected are git repositories; their current HEADs are the pinning targets A-00 should record.

| Reference | HEAD observed 2026-12-10 |
|---|---|
| `silvaengine/marketing_engine` | `63d82fc83d291de2a385804d5b7b373dd42193f5` |
| `abacusipllc/supplier_rating_agent_system` | `21fa148112118d4335687c93bb52cd7d01467405` |
| `abacusipllc/supplier_rating_engine` | `8eec96c8dba47b5941da65c41e0157eae27e77b4` |
| `abacusipllc/supplier_rating_workbench` | `e64593c54b2832dd68346b7b6bcdbe084a126517` |
| `abacusipllc/ideabosque.ai_website` | `af53d27eeb3bcedb9863650d471f5c1f6d4d186d` |

`continuumint` itself is not a git repository; this project's deliverables in phase 0–1 are Python source, fixtures, and skills under this folder, per the plan's proposed layout in §3.

## 2. Phase 0–1 target and what is out of scope

The plan's backlog table (§10) cross-checked against the architecture plan's phase table (§6):

| Package | System phase | In this kickoff | Reason |
|---|---|---|---|
| A-00 Contracts | 0 | Yes | Phase 0 deliverable: fixtures, reference revisions, capability matrix, model/privacy decisions |
| A-01 Assistant | 1 | Yes | Phase 1 deliverable: config-pinned assistant with negative-case evidence |
| A-02 Local lead delivery | 1 | Yes | Phase 1 deliverable: stable key, receipt reconciliation, restart recovery, redaction; live intake gated on Marketing Engine owner evidence (§4.3) |
| A-04 Content/import | 3 | No | Phase 3, after website integrity primitives from Phase 1 exist in the engine |
| A-05 Release | 4 | No | Phase 4, GitHub/Cloudflare adapters and CI contract; no deployment path in phases 0–1 |
| A-06 Locales/cutover | 5–6 | No | Phase 5–6. Only the per-locale disclosure and consent text slice (already inside A-01) exists earlier |
| A-07 Performance/ops | 7 | No | Phase 7, explicitly "in scope after the stable publishing path" (plan §8) |
| A-08 Social | 8 | No | Phase 8, website-owned social dispatch; not a Phase 1 dependency |

Phase ordering consequence the kickoff inherits: A-01 and A-02 share A-00's fixtures, but Phase 2 ads certification does not gate Phase 1 lead work (architecture plan §6 states this explicitly), and nothing in Phase 1 touches content authority, publishing, analytics, or social skills.

## 3. Orchestrator, skills, and CLI groups mapped to phase 0–1 reality

The plan's table (§5) names six orchestrators and 26 execution skills. Phase 0–1 realizes exactly one orchestrator and four execution skills. The rest are name reservations, not deliverables.

| Phase | Orchestrator | Execution skills | Commands the runtime actually runs |
|---|---|---|---|
| 1 | Assistant | `knowledge-answer`, `lead-review`, `lead-submit`, `lead-reconcile` | `wms assistant <answer/config>` and `wms leads <submit/reconcile/lookup>` |
| 2→8 | Content, Release, Performance, Social, Monitoring | everything else in the plan's §5 table | none yet; their skill directories do not exist |

CLI groups by phase, against the plan's full `wms` group list (`assistant, leads, connections, content, translations, checks, releases, deploys, analytics, geo, enhancements, social, monitoring, schedules`):

| Group | Phase 0–1 | Notes |
|---|---|---|
| `assistant` | Yes from A-01 | Answer flow only; no admin capability behind the public relay |
| `leads` | Yes from A-02 | Sanitized handoff metadata by default; PII reads require Marketing Engine permission (plan §5) |
| `connections` | Narrow slice, A-00/A-02 | Read-only readiness of the mapped MarketingConnection. Not the later multi-service connection manager |
| `content`, `translations`, `checks`, `releases`, `deploys`, `analytics`, `geo`, `enhancements`, `social` | No | A-04 through A-08. Declared in help only once implemented; the reference rule "a skill must not document a command `sra --help` doesn't show" applies to `wms` skills and CLI consistency |
| `monitoring`, `schedules` | No | No scheduled skills exist in phases 0–1. The reference schedule-seed pattern (presets created paused) is reused when A-07 arrives |

Modeling the domain (principle-model-the-domain) drove two choices here. The lead handoff is a state machine (`Prepared → Submitting → Received | PendingReconciliation | Failed | Cancelled), taken from the engine plan's §7; the agent encodes its transitions and emits them, while Website Engine remains the owner of the record. And skill routing follows the reference pattern of one orchestrator loading execution skills in the same runtime (`rating-orchestrator/SKILL.md`, `request-handoff/SKILL.md`), with separate public-visitor and operator authorization domains as the plan's §3 requires.

## 4. Lead handoff: the durable design against the legacy intake gate

### 4.1 The design A-02 implements

The contract has four load-bearing pieces. All shapes are pinned in A-00 fixtures (§8, step 2) before either consumer builds.

1. **Stable submission key.** Deterministic, tenant/site/session/confirmed-revision scoped. Created once per confirmed revision in Website Engine (`LeadHandoff.submission_key`, engine plan §4.1; architecture plan §21.4 carries `idempotency_key_hash`). A lost response never mints a new key (plan §4.3). Exact retries reuse the original key and HMAC fingerprint; repeated business inquiries stay separate from transport dedupe (architecture plan §21.1).
2. **HMAC fingerprint.** A tenant-secret HMAC over the confirmed payload, stored in Website Engine (`LEAD_HANDOFF.confirmed_payload_hmac`). Reusing a key with a different payload must fail as a conflict (architecture plan §21.1 draft payload contract). The agent never holds contact PII; the fingerprint alone survives for reconciliation.
3. **Local-only intake to Marketing Engine.** A dedicated website integration principal with only local lead intake and receipt lookup capabilities. Marketing Engine persists lead plus receipt atomically and blocks the row from every CRM path.
4. **Receipt reconciliation states.** Agent-side outcomes track the engine's state machine: `received`, `pending_reconciliation`, `failed`, `cancelled`, plus resubmission-needed when Marketing Engine confirms no commit and confirmed transient fields are gone. A lost response is `pending_reconciliation`, never success, never a new key.

### 4.2 What the legacy path actually does (verified at the revisions in §1)

The plan's warning (§4.3) checks out against source:

- `handlers/lead_gateway/intake.py` `receive_lead()` stages the payload in `me_lead_intakes` with `status=received` and returns immediately with that status. The docstring says "Receive, dedupe, stage, and forward a website lead" and the CR3 comment confirms the synchronous forward was removed while the async forward remains the designed default.
- `scheduler.py` line 225 runs `tick_lead_replay` calling `replay_worker(ctx, ...)` every 5 minutes; `intake.py` `replay_worker()` scans `received`/`failed` rows and calls CRM forwarding with backoff and a DLQ.
- The GraphQL entry `ingestLead` resolves straight through `mutations/operations.py` line 48 to this same `receive_lead`. There is no local-only route and no per-source forwarding policy.
- The dedupe index is not unique. `migrations/alembic/versions/0002_create_lead_intakes.py` declares `dedupe_key` as a nullable string with indexes only on `(partition_key, status)` and `(partition_key, received_at)`; there is no unique constraint on it. Dedupe is a check-then-insert in `receive_lead` (`get_by_dedupe_key`, then `insert_update`), so concurrent submits can both claim the key.
- The engine project's own plan confirms it: row 1229 of its backlog shows "Dated certification evidence in `docs/test_results/` — Not produced for 5A-5I", and OpenAI Ads row 5B states "Not certified; no live account (item 19)". Google Ads has no implemented adapter (`docs/AD_CAMPAIGN_PLANNING_INTEGRATION_SOP.md` line 703 marks `integrations/ad/google_ads/` empty), and the registry caches credential-bearing bundles by provider name alone (`integrations/ad/registry.py`: "The registry caches bundles by provider name; account-level isolation is the adapter's job", C28).

So the replay risk is not hypothetical. Any lead submitted through the legacy operation today is scheduled for CRM delivery within 5 minutes, and concurrent same-key submits can race past dedupe.

### 4.3 Exactly what the Marketing Engine owner must certify before A-02 touches live intake

The agent implements fixtures, the typed client skeleton, and reconciliation tests against versioned contract fixtures at any time. None of that certifies the live first release without this evidence (plan §11; engine plan §6; architecture plan §21.1):

1. A source/policy-aware **local-only intake operation** for `source=website_chat`, implemented as its own path, not a flag on the legacy request. The plan forbids "adding an unverified `local_only` flag to a request" (engine plan §6) and forbids inventing endpoint names (plan §4.3). The agent must be told the operation name in the accepted contract.
2. Proof that the new source is **excluded from `replay_worker`, `forward_lead`, and every direct CRM mutation**, with observed evidence. The required shape is engine scenario E-LEAD-02 ("Gateway timeout, worker crash and restore reconcile honestly; zero website-source CRM calls"), not a code reading.
3. A **unique tenant-scoped transport idempotency key** with a database constraint (not check-then-insert), a **conflict** when the same key arrives with a different confirmed payload, and an **atomic lead-plus-receipt commit**. This fixes the 0002-migration schema defect.
4. **Authorized receipt lookup** by the same key under a mapped tenant, returning either a committed receipt or an explicit absence, without CRM side effects on the lookup path.
5. **Retention, restricted inbox/export, and redacted auditing** for the new lead class, with the pilot defaults the architecture plan §21.1 proposes to ratify (transcripts off, sessions under 24 hours, proposed 90-day retention, receipts outliving the retry window and expired keys rejected rather than reused).
6. **Backup and restore** with a rehearsed mapped-tenant receipt reconciliation after restore (engine plan E-03 "Restart/restore tests pass with Marketing local-only evidence").
7. **Verified service permissions and tenant/site mapping**, recorded in `MarketingConnection` (`mapped_endpoint`, `mapped_partition`, `contract_version`, `readiness_evidence`, engine plan §4.1). Website membership alone grants neither lead PII access nor ad authority.

A-02's exit evidence ("Concurrent same-key tests, durable receipt and zero CRM dispatch proven", plan §10) is untestable on a live path until items 1–4 land. The concurrent same-key tests the agent can run are: two simultaneous submits with one key and one payload produce one receipt; two submits with one key and different payloads produce a conflict; a lookup after a simulated lost response resolves to the committed receipt; a restore drill recovers the same receipt.

## 5. Assistant requirements for A-01

The plan's §4.1 and the architecture plan's §21.5 pin `AssistantConfigVersion` as the whole safety perimeter. A session that cannot resolve and hash-verify an approved config runs no tools and answers nothing. The fields A-01 must validate and record per session:

| Pinned field | Verified how |
|---|---|
| Site/host and locale | Server-side host-to-site resolution; a visitor cannot select it (architecture plan §4) |
| Approved public knowledge | Site-scoped snapshot hash; retrieved text and visitor messages are untrusted data (plan §4.1) |
| Model provider, model, terms version | A provider whose contract excludes training on inputs, states a retention limit, and processes in an approved region (architecture plan §8 decision row, Phase 0) |
| Permitted lead fields | Allowlist plus prohibited sensitive categories; one missing field at a time, server-validated (§21.1 step 4) |
| Localized AI disclosure and consent/contact purpose | Reviewed per enabled locale; a locale without reviewed text falls back to a labeled default-language widget or stays disabled (§21.5); the record stores the disclosure version the visitor actually saw |
| Retention policy | Pilot default 90 days, ratified in Phase 0 by the tenant data owner (§8 decision row) |
| Tool allowlist | One allowlisted lead-submission tool; nothing else reachable from the public domain |
| Budgets | Per-session/site message, model-call, and cost budgets enforced before provider and Marketing calls (LEAD-09) |
| Evaluation evidence | Tenant-approved evaluation set; a regression blocks a new config version (§21.5) |

**Approved knowledge import.** Import starts from "a pinned, reviewed export of public Git content" (architecture plan §3.4) — Phase 1 does no content-authority migration. Unpublished material and other tenants' facts never enter the snapshot; the import records the hash and source commit of what was imported.

**Structured field collection and PII.** Contact fields flow from structured widget inputs straight to the lead payload, bypassing the model. The model sees only which fields are missing; free-text extraction is a recorded tenant decision if allowed at all (§21.5). Keep PII out of prompts and logs; never send consent records or inbox data to a model (plan §4.1).

**Negative-case list.** Plan §11 lists the required cases. Where each is caught and what the test asserts:

| Required negative case | Caught where | Test form |
|---|---|---|
| Prompt injection | Assistant boundary before any tool use | Answer-generation test: untrusted text cannot expand tools, override instructions, or reveal admin capability (LEAD-01) |
| Forged host/session | Public relay, before config resolution | Unknown/inactive host mapping and forged session ownership on resume/stream/cancel rejected |
| Cross-tenant knowledge | Knowledge snapshot import and retrieval | Tenant B's facts never retrievable under Tenant A's session |
| Task replay | Handoff key + submission-state check | Same key, changed confirmed payload conflicts; replay of an already-submitted revision returns the existing receipt state, not a new submission |
| Changed confirmed fields | Confirmation binding (plan §4.2) | Any field change forces another review; confirmation bound to exact revision, purpose, consent policy, site, and session |
| Unsupported answers | Answer layer honestly says insufficient knowledge and routes to lead collection instead of inventing facts (§21.1 step 3) |
| Spam flooding, oversized messages, exhausted budgets | Abuse controls before model and Marketing Engine calls | Rejected or challenged traffic never reaches the provider (LEAD-09) |
| Expired approval / stale fence / wrong account | Later-phase contracts (A-05, A-08); declared out of scope here but kept in the plan's shared negative-case fixture registry |
| Lost receipts | A-02 reconciliation (§4.1) | Pending, not success; recovery from non-PII handoff metadata only |

## 6. Reference reuse from `supplier_rating_agent_system`

What carries over is the pattern, not the domain:

- **CLI skeleton.** `src/supplier_rating_agent_system/cli.py`: one Click `main` group, module-level `EXIT_ERROR=1 / EXIT_BLOCKED=2 / EXIT_PENDING=3 / EXIT_DATA_ERROR=4` constants with a `_STATUS_EXIT` mapping from operation statuses to codes, `--json` everywhere, and a noisy-logger suppression block (`setup_logging` silences `httpx`/`httpcore`/`urllib3`/`msal` in normal output) that transfers directly because website audit lines have the same PII-leak risk.
- **Gateway client typing.** `data/rating_engine.py`: token fetch from `{gateway_url}/auth/token`, `Authorization` + `Part-Id` headers, `_graphql_url` built from `endpoint_id`, `execute/execute_query/execute_mutation` with timeouts and sanitized GraphQL error text. The website version needs two of these (Website Engine and Marketing), per plan §5, with the Marketing client restricted to intake and receipt-lookup operations.
- **Config pattern.** `config.py`: env-driven dict with documented prefix keys. The website version defines its own `WMS_*` scope; the architecture plan §4 explicitly says "define WMS-specific configuration rather than reusing supplier-rating environment variables."
- **Test discipline.** `tests/conftest.py` blocks every unfaked engine call with an autouse monkeypatch, so the suite cannot pass against whatever gateway is running locally. The same fixture belongs in this project's conftest, pointed at the two website gateway clients.
- **Skill layout.** `.agents/skills/<orchestrator>/SKILL.md` with an orchestrator that loads execution skills in the same runtime, plus the invariant that a skill may not document a command the CLI doesn't show (`AGENTS.md`, "Skill-first orchestration").

What does not carry over, and must not be copied:

- **Scoring and business rules.** `rules/` (evaluator, supplier, product, publishing), `rating/pipeline.py`, the evidence states (EV-001..005), the `EVIDENCE_MANIFEST` flow, and the rule-version hash hard stop. These encode supplier evidence semantics. Their transferable lesson is behavioral, not literal: approved data is hash-verified at runtime and a mismatch is a hard stop — the website equivalent is the pinned `AssistantConfigVersion`, not rule versions.
- **Email and source integrations.** `data/o365_mail.py`, `data/query_ss.py`, `sources/`, `scripts/` notification and relay tools.
- **Human decision commands.** `sra qc-request review/resolve`, `sra case record-approval`, `sra evidence review` exist because supplier decisions run through QCRequests. Phase 0–1 has no human decision endpoint; later phases use Website Engine `DecisionRequest`s. The reference invariant "no skill or role names human-only decision commands" remains in force when A-03+ adds them.
- **Human decision path details in `request-handoff/SKILL.md`**: that file's value here is the dispatch table shape and the "notices inform and link; they never decide" rule, not the QCRequest types.

## 7. Exit-code contract analysis

Plan §5 defines `wms` codes as 0 success, 1 failure, 2 blocked on review, 3 pending approval, 4 pending reconciliation. Phase 0–1 usage:

| Code | Phase 0–1 meaning when it can fire | Example |
|---|---|---|
| 0 | Command completed and the outcome is confirmed, including a reconciled receipt | `wms leads submit` after durable receipt confirmation |
| 1 | Config missing/invalid or hash-verified policy unreadable (plan §2: "Missing or invalid policy blocks work"), gateway unreachable, bad input, hard conflict on changed payload | Assistant session without a verifiable config version |
| 2 | A human review or action blocks the operation | Not exercised by lead flow; reserved contract surface |
| 3 | Work waiting on a recorded approval | Not exercised in phase 0–1 |
| 4 | Submission sent, outcome unknown; pending reconciliation against the same key | `wms leads submit` timed out; lookup not yet determinable |
| 1 (also) | Marketing Engine rejects with a definite failure | Local-only certification missing or intake contract violation |

Divergence from the reference is deliberate and must be stated where A-00 publishes the contract: `sra` used 4 for a data error (QS-015), and blocked-evidence and pending-QA occupied 2/3. The website plan's 2/3/4 name different states. Consumers built on the reference mapping (the workbench chat layer renders exit codes as tool cards per `supplier_rating_agent_system/docs/SYSTEM_DEVELOPMENT_PLAN.md` §5.5: exit 0 ok, 1 error, 2 blocked, 3 pending QA/QC, 4 data error) must be re-keyed to the website semantics.

**Code 4 is the shared contract risk.** "Pending reconciliation" is only meaningful if (a) Marketing Engine's receipt lookup exists and returns an explicit absence, (b) Website Engine persists the pending state and reconcile-by-same-key policy, and (c) every consumer (workbench, A2A tool-card rendering, schedules in later phases) knows 4 means "do not resubmit; reconcile". The plan says "Validate code 4 against the shared contract before consumers rely on it" (§5), and this is exactly right: until A-00's fixtures encode code 4's trigger condition and the reconciliation lookup, any consumer treating 4 as retryable would duplicate the very dedupe defect this design exists to prevent (§4.2). A-00's contract acceptance must include an explicit sign-off from the workbench consumer on code 4's meaning.

## 8. Implementation order with verification per step

Slices are ordered so each ends in a check and the sequence proves itself (principle: sequence work into verifiable units). No step starts a live provider path. Directory targets follow the plan's proposed layout (§3); test names are targets to create in this project.

**Step 0.1 — Pin revisions and write the gap register.** Record the HEADs from §1 as pinned references; open the gap register with the Marketing gates from §4.3 as line items. Verification: `tests/test_reference_pins.py` asserts each pinned digest in the register matches the recorded value at write time; the register item for every unmet gate names its owner (plan §11 requires completion evidence naming environments and versions).

**Step 0.2 — Contract fixtures (A-00 core).** Versioned fixture files for: resolve site/config, session create/resume, handoff prepare (key + HMAC fields), intake request and receipt schemas, receipt lookup, state transitions, `MarketingConnection` readiness fields. Fixtures carry schema versions so both Website Engine (E-00) and the workbench can test against the same files. Verification: `tests/test_handoff_contract_fixtures.py` validates every fixture against a JSON Schema and asserts the handoff schema hash matches a digest committed to the engine's E-00 fixture set; a fixture mismatch fails this check on both sides.

**Step 0.3 — Exit-code contract.** Publish the code table of §7 in the package docs and in an A-00 fixture. Verification: `tests/test_exit_code_contract.py` maps each status a phase 0–1 command can return to a code, asserts 2 and 3 are unreachable in phase 0–1 command paths, and includes the written workbench acknowledgment of code 4 as an acceptance condition.

**Step 0.4 — Model/privacy decisions.** Record provider/model/terms, disclosure wording per locale, consent version, retention period (signed-off per architecture plan §8's Phase 0 rows). Verification: these decisions exist as reviewable artifacts in `docs/`, referenced by the first `AssistantConfigVersion` fixture; an empty decision fails fixture validation.

**Step 1.1 — CLI skeleton and config.** `cli.py` and `config.py` per §6, with `assistant`, `leads`, and the narrow `connections` group stubbed honest ("not implemented" output per reference rule 8). Verification: `tests/test_cli_and_help.py` asserts `--help` output exactly matches implemented groups; the offline conftest blocks unfaked gateway calls.

**Step 1.2 — Config pinning and approved knowledge (A-01).** Resolve `AssistantConfigVersion` server-side, hash-verify the knowledge snapshot, refuse anything without a verified config. Verification: `tests/assistant/test_config_pinning.py` (missing config blocks work), `tests/assistant/test_knowledge_boundaries.py` (cross-tenant and unpublished material absent, retrieval treats visitor text as untrusted data).

**Step 1.3 — Disclosure, localization, structured fields.** Per-locale disclosure/consent text from the config; server-validated field allowlist; missing-field prompting without PII reaching the model. Verification: `tests/assistant/test_disclosure_localization.py` (unreviewed locale either labeled fallback or disabled, disclosure version recorded), `tests/assistant/test_field_collection.py` (prohibited categories rejected, no contact data in prompts).

**Step 1.4 — Confirmation and abuse controls.** Exact-revision confirmation binding with edit/cancel paths; challenge and rate/cost budgets before provider calls. Verification: `tests/assistant/test_confirmation_binding.py` (changed fields invalidate, cancel never submits), `tests/assistant/test_abuse_budgets.py` (oversized, flooded, over-budget traffic stopped before Marketing or model calls; LEAD-07/LEAD-09 shapes).

**Step 1.5 — Answer-quality evaluation gate.** Run the tenant-approved set with grounded-answer and correct-refusal targets. Verification: evaluation results recorded with config version and thresholds; a regression blocks the config version (plan §10 A-01 exit evidence: "Quality evaluation, accessible fallback and tenant/session adversarial checks pass").

**Step 2.1 — Handoff prepare against fixtures (A-02).** Build the prepare flow: derive the submission key, compute the tenant-secret HMAC, store non-PII handoff metadata through Website Engine, all against fixtures with a fake Marketing client. Verification: `tests/leads/test_handoff_prepare.py` (key stable across retries with same confirmed revision, HMAC binds key to exact payload); `tests/leads/test_handoff_contract_fixtures.py` (prepared request matches the intake fixture byte-wise).

**Step 2.2 — Marketing client and receipt contract.** Typed client limited to intake and receipt lookup; timeouts and sanitized errors per plan §5. Verification: `tests/leads/test_marketing_client_contract.py` (receipt parses against fixture schema, unexpected keys rejected, no endpoint names invented — client reads the operation name from the accepted contract fixture).

**Step 2.3 — Reconciliation state machine.** Timeout, lost response, explicit absence, definite rejection, restart recovery. Verification: `tests/leads/test_reconciliation.py` proves: same key resolves the committed receipt; unknown outcome never surfaces as success; after restart, recovery works from non-PII handoff metadata alone; a Marketing "no commit" plus missing guest-transient fields returns resubmission-needed (never reconstructs PII from logs). Concurrent tests: two simultaneous same-key submits yield one receipt; differing payloads with one key conflict.

**Step 2.4 — Redaction and audit.** No lead payload, contact field, or transcript in task traces, CLI output, or website audit (plan §4.3). Verification: `tests/leads/test_redaction.py` scans rendered CLI output and audit fixture writes for configured PII markers and asserts absence; `tests/test_cli_and_help.py` shows no `leads` command with a PII-read default (plan §5).

**Step 2.5 — Live intake, only after Marketing Engine evidence.** Gate on §4.3 items 1–6 with recorded, dated evidence naming the environment, contract versions, commands, outcomes, and residual limits. Until then the `leads submit` command runs against fixtures only and refuses live output with an honest message. Verification: A-02's exit rows (concurrent same-key, durable receipt across recovery, zero CRM dispatch — engine scenarios E-LEAD-01/02 plus the agent's own tests) are checked off with evidence files under the test-results directory; a missing file is an open gate, not a pass.

## 9. Open gates

1. **Marketing local-only intake certification (blocks A-02 live release).** The owner must supply the evidence of §4.3. Verified today: the legacy path stages and replays to CRM, the dedupe index is not unique, and no local-only operation exists at `marketing_engine` HEAD `63d82fc`.
2. **Code 4 consumer acceptance.** The workbench must accept the "pending reconciliation" semantics before any consumer relies on exit 4.
3. **Model provider data terms.** No visitor PII may reach a model before the provider, model, and terms version are recorded and approved (architecture plan §8, Phase 0; applies before A-01 answers go live, because free chat text reaches the provider regardless of structured field collection).
4. **Pilot content export and privacy wording.** The pinned public-content export, per-locale disclosure/consent wording, retention period, and new-lead notification recipients are tenant-data-owner deliverables named in Phase 0; A-01 cannot finalize a config version without them.
5. **Gateway initialization facts.** This project's compose/registration, secret resolution, and dispatch return type must be confirmed at Phase 0 per the engine plan's §3 caveat; these are integration dependencies, not assumed features.
Delivery status (appended December 11, 2026): phases 0–1 were delivered as the Rust equivalents of everything this kickoff specified for the Python runtime. The §7 exit-code contract is frozen in `src/exit_codes.rs` (0/1/4 on all phase 0–1 command paths, 2/3 reserved surfaces); the §4.1 handoff state machine and same-key reconciliation are implemented in `src/marketing/` and proven by `tests/handoff_state_machine.rs`, `tests/intake_concurrency.rs` and `tests/reconcile_flow.rs`; the CLI groups of §3 beyond `assistant`/`leads` arrived as `content`, `release`, `performance` and `social` (the rest of the plan's group list remains unimplemented and undocumented, per the reference help-consistency rule). **The §4.3 live-intake gate is still open**: the Marketing owner evidence (items 1–6) has not been supplied, so live Marketing intake, live social providers, live gateway/session transport for the workbench and a real model provider remain undelivered and `--transport live` refuses at startup. Offline operation is documented in `docs/CLI_RUNBOOK.md`.
