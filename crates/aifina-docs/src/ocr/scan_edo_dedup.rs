//! Exact and approximate comparisons of independently received document originals.
use aifina_core::{BusinessDate, DocumentId, JcsError, Money, OrgId, PartyId, jcs_sha256_hex};
use serde::Serialize;

/// Stable economic identity, independent of source format and custody file digest.
#[derive(Serialize, PartialEq, Eq)]
pub struct DealIdentity<'a> {
    /// Organization receiving the document.
    pub org: &'a OrgId,
    /// Issuing counterparty.
    pub supplier: &'a PartyId,
    /// Supplier document number.
    pub number: &'a str,
    /// Document date.
    pub date: BusinessDate,
    /// Printed invoice total.
    pub total: Money,
}

impl DealIdentity<'_> {
    /// SHA-256 over the canonical economic identity, including string minor units.
    pub fn deal_fingerprint_sha256(&self) -> Result<String, JcsError> {
        jcs_sha256_hex(self)
    }
}

/// Channel by which the original arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OriginalSource {
    /// Scanned paper.
    Scan,
    /// Electronic document interchange.
    Edo,
}

/// Disposition for a candidate already recorded in the document catalog.
#[derive(Debug, PartialEq, Eq)]
pub enum DedupAction {
    /// Candidate is economically distinct.
    Distinct,
    /// Duplicate submission requires review.
    PossibleDuplicateHardBlock,
    /// Preserve the existing scan's record and attach the EDO original.
    AttachEdoOriginalToExistingRecord(DocumentId),
}

impl DedupAction {
    /// Stable operator-facing block reason.
    pub const fn block_reason(&self) -> Option<&'static str> {
        match self {
            Self::PossibleDuplicateHardBlock => Some("POSSIBLE_DUPLICATE_HARD_BLOCK"),
            _ => None,
        }
    }
}

/// Compare a candidate with an existing original from the tenant catalog.
pub struct ScanEdoDedupEngine;
impl ScanEdoDedupEngine {
    /// Exact EDO/scan matches attach; near matches block on either side of the tolerances.
    pub fn compare(
        incoming: &DealIdentity<'_>,
        source: OriginalSource,
        n_lines: usize,
        existing: &DealIdentity<'_>,
        existing_source: OriginalSource,
        id: &DocumentId,
    ) -> DedupAction {
        if incoming.org != existing.org
            || incoming.supplier != existing.supplier
            || incoming.number.trim().is_empty()
            || incoming.number != existing.number
            || incoming.total.currency != existing.total.currency
        {
            return DedupAction::Distinct;
        }
        if incoming == existing
            && source == OriginalSource::Edo
            && existing_source == OriginalSource::Scan
        {
            return DedupAction::AttachEdoOriginalToExistingRecord(id.clone());
        }
        if incoming
            .date
            .inner()
            .duration_until(existing.date.inner())
            .as_secs()
            .unsigned_abs()
            <= 3 * 86_400
            && u128::from(incoming.total.minor.abs_diff(existing.total.minor))
                <= n_lines.max(1) as u128
        {
            DedupAction::PossibleDuplicateHardBlock
        } else {
            DedupAction::Distinct
        }
    }
}
