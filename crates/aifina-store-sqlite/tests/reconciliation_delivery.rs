//! Offline sandbox validation and independently calculated contract totals.
use aifina_store_sqlite::engines::reports::reconciliation_act_501::render;
use serde_json::json;

#[test]
fn sender_title_totals_and_encoding() -> Result<(), Box<dyn std::error::Error>> {
    let company =
        json!({"name":"А & Б","inn":"1234567890","kpp":"123401001","ogrn":"1234567890123"});
    let title = json!({"date":"2026-03-31","time":"10:00:00","fileId":"ON_AKTSVEROTP_A_B_20260331_1","number":"1","sender":company,"recipient":company,"surname":"Иванов","givenName":"Иван"});
    let period = serde_json::from_value(json!({"start":"2026-03-01","end":"2026-03-31"}))?;
    let mut rows = Vec::new();
    for (date, side, minor) in [
        ("2026-02-28", "credit", "250"),
        ("2026-03-01", "debit", "1000"),
        ("2026-03-31", "credit", "125"),
    ] {
        rows.push(json!({"entryId":format!("jrn_01J0000000000000000000000{}",rows.len()),"occurredOn":date,"side":side,"amount":{"minor":minor,"currency":"RUB"}}));
    }
    let encode = |t, rows| {
        render(
            &serde_json::from_value(t).expect("title"),
            period,
            &serde_json::from_value::<Vec<_>>(rows).expect("movements"),
        )
    };
    let data = encode(title.clone(), json!(rows))?;
    let (xml, _, loss) = encoding_rs::WINDOWS_1251.decode(&data);
    assert!(!loss);
    assert!(std::str::from_utf8(&data).is_err());
    for text in [
        r#"encoding="windows-1251""#,
        r#"ВерсФорм="5.01""#,
        r#"КНД="1110332""#,
        "А &amp; Б",
        "Иванов",
        r#"СумДебет="10.00""#,
        r#"СумКредит="1.25""#,
    ] {
        assert!(xml.contains(text), "{text}");
    }
    let totals = r#"СальдоНачДеб="0.00" СальдоНачКр="2.50" ОборотДеб="10.00" ОборотКр="1.25" СальдоКонДеб="6.25" СальдоКонКр="0.00""#;
    assert_eq!(xml.matches(totals).count(), 2);
    assert_eq!(xml.matches("<ДокСв ").count(), 2);
    for (field, value) in [("surname", "😀"), ("time", "invalid")] {
        let mut bad = title.clone();
        bad[field] = value.into();
        let err = encode(bad, json!(rows)).expect_err("bad title");
        assert_eq!(
            (err.status, err.code.as_str()),
            (422, "aifina.validation.invalid_payload")
        );
    }
    for (field, value) in [
        ("occurredOn", json!("2026-04-01")),
        ("amount", json!({"minor":"1","currency":"EUR"})),
    ] {
        let mut bad = json!(rows);
        bad[1][field] = value;
        let err = encode(title.clone(), bad).expect_err("out of scope");
        assert_eq!(
            (err.status, err.code.as_str()),
            (422, "aifina.validation.invalid_payload")
        );
    }
    Ok(())
}
