//! Unified `PayrollRepo` port in `configs/payroll` backed by `aifina-ports`.

use aifina_core::ProblemDetails;
pub use aifina_ports::ports::payroll::{
    DynAsyncPayrollRepo, DynSyncPayrollRepo, FiscalYearPayrollRow, HrEfs1OutboxRecord,
    HrEmploymentRecord, HrPersonRecord, HrPiiVaultRecord, HrStaffingSlotRecord,
    PayCalcRegisterRecord, PayrollRepoAnswer, PayrollRepoMutation, PayrollRepoQuery,
    PayrollRepoReceipt, SensitivePayrollPosting, VerifiedNpdReceiptRecord,
};

/// Transaction-bound payroll repository unifying async PG and sync SQLite adapters.
#[expect(
    async_fn_in_trait,
    reason = "internal transaction-bound repository trait"
)]
pub trait PayrollRepo {
    /// Executes one typed payroll read query.
    async fn query(&mut self, q: PayrollRepoQuery) -> Result<PayrollRepoAnswer, ProblemDetails>;
    /// Executes one typed payroll write mutation.
    async fn mutate(
        &mut self,
        m: PayrollRepoMutation,
        now_ms: i64,
    ) -> Result<PayrollRepoReceipt, ProblemDetails>;
}

/// Adapts [`DynAsyncPayrollRepo`] into [`PayrollRepo`].
pub struct AsyncRepoAdapter<'a>(pub &'a mut dyn DynAsyncPayrollRepo);

impl PayrollRepo for AsyncRepoAdapter<'_> {
    async fn query(&mut self, q: PayrollRepoQuery) -> Result<PayrollRepoAnswer, ProblemDetails> {
        self.0.query(q).await
    }
    async fn mutate(
        &mut self,
        m: PayrollRepoMutation,
        now_ms: i64,
    ) -> Result<PayrollRepoReceipt, ProblemDetails> {
        self.0.mutate(m, now_ms).await
    }
}

/// Adapts [`DynSyncPayrollRepo`] into [`PayrollRepo`].
pub struct SyncRepoAdapter<'a>(pub &'a mut dyn DynSyncPayrollRepo);

impl PayrollRepo for SyncRepoAdapter<'_> {
    async fn query(&mut self, q: PayrollRepoQuery) -> Result<PayrollRepoAnswer, ProblemDetails> {
        self.0.query(q)
    }
    async fn mutate(
        &mut self,
        m: PayrollRepoMutation,
        now_ms: i64,
    ) -> Result<PayrollRepoReceipt, ProblemDetails> {
        self.0.mutate(m, now_ms)
    }
}
