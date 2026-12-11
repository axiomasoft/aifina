use super::*;

fn rule(
    rule_id: &str,
    priority: i32,
    overrides: Option<&str>,
    axes: [&str; 5],
    account_code: &str,
) -> AccountDeterminationRule {
    AccountDeterminationRule {
        rule_id: rule_id.to_owned(),
        priority,
        overrides: overrides.map(ToOwned::to_owned),
        event: axes[0].to_owned(),
        account_role: axes[1].to_owned(),
        valuation_class: axes[2].to_owned(),
        tax_regime: axes[3].to_owned(),
        counterparty_class: axes[4].to_owned(),
        account_code: account_code.to_owned(),
        legal_ref: None,
    }
}

#[test]
fn resolves_wildcard_fallback_and_prioritized_override() -> Result<(), AccountDeterminationError> {
    let matrix = AccountDeterminationMatrix::compile(vec![
        rule(
            "rev.default",
            50,
            None,
            ["SALES_INVOICE", "REVENUE", "*", "*", "*"],
            "4000",
        ),
        rule(
            "rev.export_override",
            10,
            Some("rev.default"),
            ["SALES_INVOICE", "REVENUE", "*", "*", "EXPORT"],
            "4100",
        ),
        rule(
            "rev.merch_specific",
            50,
            None,
            ["SALES_INVOICE", "REVENUE", "MERCHANDISE", "STANDARD", "*"],
            "4010",
        ),
    ])?;

    let export_q = AccountDeterminationQuery {
        event: "SALES_INVOICE".to_owned(),
        account_role: "REVENUE".to_owned(),
        valuation_class: "SERVICE".to_owned(),
        tax_regime: "STANDARD".to_owned(),
        counterparty_class: "EXPORT".to_owned(),
    };
    let m_export = matrix.resolve(&export_q)?;
    assert_eq!(m_export.account_code, "4100");
    assert_eq!(m_export.overridden_rule_id.as_deref(), Some("rev.default"));

    let domestic_merch = AccountDeterminationQuery {
        event: "SALES_INVOICE".to_owned(),
        account_role: "REVENUE".to_owned(),
        valuation_class: "MERCHANDISE".to_owned(),
        tax_regime: "STANDARD".to_owned(),
        counterparty_class: "DOMESTIC".to_owned(),
    };
    let m_merch = matrix.resolve(&domestic_merch)?;
    assert_eq!(m_merch.account_code, "4010");
    assert_eq!(m_merch.specificity, 4);

    let fallback = AccountDeterminationQuery {
        event: "SALES_INVOICE".to_owned(),
        account_role: "REVENUE".to_owned(),
        valuation_class: "SERVICE".to_owned(),
        tax_regime: "EXEMPT".to_owned(),
        counterparty_class: "DOMESTIC".to_owned(),
    };
    assert_eq!(matrix.resolve(&fallback)?.account_code, "4000");
    Ok(())
}

#[test]
fn rejects_cycles_unknown_targets_and_ambiguous_ties() {
    let cyclic = AccountDeterminationMatrix::compile(vec![
        rule("a", 10, Some("b"), ["*", "*", "*", "*", "*"], "1000"),
        rule("b", 10, Some("a"), ["*", "*", "*", "*", "*"], "2000"),
    ]);
    assert!(matches!(
        cyclic,
        Err(AccountDeterminationError::CyclicOverride(_))
    ));

    let missing = AccountDeterminationMatrix::compile(vec![rule(
        "a",
        10,
        Some("ghost"),
        ["*", "*", "*", "*", "*"],
        "1000",
    )]);
    assert!(matches!(
        missing,
        Err(AccountDeterminationError::UnknownOverrideTarget { .. })
    ));

    let tied = AccountDeterminationMatrix::compile(vec![
        rule("r1", 100, None, ["E", "R", "*", "*", "*"], "1000"),
        rule("r2", 100, None, ["E", "R", "*", "*", "*"], "2000"),
    ]);
    assert!(tied.is_ok());
    if let Ok(matrix) = tied {
        let err = matrix.resolve(&AccountDeterminationQuery {
            event: "E".to_owned(),
            account_role: "R".to_owned(),
            valuation_class: "V".to_owned(),
            tax_regime: "T".to_owned(),
            counterparty_class: "C".to_owned(),
        });
        assert!(matches!(
            err,
            Err(AccountDeterminationError::AmbiguousMatch { .. })
        ));
    }
}
