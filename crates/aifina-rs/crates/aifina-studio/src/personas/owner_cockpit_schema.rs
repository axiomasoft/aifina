//! Financial overview projected from one organization's point-in-time treasury snapshot.
use super::{AxfBinding, page};
use crate::axf_compiler::{AxfCompiler, CompiledShell, ShellCommand, ShellPersona, invalid};
use aifina_core::{
    ActorKind, BusinessDate, OrgId, PaymentId, ProblemDetails, TenantCtx, WireMoney,
};
use aifina_ports::{CommandEnvelope, HumanActorProof};
use aifina_treasury::forecast::{CashGapForecastEngine, CashGapForecastQuery, ForecastInputs};
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeMap;

/// Neutral operations and actionable financial exceptions.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AxIntent {
    /// Normal operation including scheduled ENP.
    Neutral,
    /// An actual shortfall, loss, delinquency or accounting exception.
    Danger,
}

impl AxIntent {
    fn from_exception(exception: bool) -> Self {
        if exception {
            Self::Danger
        } else {
            Self::Neutral
        }
    }
}

/// Server-authored narrative displayed above the signal strip.
#[derive(Debug, Serialize)]
pub struct AxfNarrativeData {
    /// Forecast summary for the selected horizon.
    pub text: String,
    /// Accounting exceptions can require attention independently of the cash forecast.
    pub intent: AxIntent,
}

/// One monetary signal, including its comparable measure and optional recurring dates.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AxfSignalData {
    /// Current reporting amount.
    pub value: WireMoney,
    /// Previous comparable value supplied by analytics.
    pub comparison: WireMoney,
    /// Color-independent semantic token.
    pub intent: AxIntent,
    /// Day-of-month schedule on the ENP card.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduled_days: Option<[u8; 3]>,
}

/// Monetary observations in the fixed display order of the five cards.
#[derive(Clone, Copy)]
pub struct OwnerMeasures {
    /// Cash after the net ENP and protected payroll reserves.
    pub free_cash: WireMoney,
    /// Net tax reserve.
    pub tax_reserve: WireMoney,
    /// Management profit month to date.
    pub profit_mtd: WireMoney,
    /// Projected median minimum balance.
    pub forecast_minimum: WireMoney,
    /// Outstanding overdue receivables.
    pub overdue_receivables: WireMoney,
}

/// Scoped analytical inputs supplementing the treasury projection.
pub struct OwnerAnalytics {
    /// Organization shared by current and comparison facts.
    pub org_id: OrgId,
    /// Business date of the current close.
    pub as_of_day: BusinessDate,
    /// Current management profit.
    pub profit_mtd: WireMoney,
    /// Current overdue receivables.
    pub overdue_receivables: WireMoney,
    /// The accounting projection flagged a red balance.
    pub accounting_red: bool,
    /// Comparison series for the same organization and reporting currency.
    pub comparison: OwnerMeasures,
}

/// Typed confirmation boundary for the Owner Action Center.
pub struct OwnerActionCenter;

impl OwnerActionCenter {
    /// Build a command for the authenticated payment pipeline. Its admission and commit
    /// guards verify trusted MFA evidence and bind it to the saved order.
    pub fn confirmed_draft(
        ctx: &TenantCtx,
        order: &PaymentId,
        proof: &HumanActorProof,
        now: i64,
        idempotency_key: String,
    ) -> Result<CommandEnvelope, ProblemDetails> {
        if ctx.actor_kind != ActorKind::Human
            || ctx.actor_id != proof.actor_user_id
            || ctx.session_id != proof.session_id
            || !proof.is_valid_at(now)
        {
            return Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "A fresh session-bound human confirmation is required",
            ));
        }
        Ok(CommandEnvelope {
            command_key: "bank.push_payment_order_draft".into(),
            idempotency_key,
            payload: json!({"orderId":order,"humanProofToken":proof.proof_token}),
        })
    }
}

/// Resolve the Owner Cockpit. Treasury excludes earmarked IGK accounts (including restricted
/// subaccounts) before the cockpit deducts the net ENP and protected payroll reserves.
pub fn owner_cockpit_schema(
    compiler: &AxfCompiler<'_>,
    org: &OrgId,
    query: &CashGapForecastQuery,
    inputs: &ForecastInputs,
    analytics: &OwnerAnalytics,
) -> Result<CompiledShell, ProblemDetails> {
    if compiler.persona != ShellPersona::Owner
        || org != &analytics.org_id
        || query.as_of_day != analytics.as_of_day
    {
        return Err(invalid(
            "Owner analytics persona, organization or date mismatch",
        ));
    }
    let forecast = CashGapForecastEngine::project(org, query, inputs)?;
    let (free_cash, tax_gap) = liquidity(query.as_of_day, &forecast)?;
    if analytics.overdue_receivables.minor < 0 {
        return Err(invalid("Negative overdue receivables"));
    }
    let previous = analytics.comparison;
    let signals = [
        (
            "free_cash",
            "Free Cash",
            free_cash,
            previous.free_cash,
            free_cash.minor < 0,
        ),
        (
            "tax_reserve",
            "ENP reserve",
            forecast.ens_upcoming_reserve,
            previous.tax_reserve,
            tax_gap,
        ),
        (
            "profit_mtd",
            "Net profit MTD",
            analytics.profit_mtd,
            previous.profit_mtd,
            analytics.profit_mtd.minor < 0,
        ),
        (
            "forecast_minimum",
            "Forecast minimum",
            forecast.min_balance.p50,
            previous.forecast_minimum,
            forecast.min_balance.p50.minor < 0,
        ),
        (
            "overdue_receivables",
            "Overdue receivables",
            analytics.overdue_receivables,
            previous.overdue_receivables,
            analytics.overdue_receivables.minor > 0,
        ),
    ];
    let mut bindings = BTreeMap::new();
    let mut cards = Vec::new();
    for (id, label, value, comparison, danger) in signals {
        value.minor_in(query.currency).map_err(invalid)?;
        comparison.minor_in(query.currency).map_err(invalid)?;
        bindings.insert(
            id.into(),
            AxfBinding::AxfSignalData(AxfSignalData {
                value,
                comparison,
                intent: AxIntent::from_exception(danger),
                scheduled_days: (id == "tax_reserve").then_some([5, 25, 28]),
            }),
        );
        cards.push(json!({"component":"AfCard","id":format!("{id}_card"),"title":label,
            "children":[{"component":"AfKpi","id":id,"label":label,"metricKey":format!("owner.{id}")}]}));
    }
    let mut sections = Vec::new();
    sections.push(json!({"component":"AfSection","id":"overview","title":"Overview","children":[
            {"component":"AfField","id":"narrative","bind":"/narrative/text","fieldKind":"text","label":"Outlook","readonlyIf":"true"}]}));
    bindings.insert(
        "narrative".into(),
        AxfBinding::AxfNarrativeData(AxfNarrativeData {
            text: if analytics.accounting_red {
                format!(
                    "{} Обнаружено красное сальдо.",
                    forecast.narrative_summary_ru
                )
            } else {
                forecast.narrative_summary_ru
            },
            intent: AxIntent::from_exception(analytics.accounting_red),
        }),
    );
    sections.push(json!({"component":"AfSection","id":"signal_strip","title":"Financial signals","children":cards}));
    sections.push(
        json!({"component":"AfToolbar","id":"owner_action_center","actions":[
        {"actionId":"confirm_draft","label":"Send draft for signature","emphasis":"primary",
         "command":ShellCommand::PushPaymentOrderDraft,"requiresHumanProof":true}]}),
    );
    compiler.compile(
        page(ShellPersona::Owner, "Owner Cockpit", json!(sections))?,
        bindings,
        Default::default(),
    )
}

/// Cash remaining after protected commitments and the near-term tax shortfall.
pub fn liquidity(
    as_of_day: BusinessDate,
    forecast: &aifina_treasury::forecast::CashGapForecast,
) -> Result<(WireMoney, bool), ProblemDetails> {
    let cutoff = as_of_day.checked_add_days(3).map_err(invalid)?;
    let mut cash_after_payroll = i128::from(forecast.free_cash_b0.minor);
    let mut near_tax = 0_i128;
    for entry in &forecast.drilldown_trace {
        match entry.reason {
            "payroll" => cash_after_payroll += i128::from(entry.contribution.p50.minor),
            "ens_reserve" if entry.day <= cutoff => {
                near_tax -= i128::from(entry.contribution.p50.minor)
            }
            _ => {}
        }
    }
    let net = cash_after_payroll - i128::from(forecast.ens_upcoming_reserve.minor);
    let free_cash = WireMoney::new(
        i64::try_from(net).map_err(invalid)?,
        forecast.free_cash_b0.currency,
    );
    Ok((free_cash, near_tax > 0 && near_tax > cash_after_payroll))
}
