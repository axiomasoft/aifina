//! Storage and pure component execution seams.
pub mod contracts;

use std::collections::BTreeMap;
use std::future::Future;

use aifina_core::ProblemDetails;
pub use aifina_ports::sql::{DualDbSqlTx, SqlCell, SqlParam, SqlRow};

/// Bound SQL values shared by the two transactional tax adapters.
pub type Param = SqlParam;

/// Transaction-bound repository adapter extending [`DualDbSqlTx`] with tax-specific projections.
pub trait TaxStorePort: DualDbSqlTx {
    /// Storage projection of financial and filing facts for one period batch.
    const PERIOD_INPUTS: &'static str;

    /// Read rows without leaving the transaction.
    fn rows(
        &mut self,
        sql: &str,
        args: Vec<Param>,
    ) -> impl Future<Output = Result<Vec<BTreeMap<String, String>>, ProblemDetails>> + Send;

    /// Load the component pinned to this organization and pack.
    fn module(
        &mut self,
        org: &str,
        pack: &str,
    ) -> impl Future<Output = Result<Vec<u8>, ProblemDetails>> + Send;

    /// SQL for one JSON parameter. SQLite stores it with `json()`; PostgreSQL overrides this with a `jsonb` cast.
    fn json_value_sql(&self, index: usize) -> String {
        format!("json(CAST(${index} AS TEXT))")
    }

    /// Serialize a natural key until the transaction completes.
    fn lock(
        &mut self,
        org: &str,
        key: &str,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        self.lock_entity(org, key)
    }
}

/// Pure period processing, implemented by the verified WASI host.
pub trait CountryTaxPackRunner {
    /// Run a period procedure from one canonical batch.
    fn run_period_procedure(&mut self, code: &str, batch: &str) -> Result<String, ProblemDetails>;
    /// Compile the form from the same immutable batch.
    fn compile_return(
        &mut self,
        form: &str,
        version: &str,
        period: &str,
        boxes: &[(String, i64)],
        batch: &str,
    ) -> Result<Vec<u8>, ProblemDetails>;
}
