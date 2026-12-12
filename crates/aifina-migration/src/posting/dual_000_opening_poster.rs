//! Plan balanced opening entries on the last donor day, preserving historical FX carrying values.
use aifina_core::{
    BusinessDate, CurrencyCode, Money, OrgId, PrefixedUlid, QtyMicro, RationalRate, RoundingMode,
};
use aifina_ledger::domain::coa::{BRIDGE_ACCOUNT_CODE, LegSide};
use arrow::array::{Int64Array, RecordBatch, StringArray};
use serde::Serialize;
use std::sync::Arc;

use crate::{
    OlapError,
    mapper::ai_coa_mapper::{EconomicClass, MappingDecision},
    normalize::party_inn_kpp_dedup::OpeningBalance,
};

/// A donor position and its optional scoped mapping.
pub struct OpeningPosition<'a> {
    /// Normalized source amount and classification.
    pub balance: OpeningBalance<'a>,
    /// Resolved analytical identity, safe for staging.
    pub subconto: Option<PrefixedUlid>,
    /// No match or an unconfirmed suggestion goes to quarantine.
    pub mapping: Option<&'a MappingDecision>,
}

/// Both sides of a single opening entry. Base and foreign values are never recalculated.
#[derive(Debug, Serialize)]
pub struct OpeningEntry {
    /// Target account on the donor's normal side.
    pub account: String,
    /// Balancing technical account.
    pub contra: &'static str,
    /// Side of the target account.
    pub side: LegSide,
    /// Normalized dimension reference.
    pub subconto: Option<PrefixedUlid>,
    /// Historical original-currency amount.
    pub amount: Money,
    /// Historical base_amount_minor and its functional currency.
    pub base_amount: Money,
    /// Warehouse quantity.
    pub qty: Option<QtyMicro>,
    /// Optional historical inclusive VAT fraction and its explicit rounding mode.
    pub archive_vat: Option<(RationalRate, RoundingMode)>,
    /// NU status from donor chart metadata.
    pub is_tax_tracked_nu: bool,
    /// Optional normalization exception retained with the position.
    pub anomaly: Option<&'static str>,
}

/// Run-scoped opening plan.
pub struct OpeningPlan {
    /// Last day preceding the transition.
    pub date: BusinessDate,
    /// Functional currency for reconciliation evidence.
    pub currency: CurrencyCode,
    entries: Vec<OpeningEntry>,
    pub(crate) class_mismatch: bool,
}

impl OpeningPlan {
    /// Project donor balances to actual accounts or 000.UNM, against 000.BAL or the off-balance bridge.
    pub fn build<'a>(
        org: &OrgId,
        run: &PrefixedUlid,
        cutoff: BusinessDate,
        currency: CurrencyCode,
        positions: impl IntoIterator<Item = OpeningPosition<'a>>,
    ) -> Result<Self, OlapError> {
        let date = cutoff
            .checked_add_days(-1)
            .map_err(|e| OlapError::QueryFailed(e.to_string()))?;
        let mut plan = Self {
            date,
            currency,
            entries: vec![],
            class_mismatch: false,
        };
        for position in positions {
            let b = position.balance;
            if b.base_amount.currency != currency {
                return Err(OlapError::QueryFailed("opening currency mismatch".into()));
            }
            let mut contra = b.bridge;
            let target = if let Some(decision) = position.mapping {
                let map = decision.mapping();
                if &map.org != org || &map.run != run || map.source != b.source_code {
                    return Err(OlapError::QueryFailed(
                        "opening mapping scope mismatch".into(),
                    ));
                }
                if (b.bridge == BRIDGE_ACCOUNT_CODE)
                    != (map.from_class == EconomicClass::OffBalance)
                {
                    return Err(OlapError::QueryFailed(
                        "donor account partition mismatch".into(),
                    ));
                }
                if decision.posting_code().is_some() {
                    contra = if map.to_class == EconomicClass::OffBalance {
                        BRIDGE_ACCOUNT_CODE
                    } else {
                        "000.BAL"
                    };
                }
                plan.class_mismatch |= !decision.class_approved();
                decision.posting_code()
            } else {
                None
            };
            let account = if b.source_code == "000.LEGACY_1C" {
                "000.LEGACY_1C"
            } else {
                target.unwrap_or("000.UNM")
            };
            if matches!(account, "000" | "000.BAL" | BRIDGE_ACCOUNT_CODE) {
                return Err(OlapError::QueryFailed("technical opening target".into()));
            }
            if b.amount.minor == 0 && b.base_amount.minor == 0 && b.qty.is_none_or(|q| q.raw() == 0)
            {
                continue;
            }
            plan.entries.push(OpeningEntry {
                account: account.into(),
                contra,
                side: b.side,
                subconto: position.subconto,
                amount: b.amount,
                base_amount: b.base_amount,
                qty: b.qty,
                is_tax_tracked_nu: b.is_tax_tracked_nu,
                archive_vat: b.archive_vat,
                anomaly: b.anomaly,
            });
        }
        Ok(plan)
    }
    /// Entries in stable donor order.
    pub fn entries(&self) -> &[OpeningEntry] {
        &self.entries
    }
    /// Trial balance derived from the planned target legs, omitting technical counterparts.
    pub fn opening_osv(&self) -> Vec<crate::OsvBalanceRow> {
        self.entries
            .iter()
            .map(|e| {
                let (dr, cr) = e.sides();
                crate::OsvBalanceRow {
                    account: e.account.clone(),
                    subconto: e
                        .subconto
                        .as_ref()
                        .map(ToString::to_string)
                        .unwrap_or_default(),
                    opening_debit_minor: dr,
                    opening_credit_minor: cr,
                    closing_debit_minor: dr,
                    closing_credit_minor: cr,
                    ..Default::default()
                }
            })
            .collect()
    }
    /// Actual posting legs for the vectorized Gate 1 reducer.
    pub(crate) fn ledger_batch(&self) -> Result<RecordBatch, OlapError> {
        let mut accounts = Vec::new();
        let mut debits = Vec::new();
        let mut credits = Vec::new();
        for entry in &self.entries {
            let (dr, cr) = entry.sides();
            accounts.extend([entry.account.as_str(), entry.contra]);
            debits.extend([dr, cr]);
            credits.extend([cr, dr]);
        }
        RecordBatch::try_from_iter(vec![
            (
                "account",
                Arc::new(StringArray::from(accounts)) as arrow::array::ArrayRef,
            ),
            ("debit_minor", Arc::new(Int64Array::from(debits))),
            ("credit_minor", Arc::new(Int64Array::from(credits))),
        ])
        .map_err(|e| OlapError::QueryFailed(e.to_string()))
    }
}

impl OpeningEntry {
    /// Seed a manual settlement without inventing a donor document. Preserve the
    /// resolved analytical key so opposite sides remain independently reconcilable.
    pub fn manual_open_item(
        &self,
        document: Option<&aifina_core::DocumentId>,
    ) -> Result<(&'static str, crate::OpenItemRow), OlapError> {
        if !matches!(self.account.split('.').next(), Some("60" | "62" | "76")) {
            return Err(OlapError::QueryFailed("invalid settlement account".into()));
        }
        let key = self
            .subconto
            .as_ref()
            .ok_or_else(|| OlapError::QueryFailed("missing settlement analytics".into()))?;
        let (open_debit_minor, open_credit_minor) = self.sides();
        let origin = if document.is_some() {
            "1C_MANUAL"
        } else {
            "1C_MANUAL_NO_SETTLEMENT_DOC"
        };
        Ok((
            origin,
            crate::OpenItemRow {
                account: self.account.clone(),
                subconto: key.to_string(),
                open_debit_minor,
                open_credit_minor,
            },
        ))
    }

    fn sides(&self) -> (i64, i64) {
        let base = self.base_amount.minor;
        if self.side == LegSide::Debit {
            (base, 0)
        } else {
            (0, base)
        }
    }
}
