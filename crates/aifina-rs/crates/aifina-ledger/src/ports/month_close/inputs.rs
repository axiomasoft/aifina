//! Resolve currency-tagged schedules into the minor units used by the close calculators.

use std::collections::BTreeMap;

use aifina_core::{CurrencyCode, MoneyError, ProblemDetails, WireMoney};

use super::MonthCloseStageData;
use crate::domain::month_close::inputs::*;
use crate::domain::month_close::month_close_err;

/// The command, persisted schedules and input fingerprint all use this schema. Optional
/// amounts omitted by the caller have zero effect in the organization's functional currency.
pub type MonthCloseInputs = MonthCloseStageData<WireMoney, Option<WireMoney>>;

impl MonthCloseInputs {
    /// Check every tagged amount before using its minor units in the close calculations.
    pub fn into_minor_units(
        self,
        currency: CurrencyCode,
    ) -> Result<MonthCloseStageData, ProblemDetails> {
        self.resolve(currency)
            .map_err(|e| month_close_err("aifina.ledger.currency_mismatch", e.to_string(), 422))
    }

    fn resolve(self, currency: CurrencyCode) -> Result<MonthCloseStageData, MoneyError> {
        let amount = |value: WireMoney| value.minor_in(currency);
        let optional =
            |value: Option<WireMoney>| value.map(amount).transpose().map(Option::unwrap_or_default);
        let amounts = |values: BTreeMap<String, WireMoney>| {
            values
                .into_iter()
                .map(|(key, value)| Ok((key, amount(value)?)))
                .collect::<Result<_, MoneyError>>()
        };
        if let Some(schedule) = &self.copilot {
            schedule.clone().resolve(currency)?;
        }
        let facts = self.precheck;
        let costs = self.cost_allocation;
        Ok(MonthCloseStageData {
            copilot: self.copilot,
            precheck: PrecheckFacts {
                negative_disallowed_balances: amounts(facts.negative_disallowed_balances)?,
                unclosed_ar_advances: amounts(facts.unclosed_ar_advances)?,
                unclosed_ap_advances: amounts(facts.unclosed_ap_advances)?,
                advance_vat_mismatches: amounts(facts.advance_vat_mismatches)?,
                trial_balance_imbalance_minor: optional(facts.trial_balance_imbalance_minor)?,
                missing_subkonto_lines: facts.missing_subkonto_lines,
                bank_51_gap_refs: facts.bank_51_gap_refs,
                subledger_debt: facts.subledger_debt,
                open_finbridge_quarantines: facts.open_finbridge_quarantines,
                open_transit_5701: facts.open_transit_5701,
                non_working_dates: facts.non_working_dates,
                missing_fx_quote_currencies: facts.missing_fx_quote_currencies,
                missing_object_schedules: facts.missing_object_schedules,
            },
            cost_allocation: CostAllocationSchedule {
                unsold_inventory_minor: optional(costs.unsold_inventory_minor)?,
                total_merchandise_base_minor: optional(costs.total_merchandise_base_minor)?,
                targets: costs
                    .targets
                    .into_iter()
                    .map(|t| {
                        Ok(CostAllocationTarget {
                            direct_20_bu_minor: optional(t.direct_20_bu_minor)?,
                            direct_20_nu_minor: optional(t.direct_20_nu_minor)?,
                            target_key: t.target_key,
                            revenue_weight: t.revenue_weight,
                            direct_labor_weight: t.direct_labor_weight,
                            direct_material_weight: t.direct_material_weight,
                            wip_retain_bps: t.wip_retain_bps,
                        })
                    })
                    .collect::<Result<_, MoneyError>>()?,
            },
            available_loss_carryforward_minor: optional(self.available_loss_carryforward_minor)?,
            fx_spot_targets: self.fx_spot_targets,
            default_direction_id: self.default_direction_id,
            default_article_id: self.default_article_id,
            assets: self
                .assets
                .into_iter()
                .map(|s| {
                    Ok::<_, MoneyError>(AssetScheduleInput {
                        bu_minor: amount(s.bu_minor)?,
                        nu_minor: amount(s.nu_minor)?,
                        object_id: s.object_id,
                        kind: s.kind,
                        schedule_present: s.schedule_present,
                    })
                })
                .collect::<Result<_, _>>()?,
            prepaids: self
                .prepaids
                .into_iter()
                .map(|s| {
                    Ok::<_, MoneyError>(PrepaidDeferredInput {
                        total_bu_minor: amount(s.total_bu_minor)?,
                        total_nu_minor: amount(s.total_nu_minor)?,
                        already_recognized_bu_minor: amount(s.already_recognized_bu_minor)?,
                        already_recognized_nu_minor: amount(s.already_recognized_nu_minor)?,
                        item_id: s.item_id,
                        kind: s.kind,
                        total_days: s.total_days,
                        elapsed_days_cumulative: s.elapsed_days_cumulative,
                    })
                })
                .collect::<Result<_, _>>()?,
            vacation_reserve: self
                .vacation_reserve
                .map(|s| {
                    Ok::<_, MoneyError>(VacationReserveInput {
                        target_bu_minor: amount(s.target_bu_minor)?,
                        target_nu_minor: amount(s.target_nu_minor)?,
                        current_bu_minor: amount(s.current_bu_minor)?,
                        current_nu_minor: amount(s.current_nu_minor)?,
                    })
                })
                .transpose()?,
            avco_true_up: self
                .avco_true_up
                .map(|s| {
                    Ok::<_, MoneyError>(AvcoTrueUpInput {
                        bu_delta_minor: amount(s.bu_delta_minor)?,
                        nu_delta_minor: amount(s.nu_delta_minor)?,
                    })
                })
                .transpose()?,
            doubtful_debts: self
                .doubtful_debts
                .into_iter()
                .map(|s| {
                    Ok::<_, MoneyError>(DoubtfulDebtInput {
                        overdue_ar_minor: amount(s.overdue_ar_minor)?,
                        counter_ap_minor: amount(s.counter_ap_minor)?,
                        current_bu_reserve_minor: amount(s.current_bu_reserve_minor)?,
                        current_nu_reserve_minor: amount(s.current_nu_reserve_minor)?,
                        party_id: s.party_id,
                        bu_rate: s.bu_rate,
                        nu_rate: s.nu_rate,
                    })
                })
                .collect::<Result<_, _>>()?,
            normative_expenses: self
                .normative_expenses
                .into_iter()
                .map(|s| {
                    Ok::<_, MoneyError>(NormativeExpenseInput {
                        ytd_actual_bu_minor: amount(s.ytd_actual_bu_minor)?,
                        ytd_base_minor: optional(s.ytd_base_minor)?,
                        already_admitted_nu_minor: optional(s.already_admitted_nu_minor)?,
                        period_booked_nu_minor: optional(s.period_booked_nu_minor)?,
                        norm_code: s.norm_code,
                    })
                })
                .collect::<Result<_, _>>()?,
            vat_170: self
                .vat_170
                .map(|s| {
                    Ok::<_, MoneyError>(Vat170Input {
                        taxable_only_vat_minor: amount(s.taxable_only_vat_minor)?,
                        exempt_only_vat_minor: amount(s.exempt_only_vat_minor)?,
                        mixed_pool_vat_minor: amount(s.mixed_pool_vat_minor)?,
                        taxable_revenue_minor: amount(s.taxable_revenue_minor)?,
                        exempt_revenue_minor: amount(s.exempt_revenue_minor)?,
                        direct_exempt_cost_minor: amount(s.direct_exempt_cost_minor)?,
                        allocated_ohr_exempt_minor: amount(s.allocated_ohr_exempt_minor)?,
                        total_aggregate_cost_minor: amount(s.total_aggregate_cost_minor)?,
                        zero_revenue_policy_basis: s.zero_revenue_policy_basis,
                        zero_cost_policy_basis: s.zero_cost_policy_basis,
                        monthly_revenues: s.monthly_revenues,
                        object_items: s.object_items,
                    })
                })
                .transpose()?,
            deferred_tax_objects: self
                .deferred_tax_objects
                .into_iter()
                .map(|s| {
                    Ok::<_, MoneyError>(DeferredTaxObjectInput {
                        carrying_bu_minor: amount(s.carrying_bu_minor)?,
                        carrying_nu_minor: amount(s.carrying_nu_minor)?,
                        opening_td_minor: amount(s.opening_td_minor)?,
                        pbu18_category: s.pbu18_category,
                        pbu18_origin: s.pbu18_origin,
                        object_kind: s.object_kind,
                        balance_nature: s.balance_nature,
                        object_ulid: s.object_ulid,
                        rate: s.rate,
                        prior_rate: s.prior_rate,
                        source_document_id: s.source_document_id,
                    })
                })
                .collect::<Result<_, _>>()?,
            opening_prior_deferred_balances: self
                .opening_prior_deferred_balances
                .into_iter()
                .map(|s| {
                    Ok::<_, MoneyError>(PriorDeferredTaxBalance {
                        opening_ona_09_minor: amount(s.opening_ona_09_minor)?,
                        opening_ono_77_minor: amount(s.opening_ono_77_minor)?,
                        pbu18_category: s.pbu18_category,
                        pbu18_origin: s.pbu18_origin,
                        rate: s.rate,
                    })
                })
                .collect::<Result<_, _>>()?,
        })
    }
}
