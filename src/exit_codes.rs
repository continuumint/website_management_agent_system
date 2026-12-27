//! Structured error taxonomy and CLI exit-code contract (frozen contract).
//!
//! Exit codes: `0` success, `1` failure, `2` blocked on review, `3`
//! pending approval, `4` pending reconciliation (an outcome-unknown
//! write awaiting reconciliation, never a plain data error). Codes `2`
//! and `3` are reserved for the human-review decision surface; phase
//! 0–1 command paths produce only `0`, `1` and `4`
//! (engine contract module `utils/errors.py`).

/// A structured engine error code carried in the payload field
/// `error { code message }` (frozen contract).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractErrorCode {
    Forbidden,
    StaleSubject,
    Conflict,
    PendingReconciliation,
    TenantScopeInvalid,
    RevisionConflict,
    InvalidTransition,
    TenantSecretRequired,
    /// A code outside the enumerated frozen set; never mapped to a
    /// non-failure code (fail closed).
    Other(String),
}

impl ContractErrorCode {
    pub const FORBIDDEN: &'static str = "FORBIDDEN";
    pub const STALE_SUBJECT: &'static str = "STALE_SUBJECT";
    pub const CONFLICT: &'static str = "CONFLICT";
    pub const PENDING_RECONCILIATION: &'static str = "PENDING_RECONCILIATION";
    pub const TENANT_SCOPE_INVALID: &'static str = "TENANT_SCOPE_INVALID";
    pub const REVISION_CONFLICT: &'static str = "REVISION_CONFLICT";
    pub const INVALID_TRANSITION: &'static str = "INVALID_TRANSITION";
    pub const TENANT_SECRET_REQUIRED: &'static str = "TENANT_SECRET_REQUIRED";

    pub fn parse(raw: &str) -> Self {
        match raw {
            "FORBIDDEN" => Self::Forbidden,
            "STALE_SUBJECT" => Self::StaleSubject,
            "CONFLICT" => Self::Conflict,
            "PENDING_RECONCILIATION" => Self::PendingReconciliation,
            "TENANT_SCOPE_INVALID" => Self::TenantScopeInvalid,
            "REVISION_CONFLICT" => Self::RevisionConflict,
            "INVALID_TRANSITION" => Self::InvalidTransition,
            "TENANT_SECRET_REQUIRED" => Self::TenantSecretRequired,
            other => Self::Other(other.to_string()),
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Forbidden => Self::FORBIDDEN,
            Self::StaleSubject => Self::STALE_SUBJECT,
            Self::Conflict => Self::CONFLICT,
            Self::PendingReconciliation => Self::PENDING_RECONCILIATION,
            Self::TenantScopeInvalid => Self::TENANT_SCOPE_INVALID,
            Self::RevisionConflict => Self::REVISION_CONFLICT,
            Self::InvalidTransition => Self::INVALID_TRANSITION,
            Self::TenantSecretRequired => Self::TENANT_SECRET_REQUIRED,
            Self::Other(other) => other,
        }
    }
}

impl std::fmt::Display for ContractErrorCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.name())
    }
}

pub const EXIT_SUCCESS: i32 = 0;
pub const EXIT_FAILURE: i32 = 1;
pub const EXIT_BLOCKED_ON_REVIEW: i32 = 2;
pub const EXIT_PENDING_APPROVAL: i32 = 3;
pub const EXIT_PENDING_RECONCILIATION: i32 = 4;

/// The CLI/gateway error taxonomy feeding `wms` exit codes.
#[derive(Debug, Clone, thiserror::Error)]
pub enum WmsError {
    /// A structured engine contract failure surfaced as
    /// `error { code message }`.
    #[error("engine contract error {code}: {message}")]
    Contract {
        code: ContractErrorCode,
        message: String,
    },
    /// Business policy missing/unreadable/failing hash verification:
    /// blocks all work (plan §2).
    #[error("business policy is missing or does not verify (hash mismatch): {0}")]
    PolicyUnverified(String),
    /// Live Marketing local-only intake without owner-supplied
    /// certification evidence (kickoff §4.3). Fixture/offline use is
    /// unaffected.
    #[error("marketing local-only intake is not certified for live use: {0}")]
    MarketingIntakeNotCertified(String),
    /// Reserved exit-2 surface: blocked on human review. Unreachable in
    /// phase 0–1 command paths.
    #[error("blocked on human review: {0}")]
    BlockedOnReview(String),
    /// Reserved exit-3 surface: waiting on a recorded approval.
    /// Unreachable in phase 0–1 command paths.
    #[error("pending recorded approval: {0}")]
    PendingApproval(String),
    /// Sanitized transport/gateway failure; upstream detail is never
    /// included.
    #[error("gateway transport failure (sanitized): {0}")]
    Transport(String),
    /// One state write of a lead handoff failed. `write` names the
    /// outcome that was being recorded; the error does not say whether
    /// the Engine recorded it. `engine_error` is the text of the
    /// underlying error.
    #[error(
        "engine state write '{write}' failed for handoff {handoff_uuid}; \
         receipt reference {receipt_reference:?}; reconcile by the original submission key; {engine_error}"
    )]
    EngineWriteFailed {
        handoff_uuid: String,
        write: &'static str,
        receipt_reference: Option<String>,
        engine_error: String,
    },
    /// Bad input: unknown field, missing confirmation, malformed value.
    #[error("invalid input: {0}")]
    InvalidInput(String),
    /// The confirmation digest does not match the currently reviewed
    /// field revision; any field change requires another review.
    #[error(
        "confirmation does not match the reviewed field revision; run `wms leads review` again"
    )]
    StaleConfirmation,
}

impl WmsError {
    pub fn exit_code(&self) -> i32 {
        match self {
            WmsError::Contract { code, .. } => exit_code_for_contract_code(code),
            WmsError::PolicyUnverified(_)
            | WmsError::MarketingIntakeNotCertified(_)
            | WmsError::Transport(_)
            | WmsError::InvalidInput(_)
            | WmsError::StaleConfirmation => EXIT_FAILURE,
            WmsError::BlockedOnReview(_) => EXIT_BLOCKED_ON_REVIEW,
            WmsError::PendingApproval(_) => EXIT_PENDING_APPROVAL,
            WmsError::EngineWriteFailed { write, .. } => {
                if write == &"submitting" {
                    EXIT_FAILURE
                } else {
                    EXIT_PENDING_RECONCILIATION
                }
            }
        }
    }

    /// True when the structured code is PENDING_RECONCILIATION.
    pub fn is_pending_reconciliation(&self) -> bool {
        matches!(
            self,
            WmsError::Contract {
                code: ContractErrorCode::PendingReconciliation,
                ..
            }
        )
    }
}

/// Map a structured error code to its CLI exit code (frozen contract,
/// engine `EXIT_CODE_BY_ERROR`): only PENDING_RECONCILIATION maps to
/// `4`; every other code maps to `1`.
pub fn exit_code_for_contract_code(code: &ContractErrorCode) -> i32 {
    match code {
        ContractErrorCode::PendingReconciliation => EXIT_PENDING_RECONCILIATION,
        _ => EXIT_FAILURE,
    }
}

/// Structured engine error payload as it appears in mutation results
/// (`error { code message }`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EngineErrorPayload {
    pub code: String,
    pub message: String,
}

impl EngineErrorPayload {
    pub fn into_wms_error(&self) -> WmsError {
        WmsError::Contract {
            code: ContractErrorCode::parse(&self.code),
            message: self.message.clone(),
        }
    }
}
