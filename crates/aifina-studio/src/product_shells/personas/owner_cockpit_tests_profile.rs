//! Regression tests for L08b cockpit actions, periods, auth gates, month boundary, and recovery.
use super::super::*;

fn base_cockpit_input(
    snapshot_id: Option<&str>,
    permissions_version: Option<&str>,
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
        permissions_version: permissions_version.map(str::to_owned),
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

fn e10_comparison() -> Result<OwnerComparisonInput, ProblemDetails> {
    let rub = |m| WireMoney::new(m, CurrencyCode::RUB);
    Ok(OwnerComparisonInput::Available {
        prior_day: BusinessDate::new(2026, 12, 14).map_err(invalid)?,
        measures: OwnerMeasures {
            free_cash: rub(48_500_000),
            tax_reserve: rub(18_000_000),
            profit_mtd: rub(14_000_000),
            forecast_minimum: rub(-10_000_000),
            overdue_receivables: rub(0),
        },
    })
}

#[test]
fn cockpit_emits_five_actions_distinct_periods_and_sequential_recovery()
-> Result<(), ProblemDetails> {
    let compiler = AxfCompiler {
        persona: ShellPersona::Owner,
        eligible: &|_| true,
        pdp: &|_| true,
        in_budget: &|_| true,
    };
    let org = OrgId::from_parts(1, 0, 10);
    let rub = |m| WireMoney::new(m, CurrencyCode::RUB);

    // 1. s7 (p7): all 5 signals carry actions; forecast has 26 Dec & 28 Dec; periods match economics.
    let s7_in = base_cockpit_input(
        Some("s7"),
        Some("p7"),
        Some((26, -2_000_000)),
        Some((28, -12_000_000)),
        e10_comparison()?,
    )?;
    let s7 = owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &s7_in)?;

    for (id, expected_action, expected_cmd) in [
        ("free_cash", "open_free_cash", "cash.open_balances"),
        ("tax_reserve", "open_tax_reserve", "tax.open_reserve"),
        ("profit_mtd", "open_profit_mtd", "analytics.open_profit_mtd"),
        (
            "overdue_receivables",
            "open_overdue_receivables",
            "debts.open_overdue",
        ),
    ] {
        let primary = signal_data(&s7, id)
            .details
            .as_deref()
            .expect("details")
            .action_targets
            .as_ref()
            .expect("actions")
            .primary
            .as_ref()
            .expect("primary action");
        assert_eq!(primary.action_id, expected_action);
        assert_eq!(primary.command, expected_cmd);
        assert_eq!(primary.snapshot_id, "s7");
        assert_eq!(primary.permissions_version.as_deref(), Some("p7"));
    }

    // Distinct economic period bounds per signal.
    let free_period = signal_data(&s7, "free_cash")
        .details
        .as_deref()
        .unwrap()
        .period
        .as_ref()
        .unwrap();
    assert_eq!(
        free_period.period_from,
        BusinessDate::new(2026, 12, 21).map_err(invalid)?
    );
    assert_eq!(
        free_period.period_to,
        BusinessDate::new(2026, 12, 21).map_err(invalid)?
    );
    let profit_period = signal_data(&s7, "profit_mtd")
        .details
        .as_deref()
        .unwrap()
        .period
        .as_ref()
        .unwrap();
    assert_eq!(
        profit_period.period_from,
        BusinessDate::new(2026, 12, 1).map_err(invalid)?
    );
    assert_eq!(
        profit_period.period_to,
        BusinessDate::new(2026, 12, 21).map_err(invalid)?
    );
    let min_period = signal_data(&s7, "forecast_minimum")
        .details
        .as_deref()
        .unwrap()
        .period
        .as_ref()
        .unwrap();
    assert_eq!(
        min_period.period_from,
        BusinessDate::new(2026, 12, 21).map_err(invalid)?
    );
    assert_eq!(
        min_period.period_to,
        BusinessDate::new(2027, 1, 20).map_err(invalid)?
    );

    // Forecast gap targets: 26 Dec and 28 Dec on s7.
    let t7 = signal_data(&s7, "forecast_minimum")
        .details
        .as_deref()
        .unwrap()
        .action_targets
        .as_ref()
        .unwrap();
    assert_eq!(
        t7.first_gap.as_ref().unwrap().day,
        BusinessDate::new(2026, 12, 26).map_err(invalid)?
    );
    assert_eq!(
        t7.first_gap.as_ref().unwrap().label,
        "Показать платежи на 26 декабря"
    );
    assert_eq!(
        t7.minimum.as_ref().unwrap().day,
        BusinessDate::new(2026, 12, 28).map_err(invalid)?
    );
    assert_eq!(
        t7.minimum.as_ref().unwrap().label,
        "Показать платежи на 28 декабря"
    );
    assert_eq!(
        signal_data(&s7, "free_cash")
            .details
            .as_deref()
            .unwrap()
            .comparison_state,
        Some(SignalComparisonState::Available {
            day: BusinessDate::new(2026, 12, 14).map_err(invalid)?,
            value: rub(48_500_000),
            delta: rub(-6_500_000),
        })
    );

    // 2. s7 becomes unavailable -> halt drilldown without substituting s8.
    let mut halted_in = s7_in.clone();
    halted_in.snapshot_unavailable = true;
    let halted = owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &halted_in)?;
    for id in [
        "free_cash",
        "tax_reserve",
        "profit_mtd",
        "forecast_minimum",
        "overdue_receivables",
    ] {
        assert!(
            signal_data(&halted, id)
                .details
                .as_deref()
                .unwrap()
                .action_targets
                .is_none()
        );
    }
    assert_eq!(
        signal_data(&halted, "forecast_minimum")
            .details
            .as_deref()
            .unwrap()
            .state,
        Some(SignalState::Unavailable)
    );

    // 3. Compatible read (legacy.v1 and unknown profile) stays readable with zero new actions.
    for prof in ["legacy.v1", "unknown.profile.v99"] {
        let fb = owner_cockpit_for_profile(&compiler, &org, Some(prof), &halted_in)?;
        let fb_wire = serde_json::to_string(&fb).map_err(invalid)?;
        assert!(!fb_wire.contains("open_first_gap"));
        assert!(!fb_wire.contains("cash.open_due"));
    }

    // 4. Full refresh to s8 with updated permissions p8: both dates 28 Dec, zero stale s7/26 Dec.
    let s8_in = base_cockpit_input(
        Some("s8"),
        Some("p8"),
        Some((28, -12_000_000)),
        Some((28, -12_000_000)),
        e10_comparison()?,
    )?;
    let s8 = owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &s8_in)?;
    let t8 = signal_data(&s8, "forecast_minimum")
        .details
        .as_deref()
        .unwrap()
        .action_targets
        .as_ref()
        .unwrap();
    assert_eq!(t8.first_gap.as_ref().unwrap().snapshot_id, "s8");
    assert_eq!(
        t8.first_gap
            .as_ref()
            .unwrap()
            .permissions_version
            .as_deref(),
        Some("p8")
    );
    assert_eq!(
        t8.first_gap.as_ref().unwrap().day,
        t8.minimum.as_ref().unwrap().day
    );
    assert_eq!(
        t8.first_gap.as_ref().unwrap().label,
        "Показать платежи на 28 декабря"
    );
    let s8_wire = serde_json::to_string(&s8).map_err(invalid)?;
    assert!(!s8_wire.contains("\"s7\""));
    assert!(!s8_wire.contains("26 декабря"));
    Ok(())
}

#[test]
fn cockpit_guards_permissions_month_boundary_currency_and_restricted_pdp()
-> Result<(), ProblemDetails> {
    let org = OrgId::from_parts(1, 0, 10);
    let compiler = AxfCompiler {
        persona: ShellPersona::Owner,
        eligible: &|_| true,
        pdp: &|_| true,
        in_budget: &|_| true,
    };

    // Missing permissions_version suppresses ALL action targets even with snapshot_id.
    let no_pver = base_cockpit_input(
        Some("s7"),
        None,
        Some((26, -2_000_000)),
        Some((28, -12_000_000)),
        e10_comparison()?,
    )?;
    let out_no_pver =
        owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &no_pver)?;
    for id in [
        "free_cash",
        "tax_reserve",
        "profit_mtd",
        "forecast_minimum",
        "overdue_receivables",
    ] {
        assert!(
            signal_data(&out_no_pver, id)
                .details
                .as_deref()
                .unwrap()
                .action_targets
                .is_none()
        );
    }
    assert_eq!(
        signal_data(&out_no_pver, "forecast_minimum")
            .details
            .as_deref()
            .unwrap()
            .state,
        Some(SignalState::Unavailable)
    );

    // Action-level PDP denial hides drilldown action while keeping visible KPI card intact.
    let action_denied_compiler = AxfCompiler {
        persona: ShellPersona::Owner,
        eligible: &|_| true,
        pdp: &|id| {
            id != "open_first_gap"
                && id != "open_minimum"
                && id != "tax_reserve"
                && id != "tax_reserve_card"
        },
        in_budget: &|_| true,
    };
    let s7_in = base_cockpit_input(
        Some("s7"),
        Some("p7"),
        Some((26, -2_000_000)),
        Some((28, -12_000_000)),
        OwnerComparisonInput::Disabled {
            reason: "comparison_disabled",
        },
    )?;
    let denied_shell = owner_cockpit_for_profile(
        &action_denied_compiler,
        &org,
        Some("signal_targets.v2"),
        &s7_in,
    )?;
    assert!(denied_shell.bindings.contains_key("forecast_minimum"));
    assert!(
        signal_data(&denied_shell, "forecast_minimum")
            .details
            .as_deref()
            .unwrap()
            .action_targets
            .is_none()
    );
    let denied_wire = serde_json::to_string(&denied_shell).map_err(invalid)?;
    assert!(!denied_wire.contains("18000000"));
    assert!(!denied_wire.contains("open_tax_reserve"));

    // Restore permission -> action targets reappear with p8.
    let mut restored_in = s7_in.clone();
    restored_in.permissions_version = Some("p8".into());
    let restored =
        owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &restored_in)?;
    assert!(
        signal_data(&restored, "forecast_minimum")
            .details
            .as_deref()
            .unwrap()
            .action_targets
            .is_some()
    );

    // Scope restricted suppresses ALL action targets even when PDP permits.
    let mut restricted_in = s7_in.clone();
    restricted_in.scope_restricted = true;
    let restricted =
        owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &restricted_in)?;
    for id in [
        "free_cash",
        "tax_reserve",
        "profit_mtd",
        "forecast_minimum",
        "overdue_receivables",
    ] {
        assert!(
            signal_data(&restricted, id)
                .details
                .as_deref()
                .unwrap()
                .action_targets
                .is_none()
        );
    }

    // Month boundary (Jan 4 vs Dec 28) disables profit_mtd delta with explicit reason.
    let mut cross_month = s7_in.clone();
    cross_month.as_of_day = BusinessDate::new(2027, 1, 4).map_err(invalid)?;
    cross_month.period_from = BusinessDate::new(2027, 1, 4).map_err(invalid)?;
    cross_month.period_to = BusinessDate::new(2027, 2, 3).map_err(invalid)?;
    cross_month.first_deficit = None;
    cross_month.minimum = None;
    cross_month.comparison = OwnerComparisonInput::Available {
        prior_day: BusinessDate::new(2026, 12, 28).map_err(invalid)?,
        measures: OwnerMeasures {
            free_cash: WireMoney::new(48_500_000, CurrencyCode::RUB),
            tax_reserve: WireMoney::new(18_000_000, CurrencyCode::RUB),
            profit_mtd: WireMoney::new(14_000_000, CurrencyCode::RUB),
            forecast_minimum: WireMoney::new(-10_000_000, CurrencyCode::RUB),
            overdue_receivables: WireMoney::new(0, CurrencyCode::RUB),
        },
    };
    let cm_out =
        owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &cross_month)?;
    let pmtd = signal_data(&cm_out, "profit_mtd")
        .details
        .as_deref()
        .unwrap();
    assert_eq!(
        pmtd.period.as_ref().unwrap().period_from,
        BusinessDate::new(2027, 1, 1).map_err(invalid)?
    );
    assert_eq!(
        pmtd.comparison_state,
        Some(SignalComparisonState::Unavailable {
            reason: "cross_month_period_incomparable",
        })
    );
    assert!(signal_data(&cm_out, "profit_mtd").comparison.is_none());
    assert!(signal_data(&cm_out, "free_cash").comparison.is_some());

    // EUR mismatch fails closed (never summed into RUB).
    let mut eur_in = s7_in.clone();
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

    // Separate disabled comparison has zero fake value.
    let disabled = owner_cockpit_for_profile(&compiler, &org, Some("signal_targets.v2"), &s7_in)?;
    assert!(signal_data(&disabled, "free_cash").comparison.is_none());
    assert_eq!(
        signal_data(&disabled, "free_cash")
            .details
            .as_deref()
            .unwrap()
            .comparison_state,
        Some(SignalComparisonState::Disabled {
            reason: "comparison_disabled"
        })
    );
    Ok(())
}
