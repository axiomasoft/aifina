//! Stage 9 (`Pbu18BalanceService`): 3-channel balance-sheet deferred tax (Order No. 121n),
//! `balance_nature` sign law, aggregate-first Hamilton allocation, and non-tautological §20 check.

use aifina_core::{
    CurrencyCode, Money, MoneyAllocation, PrefixedUlid, ProblemDetails, RationalRate,
    apply_rational_rate,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use super::inputs::{BalanceNature, DeferredTaxObjectInput, Pbu18Origin, PriorDeferredTaxBalance};
use super::stages_tax::combine_rates;
use super::{CloseStage, PlannedCloseEntry, abs_minor, month_close_err, sub_minor, sum_minor};
use crate::domain::periods::statutory_policy::PinnedMonthClosePolicy;

/// Per-object WORM snapshot (`tax_deferred_item_snap`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeferredTaxItemSnap {
    /// PBU 18 category.
    pub pbu18_category: String,
    /// Recognition channel.
    pub pbu18_origin: Pbu18Origin,
    /// Rate numerator.
    pub profit_tax_rate_num: i64,
    /// Rate denominator.
    pub profit_tax_rate_den: i64,
    /// Object kind.
    pub object_kind: String,
    /// Balance nature.
    pub balance_nature: BalanceNature,
    /// Underlying object ULID.
    pub object_ulid: PrefixedUlid,
    /// BU carrying value.
    pub carrying_bu_minor: i64,
    /// NU carrying value.
    pub carrying_nu_minor: i64,
    /// Opening TD.
    pub opening_td_minor: i64,
    /// Originated TD.
    pub originated_td_minor: i64,
    /// Settled TD.
    pub settled_td_minor: i64,
    /// Closing TD.
    pub closing_td_minor: i64,
    /// Allocated signed deferred tax (`>0` DTL 77, `<0` DTA 09).
    pub deferred_tax_minor: i64,
    /// Optional source document ULID.
    pub source_document_id: Option<PrefixedUlid>,
}

/// Category summary WORM snapshot (`tax_deferred_balance_snap`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeferredTaxBalanceSnap {
    /// PBU 18 category.
    pub pbu18_category: String,
    /// Recognition channel.
    pub pbu18_origin: Pbu18Origin,
    /// Sum BU carrying value.
    pub carrying_bu_minor: i64,
    /// Sum NU carrying value.
    pub carrying_nu_minor: i64,
    /// Sum of taxable (`>0`) TDs.
    pub taxable_td_sum_minor: i64,
    /// Sum of absolute deductible (`<0`) TDs.
    pub deductible_td_sum_minor: i64,
    /// Rate numerator.
    pub profit_tax_rate_num: i64,
    /// Rate denominator.
    pub profit_tax_rate_den: i64,
    /// Target closing `09`.
    pub target_ona_09_minor: i64,
    /// Target closing `77`.
    pub target_ono_77_minor: i64,
    /// Delta `09` (`target - opening`).
    pub delta_ona_09_minor: i64,
    /// Delta `77` (`target - opening`).
    pub delta_ono_77_minor: i64,
    /// Rate-change remeasurement of opening `09`/`77`.
    pub rate_change_remeasure_minor: i64,
}

impl DeferredTaxBalanceSnap {
    fn empty(cat: &str, orig: Pbu18Origin, rate: RationalRate) -> Self {
        Self {
            pbu18_category: cat.to_owned(),
            pbu18_origin: orig,
            carrying_bu_minor: 0,
            carrying_nu_minor: 0,
            taxable_td_sum_minor: 0,
            deductible_td_sum_minor: 0,
            profit_tax_rate_num: rate.num(),
            profit_tax_rate_den: rate.den(),
            target_ona_09_minor: 0,
            target_ono_77_minor: 0,
            delta_ona_09_minor: 0,
            delta_ono_77_minor: 0,
            rate_change_remeasure_minor: 0,
        }
    }
}

/// Inputs for non-tautological PBU 18 §20 identity check on `pnl_99`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pbu18ReconciliationInput {
    /// Accounting profit before tax (`EBT_BU`).
    pub ebt_bu_minor: i64,
    /// Signed sum of journal `PERM_*` differences.
    pub perm_diff_signed_minor: i64,
    /// Unclassified BU/NU P&L diff (must be `0`).
    pub unclassified_bu_nu_pnl_diff_minor: i64,
    /// Current profit tax posted on `pnl_99`.
    pub current_tax_6804_minor: i64,
    /// Prior-period tax adjustment on `pnl_99`.
    pub prior_period_tax_pnl99_minor: i64,
    /// Rounded terms `k` from Stage 8 (`0` or `1`).
    pub stage8_rounded_terms_k: i32,
}

/// A category/channel/rate snapshot and the 09 and 77 movements that substantiate it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeferredTaxBalancePlan {
    /// Category closing balance and its deltas.
    pub snapshot: DeferredTaxBalanceSnap,
    /// Correspondences to seal in a single journal entry for this snapshot.
    pub movements: Vec<PlannedCloseEntry>,
}

/// Verified Stage 9 outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeferredTaxPlan {
    /// Per-object snapshots.
    pub items: Vec<DeferredTaxItemSnap>,
    /// Category balance summaries.
    pub balances: Vec<DeferredTaxBalancePlan>,
    /// Total independently rounded terms `k`.
    pub rounded_terms_count: i32,
    /// Signed §20 residual (`theoretical - actual`).
    pub identity_residual_minor: i64,
    /// Theoretical tax `(EBT_BU + Perm) * rate`.
    pub theoretical_tax_minor: i64,
    /// Actual P&L tax expense (channel `pnl_99` only).
    pub actual_pnl_tax_expense_minor: i64,
    /// Net P&L deferred tax (`delta_77 - delta_09` on `pnl_99`).
    pub net_pnl_deferred_tax_minor: i64,
    /// Net OCI deferred tax on `83.09`.
    pub net_oci_deferred_tax_minor: i64,
    /// Net equity deferred tax on `84.01`/`84.02`.
    pub net_equity_deferred_tax_minor: i64,
}

/// Pure 3-channel balance-sheet PBU 18/02 calculator (`Order No. 121n`).
pub struct Pbu18BalanceService;

impl Pbu18BalanceService {
    /// Computes per-object snapshots, category summaries, 3-channel entries, and §20 reconciliation.
    pub fn compute(
        objects: &[DeferredTaxObjectInput],
        prior: &[PriorDeferredTaxBalance],
        recon: Pbu18ReconciliationInput,
        pol: &PinnedMonthClosePolicy,
        cur: CurrencyCode,
    ) -> Result<DeferredTaxPlan, ProblemDetails> {
        let ovf = |e: &str| month_close_err("aifina.ledger.overflow", e, 422);
        if recon.unclassified_bu_nu_pnl_diff_minor != 0 {
            let msg = format!(
                "ERR_UNCLASSIFIED_BU_NU_DIFF: {}",
                recon.unclassified_bu_nu_pnl_diff_minor
            );
            return Err(month_close_err(
                "aifina.ledger.unclassified_bu_nu_diff",
                msg,
                422,
            ));
        }

        let mut prep = Vec::with_capacity(objects.len());
        let mut groups: BTreeMap<(Pbu18Origin, i64, i64, bool), Vec<usize>> = BTreeMap::new();
        for (i, o) in objects.iter().enumerate() {
            let td = o
                .balance_nature
                .signed_td(o.carrying_bu_minor, o.carrying_nu_minor)
                .ok_or_else(|| ovf("TD"))?;
            let d = td
                .checked_sub(o.opening_td_minor)
                .ok_or_else(|| ovf("TD delta"))?;
            if td != 0 {
                groups
                    .entry((o.pbu18_origin, o.rate.num(), o.rate.den(), td > 0))
                    .or_default()
                    .push(i);
            }
            prep.push((o, td, d.max(0), abs_minor(d.min(0))?));
        }

        let mut item_tax = vec![0i64; prep.len()];
        let mut pnl_k = 0i32;
        for ((orig, rn, rd, is_dtl), idxs) in groups {
            let rate = RationalRate::new(rn, rd).map_err(|e| ovf(&e.to_string()))?;
            let sum_abs: i128 = idxs.iter().map(|&i| i128::from(prep[i].1).abs()).sum();
            let sum_i64 = i64::try_from(sum_abs).map_err(|_| ovf("TD sum"))?;
            let tgt = apply_rational_rate(sum_i64, rate, pol.rounding)
                .map_err(|e| ovf(&e.to_string()))?;
            if orig == Pbu18Origin::Pnl99 && tgt > 0 {
                pnl_k += 1;
            }
            let keys: Vec<_> = idxs
                .iter()
                .map(|&i| format!("{}:{}:{i}", prep[i].0.object_kind, prep[i].0.object_ulid))
                .collect();
            let w: Vec<_> = idxs
                .iter()
                .enumerate()
                .map(|(p, &i)| (keys[p].as_str(), i128::from(prep[i].1).abs()))
                .collect();
            let m = Money::new(tgt, cur).map_err(|e| ovf(&e.to_string()))?;
            let al = MoneyAllocation::allocate_keyed(m, &w).map_err(|e| ovf(&e.to_string()))?;
            for (p, &i) in idxs.iter().enumerate() {
                let s = al[&keys[p]].minor;
                item_tax[i] = if is_dtl { s } else { -s };
            }
        }

        type CatKey = (String, Pbu18Origin, i64, i64);
        let mut cats: BTreeMap<CatKey, DeferredTaxBalanceSnap> = BTreeMap::new();
        let mut pmap: BTreeMap<CatKey, (i64, i64)> = BTreeMap::new();
        for pb in prior {
            let k = (
                pb.pbu18_category.clone(),
                pb.pbu18_origin,
                pb.rate.num(),
                pb.rate.den(),
            );
            let e = pmap.entry(k.clone()).or_insert((0, 0));
            e.0 = sum_minor([e.0, pb.opening_ona_09_minor])?;
            e.1 = sum_minor([e.1, pb.opening_ono_77_minor])?;
            cats.entry(k).or_insert_with(|| {
                DeferredTaxBalanceSnap::empty(&pb.pbu18_category, pb.pbu18_origin, pb.rate)
            });
        }

        let mut items = Vec::with_capacity(prep.len());
        for (i, (o, td, orig_td, set_td)) in prep.into_iter().enumerate() {
            let sh = item_tax[i];
            items.push(DeferredTaxItemSnap {
                pbu18_category: o.pbu18_category.clone(),
                pbu18_origin: o.pbu18_origin,
                profit_tax_rate_num: o.rate.num(),
                profit_tax_rate_den: o.rate.den(),
                object_kind: o.object_kind.clone(),
                balance_nature: o.balance_nature,
                object_ulid: o.object_ulid.clone(),
                carrying_bu_minor: o.carrying_bu_minor,
                carrying_nu_minor: o.carrying_nu_minor,
                opening_td_minor: o.opening_td_minor,
                originated_td_minor: orig_td,
                settled_td_minor: set_td,
                closing_td_minor: td,
                deferred_tax_minor: sh,
                source_document_id: o.source_document_id.clone(),
            });
            let k = (
                o.pbu18_category.clone(),
                o.pbu18_origin,
                o.rate.num(),
                o.rate.den(),
            );
            let s = cats.entry(k).or_insert_with(|| {
                DeferredTaxBalanceSnap::empty(&o.pbu18_category, o.pbu18_origin, o.rate)
            });
            s.carrying_bu_minor = sum_minor([s.carrying_bu_minor, o.carrying_bu_minor])?;
            s.carrying_nu_minor = sum_minor([s.carrying_nu_minor, o.carrying_nu_minor])?;
            if td > 0 {
                s.taxable_td_sum_minor = sum_minor([s.taxable_td_sum_minor, td])?;
                s.target_ono_77_minor = sum_minor([s.target_ono_77_minor, sh])?;
            } else if td < 0 {
                s.deductible_td_sum_minor = sum_minor([s.deductible_td_sum_minor, abs_minor(td)?])?;
                s.target_ona_09_minor = sum_minor([s.target_ona_09_minor, abs_minor(sh)?])?;
            }
            if let Some(pr) = o.prior_rate
                && pr != o.rate
                && o.opening_td_minor != 0
            {
                let opening = abs_minor(o.opening_td_minor)?;
                let ot = apply_rational_rate(opening, pr, pol.rounding)
                    .map_err(|e| ovf(&e.to_string()))?;
                let nt = apply_rational_rate(opening, o.rate, pol.rounding)
                    .map_err(|e| ovf(&e.to_string()))?;
                let change = if o.opening_td_minor > 0 {
                    sub_minor(nt, ot)?
                } else {
                    sub_minor(ot, nt)?
                };
                s.rate_change_remeasure_minor = sum_minor([s.rate_change_remeasure_minor, change])?;
            }
        }

        let mut balances = Vec::with_capacity(cats.len());
        let (mut net_pnl, mut net_oci, mut net_eq, mut rem_pnl) = (0i64, 0i64, 0i64, 0i64);
        let (c_pnl, c_oci, c_ret, c_loss, c09, c77) = (
            pol.roles.code("deferred_tax_pnl")?,
            pol.roles.code("deferred_tax_oci")?,
            pol.roles.code("retained_earnings")?,
            pol.roles.code("uncovered_loss")?,
            pol.roles.code("deferred_tax_asset")?,
            pol.roles.code("deferred_tax_liability")?,
        );
        for (k, mut s) in cats {
            let (o09, o77) = pmap.get(&k).copied().unwrap_or((0, 0));
            s.delta_ona_09_minor = sub_minor(s.target_ona_09_minor, o09)?;
            s.delta_ono_77_minor = sub_minor(s.target_ono_77_minor, o77)?;
            let ch = |dr: bool| match s.pbu18_origin {
                Pbu18Origin::Pnl99 => c_pnl,
                Pbu18Origin::Oci83 => c_oci,
                Pbu18Origin::Equity84 => {
                    if dr {
                        c_loss
                    } else {
                        c_ret
                    }
                }
            };
            let td = if s.rate_change_remeasure_minor != 0 {
                "RATE_CHANGE_REMEASURE"
            } else {
                "TEMP_CARRYING_DIFF"
            };
            let os = s.pbu18_origin.as_str();
            let mut movements = Vec::new();
            for (delta, increase, release) in [
                (s.delta_ona_09_minor, (c09, ch(false)), (ch(true), c09)),
                (s.delta_ono_77_minor, (ch(true), c77), (c77, ch(false))),
            ] {
                if delta == 0 {
                    continue;
                }
                let (dr, cr) = if delta > 0 { increase } else { release };
                let description = format!(
                    "Stage9 {} {} {}/{}",
                    s.pbu18_category, os, s.profit_tax_rate_num, s.profit_tax_rate_den
                );
                movements.push(
                    PlannedCloseEntry::new(
                        CloseStage::Stage9DeferredTax,
                        dr,
                        cr,
                        abs_minor(delta)?,
                        0,
                        cur,
                        None,
                        description,
                    )
                    .with_tax(Some(os), Some(td)),
                );
            }
            let net = sub_minor(s.delta_ono_77_minor, s.delta_ona_09_minor)?;
            match s.pbu18_origin {
                Pbu18Origin::Pnl99 => {
                    net_pnl = sum_minor([net_pnl, net])?;
                    rem_pnl = sum_minor([rem_pnl, s.rate_change_remeasure_minor])?;
                }
                Pbu18Origin::Oci83 => net_oci = sum_minor([net_oci, net])?,
                Pbu18Origin::Equity84 => net_eq = sum_minor([net_eq, net])?,
            }
            balances.push(DeferredTaxBalancePlan {
                snapshot: s,
                movements,
            });
        }

        let rate = combine_rates(pol.profit_tax_fb_rate, pol.profit_tax_rb_rate)?;
        let ep = recon
            .ebt_bu_minor
            .checked_add(recon.perm_diff_signed_minor)
            .ok_or_else(|| ovf("ebt+perm"))?;
        let theo = if ep == 0 || rate.num() == 0 {
            0
        } else {
            let t = apply_rational_rate(abs_minor(ep)?, rate, pol.rounding)
                .map_err(|e| ovf(&e.to_string()))?;
            if ep < 0 { sub_minor(0, t)? } else { t }
        };
        let k = i32::from(ep != 0 && rate.num() > 0) + recon.stage8_rounded_terms_k + pnl_k;
        let act = i64::try_from(
            i128::from(recon.current_tax_6804_minor) + i128::from(net_pnl)
                - i128::from(rem_pnl)
                - i128::from(recon.prior_period_tax_pnl99_minor),
        )
        .map_err(|_| ovf("actual P&L tax expense"))?;
        let res = sub_minor(theo, act)?;
        if i128::from(res).abs() > i128::from((i64::from(k) + 1) / 2) {
            let msg = format!("ERR_PBU18_RECONCILIATION_MISMATCH: |{res}| > ceil({k}/2)");
            return Err(month_close_err(
                "aifina.ledger.pbu18_reconciliation_mismatch",
                msg,
                422,
            ));
        }
        Ok(DeferredTaxPlan {
            items,
            balances,
            rounded_terms_count: k,
            identity_residual_minor: res,
            theoretical_tax_minor: theo,
            actual_pnl_tax_expense_minor: act,
            net_pnl_deferred_tax_minor: net_pnl,
            net_oci_deferred_tax_minor: net_oci,
            net_equity_deferred_tax_minor: net_eq,
        })
    }
}
