//! Signed turnover reversibility and full rebuild parity for all three rollups.
use aifina_core::{BusinessDate, CurrencyCode, Money, PrefixedUlid, QtyMicro};
use aifina_ledger::{
    application::rollup_projection_builder::RollupProjectionBuilder,
    domain::{
        coa::{BookScope, LegInput, LegSide},
        journal::{
            storno::{StornoMode, reverse_full_entry},
            *,
        },
    },
};
use proptest::prelude::*;
fn posting(n: i64) -> Result<PostingGroup, TestCaseError> {
    let date = BusinessDate::parse("2026-03-06").map_err(|e| TestCaseError::fail(e.to_string()))?;
    let money = Money::new(n, CurrencyCode::USD).map_err(|e| TestCaseError::fail(e.to_string()))?;
    let zero = Money::zero(money.currency);
    let mut group = PostingGroup {
        document_id: None,
        economic_date: date,
        doc_signed_on: date,
        edo_received_on: None,
        occurred_on: date,
        tax_period_nu: Some("2026-Q1".into()),
        vat_period: Some("2026-Q1".into()),
        vat_sheet_kind: Some("main".into()),
        functional_currency: money.currency,
        recon_bridge_code: ReconBridgeCode::Identical,
        entries: vec![],
    };
    for book in [BookScope::Rsbu, BookScope::Mgmt] {
        let mut lines = vec![];
        for (side, id) in [
            (LegSide::Debit, "acv_01J00000000000000000000001"),
            (LegSide::Credit, "acv_01J00000000000000000000002"),
        ] {
            let leg = LegInput {
                account_version_id: PrefixedUlid::parse(id)
                    .map_err(|e| TestCaseError::fail(e.to_string()))?,
                side,
                amount: money,
                base_amount: money,
                hot_slots: Default::default(),
                extra_dims: Default::default(),
            };
            lines.push(JournalLine {
                leg,
                nu_amount: if book == BookScope::Rsbu && side == LegSide::Debit {
                    money
                } else {
                    zero
                },
                qty_micro: QtyMicro(n),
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
                base_amount: money,
                nu_amount: zero,
            }],
        });
    }
    Ok(group)
}
proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]
    #[test]
    fn full_reversal_preserves_prefix_and_all_rebuilt_cubes(prefix in prop::collection::vec(1_i64..10_000_000,0..5),amount in 1_i64..1_000_000_000){
        let mut history=prefix.into_iter().map(posting).collect::<Result<Vec<_>,_>>()?;
        let original=RollupProjectionBuilder::rebuild_from_genesis(&history)?;
        let mut incremental=original.clone();let group=posting(amount)?;
        let mut reverse=group.clone();
        reverse.entries=group.entries.iter().map(|e|reverse_full_entry(e,StornoMode::RedNegative)).collect::<Result<_,_>>()?;
        incremental.apply(&group)?;incremental.apply(&reverse)?;
        history.extend([group,reverse]);
        prop_assert_eq!(&incremental,&original);
        prop_assert_eq!(&incremental,&RollupProjectionBuilder::rebuild_from_genesis(&history)?);
    }
}
