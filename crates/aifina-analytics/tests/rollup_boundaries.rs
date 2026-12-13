//! Independent boundary tables for journal selection, settlement grain and disclosure.
#![forbid(unsafe_code)]
use aifina_analytics::{
    planner::{expand_bifurcate_rollup::*, semantic_query_v2::*},
    rollup::lambda_tail_merger::{LambdaTailPlan, stripe_for_sequence},
    security::sealed_contour_projector::*,
    turnover::Turnover,
};
use aifina_core::{AccountId, BusinessDate, CurrencyCode, Money, OrgId, PartyId, PrefixedUlid};
use aifina_ports::QueryRequest;
use serde_json::json;

type Check = Result<(), Box<dyn std::error::Error>>;
const USD: CurrencyCode = CurrencyCode::USD;
const EUR: CurrencyCode = CurrencyCode::EUR;

#[test]
fn peers_are_atomic_at_both_ends_of_the_sequence_space() {
    const MAX: u64 = u64::MAX;
    assert_eq!(
        (0..=17).map(stripe_for_sequence).collect::<Vec<_>>(),
        [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 0, 1]
    );
    assert_eq!(stripe_for_sequence(MAX), 15);
    let prefix = [
        (0, '!'),
        (1, 'A'),
        (2, 'B'),
        (2, 'C'),
        (3, 'D'),
        (MAX - 1, 'E'),
        (MAX, 'F'),
        (MAX, 'G'),
    ];
    let raw = prefix.map(|(i, ch)| (i, ch.to_ascii_lowercase()));
    for (w, h, want) in [
        (0, 0, ""),
        (MAX, 0, ""),
        (0, 1, "a"),
        (0, 2, "abc"),
        (1, 2, "Abc"),
        (2, 1, "A"),
        (2, 2, "ABC"),
        (2, 3, "ABCd"),
        (3, 2, "ABC"),
        (0, MAX, "abcdefg"),
        (MAX - 1, MAX, "ABCDEfg"),
        (MAX, MAX - 1, "ABCDE"),
        (MAX, MAX, "ABCDEFG"),
    ] {
        let plan = LambdaTailPlan::new(w, h);
        for _ in 0..2 {
            assert_eq!(
                plan.merge(prefix, raw).collect::<String>(),
                want,
                "w={w} h={h}"
            );
        }
    }
}

#[test]
fn settlement_grain_precedes_parent_totals() -> Check {
    let org = OrgId::from_parts(0, 0, 1);
    let account = AccountId::from_parts(0, 0, 1);
    let row = |contract, minor, currency| -> Result<_, Box<dyn std::error::Error>> {
        Ok(SettlementMovement {
            org: org.clone(),
            account: account.clone(),
            party: PartyId::from_parts(0, 0, 2),
            contract: Some(PrefixedUlid::from_parts("cnt", 0, 0, contract)?),
            amount: Money::new(minor, currency)?,
        })
    };
    let run =
        |grain, kind, rows: Vec<_>| expand_bifurcate_rollup(&org, &account, grain, kind, rows);
    use AccountKind::*;
    use SettlementGrain::*;
    // Fixed seed 0. Opposing fragments on each contract cancel before splitting.
    for i in 0..500_i64 {
        let dr = 15_000_000 + i * 31;
        let cr = 10_000_000 + i * 47;
        let rows = || -> Result<_, Box<dyn std::error::Error>> {
            let mut rows = vec![
                row(1, dr + 97, USD)?,
                row(2, 53, USD)?,
                row(1, -97, USD)?,
                row(2, -cr - 53, USD)?,
                row(1, -11, EUR)?,
                row(3, 13, USD)?,
                row(3, -13, USD)?,
            ];
            rows.rotate_left(usize::try_from(i % 7)?);
            if i % 2 == 1 {
                rows.reverse();
            }
            Ok(rows)
        };
        for (grain, kind, debit, credit, warning) in [
            (Contract, ActivePassive, dr, cr, None),
            (Party, ActivePassive, dr - cr, 0, None),
            (Contract, Active, dr - cr, 0, Some("SYS_ACTIVE_RED_SALDO")),
            (Contract, Passive, 0, cr - dr, Some("SYS_PASSIVE_RED_SALDO")),
        ] {
            let totals = run(grain, kind, rows()?)?;
            assert_eq!(totals.len(), 2);
            assert_eq!(
                totals[&USD],
                Balance {
                    dr: debit,
                    cr: credit,
                    warning
                },
                "case {i} {grain:?} {kind:?}"
            );
            if kind == ActivePassive {
                assert_eq!(
                    totals[&EUR],
                    Balance {
                        dr: 0,
                        cr: 11,
                        warning: None
                    },
                    "case {i}"
                );
            }
        }
    }
    assert!(run(Contract, ActivePassive, vec![])?.is_empty());
    for (index, error) in [
        (0, "ERR_SETTLEMENT_GRAIN"),
        (1, "ERR_SETTLEMENT_SCOPE"),
        (2, "ERR_SETTLEMENT_SCOPE"),
    ] {
        let mut bad = row(1, 1, USD)?;
        bad.contract = None;
        if index == 1 {
            bad.org = OrgId::from_parts(0, 0, 3);
        }
        if index == 2 {
            bad.account = AccountId::from_parts(0, 0, 4);
        }
        assert_eq!(
            run(Contract, ActivePassive, vec![row(1, 9, USD)?, bad]),
            Err(error)
        );
    }
    Ok(())
}

#[test]
fn scoped_plan_and_pinned_cursor_boundaries() -> Check {
    let mut q = QueryRequest {
        view_key: "analytics.turnover".into(),
        filters: json!({"period":{"start":"2024-02-29","end":"2024-03-01"},"currency":"USD","bookCode":"MGMT"}),
        cursor: None,
        limit: 1,
    };
    assert_eq!(canonical_request(&q)?,br#"{"cursor":null,"filters":{"bookCode":"MGMT","currency":"USD","period":{"end":"2024-03-01","start":"2024-02-29"}},"limit":1,"viewKey":"analytics.turnover"}"#);
    let compile = |q: &QueryRequest, metric| {
        SemanticQueryPlan::compile(q, metric, AccountingLayer::Bu, PeriodAccess::Scoped)
    };
    use PeriodInput::*;
    for (date, simple, balance) in [
        ("2024-02-28", None, Some(Opening)),
        ("2024-02-29", Some(Movement), Some(Movement)),
        ("2024-03-01", Some(Movement), Some(Movement)),
        ("2024-03-02", None, None),
    ] {
        let day = BusinessDate::parse(date)?;
        assert_eq!(compile(&q, Metric::Simple)?.classify_date(day), simple);
        assert_eq!(
            compile(&q, Metric::PeriodBalance)?.classify_date(day),
            balance
        );
    }
    for (seq, want) in [
        ("0", Some(0)),
        ("17", Some(17)),
        ("-1", None),
        ("18", None),
        ("18446744073709551615", None),
    ] {
        q.cursor = Some(format!("{seq}/1/|org_01J00000000000000000000001"));
        let r = Turnover::compile(&q)?.horizon(17);
        if let Some(n) = want {
            assert_eq!(r?, n);
        } else {
            let e = r.expect_err("bad horizon");
            assert_eq!(
                (e.status, e.code.as_str()),
                (400, "aifina.validation.invalid_payload")
            );
        }
    }
    q.cursor = Some("17/1/|bad".into());
    assert_eq!(compile(&q, Metric::Simple), Err("ERR_QUERY_CURSOR"));
    q.limit = 0;
    assert_eq!(compile(&q, Metric::Simple), Err("ERR_QUERY_PAGE_LIMIT"));
    for end in ["2024-02-28", "2024-02-30", ""] {
        q.filters["period"]["end"] = json!(end);
        assert_eq!(compile(&q, Metric::Simple), Err("ERR_QUERY_PERIOD"));
    }
    q.filters = json!({});
    assert_eq!(
        compile(&q, Metric::Simple),
        Err(ERR_QUERY_PERIOD_SCOPE_REQUIRED)
    );
    Ok(())
}

#[test]
fn disclosure_uses_distinct_nonzero_net_contributors() -> Check {
    let org = OrgId::from_parts(0, 0, 1);
    let fact = |id, n, visible| -> Result<_, Box<dyn std::error::Error>> {
        Ok(Contribution {
            org: org.clone(),
            contributor: PrefixedUlid::from_parts("pty", 0, 0, id)?,
            amount: Money::new(n, USD)?,
            visible,
        })
    };
    use PartialPolicy::*;
    let partial = |facts: &[Contribution]| project(&org, USD, SealedContourPartial, facts);
    assert_eq!(partial(&[])?, Projection::Complete(Money::zero(USD)));
    for (peak, expected) in [
        (4, None),
        (3, Some(2)),
        (2, Some(1)),
        (0, None),
        (-3, Some(-4)),
    ] {
        let mut facts = vec![
            fact(0, 41, true)?,
            fact(1, peak, false)?,
            fact(2, 1, false)?,
            fact(3, -2, false)?,
            fact(4, 17, false)?,
            fact(4, -17, false)?,
        ];
        assert_eq!(
            partial(&facts)?,
            Projection::Partial {
                visible: Money::new(41, USD)?,
                sealed: expected.map(|n| Money::new(n, USD)).transpose()?
            }
        );
        facts[0].amount = Money::new(41, EUR)?;
        let e = project(&org, USD, RejectOnPartial, &facts).expect_err("scope before currency");
        assert_eq!(
            (e.status, e.code.as_str(), e.problem_type.as_str()),
            (
                403,
                "aifina.security.rls_violation",
                "urn:axioma:problem:security:rls-violation"
            )
        );
        assert_eq!(
            partial(&facts).expect_err("currency").code,
            "aifina.validation.money_scale_invalid"
        );
        facts[1].org = OrgId::from_parts(0, 0, 9);
        assert_eq!(
            partial(&facts).expect_err("foreign").code,
            "aifina.security.rls_violation"
        );
    }
    Ok(())
}
