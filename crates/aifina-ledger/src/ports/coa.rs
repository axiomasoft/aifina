//! Outbound storage ports for Chart of Accounts profiles and bitemporal account versions.
//!
//! Zero SQL, zero drivers, zero runtime types; re-exports P3.1 [`TemporalRepository`].

use aifina_core::{
    AccountId, PrefixedUlid, ProblemDetails, TenantCtx, domain::temporal::TemporalSlice,
};
pub use aifina_ports::ports::temporal::TemporalRepository;

use crate::domain::coa::{AccountVersion, BookScope, CoaProfileRecord, NewAccountIdentity};
use crate::domain::dimensions::HotSlotCode;

/// Transaction-bound Chart of Accounts repository owned by the storage adapter.
#[allow(async_fn_in_trait)]
pub trait CoaRepository: TemporalRepository<AccountId, AccountVersion> {
    /// Fails closed if the `coa_dimensions` Data Plane schema migration has not been applied.
    async fn ensure_coa_schema_ready(&mut self) -> Result<(), ProblemDetails>;

    /// Reads an installed CoA profile header for this organization, if any.
    async fn find_profile(
        &mut self,
        ctx: &TenantCtx,
        profile_id: &str,
    ) -> Result<Option<CoaProfileRecord>, ProblemDetails>;

    /// Atomically upserts the installed CoA profile identity, version, and JCS SHA-256 digest.
    async fn upsert_profile(
        &mut self,
        ctx: &TenantCtx,
        record: &CoaProfileRecord,
    ) -> Result<(), ProblemDetails>;

    /// Finds an existing `fin_account` by `(org_id, book_scope, code)` preserving its `AccountId`,
    /// or inserts a new one with a freshly generated `acc_01J...` identifier.
    /// Returns `(account_id, created)`.
    async fn find_or_create_account(
        &mut self,
        ctx: &TenantCtx,
        identity: &NewAccountIdentity,
    ) -> Result<(AccountId, bool), ProblemDetails>;

    /// Resolves the authoritative `(book_scope, code)` identity of `fin_account` for `ctx.org_id`.
    async fn find_account_identity(
        &mut self,
        ctx: &TenantCtx,
        account_id: &AccountId,
    ) -> Result<Option<(BookScope, String)>, ProblemDetails>;

    /// Resolves the active `AccountVersion` for `(book_scope, code)` at `(valid_on, known_at_ms)`.
    async fn resolve_account_by_code(
        &mut self,
        ctx: &TenantCtx,
        book_scope: BookScope,
        code: &str,
        slice: TemporalSlice,
    ) -> Result<Option<AccountVersion>, ProblemDetails>;

    /// Resolves a specific `AccountVersion` by its immutable version ULID.
    async fn resolve_version_by_id(
        &mut self,
        ctx: &TenantCtx,
        version_id: &PrefixedUlid,
    ) -> Result<Option<AccountVersion>, ProblemDetails>;

    /// Lists all active `AccountVersion` rows for `book_scope` at `slice`.
    async fn list_active_versions(
        &mut self,
        ctx: &TenantCtx,
        book_scope: BookScope,
        slice: TemporalSlice,
    ) -> Result<Vec<AccountVersion>, ProblemDetails>;

    /// Verifies that a referenced hot-slot target ULID exists and belongs to `ctx.org_id`.
    async fn verify_hot_slot_target_owned(
        &mut self,
        ctx: &TenantCtx,
        slot: HotSlotCode,
        target: &PrefixedUlid,
    ) -> Result<bool, ProblemDetails>;

    /// Persists the installed profile's canonical close-role bindings for `book_scope`.
    async fn save_profile_close_roles(
        &mut self,
        _ctx: &TenantCtx,
        _book_scope: BookScope,
        _roles_jcs: &str,
        _now_ms: i64,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
}
