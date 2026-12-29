//! Five-class idempotent snapshot elimination engine strictly isolated to `MGMT_ELIM`.

use std::collections::BTreeMap;

use aifina_core::{
    BusinessDate, CurrencyCode, Money, OrgId, PrefixedUlid, ProblemDetails, RationalRate,
    RoundingMode, apply_rational_rate, jcs_sha256_hex,
};
use aifina_sdk::aifina_sdk_accounting::domain::{
    coa::{BookScope, LegSide},
    journal::ReconBridgeCode,
};
use aifina_sdk::aifina_sdk_accounting::lease::{LeaseBalances, LeaseKey, LeasePeriod};
use aifina_stock::Custody;
use serde::{Deserialize, Serialize};

use super::{
    EliminationTarget, HoldingAccountMap, TransferDirection, VgoClass, bad_input,
    urp_shadow::IcChainHop,
};

/// One balanced ledger leg emitted into the virtual elimination entity's `MGMT_ELIM` book.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EliminationLine {
    /// Jurisdiction-supplied elimination account code.
    pub account_code: String,
    /// Debit or credit side.
    pub side: LegSide,
    /// Positive amount in minor units.
    pub amount: Money,
    /// Source elimination class.
    pub vgo_class: VgoClass,
    /// Marks intercompany loan/interest flows for exclusion from consolidated cash flow.
    pub exclude_from_cash_flow: bool,
}

/// Complete, balanced, idempotent elimination snapshot ready for persistence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EliminationSnapshot {
    /// Snapshot identifier.
    pub snapshot_id: PrefixedUlid,
    /// Prior snapshot superseded and reversed by this run, if any.
    pub prior_snapshot_reversal_id: Option<PrefixedUlid>,
    /// Virtual elimination organization ID.
    pub target_org_id: OrgId,
    /// Always `BookScope::MgmtElim`.
    pub book_scope: BookScope,
    /// Always `ReconBridgeCode::IntercompanyElimination`.
    pub recon_bridge_code: ReconBridgeCode,
    /// Closing date (`T_close`).
    pub closing_date: BusinessDate,
    /// Auto-reversal date (`T_close + 1`) when transit items are present.
    pub auto_reverse_on: Option<BusinessDate>,
    /// Ordered balanced elimination legs.
    pub lines: Vec<EliminationLine>,
    /// Canonical RFC 8785 JCS SHA-256 digest guaranteeing byte-for-byte idempotency.
    pub payload_sha256_hex: String,
}

impl EliminationSnapshot {
    /// Verifies `SUM(Dr) == SUM(Cr)` independently for every currency in `lines`.
    #[must_use]
    pub fn is_balanced(&self) -> bool {
        let mut sums: BTreeMap<CurrencyCode, (i128, i128)> = BTreeMap::new();
        for l in &self.lines {
            let e = sums.entry(l.amount.currency).or_default();
            match l.side {
                LegSide::Debit => e.0 += i128::from(l.amount.minor),
                LegSide::Credit => e.1 += i128::from(l.amount.minor),
            }
        }
        sums.values().all(|(dr, cr)| dr == cr)
    }
}

/// Typed elimination inputs across all five intercompany classes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EliminationItem {
    /// Class 1: `(net, ar_ap, advance, tax_in_inv, tax_in_cogs, custody, cash_in_transit)`.
    Turnover(Money, Money, Money, Money, Money, Custody, Option<Money>),
    /// Class 2: `(inventory_urp, custody, nrv_excess_reversal)`.
    InventoryUrp(Money, Custody, Money),
    /// Class 2: `(fa_initial_gain, fa_excess_depreciation)`.
    FixedAssetUrp(Money, Money),
    /// Class 3: `(loan_principal, interest)` (excluded from consolidated cash flow).
    Loan(Money, Money),
    /// Class 4: intercompany lease unwinding over `aifina-assets::lease`.
    Lease(LeaseKey, LeaseBalances, LeasePeriod),
    /// Class 5: `(foreign_net_assets_minor, historical_rate, closing_rate, rounding)` -> CTA.
    Translation(i64, RationalRate, RationalRate, RoundingMode),
    /// Class 5: intercompany dividend elimination.
    Dividend(Money),
    /// Class 5: `(origin_ic_chain_jcs, urp, rounding)` -> upstream vs downstream NCI.
    Nci(String, Money, RoundingMode),
}

/// Pure five-class consolidation elimination engine.
pub struct HoldingEliminationEngine;

fn emit(
    lines: &mut Vec<EliminationLine>,
    accs: &HoldingAccountMap,
    cls: VgoClass,
    cf: bool,
    pairs: &[(&str, &str, Money)],
) -> Result<(), ProblemDetails> {
    for &(dr, cr, amount) in pairs {
        if amount.minor <= 0 {
            continue;
        }
        for (role, side) in [(dr, LegSide::Debit), (cr, LegSide::Credit)] {
            lines.push(EliminationLine {
                account_code: accs.code(role)?.to_owned(),
                side,
                amount,
                vgo_class: cls,
                exclude_from_cash_flow: cf,
            });
        }
    }
    Ok(())
}

/// Computes NCI share of `urp` from `origin_ic_chain_jcs` (`0` downstream; `(10000 - bps)/10000` upstream).
pub fn compute_nci_urp_share(
    jcs: &str,
    urp: Money,
    rounding: RoundingMode,
) -> Result<Money, ProblemDetails> {
    if urp.minor <= 0 {
        return Ok(Money::zero(urp.currency));
    }
    let hops: Vec<IcChainHop> = serde_json::from_str(jcs).map_err(|e| bad_input(e.to_string()))?;
    let Some(up) = hops
        .iter()
        .find(|h| h.direction == TransferDirection::Upstream)
    else {
        return Ok(Money::zero(urp.currency));
    };
    let nci_bps = 10_000_i64 - i64::from(up.seller_ownership_bps);
    if nci_bps <= 0 {
        return Ok(Money::zero(urp.currency));
    }
    let rate = RationalRate::new(nci_bps, 10_000).map_err(|e| bad_input(e.to_string()))?;
    let m = apply_rational_rate(urp.minor, rate, rounding).map_err(|e| bad_input(e.to_string()))?;
    Money::new(m, urp.currency).map_err(|e| bad_input(e.to_string()))
}

impl HoldingEliminationEngine {
    /// Builds a deterministic, balanced `MGMT_ELIM` snapshot across all five VGO classes.
    pub fn build_snapshot(
        target: &EliminationTarget,
        accs: &HoldingAccountMap,
        snapshot_id: PrefixedUlid,
        prior_snapshot_reversal_id: Option<PrefixedUlid>,
        closing_date: BusinessDate,
        reporting_currency: CurrencyCode,
        items: &[EliminationItem],
    ) -> Result<EliminationSnapshot, ProblemDetails> {
        let (mut lines, mut auto_rev) = (Vec::new(), false);
        let inv = |c| {
            if c == Custody::InTransitAgent {
                "inventory_urp_in_transit"
            } else {
                "inventory_urp_own"
            }
        };
        let money = |v, cur| Money::new(v, cur).map_err(|e| bad_input(e.to_string()));

        for item in items {
            match item {
                EliminationItem::Turnover(net, ar, adv, t_inv, t_cogs, cust, cit) => {
                    let p = [
                        ("revenue_elim", "cogs_elim", *net),
                        ("payable_elim", "receivable_elim", *ar),
                        ("advance_received_elim", "advance_paid_elim", *adv),
                        ("non_recoverable_tax_expense", inv(*cust), *t_inv),
                        ("non_recoverable_tax_expense", "cogs_elim", *t_cogs),
                    ];
                    emit(&mut lines, accs, VgoClass::TurnoverAndTax, false, &p)?;
                    if let Some(c) = cit
                        && c.minor > 0
                    {
                        auto_rev = true;
                        emit(
                            &mut lines,
                            accs,
                            VgoClass::TurnoverAndTax,
                            false,
                            &[("cash_in_transit", "receivable_elim", *c)],
                        )?;
                    }
                }
                EliminationItem::InventoryUrp(urp, cust, nrv) => {
                    let p = [
                        ("cogs_elim", inv(*cust), *urp),
                        ("inventory_impairment_adj", "cogs_elim", *nrv),
                    ];
                    emit(
                        &mut lines,
                        accs,
                        VgoClass::InventoryAndFixedAssetUrp,
                        false,
                        &p,
                    )?;
                }
                EliminationItem::FixedAssetUrp(gain, depr) => {
                    let p = [
                        ("revenue_elim", "fa_cost_urp", *gain),
                        ("fa_depr_urp", "cogs_elim", *depr),
                    ];
                    emit(
                        &mut lines,
                        accs,
                        VgoClass::InventoryAndFixedAssetUrp,
                        false,
                        &p,
                    )?;
                }
                EliminationItem::Loan(princ, int) => {
                    let p = [
                        ("loan_payable_elim", "loan_receivable_elim", *princ),
                        ("interest_income_elim", "interest_expense_elim", *int),
                    ];
                    emit(&mut lines, accs, VgoClass::LoansAndInterest, true, &p)?;
                }
                EliminationItem::Lease(_, closing, period) => {
                    let cur = closing.rou.currency;
                    let common = money(closing.liability.minor.min(closing.rou.minor), cur)?;
                    let diff = closing.liability.minor - closing.rou.minor;
                    let adj = if diff >= 0 {
                        (
                            "lease_liability_elim",
                            "lease_equity_adj",
                            money(diff, cur)?,
                        )
                    } else {
                        ("lease_equity_adj", "lease_rou_elim", money(-diff, cur)?)
                    };
                    let p = [
                        ("lease_liability_elim", "lease_rou_elim", common),
                        adj,
                        ("revenue_elim", "lease_equity_adj", period.payment.net),
                        ("lease_equity_adj", "lease_depr_elim", period.depreciation),
                        ("lease_equity_adj", "interest_expense_elim", period.interest),
                    ];
                    emit(&mut lines, accs, VgoClass::IntercompanyLease, false, &p)?;
                }
                EliminationItem::Translation(fx, hist, close, rnd) => {
                    let c = apply_rational_rate(*fx, *close, *rnd)
                        .map_err(|e| bad_input(e.to_string()))?;
                    let h = apply_rational_rate(*fx, *hist, *rnd)
                        .map_err(|e| bad_input(e.to_string()))?;
                    let cta = c - h;
                    let pair = if cta >= 0 {
                        (
                            "fx_cutoff_diff",
                            "cta_reserve",
                            money(cta, reporting_currency)?,
                        )
                    } else {
                        (
                            "cta_reserve",
                            "fx_cutoff_diff",
                            money(-cta, reporting_currency)?,
                        )
                    };
                    emit(
                        &mut lines,
                        accs,
                        VgoClass::TranslationDividendsAndNci,
                        false,
                        &[pair],
                    )?;
                }
                EliminationItem::Dividend(amt) => {
                    emit(
                        &mut lines,
                        accs,
                        VgoClass::TranslationDividendsAndNci,
                        false,
                        &[("dividend_income_elim", "dividend_equity_elim", *amt)],
                    )?;
                }
                EliminationItem::Nci(jcs, urp, rnd) => {
                    let nci = compute_nci_urp_share(jcs, *urp, *rnd)?;
                    emit(
                        &mut lines,
                        accs,
                        VgoClass::TranslationDividendsAndNci,
                        false,
                        &[("nci_equity", "nci_pnl", nci)],
                    )?;
                }
            }
        }
        let auto_reverse_on = auto_rev
            .then(|| {
                closing_date
                    .checked_add_days(1)
                    .map_err(|e| bad_input(e.to_string()))
            })
            .transpose()?;
        let snapshot = EliminationSnapshot {
            snapshot_id,
            prior_snapshot_reversal_id,
            target_org_id: target.org_id().clone(),
            book_scope: target.book_scope(),
            recon_bridge_code: target.recon_bridge_code(),
            closing_date,
            auto_reverse_on,
            payload_sha256_hex: jcs_sha256_hex(&lines).map_err(|e| bad_input(e.to_string()))?,
            lines,
        };
        if !snapshot.is_balanced() {
            return Err(bad_input("unbalanced snapshot"));
        }
        Ok(snapshot)
    }
}
