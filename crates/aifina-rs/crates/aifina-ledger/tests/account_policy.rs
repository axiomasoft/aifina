//! Fast domain & property tests for `I1a + I1b` soundness, `000.OB` bridge, synthetic posting
//! guard, cross-class/cross-book rejections, and required subkonto checks (no Docker).

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{
    AccountId, BusinessDate, CurrencyCode, Money, PrefixedUlid, ProblemDetails,
    domain::temporal::ValidInterval,
};
use aifina_ledger::domain::coa::{
    AccountClass, AccountKind, AccountPolicyValidator, AccountVersion, BRIDGE_ACCOUNT_CODE,
    BookScope, CorrespondencePair, FxRevalMode, LegInput, LegSide, OffBalanceBridge, ReportingRole,
};
use aifina_ledger::domain::dimensions::{
    DimCode, ExtraDimTypeCode, HotDimensionSlots, HotSlotCode, SubkontoSchema,
};
use proptest::prelude::*;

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

fn make_version(
    code: &str,
    book_scope: BookScope,
    account_class: AccountClass,
    account_kind: AccountKind,
    is_postable: bool,
    required_dims: &[DimCode],
) -> Result<AccountVersion, String> {
    Ok(AccountVersion {
        id: ulid("acv")?,
        account_id: AccountId::generate(),
        book_scope,
        code: code.to_owned(),
        name_i18n_jcs: format!("{{\"en\":\"{code}\"}}"),
        parent_path: String::from("/"),
        account_class,
        account_kind,
        is_postable,
        disallow_negative_balance: false,
        is_tax_tracked: false,
        fx_reval_mode: FxRevalMode::None,
        deferred_tax_category: String::from("excluded"),
        subkonto_schema: SubkontoSchema {
            required_dims: required_dims.iter().copied().collect::<BTreeSet<_>>(),
            turnovers_only: false,
        },
        reporting_role: ReportingRole::None,
        valid: ValidInterval {
            valid_from: BusinessDate::parse("2026-01-01").map_err(|e| e.to_string())?,
            valid_to: None,
        },
        recorded_at_ms: 1000,
        superseded_at_ms: None,
        superseded_by_id: None,
    })
}

fn leg(av: &AccountVersion, side: LegSide, amt: i64) -> Result<LegInput, String> {
    let m = money(amt)?;
    Ok(LegInput {
        account_version_id: av.id.clone(),
        side,
        amount: m,
        base_amount: m,
        hot_slots: HotDimensionSlots::default(),
        extra_dims: BTreeMap::new(),
    })
}

#[test]
fn off_balance_bridge_constructors_and_trial_balance_visibility() -> Result<(), String> {
    let ob1 = make_version(
        "OB.01",
        BookScope::Mgmt,
        AccountClass::OffBalance,
        AccountKind::OffBalance,
        true,
        &[],
    )?;
    let ob2 = make_version(
        "OB.02",
        BookScope::Mgmt,
        AccountClass::OffBalance,
        AccountKind::OffBalance,
        true,
        &[],
    )?;
    let bridge = make_version(
        BRIDGE_ACCOUNT_CODE,
        BookScope::Mgmt,
        AccountClass::OffBalance,
        AccountKind::OffBalanceBridge,
        true,
        &[],
    )?;

    assert!(OffBalanceBridge::is_visible_in_statutory_trial_balance(
        &ob1
    ));
    assert!(!OffBalanceBridge::is_visible_in_statutory_trial_balance(
        &bridge
    ));

    let accounts = BTreeMap::from([
        (ob1.id.clone(), ob1.clone()),
        (ob2.id.clone(), ob2.clone()),
        (bridge.id.clone(), bridge.clone()),
    ]);

    let receipt = OffBalanceBridge::build_single_off_balance_legs(
        ob1.id.clone(),
        bridge.id.clone(),
        LegSide::Debit,
        money(50_000)?,
    )
    .map_err(|e| e.detail)?;
    assert_eq!(receipt[0].side, LegSide::Debit);
    assert_eq!(receipt[0].account_version_id, ob1.id);
    assert_eq!(receipt[1].side, LegSide::Credit);
    assert_eq!(receipt[1].account_version_id, bridge.id);
    let summary = AccountPolicyValidator::validate_entry_legs(
        BookScope::Mgmt,
        &receipt,
        &accounts,
        &[CorrespondencePair {
            debit_leg_index: 0,
            credit_leg_index: 1,
        }],
    )
    .map_err(|e| e.detail)?;
    assert_eq!(summary.balance_turnover.minor, 0);
    assert_eq!(summary.balance_turnover.currency.as_str(), "USD");
    assert_eq!(summary.off_balance_turnover.minor, 50_000);
    assert_eq!(summary.off_balance_turnover.currency.as_str(), "USD");

    let disposal = OffBalanceBridge::build_single_off_balance_legs(
        ob1.id.clone(),
        bridge.id.clone(),
        LegSide::Credit,
        money(20_000)?,
    )
    .map_err(|e| e.detail)?;
    assert_eq!(disposal[0].account_version_id, bridge.id);
    assert_eq!(disposal[1].account_version_id, ob1.id);
    AccountPolicyValidator::validate_entry_legs(BookScope::Mgmt, &disposal, &accounts, &[])
        .map_err(|e| e.detail)?;

    let xfer = OffBalanceBridge::build_internal_off_balance_transfer_legs(
        ob2.id.clone(),
        ob1.id.clone(),
        money(10_000)?,
    )
    .map_err(|e| e.detail)?;
    AccountPolicyValidator::validate_entry_legs(BookScope::Mgmt, &xfer, &accounts, &[])
        .map_err(|e| e.detail)?;
    Ok(())
}

#[test]
fn validator_rejects_single_leg_synthetic_cross_class_cross_book_and_missing_subkonto()
-> Result<(), String> {
    let syn = make_version(
        "G.62",
        BookScope::Mgmt,
        AccountClass::Balance,
        AccountKind::ActivePassive,
        false,
        &[],
    )?;
    let leaf = make_version(
        "G.62.01",
        BookScope::Mgmt,
        AccountClass::Balance,
        AccountKind::Active,
        true,
        &[
            DimCode::Hot(HotSlotCode::Party),
            DimCode::Hot(HotSlotCode::Contract),
        ],
    )?;
    let cash = make_version(
        "G.51",
        BookScope::Mgmt,
        AccountClass::Balance,
        AccountKind::Active,
        true,
        &[],
    )?;
    let other_book = make_version(
        "S.51",
        BookScope::MgmtElim,
        AccountClass::Balance,
        AccountKind::Active,
        true,
        &[],
    )?;
    let ob = make_version(
        "OB.01",
        BookScope::Mgmt,
        AccountClass::OffBalance,
        AccountKind::OffBalance,
        true,
        &[],
    )?;
    let bridge = make_version(
        BRIDGE_ACCOUNT_CODE,
        BookScope::Mgmt,
        AccountClass::OffBalance,
        AccountKind::OffBalanceBridge,
        true,
        &[],
    )?;
    let accounts = BTreeMap::from([
        (syn.id.clone(), syn.clone()),
        (leaf.id.clone(), leaf.clone()),
        (cash.id.clone(), cash.clone()),
        (other_book.id.clone(), other_book.clone()),
        (ob.id.clone(), ob.clone()),
        (bridge.id.clone(), bridge.clone()),
    ]);

    assert_eq!(
        err_code(AccountPolicyValidator::validate_entry_legs(
            BookScope::Mgmt,
            &[leg(&cash, LegSide::Debit, 100)?],
            &accounts,
            &[],
        ))?,
        "aifina.ledger.single_leg_forbidden"
    );

    let syn_err = AccountPolicyValidator::validate_entry_legs(
        BookScope::Mgmt,
        &[
            leg(&syn, LegSide::Debit, 100)?,
            leg(&cash, LegSide::Credit, 100)?,
        ],
        &accounts,
        &[],
    )
    .err()
    .ok_or("expected synthetic error")?;
    assert_eq!(syn_err.code, "aifina.ledger.synthetic_account_posting");
    assert!(syn_err.detail.contains("G.62"));

    assert_eq!(
        err_code(AccountPolicyValidator::validate_entry_legs(
            BookScope::Mgmt,
            &[
                leg(&other_book, LegSide::Debit, 100)?,
                leg(&cash, LegSide::Credit, 100)?,
            ],
            &accounts,
            &[],
        ))?,
        "aifina.ledger.book_scope_mismatch"
    );

    assert_eq!(
        err_code(AccountPolicyValidator::validate_entry_legs(
            BookScope::Mgmt,
            &[
                leg(&leaf, LegSide::Debit, 100)?,
                leg(&cash, LegSide::Credit, 100)?,
            ],
            &accounts,
            &[],
        ))?,
        "aifina.ledger.missing_required_subkonto"
    );

    assert_eq!(
        err_code(AccountPolicyValidator::validate_entry_legs(
            BookScope::Mgmt,
            &[
                leg(&ob, LegSide::Debit, 1000)?,
                leg(&cash, LegSide::Credit, 1000)?,
            ],
            &accounts,
            &[],
        ))?,
        "aifina.ledger.i1a_balance_mismatch"
    );

    assert_eq!(
        err_code(AccountPolicyValidator::validate_entry_legs(
            BookScope::Mgmt,
            &[
                leg(&cash, LegSide::Debit, 1000)?,
                leg(&cash, LegSide::Credit, 1000)?,
                leg(&ob, LegSide::Debit, 500)?,
                leg(&bridge, LegSide::Credit, 500)?,
            ],
            &accounts,
            &[CorrespondencePair {
                debit_leg_index: 2,
                credit_leg_index: 1,
            }],
        ))?,
        "aifina.ledger.cross_class_correspondence"
    );
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(500))]
    #[test]
    fn prop_partitioned_i1a_and_i1b_soundness(
        bal_dr in prop::collection::vec(1i64..=100_000i64, 0..=4),
        bal_cr in prop::collection::vec(1i64..=100_000i64, 0..=4),
        ob_dr in prop::collection::vec(1i64..=100_000i64, 0..=4),
        ob_cr in prop::collection::vec(1i64..=100_000i64, 0..=4),
    ) {
        let a_bal = make_version("M.INV", BookScope::Mgmt, AccountClass::Balance, AccountKind::Active, true, &[]).map_err(TestCaseError::fail)?;
        let a_ob = make_version("OB.01", BookScope::Mgmt, AccountClass::OffBalance, AccountKind::OffBalance, true, &[]).map_err(TestCaseError::fail)?;
        let a_bridge = make_version(BRIDGE_ACCOUNT_CODE, BookScope::Mgmt, AccountClass::OffBalance, AccountKind::OffBalanceBridge, true, &[]).map_err(TestCaseError::fail)?;
        let accounts = BTreeMap::from([
            (a_bal.id.clone(), a_bal.clone()),
            (a_ob.id.clone(), a_ob.clone()),
            (a_bridge.id.clone(), a_bridge.clone()),
        ]);

        let mut legs = Vec::new();
        for &v in &bal_dr {
            legs.push(leg(&a_bal, LegSide::Debit, v).map_err(TestCaseError::fail)?);
        }
        for &v in &bal_cr {
            legs.push(leg(&a_bal, LegSide::Credit, v).map_err(TestCaseError::fail)?);
        }
        for &v in &ob_dr {
            legs.push(leg(&a_ob, LegSide::Debit, v).map_err(TestCaseError::fail)?);
        }
        for &v in &ob_cr {
            legs.push(leg(&a_bridge, LegSide::Credit, v).map_err(TestCaseError::fail)?);
        }

        let sum = |xs: &[i64]| -> i128 { xs.iter().map(|x| i128::from(*x)).sum() };
        let expected_ok = legs.len() >= 2 && sum(&bal_dr) == sum(&bal_cr) && sum(&ob_dr) == sum(&ob_cr);
        let res = AccountPolicyValidator::validate_entry_legs(BookScope::Mgmt, &legs, &accounts, &[]);
        prop_assert_eq!(res.is_ok(), expected_ok);
    }

    #[test]
    fn prop_balanced_combined_entry_accepted_and_cross_class_rejected(
        bal_amt in 1i64..=1_000_000i64,
        ob_amt in 1i64..=1_000_000i64,
    ) {
        let inv = make_version(
            "M.INV",
            BookScope::Mgmt,
            AccountClass::Balance,
            AccountKind::Active,
            true,
            &[DimCode::Extra(ExtraDimTypeCode::Item)],
        ).map_err(TestCaseError::fail)?;
        let ap = make_version("M.AP", BookScope::Mgmt, AccountClass::Balance, AccountKind::Passive, true, &[]).map_err(TestCaseError::fail)?;
        let ob = make_version("OB.01", BookScope::Mgmt, AccountClass::OffBalance, AccountKind::OffBalance, true, &[]).map_err(TestCaseError::fail)?;
        let bridge = make_version(BRIDGE_ACCOUNT_CODE, BookScope::Mgmt, AccountClass::OffBalance, AccountKind::OffBalanceBridge, true, &[]).map_err(TestCaseError::fail)?;
        let accounts = BTreeMap::from([
            (inv.id.clone(), inv.clone()),
            (ap.id.clone(), ap.clone()),
            (ob.id.clone(), ob.clone()),
            (bridge.id.clone(), bridge.clone()),
        ]);

        let mut inv_leg = leg(&inv, LegSide::Debit, bal_amt).map_err(TestCaseError::fail)?;
        inv_leg.extra_dims.insert(ExtraDimTypeCode::Item, ulid("itm").map_err(TestCaseError::fail)?);
        let combined = vec![
            inv_leg,
            leg(&ap, LegSide::Credit, bal_amt).map_err(TestCaseError::fail)?,
            leg(&ob, LegSide::Debit, ob_amt).map_err(TestCaseError::fail)?,
            leg(&bridge, LegSide::Credit, ob_amt).map_err(TestCaseError::fail)?,
        ];
        prop_assert!(AccountPolicyValidator::validate_entry_legs(BookScope::Mgmt, &combined, &accounts, &[]).is_ok());

        let cross = vec![
            leg(&ob, LegSide::Debit, bal_amt).map_err(TestCaseError::fail)?,
            leg(&ap, LegSide::Credit, bal_amt).map_err(TestCaseError::fail)?,
        ];
        prop_assert!(AccountPolicyValidator::validate_entry_legs(BookScope::Mgmt, &cross, &accounts, &[]).is_err());
    }
}
