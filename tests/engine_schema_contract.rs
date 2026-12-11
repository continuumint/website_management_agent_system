//! Engine-schema contract check (frozen phase 0-1 contract, §0).
//!
//! The client must not hand-mirror the engine's GraphQL surface. This
//! module parses the pinned schema snapshot (`tests/fixtures/
//! engine_schema_snapshot.graphql`, byte-verified against the engine
//! snapshot at commit `11206a95` (contract v0.2) and mechanically proves:
//!
//! - the pinned artifact's pin header and body SHA256,
//! - that every frozen mutation and the `leadHandoff` query exist in
//!   the parsed SDL with exactly matching casing, plus the contract
//!   error codes on the engine's `ErrorCode` enum,
//! - that every offline contract fixture's operation name, request
//!   variable names, and mutation payload class cross-check against
//!   the parsed SDL (mismatches denied).
//! - the contract v0.2 readiness addition: the `siteReadiness` query,
//!   its exact variable argument, and the `SiteReadinessType` field set.
//! - the restored per-site `site(siteUuid)` query and its return class.
//!
//! Offline only: no network, no engine process — just SDL text.

use std::collections::BTreeMap;
use std::path::PathBuf;

use graphql_parser::schema::{parse_schema, Definition, Document, Type, TypeDefinition};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// The pinned artifact's header block (leading comment lines).
const PIN_HEADER_LINES: usize = 5;
const ENGINE_COMMIT: &str = "11206a95";
/// SHA256 prefix of the unpinned engine snapshot body (frozen contract).
const SNAPSHOT_SHA256_PREFIX: &str = "216015030e9f5f3e";
/// Full SHA256 of the pinned body for the byte-strict integrity check.
const SNAPSHOT_SHA256: &str = "216015030e9f5f3e3917536517dd33210c67e8a8e8180d85d7251cfda545ff64";

/// The frozen operation surface: nine mutations plus the lead-handoff query.
const FROZEN_MUTATIONS: [&str; 9] = [
    "createTenant",
    "createSite",
    "putAssistantConfigVersion",
    "activateAssistantConfig",
    "createAssistantSession",
    "expireAssistantSession",
    "prepareLeadHandoff",
    "recordLeadHandoffOutcome",
    "reconcileLeadHandoff",
];
const FROZEN_QUERIES: [&str; 1] = ["leadHandoff"];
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

/// The PascalCase payload class for an operation, as the engine's
/// graphene schema exposes it (same convention as contract_fixtures).
fn pascal(operation: &str) -> String {
    let mut chars = operation.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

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

        // A fixture's payload class must equal the SDL return type.
        let return_type = sdl.field_return(
            if is_mutation { MUTATION_ROOT } else { QUERY_ROOT },
            &operation,
        );
        if let Some(expected) = return_type {
            let data = fixture
                .get("data")
                .and_then(Value::as_object)
                .unwrap_or_else(|| panic!("fixture {name}: missing data object"));
            let key = if is_mutation {
                expected.clone()
            } else {
                // The engine client records query payloads under the
                // PascalCase operation class, per contract_fixtures.
                pascal(&operation)
            };
            assert!(
                data.contains_key(&key),
                "fixture {name}: data object lacks {key:?} (SDL return type {expected:?})"
            );
            if is_mutation {
                assert_eq!(
                    data.keys().len(),
                    1,
                    "fixture {name}: data carries more than the payload class {expected:?}"
                );
            }
        }
        count += 1;
    }

    assert!(
        count >= 12,
        "expected at least 12 SDL-carrying contract fixtures, got {count}"
    );
    assert_eq!(
        pascal("leadHandoff"),
        "LeadHandoff",
        "payload class convention must stay stable"
    );
}
