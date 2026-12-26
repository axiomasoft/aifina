//! Financial overview rendered from treasury and analytics measures supplied by the caller.
use super::{AxfBinding, page};
use crate::axf_compiler::{AxfCompiler, CompiledShell, ShellCommand, ShellPersona, invalid};
use aifina_core::{
    ActorKind, BusinessDate, CurrencyCode, OrgId, PaymentId, ProblemDetails, TenantCtx, WireMoney,
};
use aifina_ports::{CommandEnvelope, HumanActorProof};
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeMap;

#[path = "proposal_preview.rs"]
mod proposal_preview;
pub use proposal_preview::{
    PROPOSAL_DECISION_PERMISSION, PROPOSAL_VIEW_PERMISSION, ProposalChangeKind,
    ProposalConsequence, ProposalDecisionGate, ProposalLine, ProposalLineChange,
    ProposalLineStatus, ProposalPreview, ProposalRevisionDiff, ProposalScope,
};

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
    /// Stable action identifier (`open_first_gap` or `open_minimum`).
    pub action_id: &'static str,
    /// Typed navigation command (`cash.open_due`).
    pub command: &'static str,
    /// Localized button label formatted from `day` (never parsed from narrative text).
    pub label: String,
    /// Target business date passed directly to the command handler.
    pub day: BusinessDate,
    /// Immutable snapshot version owning this day point.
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
    /// True for first negative day, false for minimum day.
    pub is_first_gap: bool,
}

/// Pair of explicit action targets distinguishing first deficit and minimum day.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignalActionTargets {
    /// Action opening the first negative `p50` day (e.g. 26 Dec on `s7`, 28 Dec on `s8`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_gap: Option<SignalActionTarget>,
    /// Action opening the lowest `p50` day (e.g. 28 Dec on both `s7` and `s8`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum: Option<SignalActionTarget>,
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
    /// Explicit reporting period boundaries.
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
    /// Explicit period boundaries in v2 profile.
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

/// Treasury cash measures for one organization and date. The composition layer fills it from
/// the treasury cash gap forecast; Studio stays free of accounting dependencies.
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

    /// Build a view-only proposal preview preserving org, period, basis, proposed rows,
    /// exclusions and expected impact without emitting any payment or posting command.
    pub fn preview_proposal(
        ctx: &TenantCtx,
        scope: ProposalScope,
        lines: Vec<ProposalLine>,
        can_view: bool,
    ) -> Result<ProposalPreview, ProblemDetails> {
        proposal_preview::preview_proposal_impl(ctx, scope, lines, can_view)
    }

    /// Compare a previously viewed proposal revision against the current revision.
    /// Integrity of both snapshots is recomputed from their rows before diffing.
    pub fn compare_proposal_revisions(
        previous: &ProposalPreview,
        current: &ProposalPreview,
    ) -> Result<ProposalRevisionDiff, ProblemDetails> {
        proposal_preview::compare_proposal_revisions_impl(previous, current)
    }

    /// Guard a proposal approval against stale/tampered revisions, AI actors, cross-org calls
    /// and missing decision permission without sending money from preview.
    pub fn guard_proposal_decision(
        ctx: &TenantCtx,
        expected_revision_hash: &str,
        current: &ProposalPreview,
        can_decide: bool,
    ) -> Result<ProposalDecisionGate, ProblemDetails> {
        proposal_preview::guard_proposal_decision_impl(
            ctx,
            expected_revision_hash,
            current,
            can_decide,
        )
    }

    /// Recompute the authoritative preview from raw source lines and verify the decision hash.
    pub fn guard_proposal_decision_from_source(
        ctx: &TenantCtx,
        expected_revision_hash: &str,
        scope: ProposalScope,
        current_lines: Vec<ProposalLine>,
        can_decide: bool,
    ) -> Result<ProposalDecisionGate, ProblemDetails> {
        proposal_preview::guard_proposal_decision_from_source_impl(
            ctx,
            expected_revision_hash,
            scope,
            current_lines,
            can_decide,
        )
    }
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
    let mut sections = Vec::new();
    sections.push(json!({"component":"AfSection","id":"overview","title":"Overview","children":[
            {"component":"AfField","id":"narrative","bind":"/narrative/text","fieldKind":"text","label":"Outlook","readonlyIf":"true"}]}));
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

fn format_day_ru(day: BusinessDate) -> String {
    let d = day.inner();
    let month = match d.month() {
        1 => "января",
        2 => "февраля",
        3 => "марта",
        4 => "апреля",
        5 => "мая",
        6 => "июня",
        7 => "июля",
        8 => "августа",
        9 => "сентября",
        10 => "октября",
        11 => "ноября",
        12 => "декабря",
        _ => "",
    };
    format!("{} {month}", d.day())
}

fn make_action_target(
    action_id: &'static str,
    point: SignalDatedAmount,
    snapshot_id: &str,
    input: &OwnerCockpitInput,
    is_first_gap: bool,
) -> SignalActionTarget {
    SignalActionTarget {
        action_id,
        command: "cash.open_due",
        label: format!("Показать платежи на {}", format_day_ru(point.day)),
        day: point.day,
        snapshot_id: snapshot_id.to_owned(),
        as_of_day: input.as_of_day,
        horizon_days: input.horizon_days,
        currency: input.currency,
        scenario: "p50",
        permissions_version: input.permissions_version.clone(),
        is_first_gap,
    }
}

/// Resolve the Owner Cockpit for a requested schema profile.
///
/// Unknown/unsupported profiles fall back to compatible read-only `LegacyV1` output without
/// attaching new drilldown action targets. In `SignalTargetsV2`, first-deficit and minimum
/// dates, signed amounts, units, states, period bounds and action targets are taken solely
/// from typed inputs and never extracted from narrative text.
pub fn owner_cockpit_for_profile(
    compiler: &AxfCompiler<'_>,
    org: &OrgId,
    raw_profile: Option<&str>,
    input: &OwnerCockpitInput,
) -> Result<CompiledShell, ProblemDetails> {
    if compiler.persona != ShellPersona::Owner || org != &input.org_id {
        return Err(invalid("Owner cockpit persona or organization mismatch"));
    }
    if input.period_from > input.period_to
        || input.as_of_day < input.period_from
        || input.as_of_day > input.period_to
    {
        return Err(invalid("Invalid owner cockpit period boundaries"));
    }
    if !matches!(input.horizon_days, 30 | 90) {
        return Err(invalid("Unsupported forecast horizon"));
    }
    if input.overdue_receivables.minor < 0 {
        return Err(invalid("Negative overdue receivables"));
    }

    let profile = parse_cockpit_profile(raw_profile);
    let snapshot_id = input
        .snapshot_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // Unsupported profile: preserve compatible reading with NO new drilldown actions.
    if profile != Some(CockpitProfile::SignalTargetsV2) {
        let zero = WireMoney::new(0, input.currency);
        let comparison_measures = match input.comparison {
            OwnerComparisonInput::Available { measures, .. } => measures,
            OwnerComparisonInput::Disabled { .. } | OwnerComparisonInput::Unavailable { .. } => {
                OwnerMeasures {
                    free_cash: zero,
                    tax_reserve: zero,
                    profit_mtd: zero,
                    forecast_minimum: zero,
                    overdue_receivables: zero,
                }
            }
        };
        let outlook = CashOutlook {
            as_of_day: input.as_of_day,
            currency: input.currency,
            free_cash: input.free_cash,
            tax_reserve: input.tax_reserve,
            tax_reserve_short: input.tax_reserve_short,
            forecast_minimum: input.forecast_minimum,
            narrative_ru: if input.snapshot_unavailable {
                "Запрошенная версия снимка недоступна. Обновите прогноз целиком.".into()
            } else {
                input.narrative_ru.clone()
            },
        };
        let analytics = OwnerAnalytics {
            org_id: input.org_id.clone(),
            as_of_day: input.as_of_day,
            profit_mtd: input.profit_mtd,
            overdue_receivables: input.overdue_receivables,
            accounting_red: input.accounting_red,
            comparison: comparison_measures,
        };
        let mut shell = owner_cockpit_schema(compiler, org, &outlook, &analytics)?;
        if !matches!(input.comparison, OwnerComparisonInput::Available { .. }) {
            for binding in shell.bindings.values_mut() {
                if let AxfBinding::AxfSignalData(sig) = binding {
                    sig.comparison = None;
                }
            }
        }
        return Ok(shell);
    }

    // Validate typed dates and currencies up front; never sum across currencies.
    if let OwnerComparisonInput::Available { prior_day, .. } = input.comparison
        && prior_day >= input.as_of_day
    {
        return Err(invalid("Comparison date must precede as_of_day"));
    }
    for point in [input.first_deficit, input.minimum].into_iter().flatten() {
        point.balance.minor_in(input.currency).map_err(invalid)?;
        if point.day < input.period_from || point.day > input.period_to {
            return Err(invalid("Signal target date falls outside period bounds"));
        }
    }

    let is_unavailable = input.snapshot_unavailable || snapshot_id.is_none();
    let active_snapshot_id = snapshot_id.filter(|_| !input.snapshot_unavailable);
    let signals = [
        (
            "free_cash",
            "Free Cash",
            input.free_cash,
            input.free_cash.minor < 0,
        ),
        (
            "tax_reserve",
            "ENP reserve",
            input.tax_reserve,
            input.tax_reserve_short,
        ),
        (
            "profit_mtd",
            "Net profit MTD",
            input.profit_mtd,
            input.profit_mtd.minor < 0,
        ),
        (
            "forecast_minimum",
            "Forecast minimum",
            input.forecast_minimum,
            input.forecast_minimum.minor < 0,
        ),
        (
            "overdue_receivables",
            "Overdue receivables",
            input.overdue_receivables,
            input.overdue_receivables.minor > 0,
        ),
    ];

    let mut bindings = BTreeMap::new();
    let mut cards = Vec::new();
    for (id, label, value, danger) in signals {
        value.minor_in(input.currency).map_err(invalid)?;
        let (comparison, comparison_state, comparison_day) = match input.comparison {
            OwnerComparisonInput::Available {
                prior_day,
                measures,
            } => {
                let prior = match id {
                    "free_cash" => measures.free_cash,
                    "tax_reserve" => measures.tax_reserve,
                    "profit_mtd" => measures.profit_mtd,
                    "forecast_minimum" => measures.forecast_minimum,
                    _ => measures.overdue_receivables,
                };
                prior.minor_in(input.currency).map_err(invalid)?;
                let diff = value
                    .minor
                    .checked_sub(prior.minor)
                    .ok_or_else(|| invalid("Signal comparison delta overflow"))?;
                (
                    Some(prior),
                    SignalComparisonState::Available {
                        day: prior_day,
                        value: prior,
                        delta: WireMoney::new(diff, input.currency),
                    },
                    Some(prior_day),
                )
            }
            OwnerComparisonInput::Disabled { reason } => {
                (None, SignalComparisonState::Disabled { reason }, None)
            }
            OwnerComparisonInput::Unavailable { reason } => {
                (None, SignalComparisonState::Unavailable { reason }, None)
            }
        };

        let is_forecast = id == "forecast_minimum";
        let state = if is_forecast && input.snapshot_unavailable {
            SignalState::Unavailable
        } else if input.scope_restricted {
            SignalState::Restricted
        } else if !matches!(comparison_state, SignalComparisonState::Available { .. }) {
            SignalState::MissingComparison
        } else {
            SignalState::Ready
        };

        let (first_gap, minimum, action_targets) = if is_forecast && !is_unavailable {
            let sid = active_snapshot_id.ok_or_else(|| invalid("Missing verified snapshot id"))?;
            let targets = SignalActionTargets {
                first_gap: input
                    .first_deficit
                    .map(|p| make_action_target("open_first_gap", p, sid, input, true)),
                minimum: input
                    .minimum
                    .map(|p| make_action_target("open_minimum", p, sid, input, false)),
            };
            let has_any = targets.first_gap.is_some() || targets.minimum.is_some();
            (
                input.first_deficit,
                input.minimum,
                has_any.then_some(targets),
            )
        } else {
            (None, None, None)
        };

        bindings.insert(
            id.into(),
            AxfBinding::AxfSignalData(AxfSignalData {
                value,
                comparison,
                intent: AxIntent::from_exception(danger),
                scheduled_days: (id == "tax_reserve").then_some([5, 25, 28]),
                details: Some(Box::new(AxfSignalDetails {
                    snapshot_id: active_snapshot_id.map(str::to_owned),
                    as_of_day: Some(input.as_of_day),
                    currency: Some(input.currency),
                    horizon_days: Some(input.horizon_days),
                    permissions_version: input.permissions_version.clone(),
                    state: Some(state),
                    period: Some(SignalPeriodBounds {
                        period_from: input.period_from,
                        period_to: input.period_to,
                        comparison_day,
                    }),
                    comparison_state: Some(comparison_state),
                    first_gap,
                    minimum,
                    action_targets,
                })),
            }),
        );
        cards.push(json!({"component":"AfCard","id":format!("{id}_card"),"title":label,
            "children":[{"component":"AfKpi","id":id,"label":label,"metricKey":format!("owner.{id}")}]}));
    }

    let narrative_text = if input.snapshot_unavailable {
        "Запрошенная версия снимка недоступна. Обновите прогноз целиком.".into()
    } else if input.accounting_red {
        format!("{} Обнаружено красное сальдо.", input.narrative_ru)
    } else {
        input.narrative_ru.clone()
    };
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
            text: narrative_text,
            intent: AxIntent::from_exception(input.accounting_red || input.snapshot_unavailable),
        }),
    );
    compiler.compile(
        page(ShellPersona::Owner, "Owner Cockpit", json!(sections))?,
        bindings,
        Default::default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_cockpit_input(
        snapshot_id: Option<&str>,
        first_deficit: Option<(i8, i64)>,
        minimum: Option<(i8, i64)>,
        comparison: OwnerComparisonInput,
    ) -> Result<OwnerCockpitInput, ProblemDetails> {
        let day = |d| BusinessDate::new(2026, 12, d).map_err(invalid);
        let rub = |m| WireMoney::new(m, CurrencyCode::RUB);
        Ok(OwnerCockpitInput {
            org_id: OrgId::from_parts(1, 0, 10),
            as_of_day: day(21)?,
            horizon_days: 30,
            period_from: day(21)?,
            period_to: BusinessDate::new(2027, 1, 20).map_err(invalid)?,
            currency: CurrencyCode::RUB,
            snapshot_id: snapshot_id.map(str::to_owned),
            permissions_version: Some("p7".into()),
            snapshot_unavailable: false,
            scope_restricted: false,
            free_cash: rub(42_000_000),
            tax_reserve: rub(18_000_000),
            tax_reserve_short: false,
            profit_mtd: rub(15_000_000),
            forecast_minimum: rub(-12_000_000),
            overdue_receivables: rub(0),
            accounting_red: false,
            first_deficit: first_deficit
                .map(|(d, m)| {
                    Ok::<_, ProblemDetails>(SignalDatedAmount {
                        day: day(d)?,
                        balance: rub(m),
                    })
                })
                .transpose()?,
            minimum: minimum
                .map(|(d, m)| {
                    Ok::<_, ProblemDetails>(SignalDatedAmount {
                        day: day(d)?,
                        balance: rub(m),
                    })
                })
                .transpose()?,
            // Intentionally misleading narrative date to prove targets never parse text.
            narrative_ru: "Условный текст с неверной датой 15 января.".into(),
            comparison,
        })
    }

    fn signal_data<'a>(shell: &'a CompiledShell, id: &str) -> &'a AxfSignalData {
        match shell.bindings.get(id) {
            Some(AxfBinding::AxfSignalData(sig)) => sig,
            _ => panic!("missing AxfSignalData for {id}"),
        }
    }

    #[test]
    fn cockpit_separates_first_deficit_and_minimum_targets_e21() -> Result<(), ProblemDetails> {
        let compiler = AxfCompiler {
            persona: ShellPersona::Owner,
            eligible: &|_| true,
            pdp: &|_| true,
            in_budget: &|_| true,
        };
        let org = OrgId::from_parts(1, 0, 10);
        let prior_day = BusinessDate::new(2026, 12, 14).map_err(invalid)?;
        let rub = |m| WireMoney::new(m, CurrencyCode::RUB);
        let comparison = OwnerComparisonInput::Available {
            prior_day,
            measures: OwnerMeasures {
                free_cash: rub(48_500_000),
                tax_reserve: rub(18_000_000),
                profit_mtd: rub(14_000_000),
                forecast_minimum: rub(-10_000_000),
                overdue_receivables: rub(0),
            },
        };

        // s7 (E7): same minimum -120 000 on 28 Dec, first deficit -20 000 on 26 Dec.
        let s7_in = base_cockpit_input(
            Some("s7"),
            Some((26, -2_000_000)),
            Some((28, -12_000_000)),
            comparison,
        )?;
        let s7 = owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &s7_in)?;
        let s7_min = signal_data(&s7, "forecast_minimum");
        let s7_details = s7_min.details.as_deref().expect("s7 details");
        let s7_targets = s7_details
            .action_targets
            .as_ref()
            .expect("s7 action targets");
        let fg7 = s7_targets.first_gap.as_ref().expect("s7 first gap action");
        let mn7 = s7_targets.minimum.as_ref().expect("s7 minimum action");
        assert_eq!(fg7.snapshot_id, "s7");
        assert_eq!(mn7.snapshot_id, "s7");
        assert_eq!(fg7.day, BusinessDate::new(2026, 12, 26).map_err(invalid)?);
        assert_eq!(fg7.label, "Показать платежи на 26 декабря");
        assert_eq!(mn7.day, BusinessDate::new(2026, 12, 28).map_err(invalid)?);
        assert_eq!(mn7.label, "Показать платежи на 28 декабря");
        assert_eq!(fg7.permissions_version.as_deref(), Some("p7"));
        assert_eq!(mn7.permissions_version.as_deref(), Some("p7"));
        assert!(fg7.is_first_gap && !mn7.is_first_gap);
        assert_eq!(s7_details.first_gap.unwrap().balance, rub(-2_000_000));
        assert_eq!(s7_details.minimum.unwrap().balance, rub(-12_000_000));

        // E10 single-metric delta: 420 000 vs 485 000 = -65 000 RUB only for free_cash.
        let s7_free = signal_data(&s7, "free_cash")
            .details
            .as_deref()
            .expect("free_cash details");
        assert_eq!(
            s7_free.comparison_state,
            Some(SignalComparisonState::Available {
                day: prior_day,
                value: rub(48_500_000),
                delta: rub(-6_500_000),
            })
        );

        // s8 (E6): same minimum -120 000 on 28 Dec, first deficit ALSO 28 Dec.
        let s8_in = base_cockpit_input(
            Some("s8"),
            Some((28, -12_000_000)),
            Some((28, -12_000_000)),
            comparison,
        )?;
        let s8 = owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &s8_in)?;
        let s8_targets = signal_data(&s8, "forecast_minimum")
            .details
            .as_deref()
            .expect("s8 details")
            .action_targets
            .as_ref()
            .expect("s8 action targets");
        let fg8 = s8_targets.first_gap.as_ref().expect("s8 first gap action");
        let mn8 = s8_targets.minimum.as_ref().expect("s8 minimum action");
        assert_eq!(fg8.snapshot_id, "s8");
        assert_eq!(mn8.snapshot_id, "s8");
        assert_eq!(fg8.day, mn8.day);
        assert_eq!(fg8.label, "Показать платежи на 28 декабря");
        assert_eq!(mn8.label, "Показать платежи на 28 декабря");

        // Unavailable snapshot (s7 missing): stop drilldown without substituting s8.
        let mut missing_s7 = s7_in.clone();
        missing_s7.snapshot_unavailable = true;
        let halted =
            owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &missing_s7)?;
        let halted_min = signal_data(&halted, "forecast_minimum")
            .details
            .as_deref()
            .expect("halted details");
        assert_eq!(halted_min.state, Some(SignalState::Unavailable));
        assert!(halted_min.action_targets.is_none());
        assert!(halted_min.snapshot_id.is_none());

        // Missing snapshot version (live unlinked): no action targets emitted.
        let mut no_ver = s7_in;
        no_ver.snapshot_id = None;
        let unlinked =
            owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &no_ver)?;
        let unlinked_min = signal_data(&unlinked, "forecast_minimum")
            .details
            .as_deref()
            .expect("unlinked details");
        assert!(unlinked_min.action_targets.is_none());
        assert!(unlinked_min.snapshot_id.is_none());
        Ok(())
    }

    #[test]
    fn cockpit_handles_comparison_currency_role_and_profile_guards_e10()
    -> Result<(), ProblemDetails> {
        let org = OrgId::from_parts(1, 0, 10);
        let compiler = AxfCompiler {
            persona: ShellPersona::Owner,
            eligible: &|_| true,
            pdp: &|_| true,
            in_budget: &|_| true,
        };

        // Disabled comparison: no fake zero, explicit reason on wire.
        let disabled_in = base_cockpit_input(
            Some("s7"),
            Some((26, -2_000_000)),
            Some((28, -12_000_000)),
            OwnerComparisonInput::Disabled {
                reason: "comparison_disabled",
            },
        )?;
        let disabled =
            owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &disabled_in)?;
        let sig = signal_data(&disabled, "free_cash");
        let sig_details = sig.details.as_deref().expect("free_cash details");
        assert!(sig.comparison.is_none());
        assert_eq!(sig_details.state, Some(SignalState::MissingComparison));
        assert_eq!(
            sig_details.comparison_state,
            Some(SignalComparisonState::Disabled {
                reason: "comparison_disabled"
            })
        );
        let wire = serde_json::to_value(sig).map_err(invalid)?;
        assert!(wire.get("comparison").is_none());
        assert_eq!(wire["comparisonState"]["status"], "disabled");

        // Adding EUR comparison to RUB current fails closed (never sums currencies).
        let mut eur_in = disabled_in.clone();
        eur_in.comparison = OwnerComparisonInput::Available {
            prior_day: BusinessDate::new(2026, 12, 14).map_err(invalid)?,
            measures: OwnerMeasures {
                free_cash: WireMoney::new(48_500_000, CurrencyCode::EUR),
                tax_reserve: WireMoney::new(18_000_000, CurrencyCode::RUB),
                profit_mtd: WireMoney::new(14_000_000, CurrencyCode::RUB),
                forecast_minimum: WireMoney::new(-10_000_000, CurrencyCode::RUB),
                overdue_receivables: WireMoney::new(0, CurrencyCode::RUB),
            },
        };
        assert!(
            owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &eur_in).is_err()
        );

        // Restricted direction and hidden PDP node leak no hidden values or comparison sums.
        let mut restricted_in = disabled_in.clone();
        restricted_in.scope_restricted = true;
        restricted_in.comparison = OwnerComparisonInput::Unavailable {
            reason: "scope_restricted",
        };
        let restricted_compiler = AxfCompiler {
            persona: ShellPersona::Owner,
            eligible: &|_| true,
            pdp: &|id| id != "tax_reserve" && id != "tax_reserve_card",
            in_budget: &|_| true,
        };
        let restricted = owner_cockpit_for_profile(
            &restricted_compiler,
            &org,
            Some("signal_targets.v2"),
            &restricted_in,
        )?;
        assert!(!restricted.bindings.contains_key("tax_reserve"));
        assert!(!restricted.bindings.contains_key("narrative"));
        let restricted_wire = serde_json::to_string(&restricted).map_err(invalid)?;
        assert!(!restricted_wire.contains("18000000"));
        assert_eq!(
            signal_data(&restricted, "free_cash")
                .details
                .as_deref()
                .expect("restricted details")
                .state,
            Some(SignalState::Restricted)
        );

        // Unknown/unsupported profile preserves compatible read without new action targets.
        let fallback =
            owner_cockpit_for_profile(&compiler, &org, Some("unknown.profile.v99"), &disabled_in)?;
        let fb_min = signal_data(&fallback, "forecast_minimum");
        assert!(fb_min.details.is_none());
        assert!(fb_min.comparison.is_none());
        let fb_wire = serde_json::to_string(&fallback).map_err(invalid)?;
        assert!(!fb_wire.contains("open_first_gap"));
        assert!(!fb_wire.contains("open_minimum"));
        assert!(!fb_wire.contains("cash.open_due"));

        // Invalid period / target date outside period / legacy call path.
        let mut bad_period = disabled_in.clone();
        bad_period.period_to = BusinessDate::new(2026, 12, 20).map_err(invalid)?;
        assert!(
            owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &bad_period)
                .is_err()
        );
        let mut out_of_window = disabled_in.clone();
        out_of_window.first_deficit = Some(SignalDatedAmount {
            day: BusinessDate::new(2027, 2, 1).map_err(invalid)?,
            balance: WireMoney::new(-2_000_000, CurrencyCode::RUB),
        });
        assert!(
            owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &out_of_window)
                .is_err()
        );
        let legacy = owner_cockpit_for_profile(&compiler, &org, Some("legacy.v1"), &disabled_in)?;
        assert!(signal_data(&legacy, "forecast_minimum").details.is_none());
        Ok(())
    }
}
