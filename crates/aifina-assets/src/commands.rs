//! Typed inputs for asset commands and queries, and effects for the caller's transaction.

use aifina_core::{
    AssetId, BusinessDate, JcsError, Money, PrefixedUlid, ProblemDetails, RationalRate, TenantCtx,
    canonicalize_jcs_value, domain::temporal::TemporalSlice,
};
use aifina_ledger::domain::month_close::inputs::AssetScheduleInput;
use aifina_ports::{OutboxEvent, ports::temporal::TemporalRepository};

use crate::model::{
    AssetClass, AssetDepreciationEntry, AssetDisposedEvent, AssetRevision, BookEstimate,
};

/// Read the version effective on a business date as known at a system instant.
#[derive(Clone, Debug)]
pub struct AssetAsOfQuery {
    /// Asset within the authenticated organization.
    pub asset_id: AssetId,
    /// Business and system coordinates.
    pub slice: TemporalSlice,
}

impl AssetAsOfQuery {
    /// Resolve the query in the transaction's authenticated tenant context.
    pub async fn as_of(
        &self,
        ctx: &TenantCtx,
        repository: &mut impl TemporalRepository<AssetId, AssetRevision>,
    ) -> Result<Option<AssetRevision>, ProblemDetails> {
        repository.as_of(ctx, &self.asset_id, self.slice).await
    }
}

/// Effective date and evidence used to split an existing version.
#[derive(Clone, Copy, Debug)]
pub struct EffectiveChange {
    /// Inclusive start of the change.
    pub effective_on: BusinessDate,
    /// Last locked business date, supplied by the transaction.
    pub locked_through: Option<BusinessDate>,
    /// Cumulative production through the preceding close for the outgoing version.
    pub prior_units: i128,
}

/// An estimate change and any simultaneous book valuation adjustment.
#[derive(Clone, Copy, Debug)]
pub struct ReviseAsset {
    /// Prospective boundary.
    pub change: EffectiveChange,
    /// New remaining estimates.
    pub estimate: BookEstimate,
    /// Adjustment measured against carrying value at the boundary.
    pub valuation: Valuation,
}

/// Deferred tax follows the recognition destination of the underlying change.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TaxDestination {
    /// Equity revaluation reserve.
    Oci83,
    /// Current earnings.
    Pnl99,
}

/// Book-only valuation change.
#[derive(Clone, Copy, Debug)]
pub enum Valuation {
    /// Keep the carrying amount at the cut.
    Unchanged,
    /// New fair value and enacted deferred-tax rate.
    Revalue {
        /// Fair value at the cut.
        fair_value: Money,
        /// Underlying recognition destination.
        destination: TaxDestination,
        /// Rate for the change in temporary difference.
        tax_rate: RationalRate,
    },
    /// Write down to recoverable amount if it is below carrying value.
    Impair {
        /// Recoverable amount at the measurement date.
        recoverable: Money,
    },
}

/// Balanced journal effect. Account codes are resolved to posting dimensions by the adapter.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct JournalEffect {
    /// Debit account code.
    pub debit: &'static str,
    /// Credit account code.
    pub credit: &'static str,
    /// Positive currency-tagged magnitude.
    pub amount: Money,
}

pub(crate) fn post(
    effects: &mut Vec<JournalEffect>,
    debit: &'static str,
    credit: &'static str,
    amount: Money,
) {
    if amount.minor > 0 {
        effects.push(JournalEffect {
            debit,
            credit,
            amount,
        });
    }
}

impl AssetDepreciationEntry {
    /// Ledger Stage 1A input for this object's BU and NU expense.
    pub fn close_input(&self) -> AssetScheduleInput {
        AssetScheduleInput {
            object_id: self.key.asset_id.as_prefixed().clone(),
            kind: match self.class {
                AssetClass::Fixed | AssetClass::LeasePpa01_03 => "FA_DEPR",
                AssetClass::Intangible => "INTANGIBLE_AMORT",
            }
            .into(),
            bu_minor: self.bu.minor,
            nu_minor: self.nu.minor,
            schedule_present: true,
        }
    }
}

impl AssetDisposedEvent {
    /// Encode the typed fact as a canonical payload for the transactional outbox.
    pub fn outbox(
        &self,
        event_id: PrefixedUlid,
        occurred_at_utc_ms: i64,
    ) -> Result<OutboxEvent, JcsError> {
        fn encode_object<T: Default>(
            encode: fn(&T) -> Result<String, JcsError>,
            fill: impl FnOnce(&mut T),
        ) -> Result<String, JcsError> {
            let mut object = T::default();
            fill(&mut object);
            encode(&object)
        }
        let payload_jcs = encode_object(canonicalize_jcs_value, |payload| {
            payload["assetId"] = self.key.asset_id.as_str().into();
            payload["disposedOn"] = self.disposed_on.to_string().into();
            for (name, amount) in [
                ("carryingAmount", self.carrying_amount),
                ("taxBasis", self.tax_basis),
            ] {
                payload[name]["minor"] = amount.minor.to_string().into();
                payload[name]["currency"] = amount.currency.as_str().into();
            }
        })?;
        Ok(OutboxEvent {
            event_id,
            org_id: self.key.org_id.clone(),
            topic: "AssetDisposedEvent".into(),
            payload_jcs,
            occurred_at_utc_ms,
        })
    }
}
