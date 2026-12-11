//! Hexagonal ports for `RegHub` storage, agency commission VAT, and self-employed receipts.

use aifina_core::{Money, OrgId, PrefixedUlid, RationalRate, RoundingMode};
use thiserror::Error;

use crate::domain::types::{
    KillReason, ModuleEpochRecord, ModuleEpochState, PackageReleaseRecord, WorkStepParkSummary,
    WorkStepRecord, WorkStepState,
};

/// Errors surfaced across `RegHub` hexagonal ports.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RegHubStoreError {
    /// DB constraint rejected an invalid release or state.
    #[error("reghub constraint: {0}")]
    ConstraintViolation(String),
    /// Barrier-2 epoch fencing detected a stale generation or non-active module.
    #[error("ERR_PLG_MODULE_EPOCH_STALE: {0}")]
    ModuleEpochStale(String),
    /// `PARKED_IN_DOUBT` step cannot resume until reconciled with a non-revoked release.
    #[error("reconciliation blocked: {0}")]
    ReconciliationBlocked(String),
    /// Record not found.
    #[error("not found: {0}")]
    NotFound(String),
    /// Underlying storage failure.
    #[error("backend: {0}")]
    Backend(String),
}

/// Per-order receipt status returned by [`SelfEmployedReceiptPort`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptStatusProbe {
    /// Receipt is valid.
    Valid,
    /// Annulled strictly due to a linked customer refund.
    AnnulledByRefund,
    /// Annulled without a valid refund link.
    AnnulledWithoutRefund,
    /// Vendor lost self-employed status before settlement.
    StatusLost,
}

/// Persistence port for `RegHub` releases, `plg_module_epoch`, and `work_step_log`.
pub trait RegHubStoragePort {
    /// Inserts catalog metadata and a package release (enforcing `chk_mf2_first_party_only`).
    fn insert_package_release(
        &self,
        slug: &str,
        vendor_id: &PrefixedUlid,
        name: &str,
        r: &PackageReleaseRecord,
    ) -> Result<(), RegHubStoreError>;
    /// Monotonically advances `plg_module_epoch.generation` without downgrading `SECURITY_REVOKED`.
    fn advance_module_epoch(
        &self,
        module_id: &str,
        min_gen: u64,
        st: ModuleEpochState,
        reason: Option<KillReason>,
        ts: i64,
    ) -> Result<ModuleEpochRecord, RegHubStoreError>;
    /// Asserts `module_id` is `ACTIVE` and its DB generation is `<= expected_gen`.
    fn assert_module_epoch_fresh(
        &self,
        module_id: &str,
        expected_gen: u64,
    ) -> Result<ModuleEpochRecord, RegHubStoreError>;
    /// Inserts a `work_step_log` record (`UNIQUE (org_id, outbound_idem_key)`).
    fn record_work_step(&self, step: &WorkStepRecord) -> Result<(), RegHubStoreError>;
    /// Parks `PREPARED -> PARKED_BY_KILL_SWITCH` and `SENT -> PARKED_IN_DOUBT`.
    fn park_module_work_steps(
        &self,
        org_id: &OrgId,
        module_id: &str,
        reason: KillReason,
        ts: i64,
    ) -> Result<WorkStepParkSummary, RegHubStoreError>;
    /// Reconciles a `PARKED_IN_DOUBT` step via verified `outbound_idem_key` receipt.
    fn reconcile_work_step_in_doubt(
        &self,
        org_id: &OrgId,
        idem: &str,
        acked: bool,
        revoked: &[&str],
        ts: i64,
    ) -> Result<WorkStepState, RegHubStoreError>;
}

/// Port computing VAT strictly on the agency commission (universal core).
pub trait TaxCommissionPort {
    /// Computes VAT on `commission` with an explicit rational rate and [`RoundingMode`].
    fn compute_commission_vat(
        &self,
        commission: Money,
        rate: RationalRate,
        rounding: RoundingMode,
    ) -> Result<Money, RegHubStoreError>;
}

/// Port verifying per-order self-employed receipts isolated by `(order_id, receipt_uuid, refund_link_id)`.
pub trait SelfEmployedReceiptPort {
    /// Probes receipt status for one order without cross-order contamination.
    fn verify_order_receipt(
        &self,
        order_id: &PrefixedUlid,
        receipt_uuid: &str,
        refund_link_id: Option<&PrefixedUlid>,
    ) -> Result<ReceiptStatusProbe, RegHubStoreError>;
}
