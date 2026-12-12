//! Replay lot events through localization and recognize the resulting book deltas.
#![forbid(unsafe_code)]
#[path = "usn_lot_hardening/asset_quarter.rs"]
mod asset_quarter;
mod support;

use aifina_pack_ru_wasm::{
    json::{JVal, as_obj, parse_json, req_minor_str, req_str, to_jcs_string},
    localization::{BatchEvalRequest, evaluate_batch},
    math::PackErr,
    vat::DeltaOut,
};
use proptest::{
    prelude::*,
    strategy::ValueTree,
    test_runner::{RngSeed, TestRunner},
};
use support::{metadata, minor, money, run};

const CODE: &str = "RU_USN_KUDIR_LATTICE";
const SEPARATE: &str = "SEPARATE_KUDIR_LINE";
const EXCLUDED: &str = "EXCLUDED_DEDUCTIBLE_22";
const INVARIANT: &str = "aifina.tax.usn_lot_invariant_violation";
const DATE: &str = "2026-12-31";

fn evaluate(operation: &str, facts: &str) -> Result<JVal, PackErr> {
    let resp = evaluate_batch(&BatchEvalRequest {
        operation_code: operation.into(),
        effective_date: DATE.into(),
        policy_snapshot_json: to_jcs_string(&parse_json(include_str!(
            "../../atcp/tax_policies.json"
        ))?),
        batch_facts_jcs: to_jcs_string(&parse_json(facts)?),
    })?;
    parse_json(&resp.summary_jcs)
}

fn root(id: usize) -> String {
    format!("tax_01J{id:023}")
}

struct Goods {
    qty: i64,
    shortage: i64,
    sold: i64,
    net: i64,
    vat: i64,
    paid: i64,
}

impl Goods {
    fn row(&self, id: usize, prior: [i64; 2], mode: &str, extra: &str) -> String {
        format!(
            r#"{{"category":"GOODS_RESALE","root_cost_lot_id":"{}","event_date":"{DATE}","is_received_in_stock":true,"qty_rec_micro":"{}","sold_qty_cum_micro":"{}","written_off_qty_micro":"{}","cost_net":{},"input_vat":{},"paid_cum":{},"recognized_net":{},"recognized_vat":{},"vat_kudir_mode":"{mode}"{extra}}}"#,
            root(id),
            self.qty,
            self.sold,
            self.shortage,
            money(self.net),
            money(self.vat),
            money(self.paid),
            money(prior[0]),
            money(prior[1])
        )
    }

    fn apply(
        &mut self,
        (kind, scaled, amount, vat): (&str, i128, i64, i64),
    ) -> Result<(), PackErr> {
        let facts = format!(
            r#"{{"event_kind":"{kind}","qty_scaled11":"{scaled}","currency":"RUB","amount":{},"vat":{},"current_state":{{"received":"{}","sold":"{}","shortage":"{}","net_minor":"{}","vat_minor":"{}","paid_minor":"{}"}}}}"#,
            money(amount),
            money(vat),
            self.qty,
            self.sold,
            self.shortage,
            self.net,
            self.vat,
            self.paid
        );
        let value = evaluate("ru.usn.lot_delta", &facts)?;
        let m = as_obj(&value, "lot delta")?;
        self.qty = req_minor_str(m, "next_received_micro")?;
        self.sold = req_minor_str(m, "next_sold_micro")?;
        self.shortage = req_minor_str(m, "next_shortage_micro")?;
        self.net = minor(m, "next_net")?;
        self.vat = minor(m, "next_vat")?;
        self.paid = minor(m, "next_paid")?;
        Ok(())
    }
}

fn expense(
    d: &DeltaOut,
    id: usize,
    category: &str,
    date: &str,
    amount: i64,
    target: i64,
) -> Result<(), PackErr> {
    assert_eq!(d.entry_kind, "TAX_BASE");
    assert_eq!((i64::from(d.sign) * d.base_minor, d.tax_minor), (amount, 0));
    let m = metadata(d)?;
    assert_eq!(req_str(&m, "root_cost_lot_id")?, root(id));
    assert_eq!(req_str(&m, "operation_date")?, date);
    assert_eq!(req_str(&m, "category")?, category);
    assert_eq!(minor(&m, "expense_gr5")?, amount);
    assert_eq!(minor(&m, "recognized")?, target);
    Ok(())
}

fn check_pair(
    ds: &[DeltaOut],
    id: usize,
    prior: [i64; 2],
    target: [i64; 2],
) -> Result<(), PackErr> {
    let mut count = 0;
    for (i, category) in ["GOODS_COST_PP23", "INPUT_VAT_PP8"].into_iter().enumerate() {
        let amount = target[i] - prior[i];
        if amount != 0 {
            expense(&ds[count], id, category, DATE, amount, target[i])?;
            count += 1;
        }
    }
    assert_eq!(ds.len(), count);
    Ok(())
}

#[test]
fn four_event_histories_commute_for_returns_and_retro_discounts() -> Result<(), PackErr> {
    // Opening stock of 100 micro, 20 already sold but unpaid. Both
    // adjustments are admissible even before the next receipt or sale.
    for adjustment in [
        ("CUSTOMER_RETURN", 2_000_000, 0, 0),
        ("SUPPLIER_RETRO_DISCOUNT_UKD", 0, -2_000_000, -440_000),
    ] {
        let events = [
            ("RECEIPT", 10_000_000, 10_000_000, 2_200_000),
            ("SUPPLIER_PAY", 0, 9_760_000, 0),
            ("CUSTOMER_SALE", 8_000_000, 0, 0),
            adjustment,
        ];
        let mut count = 0;
        for a in 0..4 {
            for b in (0..4).filter(|&b| b != a) {
                for c in (0..4).filter(|&c| c != a && c != b) {
                    let mut lot = Goods {
                        shortage: 0,
                        qty: 100,
                        sold: 20,
                        net: 10_000_000,
                        vat: 2_200_000,
                        paid: 0,
                    };
                    let mut prior = [0, 0];
                    let mut seen = 0;
                    for index in [a, b, c, 6 - a - b - c] {
                        lot.apply(events[index])?;
                        seen |= 1 << index;
                        // Bits in event order: receipt, payment, sale, adjustment.
                        let target = match seen {
                            2 | 3 => [2_000_000, 440_000],
                            6 | 7 | 14 | 15 => [8_000_000, 1_760_000],
                            10 | 11 if adjustment.0 == "CUSTOMER_RETURN" => [0, 0],
                            10 => [1_600_000, 352_000],
                            11 => [1_800_000, 396_000],
                            _ => [0, 0],
                        };
                        let fields = format!(r#""rows":[{}]"#, lot.row(1, prior, SEPARATE, ""));
                        check_pair(&run(CODE, &fields)?, 1, prior, target)?;
                        prior = target;
                    }
                    let closing = if adjustment.0 == "CUSTOMER_RETURN" {
                        (200, 80, 20_000_000, 4_400_000)
                    } else {
                        (200, 100, 18_000_000, 3_960_000)
                    };
                    assert_eq!((lot.qty, lot.sold, lot.net, lot.vat), closing);
                    count += 1;
                }
            }
        }
        assert_eq!(count, 24);
    }
    Ok(())
}

#[test]
fn thousand_lots_close_half_minor_ties_returns_and_discounts() -> Result<(), PackErr> {
    // Each block of four includes both limiting fractions, a return and a UKD.
    // Columns: net, VAT, paid, sold, opening book, expected book.
    let cases = [
        (101, 23, 62, 8, [0, 0], [51, 12]),
        (103, 21, 124, 5, [0, 0], [52, 11]),
        (107, 25, 132, 5, [107, 25], [54, 13]),
        (99, 19, 118, 10, [111, 23], [99, 19]),
    ];
    let mut runner = TestRunner::new(ProptestConfig {
        rng_seed: RngSeed::Fixed(0x10_7A_11),
        ..ProptestConfig::default()
    });
    let order = Just((0_i64..1000).collect::<Vec<_>>())
        .prop_shuffle()
        .new_tree(&mut runner)
        .map_err(|_| PackErr::invalid("batch seed"))?
        .current();
    for close in [false, true] {
        let mut rows = Vec::new();
        let mut expected = Vec::new();
        for (i, index) in order.iter().enumerate() {
            // Add 100 net + 22 VAT per block. The increments split exactly,
            // keeping the table's odd residuals and giving 1,000 distinct lots.
            let k = index / 4;
            let case = usize::try_from(index % 4).map_err(|_| PackErr::invalid("lot index"))?;
            let (net, vat, paid, sold, mut prior, mut target) = cases[case];
            let (net, vat) = (net + 100 * k, vat + 22 * k);
            let paid = paid + if case == 0 { 61 * k } else { 122 * k };
            if case >= 2 {
                prior[0] += 100 * k;
                prior[1] += 22 * k;
            }
            let units = if case == 3 { 2 * k } else { k };
            target[0] += 50 * units;
            target[1] += 11 * units;
            let (paid, sold, prior, target) = if close {
                (net + vat, 10, target, [net, vat])
            } else {
                (paid, sold, prior, target)
            };
            rows.push(
                Goods {
                    qty: 10,
                    shortage: 0,
                    sold,
                    net,
                    vat,
                    paid,
                }
                .row(i, prior, SEPARATE, ""),
            );
            expected.push((prior, target));
        }
        let ds = run(CODE, &format!(r#""rows":[{}]"#, rows.join(",")))?;
        assert_eq!(ds.len(), if close { 1500 } else { 2000 });
        let mut offset = 0;
        let mut totals = [0_i64; 2];
        for (id, (prior, target)) in expected.into_iter().enumerate() {
            let n = if prior == target { 0 } else { 2 };
            let pair = &ds[offset..offset + n];
            check_pair(pair, id, prior, target)?;
            for i in 0..2 {
                totals[i] += prior[i] + pair.get(i).map_or(0, |d| i64::from(d.sign) * d.base_minor);
            }
            offset += n;
        }
        assert_eq!(
            totals,
            if close {
                [12_552_500, 2_761_000]
            } else {
                [7_845_250, 1_725_625]
            }
        );
    }
    Ok(())
}

fn transition(mode: &str, rows: &[&str]) -> Result<Vec<DeltaOut>, PackErr> {
    run(
        CODE,
        &format!(
            r#""effective_vat_mode":"{mode}","rows":[{}]"#,
            rows.join(",")
        ),
    )
}

fn stock(sold: i64) -> Goods {
    Goods {
        shortage: 0,
        qty: 100,
        sold,
        net: 10_000,
        vat: 2200,
        paid: 12_200,
    }
}

#[test]
fn filing_mode_cuts_every_open_lot_and_restores_only_stock_still_held() -> Result<(), PackErr> {
    let a = stock(20).row(1, [2000, 440], SEPARATE, "");
    let damaged = Goods {
        shortage: 10,
        ..stock(50)
    };
    let b = damaged.row(2, [5000, 1100], SEPARATE, "");
    let closed = stock(100).row(3, [10_000, 2200], SEPARATE, "");
    let already = stock(10).row(4, [1000, 0], EXCLUDED, "");
    for mode in ["GENERAL_22", "OSNO"] {
        let ds = transition(mode, &[&a, &closed, &b, &already])?;
        assert_eq!(ds.len(), 2);
        for (d, (id, credit, old)) in ds.iter().zip([(1, 1760, 440), (2, 880, 1100)]) {
            assert_eq!(d.entry_kind, "TAX_INPUT");
            assert_eq!((d.sign, d.base_minor, d.tax_minor), (1, 0, credit));
            let m = metadata(d)?;
            assert_eq!(req_str(&m, "category")?, "LOT_VAT_REGIME_CUT");
            assert_eq!(req_str(&m, "root_cost_lot_id")?, root(id));
            assert_eq!(req_str(&m, "operation_date")?, DATE);
            assert_eq!(req_str(&m, "vat_kudir_mode")?, EXCLUDED);
            assert_eq!(minor(&m, "purchase_book_vat")?, credit);
            assert_eq!(minor(&m, "deducted_vat")?, credit);
            assert_eq!(minor(&m, "recognized_vat")?, old);
        }
    }

    // A further 30 micro sold under full credit. Only net cost enters the book.
    let first = format!(r#","deducted_vat":{}"#, money(1760));
    let sale = stock(50).row(1, [2000, 440], EXCLUDED, &first);
    let ds = transition("GENERAL_22", &[&sale])?;
    assert_eq!(ds.len(), 1);
    expense(&ds[0], 1, "GOODS_COST_PP23", DATE, 3000, 5000)?;
    let a = stock(50).row(1, [5000, 440], EXCLUDED, &first);
    let b = damaged.row(
        2,
        [5000, 1100],
        EXCLUDED,
        &format!(r#","deducted_vat":{}"#, money(880)),
    );
    assert!(transition("OSNO", &[&a, &b])?.is_empty());
    for mode in ["EXEMPT_145", "USN_VAT_5", "USN_VAT_7"] {
        let ds = transition(mode, &[&a, &b])?;
        assert_eq!(ds.len(), 2);
        for (d, (id, restored, retained, old)) in
            ds.iter().zip([(1, 1100, 660, 440), (2, 880, 0, 1100)])
        {
            assert_eq!(d.entry_kind, "TAX_OUTPUT");
            assert_eq!((d.sign, d.base_minor, d.tax_minor), (1, 0, restored));
            let m = metadata(d)?;
            assert_eq!(req_str(&m, "category")?, "LOT_VAT_REGIME_RESTORE");
            assert_eq!(req_str(&m, "root_cost_lot_id")?, root(id));
            assert_eq!(req_str(&m, "operation_date")?, DATE);
            assert_eq!(req_str(&m, "vat_kudir_mode")?, SEPARATE);
            assert_eq!(minor(&m, "restored_vat")?, restored);
            assert_eq!(minor(&m, "deducted_vat")?, retained);
            assert_eq!(minor(&m, "recognized_vat")?, old);
        }
    }
    let retained = format!(r#","deducted_vat":{}"#, money(660));
    for (sold, target) in [(50, [5000, 440]), (75, [7500, 990]), (100, [10_000, 1540])] {
        let row = stock(sold).row(1, [5000, 440], SEPARATE, &retained);
        check_pair(&transition("USN_VAT_5", &[&row])?, 1, [5000, 440], target)?;
    }
    Ok(())
}

#[test]
fn transition_guards_and_partial_credit_ceiling() -> Result<(), PackErr> {
    let mut lot = stock(50);
    lot.apply(("LOT_VAT_REGIME_RESTORE", 0, 0, 0))?;
    assert_eq!(
        (lot.net, lot.vat, lot.paid, lot.qty, lot.sold),
        (10_000, 2200, 12_200, 100, 50)
    );
    let row = |credit| {
        lot.row(
            1,
            [5000, 1100],
            EXCLUDED,
            &format!(
                r#","restore_to_kudir_vat":true,"deducted_vat":{}"#,
                money(credit)
            ),
        )
    };
    let ds = run(CODE, &format!(r#""rows":[{}]"#, row(900)))?;
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0].tax_minor, 900);
    assert_eq!(minor(&metadata(&ds[0])?, "deducted_vat")?, 0);
    let missing = lot.row(1, [5000, 1100], EXCLUDED, "");
    let separate = lot.row(1, [5000, 1100], SEPARATE, "");
    for result in [
        transition("EXEMPT_145", &[&missing]),
        transition("USN_VAT_7", &[&row(1101)]),
        transition("USN_VAT_7", &[&row(-1)]),
        transition("GENERAL_22", &[&row(900)]),
        transition("OSNO", &[&separate, &separate]),
    ] {
        assert!(matches!(result, Err(e) if e.code == INVARIANT));
    }
    let foreign = separate.replace("RUB", "EUR");
    assert!(
        matches!(transition("OSNO", &[&foreign]), Err(e) if e.code == "aifina.tax.invalid_input")
    );
    assert!(transition("USN_VAT_7", &[])?.is_empty());
    Ok(())
}

#[test]
fn locked_lot_precedes_invalid_event_facts() {
    let locked = r#"{"period_lock_status":"FILED_LOCKED","event_kind":"UNSUPPORTED"}"#;
    assert!(
        matches!(evaluate("ru.usn.lot_delta", locked), Err(e) if e.code == "aifina.tax.period_locked")
    );
    let malformed = r#"{"event_date":"2026-12-31","period_lock_status":"FILED_LOCKED"}"#;
    let valid = stock(0).row(1, [0, 0], SEPARATE, "");
    assert!(
        matches!(transition("OSNO", &[&valid, malformed]), Err(e) if e.code == "aifina.tax.period_locked")
    );
}

#[test]
fn odd_credit_keeps_the_half_kopeck_with_sold_stock_on_replay() -> Result<(), PackErr> {
    let lot = Goods {
        qty: 2,
        shortage: 0,
        sold: 1,
        net: 100,
        vat: 23,
        paid: 123,
    };
    let restore = lot.row(
        1,
        [50, 0],
        EXCLUDED,
        &format!(r#","deducted_vat":{}"#, money(23)),
    );
    let ds = transition("EXEMPT_145", &[&restore])?;
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0].tax_minor, 11);
    assert_eq!(minor(&metadata(&ds[0])?, "deducted_vat")?, 12);
    let balance = format!(r#","deducted_vat":{}"#, money(12));
    let same = lot.row(1, [50, 0], SEPARATE, &balance);
    assert!(transition("EXEMPT_145", &[&same])?.is_empty());
    let last = Goods { sold: 2, ..lot }.row(1, [50, 0], SEPARATE, &balance);
    check_pair(&transition("EXEMPT_145", &[&last])?, 1, [50, 0], [100, 11])
}
