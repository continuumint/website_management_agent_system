//! Marketing handoff support: the pure handoff state machine and the
//! offline intake store (kickoff §4; engine plan §6/§7).

pub mod handoff;
pub mod intake;

/// Offline/test contract metadata for the Marketing local-only intake.
/// The operation names are *fixture* names for the offline harness
/// only; the code never hardcodes a live endpoint name (kickoff §4.3:
/// the live operation name must be supplied by the accepted contract)
/// and the shipped policy keeps live intake at `uncertified`.
#[derive(Debug, Clone)]
pub struct IntakeContract {
    pub intake_operation: &'static str,
    pub receipt_lookup_operation: &'static str,
    /// `offline-fixture`: valid against the offline harness alone.
    pub certification_status: &'static str,
}

pub const OFFLINE_FIXTURE_INTAKE_OPERATION: &str = "localLeadIntake";
pub const OFFLINE_FIXTURE_LOOKUP_OPERATION: &str = "lookupLocalLeadReceipt";

pub const OFFLINE_FIXTURE_INTAKE_CONTRACT: IntakeContract = IntakeContract {
    intake_operation: OFFLINE_FIXTURE_INTAKE_OPERATION,
    receipt_lookup_operation: OFFLINE_FIXTURE_LOOKUP_OPERATION,
    certification_status: "offline-fixture",
};
