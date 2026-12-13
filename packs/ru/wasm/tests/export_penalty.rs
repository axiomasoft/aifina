//! Independent segment rounding and coverage oracles.
use aifina_core::{canonicalize_jcs_string, jcs_sha256_hex};
use aifina_pack_ru_wasm::dispatch_procedure;
use serde_json::{Value, json};

const CODE: &str = "ru.vat.export_penalty";
fn snapshot() -> Value {
    let row = |a, b, i, n| {
        json!({"fromDay":a,"throughDay":b,"band":i,"rateNum":n,"rateDen":100,
        "rounding":"HALF_UP","outstanding":"RECALCULATED_VAT"})
    };
    json!({"principal":{"minor":"440000","currency":"RUB"},"eligibleDays":5,"asOf":"2026-11-12",
        "schedule":{"start":"2026-11-08","procedure":CODE,"currency":"RUB","bands":[300,150,300],
        "segments":[row(1,1,1,3),row(2,3,2,6),row(4,5,3,3)]}})
}

#[test]
fn signed_bands_and_segment_rounding() -> Result<(), Box<dyn std::error::Error>> {
    for (basis, want, totals) in [
        ("440000", 484, json!(["44", "352", "88"])),
        ("5000", 6, json!(["1", "4", "1"])),
        ("0", 0, json!(["0", "0", "0"])),
    ] {
        let mut v = snapshot();
        v["principal"]["minor"] = json!(basis);
        let rows = dispatch_procedure(CODE, &canonicalize_jcs_string(&v)?).map_err(|e| e.detail)?;
        assert_eq!(rows.len(), 1);
        let d = &rows[0];
        assert_eq!(
            (d.entry_kind.as_str(), d.sign, d.tax_minor),
            ("PENALTY_ACCRUAL", 1, want)
        );
        assert_eq!(
            d.metadata_json,
            canonicalize_jcs_string(&json!({"currency":"RUB","procedure":CODE,
            "ruleDigest":jcs_sha256_hex(&v["schedule"])?,"segmentTotals":totals}))?
        );
    }
    Ok(())
}

#[test]
fn reject_missing_disjointness_evidence_and_overflow() -> Result<(), Box<dyn std::error::Error>> {
    for (path, bad) in [
        ("/eligibleDays", json!(6)),
        ("/eligibleDays", json!(0)),
        ("/schedule/segments/1/fromDay", json!(3)),
        ("/schedule/segments/1/fromDay", json!(1)),
        ("/schedule/segments/1/rounding", Value::Null),
        ("/schedule/segments/1/outstanding", Value::Null),
        ("/schedule/segments/1/rateNum", json!(-1)),
        ("/schedule/segments/1/rateDen", json!(0)),
        ("/schedule/segments/1/rateNum", json!(9000000000000000_i64)),
        ("/schedule/bands", json!([300, 300, 300])),
        ("/schedule/procedure", json!("other")),
        ("/schedule/currency", json!("USD")),
        ("/schedule", Value::Null),
    ] {
        let mut v = snapshot();
        *v.pointer_mut(path).ok_or("bad case")? = bad;
        assert!(
            dispatch_procedure(CODE, &canonicalize_jcs_string(&v)?).is_err(),
            "{path}"
        );
    }
    Ok(())
}
