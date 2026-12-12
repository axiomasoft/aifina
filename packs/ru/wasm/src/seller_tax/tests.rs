mod properties;
use super::*;
use crate::dispatch_procedure;

const POL: &str = r#"{"accounts":{"other_expense":"91.02","other_income":"91.01","sales_revenue":"90.01.1","selling_expense":"44.01","vat_payable":"68.02"},"entries":{"loss_compensation":"LOSS_COMPENSATION","penalty_expense":"NON_DEDUCTIBLE_PENALTY","points_premium_income":"POINTS_PREMIUM_INCOME","points_premium_vat":"TAX_OUTPUT","points_service_upd":"UPD_EXPENSE","return_vat":"TAX_INPUT","reward_comp_vat":"TAX_OUTPUT","reward_upd_expense":"UPD_EXPENSE","sale_vat":"TAX_OUTPUT"},"input_vat_deductible":true,"kvo_retail":"26","kvo_return_retail":"17","kvo_return_upd":"18","kvo_upd":"01","marketplace_inn":"7721546864","ozon_direct_discount_from":"2026-12-01","ozon_points_offset_until":"2026-11-30","ozon_premium_policy":"EXEMPT","rates":{"5/105":{"rate_den":105,"rate_num":5,"rounding_mode":"HALF_UP","rule_code":"five"},"7/107":{"rate_den":107,"rate_num":7,"rounding_mode":"HALF_UP","rule_code":"seven"},"10/110":{"rate_den":110,"rate_num":10,"rounding_mode":"HALF_UP","rule_code":"ten"},"22/122":{"rate_den":122,"rate_num":22,"rounding_mode":"HALF_UP","rule_code":"ru.vat.22_122.advance"}},"rounding_mode":"HALF_UP","wb_netting_period":"MONTHLY_UPD_TRUEUP"}"#;

fn meta(d: &DeltaOut) -> Result<BTreeMap<String, JVal>, PackErr> {
    as_obj(&parse_json(&d.metadata_json)?, "metadata").cloned()
}
fn run_snap(lines: &str, wb: &str) -> Result<Vec<DeltaOut>, PackErr> {
    let s = format!(
        r#"{{"currency":"RUB","lines":[{lines}],"pack_sha256":"p1","policy":{POL},"rule_snapshot_hash":"r1","wb_reward":{wb}}}"#
    );
    dispatch_procedure("ru.marketplace.seller_tax", &s)
}

#[test]
fn reward_period_trueup() -> Result<(), PackErr> {
    let wb1 = r#"{"isClosingUpd":false,"nettingPeriod":"MONTHLY_UPD_TRUEUP","periodKey":"2026-04","rateWeights":{"22/122":{"currency":"RUB","minor":"61000000"}},"rewardItems":[{"currency":"RUB","minor":"-6100000"}]}"#;
    let d1 = run_snap("", wb1)?;
    let m1 = meta(&d1[0])?;
    assert_eq!((d1.len(), d1[0].sign, d1[0].base_minor), (1, 1, 6_100_000));
    assert_eq!(d1[0].tax_minor, 1_100_000);
    assert_eq!(req_str(&m1, "other_income_net_minor")?, "5000000");
    assert_eq!(req_str(&m1, "kvo")?, "26");
    assert_eq!(req_str(&m1, "basis")?, "ONE_SIDED_CERTIFICATE_26");
    let wb2 = r#"{"documentRef":"UPD-2026-04","isClosingUpd":true,"nettingPeriod":"MONTHLY_UPD_TRUEUP","periodKey":"2026-04","provisional":[{"compGross":{"currency":"RUB","minor":"6100000"},"netIncome":{"currency":"RUB","minor":"5000000"},"rateCode":"22/122","updExpense":{"currency":"RUB","minor":"0"},"vat":{"currency":"RUB","minor":"1100000"}}],"rateWeights":{"22/122":{"currency":"RUB","minor":"61000000"}},"rewardItems":[{"currency":"RUB","minor":"-6100000"},{"currency":"RUB","minor":"9000000"}]}"#;
    let d2 = run_snap("", wb2)?;
    let (mr, mu) = (meta(&d2[0])?, meta(&d2[1])?);
    assert_eq!((d2.len(), d2[0].sign, d2[0].base_minor), (2, -1, 6_100_000));
    assert_eq!(d2[0].tax_minor, 1_100_000);
    assert!(req_bool(&mr, "reversal")?);
    assert_eq!(req_str(&mr, "kvo")?, "26");
    assert_eq!((d2[1].sign, d2[1].base_minor), (1, 2_900_000));
    assert_eq!(req_str(&mu, "upd_expense_minor")?, "2900000");
    assert_eq!(req_str(&mu, "basis")?, "CLOSING_UPD");
    assert!(run_snap("", &wb1.replace("61000000", "0")).is_err());
    Ok(())
}

#[test]
fn disjoint_sales_book() -> Result<(), PackErr> {
    let lines = r#"{"buyerPaid":{"currency":"RUB","minor":"61000000"},"buyerSegment":"B2C_KVO26","economicDate":"2026-04-10","fingerprint":"fp_retail","operation":"SALE","vatRateCode":"22/122"},{"buyerPaid":{"currency":"RUB","minor":"12200000"},"buyerSegment":"B2B_UPD_KVO01","buyerTaxId":"7707083893","economicDate":"2026-04-10","fingerprint":"fp_b2b","operation":"SALE","vatRateCode":"22/122"},{"buyerPaid":{"currency":"RUB","minor":"24400000"},"buyerSegment":"EAEU_BUYOUT_MP","economicDate":"2026-04-10","fingerprint":"fp_buyout","marketplaceBuyout":true,"operation":"SALE","vatRateCode":"22/122"}"#;
    let wb = r#"{"isClosingUpd":true,"nettingPeriod":"REPORT_WEEKLY","periodKey":"rpt-42","rewardItems":[{"currency":"RUB","minor":"-6100000"}]}"#;
    let deltas = run_snap(lines, wb)?;
    assert_eq!(deltas.len(), 4);
    let (mut seen, mut gross, mut vat) = (BTreeSet::new(), 0_i64, 0_i64);
    for d in &deltas[..3] {
        let m = meta(d)?;
        let fp = req_str(&m, "fingerprint")?;
        assert!(seen.insert(fp.to_string()));
        gross += d.base_minor;
        vat += d.tax_minor;
        let kvo = req_str(&m, "kvo")?;
        let got = (kvo, req_str(&m, "recipient")?, d.base_minor, d.tax_minor);
        match fp {
            "fp_retail" => assert_eq!(got, ("26", "RETAIL_B2C", 61_000_000, 11_000_000)),
            "fp_b2b" => assert_eq!(got, ("01", "7707083893", 12_200_000, 2_200_000)),
            "fp_buyout" => assert_eq!(got, ("01", "7721546864", 24_400_000, 4_400_000)),
            _ => return Err(PackErr::invalid("unexpected fingerprint")),
        }
    }
    assert_eq!((seen.len(), gross, vat), (3, 97_600_000, 17_600_000));
    let c = meta(&deltas[3])?;
    assert_eq!(req_str(&c, "basis")?, "ONE_SIDED_CERTIFICATE_26");
    assert_eq!(req_str(&c, "sales_book_group")?, "COMPENSATION_ART162");
    assert_eq!(req_str(&c, "kvo")?, "26");
    Ok(())
}
