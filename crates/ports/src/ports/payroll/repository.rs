//! One payroll repository interface for the async and immediate transaction adapters.
use super::{
    DynAsyncPayrollRepo, DynSyncPayrollRepo, PayrollRepoAnswer, PayrollRepoMutation,
    PayrollRepoQuery, PayrollRepoReceipt,
};
use aifina_core::ProblemDetails;

/// Transaction-bound payroll repository unifying async PG and sync SQLite adapters.
pub trait PayrollRepo {
    /// Executes one typed payroll read query.
    fn query(
        &mut self,
        q: PayrollRepoQuery,
    ) -> impl Future<Output = Result<PayrollRepoAnswer, ProblemDetails>> + Send;
    /// Executes one typed payroll write mutation.
    fn mutate(
        &mut self,
        m: PayrollRepoMutation,
        now_ms: i64,
    ) -> impl Future<Output = Result<PayrollRepoReceipt, ProblemDetails>> + Send;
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
    fn query(
        &mut self,
        q: PayrollRepoQuery,
    ) -> impl Future<Output = Result<PayrollRepoAnswer, ProblemDetails>> + Send {
        std::future::ready(self.0.query(q))
    }

    fn mutate(
        &mut self,
        m: PayrollRepoMutation,
        now_ms: i64,
    ) -> impl Future<Output = Result<PayrollRepoReceipt, ProblemDetails>> + Send {
        std::future::ready(self.0.mutate(m, now_ms))
    }
}
