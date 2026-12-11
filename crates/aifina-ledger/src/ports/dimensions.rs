//! Outbound storage port for `BLAKE3` deduplicated `fin_dimension_set` tuples.

use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx};

use crate::domain::dimensions::{CanonicalDimensionSet, ExtraDimTypeCode, InternedDimensionSet};

/// Transaction-bound repository for idempotent `fin_dimension_set` interning and reverse lookup.
#[allow(async_fn_in_trait)]
pub trait DimensionSetRepository {
    /// Fails closed if the `coa_dimensions` Data Plane schema migration has not been applied.
    async fn ensure_dimensions_schema_ready(&mut self) -> Result<(), ProblemDetails>;

    /// Idempotently interns `canonical` under `(ctx.org_id, canonical.canonical_blake3_hex)`.
    ///
    /// On conflict, the adapter fetches the existing tuple + child entries and verifies
    /// byte-for-byte JCS equality and bijection, failing and rolling back on any divergence.
    async fn intern_canonical_set(
        &mut self,
        ctx: &TenantCtx,
        canonical: &CanonicalDimensionSet,
        candidate_id: &PrefixedUlid,
        now_ms: i64,
    ) -> Result<InternedDimensionSet, ProblemDetails>;

    /// Fetches a persisted `fin_dimension_set` and its child entries by ID within `ctx.org_id`.
    async fn get_dimension_set(
        &mut self,
        ctx: &TenantCtx,
        dimension_set_id: &PrefixedUlid,
    ) -> Result<Option<InternedDimensionSet>, ProblemDetails>;

    /// Reverse lookup via `(org_id, dim_type_code, target_ulid, dimension_set_id)` index.
    async fn find_sets_by_target(
        &mut self,
        ctx: &TenantCtx,
        dim_type: ExtraDimTypeCode,
        target_ulid: &PrefixedUlid,
    ) -> Result<Vec<PrefixedUlid>, ProblemDetails>;

    /// Verifies fail-closed that an extra dimension target ULID exists and belongs to `ctx.org_id`.
    async fn verify_extra_dim_target_owned(
        &mut self,
        ctx: &TenantCtx,
        dim_type: ExtraDimTypeCode,
        target: &PrefixedUlid,
    ) -> Result<bool, ProblemDetails>;
}
