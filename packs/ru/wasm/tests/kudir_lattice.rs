//! Fast A/B book replay against the same batch entry point as the component.
#![forbid(unsafe_code)]
use aifina_pack_ru_wasm::{
    dispatch_procedure,
    json::{as_obj, parse_json, req_minor_str, req_obj, req_str},
};
use aifina_pack_ru_wasm::{math::PackErr, vat::DeltaOut};

const CATALOG: &str = include_str!("../../atcp/catalogs/catalog_attributes.json");
const ROOT: &str = "tax_01J00000000000000000000001";

fn money(value: i64) -> String {
    format!(r#"{{"minor":"{value}","currency":"RUB"}}"#)
}

fn row(category: &str, date: &str, fields: &str) -> String {
    format!(
        r#"{{"catalog_attrs":{CATALOG},"rows":[{{"category":"{category}","root_cost_lot_id":"{ROOT}","event_date":"{date}",{fields}}}]}}"#
    )
}

#[derive(Default)]
struct Lot {
    received: bool,
    cost_net: i64,
    input_vat: i64,
    paid: i64,
    sold: i64,
    shortage: i64,
    prior: [i64; 2],
    cut: bool,
    restore: bool,
    excluded: bool,
}
impl Lot {
    fn standard() -> Self {
        Self {
            cost_net: 10_000_000,
            input_vat: 2_200_000,
            ..Self::default()
        }
    }

    fn snapshot(&self) -> String {
        let mode = if self.excluded {
            "EXCLUDED_DEDUCTIBLE_22"
        } else {
            "SEPARATE_KUDIR_LINE"
        };
        let net = if self.received { self.cost_net } else { 0 };
        let vat = if self.received { self.input_vat } else { 0 };
        row(
            "GOODS_RESALE",
            "2026-10-22",
            &format!(
                r#""is_received_in_stock":{},"qty_rec_micro":"{}","sold_qty_cum_micro":"{}","written_off_qty_micro":"{}","cost_net":{},"input_vat":{},"paid_cum":{},"recognized_net":{},"recognized_vat":{},"vat_kudir_mode":"{mode}","cut_to_full_credit":{},"restore_to_separate_kudir":{}"#,
                self.received,
                if self.received { 100 } else { 0 },
                self.sold,
                self.shortage,
                money(net),
                money(vat),
                money(self.paid),
                money(self.prior[0]),
                money(self.prior[1]),
                self.cut,
                self.restore
            ),
        )
    }

    fn apply(&mut self) -> Result<Vec<DeltaOut>, PackErr> {
        let result = dispatch_procedure("RU_USN_KUDIR_LATTICE", &self.snapshot())?;
        for d in &result {
            let metadata = parse_json(&d.metadata_json)?;
            let obj = as_obj(&metadata, "metadata")?;
            assert_eq!(req_str(obj, "root_cost_lot_id")?, ROOT);
            let i = match req_str(obj, "category")? {
                "GOODS_COST_PP23" => 0,
                "INPUT_VAT_PP8" => 1,
                "LOT_VAT_REGIME_CUT" => {
                    self.excluded = true;
                    continue;
                }
                "LOT_VAT_REGIME_RESTORE" => {
                    self.excluded = false;
                    self.prior[1] = req_minor_str(req_obj(obj, "recognized_vat")?, "minor")?;
                    continue;
                }
                other => unreachable!("unexpected {other}"),
            };
            self.prior[i] += i64::from(d.sign) * d.base_minor;
        }
        Ok(result)
    }
}

#[test]
fn every_receipt_payment_sale_order_closes_each_book_category_exactly() {
    for order in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let mut lot = Lot::standard();
        for (index, event) in order.into_iter().enumerate() {
            match event {
                0 => lot.received = true,
                1 => lot.paid = 6_100_000,
                _ => lot.sold = 80,
            }
            lot.apply().expect("apply lot facts");
            assert_eq!(
                lot.prior,
                if index == 2 {
                    [5_000_000, 1_100_000]
                } else {
                    [0, 0]
                }
            );
        }
        lot.sold = 100;
        lot.paid = 12_200_000;
        lot.apply().expect("apply lot facts");
        assert_eq!(lot.prior, [10_000_000, 2_200_000]);
        assert!(lot.apply().expect("apply lot facts").is_empty());
        lot.sold = 90;
        lot.shortage = 10;
        let returned = lot.apply().expect("apply lot facts");
        assert!(returned.iter().all(|d| d.sign == -1));
        assert_eq!(lot.prior, [9_000_000, 1_980_000]);
    }
}

#[test]
fn regime_cut_excludes_shortage_and_preserves_old_vat_on_replay() {
    let mut lot = Lot {
        received: true,
        paid: 12_200_000,
        sold: 50,
        shortage: 10,
        ..Lot::standard()
    };
    lot.apply().expect("apply lot facts");
    lot.cut = true;
    let result = lot.apply().expect("apply lot facts");
    assert_eq!((result.len(), result[0].tax_minor), (1, 880_000));
    assert!(lot.apply().expect("apply lot facts").is_empty());
    lot.sold = 90;
    lot.apply().expect("apply lot facts");
    assert_eq!(lot.prior, [9_000_000, 1_100_000]);
    lot.sold = 91;
    assert_eq!(
        dispatch_procedure("RU_USN_KUDIR_LATTICE", &lot.snapshot())
            .expect_err("oversold")
            .code,
        "aifina.tax.usn_lot_invariant_violation"
    );
}

#[test]
fn all_24_four_event_permutations_close_telescopically_and_replay_idempotently() {
    let mut perms = Vec::with_capacity(24);
    for a in 0..4u8 {
        for b in 0..4u8 {
            for c in 0..4u8 {
                if b != a && c != a && c != b {
                    perms.push([a, b, c, 6 - a - b - c]);
                }
            }
        }
    }
    assert_eq!(perms.len(), 24);
    for order in perms {
        let (mut lot, mut ns, mut vs) = (Lot::standard(), 0i64, 0i64);
        for ev in order {
            match ev {
                0 => lot.received = true,
                1 => lot.paid += 4_880_000,
                2 => lot.sold += 80,
                _ => lot.paid += 7_320_000,
            }
            for d in lot.apply().expect("4-ev") {
                let m = parse_json(&d.metadata_json).expect("json");
                let o = as_obj(&m, "m").expect("obj");
                assert_eq!(req_str(o, "root_cost_lot_id").expect("r"), ROOT);
                let x = i64::from(d.sign) * d.base_minor;
                if req_str(o, "category").expect("c") == "GOODS_COST_PP23" {
                    ns += x;
                } else {
                    vs += x;
                }
            }
            let exp = match (lot.received && lot.sold > 0, lot.paid) {
                (false, _) | (_, 0) => [0, 0],
                (_, 4_880_000) => [4_000_000, 880_000],
                (_, 7_320_000) => [6_000_000, 1_320_000],
                _ => [8_000_000, 1_760_000],
            };
            assert_eq!((lot.prior, [ns, vs]), (exp, exp));
            assert!(lot.apply().expect("idem").is_empty());
        }
        lot.sold = 100;
        assert_eq!(
            (lot.apply().expect("close").len(), lot.prior),
            (2, [10_000_000, 2_200_000])
        );
        assert!(lot.apply().expect("idem").is_empty());
        (lot.cost_net, lot.input_vat, lot.paid, lot.sold) = (9_000_000, 1_980_000, 10_980_000, 80);
        assert!(lot.apply().expect("ukd").iter().all(|d| d.sign == -1));
        assert_eq!(lot.prior, [7_200_000, 1_584_000]);
        assert!(lot.apply().expect("idem").is_empty());
    }
}

#[test]
fn reverse_vat_regime_restore_resumes_kudir_vat_without_double_counting() {
    let mut lot = Lot::standard();
    (lot.received, lot.paid, lot.sold, lot.shortage) = (true, 12_200_000, 50, 10);
    lot.apply().expect("init");
    assert_eq!(lot.prior, [5_000_000, 1_100_000]);
    lot.cut = true;
    let c = lot.apply().expect("cut");
    assert_eq!((c.len(), c[0].sign, c[0].tax_minor), (1, 1, 880_000));
    (lot.cut, lot.sold) = (false, 70);
    assert_eq!(
        (lot.apply().expect("ex").len(), lot.prior),
        (1, [7_000_000, 1_100_000])
    );
    lot.restore = true;
    let r = lot.apply().expect("restore");
    assert_eq!((r.len(), r[0].sign, r[0].tax_minor), (1, -1, 440_000));
    assert_eq!(r[0].entry_kind, "TAX_INPUT");
    lot.restore = false;
    assert!(!lot.excluded && lot.apply().expect("idem").is_empty());
    lot.sold = 90;
    let fin = lot.apply().expect("resumed");
    let v = fin
        .iter()
        .find(|d| d.metadata_json.contains("INPUT_VAT_PP8"))
        .expect("vat");
    assert_eq!((fin.len(), v.sign, v.base_minor), (2, 1, 440_000));
    assert_eq!(lot.prior, [9_000_000, 1_980_000]);
    (lot.cut, lot.restore) = (true, true);
    let e = dispatch_procedure("RU_USN_KUDIR_LATTICE", &lot.snapshot()).expect_err("conflict");
    assert_eq!(e.code, "aifina.tax.usn_lot_invariant_violation");
}

#[test]
fn services_use_later_date_and_asset_quarters_close_the_residual() {
    let service = row(
        "SERVICE_MAT_EXPENSE",
        "2026-06-30",
        &format!(
            r#""paid_on":"2026-06-12","accepted_on":"2026-06-24","recognized":{},"accepted_cost":{},"paid_cum":{}"#,
            money(0),
            money(1100),
            money(900)
        ),
    );
    let result = dispatch_procedure("ru.kudir.evaluate_lattice", &service).expect("service");
    assert_eq!(result[0].base_minor, 900);
    assert!(result[0].metadata_json.contains("2026-06-24"));
    for (date, paid_before, expected) in [
        ("2026-06-29", 0, 0),
        ("2026-06-30", 0, 34),
        ("2026-09-30", 34, 34),
        ("2026-12-31", 68, 33),
    ] {
        let asset = row(
            "FA_QUARTERLY_SHARE",
            date,
            &format!(
                r#""commissioned_on":"2026-05-01","paid_on":"2026-06-01","recognized":{},"paid_cost":{},"useful_life_months":40,"pre_transition_asset":false"#,
                money(paid_before),
                money(101)
            ),
        );
        let result = dispatch_procedure("RU_USN_KUDIR_LATTICE", &asset).expect("asset");
        assert_eq!(result.iter().map(|d| d.base_minor).sum::<i64>(), expected);
    }
}

#[test]
fn transferred_assets_follow_signed_lifetime_weights_from_transition() {
    for (life, first_year, second_year) in [(36, 101, 0), (37, 51, 30), (181, 11, 10)] {
        for (year, prior, due) in [(2026, 0, first_year), (2027, first_year, second_year)] {
            let facts = format!(
                r#""commissioned_on":"2024-01-15","paid_on":"2024-02-01","transition_on":"2026-01-01","recognized":{},"paid_cost":{},"useful_life_months":{life},"pre_transition_asset":true"#,
                money(prior),
                money(101)
            );
            let batch = row("FA_QUARTERLY_SHARE", &format!("{year}-12-31"), &facts);
            let ds =
                dispatch_procedure("RU_USN_KUDIR_LATTICE", &batch).expect("transfer installments");
            assert_eq!(ds.iter().map(|d| d.base_minor).sum::<i64>(), due);
            let disposed =
                format!(r#"{facts},"disposed_on":"2026-10-15","recapture_start_on":"2026-01-01""#);
            assert_eq!(
                dispatch_procedure(
                    "RU_USN_KUDIR_LATTICE",
                    &row("FA_QUARTERLY_SHARE", "2026-12-31", &disposed)
                )
                .expect_err("early disposal")
                .code,
                "aifina.tax.usn_fa_early_disposal_recapture"
            );
        }
    }
}
