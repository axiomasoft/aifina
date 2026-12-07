//! Fast domain tests for CoA profile parsing, expanded per-contract settlement balances,
//! wire `Money` validation, overflow guards, and explicit `RoundingMode` allocation.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use aifina_core::{
    CurrencyCode, MAX_GL_MINOR, Money, PartyId, PrefixedUlid, ProblemDetails, RationalRate,
    RoundingMode, scan_json_strict,
};
use aifina_ledger::domain::coa::{
    AccountKind, AccountPolicyValidator, BookScope, CoaProfile, ContractAccountBalance,
    ReportingRole,
};

fn ulid(prefix: &str) -> Result<PrefixedUlid, String> {
    PrefixedUlid::generate(prefix).map_err(|e| e.to_string())
}

fn money(minor: i64) -> Result<Money, String> {
    let ccy = CurrencyCode::parse("USD").map_err(|e| e.to_string())?;
    Money::new(minor, ccy).map_err(|e| e.to_string())
}

fn err_code<T>(res: Result<T, ProblemDetails>) -> Result<String, String> {
    match res {
        Err(p) => Ok(p.code),
        Ok(_) => Err(String::from("expected Err")),
    }
}

#[test]
fn universal_mgmt_profile_is_canonical_jcs_and_valid() -> Result<(), String> {
    let raw = include_str!("../assets/coa/mgmt_baseline.jcs.json");
    let validated = CoaProfile::parse_strict_jcs(raw).map_err(|e| e.detail)?;
    assert_eq!(validated.profile.profile_id, "mgmt_baseline");
    assert_eq!(validated.profile.default_book_scope, BookScope::Mgmt);
    let codes: BTreeSet<&str> = validated
        .ordered_accounts
        .iter()
        .map(|a| a.account.code.as_str())
        .collect();
    for expected in [
        "M.CASH",
        "M.AR",
        "M.AP",
        "M.ADV_IN",
        "M.ADV_OUT",
        "M.INV",
        "M.FA",
        "M.REV",
        "M.COGS",
        "M.OPEX",
        "M.FIN_EXP",
        "M.VAT_REC",
        "M.VAT_PAY",
        "M.EQUITY",
        "000.OB",
    ] {
        assert!(
            codes.contains(expected),
            "missing {expected} in mgmt_baseline"
        );
    }
    Ok(())
}

#[test]
fn profile_parser_rejects_non_canonical_duplicates_missing_parent_cycles_and_fake_bridge()
-> Result<(), String> {
    let non_canonical = "{ \"profileId\": \"x\", \"profileVersion\": 1, \"defaultBookScope\": \"MGMT\", \"accounts\": [] }";
    assert_eq!(
        err_code(CoaProfile::parse_strict_jcs(non_canonical))?,
        "aifina.ledger.non_canonical_coa_profile"
    );

    let dup_code = r#"{"accounts":[{"accountClass":"balance","accountKind":"active","bookScope":"MGMT","code":"A.1","deferredTaxCategory":"excluded","disallowNegativeBalance":false,"fxRevalMode":"none","isPostable":true,"isTaxTracked":false,"nameI18n":{"en":"A1"},"parentCode":null,"reportingRole":"none","subkontoSchema":{"requiredDims":[],"turnoversOnly":false}},{"accountClass":"balance","accountKind":"active","bookScope":"MGMT","code":"A.1","deferredTaxCategory":"excluded","disallowNegativeBalance":false,"fxRevalMode":"none","isPostable":true,"isTaxTracked":false,"nameI18n":{"en":"A1 dup"},"parentCode":null,"reportingRole":"none","subkontoSchema":{"requiredDims":[],"turnoversOnly":false}}],"defaultBookScope":"MGMT","profileId":"dup","profileVersion":1}"#;
    assert_eq!(
        err_code(CoaProfile::parse_strict_jcs(dup_code))?,
        "aifina.ledger.duplicate_account_code"
    );

    let missing_parent = r#"{"accounts":[{"accountClass":"balance","accountKind":"active","bookScope":"MGMT","code":"A.1.1","deferredTaxCategory":"excluded","disallowNegativeBalance":false,"fxRevalMode":"none","isPostable":true,"isTaxTracked":false,"nameI18n":{"en":"Leaf"},"parentCode":"A.MISSING","reportingRole":"none","subkontoSchema":{"requiredDims":[],"turnoversOnly":false}}],"defaultBookScope":"MGMT","profileId":"mp","profileVersion":1}"#;
    assert_eq!(
        err_code(CoaProfile::parse_strict_jcs(missing_parent))?,
        "aifina.ledger.missing_parent_account"
    );

    let cycle = r#"{"accounts":[{"accountClass":"balance","accountKind":"active","bookScope":"MGMT","code":"A.1","deferredTaxCategory":"excluded","disallowNegativeBalance":false,"fxRevalMode":"none","isPostable":false,"isTaxTracked":false,"nameI18n":{"en":"One"},"parentCode":"A.2","reportingRole":"none","subkontoSchema":{"requiredDims":[],"turnoversOnly":false}},{"accountClass":"balance","accountKind":"active","bookScope":"MGMT","code":"A.2","deferredTaxCategory":"excluded","disallowNegativeBalance":false,"fxRevalMode":"none","isPostable":false,"isTaxTracked":false,"nameI18n":{"en":"Two"},"parentCode":"A.1","reportingRole":"none","subkontoSchema":{"requiredDims":[],"turnoversOnly":false}}],"defaultBookScope":"MGMT","profileId":"cyc","profileVersion":1}"#;
    assert_eq!(
        err_code(CoaProfile::parse_strict_jcs(cycle))?,
        "aifina.ledger.account_hierarchy_cycle"
    );

    let fake_bridge = r#"{"accounts":[{"accountClass":"off_balance","accountKind":"off_balance_bridge","bookScope":"MGMT","code":"000.FAKE","deferredTaxCategory":"excluded","disallowNegativeBalance":false,"fxRevalMode":"none","isPostable":true,"isTaxTracked":false,"nameI18n":{"en":"Fake"},"parentCode":null,"reportingRole":"none","subkontoSchema":{"requiredDims":[],"turnoversOnly":false}}],"defaultBookScope":"MGMT","profileId":"fb","profileVersion":1}"#;
    assert_eq!(
        err_code(CoaProfile::parse_strict_jcs(fake_bridge))?,
        "aifina.ledger.invalid_off_balance_bridge"
    );
    Ok(())
}

#[test]
fn expanded_settlement_balances_wire_money_and_explicit_rounding() -> Result<(), String> {
    let party = PartyId::generate();
    let contract_a = ulid("cnt")?;
    let contract_b = ulid("cnt")?;
    let contract_c = ulid("cnt")?;

    let report = AccountPolicyValidator::compute_expanded_settlement_balances(&[
        ContractAccountBalance {
            party_id: party.clone(),
            contract_id: contract_a.clone(),
            account_code: "M.AR".into(),
            account_kind: AccountKind::Active,
            reporting_role: ReportingRole::ReceivableAsset,
            disallow_negative_balance: true,
            debit_total: money(500_000)?,
            credit_total: money(0)?,
        },
        ContractAccountBalance {
            party_id: party.clone(),
            contract_id: contract_b.clone(),
            account_code: "M.ADV_IN".into(),
            account_kind: AccountKind::Passive,
            reporting_role: ReportingRole::PayableLiability,
            disallow_negative_balance: true,
            debit_total: money(0)?,
            credit_total: money(122_000)?,
        },
        ContractAccountBalance {
            party_id: party.clone(),
            contract_id: contract_b.clone(),
            account_code: "M.ADV_IN_VAT".into(),
            account_kind: AccountKind::Active,
            reporting_role: ReportingRole::PayableVatContra,
            disallow_negative_balance: true,
            debit_total: money(22_000)?,
            credit_total: money(0)?,
        },
        ContractAccountBalance {
            party_id: party.clone(),
            contract_id: contract_c.clone(),
            account_code: "M.ADV_OUT".into(),
            account_kind: AccountKind::Active,
            reporting_role: ReportingRole::ReceivableAsset,
            disallow_negative_balance: true,
            debit_total: money(244_000)?,
            credit_total: money(0)?,
        },
        ContractAccountBalance {
            party_id: party.clone(),
            contract_id: contract_c,
            account_code: "M.ADV_OUT_VAT".into(),
            account_kind: AccountKind::Passive,
            reporting_role: ReportingRole::ReceivableVatContra,
            disallow_negative_balance: true,
            debit_total: money(0)?,
            credit_total: money(44_000)?,
        },
    ])
    .map_err(|e| e.detail)?;

    assert_eq!(report.totals_by_currency.len(), 1);
    assert_eq!(
        report.totals_by_currency[0].receivables_total.minor,
        700_000
    );
    assert_eq!(report.totals_by_currency[0].payables_total.minor, 100_000);

    assert_eq!(
        err_code(
            AccountPolicyValidator::compute_expanded_settlement_balances(&[
                ContractAccountBalance {
                    party_id: party.clone(),
                    contract_id: contract_a.clone(),
                    account_code: "M.ADV_OUT_VAT".into(),
                    account_kind: AccountKind::Passive,
                    reporting_role: ReportingRole::ReceivableVatContra,
                    disallow_negative_balance: true,
                    debit_total: money(10_000)?,
                    credit_total: money(5_000)?,
                }
            ])
        )?,
        "aifina.ledger.negative_balance_forbidden"
    );

    let wire =
        aifina_core::canonicalize_jcs_string(&money(1_250_050)?).map_err(|e| e.to_string())?;
    assert_eq!(wire, r#"{"currency":"USD","minor":"1250050"}"#);
    assert!(serde_json::from_str::<Money>(r#"{"currency":"USD","minor":1250050}"#).is_err());
    assert!(scan_json_strict(br#"{"currency":"USD","minor":125.5}"#).is_err());

    assert_eq!(
        err_code(
            AccountPolicyValidator::compute_expanded_settlement_balances(&[
                ContractAccountBalance {
                    party_id: party.clone(),
                    contract_id: contract_a,
                    account_code: "M.AR".into(),
                    account_kind: AccountKind::Active,
                    reporting_role: ReportingRole::ReceivableAsset,
                    disallow_negative_balance: true,
                    debit_total: money(MAX_GL_MINOR)?,
                    credit_total: money(0)?,
                },
                ContractAccountBalance {
                    party_id: party,
                    contract_id: contract_b,
                    account_code: "M.AR".into(),
                    account_kind: AccountKind::Active,
                    reporting_role: ReportingRole::ReceivableAsset,
                    disallow_negative_balance: true,
                    debit_total: money(10)?,
                    credit_total: money(0)?,
                },
            ])
        )?,
        "aifina.ledger.amount_overflow"
    );

    let third = RationalRate::new(1, 3).map_err(|e| e.to_string())?;
    let down =
        AccountPolicyValidator::allocate_monetary_share(money(100)?, third, RoundingMode::Floor)
            .map_err(|e| e.detail)?;
    let up =
        AccountPolicyValidator::allocate_monetary_share(money(100)?, third, RoundingMode::Ceil)
            .map_err(|e| e.detail)?;
    assert_eq!(down.minor, 33);
    assert_eq!(up.minor, 34);
    Ok(())
}
