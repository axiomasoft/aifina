//! Profile-aware Owner Cockpit compiler with per-signal periods, permissions gates, and actions.
use super::super::{AxfBinding, page};
use super::{
    AxIntent, AxfNarrativeData, AxfSignalData, AxfSignalDetails, CashOutlook, CockpitProfile,
    OwnerAnalytics, OwnerCockpitInput, OwnerComparisonInput, OwnerMeasures, SignalActionTarget,
    SignalActionTargets, SignalComparisonState, SignalPeriodBounds, SignalState,
    owner_cockpit_schema, parse_cockpit_profile,
};
use crate::axf_compiler::{AxfCompiler, CompiledShell, ShellCommand, ShellPersona, invalid};
use aifina_core::{BusinessDate, OrgId, ProblemDetails, WireMoney};
use serde_json::json;
use std::collections::BTreeMap;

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

struct ActionSpec<'a> {
    action_id: &'static str,
    command: &'static str,
    label: String,
    day: BusinessDate,
    snapshot_id: &'a str,
    permissions_version: &'a str,
    is_first_gap: bool,
}

fn make_action_target(spec: ActionSpec<'_>, input: &OwnerCockpitInput) -> SignalActionTarget {
    SignalActionTarget {
        action_id: spec.action_id,
        command: spec.command,
        label: spec.label,
        day: spec.day,
        snapshot_id: spec.snapshot_id.to_owned(),
        as_of_day: input.as_of_day,
        horizon_days: input.horizon_days,
        currency: input.currency,
        scenario: "p50",
        permissions_version: Some(spec.permissions_version.to_owned()),
        is_first_gap: spec.is_first_gap,
    }
}

fn signal_period(
    id: &str,
    input: &OwnerCockpitInput,
) -> Result<(BusinessDate, BusinessDate), ProblemDetails> {
    match id {
        // Point-in-time cash balances and overdue balance are observed at as_of_day.
        "free_cash" | "overdue_receivables" => Ok((input.as_of_day, input.as_of_day)),
        // Month-to-date profit covers the current calendar month up to as_of_day.
        "profit_mtd" => {
            let d = input.as_of_day.inner();
            let start = BusinessDate::new(d.year(), d.month(), 1).map_err(invalid)?;
            Ok((start, input.as_of_day))
        }
        // Forward tax reserve and minimum balance span the forecast horizon.
        _ => Ok((input.period_from, input.period_to)),
    }
}

fn resolve_comparison(
    id: &str,
    value: WireMoney,
    input: &OwnerCockpitInput,
) -> Result<
    (
        Option<WireMoney>,
        SignalComparisonState,
        Option<BusinessDate>,
    ),
    ProblemDetails,
> {
    match input.comparison {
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
            // MTD profit is incomparable across a month boundary (e.g. Jan 4 vs Dec 28).
            if id == "profit_mtd"
                && (prior_day.inner().year() != input.as_of_day.inner().year()
                    || prior_day.inner().month() != input.as_of_day.inner().month())
            {
                return Ok((
                    None,
                    SignalComparisonState::Unavailable {
                        reason: "cross_month_period_incomparable",
                    },
                    Some(prior_day),
                ));
            }
            let diff = value
                .minor
                .checked_sub(prior.minor)
                .ok_or_else(|| invalid("Signal comparison delta overflow"))?;
            Ok((
                Some(prior),
                SignalComparisonState::Available {
                    day: prior_day,
                    value: prior,
                    delta: WireMoney::new(diff, input.currency),
                },
                Some(prior_day),
            ))
        }
        OwnerComparisonInput::Disabled { reason } => {
            Ok((None, SignalComparisonState::Disabled { reason }, None))
        }
        OwnerComparisonInput::Unavailable { reason } => {
            Ok((None, SignalComparisonState::Unavailable { reason }, None))
        }
    }
}

fn build_signal_actions(
    compiler: &AxfCompiler<'_>,
    id: &str,
    snapshot_id: &str,
    permissions_version: &str,
    input: &OwnerCockpitInput,
) -> Option<SignalActionTargets> {
    if !(compiler.pdp)(id) {
        return None;
    }
    if id == "forecast_minimum" {
        let first_gap = input
            .first_deficit
            .filter(|_| (compiler.pdp)("open_first_gap"))
            .map(|p| {
                make_action_target(
                    ActionSpec {
                        action_id: "open_first_gap",
                        command: "cash.open_due",
                        label: format!("Показать платежи на {}", format_day_ru(p.day)),
                        day: p.day,
                        snapshot_id,
                        permissions_version,
                        is_first_gap: true,
                    },
                    input,
                )
            });
        let minimum = input
            .minimum
            .filter(|_| (compiler.pdp)("open_minimum"))
            .map(|p| {
                make_action_target(
                    ActionSpec {
                        action_id: "open_minimum",
                        command: "cash.open_due",
                        label: format!("Показать платежи на {}", format_day_ru(p.day)),
                        day: p.day,
                        snapshot_id,
                        permissions_version,
                        is_first_gap: false,
                    },
                    input,
                )
            });
        return (first_gap.is_some() || minimum.is_some()).then_some(SignalActionTargets {
            first_gap,
            minimum,
            primary: None,
        });
    }
    let (action_id, command, label) = match id {
        "free_cash" => (
            "open_free_cash",
            "cash.open_balances",
            format!("Показать остатки на {}", format_day_ru(input.as_of_day)),
        ),
        "tax_reserve" => (
            "open_tax_reserve",
            "tax.open_reserve",
            format!("Показать резерв ЕНС на {}", format_day_ru(input.as_of_day)),
        ),
        "profit_mtd" => (
            "open_profit_mtd",
            "analytics.open_profit_mtd",
            format!("Показать прибыль на {}", format_day_ru(input.as_of_day)),
        ),
        _ => (
            "open_overdue_receivables",
            "debts.open_overdue",
            format!("Показать просрочку на {}", format_day_ru(input.as_of_day)),
        ),
    };
    if !(compiler.pdp)(action_id) {
        return None;
    }
    Some(SignalActionTargets {
        first_gap: None,
        minimum: None,
        primary: Some(make_action_target(
            ActionSpec {
                action_id,
                command,
                label,
                day: input.as_of_day,
                snapshot_id,
                permissions_version,
                is_first_gap: false,
            },
            input,
        )),
    })
}

fn compile_legacy_fallback(
    compiler: &AxfCompiler<'_>,
    org: &OrgId,
    input: &OwnerCockpitInput,
) -> Result<CompiledShell, ProblemDetails> {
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
    Ok(shell)
}

/// Resolve the Owner Cockpit for a requested schema profile.
///
/// Unknown/unsupported profiles fall back to compatible read-only `LegacyV1` output without
/// attaching new drilldown action targets. In `SignalTargetsV2`, each signal receives its own
/// economic period bounds, typed comparison state, and permission-gated action target(s).
/// Targets require a verified snapshot id, confirmed `permissions_version`, unrestricted scope,
/// and action-level PDP approval, and are never parsed from narrative text.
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

    if parse_cockpit_profile(raw_profile) != Some(CockpitProfile::SignalTargetsV2) {
        return compile_legacy_fallback(compiler, org, input);
    }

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

    let active_snapshot_id = input
        .snapshot_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter(|_| !input.snapshot_unavailable);
    let confirmed_permissions = input
        .permissions_version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let targets_allowed = !input.snapshot_unavailable
        && !input.scope_restricted
        && active_snapshot_id.is_some()
        && confirmed_permissions.is_some();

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
        let (period_from, period_to) = signal_period(id, input)?;
        let (comparison, comparison_state, comparison_day) = resolve_comparison(id, value, input)?;
        let is_forecast = id == "forecast_minimum";
        let state = if input.snapshot_unavailable && is_forecast {
            SignalState::Unavailable
        } else if input.scope_restricted {
            SignalState::Restricted
        } else if is_forecast && (active_snapshot_id.is_none() || confirmed_permissions.is_none()) {
            SignalState::Unavailable
        } else if !matches!(comparison_state, SignalComparisonState::Available { .. }) {
            SignalState::MissingComparison
        } else {
            SignalState::Ready
        };

        let (first_gap, minimum, action_targets) = if targets_allowed {
            let sid = active_snapshot_id.ok_or_else(|| invalid("Missing verified snapshot id"))?;
            let pver =
                confirmed_permissions.ok_or_else(|| invalid("Missing permissions version"))?;
            let targets = build_signal_actions(compiler, id, sid, pver, input);
            if is_forecast {
                (input.first_deficit, input.minimum, targets)
            } else {
                (None, None, targets)
            }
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
                    permissions_version: confirmed_permissions.map(str::to_owned),
                    state: Some(state),
                    period: Some(SignalPeriodBounds {
                        period_from,
                        period_to,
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
