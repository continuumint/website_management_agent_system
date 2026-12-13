//! Agent locales surface (contract v0.5, A-06).
//!
//! Three capabilities over the frozen engine contract:
//! - policy: read the site's translation policy pointer and supersede
//!   it as a review-bound, compare-and-set write;
//! - artifact generation: deterministic sitemap / `llms.txt` /
//!   hreflang artifacts derived locally from the policy plus the
//!   content versions already recorded by the content runtime, then
//!   published through `putArtifact` with generation provenance;
//! - cutover preflight: report required-locale coverage of the
//!   current content versions as data. Preflight NEVER publishes or
//!   promotes anything: cutover is a human-reviewed release decision.
//!
//! The engine computes the locale counts on the policy pointer; the
//! runtime never re-derives them. Secret-shaped analytics credentials
//! are rejected engine-side, and snapshots keep `complete` and
//! `missingSources` verbatim (E-ANA-01).

use sha2::{Digest, Sha256};

use crate::exit_codes::WmsError;
use crate::gateway::website_engine::{
    AnalyticsConnection, AnalyticsConnectionList, AnalyticsConnectionListArgs, Artifact,
    ArtifactList, ArtifactListArgs,     ContentDocumentListArgs, ContentDocumentVersionsArgs, MetricsSnapshot, MetricsSnapshotList,
    MetricsSnapshotListArgs, PutArtifactArgs, PutTranslationPolicyVersionArgs, TranslationPolicyForSiteArgs, TranslationPolicyVersion,
    WebsiteEngineClient, ContentDocument, ContentVersion,
};

/// One site's translation policy with the content versions recorded
/// for its documents.
pub struct SiteVersionLedger {
    pub policy: TranslationPolicyVersion,
    pub documents: Vec<DocumentLocales>,
}

/// One content document plus every recorded version (per locale).
pub struct DocumentLocales {
    pub document: ContentDocument,
    pub versions: Vec<ContentVersion>,
}

impl DocumentLocales {
    /// The latest recorded version per locale (deduped, sorted by
    /// document stability): the only versions a cutover considers.
    pub fn latest_versions(&self) -> Vec<&ContentVersion> {
        let mut latest: std::collections::BTreeMap<String, &ContentVersion> =
            std::collections::BTreeMap::new();
        for version in &self.versions {
            let Some(locale) = &version.locale else {
                continue;
            };
            let supersedes = latest
                .get(locale)
                .map_or(true, |current| current.version_no <= version.version_no);
            if supersedes {
                latest.insert(locale.clone(), version);
            }
        }
        latest.into_values().collect()
    }
}

/// One deterministic artifact draft. Generation is pure: identical
/// inputs produce byte-identical content, so the engine write is
/// replay-safe through its content-hash dedupe.
pub struct ArtifactDraft {
    pub kind: String,
    pub locale: Option<String>,
    pub content: String,
    pub content_hash: String,
    /// Content versions the artifact was generated from (provenance).
    pub generated_from_version_uuids: Vec<String>,
}

/// One published artifact: the engine row plus whether an identical
/// artifact replayed (`true` = the engine returned the stored row
/// and created no duplicate).
pub struct GeneratedArtifact {
    pub draft: ArtifactDraft,
    pub artifact: Artifact,
    pub replayed: bool,
}

/// One missing required locale for one content document.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct CoverageGap {
    pub document_uuid: String,
    pub slug: Option<String>,
    pub locale: String,
    pub reason: String,
}

/// Cutover preflight: required-locale coverage as data. No command
/// publishes, promotes, or deploys anything from this report.
#[derive(Debug, Clone, serde::Serialize)]
pub struct PreflightReport {
    pub site_uuid: String,
    pub policy: TranslationPolicyVersion,
    pub required_locales: Vec<String>,
    pub gaps: Vec<CoverageGap>,
    pub covered_documents: usize,
}

impl PreflightReport {
    /// A site is cutover-ready when every required locale has a
    /// content version on every recorded document.
    pub fn is_ready(&self) -> bool {
        self.gaps.is_empty()
    }
}

pub struct LocalesRuntime {
    client: WebsiteEngineClient,
}

impl LocalesRuntime {
    pub fn new(client: WebsiteEngineClient) -> Self {
        Self { client }
    }

    /// Read the site's current translation policy pointer with the
    /// engine-computed locale counts. `None` means no policy exists
    /// yet (every required-locale read reports that gap).
    pub async fn read_policy(
        &self,
        site_uuid: &str,
    ) -> Result<Option<TranslationPolicyVersion>, WmsError> {
        self.client
            .translation_policy_for_site(TranslationPolicyForSiteArgs {
                site_uuid: site_uuid.to_string(),
            })
            .await
    }

    /// Put the next policy version: a compare-and-set write on the
    /// current pointer's revision. A stale `expected_revision` fails
    /// with the engine's structured error; the pointer is immutable
    /// history, so a stale write can never clobber a concurrent one.
    pub async fn put_policy(
        &self,
        args: PutTranslationPolicyVersionArgs,
    ) -> Result<TranslationPolicyVersion, WmsError> {
        self.client
            .put_translation_policy_version(args)
            .await?
            .ok_or_else(|| {
                WmsError::Transport(
                    "putTranslationPolicyVersion returned no policy version".to_string(),
                )
            })
    }

    /// Read the policy plus the content versions already recorded by
    /// the content runtime: the only inputs generation and preflight
    /// need, all locally computed.
    pub async fn ledger(&self, site_uuid: &str) -> Result<SiteVersionLedger, WmsError> {
        let policy = self
            .read_policy(site_uuid)
            .await?
            .ok_or_else(|| WmsError::InvalidInput(format!(
                "site {site_uuid:?} has no translation policy; put one with \
                 `wms locales policy put` before generating artifacts or preflighting cutover"
            )))?;
        let page = self
            .client
            .content_document_list(ContentDocumentListArgs {
                site_uuid: Some(site_uuid.to_string()),
                document_type: None,
                page_number: None,
                limit: None,
            })
            .await?;
        let mut documents = Vec::new();
        for document in page.content_document_list.unwrap_or_default() {
            let Some(document_uuid) = document.document_uuid.clone() else {
                continue;
            };
            let versions = self
                .client
                .content_document_versions_by_document(ContentDocumentVersionsArgs {
                    document_uuid: document_uuid.clone(),
                    page_number: None,
                    limit: None,
                })
                .await?
                .content_version_list
                .unwrap_or_default();
            documents.push(DocumentLocales {
                document,
                versions,
            });
        }
        Ok(SiteVersionLedger { policy, documents })
    }

    /// Build the deterministic artifact drafts for a site: one
    /// `sitemap` per locale that has content, one `llms_txt`, and one
    /// `hreflang_map`. Content is a pure function of the sorted
    /// policy locales plus the sorted current content versions, so
    /// regeneration is byte-identical and the engine write replays.
    pub fn drafts_from_ledger(
        ledger: &SiteVersionLedger,
        origin: &str,
    ) -> Vec<ArtifactDraft> {
        let mut drafts = Vec::new();
        for locale in policy_locales(&ledger.policy) {
            let rows = locale_version_rows(&ledger.documents, &locale);
            if rows.is_empty() {
                continue;
            }
            let version_uuids: Vec<String> = rows
                .iter()
                .filter_map(|(_, version)| version.version_uuid.clone())
                .collect();
            let content = sitemap_content(origin, &locale, &rows);
            drafts.push(ArtifactDraft {
                kind: "sitemap".to_string(),
                locale: Some(locale),
                content_hash: sha256_hex(content.as_bytes()),
                content,
                generated_from_version_uuids: version_uuids,
            });
        }
        let rows = document_rows(&ledger.documents, |_| true);
        if !rows.is_empty() {
            for kind in ["llms_txt", "hreflang_map"] {
                let uuids: Vec<String> = rows
                    .iter()
                    .filter_map(|(_, _, version)| version.version_uuid.clone())
                    .collect();
                let content = match kind {
                    "llms_txt" => llms_txt_content(origin, &rows),
                    _ => hreflang_map_content(&rows),
                };
                drafts.push(ArtifactDraft {
                    kind: kind.to_string(),
                    locale: None,
                    content_hash: sha256_hex(content.as_bytes()),
                    content,
                    generated_from_version_uuids: uuids,
                });
            }
        }
        drafts
    }

    /// Generate the deterministic drafts and publish every one whose
    /// required-locale content exists (`putArtifact` with provenance
    /// bound to the exact policy version and content versions).
    pub async fn generate_artifacts(
        &self,
        site_uuid: &str,
        origin: &str,
    ) -> Result<Vec<GeneratedArtifact>, WmsError> {
        let ledger = self.ledger(site_uuid).await?;
        let policy_uuid = ledger.policy.policy_uuid.clone();
        let drafts = Self::drafts_from_ledger(&ledger, origin);
        let mut generated = Vec::with_capacity(drafts.len());
        for draft in drafts {
            let (artifact, replayed) = self
                .client
                .put_artifact(PutArtifactArgs {
                    site_uuid: site_uuid.to_string(),
                    kind: draft.kind.clone(),
                    locale: draft.locale.clone(),
                    generated_from_policy_uuid: policy_uuid.clone(),
                    generated_from_content_version_uuids: draft
                        .generated_from_version_uuids
                        .clone(),
                    content: draft.content.clone(),
                })
                .await?;
            generated.push(GeneratedArtifact {
                draft,
                artifact: artifact.ok_or_else(|| {
                    WmsError::Transport("putArtifact returned no artifact".to_string())
                })?,
                replayed,
            });
        }
        Ok(generated)
    }

    /// Cutover preflight: report, as data, where a required locale has
    /// no recorded content version. Read-only by construction; cutover
    /// itself is a human-reviewed release decision this runtime never
    /// performs.
    pub async fn cutover_preflight(&self, site_uuid: &str) -> Result<PreflightReport, WmsError> {
        let ledger = self.ledger(site_uuid).await?;
        let required = ledger
            .policy
            .required_locales
            .clone()
            .unwrap_or_default();
        let mut gaps = Vec::new();
        // Site-wide rule first: a required locale NO document covers
        // at all is one gap, not one per document, even when nothing
        // has been written yet.
        let missing_site_wide: Vec<&String> = required
            .iter()
            .filter(|locale| {
                !ledger.documents.iter().any(|document| {
                    document.latest_versions().iter().any(|version| version.locale.as_deref() == Some(locale))
                })
            })
            .collect();
        for locale in &missing_site_wide {
            gaps.push(CoverageGap {
                document_uuid: "*".to_string(),
                slug: None,
                locale: (*locale).clone(),
                reason: "no content version recorded site-wide for required locale".to_string(),
            });
        }
        for document in &ledger.documents {
            let covered = document.latest_versions();
            for locale in &required {
                if missing_site_wide.iter().any(|missing| missing == &locale) {
                    continue;
                }
                if !covered.iter().any(|version| version.locale.as_deref() == Some(locale)) {
                    gaps.push(CoverageGap {
                        document_uuid: document
                            .document
                            .document_uuid
                            .clone()
                            .unwrap_or_default(),
                        slug: document.document.slug.clone(),
                        locale: locale.clone(),
                        reason: "no content version recorded for required locale".to_string(),
                    });
                }
            }
        }
        let covered_documents = if gaps.is_empty() || required.is_empty() {
            ledger
                .documents
                .iter()
                .filter(|document| {
                    let covered = document.latest_versions();
                    required.iter().all(|locale| {
                        covered.iter().any(|version| version.locale.as_deref() == Some(locale))
                    })
                })
                .count()
        } else {
            0
        };
        Ok(PreflightReport {
            site_uuid: site_uuid.to_string(),
            policy: ledger.policy,
            required_locales: required,
            gaps,
            covered_documents,
        })
    }

    /// List generated artifacts (site/kind filters, paged).
    pub async fn artifact_list(&self, args: ArtifactListArgs) -> Result<ArtifactList, WmsError> {
        self.client.artifact_list(args).await
    }

    /// List person-provisioned analytics connections (paged).
    pub async fn analytics_connection_list(
        &self,
        args: AnalyticsConnectionListArgs,
    ) -> Result<AnalyticsConnectionList, WmsError> {
        self.client.analytics_connection_list(args).await
    }

    /// List recorded analytics snapshots (paged).
    pub async fn metrics_snapshot_list(
        &self,
        args: MetricsSnapshotListArgs,
    ) -> Result<MetricsSnapshotList, WmsError> {
        self.client.metrics_snapshot_list(args).await
    }

    /// Record one analytics snapshot through the contract mutation.
    /// `complete` and `missing_sources` persist exactly (E-ANA-01).
    pub async fn record_metrics_snapshot(
        &self,
        args: crate::gateway::website_engine::RecordMetricsSnapshotArgs,
    ) -> Result<(Option<MetricsSnapshot>, bool), WmsError> {
        self.client.record_metrics_snapshot(args).await
    }

    /// Create one analytics source connection through the contract
    /// mutation. A secret-shaped `credential_ref` is rejected
    /// engine-side (CONFLICT) and is never transformed here.
    pub async fn create_analytics_connection(
        &self,
        args: crate::gateway::website_engine::CreateAnalyticsConnectionArgs,
    ) -> Result<(Option<AnalyticsConnection>, bool), WmsError> {
        self.client.create_analytics_connection(args).await
    }
}

/// Policy locales in a stable order: required first, then optional,
/// without duplicates.
fn policy_locales(policy: &TranslationPolicyVersion) -> Vec<String> {
    let mut locales = Vec::new();
    for locale in policy
        .required_locales
        .iter()
        .flatten()
        .chain(policy.optional_locales.iter().flatten())
    {
        if !locales.contains(locale) {
            locales.push(locale.clone());
        }
    }
    locales
}

/// The current version rows for one locale, sorted by (slug, uuid).
fn locale_version_rows<'a>(
    documents: &'a [DocumentLocales],
    locale: &str,
) -> Vec<(&'a str, &'a ContentVersion)> {
    let mut rows: Vec<(&str, &ContentVersion)> = documents
        .iter()
        .filter_map(|document| {
            let slug = document.document.slug.as_deref()?;
            let version = document
                .latest_versions()
                .into_iter()
                .find(|version| version.locale.as_deref() == Some(locale))?;
            Some((slug, version))
        })
        .collect();
    rows.sort_by(|(slug_a, a), (slug_b, b)| {
        (*slug_a, a.version_uuid.clone()).cmp(&(*slug_b, b.version_uuid.clone()))
    });
    rows
}

/// Sorted (slug, locale) current-version rows across every document.
type VersionRow<'a> = (String, String, &'a ContentVersion);

fn document_rows<F>(documents: &[DocumentLocales], keep: F) -> Vec<VersionRow<'_>>
where
    F: Fn(&ContentVersion) -> bool,
{
    let mut rows: Vec<VersionRow<'_>> = documents
        .iter()
        .filter_map(|document| {
            let slug = document.document.slug.clone()?;
            Some(
                document
                    .latest_versions()
                    .into_iter()
                    .filter(|version| keep(version))
                    .map(move |version| (slug.clone(), locale_tag(version), version)),
            )
        })
        .flatten()
        .collect();
    rows.sort_by_key(|(slug, locale, version)| {
        (
            slug.clone(),
            locale.clone(),
            version.version_uuid.clone().unwrap_or_default(),
        )
    });
    rows
}

fn locale_tag(version: &ContentVersion) -> String {
    version
        .locale
        .clone()
        .unwrap_or_else(|| "default".to_string())
}

/// `llms.txt`: a plain-text index of every current locale version.
fn llms_txt_content(
    origin: &str,
    rows: &[VersionRow<'_>],
) -> String {
    let mut content = format!(
        "# {}\n\nAll published documents by locale; every URL below is stable.\n",
        origin.trim_end_matches('/')
    );
    for (slug, locale, _version) in rows {
        content.push_str(&format!("- /{slug} [{locale}]\n"));
    }
    content
}

/// Hreflang map: canonical JSON of slug -> locale -> version uuid.
fn hreflang_map_content(
    rows: &[VersionRow<'_>],
) -> String {
    let mut mapping: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>> =
        std::collections::BTreeMap::new();
    for (slug, locale, version) in rows {
        mapping
            .entry(slug.clone())
            .or_default()
            .insert(
                locale.clone(),
                version.version_uuid.clone().unwrap_or_default(),
            );
    }
    crate::config::canonical_json(&serde_json::to_value(&mapping).expect("map serialization"))
}

/// One locale's sitemap: stable URLs with hash-dated last changes.
fn sitemap_content(
    origin: &str,
    locale: &str,
    rows: &[(&str, &ContentVersion)],
) -> String {
    let mut content = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n"
    );
    for (slug, version) in rows {
        content.push_str(&format!(
            "  <url>\n    <loc>{}/{}</loc>\n    <xhtml:link rel=\"alternate\" hreflang=\"{}\" href=\"{}/{}\"/>\n    <xhtml:meta name=\"version\" content=\"{}\"/>\n  </url>\n",
            origin.trim_end_matches('/'),
            slug,
            locale,
            origin.trim_end_matches('/'),
            slug,
            version.content_hash.clone().unwrap_or_default(),
        ));
    }
    content.push_str("</urlset>\n");
    content
}

/// SHA-256 hex over raw bytes: identical artifact content is
/// byte-identical, so the engine's content-hash dedupe replays.
fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}
