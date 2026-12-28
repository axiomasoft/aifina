//! Reconciled buffer headroom and optional commitment-lineage cockpit read.
use super::super::super::helpers::{invalid, scope};
use super::super::{ForecastTaxRules, authorized, completeness, inputs};
use crate::forecast::{
    CashGapForecastEngine, CashGapForecastQuery, OwnerLiquidity, commitment_lineage,
    free_cash_b0::FreeCashB0Calculator, owner_liquidity, owner_liquidity::liquidity,
};
use aifina_core::{BusinessDate, Money, ProblemDetails, TenantCtx};
use aifina_ports::DualDbSqlTx;

/// Optional commitment-lineage verification request paired with an independent opening balance.
pub struct LineageVerification<'a> {
    /// Budgeted or recurring commitments tracked in this organization.
    pub commitments: &'a [commitment_lineage::CommitmentRecord],
    /// Bank payment executions submitted against those commitments.
    pub facts: &'a [commitment_lineage::BankExecutionFact],
    /// Payment reversals/cancellations submitted against prior executions.
    pub reversals: &'a [commitment_lineage::ReversalFact],
    /// Independent bank opening balance prior to the synced executions (`expected_after = before - reduction`).
    pub opening_before_facts: Money,
    /// Last confirmed reconciliation date for fail-closed rollback reporting.
    pub last_confirmed_as_of_day: Option<BusinessDate>,
}

/// Reconciled treasury outlook uniting input completeness, opening breakdown, buffer headroom
/// and optional commitment lineage inside one authorized read transaction.
pub struct TreasuryBufferOutlook {
    /// Input completeness evaluated alongside the numeric balances.
    pub completeness: completeness::CompletenessReport,
    /// Verified opening restrictions, reserves and protective buffer headroom.
    pub buffer_summary: owner_liquidity::ReserveBufferSummary,
    /// Legacy `owner_liquidity` projection derived from the exact same forecast for rollback parity.
    pub legacy_liquidity: OwnerLiquidity,
    /// Optional reconciled commitment lineage when requested.
    pub lineage: Option<commitment_lineage::ReconciledCommitments>,
}

/// Load a reconciled buffer and completeness outlook through the standard treasury read path.
#[expect(
    clippy::too_many_arguments,
    reason = "explicit parameters keep authorization, completeness inputs, buffer and optional lineage distinct"
)]
pub async fn load_reserve_buffer(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    q: &CashGapForecastQuery,
    bank_ledger_account: &str,
    rules: &dyn ForecastTaxRules,
    can_import: bool,
    undated_outflow_ids: &[String],
    optional_checks: &[completeness::OptionalIntegrationCheck],
    buffer: Money,
    lineage: Option<LineageVerification<'_>>,
) -> Result<TreasuryBufferOutlook, ProblemDetails> {
    authorized(ctx)?;
    scope(db, ctx).await?;
    if buffer.currency != q.currency {
        return Err(invalid("Protective buffer currency mismatch"));
    }
    if buffer.minor < 0 {
        return Err(invalid("Protective buffer must be non-negative"));
    }
    let (live_inputs, completeness_report) = inputs::load_with_completeness(
        db,
        ctx,
        q,
        bank_ledger_account,
        rules,
        can_import,
        undated_outflow_ids,
        optional_checks,
    )
    .await?;
    if !completeness_report.confident_conclusion_allowed {
        let mut reasons: Vec<&'static str> = completeness_report
            .sources
            .iter()
            .chain(completeness_report.optional_integrations.iter())
            .filter(|e| {
                !matches!(
                    e.state,
                    completeness::SourceState::Confirmed
                        | completeness::SourceState::ConfirmedZero
                        | completeness::SourceState::NotConfigured
                )
            })
            .map(|e| e.reason_code)
            .collect();
        reasons.sort_unstable();
        reasons.dedup();
        return Err(ProblemDetails::from_code(
            "aifina.treasury.source_incomplete",
            format!(
                "Forecast inputs are incomplete (reasons: {}; action: {})",
                reasons.join(", "),
                completeness_report.recommended_action
            ),
        )
        .with_status(409));
    }
    let opening = FreeCashB0Calculator::breakdown(q, &live_inputs.accounts)?;
    let reconciled_lineage = if let Some(req) = lineage {
        if req.opening_before_facts.currency != q.currency {
            return Err(invalid("Lineage opening currency mismatch"));
        }
        let reconciled = commitment_lineage::reconcile_commitments_authorized(
            ctx,
            q.as_of_day,
            q.currency,
            req.commitments,
            req.facts,
            req.reversals,
            req.last_confirmed_as_of_day,
        )?;
        let _verified_outflows = reconciled.to_outflows()?;
        let expected_opening = i128::from(req.opening_before_facts.minor)
            - i128::from(reconciled.synced_opening_reduction.minor);
        if expected_opening != i128::from(opening.free_cash_b0.minor) {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.opening_lineage_mismatch",
                format!(
                    "Independent bank opening {} disagrees with expected opening {expected_opening} (before={}, reduction={})",
                    opening.free_cash_b0.minor,
                    req.opening_before_facts.minor,
                    reconciled.synced_opening_reduction.minor
                ),
            )
            .with_status(409));
        }
        Some(reconciled)
    } else {
        None
    };
    let forecast = CashGapForecastEngine::project(&ctx.org_id, q, &live_inputs)?;
    let buffer_summary =
        owner_liquidity::evaluate_buffer(q.as_of_day, &opening, &forecast, buffer)?;
    let (free_cash, tax_reserve_short) = liquidity(q.as_of_day, &forecast)?;
    let legacy_liquidity = OwnerLiquidity {
        as_of_day: q.as_of_day,
        currency: q.currency,
        free_cash,
        tax_reserve: forecast.ens_upcoming_reserve,
        tax_reserve_short,
        forecast_minimum: forecast.min_balance.p50,
        narrative_ru: forecast.narrative_summary_ru,
    };
    Ok(TreasuryBufferOutlook {
        completeness: completeness_report,
        buffer_summary,
        legacy_liquidity,
        lineage: reconciled_lineage,
    })
}
