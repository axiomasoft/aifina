//! Shared helpers for prior-year Art. 54 evaluation and journal line construction.
use crate::{
    domain::{
        coa::{LegInput, LegSide},
        dimensions::{ExtraDimTypeCode, HotDimensionSlots},
        journal::{JournalLine, invalid},
        periods::{
            art54_profit_tax_barrier::{Art54ProfitTaxBarrier, TaxTreatment},
            late_document_router::CorrectionOrigin,
            statutory_policy::{AmendedTaxDeltaRecord, PinnedStatutoryPolicy},
        },
    },
    ports::periods::PeriodRoutingRepository,
};
use aifina_core::{
    BusinessDate, DocumentId, JournalEntryId, Money, PrefixedUlid, ProblemDetails, QtyMicro,
    apply_rational_rate,
};
use std::collections::BTreeMap;

/// Outcome of prior-year profit-tax barrier evaluation.
pub(super) struct PriorYearNuDecision {
    pub nu_minor: i64,
    pub tax_diff_code: Option<String>,
    pub pending_delta: Option<AmendedTaxDeltaRecord>,
    pub pack_sha256: String,
    pub rule_snapshot_hash: String,
}

/// Inputs for prior-year profit-tax barrier evaluation.
pub(super) struct PriorYearNuInput<'a> {
    pub policy: &'a PinnedStatutoryPolicy,
    pub doc_id: &'a DocumentId,
    pub source_line_no: u16,
    pub signed_net: Money,
    pub economic_date: BusinessDate,
    pub detected_date: BusinessDate,
    pub origin: CorrectionOrigin,
    pub restatement_year: Option<i16>,
    pub now_ms: i64,
}

/// Parameters for building a zero-quantity journal line.
pub(super) struct LineSpec<'a> {
    pub account_version_id: PrefixedUlid,
    pub side: LegSide,
    pub amount: Money,
    pub nu_amount: Money,
    pub hot_slots: HotDimensionSlots,
    pub dimension_set_id: Option<PrefixedUlid>,
    pub extra_dims: BTreeMap<ExtraDimTypeCode, PrefixedUlid>,
    pub pbu18_origin: &'a str,
    pub tax_diff_code: Option<String>,
}

/// Format calendar month key (`YYYY-MM`) from a civil date.
pub(super) fn month_key(date: BusinessDate) -> String {
    format!("{:04}-{:02}", date.inner().year(), date.inner().month())
}

/// Evaluate `Art54ProfitTaxBarrier` against persisted historical/current tax pack rates and bases.
pub(super) async fn evaluate_prior_year_nu<R: PeriodRoutingRepository>(
    repo: &mut R,
    input: PriorYearNuInput<'_>,
) -> Result<PriorYearNuDecision, ProblemDetails> {
    let econ_year = input.economic_date.inner().year();
    let curr_year = input.detected_date.inner().year();
    let err_rate = repo
        .resolve_tax_rate("PROFIT_TAX", input.economic_date)
        .await?;
    let curr_rate = repo
        .resolve_tax_rate("PROFIT_TAX", input.detected_date)
        .await?;
    let err_state = repo
        .load_fiscal_year_tax_state(econ_year, input.signed_net.currency)
        .await?;
    let curr_state = repo
        .load_fiscal_year_tax_state(curr_year, input.signed_net.currency)
        .await?;
    let barrier = Art54ProfitTaxBarrier {
        original_base: err_state.profit_base,
        current_base: curr_state.profit_base,
        original_rate: err_rate.rate,
        current_rate: curr_rate.rate,
        paid_on: err_state.paid_on,
        claim_years: input.policy.art54_claim_years,
        rounding: err_rate.rounding,
    };
    match barrier.evaluate_past_year_expense(
        input.signed_net,
        input.economic_date,
        input.detected_date,
    )? {
        TaxTreatment::CurrentExpense(nu) => Ok(PriorYearNuDecision {
            nu_minor: nu.minor,
            tax_diff_code: None,
            pending_delta: None,
            pack_sha256: curr_rate.pack_sha256,
            rule_snapshot_hash: curr_rate.rule_snapshot_hash,
        }),
        TaxTreatment::Amended { base, tax } => {
            let rate_increased = i128::from(curr_rate.rate.num()) * i128::from(err_rate.rate.den())
                > i128::from(err_rate.rate.num()) * i128::from(curr_rate.rate.den());
            let tax_diff_code = (input.origin == CorrectionOrigin::ProfitAndLoss
                && input.signed_net.minor > 0
                && rate_increased)
                .then(|| "PERM_ART54_PRIOR_YEAR_RATE".to_owned());
            let bps =
                apply_rational_rate(10_000, err_rate.rate, err_rate.rounding).map_err(invalid)?;
            let delta = AmendedTaxDeltaRecord {
                id: PrefixedUlid::generate("tax").map_err(invalid)?,
                source_document_id: input.doc_id.clone(),
                source_entry_id: JournalEntryId::generate(),
                source_line_no: input.source_line_no,
                err_fiscal_year: econ_year,
                detected_posting_period: month_key(input.detected_date),
                tax_code: "PROFIT_TAX".to_owned(),
                base_delta: base,
                err_year_rate: err_rate.rate,
                err_year_tax_rate_bps: bps,
                tax_delta: tax,
                retro_bfo_restatement_year: input.restatement_year,
                pack_sha256: err_rate.pack_sha256.clone(),
                rule_snapshot_hash: err_rate.rule_snapshot_hash.clone(),
                created_at_ms: input.now_ms,
            };
            Ok(PriorYearNuDecision {
                nu_minor: 0,
                tax_diff_code,
                pending_delta: Some(delta),
                pack_sha256: err_rate.pack_sha256,
                rule_snapshot_hash: err_rate.rule_snapshot_hash,
            })
        }
    }
}

/// Build a zero-quantity journal line with explicit origin and optional extra dimensions.
pub(super) fn build_line(spec: LineSpec<'_>) -> JournalLine {
    JournalLine {
        leg: LegInput {
            account_version_id: spec.account_version_id,
            side: spec.side,
            amount: spec.amount,
            base_amount: spec.amount,
            hot_slots: spec.hot_slots,
            extra_dims: spec.extra_dims,
        },
        nu_amount: spec.nu_amount,
        qty_micro: QtyMicro(0),
        dimension_set_id: spec.dimension_set_id,
        pbu18_origin: Some(spec.pbu18_origin.to_owned()),
        tax_diff_code: spec.tax_diff_code,
        tax_calculation_id: None,
    }
}
