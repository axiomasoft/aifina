use super::*;
use aifina_core::{CurrencyCode, Money, MoneyAllocation};
use proptest::{
    prelude::*,
    test_runner::{Config, RngSeed},
};

fn money(n: i64) -> String {
    format!(r#"{{"currency":"RUB","minor":"{n}"}}"#)
}

fn reward(items: &str, weights: &str, mode: &str) -> String {
    format!(
        r#"{{"nettingPeriod":"{mode}","periodKey":"2026-04","rateWeights":{{{weights}}},"rewardItems":[{items}]}}"#
    )
}

#[test]
fn reward_corpus() -> Result<(), PackErr> {
    let mut ids = Vec::new();
    for i in 0..28 {
        let id = format!("MARKETPLACE-REWARD_OFFSET-{i:03}");
        let path = format!(
            "{}/../../../tools/statutory_harness/vectors/10_sellers_wb_ozon_eaeu/{id}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let raw = std::fs::read_to_string(path).map_err(|e| PackErr::invalid(e.to_string()))?;
        let v = parse_json(&raw)?;
        let root = as_obj(&v, "vector")?;
        assert_eq!(req_str(root, "id")?, id);
        let [command] = req_arr(root, "commands")? else {
            return Err(PackErr::invalid("expected one command"));
        };
        let c = as_obj(command, "command")?;
        assert_eq!(req_str(c, "op")?, "marketplace.reward_offset");
        let facts = req_obj(c, "facts")?;
        let rate = req_obj(facts, "vat_rate")?;
        let (n, d) = (req_i64(rate, "rate_num")?, req_i64(rate, "rate_den")?);
        assert!(matches!(
            (n, d),
            (5, 105) | (7, 107) | (10, 110) | (22, 122)
        ));
        assert_eq!(req_str(rate, "rounding_mode")?, "HALF_UP");
        let m = req_obj(facts, "negative_reward")?;
        assert_eq!(req_str(m, "currency")?, "RUB");
        let neg = req_minor_str(m, "minor")?;
        assert!(neg < 0);
        let rc = format!("{n}/{d}");
        let wb = reward(
            &money(neg),
            &format!(r#""{rc}":{}"#, money(1)),
            "REPORT_WEEKLY",
        );
        let rows = run_snap("", &wb)?;
        assert_eq!(rows.len(), 1, "{id}");
        let row = &rows[0];
        let meta = meta(row)?;
        assert_eq!(req_str(&meta, "rate_code")?, rc);
        let expected = req_obj(root, "expected_registers")?;
        for (key, value) in [
            ("offset", row.base_minor),
            ("additional_tax", row.tax_minor),
        ] {
            let e = req_obj(expected, key)?;
            assert_eq!(
                (req_str(e, "currency")?, req_minor_str(e, "minor")?),
                ("RUB", value),
                "{id}"
            );
        }
        assert_eq!(req_str(&meta, "kvo")?, req_str(expected, "kvo")?);
        assert_eq!((row.entry_kind.as_str(), row.sign), ("TAX_OUTPUT", 1));
        ids.push(id);
    }
    assert_eq!(ids.len(), 28);
    println!("executed {} {ids:?}", ids.len());
    Ok(())
}

fn trace(a: i64, b: i64, net: i64, reverse: bool, monthly: bool) -> Result<(), PackErr> {
    let mode = if monthly {
        "MONTHLY_UPD_TRUEUP"
    } else {
        "REPORT_WEEKLY"
    };
    let mut weights = [
        format!(r#""10/110":{}"#, money(a)),
        format!(r#""22/122":{}"#, money(b)),
    ];
    let mut sales = Vec::new();
    for (fp, seg, paid, rc) in [
        ("a", "B2C_KVO26", a, "10/110"),
        ("b", "B2B_UPD_KVO01", b, "22/122"),
        ("c", "EAEU_BUYOUT_MP", 122, "22/122"),
    ] {
        let inn = if fp == "a" {
            ""
        } else {
            r#","buyerTaxId":"7707083893""#
        };
        let settlement = if reverse { "PAID" } else { "PENDING" };
        sales.push(format!(r#"{{"paymentStatus":"{settlement}","netForPay":{},"buyerPaid":{},"buyerSegment":"{seg}"{inn},"economicDate":"2026-04-10","fingerprint":"{fp}","operation":"SALE","vatRateCode":"{rc}"}}"#,money(paid/2),money(paid)));
    }
    if reverse {
        weights.reverse();
        sales.reverse();
    }
    let wb = reward(
        &format!("{},{}", money(net - 10), money(10)),
        &weights.join(","),
        mode,
    );
    let rows = run_snap(&sales.join(","), &wb)?;
    let expect = [
        ("a", "26", "RETAIL_B2C", a, (a + 5) / 11),
        ("b", "01", "7707083893", b, (b * 22 + 61) / 122),
        ("c", "01", "7721546864", 122, 22),
    ];
    for (row, (fp, kvo, recipient, gross, tax)) in rows[..3].iter().zip(expect) {
        let m = meta(row)?;
        assert_eq!((row.entry_kind.as_str(), row.sign), ("TAX_OUTPUT", 1));
        assert_eq!(
            (
                req_str(&m, "fingerprint")?,
                req_str(&m, "kvo")?,
                req_str(&m, "recipient")?
            ),
            (fp, kvo, recipient)
        );
        assert_eq!(
            (
                row.base_minor,
                row.tax_minor,
                req_minor_str(&m, "revenue_net_minor")?
            ),
            (gross, tax, gross - tax)
        );
    }
    let extra = &rows[3..];
    if net >= 0 {
        assert_eq!(extra.len(), usize::from(net > 0));
        if let Some(row) = extra.first() {
            assert_eq!(
                (row.entry_kind.as_str(), row.base_minor, row.tax_minor),
                ("UPD_EXPENSE", net, 0)
            );
        }
    } else {
        let total =
            Money::new(-net, CurrencyCode::RUB).map_err(|e| PackErr::invalid(e.to_string()))?;
        let shares =
            MoneyAllocation::allocate_keyed(total, &[("10/110", a.into()), ("22/122", b.into())])
                .map_err(|e| PackErr::invalid(e.to_string()))?;
        let mut seen = BTreeSet::new();
        let mut gross = 0;
        for row in extra {
            let m = meta(row)?;
            let rc = req_str(&m, "rate_code")?;
            assert!(seen.insert(rc.to_owned()));
            let value = shares[rc].minor;
            let vat = if rc == "10/110" {
                (value + 5) / 11
            } else {
                (value * 22 + 61) / 122
            };
            assert_eq!((row.base_minor, row.tax_minor, row.sign), (value, vat, 1));
            assert_eq!(req_bool(&m, "provisional")?, monthly);
            assert_eq!(req_minor_str(&m, "other_income_net_minor")? + vat, value);
            gross += value;
        }
        assert_eq!(gross, -net);
    }
    Ok(())
}

proptest! {
 #![proptest_config(Config{cases:1000,rng_seed:RngSeed::Fixed(0x5E11_EA26),..Config::default()})]
 #[test]
 fn allocation_and_sales_partition(a in 1i64..1000000,b in 1i64..1000000,net in -9000000i64..=9000000,reverse in any::<bool>(),monthly in any::<bool>()){
 trace(a,b,net,reverse,monthly).map_err(|e|TestCaseError::fail(e.detail))?;
 }
}

#[test]
fn residuals_and_bounds() -> Result<(), PackErr> {
    for (a, b, total, winner) in [(1, 3, 2, "22/122"), (1, 1, 1, "10/110")] {
        let weights = format!(r#""22/122":{},"10/110":{}"#, money(b), money(a));
        let rows = run_snap("", &reward(&money(-total), &weights, "REPORT_WEEKLY"))?;
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (req_str(&meta(&rows[0])?, "rate_code")?, rows[0].base_minor),
            (winner, total)
        );
    }
    trace(1, 1, 0, false, true)?;
    for (items, w, detail) in [
        (money(-1), 0, "total allocation weight must be positive"),
        (
            format!("{},{}", money(crate::math::MAX_GL_MINOR), money(1)),
            1,
            "net reward exceeds GL bounds",
        ),
    ] {
        let wb = reward(
            &items,
            &format!(r#""22/122":{}"#, money(w)),
            "REPORT_WEEKLY",
        );
        assert_eq!(run_snap("", &wb), Err(PackErr::invalid(detail)));
    }
    Ok(())
}
