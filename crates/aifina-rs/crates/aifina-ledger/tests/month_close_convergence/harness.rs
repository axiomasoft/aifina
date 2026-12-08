//! Independent journal accumulator exercising real `JournalEntry` postings and
//! `reverse_full_entry(..., StornoMode::RedNegative)` reversals for convergence property tests.

use std::collections::BTreeMap;

use aifina_core::{
    BusinessDate, CurrencyCode, Money, PrefixedUlid, QtyMicro, RationalRate, RoundingMode,
};
use aifina_ledger::domain::coa::{BookScope, FxRevalMode, LegInput, LegSide};
use aifina_ledger::domain::dimensions::HotDimensionSlots;
use aifina_ledger::domain::fx::{
    ExchangeQuote, FxPolicySnapshot, MultimodeFxValuation, TaxSystemKind,
};
use aifina_ledger::domain::journal::storno::{StornoMode, reverse_full_entry};
use aifina_ledger::domain::journal::{JournalEntry, JournalLine, JournalPair};
use aifina_ledger::domain::month_close::PlannedCloseEntry;
use aifina_ledger::domain::month_close::deferred_tax::{
    Pbu18BalanceService, Pbu18ReconciliationInput,
};
use aifina_ledger::domain::month_close::inputs::{
    BalanceNature, CostAllocationTarget, CostClosingInput, CostPoolDiffBucket,
    DeferredTaxObjectInput, Pbu18Origin,
};
use aifina_ledger::domain::month_close::stages_ops::{
    plan_stage_5_6_cost_closing, plan_stage_7_financial_result,
};
use aifina_ledger::domain::month_close::stages_tax::plan_stage_8_current_tax;
use aifina_ledger::domain::periods::statutory_policy::{
    MonthCloseAccountRoles, PinnedMonthClosePolicy,
};

pub(super) fn test_policy() -> PinnedMonthClosePolicy {
    let r = |n, d| RationalRate::new(n, d).unwrap_or_else(|_| unreachable!());
    let roles = MonthCloseAccountRoles::from_pairs(&[
        ("fa_depreciation", "02.01"),
        ("intangible_amort", "05.01"),
        ("lease_interest", "76.07.5"),
        ("prepaid_expense", "97.21"),
        ("deferred_revenue", "98.01"),
        ("vacation_reserve", "96.01"),
        ("inventory", "41.01"),
        ("doubtful_debt", "63.01"),
        ("service_pool", "29.01"),
        ("auxiliary_pool", "23.01"),
        ("manufacturing_overhead", "25.01"),
        ("main_production", "20.01"),
        ("admin_overhead", "26"),
        ("selling_expense", "44.01"),
        ("revenue", "90.01.1"),
        ("cogs", "90.02.1"),
        ("selling_close", "90.07.1"),
        ("admin_close", "90.08.1"),
        ("sales_pnl_hub", "90.09"),
        ("other_income", "91.01"),
        ("other_expense", "91.02"),
        ("other_pnl_hub", "91.09"),
        ("profit_summary", "99.01.1"),
        ("special_regime_pnl", "99.01.2"),
        ("current_tax_expense", "99.02.Т"),
        ("deferred_tax_pnl", "99.02.О"),
        ("year_reformation_hub", "99.09"),
        ("profit_tax_payable", "68.04.1"),
        ("special_tax_payable", "68.12"),
        ("vat_payable", "68.02"),
        ("vat_input_pool", "19.04"),
        ("deferred_tax_asset", "09"),
        ("deferred_tax_liability", "77"),
        ("deferred_tax_oci", "83.09"),
        ("retained_earnings", "84.01"),
        ("uncovered_loss", "84.02"),
        ("cash_in_transit", "57.01"),
        ("tax_norm_clearing", "76.02"),
    ]);
    PinnedMonthClosePolicy {
        force_period_cost_from: BusinessDate::parse("2026-01-01")
            .unwrap_or_else(|_| unreachable!()),
        direct_costing_enabled: true,
        transit_max_business_days: 3,
        vat_barrier_threshold: r(5, 100),
        loss_carryforward_cap: r(50, 100),
        profit_tax_fb_rate: r(8, 100),
        profit_tax_rb_rate: r(17, 100),
        normative_fot_cap_rate: r(4, 100),
        normative_rev_cap_rate: r(1, 100),
        rounding: RoundingMode::HalfUp,
        special_tax_regime: false,
        vat_5pct_rule_enabled: true,
        vat_os_monthly_proportion: true,
        pack_sha256: "a".repeat(64),
        rule_snapshot_hash: "b".repeat(64),
        roles,
    }
}

pub(super) fn test_fx_policy() -> FxPolicySnapshot {
    FxPolicySnapshot {
        tax_system: TaxSystemKind::Osno,
        tax_deferral_on_monetary_reval: true,
        tax_deferral_end_date: Some(
            BusinessDate::parse("2029-12-31").unwrap_or_else(|_| unreachable!()),
        ),
        usn_fx_spread_expense_allowed: false,
        mgmt_reval_enabled: true,
        fx_gain_account_code: "91.01".into(),
        fx_loss_account_code: "91.02".into(),
        oci_equity_account_code: "83.01".into(),
        fx_transit_account_code: "52.тр".into(),
        mgmt_fx_gain_account_code: "M.REV".into(),
        mgmt_fx_loss_account_code: "M.FIN_EXP".into(),
        mgmt_fx_transit_account_code: "M.CASH".into(),
        pack_sha256: "a".repeat(64),
        rule_snapshot_hash: "b".repeat(64),
    }
}

pub(super) struct LedgerHarness {
    id_by_code: BTreeMap<String, PrefixedUlid>,
    code_by_id: BTreeMap<PrefixedUlid, String>,
    entries: Vec<(Option<u32>, JournalEntry)>,
    pub(super) fx_open_items: Vec<(String, i64, i64, i64)>,
    fx_run_deltas: BTreeMap<u32, Vec<(usize, i64, i64)>>,
}

impl LedgerHarness {
    pub(super) fn new(fx_items: Vec<(String, i64, i64, i64)>) -> Self {
        let codes = [
            "09", "20.01", "25.01", "26", "60.01", "62.01", "68.04.1", "77", "90.01.1", "90.02.1",
            "90.08.1", "90.09", "91.01", "91.02", "91.09", "99.01.1", "99.02.Т", "99.02.О",
        ];
        let (mut id_by_code, mut code_by_id) = (BTreeMap::new(), BTreeMap::new());
        for (i, c) in codes.into_iter().enumerate() {
            let u =
                PrefixedUlid::parse(&format!("acv_01J{i:023}")).unwrap_or_else(|_| unreachable!());
            id_by_code.insert(c.to_owned(), u.clone());
            code_by_id.insert(u, c.to_owned());
        }
        Self {
            id_by_code,
            code_by_id,
            entries: Vec::new(),
            fx_open_items: fx_items,
            fx_run_deltas: BTreeMap::new(),
        }
    }

    pub(super) fn post(
        &mut self,
        rid: Option<u32>,
        dr: &str,
        cr: &str,
        bu: i64,
        nu: i64,
        tdc: Option<&str>,
    ) -> Result<(), String> {
        if bu == 0 && nu == 0 {
            return Ok(());
        }
        let bm = Money::new(bu, CurrencyCode::RUB).map_err(|e| e.to_string())?;
        let nm = Money::new(nu, CurrencyCode::RUB).map_err(|e| e.to_string())?;
        let mk = |code: &str, side: LegSide| JournalLine {
            leg: LegInput {
                account_version_id: self.id_by_code[code].clone(),
                side,
                amount: bm,
                base_amount: bm,
                hot_slots: HotDimensionSlots::default(),
                extra_dims: BTreeMap::new(),
            },
            nu_amount: nm,
            qty_micro: QtyMicro(0),
            dimension_set_id: None,
            pbu18_origin: tdc.map(|_| "pnl_99".to_owned()),
            tax_diff_code: tdc.map(str::to_owned),
            tax_calculation_id: None,
        };
        let je = JournalEntry {
            book_code: BookScope::Rsbu,
            occurred_on: None,
            lines: vec![mk(dr, LegSide::Debit), mk(cr, LegSide::Credit)],
            pairs: vec![JournalPair {
                debit_line_no: 1,
                credit_line_no: 2,
                base_amount: bm,
                nu_amount: nm,
            }],
        };
        self.entries.push((rid, je));
        Ok(())
    }

    fn post_planned(&mut self, rid: u32, planned: &[PlannedCloseEntry]) -> Result<(), String> {
        for p in planned {
            self.post(
                Some(rid),
                &p.debit_account_code,
                &p.credit_account_code,
                p.base_minor,
                p.nu_minor,
                p.tax_diff_code.as_deref(),
            )?;
        }
        Ok(())
    }

    pub(super) fn net_balances(&self) -> BTreeMap<String, (i64, i64)> {
        let mut out: BTreeMap<String, (i64, i64)> = BTreeMap::new();
        for (_, e) in &self.entries {
            for l in &e.lines {
                let s = out
                    .entry(self.code_by_id[&l.leg.account_version_id].clone())
                    .or_default();
                let sign = if l.leg.side == LegSide::Credit { 1 } else { -1 };
                s.0 += sign * l.leg.base_amount.minor;
                s.1 += sign * l.nu_amount.minor;
            }
        }
        out.retain(|_, v| *v != (0, 0));
        out
    }

    fn live_perm_diff(&self) -> i64 {
        let mut perm = 0i64;
        for (_, e) in &self.entries {
            for l in &e.lines {
                let c = &self.code_by_id[&l.leg.account_version_id];
                if (c.starts_with("90.") || c.starts_with("91."))
                    && c != "90.09"
                    && c != "91.09"
                    && l.tax_diff_code
                        .as_deref()
                        .is_some_and(|t| t.starts_with("PERM_"))
                {
                    let sign = if l.leg.side == LegSide::Credit { 1 } else { -1 };
                    perm += sign * (l.nu_amount.minor - l.leg.base_amount.minor);
                }
            }
        }
        perm
    }

    pub(super) fn reverse_run(&mut self, rid: u32, omit_last: bool) -> Result<(), String> {
        let origs: Vec<JournalEntry> = self
            .entries
            .iter()
            .filter(|(r, _)| *r == Some(rid))
            .map(|(_, e)| e.clone())
            .collect();
        let n = if omit_last && !origs.is_empty() {
            origs.len() - 1
        } else {
            origs.len()
        };
        for o in &origs[..n] {
            self.entries.push((
                None,
                reverse_full_entry(o, StornoMode::RedNegative).map_err(|e| e.detail)?,
            ));
        }
        if let Some(deltas) = self.fx_run_deltas.remove(&rid) {
            for (i, dbu, dnu) in deltas {
                self.fx_open_items[i].2 -= dbu;
                self.fx_open_items[i].3 -= dnu;
            }
        }
        Ok(())
    }

    pub(super) fn execute_close(
        &mut self,
        rid: u32,
        q: &ExchangeQuote,
        d: BusinessDate,
        pol: &PinnedMonthClosePolicy,
        fx_pol: &FxPolicySnapshot,
        tgts: &[CostAllocationTarget],
    ) -> Result<(i64, i64, i64), String> {
        let mut fx_deltas = Vec::new();
        for i in 0..self.fx_open_items.len() {
            let (_, usd, bu, nu) = self.fx_open_items[i];
            let plan = MultimodeFxValuation::evaluate_period_end(
                BookScope::Rsbu,
                FxRevalMode::MonetaryDeferredTax,
                Money::new(usd, CurrencyCode::USD).map_err(|e| e.to_string())?,
                bu,
                nu,
                q,
                d,
                fx_pol,
                None,
                false,
                RoundingMode::HalfUp,
            )
            .map_err(|e| e.detail)?;
            let (dbu, dnu) = (plan.new_bu_base_minor - bu, plan.new_nu_base_minor - nu);
            if dbu > 0 {
                self.post(Some(rid), "62.01", "91.01", dbu, 0, Some("TEMP_FX_363FZ"))?;
            } else if dbu < 0 {
                self.post(
                    Some(rid),
                    "91.02",
                    "62.01",
                    dbu.abs(),
                    0,
                    Some("TEMP_FX_363FZ"),
                )?;
            }
            self.fx_open_items[i].2 = plan.new_bu_base_minor;
            self.fx_open_items[i].3 = plan.new_nu_base_minor;
            fx_deltas.push((i, dbu, dnu));
        }
        self.fx_run_deltas.insert(rid, fx_deltas);

        let b = self.net_balances();
        let dr = |c: &str| {
            let (x, y) = b.get(c).copied().unwrap_or((0, 0));
            (-x, -y)
        };
        let ((p25b, p25n), (p26b, p26n)) = (dr("25.01"), dr("26"));
        let c_in = CostClosingInput {
            overhead_25_bu_minor: p25b,
            overhead_25_nu_minor: p25n,
            admin_26_bu_minor: p26b,
            admin_26_nu_minor: p26n,
            admin_26_diff_buckets: (p26b != 0 || p26n != 0)
                .then(|| CostPoolDiffBucket {
                    tax_diff_code: (p26b != p26n).then(|| "PERM_ART270_NONDED".into()),
                    bu_minor: p26b,
                    nu_minor: p26n,
                })
                .into_iter()
                .collect(),
            targets: tgts.to_vec(),
            ..CostClosingInput::default()
        };
        let cp = plan_stage_5_6_cost_closing(&c_in, 0, 0, d, pol, CurrencyCode::RUB)
            .map_err(|e| e.detail)?;
        self.post_planned(rid, &cp.entries)?;

        let b2 = self.net_balances();
        let sum = |p: &str| {
            b2.iter()
                .filter(|(k, _)| k.starts_with(p))
                .fold((0, 0), |a, (_, (x, y))| (a.0 + x, a.1 + y))
        };
        let ((s_bu, s_nu), (o_bu, o_nu)) = (sum("90."), sum("91."));
        let s7 =
            plan_stage_7_financial_result(s_bu, s_nu, o_bu, o_nu, &pol.roles, CurrencyCode::RUB)
                .map_err(|e| e.detail)?;
        self.post_planned(rid, &s7)?;

        let (ebt_bu, ebt_nu) = (s_bu + o_bu, s_nu + o_nu);
        let s8 = plan_stage_8_current_tax(0, ebt_nu, 0, 0, pol, CurrencyCode::RUB)
            .map_err(|e| e.detail)?;
        self.post_planned(rid, &s8.entries)?;

        let rate = RationalRate::new(25, 100).map_err(|e| e.to_string())?;
        let mut objs: Vec<DeferredTaxObjectInput> = self
            .fx_open_items
            .iter()
            .map(|(u, _, bu, nu)| DeferredTaxObjectInput {
                pbu18_category: "FX_DEFERRED_363FZ".into(),
                pbu18_origin: Pbu18Origin::Pnl99,
                object_kind: "OPEN_ITEM_FX".into(),
                balance_nature: BalanceNature::Asset,
                object_ulid: PrefixedUlid::parse(u).unwrap_or_else(|_| unreachable!()),
                carrying_bu_minor: *bu,
                carrying_nu_minor: *nu,
                opening_td_minor: 0,
                rate,
                prior_rate: None,
                source_document_id: None,
            })
            .collect();
        if ebt_nu < 0 {
            objs.push(DeferredTaxObjectInput {
                pbu18_category: "TAX_LOSS_CARRYFORWARD".into(),
                pbu18_origin: Pbu18Origin::Pnl99,
                object_kind: "LOSS_LOT_283".into(),
                balance_nature: BalanceNature::Liability,
                object_ulid: PrefixedUlid::parse("tax_01J00000000000000000000001")
                    .unwrap_or_else(|_| unreachable!()),
                carrying_bu_minor: -ebt_nu,
                carrying_nu_minor: 0,
                opening_td_minor: 0,
                rate,
                prior_rate: None,
                source_document_id: None,
            });
        }
        let dt = Pbu18BalanceService::compute(
            &objs,
            &[],
            Pbu18ReconciliationInput {
                ebt_bu_minor: ebt_bu,
                perm_diff_signed_minor: self.live_perm_diff(),
                unclassified_bu_nu_pnl_diff_minor: 0,
                current_tax_6804_minor: s8.period_current_tax_minor,
                prior_period_tax_pnl99_minor: 0,
                stage8_rounded_terms_k: s8.rounded_terms_k,
            },
            pol,
            CurrencyCode::RUB,
        )
        .map_err(|e| e.detail)?;
        self.post_planned(rid, &dt.entries)?;
        Ok((
            s8.period_fb_minor,
            s8.period_rb_minor,
            dt.identity_residual_minor,
        ))
    }
}
