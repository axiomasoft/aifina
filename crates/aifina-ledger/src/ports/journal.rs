//! Journal storage inside the caller's admitted receipt transaction.
use crate::domain::coa::AccountVersion;
use crate::domain::journal::sealed::SealedGroup;
use aifina_core::{JournalEntryId, PrefixedUlid, ProblemDetails};

/// Implementations must resolve versions and write the group on the same connection.
#[allow(async_fn_in_trait)]
pub trait JournalRepository {
    /// Resolve a historical version belonging to the current tenant.
    async fn account_version(
        &mut self,
        id: &PrefixedUlid,
    ) -> Result<AccountVersion, ProblemDetails>;
    /// Read all books of an original posted group.
    async fn original_group(&mut self, id: &JournalEntryId) -> Result<SealedGroup, ProblemDetails>;
    /// Lock periods and ceilings, assign numbers and seal all books.
    async fn seal_group(&mut self, group: &SealedGroup) -> Result<(), ProblemDetails>;
}
