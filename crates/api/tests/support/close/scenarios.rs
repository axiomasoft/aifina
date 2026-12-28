use super::*;
use aifina_core::{RationalRate, RoundingMode, apply_rational_rate};

const PROJECT: &str = "analytics.whatif_projection";
const TAX: &str = "analytics.whatif_tax_matrix";

async fn checked(h: &impl Host, key: &str, v: Value) -> Res<Value> {
    let frozen = h.hash().await?;
    let result = h.get(key, v).await?;
    assert_eq!(h.hash().await?, frozen);
    Ok(result)
}

pub(super) async fn matrix(h: &impl Host, ids: &Accounts) -> Res {
    let (dr, cr) = (&ids["M.TAX_EXP"], &ids["M.VAT_PAY"]);
    let mut request = filters("MGMT");
    let prefix = h
        .rows("SELECT CAST(committed_seq AS TEXT) FROM fin_journal_sequence WHERE org_id=$1")
        .await?
        .pop()
        .ok_or("prefix")?;
    request["pinnedWatermark"] = json!(prefix);
    let mut seed = 0xade1_u32;
    for i in 0..100 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let n = i64::from(seed % 100000) + 100;
        let rate = json!({"num":1,"den":10});
        let (mut scenario, delta) = match i % 4 {
            0 => {
                let staff = if seed & 16 == 0 { 2 } else { -2 };
                (
                    json!({"kind":"hireStaff","staff":staff,"months":3,"monthlyWage":rub_json(n)}),
                    n * staff * 3,
                )
            }
            1 => (
                json!({"kind":"priceVolume","sales":seed&16==0,"unitPrice":rub_json(n),"change":rate,
                "rounding":"HALF_UP","currentUnits":5,"projectedUnits":7}),
                2 * n + 7 * ((n + 5) / 10),
            ),
            2 => (
                json!({"kind":"leaseCapex","lease":seed&16==0,"basis":rub_json(n)}),
                n,
            ),
            _ => (
                json!({"kind":"taxRegime","basis":rub_json(n),"current":"low","projected":"high",
                "regimes":{"low":{"rate":rate,"rounding":"HALF_UP"},"high":{"rate":{"num":1,"den":4},"rounding":"HALF_UP"}}}),
                (n + 2) / 4 - (n + 5) / 10,
            ),
        };
        scenario["debit"] = json!(dr);
        scenario["credit"] = json!(cr);
        request["scenario"] = scenario;
        if i % 4 == 3 {
            let direct = |d| apply_rational_rate(n, RationalRate::new(1, d)?, RoundingMode::HalfUp);
            assert_eq!((direct(4)?, direct(10)?), ((n + 2) / 4, (n + 5) / 10));
            let page = checked(h, TAX, request.clone()).await?;
            let expect = json!({"pinnedWatermark":prefix,"rows":[{"regime":"high","tax":rub_json((n+2)/4)},{"regime":"low","tax":rub_json((n+5)/10)}]});
            assert_eq!(
                canonicalize_jcs_string(&page)?,
                canonicalize_jcs_string(&expect)?
            );
        }
        let mut page = checked(h, PROJECT, request.clone()).await?;
        // Account IDs and the session HMAC vary by store. Validate each token
        // before comparing the canonical financial response.
        for r in page["rows"].as_array_mut().ok_or("rows")? {
            let uri = r["narrative"][1]
                .as_object_mut()
                .ok_or("slot")?
                .remove("drilldownUri")
                .ok_or("token")?;
            assert!(string(&uri)?.starts_with("aifina://drilldown/v1?payload="));
        }
        let mut rows = [(dr, delta), (cr, -delta)];
        rows.sort_by_key(|r| r.0);
        let expected = rows.map(|(account, after)| {
            json!({"account":account,"before":rub_json(0),"after":rub_json(after),
            "narrative":[{"text":"Projected balance"},{"amount":rub_json(after)}]})
        });
        assert_eq!(
            canonicalize_jcs_string(&page)?,
            canonicalize_jcs_string(&json!({"pinnedWatermark":prefix,"rows":expected}))?
        );
    }
    let frozen = h.hash().await?;
    request["limit"] = json!(1);
    h.invalid(PROJECT, request.clone(), INVALID_REPORT).await?;
    request["limit"] = json!(2);
    request["scenario"]["basis"] = json!({"currency":"USD","minor":"1"});
    h.invalid(PROJECT, request, INVALID_REPORT).await?;
    let mut bad = filters("RSBU");
    bad["postings"] = json!([
        {"debit":ids["51"],"credit":ids["80"],"amount":rub_json(1)},
        {"debit":ids["51"],"credit":ids["80"],"amount":rub_json(i64::MAX)}
    ]);
    h.invalid(OSV, bad, INVALID_REPORT).await?;
    assert_eq!(h.hash().await?, frozen);
    Ok(())
}
