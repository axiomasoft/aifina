use crate::engines::marketplaces::*;
use aifina_core::{CurrencyCode, OrgId, WireMoney, canonicalize_jcs_string};
use aifina_tax::adapters::dispatch::PackHost;
use aifina_tax_host::CountryPackHost;
use aifina_testkit::vat_scenario::fixtures;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const NOW: i64 = 1_775_779_200_000;
type Expected = (&'static str, i8, i64, i64, &'static str, &'static str);

fn check(rows: &[SellerTaxDelta], expect: &[Expected], pack: &InstalledSellerTaxPack) -> Test {
    assert_eq!(rows.len(), expect.len());
    for (row, &(kind, sign, base, tax, account, kvo)) in rows.iter().zip(expect) {
        assert_eq!(
            (
                row.entry_kind.as_str(),
                row.sign,
                row.base_minor,
                row.tax_minor,
                row.gl_account_code.as_deref()
            ),
            (kind, sign, base, tax, Some(account))
        );
        let tags: Vec<_> = (!kvo.is_empty())
            .then(|| (format!("KVO:{kvo}"), sign))
            .into_iter()
            .collect();
        assert_eq!(row.tags, tags);
        let m: Value = serde_json::from_str(&row.metadata_json)?;
        assert_eq!(canonicalize_jcs_string(&m)?, row.metadata_json);
        assert_eq!(m["kvo"], kvo);
        assert_eq!(m["pack_sha256"], pack.pack_sha256());
        assert_eq!(m["rule_snapshot_hash"], pack.rule_snapshot_hash());
    }
    Ok(())
}

#[test]
fn signed_policy_matrix() -> Test {
    let _host = super::tax_tests::SELLER_HOST.blocking_lock();
    let release = fixtures::build_ru_vat_release(NOW / 1000)?;
    let archive = CountryPackHost.archive(&serde_json::from_value(release.request)?)?;
    assert_eq!(hex::encode(Sha256::digest(&archive.bytes)), release.digest);
    let publisher = hex::encode(
        ed25519_dalek::SigningKey::from_bytes(&[25; 32])
            .verifying_key()
            .as_bytes(),
    );
    let pack = InstalledSellerTaxPack::from_signed_archive(&archive, &publisher)?;
    let digest = archive.parse()?.0.wasm_module_sha256.ok_or("digest")?;
    let wasm = archive.module.ok_or("module")?;
    let mut runner = CountryPackHost.component(&wasm, &digest, OrgId::generate().as_str(), NOW)?;
    let m = |n| WireMoney::new(n, CurrencyCode::RUB);
    let mut compare = |lines: Vec<Value>,
                       wb: Option<Value>,
                       policy: &str,
                       expect: &[Expected]|
     -> Test<Vec<SellerTaxDelta>> {
        let request = SellerTaxRequest {
            currency: CurrencyCode::RUB,
            input_vat_deductible: true,
            marketplace_inn: "7721546864".into(),
            wb_netting_period: None,
            ozon_premium_policy: Some(policy.into()),
            lines: lines
                .into_iter()
                .map(serde_json::from_value)
                .collect::<Result<_, _>>()?,
            wb_reward: wb.map(serde_json::from_value).transpose()?,
        };
        let native = pack.run_native(&request);
        let guest = pack.run_with_runner(&mut runner, &request);
        if expect.is_empty() {
            let n = native.err().ok_or("expected rejection")?;
            let g = guest.err().ok_or("expected rejection")?;
            assert_eq!(
                (n.code.as_str(), n.status),
                ("aifina.tax.invalid_input", 422)
            );
            assert_eq!(
                (g.code.as_str(), g.status),
                ("aifina.tax.component_failed", 422),
                "{g:?}"
            );
            assert!(g.detail.contains(&n.detail), "{g:?}");
            return Ok(vec![]);
        }
        let rows = guest?;
        assert_eq!(rows, native?);
        check(&rows, expect, &pack)?;
        Ok(rows)
    };
    let sale = |day: &str, pts| json!({"fingerprint":"sale","operation":"SALE","buyerSegment":"B2C_KVO26","qtyMicro":"1000000","netForPay":m(50000000),"buyerPaid":m(50000000),"economicDate":"2026-11-30","vatRateCode":"22/122","servicesBeforeDiscount":m(9000000),"redeemedPoints":m(pts),"redemptionDate":day});
    for (day, pts, expense, mode) in [
        ("2026-11-30", 3500000, 5500000, "POINTS_OFFSET"),
        ("2026-12-01", 0, 9000000, "DIRECT_DISCOUNT"),
    ] {
        let rows = compare(
            vec![sale(day, pts)],
            None,
            "EXEMPT",
            &[
                ("TAX_OUTPUT", 1, 50000000, 9016393, "68.02", "26"),
                ("UPD_EXPENSE", 1, expense, 0, "44.01", ""),
            ],
        )?;
        assert_eq!(
            serde_json::from_str::<Value>(&rows[1].metadata_json)?["regime"],
            mode
        );
    }
    compare(vec![sale("2026-12-01", 1)], None, "EXEMPT", &[])?;
    let mut direct = sale("2026-12-01", 0);
    direct["buyerSegment"] = json!("EAEU_DIRECT_EXPORT");
    compare(vec![direct], None, "EXEMPT", &[])?;
    for (policy, expected, income) in [
        (
            "EXEMPT",
            ("POINTS_PREMIUM_INCOME", 1, 122, 0, "91.01", ""),
            "122",
        ),
        (
            "PRICE_LINKED_ART162",
            ("TAX_OUTPUT", 1, 122, 22, "68.02", "26"),
            "100",
        ),
    ] {
        let premium = json!({"fingerprint":"act","operation":"POINTS_PREMIUM","buyerSegment":"B2C_KVO26","qtyMicro":"0","netForPay":m(122),"redeemedPoints":m(122),"redemptionDate":"2026-11-30","documentRef":"ACT","vatRateCode":"22/122"});
        let rows = compare(vec![premium], None, policy, &[expected])?;
        assert_eq!(
            serde_json::from_str::<Value>(&rows[0].metadata_json)?["points_income_minor"],
            income
        );
    }
    for (total, low, high, targets) in [
        (2, 1, 3, vec![("22/122", 2, 0)]),
        (1, 1, 1, vec![("10/110", 1, 0)]),
        (
            232,
            110,
            122,
            vec![("10/110", 110, 10), ("22/122", 122, 22)],
        ),
    ] {
        let wb = json!({"periodKey":"2026-04","nettingPeriod":"REPORT_WEEKLY","isClosingUpd":true,
            "rewardItems":[m(-total)],"rateWeights":{"22/122":m(high),"10/110":m(low)},"provisional":[]});
        let expected: Vec<_> = targets
            .iter()
            .map(|&(_, gross, tax)| ("TAX_OUTPUT", 1, gross, tax, "68.02", "26"))
            .collect();
        let rows = compare(vec![], Some(wb), "EXEMPT", &expected)?;
        for (row, (rate, _, _)) in rows.iter().zip(targets) {
            assert_eq!(
                serde_json::from_str::<Value>(&row.metadata_json)?["rate_code"],
                rate
            );
        }
    }
    let comp = ("TAX_OUTPUT", 1, 6100000, 1100000, "68.02", "26");
    let reverse = ("TAX_OUTPUT", -1, 6100000, 1100000, "68.02", "26");
    let prior = |gross, vat, net, upd| json!({"rateCode":"22/122","compGross":m(gross),"vat":m(vat),"netIncome":m(net),"updExpense":m(upd)});
    for (mode, items, prev, expected) in [
        ("REPORT_WEEKLY", vec![-6100000], vec![], vec![comp]),
        (
            "MONTHLY_UPD_TRUEUP",
            vec![-6100000, 9000000],
            vec![prior(6100000, 1100000, 5000000, 0)],
            vec![reverse, ("UPD_EXPENSE", 1, 2900000, 0, "44.01", "")],
        ),
        (
            "MONTHLY_UPD_TRUEUP",
            vec![2900000, -9000000],
            vec![prior(0, 0, 0, 2900000)],
            vec![comp, ("UPD_EXPENSE", -1, 2900000, 0, "44.01", "")],
        ),
        (
            "MONTHLY_UPD_TRUEUP",
            vec![-6100000, 6100000],
            vec![prior(6100000, 1100000, 5000000, 0)],
            vec![reverse],
        ),
    ] {
        let wb = json!({"periodKey":"2026-04","nettingPeriod":mode,"isClosingUpd":true,"documentRef":"UPD","rewardItems":items.into_iter().map(m).collect::<Vec<_>>(),"rateWeights":{"22/122":m(1)},"provisional":prev});
        let rows = compare(vec![], Some(wb), "EXEMPT", &expected)?;
        assert_eq!(
            serde_json::from_str::<Value>(&rows[0].metadata_json)?["other_income_net_minor"],
            "5000000"
        );
    }
    Ok(())
}
