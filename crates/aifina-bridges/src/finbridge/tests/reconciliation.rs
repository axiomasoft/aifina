use super::{snapshot::*, *};
use aifina_core::{CurrencyCode, MoneyError, OrgId, TenantId, WireMoney};

fn checkpoint(scope: &AccountingScope, ar: i64, cash: i64) -> BalanceCheckpoint {
    BalanceCheckpoint {
        scope: scope.clone(),
        cursor: 10450,
        open_ar: WireMoney::new(ar, CurrencyCode::RUB),
        unapplied_cash: WireMoney::new(cash, CurrencyCode::RUB),
    }
}

fn row(scope: &AccountingScope, effect: BalanceEffect) -> BalanceRow<'_> {
    BalanceRow {
        scope,
        origin: "finbridge",
        cursor: 10450,
        currency: CurrencyCode::RUB,
        effect,
    }
}

#[test]
fn both_accounts_reconcile_at_same_seller_watermark() {
    let scope = owner();
    let other_org = AccountingScope {
        org_id: OrgId::parse("org_01ARZ3NDEKTSV4RRFFQ69G5FAW").unwrap(),
        ..scope.clone()
    };
    let other_tenant = AccountingScope {
        tenant_id: TenantId::parse("ten_01ARZ3NDEKTSV4RRFFQ69G5FAW").unwrap(),
        ..scope.clone()
    };
    for (ar, cash, delta_ar, delta_cash) in [(110, 80, 0, 0), (111, 80, 1, 0), (110, 79, 0, -1)] {
        let balance = reconcile(
            checkpoint(&scope, ar, cash),
            [
                row(&scope, BalanceEffect::Ar(120)),
                row(&scope, BalanceEffect::NetFx(15)),
                row(&scope, BalanceEffect::Cash(72)),
                row(&scope, BalanceEffect::OpenQuarantine { ar: 5, cash: 8 }),
                BalanceRow {
                    origin: "bank",
                    ..row(&scope, BalanceEffect::Ar(500))
                },
                BalanceRow {
                    cursor: 10451,
                    ..row(&scope, BalanceEffect::Cash(1000))
                },
                BalanceRow {
                    currency: CurrencyCode::USD,
                    ..row(&scope, BalanceEffect::Cash(31))
                },
                row(&other_org, BalanceEffect::Ar(80)),
                row(
                    &other_tenant,
                    BalanceEffect::OpenQuarantine { ar: 8, cash: 4 },
                ),
            ],
        )
        .unwrap();
        assert_eq!(
            (
                balance.gl_ar,
                balance.net_fx,
                balance.gl_cash,
                balance.quarantine_ar,
                balance.quarantine_cash
            ),
            (120, 15, 72, 5, 8)
        );
        assert_eq!(
            (balance.delta_6201, balance.delta_6202),
            (delta_ar, delta_cash)
        );
        assert_eq!(balance.drift_detected(), delta_ar != 0 || delta_cash != 0);
    }
}

#[test]
fn reconciliation_rejects_out_of_range_aggregates_and_final_deltas() {
    let scope = owner();
    for (ar, cash, effects) in [
        (i64::MAX, 0, vec![BalanceEffect::Ar(-1)]),
        (0, i64::MIN, vec![BalanceEffect::Cash(1)]),
        (
            0,
            0,
            vec![BalanceEffect::Ar(i64::MAX), BalanceEffect::Ar(1)],
        ),
    ] {
        assert!(matches!(
            reconcile(
                checkpoint(&scope, ar, cash),
                effects.into_iter().map(|e| row(&scope, e))
            ),
            Err(ProjectionError::Money(MoneyError::Overflow))
        ));
    }
    let balance = reconcile(
        checkpoint(&scope, i64::MAX, 0),
        [
            row(&scope, BalanceEffect::Ar(i64::MAX)),
            row(&scope, BalanceEffect::Ar(1)),
            row(&scope, BalanceEffect::Ar(-1)),
        ],
    )
    .unwrap();
    assert!(!balance.drift_detected());
}

#[test]
fn empty_stream_requires_a_valid_watermark() {
    let scope = owner();
    let mut at = checkpoint(&scope, 0, 0);
    at.cursor = 0;
    assert!(!reconcile(at, []).unwrap().drift_detected());
    let mut invalid = checkpoint(&scope, 0, 0);
    invalid.cursor = -1;
    assert!(matches!(
        reconcile(invalid, []),
        Err(ProjectionError::State(_))
    ));
}
