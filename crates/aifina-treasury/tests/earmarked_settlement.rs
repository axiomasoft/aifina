//! Independent allocation and bank-page expectations for protected receipts.
use aifina_core::{CurrencyCode, Money, OrgId, PaymentId, PrefixedUlid, RoundingMode};
use aifina_ledger::domain::settlement::TelescopicVatAllocator as Allocator;
use aifina_ports::RawBankStatementEntry;
use aifina_treasury::{
    categorizer::rule_engine::{Category, L2RuleEngine, RuleFacts},
    dedup::{DedupError, StatementDedupEngine, StatementScope, poll},
    forecast::{
        CashGapForecastQuery,
        free_cash_b0::{CashPosition, FreeCashB0Calculator},
    },
    payment_calendar::AccountRestriction,
};
use serde_json::json;
type Check = Result<(), Box<dyn std::error::Error>>;

#[test]
fn split_advance_and_cost_residuals() -> Check {
    let rub = |n| Money::new(n, CurrencyCode::RUB);
    for (open, vat, take, expect) in [
        (366000000, 66000000, 61000000, 11000000),
        (305000000, 55000000, 122000000, 22000000),
        (183000000, 33000000, 183000000, 33000000),
        (6, 3, 1, 1),
        (5, 2, 1, 0),
        (4, 2, 1, 1),
        (3, 1, 3, 1),
    ] {
        let slice =
            Allocator::allocate_vat_slice(rub(take)?, rub(open)?, rub(vat)?, RoundingMode::HalfUp)?;
        assert_eq!((slice.minor, slice.currency), (expect, CurrencyCode::RUB));
    }
    let costs = Allocator::allocate_batch_shares(rub(700000001)?, &[("b", 1), ("a", 1)])?;
    assert_eq!((costs["a"].minor, costs["b"].minor), (350000001, 350000000));
    for n in [-1, 0, 366000001] {
        let e = Allocator::allocate_vat_slice(
            rub(n)?,
            rub(366000000)?,
            rub(66000000)?,
            RoundingMode::HalfUp,
        )
        .unwrap_err();
        assert_eq!(
            (e.status, e.code.as_str()),
            (422, "aifina.ledger.invalid_telescopic_slice")
        );
    }
    let e = Allocator::allocate_vat_slice(
        Money::new(1, CurrencyCode::EUR)?,
        rub(1)?,
        rub(1)?,
        RoundingMode::HalfUp,
    )
    .unwrap_err();
    assert_eq!(
        (e.status, e.code.as_str()),
        (422, "aifina.ledger.currency_mismatch")
    );
    Ok(())
}

#[test]
fn overlapping_bank_pages_keep_one_settlement_and_no_free_cash() -> Check {
    let currency = CurrencyCode::RUB;
    let query = CashGapForecastQuery {
        currency,
        as_of_day: "2026-04-30".parse()?,
        horizon_days: 30,
    };
    let scope = StatementScope {
        org: OrgId::from_parts(1, 0, 1),
        account: PaymentId::from_parts(1, 0, 2).into(),
    };
    let facts = RuleFacts {
        restricted_external: true,
        ..Default::default()
    };
    for seed in 0..500_u64 {
        let late = seed % 2 == 1;
        let day = if late { "2026-04-16" } else { "2026-04-14" };
        let partial = seed.is_multiple_of(3);
        let n = if partial { "40" } else { "100" };
        let mut rows = vec![];
        let mut identity = None;
        // A provider can repeat any prefix, including a stale hold after finality.
        for step in 0..10 {
            let held = step == 0 || (step != 9 && seed & (1 << step) != 0);
            let purpose = if step == 8 { "altered" } else { "agreed" };
            let entry: RawBankStatementEntry = serde_json::from_value(
                json!({"externalEntryId":format!("fee-{seed}"),
                "status":if held{"PENDING_HOLD"}else{"POSTED_SETTLED"},"bookingDate":if held{"2026-04-14"}else{day},
                "amount":{"minor":n,"currency":"RUB"},"isCredit":false,"counterpartyInn":"7707083893","counterpartyName":"Bank","purpose":purpose,"occurrenceSeq":0}),
            )?;
            if !held && (partial || purpose == "altered") {
                assert!(matches!(
                    L2RuleEngine::categorize(&entry, &facts),
                    Category::Violation("IGK_EXTERNAL_VIOLATION")
                ));
            }
            let mut page = vec![entry];
            if (seed + step) % 2 == 1 {
                page = poll::align(&scope, &rows, &page)?.entries;
            }
            rows =
                StatementDedupEngine::merge(&scope, &rows, &page, || PaymentId::generate().into())?;
            assert_eq!(rows.len(), 1, "seed {seed}, step {step}");
            let id = identity.get_or_insert_with(|| rows[0].id.to_string());
            assert_eq!(rows[0].id.as_str(), id, "seed {seed}, step {step}");
            if step == 0 {
                assert!(!rows[0].needs_posting());
            }
        }
        let row = &rows[0];
        assert!(row.needs_posting());
        assert_eq!(row.entry.booking_date.to_string(), day);
        assert_eq!(row.entry.amount.minor, if partial { 40 } else { 100 });
        let account = CashPosition {
            account_id: scope.account.clone(),
            ledger_code: if late { "51.1" } else { "55.ИГК" }.into(),
            fin_cash_scope: true,
            restriction: AccountRestriction::Earmarked(PrefixedUlid::from_parts(
                "cnt", 1, 0, seed,
            )?),
            balance: Money::new(366000000 - row.entry.amount.minor, currency)?,
            frozen: Money::zero(currency),
        };
        let (free, _) = FreeCashB0Calculator::calculate(&query, &[account])?;
        assert_eq!(free.minor, 0, "seed {seed}");
        let mut changed = row.entry.clone();
        changed.amount = Money::new(101, currency)?;
        assert!(matches!(
            StatementDedupEngine::merge(&scope, &rows, &[changed], || PaymentId::generate().into()),
            Err(DedupError::Conflict)
        ));
    }
    Ok(())
}
