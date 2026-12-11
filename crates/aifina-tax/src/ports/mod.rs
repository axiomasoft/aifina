//! Storage and pure component execution seams.
pub mod contracts;
use aifina_core::ProblemDetails;
use std::collections::BTreeMap;
use std::future::Future;

/// Bound SQL values shared by the two transactional tax adapters.
#[derive(Clone, Debug)]
pub enum Param {
    /// UTF-8 data.
    Text(String),
    /// Integral column.
    Int(i64),
    /// Native boolean.
    Bool(bool),
    /// Immutable archive or compiled file.
    Bytes(Vec<u8>),
    /// Searchable JSON, bound as JSONB by the server.
    Json(String),
}
impl From<&str> for Param {
    fn from(s: &str) -> Self {
        Self::Text(s.to_owned())
    }
}
impl From<String> for Param {
    fn from(s: String) -> Self {
        Self::Text(s)
    }
}
impl From<i64> for Param {
    fn from(n: i64) -> Self {
        Self::Int(n)
    }
}

/// Transaction-bound repository adapter. Reads select named text projections in both dialects.
pub trait TaxStorePort {
    /// Storage projection of financial and filing facts for one period batch.
    const PERIOD_INPUTS: &'static str;
    /// Execute a trusted statement on the current transaction.
    fn execute(
        &mut self,
        sql: &str,
        args: Vec<Param>,
    ) -> impl Future<Output = Result<u64, ProblemDetails>> + Send;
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
    /// Serialize a natural key until the transaction completes.
    fn lock(
        &mut self,
        org: &str,
        key: &str,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send;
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
