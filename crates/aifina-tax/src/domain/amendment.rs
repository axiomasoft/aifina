//! Re-evaluation of filed evidence at an explicit business date and knowledge instant.
use aifina_core::{
    BusinessDate, Money, OrgId, TaxId,
    domain::temporal::{TemporalSlice, ValidInterval},
    money::MoneyError,
};
use thiserror::Error;

/// Immutable evidence read from the filing store.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FilingSnapshot {
    /// Organization owning the event and snapshot.
    pub org_id: OrgId,
    /// Original filed return snapshot.
    pub snapshot_id: TaxId,
    /// Tax point evaluated by the return.
    pub valid_on: BusinessDate,
    /// Instant the original snapshot became known.
    pub recorded_at_ms: i64,
    /// SHA-256 of the installed pack used at filing.
    pub pack_sha256: [u8; 32],
    /// SHA-256 of the original canonical rule snapshot.
    pub rule_snapshot_hash: [u8; 32],
    /// Liability on the original snapshot.
    pub liability: Money,
}

/// Result of re-evaluating the same filing under a replacement rule.
pub struct Reassessment {
    /// Snapshot evaluated by the calculator.
    pub snapshot_id: TaxId,
    /// Organization in whose context the calculation ran.
    pub org_id: OrgId,
    /// Business-time interval of the replacement.
    pub validity: ValidInterval,
    /// Instant the replacement became known.
    pub recorded_at_ms: i64,
    /// New pack content hash.
    pub pack_sha256: [u8; 32],
    /// New canonical rule snapshot hash.
    pub rule_snapshot_hash: [u8; 32],
    /// Recomputed liability.
    pub liability: Money,
}

/// Lock status supplied by the filing store.
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum FilingState {
    /// The filing can still be recalculated directly.
    Open,
    /// FILED_LOCKED snapshot retained as immutable evidence.
    FiledLocked,
}

/// Evidence for a separate, insert-only amendment record.
#[derive(Debug, Eq, PartialEq)]
pub struct AmendmentProposal {
    /// Original snapshot, including its pack and rule hashes.
    pub original: FilingSnapshot,
    /// Replacement pack digest.
    pub proposed_pack_sha256: [u8; 32],
    /// Replacement canonical rule digest.
    pub proposed_snapshot_hash: [u8; 32],
    /// New liability less filed liability (a decrease retains its sign).
    pub liability_delta: Money,
    /// Effective interval of the correction.
    pub validity: ValidInterval,
    /// Knowledge instant at proposal creation.
    pub recorded_at_ms: i64,
}

/// Validation failures that prevent a filing decision.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum AmendmentError {
    /// Reassessment belongs to another organization or snapshot.
    #[error("reassessment does not match the filed snapshot")]
    SnapshotMismatch,
    /// Supplied rule interval is empty or inverted.
    #[error("invalid rule validity interval")]
    InvalidInterval,
    /// Amounts are incompatible or outside the supported range.
    #[error(transparent)]
    Amount(#[from] MoneyError),
    /// Payment evidence does not cover an outstanding amount.
    #[error("filing requires confirmed coverage of surcharge and penalty")]
    UnconfirmedCoverage,
}

/// Produces proposals without changing filed events, locks or snapshots.
pub struct AmendmentProposalEngine;
impl AmendmentProposalEngine {
    /// Return an insert only for changed evidence applicable to a visible, locked filing.
    pub fn propose(
        state: FilingState,
        original: &FilingSnapshot,
        revised: &Reassessment,
        known_at_ms: i64,
    ) -> Result<Option<AmendmentProposal>, AmendmentError> {
        if original.org_id != revised.org_id || original.snapshot_id != revised.snapshot_id {
            return Err(AmendmentError::SnapshotMismatch);
        }
        if !revised.validity.is_valid() {
            return Err(AmendmentError::InvalidInterval);
        }
        let slice = TemporalSlice {
            valid_on: original.valid_on,
            known_at_ms,
        };
        if state == FilingState::Open
            || known_at_ms < original.recorded_at_ms
            || !revised
                .validity
                .visible(slice, revised.recorded_at_ms, None)
        {
            return Ok(None);
        }
        let delta = revised.liability.checked_sub(original.liability)?;
        if delta.minor == 0
            && revised.rule_snapshot_hash == original.rule_snapshot_hash
            && revised.pack_sha256 == original.pack_sha256
        {
            return Ok(None);
        }
        Ok(Some(AmendmentProposal {
            original: original.clone(),
            proposed_pack_sha256: revised.pack_sha256,
            proposed_snapshot_hash: revised.rule_snapshot_hash,
            liability_delta: delta,
            validity: revised.validity,
            recorded_at_ms: known_at_ms,
        }))
    }
}

/// Allocated, confirmed payment evidence for one component of an amendment.
pub struct Coverage {
    /// Nonnegative amount required before filing.
    pub due: Money,
    /// Amount explicitly confirmed for this component.
    pub confirmed: Option<Money>,
}

/// Pre-filing interlock for surcharge and penalty.
pub struct SafeHarborInterlock;
impl SafeHarborInterlock {
    /// Both obligations must be covered independently in the filing currency.
    pub fn check(surcharge: Coverage, penalty: Coverage) -> Result<(), AmendmentError> {
        let currency = surcharge.due.currency;
        for component in [surcharge, penalty] {
            let paid = component.confirmed.unwrap_or(Money::zero(currency));
            let balance = paid.checked_sub(component.due)?;
            if component.due.currency != currency || component.due.minor < 0 || balance.minor < 0 {
                return Err(AmendmentError::UnconfirmedCoverage);
            }
        }
        Ok(())
    }
}

/// Identifies filings requiring review after revocation, within one organization.
pub struct RevokedPackImpactScanner;
impl RevokedPackImpactScanner {
    /// Select visible original snapshots pinned to the revoked content digest.
    pub fn affected<'a>(
        org_id: &'a OrgId,
        revoked: &'a [u8; 32],
        known_at_ms: i64,
        snapshots: &'a [FilingSnapshot],
    ) -> impl Iterator<Item = &'a FilingSnapshot> {
        snapshots.iter().filter(move |s| {
            &s.org_id == org_id && &s.pack_sha256 == revoked && s.recorded_at_ms <= known_at_ms
        })
    }
}

#[cfg(test)]
mod visibility;

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::CurrencyCode;

    #[test]
    fn law_watch_polygon_hitl_and_amendment_smoke() -> Result<(), Box<dyn std::error::Error>> {
        let currency = CurrencyCode::parse("XXX")?;
        let amount = |minor| Money::new(minor, currency);
        let date = BusinessDate::new(2026, 3, 1)?;
        let original = FilingSnapshot {
            org_id: OrgId::from_parts(1, 0, 1),
            snapshot_id: TaxId::from_parts(1, 0, 2),
            valid_on: date,
            recorded_at_ms: 10,
            pack_sha256: [1; 32],
            rule_snapshot_hash: [2; 32],
            liability: amount(1250)?,
        };
        let revised = Reassessment {
            snapshot_id: original.snapshot_id.clone(),
            org_id: original.org_id.clone(),
            validity: ValidInterval {
                valid_from: date,
                valid_to: None,
            },
            recorded_at_ms: 20,
            pack_sha256: [3; 32],
            rule_snapshot_hash: [4; 32],
            liability: amount(950)?,
        };
        let propose =
            |state, time| AmendmentProposalEngine::propose(state, &original, &revised, time);
        assert!(propose(FilingState::Open, 20)?.is_none());
        assert!(propose(FilingState::FiledLocked, 19)?.is_none());
        let proposal = propose(FilingState::FiledLocked, 20)?.ok_or("missing proposal")?;
        assert_eq!(proposal.original, original);
        assert_eq!(proposal.proposed_pack_sha256, [3; 32]);
        assert_eq!(proposal.proposed_snapshot_hash, [4; 32]);
        assert_eq!(proposal.liability_delta, amount(-300)?);
        assert_eq!(proposal.recorded_at_ms, 20);

        let other = FilingSnapshot {
            org_id: OrgId::from_parts(1, 0, 3),
            ..original.clone()
        };
        let unaffected = FilingSnapshot {
            pack_sha256: [5; 32],
            ..original.clone()
        };
        let history = [other, unaffected, original.clone()];
        let affected: Vec<_> =
            RevokedPackImpactScanner::affected(&original.org_id, &[1; 32], 20, &history).collect();
        assert_eq!(affected, [&original]);

        let due = amount(100)?;
        let coverage = |confirmed| Coverage { due, confirmed };
        let full = || coverage(Some(due));
        assert_eq!(
            SafeHarborInterlock::check(coverage(None), full()),
            Err(AmendmentError::UnconfirmedCoverage)
        );
        assert_eq!(
            SafeHarborInterlock::check(full(), coverage(Some(amount(99)?))),
            Err(AmendmentError::UnconfirmedCoverage)
        );
        SafeHarborInterlock::check(full(), full())?;
        Ok(())
    }
}
