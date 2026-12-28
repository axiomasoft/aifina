use super::*;
use crate::domain::account_determination::AccountDeterminationRule;

fn stamp() -> PackAuditStamp {
    PackAuditStamp {
        pinned_pack_sha256: "a".repeat(64),
        calc_wasm_sha256: Some("b".repeat(64)),
        rule_trace_sha256: "c".repeat(64),
    }
}

#[test]
fn enforces_debit_equals_credit_per_currency_and_stamps_pack() -> Result<(), BalancedPostingError> {
    let usd = CurrencyCode::USD;
    let eur = CurrencyCode::EUR;
    let balanced = BalancedPostingBatch::verify_and_stamp(
        vec![
            DeclarativePostingLeg {
                account_code: "1200".to_owned(),
                account_role: "AR".to_owned(),
                side: PostingSide::Debit,
                amount: Money::new(11_500, usd).map_err(|_| BalancedPostingError::Overflow)?,
                tax_grid_tags: vec!["+SALES_GROSS".to_owned()],
                rule_id: "sales.std".to_owned(),
            },
            DeclarativePostingLeg {
                account_code: "4000".to_owned(),
                account_role: "REVENUE".to_owned(),
                side: PostingSide::Credit,
                amount: Money::new(10_000, usd).map_err(|_| BalancedPostingError::Overflow)?,
                tax_grid_tags: vec!["+SALES_NET".to_owned()],
                rule_id: "sales.std".to_owned(),
            },
            DeclarativePostingLeg {
                account_code: "2200".to_owned(),
                account_role: "OUTPUT_TAX".to_owned(),
                side: PostingSide::Credit,
                amount: Money::new(1_500, usd).map_err(|_| BalancedPostingError::Overflow)?,
                tax_grid_tags: vec!["+TAX_OUT".to_owned()],
                rule_id: "sales.std".to_owned(),
            },
        ],
        stamp(),
    )?;
    assert_eq!(balanced.totals_by_currency().get(&usd), Some(&11_500));
    assert_eq!(balanced.audit_stamp().pinned_pack_sha256.len(), 64);

    let unbalanced = BalancedPostingBatch::verify_and_stamp(
        vec![
            DeclarativePostingLeg {
                account_code: "1200".to_owned(),
                account_role: "AR".to_owned(),
                side: PostingSide::Debit,
                amount: Money::new(10_000, usd).map_err(|_| BalancedPostingError::Overflow)?,
                tax_grid_tags: vec![],
                rule_id: "sales.bad".to_owned(),
            },
            DeclarativePostingLeg {
                account_code: "4000".to_owned(),
                account_role: "REVENUE".to_owned(),
                side: PostingSide::Credit,
                amount: Money::new(10_000, eur).map_err(|_| BalancedPostingError::Overflow)?,
                tax_grid_tags: vec![],
                rule_id: "sales.bad".to_owned(),
            },
        ],
        stamp(),
    );
    assert!(matches!(
        unbalanced,
        Err(BalancedPostingError::UnbalancedCurrency { .. })
    ));
    Ok(())
}

#[test]
fn resolves_semantic_pairs_through_account_determination() -> Result<(), BalancedPostingError> {
    let matrix = AccountDeterminationMatrix::compile(vec![
        AccountDeterminationRule {
            rule_id: "ar.default".to_owned(),
            priority: 10,
            overrides: None,
            event: "SALES_INVOICE".to_owned(),
            account_role: "AR_CUSTOMER".to_owned(),
            valuation_class: "*".to_owned(),
            tax_regime: "*".to_owned(),
            counterparty_class: "*".to_owned(),
            account_code: "1200".to_owned(),
            legal_ref: None,
        },
        AccountDeterminationRule {
            rule_id: "rev.default".to_owned(),
            priority: 10,
            overrides: None,
            event: "SALES_INVOICE".to_owned(),
            account_role: "REVENUE_MERCHANDISE".to_owned(),
            valuation_class: "MERCHANDISE".to_owned(),
            tax_regime: "STANDARD".to_owned(),
            counterparty_class: "DOMESTIC".to_owned(),
            account_code: "4010".to_owned(),
            legal_ref: None,
        },
    ])?;

    let batch = BalancedPostingBatch::from_semantic_pairs(
        &matrix,
        "SALES_INVOICE",
        "MERCHANDISE",
        "STANDARD",
        "DOMESTIC",
        &[
            SemanticPostingPair {
                debit_role: "AR_CUSTOMER".to_owned(),
                credit_role: "REVENUE_MERCHANDISE".to_owned(),
                amount: Money::new(50_000, CurrencyCode::USD)
                    .map_err(|_| BalancedPostingError::Overflow)?,
                tax_grid_tags: vec!["+SALES_GROSS".to_owned()],
                rule_id: "sales.goods".to_owned(),
            },
            SemanticPostingPair {
                debit_role: "AR_CUSTOMER".to_owned(),
                credit_role: "REVENUE_MERCHANDISE".to_owned(),
                amount: Money::new(1, CurrencyCode::USD)
                    .map_err(|_| BalancedPostingError::Overflow)?,
                tax_grid_tags: vec![],
                rule_id: "sales.next".to_owned(),
            },
        ],
        stamp(),
    )?;
    assert_eq!(batch.legs().len(), 4);
    for [debit, credit] in batch.legs().as_chunks::<2>().0 {
        assert_eq!(debit.account_code, "1200");
        assert_eq!(credit.account_code, "4010");
    }
    assert_eq!(batch.legs()[2].rule_id, "sales.next");
    assert_eq!(batch.legs()[2].amount.minor, 1);
    assert!(batch.legs()[2].tax_grid_tags.is_empty());
    assert_eq!(
        batch.totals_by_currency().get(&CurrencyCode::USD),
        Some(&50_001)
    );
    Ok(())
}
