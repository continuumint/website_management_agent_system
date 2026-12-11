//! Agent content surface (contract v0.3, A-04).
//!
//! The operations the agent runtime is allowed to drive against the
//! frozen engine contract: shadow import, draft proposal, immutable
//! version snapshot, and review request. Recording a content decision
//! is a human act in the workbench and is intentionally NOT exposed
//! anywhere on this surface: the engine rejects agent principals with
//! FORBIDDEN, and its `approved_by` argument exists only as a
//! rejection trap for forged callers.

use crate::exit_codes::WmsError;
use crate::gateway::website_engine::{
    ContentDocument, ContentVersion, CreateContentVersionArgs, DecisionRequest, ImportBatch,
    ImportShadowContentArgs, LocaleContent, PutContentDraftArgs, RequestContentReviewArgs,
    WebsiteEngineClient,
};

/// Agent content operations over the typed engine client. This is the
/// only agent-facing content API; the workbench (a human) decides
/// reviews, so no decision-recording operation exists here.
pub struct ContentRuntime {
    client: WebsiteEngineClient,
}

/// One amend flow: propose the draft content, snapshot it, and open
/// the review request that binds the version hash.
#[derive(Debug, Clone)]
pub struct AmendOutcome {
    pub document: ContentDocument,
    pub locale_content: LocaleContent,
    pub version: ContentVersion,
    /// `true` when the version snapshot replayed an existing version.
    version_replayed: bool,
    pub request: Option<DecisionRequest>,
    /// `true` when a review request for this subject was already
    /// pending.
    request_replayed: bool,
}

impl AmendOutcome {
    pub fn version_replayed(&self) -> bool {
        self.version_replayed
    }

    pub fn request_replayed(&self) -> bool {
        self.request_replayed
    }
}

impl ContentRuntime {
    pub fn new(client: WebsiteEngineClient) -> Self {
        Self { client }
    }

    /// Import (or replay) one pinned-commit shadow batch. Repeating
    /// the same `pinnedCommit` + `sourceHash` is a replay: the engine
    /// returns the stored batch, `replayed = true`, and creates no
    /// duplicates.
    pub async fn import_shadow_content(
        &self,
        args: ImportShadowContentArgs,
    ) -> Result<(Option<ImportBatch>, bool), WmsError> {
        self.client.import_shadow_content(args).await
    }

    /// Propose or revise one document draft. Agent principals are
    /// allowed here (the draft is a proposal subject to review).
    pub async fn propose_draft(
        &self,
        args: PutContentDraftArgs,
    ) -> Result<(Option<ContentDocument>, Option<LocaleContent>), WmsError> {
        self.client.put_content_draft(args).await
    }

    /// Snapshot one document's locale draft as an immutable content
    /// version keyed by its content hash; a retry replays the same
    /// version instead of duplicating.
    pub async fn snapshot_version(
        &self,
        args: CreateContentVersionArgs,
    ) -> Result<(Option<ContentVersion>, bool), WmsError> {
        self.client.create_content_version(args).await
    }

    /// Ask a human to review one content version. Any principal may
    /// request; only a person in the workbench may decide.
    pub async fn request_review(
        &self,
        args: RequestContentReviewArgs,
    ) -> Result<(Option<DecisionRequest>, bool), WmsError> {
        self.client.request_content_review(args).await
    }
}

impl ContentRuntime {
     /// Amend one document: revise the draft, snapshot the immutable
     /// version, and request human review of that exact version hash.
     /// The three calls mirror the engine's documented agent flow; the
     /// decision comes later, from a person in the workbench.
    pub async fn amend(
        &self,
        draft: PutContentDraftArgs,
        version_source_type: Option<String>,
        version_source_ref: Option<String>,
    ) -> Result<AmendOutcome, WmsError> {
        let (Some(document), Some(locale_content)) = self.client.put_content_draft(draft).await?
        else {
            return Err(WmsError::Transport(
                "putContentDraft returned no content document payload".to_string(),
            ));
        };
        let document_uuid = document
            .document_uuid
            .clone()
            .ok_or_else(|| WmsError::Transport("content document carries no uuid".to_string()))?;
        let (version, version_replayed) = self
            .client
            .create_content_version(CreateContentVersionArgs {
                document_uuid,
                locale: locale_content.locale.clone(),
                content: None,
                source_type: version_source_type,
                source_ref: version_source_ref,
                source_hash: None,
            })
            .await?;
        let version = version.ok_or_else(|| {
            WmsError::Transport("createContentVersion returned no version".to_string())
        })?;
        let version_uuid = version
            .version_uuid
            .clone()
            .ok_or_else(|| WmsError::Transport("content version carries no uuid".to_string()))?;
        let (request, request_replayed) = self
            .client
            .request_content_review(RequestContentReviewArgs {
                subject_uuid: version_uuid,
                subject_type: Some("content_version".to_string()),
                request_type: None,
            })
            .await?;
        Ok(AmendOutcome {
            document,
            locale_content,
            version,
            version_replayed,
            request,
            request_replayed,
        })
    }
}
