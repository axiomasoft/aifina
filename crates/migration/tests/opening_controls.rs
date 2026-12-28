//! Independent trial balances for the donor normalization and opening gates.
use aifina_core::{
    BusinessDate, CurrencyCode, Money, OrgId, PrefixedUlid, QtyMicro, RoundingMode::HalfUp,
};
use aifina_ledger::domain::coa::{AccountClass, LegSide::Debit};
use aifina_migration::{
    OlapError, OpenItemRow, OsvBalanceRow,
    mapper::ai_coa_mapper::{AiCoaMapper, EconomicClass},
    normalize::party_inn_kpp_dedup::{ArchiveVat, DonorBalance, NormalizeError, OpeningBalance},
    posting::{
        dual_000_opening_poster::{OpeningPlan, OpeningPosition},
        seven_subledgers_seeder::Subledger::{self, *},
    },
    reconcile::three_gate_service::{OpeningReconciliation, reconcile_opening},
};
use std::collections::BTreeMap;
type Error = Box<dyn std::error::Error>;
const JAN: &str = "2026-01-01";
const KEY: &str = "pty_01J00000000000000000000001";

fn cash(minor: i64) -> Money {
    Money {
        minor,
        currency: CurrencyCode::RUB,
    }
}
fn donor(code: &str, minor: i64) -> DonorBalance<'_> {
    DonorBalance {
        code,
        is_postable: true,
        class: AccountClass::Balance,
        side: Debit,
        amount: cash(minor),
        base_amount: cash(minor),
        qty: None,
        archive_vat: None,
        is_tax_tracked_nu: false,
    }
}
fn plan(date: &str, rows: Vec<OpeningBalance<'_>>) -> Result<OpeningPlan, Error> {
    let org = OrgId::generate();
    let run = PrefixedUlid::generate("mig")?;
    let chart: BTreeMap<String, _> = BTreeMap::from([
        ("41.01".into(), EconomicClass::CurrentAsset),
        ("52".into(), EconomicClass::CurrentAsset),
        ("60.01".into(), EconomicClass::CurrentLiability),
        ("62.01".into(), EconomicClass::ActivePassive),
        ("AdvanceReceived".into(), EconomicClass::ActivePassive),
        ("AdvanceIssued".into(), EconomicClass::ActivePassive),
        ("001".into(), EconomicClass::OffBalance),
        ("20".into(), EconomicClass::CurrentAsset),
        ("90.01".into(), EconomicClass::Income),
        ("91".into(), EconomicClass::Expense),
        ("99".into(), EconomicClass::Equity),
        ("09".into(), EconomicClass::NoncurrentAsset),
        ("77".into(), EconomicClass::NoncurrentLiability),
        ("51".into(), EconomicClass::CurrentAsset),
    ]);
    let mapper = AiCoaMapper::from_profiles(&BTreeMap::new(), &BTreeMap::new(), &chart)?;
    let decisions = chart
        .iter()
        .map(|(code, &class)| Ok((code.as_str(), mapper.map(&org, &run, code, class, None)?)))
        .collect::<Result<BTreeMap<_, _>, Error>>()?;
    let party = PrefixedUlid::parse(KEY)?;
    let positions = rows.into_iter().map(|balance| OpeningPosition {
        mapping: decisions.get(balance.source_code),
        subconto: (balance.source_code == "62.01").then(|| party.clone()),
        balance,
    });
    Ok(OpeningPlan::build(
        &org,
        &run,
        BusinessDate::parse(date)?,
        CurrencyCode::RUB,
        positions,
    )?)
}
fn osv(code: &str, dr: i64, cr: i64) -> OsvBalanceRow {
    OsvBalanceRow {
        account: code.into(),
        opening_debit_minor: dr,
        closing_debit_minor: dr,
        opening_credit_minor: cr,
        closing_credit_minor: cr,
        ..Default::default()
    }
}
fn item(code: &str, dr: i64, cr: i64) -> OpenItemRow {
    OpenItemRow {
        account: code.into(),
        open_debit_minor: dr,
        open_credit_minor: cr,
        ..Default::default()
    }
}
fn check(
    plan: &OpeningPlan,
    control: &[OsvBalanceRow],
    seeds: impl IntoIterator<Item = (Subledger, Vec<OpenItemRow>)>,
) -> Result<OpeningReconciliation, OlapError> {
    let status = Subledger::ALL
        .map(|s| (s.role().into(), "EXTRACTED".into()))
        .into();
    reconcile_opening(plan, control, &status, &seeds.into_iter().collect(), &[])
}

#[test]
fn historical_balance_and_cancelling_quarantine_are_distinct() -> Result<(), Error> {
    for code in [" 00 ", "000"] {
        let p = plan(
            JAN,
            vec![donor(code, 80).normalize()?, donor("51", -80).normalize()?],
        )?;
        assert_eq!(p.entries()[0].account, "000.LEGACY_1C");
        let r = check(&p, &[osv("000.LEGACY_1C", 80, 0), osv("51", 0, 80)], [])?;
        assert!(r.passed);
        assert_eq!(
            r.gates.gate1.account_000_subaccount_nets,
            BTreeMap::from([("000.BAL".into(), "0".into())])
        );
    }
    let p = plan(
        JAN,
        vec![
            donor("unknown-a", 50_000_000).normalize()?,
            donor("unknown-b", -50_000_000).normalize()?,
        ],
    )?;
    let r = check(&p, &[osv("000.UNM", 50_000_000, 50_000_000)], [])?;
    assert!(!r.passed && !r.gates.gate1.passed && r.gates.gate2.passed && r.gates.gate3.passed);
    assert_eq!(r.gates.gate1.account_000_unm_rows, 2);
    assert_eq!(r.gates.gate1.account_000_subaccount_nets["000.UNM"], "0");
    Ok(())
}

#[test]
fn stock_exceptions_and_missing_inventory_proof() -> Result<(), Error> {
    for (q, anomaly) in [
        (1, None),
        (0, Some("zero_qty_residual_lot")),
        (-1, Some("inv_short_position")),
    ] {
        let mut stock = donor("41.01", 123);
        stock.qty = Some(QtyMicro(q));
        let p = plan(
            JAN,
            vec![stock.normalize()?, donor("60.01", -123).normalize()?],
        )?;
        let e = &p.entries()[0];
        assert_eq!(
            (e.qty, e.anomaly, e.base_amount.minor),
            (Some(QtyMicro(q)), anomaly, 123)
        );
        assert_eq!(
            p.entries()[1].anomaly,
            Some("OPENING_NEGATIVE_ALLOWED_ONCE")
        );
        let control = [osv("41.01", 123, 0), osv("60.01", 0, 123)];
        let seeds = [
            (Inventory, vec![item("41.01", 123, 0)]),
            (ArAp, vec![item("60.01", 0, 123)]),
        ];
        let r = check(&p, &control, seeds)?;
        assert!(r.passed);
        assert_eq!(r.gates.gate1.account_000_subaccount_nets["000.BAL"], "0");
        let r = check(&p, &control, [(ArAp, vec![item("60.01", 0, 123)])])?;
        assert!(!r.passed);
        assert_eq!(r.blockers, ["MIG_SUBLEDGER_MISSING"]);
        let mut status: BTreeMap<_, _> = Subledger::ALL
            .map(|s| (s.role().into(), "EXTRACTED".into()))
            .into();
        status.insert(Inventory.role().into(), "UNIMPLEMENTED_ADAPTER".into());
        let r = reconcile_opening(
            &p,
            &control,
            &status,
            &BTreeMap::from([(ArAp, vec![item("60.01", 0, 123)])]),
            &[],
        )?;
        assert_eq!(r.blockers, ["MIG_SUBLEDGER_MISSING"]);
    }
    Ok(())
}

#[test]
fn manual_settlement_keeps_gross_leaf_sides_even_when_net_agrees() -> Result<(), Error> {
    let p = plan(
        JAN,
        vec![
            donor("62.01", 150).normalize()?,
            donor("62.01", -50).normalize()?,
            donor("51", -100).normalize()?,
        ],
    )?;
    let mut control = osv("62.01", 150, 50);
    control.subconto = KEY.into();
    let controls = [control, osv("51", 0, 100)];
    let mut items = vec![];
    for (entry, dr, cr) in [(&p.entries()[0], 150, 0), (&p.entries()[1], 0, 50)] {
        let (origin, row) = entry.manual_open_item(None)?;
        assert_eq!(origin, "1C_MANUAL_NO_SETTLEMENT_DOC");
        assert_eq!(
            (
                row.account.as_str(),
                row.subconto.as_str(),
                row.open_debit_minor,
                row.open_credit_minor
            ),
            ("62.01", KEY, dr, cr)
        );
        items.push(row);
    }
    assert!(check(&p, &controls, [(ArAp, items)])?.passed);
    let mut net = item("62.01", 100, 0);
    net.subconto = KEY.into();
    let r = check(&p, &controls, [(ArAp, vec![net])])?;
    assert!(!r.passed);
    assert_eq!(
        r.gates
            .gate3
            .discrepancies
            .iter()
            .map(|d| (d.field.as_str(), d.expected_minor, d.actual_minor))
            .collect::<Vec<_>>(),
        [("open_debit_minor", 150, 100), ("open_credit_minor", 50, 0)]
    );
    let r = check(&p, &controls, [(ArAp, vec![item("62.01", 150, 50)])])?;
    assert!(!r.passed);
    assert_eq!(r.gates.gate3.discrepancies.len(), 4);
    Ok(())
}

#[test]
fn memorandum_uses_only_off_balance_bridge() -> Result<(), Error> {
    let mut memo = donor("001", 300);
    memo.class = AccountClass::OffBalance;
    let p = plan(JAN, vec![memo.normalize()?])?;
    assert_eq!(p.entries()[0].contra, "000.OB");
    let r = check(&p, &[osv("001", 300, 0)], [])?;
    assert!(r.passed && r.gates.gate1.account_000_subaccount_nets.is_empty());
    assert_eq!(r.gates.gate1.total_credit_minor, "300");
    Ok(())
}

#[test]
fn historical_inclusive_fractions_and_half_minor_boundary() -> Result<(), Error> {
    for (code, archive, num, den, gross, tax) in [
        (
            "AdvanceReceived",
            ArchiveVat::Eighteen,
            18,
            118,
            11_800,
            1800,
        ),
        (
            "AdvanceIssued",
            ArchiveVat::Twenty,
            20,
            120,
            12_000_000,
            2_000_000,
        ),
        ("AdvanceIssued", ArchiveVat::Twenty, 20, 120, 2, 0),
        ("AdvanceIssued", ArchiveVat::Twenty, 20, 120, 3, 1),
        ("AdvanceIssued", ArchiveVat::Twenty, 20, 120, 4, 1),
    ] {
        let mut advance = donor(code, gross);
        advance.archive_vat = Some((archive, HalfUp));
        let p = plan(
            JAN,
            vec![advance.normalize()?, donor("51", -gross).normalize()?],
        )?;
        let e = &p.entries()[0];
        let (rate, mode) = e.archive_vat.ok_or("lost archive")?;
        assert_eq!((rate.num(), rate.den(), mode), (num, den, HalfUp));
        assert_eq!(e.amount.apply_rate(rate, mode)?.minor, tax);
        assert!(
            check(
                &p,
                &[osv(code, gross, 0), osv("51", 0, gross)],
                [(AdvanceVat, vec![item(code, gross, 0)])]
            )?
            .passed
        );
    }
    Ok(())
}

#[test]
fn year_end_requires_reformation_but_allows_work_in_progress() -> Result<(), Error> {
    for account in ["20", "90.01", "91", "99"] {
        for date in ["2026-07-01", JAN] {
            let p = plan(
                date,
                vec![donor(account, 1).normalize()?, donor("51", -1).normalize()?],
            )?;
            let r = check(&p, &[osv(account, 1, 0), osv("51", 0, 1)], [])?;
            if date == JAN && account != "20" {
                assert!(!r.passed);
                assert_eq!(r.blockers, ["MIG_REFORMATION_MISSING_BLOCKER"]);
            } else {
                assert!(r.passed);
            }
        }
    }
    Ok(())
}

#[test]
fn tracked_identity_and_historical_fx_use_functional_units() -> Result<(), Error> {
    let fx = || DonorBalance {
        amount: Money::new(1_000_000, CurrencyCode::USD).expect("fixture"),
        is_tax_tracked_nu: true,
        ..donor("52", 91_234_567)
    };
    let b = fx().normalize_with_tax(Some([cash(90_000_000), cash(-3), cash(1_234_570)]))?;
    let p = plan(JAN, vec![b, donor("51", -91_234_567).normalize()?])?;
    let e = &p.entries()[0];
    assert_eq!(
        (
            e.amount.currency,
            e.amount.minor,
            e.base_amount.currency,
            e.base_amount.minor
        ),
        (CurrencyCode::USD, 1_000_000, CurrencyCode::RUB, 91_234_567)
    );
    assert!(e.is_tax_tracked_nu);
    assert!(
        check(
            &p,
            &[osv("52", 91_234_567, 0), osv("51", 0, 91_234_567)],
            []
        )?
        .passed
    );
    for parts in [
        None,
        Some([cash(91_234_566), cash(0), cash(0)]),
        Some([cash(91_234_568), cash(0), cash(0)]),
        Some([Money::new(91_234_567, CurrencyCode::USD)?, cash(0), cash(0)]),
    ] {
        assert_eq!(
            fx().normalize_with_tax(parts).unwrap_err(),
            NormalizeError::Balance
        );
    }
    for code in ["68", "69", "99", "09", "77", "19"] {
        let b = DonorBalance {
            is_tax_tracked_nu: true,
            ..donor(code, 5)
        };
        b.normalize_with_tax(None)?;
    }
    donor("51", 12).normalize_with_tax(Some([cash(0); 3]))?;
    Ok(())
}

#[test]
fn deferred_snapshots_are_independent_of_the_tax_identity() -> Result<(), Error> {
    let p = plan(
        JAN,
        vec![donor("09", 70).normalize()?, donor("77", -70).normalize()?],
    )?;
    let control = [osv("09", 70, 0), osv("77", 0, 70)];
    let r = check(&p, &control, [])?;
    assert_eq!(r.blockers, ["MIG_SUBLEDGER_MISSING"]);
    for (dr, cr, pass) in [(70, 70, true), (71, 70, false), (70, 69, false)] {
        let r = check(
            &p,
            &control,
            [(TaxEquity, vec![item("09", dr, 0), item("77", 0, cr)])],
        )?;
        assert_eq!(r.passed, pass);
        assert_eq!(r.gates.gate3.passed, pass);
    }
    Ok(())
}

#[test]
fn invalid_balances_cannot_enter_the_plan() -> Result<(), Error> {
    for bad in [
        DonorBalance {
            is_postable: false,
            ..donor("41", 1)
        },
        DonorBalance {
            amount: Money::new(-1, CurrencyCode::USD)?,
            ..donor("52", 1)
        },
        DonorBalance {
            amount: cash(1),
            ..donor("51", 2)
        },
    ] {
        assert_eq!(bad.normalize().unwrap_err(), NormalizeError::Balance);
    }
    let foreign = Money::new(1, CurrencyCode::USD)?;
    let b = DonorBalance {
        amount: foreign,
        base_amount: foreign,
        ..donor("52", 1)
    }
    .normalize()?;
    let err = plan(JAN, vec![b]).err().ok_or("accepted foreign base")?;
    assert!(
        matches!(*err.downcast::<OlapError>()?,OlapError::QueryFailed(s) if s=="opening currency mismatch")
    );
    Ok(())
}

#[test]
fn inventory_to_cash_requires_the_exact_confirmation() -> Result<(), Error> {
    use EconomicClass::CurrentAsset;
    use aifina_migration::mapper::ai_coa_mapper::{
        AccountMapping, ConfirmationPackage, MappingError, MappingStatus,
    };
    let org = OrgId::generate();
    let run = PrefixedUlid::generate("mig")?;
    let chart = BTreeMap::from([("51".into(), CurrentAsset), ("52".into(), CurrentAsset)]);
    let mapper = AiCoaMapper::from_profiles(&BTreeMap::new(), &BTreeMap::new(), &chart)?;
    let propose = || mapper.map(&org, &run, "41.01", CurrentAsset, Some("51"));
    let draft = propose()?;
    assert_eq!(draft.status(), MappingStatus::ProposedDraft);
    assert_eq!(draft.posting_code(), None);
    let offset = mapper.map(&org, &run, "52", CurrentAsset, None)?;
    let build = |decision: &aifina_migration::mapper::ai_coa_mapper::MappingDecision| {
        OpeningPlan::build(
            &org,
            &run,
            BusinessDate::parse(JAN).expect("date"),
            CurrencyCode::RUB,
            [
                OpeningPosition {
                    balance: donor("41.01", 12).normalize().expect("stock"),
                    mapping: Some(decision),
                    subconto: None,
                },
                OpeningPosition {
                    balance: donor("52", -12).normalize().expect("offset"),
                    mapping: Some(&offset),
                    subconto: None,
                },
            ],
        )
    };
    let p = build(&draft)?;
    let control = [osv("51", 12, 0), osv("52", 0, 12)];
    let r = check(&p, &control, [])?;
    assert!(!r.passed);
    assert_eq!(r.blockers, ["ERR_MIG_ECON_CLASS_MISMATCH"]);
    assert_eq!(r.gates.gate1.account_000_unm_rows, 1);
    let package = |target: &str| ConfirmationPackage {
        reviewer: aifina_core::ActorId::generate(),
        approved: AccountMapping {
            org: org.clone(),
            run: run.clone(),
            source: "41.01".into(),
            target: target.into(),
            from_class: CurrentAsset,
            to_class: CurrentAsset,
        },
    };
    assert!(matches!(
        propose()?.confirm(&package("50")),
        Err(MappingError)
    ));
    let approved = draft.confirm(&package("51"))?;
    assert_eq!(approved.status(), MappingStatus::Confirmed);
    assert!(check(&build(&approved)?, &control, [])?.passed);
    Ok(())
}
