//! Journal-level checks on neutral profile accounts and exact allocation.
use aifina_core::{
    AccountId, BusinessDate, CurrencyCode, MAX_GL_MINOR, Money, PrefixedUlid, QtyMicro,
    domain::temporal::ValidInterval,
};
use aifina_ledger::domain::{coa::*, dimensions::SubkontoSchema, journal::storno::*, journal::*};
use std::collections::BTreeMap;
type TestResult = Result<(), Box<dyn std::error::Error>>;
fn fixture()
-> Result<(PostingGroup, BTreeMap<PrefixedUlid, AccountVersion>), Box<dyn std::error::Error>> {
    let date = BusinessDate::parse("2026-03-06")?;
    let cur = CurrencyCode::USD;
    let mut group = PostingGroup {
        document_id: None,
        economic_date: date,
        doc_signed_on: date,
        edo_received_on: None,
        occurred_on: date,
        functional_currency: cur,
        tax_period_nu: Some("2026-Q1".into()),
        vat_period: Some("2026-Q1".into()),
        vat_sheet_kind: Some("main".into()),
        recon_bridge_code: ReconBridgeCode::Identical,
        entries: vec![],
    };
    let mut accounts = BTreeMap::new();
    for book in [BookScope::Rsbu, BookScope::Mgmt] {
        let mut lines = vec![];
        for side in [LegSide::Debit, LegSide::Credit] {
            let id = PrefixedUlid::generate("acv")?;
            accounts.insert(
                id.clone(),
                AccountVersion {
                    id: id.clone(),
                    account_id: AccountId::generate(),
                    book_scope: book,
                    code: "PRODUCT".into(),
                    name_i18n_jcs: "{}".into(),
                    parent_path: "/".into(),
                    account_class: AccountClass::Balance,
                    account_kind: AccountKind::Active,
                    is_postable: true,
                    disallow_negative_balance: false,
                    is_tax_tracked: true,
                    fx_reval_mode: FxRevalMode::None,
                    deferred_tax_category: "excluded".into(),
                    subkonto_schema: SubkontoSchema {
                        required_dims: Default::default(),
                        turnovers_only: false,
                    },
                    reporting_role: if side == LegSide::Credit {
                        ReportingRole::PreTaxProfit
                    } else {
                        ReportingRole::None
                    },
                    valid: ValidInterval {
                        valid_from: date,
                        valid_to: None,
                    },
                    recorded_at_ms: 100,
                    superseded_at_ms: None,
                    superseded_by_id: None,
                },
            );
            lines.push(JournalLine {
                leg: LegInput {
                    account_version_id: id,
                    side,
                    amount: Money::new(10, cur)?,
                    base_amount: Money::new(10, cur)?,
                    hot_slots: Default::default(),
                    extra_dims: Default::default(),
                },
                nu_amount: Money::zero(cur),
                qty_micro: QtyMicro(0),
                dimension_set_id: None,
                pbu18_origin: None,
                tax_diff_code: None,
                tax_calculation_id: None,
            });
        }
        group.entries.push(JournalEntry {
            book_code: book,
            occurred_on: None,
            lines,
            pairs: vec![JournalPair {
                debit_line_no: 1,
                credit_line_no: 2,
                base_amount: Money::new(10, cur)?,
                nu_amount: Money::zero(cur),
            }],
        });
    }
    Ok((group, accounts))
}
#[test]
fn exact_emissions_and_pre_tax_equality_for_all_codes() -> TestResult {
    let (mut group, accounts) = fixture()?;
    use ReconBridgeCode::*;
    for code in [
        Identical,
        VatExtractionBridge,
        TaxNonDeductiblePerm,
        TimingAccrualDiff,
        ValuationPolicyDiff,
        CurrentProfitTax,
        TaxTemporaryDiff,
        PriorPeriodRestatement84,
    ] {
        group.recon_bridge_code = code;
        let mut unequal = group.clone();
        let entry = &mut unequal.entries[1];
        for l in &mut entry.lines {
            l.leg.base_amount.minor = 11;
        }
        entry.pairs[0].base_amount.minor = 11;
        JournalBuilder::build(&group, &accounts, 100, None)?;
        assert_eq!(
            JournalBuilder::build(&unequal, &accounts, 100, None).is_err(),
            matches!(code, Identical | VatExtractionBridge | TaxNonDeductiblePerm)
        );
    }
    for (code, book) in [
        (ScopeMgmtOnly, BookScope::Mgmt),
        (IntercompanyElimination, BookScope::MgmtElim),
    ] {
        assert!(code.reconcile(&BTreeMap::new()).is_err());
        assert!(
            code.reconcile(&BTreeMap::from([(book, 0), (BookScope::Rsbu, 0)]))
                .is_err()
        );
        code.reconcile(&BTreeMap::from([(book, 0)]))?;
    }
    Ok(())
}
#[test]
fn tax_only_quantity_only_signed_bounds_and_currency() -> TestResult {
    let (mut g, mut av) = fixture()?;
    let cur = g.functional_currency;
    let mut extra = g.entries[0].lines[0].clone();
    extra.leg.amount = Money::zero(cur);
    extra.leg.base_amount = Money::zero(cur);
    extra.nu_amount = Money::new(MAX_GL_MINOR, cur)?;
    g.entries[0].lines.push(extra.clone());
    extra.nu_amount.minor = 0;
    extra.qty_micro = QtyMicro(MAX_GL_MINOR);
    g.entries[0].lines.push(extra.clone());
    JournalBuilder::build(&g, &av, 100, None)?;
    for v in [-1, MAX_GL_MINOR + 1] {
        g.entries[0].lines[3].qty_micro = QtyMicro(v);
        assert!(JournalBuilder::build(&g, &av, 100, None).is_err());
    }
    g.entries[0].lines[3] = extra;
    let id = g.entries[0].lines[2].leg.account_version_id.clone();
    av.get_mut(&id).ok_or("missing account")?.is_tax_tracked = false;
    assert!(JournalBuilder::build(&g, &av, 100, None).is_err());
    av.get_mut(&id).ok_or("missing account")?.is_tax_tracked = true;
    g.entries[1].lines[1].nu_amount.minor = 1;
    assert!(JournalBuilder::build(&g, &av, 100, None).is_err());
    g.entries[1].lines[1].nu_amount.minor = 0;
    for l in &mut g.entries[1].lines {
        l.leg.base_amount.currency = CurrencyCode::EUR;
    }
    assert!(JournalBuilder::build(&g, &av, 100, None).is_err());
    for bad in ["01", "-0", "+1", "1000000000000000"] {
        assert!(
            serde_json::from_value::<Money>(serde_json::json!({"minor":bad,"currency":"USD"}))
                .is_err()
        );
    }
    Ok(())
}
#[test]
fn allocations_cover_each_endpoint() -> TestResult {
    let (mut g, av) = fixture()?;
    let e = &mut g.entries[0];
    let mut debit = e.lines[0].clone();
    debit.leg.base_amount.minor = 5;
    e.lines[0].leg.base_amount.minor = 5;
    e.lines.push(debit);
    assert!(JournalBuilder::build(&g, &av, 100, None).is_err());
    g.entries[0].pairs[0].base_amount.minor = 5;
    let mut pair = g.entries[0].pairs[0].clone();
    pair.debit_line_no = 3;
    g.entries[0].pairs.push(pair);
    JournalBuilder::build(&g, &av, 100, None)?;
    Ok(())
}
#[test]
fn four_ceilings_full_coverage_historical_identity_and_counter_side() -> TestResult {
    for i in 0..4 {
        let mut d = [0; 4];
        d[i] = -7;
        let first = consume_ceiling([9; 4], [0; 4], d)?;
        d[i] = 2;
        let all = consume_ceiling([9; 4], first, d)?;
        d[i] = -1;
        assert!(consume_ceiling([9; 4], all, d).is_err());
    }
    let (g, _) = fixture()?;
    let original = &g.entries[0];
    for mode in [StornoMode::CounterEntry, StornoMode::RedNegative] {
        let mut reversed = reverse_full_entry(original, mode)?;
        let link = Reversal {
            entry_id: aifina_core::JournalEntryId::generate(),
            line_numbers: vec![1, 2],
            mode,
            scope: StornoScope::Full,
        };
        validate_reversal(original, &reversed, &link)?;
        reversed.lines[0].leg.hot_slots.article_id = Some(PrefixedUlid::generate("art")?);
        assert!(validate_reversal(original, &reversed, &link).is_err());
        reversed.lines.remove(0);
        assert!(validate_reversal(original, &reversed, &link).is_err());
    }
    Ok(())
}
