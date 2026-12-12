//! Exercise the same signed test dates and exact explanation bytes on both entrypoints.
use aifina_core::{BusinessDate, TaxId, canonicalize_jcs_bytes};
use aifina_pack_ru_wasm::declarations::demand_504_builder as guest;
use aifina_store_sqlite::engines::tks::demand_504_builder as store;
use aifina_tax::domain::calendar::JurisdictionCalendar;
use aifina_testkit::tax_bundle::envelope;
use ed25519_dalek::{Signature, SigningKey};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn signed_test_calendar_includes_transfers_and_excludes_start() -> TestResult {
    // Test publisher only. The production pack contains counts but no dated calendar.
    let key = SigningKey::from_bytes(&[25; 32]);
    let raw = envelope(
        json!({
            "calendar_2026.json":{"year":2026,"weekend_days":["SAT","SUN"],"holidays":["2026-12-28","2026-12-31"],"working_day_overrides":["2026-12-26"]},
            "calendar_2027.json":{"year":2027,"weekend_days":["SAT","SUN"],"holidays":["2027-01-01","2027-01-04"]}
        }),
        &[("calendar", &key)],
    )?;
    let signed: Value = serde_json::from_str(&raw)?;
    let signature = Signature::from_slice(&hex::decode(
        signed["signatures"][0]["sig"].as_str().ok_or("unsigned")?,
    )?)?;
    let bytes = canonicalize_jcs_bytes(&signed["signed"])?;
    key.verifying_key().verify_strict(&bytes, &signature)?;
    let files = serde_json::from_slice::<BTreeMap<String, Value>>(&bytes)?
        .into_iter()
        .map(|(name, data)| canonicalize_jcs_bytes(&data).map(|v| (name, v)))
        .collect::<Result<_, _>>()?;
    let calendar = JurisdictionCalendar::from_archive_files(&files)?;
    let mut dates = BTreeSet::new();
    let start = BusinessDate::parse("2026-12-24")?;
    for offset in 0..=22 {
        let day = start.checked_add_days(offset)?;
        if calendar.is_business_day(day)? {
            dates.insert(day);
        }
    }
    let strings = dates.iter().map(ToString::to_string).collect();
    use guest::DemandArticle as G;
    use store::DemandArticle as S;
    // Working days after delivery are Dec 25, 26, 29, 30 and Jan 5, 6, 7, 8, 11, 12, 13.
    let expect = [
        (G::Art88_3, S::Art88_3, "2026-12-24", "2027-01-05"),
        (G::Art93_1, S::Art93_1, "2026-12-25", "2027-01-06"),
        (G::Art93, S::Art93, "2026-12-25", "2027-01-13"),
        (G::Art93, S::Art93, "2026-12-26", "2027-01-14"),
    ];
    for (g, s, receipt, answer) in expect {
        let a = guest::demand_deadlines("2026-12-24", receipt, g, &strings).expect("guest dates");
        let b = store::demand_deadlines(start, BusinessDate::parse(receipt)?, s, &dates)?;
        assert_eq!(a.receipt_due_on, "2027-01-06");
        assert_eq!(a.answer_due_on, answer);
        assert_eq!(b.receipt_due_on, BusinessDate::parse("2027-01-06")?);
        assert_eq!(b.answer_due_on, BusinessDate::parse(answer)?);
    }
    for (receipt, detail) in [
        ("2026-12-23", "receipt predates demand delivery"),
        ("2027-01-06", "insufficient pack calendar coverage"),
    ] {
        let a = guest::demand_deadlines("2026-12-24", receipt, G::Art93, &strings)
            .expect_err("guest refuses");
        let b = store::demand_deadlines(start, BusinessDate::parse(receipt)?, S::Art93, &dates)
            .expect_err("store refuses");
        assert_eq!(a.code, "aifina.tax.invalid_input");
        assert_eq!(b.code, "aifina.tax.invalid_input");
        assert_eq!(b.status, 422);
        assert_eq!(a.detail, detail);
        assert_eq!(b.detail, detail);
    }
    let invalid = guest::demand_deadlines("2026-11-31", "2026-12-25", G::Art93, &strings)
        .expect_err("impossible date");
    assert_eq!(invalid.code, "aifina.tax.invalid_input");
    assert_eq!(invalid.detail, "expected YYYY-MM-DD");
    let mut invalid_dates = strings;
    invalid_dates.insert("2026-12-32".into());
    let invalid = guest::demand_deadlines("2026-12-24", "2026-12-25", G::Art93, &invalid_dates)
        .expect_err("impossible working day");
    assert_eq!(invalid.code, "aifina.tax.invalid_input");
    assert_eq!(invalid.detail, "expected YYYY-MM-DD");
    Ok(())
}

#[test]
fn explanation_bytes_or_numbered_amendment() -> TestResult {
    let invalid = guest::build_answer(
        "\0",
        0,
        &[guest::DemandItem {
            item_code: "1",
            explanation: "Текст",
            tax_understated: false,
        }],
    )
    .expect_err("invalid file identifier");
    assert_eq!(invalid.code, "aifina.tax.invalid_input");
    assert_eq!(invalid.detail, "invalid XML attribute text");
    let id = TaxId::parse("tax_01J00000000000000000000001")?;
    let answer = |n, items: &[(&str, &str, bool)]| {
        let g = items
            .iter()
            .map(
                |&(item_code, explanation, tax_understated)| guest::DemandItem {
                    item_code,
                    explanation,
                    tax_understated,
                },
            )
            .collect::<Vec<_>>();
        let s = items
            .iter()
            .map(
                |&(item_code, explanation, tax_understated)| store::DemandItem {
                    item_code,
                    explanation,
                    tax_understated,
                },
            )
            .collect::<Vec<_>>();
        (
            guest::build_answer(id.as_str(), n, &g),
            store::build_answer(id.as_prefixed(), n, &s),
        )
    };
    let (a, b) = answer(2, &[("1\"", "А & Б < 2", false), ("2", "Счёт", false)]);
    let expected = r#"<?xml version="1.0" encoding="windows-1251"?><Файл ИдФайл="ON_OTTRNDS_tax_01J00000000000000000000001" ВерсФорм="5.04"><ТаблПоясн><Строка НомСтр="1&quot;"><Пояснение>А &amp; Б &lt; 2</Пояснение></Строка><Строка НомСтр="2"><Пояснение>Счёт</Пояснение></Строка></ТаблПоясн></Файл>"#;
    let (bytes, _, errors) = encoding_rs::WINDOWS_1251.encode(expected);
    assert!(!errors);
    assert_eq!(
        a.expect("guest explanation"),
        guest::DemandAnswer::Explanation(bytes.to_vec())
    );
    assert_eq!(b?, store::DemandAnswer::Explanation(bytes.into_owned()));
    let amended = [("1", "Сходится", false), ("2", "Коррекция", true)];
    for (n, next) in [(0, 1), (41, 42), (4_294_967_294, 4_294_967_295)] {
        let (a, b) = answer(n, &amended);
        assert_eq!(
            a.expect("guest amendment"),
            guest::DemandAnswer::AmendedReturn(next)
        );
        assert_eq!(b?, store::DemandAnswer::AmendedReturn(next));
    }
    for (n, items, detail) in [
        (0, &[][..], "demand answer has no items"),
        (0, &[(" ", "text", false)], "invalid explanation item text"),
        (0, &[("1", "\0", false)], "invalid explanation item text"),
        (0, &[("1", "  ", false)], "invalid explanation item text"),
        (0, &[("1", "🌏", false)], "outside Windows-1251"),
        (u32::MAX, &amended, "correction number overflow"),
    ] {
        let (a, b) = answer(n, items);
        let a = a.expect_err("guest refusal");
        let b = b.expect_err("store refusal");
        assert_eq!(a.code, "aifina.tax.invalid_input");
        assert_eq!(b.code, "aifina.tax.invalid_input");
        assert_eq!(b.status, 422);
        assert!(a.detail.ends_with(detail));
        assert!(b.detail.ends_with(detail));
    }
    Ok(())
}
