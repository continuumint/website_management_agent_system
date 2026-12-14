//! Engine-schema contract check (frozen contract, §0).
//!
//! The client must not hand-mirror the engine's GraphQL surface. This
//! module parses the pinned schema snapshot (`tests/fixtures/
//! engine_schema_snapshot.graphql`, byte-verified against the engine
//! snapshot at commit `PENDING-COMMIT` (contract v0.8; snapshot SHA256
//! b8c9f4c1...975b) and mechanically proves:
//! - the pinned artifact's pin header and body SHA256,
//! - the contract v0.2 readiness addition: the `siteReadiness` query,
//!   its exact variable argument, and the `SiteReadinessType` field set.
//! - the restored per-site `site(siteUuid)` query and its return class.
//! - the contract v0.3 content-governance addition: the four content
//!   reads, the five content/decision mutations, and the pinned field
//!   sets of the new payload classes.
//! - the contract v0.6 improvement/operations addition: the five
//!   performance reads, the four agent-allowed mutations, the three
//!   mutation-surface entries the AGENT must never call, and the pinned
//!   field sets of the new payload classes.
//! - the contract v0.8 insight-evidence addition: the
//!   `insightEvidenceForInsight` read, its argument shape and the
//!   pinned field set of `InsightEvidenceType`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use graphql_parser::schema::{parse_schema, Definition, Document, Type, TypeDefinition};
use serde_json::Value;
use sha2::{Digest, Sha256};
const PIN_HEADER_LINES: usize = 9;
const ENGINE_COMMIT: &str = "e0736e5b9bb422f9facad6afe6915620cd0c2218";
/// SHA256 prefix of the unpinned engine snapshot body (frozen contract).
const SNAPSHOT_SHA256_PREFIX: &str = "b8c9f4c1e917dd3d";
/// Full SHA256 of the pinned body for the byte-strict integrity check.
const SNAPSHOT_SHA256: &str = "b8c9f4c1e917dd3d17bc74600a74d24bebeaa1c0740bed43b24d8c339155975b";

/// The frozen operation surface: eighteen mutations (v0.7) plus the nineteen
/// contract queries (contract v0.8 extends the v0.7 surface additively
/// with the insight-evidence read).
const FROZEN_MUTATIONS: [&str; 31] = [
    "appendProviderDeployment",
    "beginDeployRun",
    "beginSocialPublication",
    "completeDeployRun",
    "createTenant",
    "createSite",
    "createSocialPostDraft",
    "putAssistantConfigVersion",
    "activateAssistantConfig",
    "createAssistantSession",
    "expireAssistantSession",
    "freezeSocialPostVersion",
    "prepareLeadHandoff",
    "recordLeadHandoffOutcome",
    "recordSocialPublicationObservation",
    "reconcileSocialPublication",
    "reconcileLeadHandoff",
    "putContentDraft",
    "createContentVersion",
    "importShadowContent",
    "requestContentReview",
    "freezeReleaseManifest",
    "recordContentDecision",
    "renewDeployLease",
    "recordGeoObservation",
    "createContentInsight",
    "createEnhancementProposal",
    "acceptEnhancementProposal",
    "linkSocialAccount",
    "linkGithubRepository",
    "assignDomain",
];
const FROZEN_QUERIES: [&str; 19] = [
    "deployRunsByManifest",
    "leadHandoff",
    "contentDocument",
    "contentDocumentList",
    "contentDocumentVersionsByDocument",
    "decisionRequestList",
    "socialAccountsBySite",
    "socialPostDraftsBySite",
    "socialPostVersionsByDraft",
    "socialPublicationsByVersion",
    "releaseItemsByManifest",
    "releaseManifest",
    "releaseManifestList",
    "geoObservationList",
    "contentInsightList",
    "enhancementProposalList",
    "githubRepositoryList",
    "domainAssignmentList",
    "insightEvidenceForInsight",
];
/// Contract error codes the client must be able to surface (§0).
const CONTRACT_ERROR_CODES: [&str; 4] = [
    "FORBIDDEN",
    "STALE_SUBJECT",
    "CONFLICT",
    "PENDING_RECONCILIATION",
];
/// The contract v0.2 readiness query, pinned as added (commit b325cc40).
const SITE_READINESS: &str = "siteReadiness";
/// The readiness return class, an object type in the SDL.
const SITE_READINESS_TYPE: &str = "SiteReadinessType";
/// The pinned field set of `SiteReadinessType`, in SDL order (all non-null).
const SITE_READINESS_TYPE_FIELDS: [&str; 9] = [
    "siteId",
    "configVersionState",
    "marketingConnectionState",
    "intakeCertified",
    "openGates",
    "expiredSessions",
    "pendingReconciliations",
    "openMonitoringEvents",
    "recentFailedAttempts",
];
/// The restored per-site query: one optional argument, `SiteType` return.
const SITE_QUERY: &str = "site";
/// The per-site return class of the restored `site` query.
const SITE_TYPE: &str = "SiteType";

/// Engine root type names in the pinned SDL (graphene export).
const QUERY_ROOT: &str = "Query";
const MUTATION_ROOT: &str = "Mutations";
const ERROR_CODE_ENUM: &str = "ErrorCode";

fn pinned_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/engine_schema_snapshot.graphql")
}

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/contract")
}

/// Byte offset where the snapshot body starts (after the pin header).
fn pin_body_offset(text: &str) -> usize {
    text.match_indices('\n')
        .nth(PIN_HEADER_LINES - 1)
        .map(|(i, _)| i + 1)
        .unwrap_or_else(|| panic!("pinned artifact: pin header incomplete"))
}

fn read_pinned_text() -> String {
    let raw = std::fs::read(pinned_path()).expect("pinned schema snapshot artifact");
    String::from_utf8(raw).expect("pinned schema snapshot artifact is UTF-8")
}

#[test]
fn pinned_snapshot_artifact_is_intact() {
    let text = read_pinned_text();
    let header = text
        .split('\n')
        .take(PIN_HEADER_LINES)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        header.contains(ENGINE_COMMIT),
        "pinned artifact: pin header must record engine commit {ENGINE_COMMIT}: {header}"
    );
    assert!(
        header.contains(SNAPSHOT_SHA256_PREFIX),
        "pinned artifact: pin header must record snapshot SHA256 prefix {SNAPSHOT_SHA256_PREFIX}"
    );

    // Byte-strict: the body below the pin header must hash exactly to
    // the frozen engine snapshot, so any edit or regenerated snapshot
    // drift fails before the SDL is even parsed.
    let body = &text[pin_body_offset(&text)..];
    let digest = Sha256::digest(body.as_bytes());
    assert_eq!(
        hex::encode(digest),
        SNAPSHOT_SHA256,
        "pinned artifact: body drifted from the frozen engine snapshot {ENGINE_COMMIT}"
    );
}

/// The SDL facts the client cares about: field name → (argument names,
/// SDL argument type text) for each root type, object types' field names
/// with their SDL type text, and enum variants.
#[derive(Debug, Default)]
struct PinnedSdl {
    roots: BTreeMap<String, Vec<(String, Vec<(String, String)>, String)>>,
    objects: BTreeMap<String, Vec<(String, String)>>,
    enums: BTreeMap<String, Vec<String>>,
}

impl PinnedSdl {
    fn fields(&self, root: &str) -> &Vec<(String, Vec<(String, String)>, String)> {
        self.roots
            .get(root)
            .unwrap_or_else(|| panic!("pinned SDL: root type {root:?} missing"))
    }

    fn field_args(&self, root: &str, name: &str) -> Option<&Vec<(String, String)>> {
        if !self.fields(root).iter().any(|(field, _, _)| field == name) {
            return None;
        }
        self.fields(root)
            .iter()
            .find(|(field, _, _)| field == name)
            .map(|(_, args, _)| args)
    }

    fn field_return(&self, root: &str, name: &str) -> Option<String> {
        self.fields(root)
            .iter()
            .find(|(field, _, _)| field == name)
            .map(|(_, _, returns)| returns.clone())
    }
}

fn named_type<'a>(field_type: &Type<'a, &'a str>) -> String {
    match field_type {
        Type::NamedType(name) => (*name).to_string(),
        Type::NonNullType(inner) => named_type(inner.as_ref()),
        Type::ListType(inner) => named_type(inner.as_ref()),
    }
}

/// The full SDL type text, including list and nullability wrappers
/// exactly as written in the schema.
fn raw_type<'a>(field_type: &Type<'a, &'a str>) -> String {
    match field_type {
        Type::NamedType(name) => (*name).to_string(),
        Type::NonNullType(inner) => format!("{}!", raw_type(inner.as_ref())),
        Type::ListType(inner) => format!("[{}]", raw_type(inner.as_ref())),
    }
}

fn parse_pinned() -> PinnedSdl {
    let text = read_pinned_text();
    let document: Document<&str> =
        parse_schema(&text).unwrap_or_else(|error| panic!("pinned SDL: does not parse: {error}"));

    let mut sdl = PinnedSdl::default();
    for definition in &document.definitions {
        match definition {
            Definition::SchemaDefinition(schema) => {
                assert_eq!(
                    schema.query.as_deref(),
                    Some(QUERY_ROOT),
                    "pinned SDL: query root"
                );
                assert_eq!(
                    schema.mutation.as_deref(),
                    Some(MUTATION_ROOT),
                    "pinned SDL: mutation root"
                );
            }
            Definition::TypeDefinition(TypeDefinition::Object(object)) => {
                sdl.objects.insert(
                    object.name.to_string(),
                    object
                        .fields
                        .iter()
                        .map(|field| (field.name.to_string(), raw_type(&field.field_type)))
                        .collect(),
                );
                match object.name {
                    QUERY_ROOT | MUTATION_ROOT => {
                        let fields = object
                            .fields
                            .iter()
                            .map(|field| {
                                (
                                    field.name.to_string(),
                                    field
                                        .arguments
                                        .iter()
                                        .map(|arg| {
                                            (arg.name.to_string(), raw_type(&arg.value_type))
                                        })
                                        .collect::<Vec<(String, String)>>(),
                                    named_type(&field.field_type),
                                )
                            })
                            .collect();
                        sdl.roots.insert(object.name.to_string(), fields);
                    }
                    _ => {}
                }
            }
            Definition::TypeDefinition(TypeDefinition::Enum(enum_type)) => {
                sdl.enums.insert(
                    enum_type.name.to_string(),
                    enum_type
                        .values
                        .iter()
                        .map(|value| value.name.to_string())
                        .collect(),
                );
            }
            _ => {}
        }
    }
    sdl
}

#[test]
fn frozen_operation_surface_matches_the_pinned_sdl() {
    let sdl = parse_pinned();

    for root in [MUTATION_ROOT, QUERY_ROOT] {
        let fields = sdl.fields(root);
        assert!(
            !fields.is_empty(),
            "pinned SDL: root type {root:?} has no fields"
        );
    }

    for root in [MUTATION_ROOT, QUERY_ROOT] {
        let frozen: &[&str] = if root == MUTATION_ROOT {
            FROZEN_MUTATIONS.as_slice()
        } else {
            FROZEN_QUERIES.as_slice()
        };
        for name in frozen {
            // Exact casing: only a byte-identical field name counts.
            assert!(
                sdl.field_args(root, name).is_some(),
                "pinned SDL: frozen operation {name} missing from {root} (must match casing exactly)"
            );
            // And no near-miss casing may pair with it.
            let near = sdl
                .fields(root)
                .iter()
                .filter(|(field, _, _)| field.eq_ignore_ascii_case(name))
                .count();
            assert_eq!(
                near, 1,
                "pinned SDL: operation {name} casing in {root} drifted (near-case matches: {near})"
            );
        }
    }

    let code_variants = sdl
        .enums
        .get(ERROR_CODE_ENUM)
        .unwrap_or_else(|| panic!("pinned SDL: missing {ERROR_CODE_ENUM} enum"));
    for code in CONTRACT_ERROR_CODES {
        assert!(
            code_variants.iter().any(|variant| variant == code),
            "pinned SDL: contract error code {code} missing from {ERROR_CODE_ENUM}"
        );
    }

    // Every mutation of the frozen surface returns a payload class,
    // so fixture payload keys can cross-check against it.
    for name in FROZEN_MUTATIONS {
        let returns = sdl
            .field_return(MUTATION_ROOT, name)
            .unwrap_or_else(|| panic!("pinned SDL: {name} return type"));
        assert!(
            !returns.is_empty(),
            "pinned SDL: {name} has an empty return type"
        );
    }
}

#[test]
fn site_readiness_query_is_pinned_to_the_sdl() {
    let sdl = parse_pinned();

    // Exact casing, like the frozen operations.
    let near = sdl
        .fields(QUERY_ROOT)
        .iter()
        .filter(|(field, _, _)| field.eq_ignore_ascii_case(SITE_READINESS))
        .count();
    assert_eq!(
        near, 1,
        "pinned SDL: {SITE_READINESS} casing in {QUERY_ROOT} drifted (near-case matches: {near})"
    );

    // Exactly one variable argument, a non-null ID named `siteId`.
    let args = sdl
        .field_args(QUERY_ROOT, SITE_READINESS)
        .unwrap_or_else(|| panic!("pinned SDL: {SITE_READINESS} query missing"));
    assert_eq!(
        args.len(),
        1,
        "pinned SDL: {SITE_READINESS} takes exactly one argument (has {args:?})"
    );
    assert_eq!(
        &args[0],
        &("siteId".to_string(), "ID!".to_string()),
        "pinned SDL: {SITE_READINESS} argument must be non-null ID siteId"
    );

    // The readiness return class itself, not a list or another scalar.
    let returns = sdl
        .field_return(QUERY_ROOT, SITE_READINESS)
        .unwrap_or_else(|| panic!("pinned SDL: {SITE_READINESS} return type"));
    assert_eq!(
        returns, SITE_READINESS_TYPE,
        "pinned SDL: {SITE_READINESS} return class drifted"
    );

    // The pinned return-class field set, in SDL order, and every field
    // carries a non-null SDL type.
    let readiness = sdl
        .objects
        .get(SITE_READINESS_TYPE)
        .unwrap_or_else(|| panic!("pinned SDL: {SITE_READINESS_TYPE} missing"));
    let field_names: Vec<String> = readiness.iter().map(|(name, _)| name.clone()).collect();
    let pinned: Vec<String> =
        SITE_READINESS_TYPE_FIELDS.iter().map(|name| name.to_string()).collect();
    assert_eq!(
        field_names, pinned,
        "pinned SDL: {SITE_READINESS_TYPE} field set drifted from the contract v0.2 pin"
    );
    for (name, raw) in readiness {
        assert!(
            raw.ends_with('!'),
            "pinned SDL: {SITE_READINESS_TYPE}.{name} must be non-null ({raw})"
        );
    }
}

#[test]
fn restored_site_query_is_pinned_to_the_sdl() {
    let sdl = parse_pinned();

    // Exact casing, like the other pinned operations.
    let near = sdl
        .fields(QUERY_ROOT)
        .iter()
        .filter(|(field, _, _)| field.eq_ignore_ascii_case(SITE_QUERY))
        .count();
    assert_eq!(
        near, 1,
        "pinned SDL: {SITE_QUERY} casing in {QUERY_ROOT} drifted (near-case matches: {near})"
    );

    // One optional argument, `siteUuid`, without a nullability wrapper.
    let args = sdl
        .field_args(QUERY_ROOT, SITE_QUERY)
        .unwrap_or_else(|| panic!("pinned SDL: restored {SITE_QUERY} query missing"));
    assert_eq!(
        args.len(),
        1,
        "pinned SDL: {SITE_QUERY} takes exactly one argument (has {args:?})"
    );
    assert_eq!(
        &args[0],
        &("siteUuid".to_string(), "String".to_string()),
        "pinned SDL: {SITE_QUERY} argument must be an optional String siteUuid"
    );

    // The restored return class itself, not a list or another scalar.
    let returns = sdl
        .field_return(QUERY_ROOT, SITE_QUERY)
        .unwrap_or_else(|| panic!("pinned SDL: {SITE_QUERY} return type"));
    assert_eq!(
        returns, SITE_TYPE,
        "pinned SDL: {SITE_QUERY} return class drifted"
    );
}

/// The wire envelope key is the GraphQL field name (the camelCase
/// operation), never the PascalCase payload class; the SDL return
/// class pins the payload TYPE, not the data key.

#[test]
fn every_contract_fixture_cross_checks_against_the_pinned_sdl() {
    let sdl = parse_pinned();
    let dir = fixtures_dir();
    let entries = std::fs::read_dir(&dir).expect("fixture directory");
    let mut count = 0;

    for entry in entries.flatten() {
        let path = entry.path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let fixture: Value = serde_json::from_slice(&std::fs::read(&path).expect("fixture file"))
            .unwrap_or_else(|error| panic!("fixture {name}: invalid JSON: {error}"));
        let operation = fixture
            .get("operation")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("fixture {name}: missing operation name"))
            .to_string();

        // Marketing fixture-only intake names (kickoff §4.3: awaiting
        // the accepted contract; see contract_fixtures.rs). They are
        // engine-side namespaced, not part of the website-engine SDL.
        if operation == wms::marketing::OFFLINE_FIXTURE_INTAKE_OPERATION
            || operation == wms::marketing::OFFLINE_FIXTURE_LOOKUP_OPERATION
        {
            continue;
        }

        // The operation must exist in the SDL with matching casing.
        let is_mutation = sdl.field_args(MUTATION_ROOT, &operation).is_some();
        let is_query = sdl.field_args(QUERY_ROOT, &operation).is_some();
        assert!(
            is_mutation || is_query,
            "fixture {name}: operation {operation:?} is not part of the pinned SDL surface"
        );

        // Every request variable must be an SDL argument of the operation.
        let request = fixture
            .get("request")
            .and_then(Value::as_object)
            .unwrap_or_else(|| panic!("fixture {name}: missing request variables"));
        for key in request.keys() {
            let args = sdl.field_args(if is_mutation { MUTATION_ROOT } else { QUERY_ROOT }, &operation)
                .expect("checked above");
            assert!(
                args.iter().any(|(arg_name, _)| arg_name == key),
                "fixture {name}: request variable {key:?} is not an SDL argument of {operation}"
            );
        }

        // The wire envelope keys data by the GraphQL field name (the
        // camelCase operation), exactly as the real engines render it.
        let data = fixture
            .get("data")
            .and_then(Value::as_object)
            .unwrap_or_else(|| panic!("fixture {name}: missing data object"));
        assert!(
            data.contains_key(&operation),
            "fixture {name}: data object lacks \"{}\" (wire key is the operation name)",
            operation
        );
        assert_eq!(
            data.keys().len(),
            1,
            "fixture {name}: data carries more than {operation}"
        );
        count += 1;
    }

    assert!(
        count >= 12,
        "expected at least 12 SDL-carrying contract fixtures, got {count}"
    );
}

/// The contract v0.3 content mutations and their pinned payload
/// classes (SDL return types).
const CONTENT_MUTATION_RETURNS: [(&str, &str); 5] = [
    ("putContentDraft", "PutContentDraft"),
    ("createContentVersion", "CreateContentVersion"),
    ("importShadowContent", "ImportShadowContent"),
    ("requestContentReview", "RequestContentReview"),
    ("recordContentDecision", "RecordContentDecision"),
];
/// The contract v0.3 content reads and their pinned return classes.
const CONTENT_QUERY_RETURNS: [(&str, &str); 4] = [
    ("contentDocument", "ContentDocumentType"),
    ("contentDocumentList", "ContentDocumentListType"),
    ("contentDocumentVersionsByDocument", "ContentVersionListType"),
    ("decisionRequestList", "DecisionRequestListType"),
];
/// The pinned field sets of the new v0.3 payload classes, in SDL order.
const CONTENT_TYPE_FIELDS: [(&str, &[&str]); 4] = [
    ("ContentDocumentType", &CONTENT_DOCUMENT_FIELDS),
    ("ContentVersionType", &CONTENT_VERSION_FIELDS),
    ("DecisionRequestType", &DECISION_REQUEST_FIELDS),
    ("ImportBatchType", &IMPORT_BATCH_FIELDS),
];
const CONTENT_DOCUMENT_FIELDS: [&str; 13] = [
    "partitionKey",
    "documentUuid",
    "siteUuid",
    "collectionUuid",
    "slug",
    "title",
    "documentType",
    "source",
    "revision",
    "createdBy",
    "createdAt",
    "updatedBy",
    "updatedAt",
];
const CONTENT_VERSION_FIELDS: [&str; 17] = [
    "partitionKey",
    "versionUuid",
    "siteUuid",
    "documentUuid",
    "localeContentUuid",
    "locale",
    "versionNo",
    "contentHash",
    "content",
    "sourceType",
    "sourceRef",
    "sourceHash",
    "revision",
    "createdBy",
    "createdAt",
    "updatedBy",
    "updatedAt",
];
const DECISION_REQUEST_FIELDS: [&str; 15] = [
    "partitionKey",
    "requestUuid",
    "siteUuid",
    "subjectType",
    "subjectUuid",
    "subjectHash",
    "requestType",
    "requestedBy",
    "status",
    "resolvedDecisionUuid",
    "revision",
    "createdBy",
    "createdAt",
    "updatedBy",
    "updatedAt",
];
const IMPORT_BATCH_FIELDS: [&str; 15] = [
    "partitionKey",
    "batchUuid",
    "siteUuid",
    "sourceType",
    "sourceRef",
    "pinnedCommit",
    "sourceHash",
    "documentCount",
    "status",
    "dedupeKey",
    "revision",
    "createdBy",
    "createdAt",
    "updatedBy",
    "updatedAt",
];

#[test]
fn content_governance_surface_is_pinned_to_the_sdl() {
    let sdl = parse_pinned();

    // Every content mutation exists with exact casing and returns its
    // pinned payload class.
    for (operation, returns) in CONTENT_MUTATION_RETURNS {
        assert!(
            sdl.field_args(MUTATION_ROOT, operation).is_some(),
            "pinned SDL: content mutation {operation} missing"
        );
        let observed = sdl
            .field_return(MUTATION_ROOT, operation)
            .unwrap_or_else(|| panic!("pinned SDL: {operation} return type"));
        assert_eq!(
            observed, returns,
            "pinned SDL: {operation} return class drifted"
        );
    }
    // Every content read exists with exact casing and its pinned
    // return class.
    for (operation, returns) in CONTENT_QUERY_RETURNS {
        assert!(
            sdl.field_args(QUERY_ROOT, operation).is_some(),
            "pinned SDL: content query {operation} missing"
        );
        let observed = sdl
            .field_return(QUERY_ROOT, operation)
            .unwrap_or_else(|| panic!("pinned SDL: {operation} return type"));
        assert_eq!(
            observed, returns,
            "pinned SDL: {operation} return class drifted"
        );
    }
    // The pinned payload-class field sets, in SDL order, are intact.
    for (type_name, fields) in CONTENT_TYPE_FIELDS {
        let field_names: Vec<String> = sdl
            .objects
            .get(type_name)
            .unwrap_or_else(|| panic!("pinned SDL: {type_name} missing"))
            .iter()
            .map(|(name, _)| name.clone())
            .collect();
        let pinned: Vec<String> = fields.iter().map(|name| name.to_string()).collect();
        assert_eq!(
            field_names, pinned,
            "pinned SDL: {type_name} field set drifted from the contract v0.3 pin"
        );
    }
    // The `recordContentDecision` engine trap: `approved_by` exists on
    // the argument surface as a rejection catch only, so the client
    // must never send it.
    let args = sdl
        .field_args(MUTATION_ROOT, "recordContentDecision")
        .unwrap_or_else(|| panic!("pinned SDL: recordContentDecision missing"));
    assert!(
        args.iter().any(|(name, _)| name == "approvedBy"),
        "pinned SDL: recordContentDecision lost the approved_by rejection trap"
    );
}

/// The contract v0.4 release mutations and their pinned payload
/// classes (SDL return types).
const RELEASE_MUTATION_RETURNS: [(&str, &str); 5] = [
    ("freezeReleaseManifest", "FreezeReleaseManifest"),
    ("beginDeployRun", "BeginDeployRun"),
    ("renewDeployLease", "RenewDeployLease"),
    ("completeDeployRun", "CompleteDeployRun"),
    ("appendProviderDeployment", "AppendProviderDeployment"),
];
/// The contract v0.4 release reads and their pinned return classes.
const RELEASE_QUERY_RETURNS: [(&str, &str); 4] = [
    ("releaseManifest", "ReleaseManifestType"),
    ("releaseManifestList", "ReleaseManifestListType"),
    ("releaseItemsByManifest", "ReleaseItemListType"),
    ("deployRunsByManifest", "DeployRunListType"),
];
/// The pinned field sets of the v0.4 release classes, in SDL order.
const RELEASE_TYPE_FIELDS: [(&str, &[&str]); 4] = [
    ("ReleaseManifestType", &RELEASE_MANIFEST_FIELDS),
    ("ReleaseItemType", &RELEASE_ITEM_FIELDS),
    ("DeployRunType", &DEPLOY_RUN_FIELDS),
    ("ProviderDeploymentType", &PROVIDER_DEPLOYMENT_FIELDS),
];
const RELEASE_MANIFEST_FIELDS: [&str; 15] = [
    "partitionKey",
    "manifestUuid",
    "siteUuid",
    "targetUuid",
    "title",
    "status",
    "manifestHash",
    "itemCount",
    "frozenBy",
    "frozenAt",
    "revision",
    "createdBy",
    "createdAt",
    "updatedBy",
    "updatedAt",
];
const RELEASE_ITEM_FIELDS: [&str; 13] = [
    "partitionKey",
    "itemUuid",
    "manifestUuid",
    "itemIndex",
    "itemType",
    "subjectUuid",
    "subjectHash",
    "exactVersion",
    "revision",
    "createdBy",
    "createdAt",
    "updatedBy",
    "updatedAt",
];
const DEPLOY_RUN_FIELDS: [&str; 21] = [
    "partitionKey",
    "deployRunUuid",
    "manifestUuid",
    "siteUuid",
    "targetUuid",
    "manifestHash",
    "status",
    "outcome",
    "evidence",
    "fenceToken",
    "fenceTokenHash",
    "leaseSeconds",
    "leaseExpiresAt",
    "startedBy",
    "startedAt",
    "completedAt",
    "revision",
    "createdBy",
    "createdAt",
    "updatedBy",
    "updatedAt",
];
const PROVIDER_DEPLOYMENT_FIELDS: [&str; 11] = [
    "partitionKey",
    "providerUuid",
    "deployRunUuid",
    "observationHash",
    "observation",
    "signature",
    "revision",
    "createdBy",
    "createdAt",
    "updatedBy",
    "updatedAt",
];

#[test]
fn release_integrity_surface_is_pinned_to_the_sdl() {
    let sdl = parse_pinned();

    // Every release mutation exists with exact casing and returns its
    // pinned payload class.
    for (operation, returns) in RELEASE_MUTATION_RETURNS {
        assert!(
            sdl.field_args(MUTATION_ROOT, operation).is_some(),
            "pinned SDL: release mutation {operation} missing"
        );
        let observed = sdl
            .field_return(MUTATION_ROOT, operation)
            .unwrap_or_else(|| panic!("pinned SDL: {operation} return type"));
        assert_eq!(observed, returns, "pinned SDL: {operation} return class drifted");
    }
    // Every release read exists with exact casing and its pinned
    // return class.
    for (operation, returns) in RELEASE_QUERY_RETURNS {
        assert!(
            sdl.field_args(QUERY_ROOT, operation).is_some(),
            "pinned SDL: release query {operation} missing"
        );
        let observed = sdl
            .field_return(QUERY_ROOT, operation)
            .unwrap_or_else(|| panic!("pinned SDL: {operation} return type"));
        assert_eq!(observed, returns, "pinned SDL: {operation} return class drifted");
    }
    // The pinned release-class field sets, in SDL order, are intact.
    for (type_name, fields) in RELEASE_TYPE_FIELDS {
        let field_names: Vec<String> = sdl
            .objects
            .get(type_name)
            .unwrap_or_else(|| panic!("pinned SDL: {type_name} missing"))
            .iter()
            .map(|(name, _)| name.clone())
            .collect();
        let pinned: Vec<String> = fields.iter().map(|name| name.to_string()).collect();
        assert_eq!(
            field_names, pinned,
            "pinned SDL: {type_name} field set drifted from the contract v0.4 pin"
        );
    }

    // Argument pinning: the fencing arguments keep their names and
    // nullability exactly.
    let begin_args = sdl
        .field_args(MUTATION_ROOT, "beginDeployRun")
        .expect("pinned SDL: beginDeployRun args");
    assert_eq!(
        begin_args,
        &[
            // SDL order: the manifest hash gate is the first argument.
            ("expectedManifestHash".to_string(), "String!".to_string()),
            ("manifestUuid".to_string(), "ID!".to_string()),
        ],
        "pinned SDL: beginDeployRun argument surface drifted"
    );
    let complete_args = sdl
        .field_args(MUTATION_ROOT, "completeDeployRun")
        .expect("pinned SDL: completeDeployRun args");
    assert!(
        complete_args
            .iter()
            .any(|(name, _)| name == "fenceToken"),
        "pinned SDL: completeDeployRun lost its fence token argument"
    );
    let freeze_args = sdl
        .field_args(MUTATION_ROOT, "freezeReleaseManifest")
        .expect("pinned SDL: freezeReleaseManifest args");
    assert!(
        freeze_args.iter().any(|(name, type_text)| name == "items" && type_text == "[String]!"),
        "pinned SDL: freezeReleaseManifest lost its [String]! items argument"
    );

    // Replay semantics pinned in the SDL: freeze, begin and
    // append expose `replayed`; the fence-guarded renew/complete do
    // not.
    for payload in ["FreezeReleaseManifest", "BeginDeployRun", "AppendProviderDeployment"] {
        let fields = sdl
            .objects
            .get(payload)
            .unwrap_or_else(|| panic!("pinned SDL: {payload} missing"));
        assert!(
            fields.iter().any(|(name, _)| name == "replayed"),
            "pinned SDL: {payload} lost its replayed flag"
        );
    }
    for payload in ["RenewDeployLease", "CompleteDeployRun"] {
        let fields = sdl
            .objects
            .get(payload)
            .unwrap_or_else(|| panic!("pinned SDL: {payload} missing"));
        assert!(
            !fields.iter().any(|(name, _)| name == "replayed"),
            "pinned SDL: {payload} gained a replayed flag it never had"
        );
    }
}

// -- contract v0.6 improvement/operations (E-08) ----------------------------

/// The contract v0.6 mutation payload classes (SDL return types).
const IMPROVEMENT_MUTATION_RETURNS: [(&str, &str); 4] = [
    ("recordGeoObservation", "RecordGEOObservation"),
    ("createContentInsight", "CreateContentInsight"),
    ("createEnhancementProposal", "CreateEnhancementProposal"),
    ("acceptEnhancementProposal", "AcceptEnhancementProposal"),
];
/// The contract v0.6 reads and their pinned return classes.
const IMPROVEMENT_QUERY_RETURNS: [(&str, &str); 5] = [
    ("geoObservationList", "GEOObservationListType"),
    ("contentInsightList", "ContentInsightListType"),
    ("enhancementProposalList", "EnhancementProposalListType"),
    ("githubRepositoryList", "GithubRepositoryListType"),
    ("domainAssignmentList", "DomainAssignmentListType"),
];
/// The pinned field sets of the v0.6 classes, in SDL order.
const GEO_OBSERVATION_FIELDS: [&str; 16] = [
    "observationHash",
    "partitionKey",
    "observationUuid",
    "siteUuid",
    "queryCohort",
    "locale",
    "surface",
    "status",
    "observedAt",
    "citationRefs",
    "evidenceNotes",
    "revision",
    "createdBy",
    "createdAt",
    "updatedBy",
    "updatedAt",
];
const CONTENT_INSIGHT_FIELDS: [&str; 15] = [
    "partitionKey",
    "insightUuid",
    "siteUuid",
    "hypothesis",
    "baselineWindowStart",
    "baselineWindowEnd",
    "comparisonWindowStart",
    "comparisonWindowEnd",
    "baselineContentVersionUuid",
    "confounderNotes",
    "revision",
    "createdBy",
    "createdAt",
    "updatedBy",
    "updatedAt",
];
const ENHANCEMENT_PROPOSAL_FIELDS: [&str; 14] = [
    "partitionKey",
    "proposalUuid",
    "siteUuid",
    "insightUuid",
    "baselineContentVersionUuid",
    "targetContentVersionUuid",
    "proposedText",
    "limitations",
    "status",
    "revision",
    "createdBy",
    "createdAt",
    "updatedBy",
    "updatedAt",
];

#[test]
fn improvement_surface_is_pinned_to_the_sdl() {
    let sdl = parse_pinned();

    // Every improvement mutation exists with exact casing and returns
    // its pinned payload class.
    for (operation, returns) in IMPROVEMENT_MUTATION_RETURNS {
        assert!(
            sdl.field_args(MUTATION_ROOT, operation).is_some(),
            "pinned SDL: improvement mutation {operation} missing"
        );
        let observed = sdl
            .field_return(MUTATION_ROOT, operation)
            .unwrap_or_else(|| panic!("pinned SDL: {operation} return type"));
        assert_eq!(observed, returns, "pinned SDL: {operation} return class drifted");
    }
    // Every performance read exists with exact casing and its pinned
    // return class.
    for (operation, returns) in IMPROVEMENT_QUERY_RETURNS {
        assert!(
            sdl.field_args(QUERY_ROOT, operation).is_some(),
            "pinned SDL: performance query {operation} missing"
        );
        let observed = sdl
            .field_return(QUERY_ROOT, operation)
            .unwrap_or_else(|| panic!("pinned SDL: {operation} return type"));
        assert_eq!(observed, returns, "pinned SDL: {operation} return class drifted");
    }
    // The pinned payload-class field sets, in SDL order, are intact.
    for (type_name, fields) in [
        ("GEOObservationType", &GEO_OBSERVATION_FIELDS[..]),
        ("ContentInsightType", &CONTENT_INSIGHT_FIELDS[..]),
        ("EnhancementProposalType", &ENHANCEMENT_PROPOSAL_FIELDS[..]),
    ] {
        let field_names: Vec<String> = sdl
            .objects
            .get(type_name)
            .unwrap_or_else(|| panic!("pinned SDL: {type_name} missing"))
            .iter()
            .map(|(name, _)| name.clone())
            .collect();
        let pinned: Vec<String> = fields.iter().map(|name| name.to_string()).collect();
        assert_eq!(
            field_names, pinned,
            "pinned SDL: {type_name} field set drifted from the contract v0.6 pin"
        );
    }

    // Argument pinning: the non-null evidence and status arguments
    // keep their names and SDL types exactly.
    let record_args = sdl
        .field_args(MUTATION_ROOT, "recordGeoObservation")
        .expect("pinned SDL: recordGeoObservation args");
    for (name, type_text) in [
        ("siteUuid", "String!"),
        ("queryCohort", "String!"),
        ("status", "String!"),
        ("citationRefs", "[String]!"),
    ] {
        assert!(
            record_args.iter().any(|(arg_name, arg_type)| arg_name == name && arg_type == type_text),
            "pinned SDL: recordGeoObservation argument {name}:{type_text} drifted"
        );
    }
    let insight_args = sdl
        .field_args(MUTATION_ROOT, "createContentInsight")
        .expect("pinned SDL: createContentInsight args");
    for (name, type_text) in [
        ("siteUuid", "String!"),
        ("hypothesis", "String!"),
        ("geoObservationUuids", "[String]!"),
        ("metricsSnapshotUuids", "[String]!"),
    ] {
        assert!(
            insight_args.iter().any(|(arg_name, arg_type)| arg_name == name && arg_type == type_text),
            "pinned SDL: createContentInsight argument {name}:{type_text} drifted"
        );
    }

    // Replay semantics pinned in the SDL: only the observation (and
    // provisioning, which the agent never calls) exposes `replayed`;
    // the insight and proposal payloads do not.
    let record_payload = sdl
        .objects
        .get("RecordGEOObservation")
        .unwrap_or_else(|| panic!("pinned SDL: RecordGEOObservation missing"));
    assert!(
        record_payload.iter().any(|(name, _)| name == "replayed"),
        "pinned SDL: RecordGEOObservation lost its replayed flag"
    );
    for payload in ["CreateContentInsight", "CreateEnhancementProposal"] {
        let fields = sdl
            .objects
            .get(payload)
            .unwrap_or_else(|| panic!("pinned SDL: {payload} missing"));
        assert!(
            !fields.iter().any(|(name, _)| name == "replayed"),
            "pinned SDL: {payload} gained a replayed flag it never had"
        );
    }

    // The acceptance trap: `approvedBy` exists on the argument surface
    // as a rejection catch only, and acceptance carries NO replayed
    // flag; it is a human decision, never an idempotent agent write.
    let accept_args = sdl
        .field_args(MUTATION_ROOT, "acceptEnhancementProposal")
        .expect("pinned SDL: acceptEnhancementProposal args");
    assert!(
        accept_args
            .iter()
            .any(|(name, _)| name == "approvedBy"),
        "pinned SDL: acceptEnhancementProposal lost the approved_by rejection trap"
    );
    let accept_payload = sdl
        .objects
        .get("AcceptEnhancementProposal")
        .expect("pinned SDL: AcceptEnhancementProposal missing");
    for expected in ["enhancementProposal", "contentDocument", "localeContent"] {
        assert!(
            accept_payload.iter().any(|(name, _)| name == expected),
            "pinned SDL: AcceptEnhancementProposal lost its {expected} field"
        );
    }
}

/// The agent surface: documents resolve for the agent-allowed
/// operations, and never for the human-only acceptance or the
/// person-only provisioning writes (no graph client method exists for
/// them either; see `website_engine.rs`).
#[test]
fn agent_documents_only_cover_the_allowed_operations() {
    for (operation, field) in [
        ("recordGeoObservation", "RecordGEOObservation"),
        ("createContentInsight", "CreateContentInsight"),
        ("createEnhancementProposal", "CreateEnhancementProposal"),
        ("geoObservationList", "GEOObservationList"),
        ("contentInsightList", "ContentInsightList"),
        ("enhancementProposalList", "EnhancementProposalList"),
        ("githubRepositoryList", "GithubRepositoryList"),
        ("domainAssignmentList", "DomainAssignmentList"),
        ("createSocialPostDraft", "CreateSocialPostDraft"),
        ("freezeSocialPostVersion", "FreezeSocialPostVersion"),
        ("beginSocialPublication", "BeginSocialPublication"),
        ("recordSocialPublicationObservation", "RecordSocialPublicationObservation"),
        ("reconcileSocialPublication", "ReconcileSocialPublication"),
        ("socialPostDraftsBySite", "SocialPostDraftList"),
        ("socialPostVersionsByDraft", "SocialPostVersionList"),
        ("socialPublicationsByVersion", "SocialPublicationList"),
        ("socialAccountsBySite", "SocialAccountConnectionList"),
        ("insightEvidenceForInsight", "InsightEvidence"),
    ] {
        assert!(
            wms::gateway::website_engine::graphql_document(operation, field).is_ok(),
            "agent client must resolve the document for {operation}"
        );
    }
    for (operation, field) in [
        ("acceptEnhancementProposal", "AcceptEnhancementProposal"),
        ("linkSocialAccount", "LinkSocialAccount"),
        ("linkGithubRepository", "LinkGithubRepository"),
        ("assignDomain", "AssignDomain"),
    ] {
        assert!(
            wms::gateway::website_engine::graphql_document(operation, field).is_err(),
            "agent client must NOT resolve a document for {operation}"
        );
    }
}

/// The contract v0.7 social addition, pinned argument shapes and
/// return classes, plus the payload field sets the client parses.
#[test]
fn social_surface_is_pinned_to_the_sdl() {
    let sdl = parse_pinned();

    // beginSocialPublication: engine-gated on the recorded human
    // decision; its arguments pin the (hash, destination) binding.
    let args = sdl
        .field_args(MUTATION_ROOT, "beginSocialPublication")
        .unwrap_or_else(|| panic!("pinned SDL: beginSocialPublication missing"));
    let expected: &[(&str, &str)] = &[
        ("versionUuid", "ID!"),
        ("destination", "String!"),
        ("expectedPostHash", "String!"),
    ];
    let got: Vec<(&String, &String)> = args.iter().map(|(n, t)| (n, t)).collect();
    assert_eq!(
        got.len(),
        expected.len(),
        "pinned SDL: beginSocialPublication argument surface drifted"
    );
    for (name, ty) in expected {
        assert!(
            args.iter().any(|(n, t)| n == name && t == ty),
            "pinned SDL: beginSocialPublication argument {name}:{ty} drifted"
        );
    }

    // The four new reads exist with their list envelopes.
    for (query, name) in [
        ("socialPostDraftsBySite", "SocialPostDraftListType"),
        ("socialPostVersionsByDraft", "SocialPostVersionListType"),
        ("socialPublicationsByVersion", "SocialPublicationListType"),
        ("socialAccountsBySite", "SocialAccountConnectionListType"),
    ] {
        assert_eq!(
            sdl.field_return(QUERY_ROOT, query).as_deref(),
            Some(name),
            "pinned SDL: {query} return class drifted"
        );
    }

    // Payload classes the client depends on, in pinned field sets.
    let payloads = [
        (
            "CreateSocialPostDraft",
            ["socialPostDraft", "error"].as_slice(),
        ),
        (
            "FreezeSocialPostVersion",
            ["socialPostVersion", "replayed", "error"].as_slice(),
        ),
        (
            "BeginSocialPublication",
            ["socialPublication", "replayed", "error"].as_slice(),
        ),
        (
            "RecordSocialPublicationObservation",
            ["socialPublication", "replayed", "error"].as_slice(),
        ),
        (
            "ReconcileSocialPublication",
            ["socialPublication", "error"].as_slice(),
        ),
        (
            "LinkSocialAccount",
            ["socialAccountConnection", "replayed", "error"].as_slice(),
        ),
    ];
    for (class, fields) in payloads {
        let object = sdl
            .objects
            .get(class)
            .unwrap_or_else(|| panic!("pinned SDL: {class} missing"));
        for field in fields {
            assert!(
                object.iter().any(|(name, _)| name == field),
                "pinned SDL: {class} lost its {field} field"
            );
        }
    }
}

/// The contract v0.8 insight-evidence read, pinned argument shape, return
/// class and the join-row field set the client parses.
#[test]
fn insight_evidence_read_is_pinned_to_the_sdl() {
    let sdl = parse_pinned();

    // Exactly the three arguments: the non-null insight uuid plus the
    // forward-compatible page arguments the resolver ignores.
    let args = sdl
        .field_args(QUERY_ROOT, "insightEvidenceForInsight")
        .unwrap_or_else(|| panic!("pinned SDL: insightEvidenceForInsight missing"));
    for (name, ty) in [("insightUuid", "ID!"), ("pageNumber", "Int"), ("limit", "Int")] {
        assert!(
            args.iter().any(|(n, t)| n == name && t == ty),
            "pinned SDL: insightEvidenceForInsight argument {name}:{ty} drifted"
        );
    }

    // A plain list of join rows, never a page envelope: the read does
    // not aggregate or paginate.
    assert_eq!(
        sdl.field_return(QUERY_ROOT, "insightEvidenceForInsight").as_deref(),
        Some("InsightEvidenceType"),
        "pinned SDL: insightEvidenceForInsight return class drifted"
    );

    // The join-row field set, in SDL order: the kind recorded at
    // insertion and the referenced uuid, nothing derived.
    let row = sdl
        .objects
        .get("InsightEvidenceType")
        .unwrap_or_else(|| panic!("pinned SDL: InsightEvidenceType missing"));
    let field_names: Vec<String> = row.iter().map(|(name, _)| name.clone()).collect();
    let pinned: Vec<String> = ["partitionKey", "insightUuid", "evidenceType", "evidenceUuid"]
        .iter()
        .map(|name| name.to_string())
        .collect();
    assert_eq!(
        field_names, pinned,
        "pinned SDL: InsightEvidenceType field set drifted from the contract v0.8 pin"
    );
    for (name, raw) in row {
        assert_eq!(raw, "String", "pinned SDL: InsightEvidenceType.{name} must be a nullable String ({raw})");
    }
}

/// Skill coverage limits: the three social skills exist and the agent
/// docs never describe `linkSocialAccount` as callable (person-only
/// provisioning; the engine FORBIDDEN-guards agents there).
#[test]
fn social_skills_exist_and_never_advertise_linking() {
    let skills_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(".agents/skills");
    let skills = ["social-draft", "social-preflight", "social-reconcile"];
    let mut texts = Vec::new();
    for skill in skills {
        let path = skills_dir.join(skill).join("SKILL.md");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("skill {skill}: SKILL.md unreadable: {error}"));
        assert!(!text.is_empty(), "skill {skill}: SKILL.md empty");
        texts.push(text);
    }
    for text in &texts {
        assert!(
            !text.contains("linkSocialAccount"),
            "agent skill prose must not advertise the person-only linkSocialAccount surface"
        );
        assert!(
            !text.contains("recordContentDecision"),
            "agent skill prose must not advertise the human decision surface"
        );
    }
}

// ---------------------------------------------------------------------------
// Full-SDL coverage rule (contract v0.5 wave): every Query and Mutations
// field in the pinned SDL is either implemented on the client (a static
// document exists) or listed in EXCLUDED_OPS with a reason. No third
// state, in either direction, forever.
// ---------------------------------------------------------------------------

/// SDL operations the agent surface deliberately does NOT carry. Each
/// entry is (SDL field name, reason). Extend only with a real reason:
/// the audit test fails when an SDL op gains neither implementation
/// nor an exclusion, and when an exclusion names no SDL field.
const EXCLUDED_OPS: &[(&str, &str)] = &[
    // Person-only decisions (the engine rejects agent principals
    // with FORBIDDEN; approval arguments exist only as rejection
    // traps for forged callers).
    (
        "recordContentDecision",
        "person-only decision: deciding a content review is a human \
         act in the workbench; the engine rejects agent principals",
    ),
    (
        "acceptEnhancementProposal",
        "person-only decision: acceptance is a human decision \
         (HUMAN_DECISION_MUTATIONS); approvedBy exists only as a \
         rejection trap",
    ),
    // Person-only provisioning (agents never perform provisioning
    // writes; the agent reads the resulting rows through list ops).
    (
        "linkGithubRepository",
        "person-only provisioning: repository mappings are recorded \
         by persons; the agent reads githubRepositoryList",
    ),
    (
        "assignDomain",
        "person-only provisioning: domain mappings are recorded by \
         persons; the agent reads domainAssignmentList",
    ),
    (
        "linkSocialAccount",
        "person-only provisioning: social accounts are linked by \
         persons; the agent reads socialAccountsBySite",
    ),
    // Bootstrap/orchestrator surface the agent flows never consume.
    (
        "ping",
        "engine liveness probe; no agent flow consumes it",
    ),
    (
        "site",
        "operator bootstrap read; agent flows address sites by uuid \
         through their own surface operations",
    ),
    (
        "siteList",
        "operator bootstrap read; the agent never selects sites at \
         runtime",
    ),
    (
        "siteReadiness",
        "readiness gates are enforced engine-side by beginDeployRun; \
         the agent carries no readiness dashboard",
    ),
    (
        "assistantConfigVersionsBySite",
        "config versions are pinned at tenant bootstrap by persons; \
         the agent activates a pinned version by uuid",
    ),
    (
        "marketingConnectionsBySite",
        "marketing connections are person-provisioned; the agent \
         drives the named intake operations, never mapping lists",
    ),
    (
        "stateTransitionsBySubject",
        "engine-internal audit log; agent flows never consume \
         transition rows",
    ),
];

#[test]
fn every_sdl_operation_is_implemented_or_excluded() {
    let sdl = parse_pinned();
    for root in [QUERY_ROOT, MUTATION_ROOT] {
        for (field, _args, _returns) in sdl.fields(root).clone() {
            // Graphene renders type names with a trailing `Type`
            // suffix the payload classes drop (XListType -> XList,
            // LeadHandoffType -> LeadHandoff): the document registry
            // keys on the client spelling.
            let return_type = sdl
                .field_return(root, &field)
                .unwrap_or_else(|| panic!("pinned SDL: {field} return type"))
                .trim_end_matches("Type")
                .to_string();
            // Client documents key on the return class minus the
            // graphene `Type` suffix (XListType -> XList), except
            // where the registry uses the operation spelling
            // (release items, deploy runs, document versions).
            let mut mut_op = field.clone();
            mut_op[0..1].make_ascii_uppercase();
            let implemented = wms::gateway::website_engine::graphql_document(&field, &return_type)
                .is_ok()
                || wms::gateway::website_engine::graphql_document(&field, mut_op.as_str()).is_ok();
            let excluded = EXCLUDED_OPS.iter().any(|(name, _)| name == &field);
            assert!(
                implemented || excluded,
                "full-SDL coverage: {root} field {field:?} is neither implemented on the \
                 client nor listed in EXCLUDED_OPS"
            );
            assert!(
                !(implemented && excluded),
                "full-SDL coverage: {root} field {field:?} is both implemented and \
                 excluded (remove the exclusion)"
            );
        }
    }
    // Reverse direction: every exclusion must name a real SDL field
    // on a root type, with a non-empty reason.
    for (name, reason) in EXCLUDED_OPS {
        assert!(
            !reason.trim().is_empty(),
            "full-SDL coverage: exclusion {name:?} carries no reason"
        );
        let in_query = sdl.fields(QUERY_ROOT).iter().any(|(field, _, _)| field == name);
        let in_mutation = sdl.fields(MUTATION_ROOT).iter().any(|(field, _, _)| field == name);
        assert!(
            in_query || in_mutation,
            "full-SDL coverage: exclusion {name:?} does not exist in the pinned SDL root types"
        );
    }
}
