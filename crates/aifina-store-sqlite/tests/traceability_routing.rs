//! Independent destination and effective-date controls for both routing implementations.
#![cfg(test)]
use aifina_core::*;
use aifina_store_sqlite::engines::trade_traceability::*;
use serde_json::json;
type Check = Result<(), Box<dyn std::error::Error>>;
const REPORT: &str = "KND_1169010";
const PURCHASE: &str = "PURCHASE_WITH_VAT";
const SALE: &str = "TAXABLE_SALE";
const WRITE: &str = "WRITE_OFF";
fn batch() -> Batch {
    Batch {
        rnpt: "00000001/000002/0000003/004".into(),
        origin: "004".into(),
        commodity_code: "0123456789".into(),
    }
}

fn compare(
    profile: &str,
    op: &str,
    ground: Option<&str>,
    b: &Batch,
    cost: Money,
    expected: Option<&str>,
) -> Check {
    let snapshot = canonicalize_jcs_string(
        &json!({"profile":profile,"operation":op,"ground":ground,"rnpt":b.rnpt,"origin":b.origin,"commodity_code":b.commodity_code,"ex_vat":cost}),
    )?;
    let native = route_traceability(profile, op, ground, b, cost);
    let guest = aifina_pack_ru_wasm::dispatch_procedure("ru.traceability.route", &snapshot);
    if let Some(dest) = expected {
        assert_eq!(native?, dest, "{snapshot}");
        let result = guest.map_err(|e| e.detail)?;
        assert_eq!(result.len(), 1);
        assert_eq!(
            result[0].metadata_json,
            format!(r#"{{"destination":"{dest}"}}"#),
            "{snapshot}"
        );
    } else {
        let p = native.expect_err("rejected facts");
        assert_eq!(
            (p.status, p.code.as_str()),
            (422, "aifina.validation.invalid_payload")
        );
        assert_eq!(
            guest.err().ok_or("guest accepted invalid facts")?.code,
            "aifina.tax.invalid_input"
        );
    }
    Ok(())
}

#[test]
fn reporting_ground_and_profile() -> Check {
    let cost = Money::new(1, CurrencyCode::RUB)?;
    let b = batch();
    for (profile, purchase, sale) in [
        ("OSNO", "VAT_SECTION_8", "VAT_SECTION_9"),
        ("GENERAL_22", "VAT_SECTION_8", "VAT_SECTION_9"),
        ("GENERAL_10", "VAT_SECTION_8", "VAT_SECTION_9"),
        ("USN_VAT_5", REPORT, "VAT_SECTION_9"),
        ("USN_VAT_7", REPORT, "VAT_SECTION_9"),
        ("PSN", REPORT, REPORT),
        ("EXEMPT_145", REPORT, REPORT),
    ] {
        for (op, ground, dest) in [
            (PURCHASE, None, purchase),
            (SALE, None, sale),
            ("NON_TAXABLE_TRANSFER", None, REPORT),
            ("EAEU_IMPORT", None, "KND_1169008"),
            (WRITE, Some("DEFECT"), REPORT),
            (WRITE, Some("SHORTAGE"), REPORT),
        ] {
            compare(profile, op, ground, &b, cost, Some(dest))?;
            compare(profile, op, Some("OTHER"), &b, cost, None)?;
            if ground.is_none() {
                compare(profile, op, Some("DEFECT"), &b, cost, None)?;
            }
        }
        compare(profile, WRITE, None, &b, cost, None)?;
    }
    for (profile, op, b, minor) in [
        ("UNKNOWN", SALE, batch(), 1),
        ("OSNO", "UNKNOWN", batch(), 1),
        ("OSNO", SALE, batch(), -1),
        (
            "OSNO",
            SALE,
            Batch {
                origin: "643".into(),
                ..batch()
            },
            1,
        ),
        (
            "OSNO",
            SALE,
            Batch {
                rnpt: "00000001/000002/0000003/00001".into(),
                ..batch()
            },
            1,
        ),
    ] {
        compare(
            profile,
            op,
            None,
            &b,
            Money::new(minor, CurrencyCode::RUB)?,
            None,
        )?;
    }
    Ok(())
}

#[test]
fn effective_quarter_and_residual() -> Check {
    let p = Profile::from_settings(
        r#"{"traceability":{"taxProfiles":{"2026-01-01":"OSNO","2026-04-01":"PSN","2026-07-01":"GENERAL_10","2026-10-01":"EXEMPT_145","2027-01-01":"USN_VAT_7"}}}"#,
    )?;
    let cost = Money::new(0, CurrencyCode::RUB)?;
    let b = batch();
    for (date, profile, dest) in [
        ("2026-03-31", "OSNO", "VAT_SECTION_9"),
        ("2026-04-01", "PSN", REPORT),
        ("2026-06-30", "PSN", REPORT),
        ("2026-07-01", "GENERAL_10", "VAT_SECTION_9"),
        ("2026-09-30", "GENERAL_10", "VAT_SECTION_9"),
        ("2026-10-01", "EXEMPT_145", REPORT),
        ("2026-12-31", "EXEMPT_145", REPORT),
        ("2027-01-01", "USN_VAT_7", "VAT_SECTION_9"),
    ] {
        assert_eq!(
            destination(
                &p,
                BusinessDate::parse(date)?,
                "inventory.issue",
                false,
                &b,
                cost
            )?,
            (SALE, dest)
        );
        compare(profile, SALE, None, &b, cost, Some(dest))?;
    }
    assert_eq!(ex_vat_share(1001, 3, 1)?, 334);
    assert_eq!(ex_vat_share(667, 2, 1)?, 334);
    assert_eq!(ex_vat_share(333, 1, 1)?, 333);
    Ok(())
}
