//! Repository operations within the caller's tenant transaction.
use aifina_core::{
    PrefixedUlid, ProblemDetails, TenantCtx,
    domain::temporal::{TemporalSlice, ValidInterval},
};

/// Read and append immutable facts, optionally closing one predecessor.
#[allow(async_fn_in_trait)]
pub trait TemporalRepository<K, V> {
    /// Read the fact visible on both axes.
    async fn as_of(
        &mut self,
        ctx: &TenantCtx,
        key: &K,
        slice: TemporalSlice,
    ) -> Result<Option<V>, ProblemDetails>;
    /// Close the expected version once and insert its successor in this transaction.
    #[allow(clippy::too_many_arguments)]
    async fn append_version(
        &mut self,
        ctx: &TenantCtx,
        key: &K,
        id: &PrefixedUlid,
        previous: Option<&PrefixedUlid>,
        valid: ValidInterval,
        now_ms: i64,
        value: &V,
    ) -> Result<(), ProblemDetails>;
}
