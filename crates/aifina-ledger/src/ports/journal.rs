//! Journal storage inside the caller's admitted receipt transaction.
use crate::domain::coa::AccountVersion;
use crate::domain::journal::sealed::SealedGroup;
use aifina_core::{JournalEntryId, PrefixedUlid, ProblemDetails};

/// Historical account versions indexed by the exact journal references.
pub type AccountVersions = std::collections::BTreeMap<PrefixedUlid, AccountVersion>;

/// Implementations must resolve versions and write the group on the same connection.
#[allow(async_fn_in_trait)]
pub trait JournalRepository {
    /// Resolve a historical version belonging to the current tenant.
    async fn account_version(
        &mut self,
        id: &PrefixedUlid,
    ) -> Result<AccountVersion, ProblemDetails>;
    /// Resolve every distinct version on the current transaction. Stores use a single bound set.
    async fn account_versions(
        &mut self,
        ids: &std::collections::BTreeSet<PrefixedUlid>,
    ) -> Result<AccountVersions, ProblemDetails> {
        let mut accounts = AccountVersions::new();
        for id in ids {
            accounts.insert(id.clone(), self.account_version(id).await?);
        }
        Ok(accounts)
    }
    /// Read all books of an original posted group.
    async fn original_group(&mut self, id: &JournalEntryId) -> Result<SealedGroup, ProblemDetails>;
    /// Lock periods and ceilings, assign numbers and seal all books.
    async fn seal_group(&mut self, group: &SealedGroup) -> Result<(), ProblemDetails>;
}
