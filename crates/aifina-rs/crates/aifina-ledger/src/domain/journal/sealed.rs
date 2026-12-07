//! Immutable posting and its database identities.
use super::{PostingGroup, storno::Reversal};
use aifina_core::{JournalEntryId, PrefixedUlid};
use serde::{Deserialize, Serialize};
/// Assigned identities retained in the receipt transaction.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EntryIdentity {
    /// Header and seal have the same ID.
    pub id: JournalEntryId,
    /// Stable primary key per line.
    pub line_ids: Vec<PrefixedUlid>,
    /// Physical correspondence pair identities in emission order.
    pub pair_ids: Vec<PrefixedUlid>,
    /// Digest for the monthly analytic projection of each line.
    pub analytic_slices: Vec<String>,
    /// Maps reversal lines to original lines.
    pub reversal: Option<Reversal>,
}
/// Tenant-owned immutable group with all identities needed for replay and reversal.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SealedGroup {
    /// Group identity.
    pub id: JournalEntryId,
    /// Audit explanation for a reversal.
    pub reason: Option<String>,
    /// Validated emissions.
    pub posting: PostingGroup,
    /// Header and line identities in emission order.
    pub identities: Vec<EntryIdentity>,
}
