//! Financial overview rendered from treasury and analytics measures supplied by the caller.
#[path = "owner_cockpit_profile.rs"]
mod profile;
#[path = "owner_cockpit_proposals.rs"]
mod proposals;

use super::{AxfBinding, page};
use crate::axf_compiler::{AxfCompiler, CompiledShell, ShellCommand, ShellPersona, invalid};
use aifina_core::{BusinessDate, CurrencyCode, OrgId, ProblemDetails, WireMoney};
pub use profile::owner_cockpit_for_profile;
pub use proposals::{
    OwnerActionCenter, ProposalChangeKind, ProposalConsequence, ProposalDecisionGate, ProposalLine,
    ProposalLineChange, ProposalLineStatus, ProposalPreview, ProposalRevisionDiff, ProposalScope,
};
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
    pub(super) fn from_exception(exception: bool) -> Self {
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

/// Dated signed balance in the signal's reporting currency (no text parsing).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalDatedAmount {
    /// Business date of the balance point.
    pub day: BusinessDate,
    /// Signed balance in minor units and ISO 4217 currency.
    pub balance: WireMoney,
}

/// Independent availability state of a rendered owner signal.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalState {
    /// Signal value and metadata are ready for display.
    Ready,
    /// Current signal is valid, but no comparable baseline is available.
    MissingComparison,
    /// Signal composition is restricted by the active role or scope.
    Restricted,
    /// Backing snapshot version is missing or invalidated; drilldown is blocked.
    Unavailable,
}

/// Explicit reporting period boundaries carried alongside each signal.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalPeriodBounds {
    /// Inclusive start of the signal period.
    pub period_from: BusinessDate,
    /// Inclusive end of the signal period.
    pub period_to: BusinessDate,
    /// Baseline comparison date when a prior snapshot is attached.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comparison_day: Option<BusinessDate>,
}

/// Typed state of a signal's single-metric comparison baseline.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SignalComparisonState {
    /// Prior comparable value in the same currency for `day < as_of_day`.
    Available {
        /// Baseline date.
        day: BusinessDate,
        /// Baseline amount in the reporting currency.
        value: WireMoney,
        /// Signed difference (`current - prior`) for this single metric only.
        delta: WireMoney,
    },
    /// Prior-period comparison was explicitly turned off.
    Disabled {
        /// Machine-readable reason code.
        reason: &'static str,
    },
    /// Prior-period comparison could not be loaded or is restricted.
    Unavailable {
        /// Machine-readable reason code.
        reason: &'static str,
    },
}

/// Drilldown target emitted atomically with its matching label and snapshot version.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalActionTarget {
    /// Stable action identifier (`open_first_gap`, `open_minimum`, `open_free_cash`, etc.).
    pub action_id: &'static str,
    /// Typed navigation command (`cash.open_due`, `cash.open_balances`, etc.).
    pub command: &'static str,
    /// Localized button label formatted from `day` (never parsed from narrative text).
    pub label: String,
    /// Target business date passed directly to the command handler.
    pub day: BusinessDate,
    /// Immutable snapshot version owning this target.
    pub snapshot_id: String,
    /// Valuation date of the snapshot.
    pub as_of_day: BusinessDate,
    /// Forecast horizon in calendar days (`30` or `90`).
    pub horizon_days: u8,
    /// Shared reporting currency.
    pub currency: CurrencyCode,
    /// Scenario trajectory bound by this action.
    pub scenario: &'static str,
    /// Permissions version confirmed when the target was issued.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permissions_version: Option<String>,
    /// True for first negative day, false for minimum or non-gap signal actions.
    pub is_first_gap: bool,
}

/// Explicit action targets per signal (separate first-deficit and minimum actions for forecast risk).
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalActionTargets {
    /// Action opening the first negative `p50` day (e.g. 26 Dec on `s7`, 28 Dec on `s8`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_gap: Option<SignalActionTarget>,
    /// Action opening the lowest `p50` day (e.g. 28 Dec on both `s7` and `s8`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum: Option<SignalActionTarget>,
    /// Primary drilldown action for non-gap signals (`free_cash`, `tax_reserve`, `profit_mtd`, `overdue_receivables`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary: Option<SignalActionTarget>,
}

/// Schema profile controlling whether typed drilldown targets are emitted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CockpitProfile {
    /// Compatible baseline schema without day-drilldown action targets.
    LegacyV1,
    /// Typed signal-target schema separating first deficit and minimum dates.
    SignalTargetsV2,
}

/// Resolve an optional wire profile identifier. Unknown strings return `None`.
pub fn parse_cockpit_profile(raw: Option<&str>) -> Option<CockpitProfile> {
    match raw.map(str::trim) {
        None | Some("") | Some("legacy.v1") | Some("studio.owner_cockpit.v1") => {
            Some(CockpitProfile::LegacyV1)
        }
        Some("signal_targets.v2")
        | Some("studio.owner_cockpit.v2")
        | Some("axioma.screen/1-draft") => Some(CockpitProfile::SignalTargetsV2),
        Some(_) => None,
    }
}

/// Comparison input supplied to [`owner_cockpit_for_profile`].
#[derive(Clone, Copy, Debug)]
pub enum OwnerComparisonInput {
    /// Prior baseline measures for `prior_day < as_of_day`.
    Available {
        /// Prior valuation date.
        prior_day: BusinessDate,
        /// Five comparison measures in the reporting currency.
        measures: OwnerMeasures,
    },
    /// Comparison explicitly disabled by user or caller.
    Disabled {
        /// Machine-readable reason code.
        reason: &'static str,
    },
    /// Comparison missing, unavailable or restricted.
    Unavailable {
        /// Machine-readable reason code.
        reason: &'static str,
    },
}

/// Typed input for [`owner_cockpit_for_profile`] without parsing dates from narrative text.
#[derive(Clone, Debug)]
pub struct OwnerCockpitInput {
    /// Organization owning the forecast and analytics.
    pub org_id: OrgId,
    /// Valuation date of the snapshot.
    pub as_of_day: BusinessDate,
    /// Forecast horizon in calendar days (`30` or `90`).
    pub horizon_days: u8,
    /// Explicit reporting period start boundary.
    pub period_from: BusinessDate,
    /// Inclusive end of the reporting period.
    pub period_to: BusinessDate,
    /// Shared reporting currency.
    pub currency: CurrencyCode,
    /// Verified persisted snapshot identifier (`None` for live unlinked or missing version).
    pub snapshot_id: Option<String>,
    /// Active permissions version token (e.g. `p7`, `p8`).
    pub permissions_version: Option<String>,
    /// When true, requested snapshot version is unavailable; drilldown stops until full refresh.
    pub snapshot_unavailable: bool,
    /// True when the caller is scoped to a restricted direction/slice.
    pub scope_restricted: bool,
    /// Current cash after ENP and protected payroll reserves.
    pub free_cash: WireMoney,
    /// Upcoming unfunded tax reserve.
    pub tax_reserve: WireMoney,
    /// Tax reserve shortfall flag.
    pub tax_reserve_short: bool,
    /// Current management profit month-to-date.
    pub profit_mtd: WireMoney,
    /// Projected median minimum balance.
    pub forecast_minimum: WireMoney,
    /// Current overdue receivables.
    pub overdue_receivables: WireMoney,
    /// Abnormal accounting balance flag.
    pub accounting_red: bool,
    /// First negative `p50` day and signed balance from L06/L08a.
    pub first_deficit: Option<SignalDatedAmount>,
    /// Lowest `p50` day and signed balance from L06/L08a.
    pub minimum: Option<SignalDatedAmount>,
    /// Server-authored narrative text (never parsed for target dates).
    pub narrative_ru: String,
    /// Explicit prior-period comparison state.
    pub comparison: OwnerComparisonInput,
}

/// Extended typed signal metadata serialized flat on v2 profiles only.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AxfSignalDetails {
    /// Snapshot identifier bound to this signal in v2 profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    /// Valuation date of the signal snapshot in v2 profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub as_of_day: Option<BusinessDate>,
    /// Explicit reporting currency in v2 profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<CurrencyCode>,
    /// Forecast horizon in days in v2 profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub horizon_days: Option<u8>,
    /// Active permissions version token in v2 profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permissions_version: Option<String>,
    /// Independent signal availability state in v2 profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<SignalState>,
    /// Explicit per-signal period boundaries in v2 profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub period: Option<SignalPeriodBounds>,
    /// Single-metric comparison state and delta in v2 profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comparison_state: Option<SignalComparisonState>,
    /// First negative `p50` day and signed balance in v2 profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_gap: Option<SignalDatedAmount>,
    /// Lowest `p50` day and signed balance in v2 profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum: Option<SignalDatedAmount>,
    /// Typed action targets whose labels and dates are derived from the same `BusinessDate`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action_targets: Option<SignalActionTargets>,
}

/// One monetary signal, including its comparable measure and optional recurring dates.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AxfSignalData {
    /// Current reporting amount.
    pub value: WireMoney,
    /// Previous comparable value supplied by analytics (omitted when comparison is absent).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub comparison: Option<WireMoney>,
    /// Color-independent semantic token.
    pub intent: AxIntent,
    /// Day-of-month schedule on the ENP card.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheduled_days: Option<[u8; 3]>,
    /// Optional v2 metadata kept boxed so `AxfBinding` remains compact.
    #[serde(flatten)]
    pub details: Option<Box<AxfSignalDetails>>,
}

/// Monetary observations in the fixed display order of the five cards.
#[derive(Clone, Copy, Debug)]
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

/// Treasury cash measures for one organization and date.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CashOutlook {
    /// Last actual value date of the forecast.
    pub as_of_day: BusinessDate,
    /// Reporting currency shared by every amount.
    pub currency: CurrencyCode,
    /// Cash after the net ENP and protected payroll reserves.
    pub free_cash: WireMoney,
    /// Unfunded tax payments scheduled inside the horizon.
    pub tax_reserve: WireMoney,
    /// A tax payment due soon exceeds the cash left after payroll.
    pub tax_reserve_short: bool,
    /// Projected median minimum balance.
    pub forecast_minimum: WireMoney,
    /// Russian-language explanation of the median scenario.
    pub narrative_ru: String,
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

/// Resolve the Owner Cockpit from treasury measures and scoped analytics.
pub fn owner_cockpit_schema(
    compiler: &AxfCompiler<'_>,
    org: &OrgId,
    outlook: &CashOutlook,
    analytics: &OwnerAnalytics,
) -> Result<CompiledShell, ProblemDetails> {
    if compiler.persona != ShellPersona::Owner
        || org != &analytics.org_id
        || outlook.as_of_day != analytics.as_of_day
    {
        return Err(invalid(
            "Owner analytics persona, organization or date mismatch",
        ));
    }
    if analytics.overdue_receivables.minor < 0 {
        return Err(invalid("Negative overdue receivables"));
    }
    let previous = analytics.comparison;
    let signals = [
        (
            "free_cash",
            "Free Cash",
            outlook.free_cash,
            previous.free_cash,
            outlook.free_cash.minor < 0,
        ),
        (
            "tax_reserve",
            "ENP reserve",
            outlook.tax_reserve,
            previous.tax_reserve,
            outlook.tax_reserve_short,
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
            outlook.forecast_minimum,
            previous.forecast_minimum,
            outlook.forecast_minimum.minor < 0,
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
        value.minor_in(outlook.currency).map_err(invalid)?;
        comparison.minor_in(outlook.currency).map_err(invalid)?;
        bindings.insert(
            id.into(),
            AxfBinding::AxfSignalData(AxfSignalData {
                value,
                comparison: Some(comparison),
                intent: AxIntent::from_exception(danger),
                scheduled_days: (id == "tax_reserve").then_some([5, 25, 28]),
                details: None,
            }),
        );
        cards.push(json!({"component":"AfCard","id":format!("{id}_card"),"title":label,
            "children":[{"component":"AfKpi","id":id,"label":label,"metricKey":format!("owner.{id}")}]}));
    }
    let sections = vec![
        json!({"component":"AfSection","id":"overview","title":"Overview","children":[
            {"component":"AfField","id":"narrative","bind":"/narrative/text","fieldKind":"text","label":"Outlook","readonlyIf":"true"}]}),
        json!({"component":"AfSection","id":"signal_strip","title":"Financial signals","children":cards}),
        json!({"component":"AfToolbar","id":"owner_action_center","actions":[
        {"actionId":"confirm_draft","label":"Send draft for signature","emphasis":"primary",
         "command":ShellCommand::PushPaymentOrderDraft,"requiresHumanProof":true}]}),
    ];
    bindings.insert(
        "narrative".into(),
        AxfBinding::AxfNarrativeData(AxfNarrativeData {
            text: if analytics.accounting_red {
                format!("{} Обнаружено красное сальдо.", outlook.narrative_ru)
            } else {
                outlook.narrative_ru.clone()
            },
            intent: AxIntent::from_exception(analytics.accounting_red),
        }),
    );
    compiler.compile(
        page(ShellPersona::Owner, "Owner Cockpit", json!(sections))?,
        bindings,
        Default::default(),
    )
}

#[cfg(test)]
#[path = "owner_cockpit_tests.rs"]
mod tests;
