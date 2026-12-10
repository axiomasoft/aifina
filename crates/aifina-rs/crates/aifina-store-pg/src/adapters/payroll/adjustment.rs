//! Bind the shared adjustment workflow to the existing payroll transaction.
use super::{PgPayrollRepo, ProblemDetails};
use crate::adapters::tax::transaction::Transaction;
use aifina_pack_ru_connector::payroll_adjustment::AdjustmentTransaction;
use aifina_ports::ports::payroll::{AsyncRepoAdapter, PayrollRepo};
use aifina_store_sqlite::adapters::finbridge::lock_close;
use aifina_tax::ports::TaxStorePort;
use aifina_tax_host::CountryPackHost;

impl AdjustmentTransaction for PgPayrollRepo<'_> {
    type Host = CountryPackHost;

    fn is_local_store(&self) -> bool {
        false
    }

    fn pack_host(&self) -> Self::Host {
        CountryPackHost
    }

    fn request_hash(&self) -> &str {
        &self.req_hash
    }

    fn data(&mut self) -> impl TaxStorePort {
        Transaction(self.conn)
    }

    async fn lock_period_close(&mut self) -> Result<(), ProblemDetails> {
        lock_close(&mut Transaction(self.conn), self.ctx.org_id.as_str()).await
    }

    fn payroll(&mut self) -> impl PayrollRepo {
        AsyncRepoAdapter(self)
    }
}
