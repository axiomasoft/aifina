//! The string-typed `MoneyDto` and the typed `WireMoney` share one JSON/JCS form.
use aifina_core::{CurrencyCode, MAX_GL_MINOR, Money, WireMoney, canonicalize_jcs_string};
use aifina_ports::wire::MoneyDto;

#[test]
fn money_dto_and_wire_money_canonicalize_identically() -> Result<(), Box<dyn std::error::Error>> {
    for minor in [0_i64, -1, 1_250_050, -MAX_GL_MINOR, MAX_GL_MINOR] {
        let money = Money::new(minor, CurrencyCode::RUB)?;
        let dto = MoneyDto::from(money);
        let jcs = canonicalize_jcs_string(&dto)?;
        assert_eq!(Money::try_from(dto)?, money);
        assert_eq!(jcs, format!(r#"{{"currency":"RUB","minor":"{minor}"}}"#));
        assert_eq!(jcs, canonicalize_jcs_string(&WireMoney::from(money))?);
        assert_eq!(
            serde_json::from_str::<MoneyDto>(&jcs)?,
            MoneyDto::from(money)
        );
        let back: WireMoney = serde_json::from_str(&jcs)?;
        assert_eq!(back, WireMoney::from(money));
    }
    Ok(())
}

#[test]
fn money_dto_rejects_non_canonical_strings() -> Result<(), Box<dyn std::error::Error>> {
    for bad in [
        "", "+0", "+01", "+1", "-0", "0125", "12.50", "1e5", " 1", "x",
    ] {
        let dto = MoneyDto {
            currency: "RUB".to_owned(),
            minor: bad.to_owned(),
        };
        assert!(serde_json::from_str::<MoneyDto>(&canonicalize_jcs_string(&dto)?).is_err());
        assert!(serde_json::from_str::<WireMoney>(&canonicalize_jcs_string(&dto)?).is_err());
        assert_eq!(
            Money::try_from(dto),
            Err("aifina.core.non_canonical_money_string".to_owned()),
            "{bad:?}"
        );
    }
    Ok(())
}

#[test]
fn dto_and_wire_reject_the_same_malformed_money_objects() {
    for raw in [
        r#"{"currency":"USD","minor":42}"#,
        r#"{"currency":"usd","minor":"42"}"#,
        r#"{"currency":"USD","minor":"42","extra":true}"#,
        r#"{"currency":"USD","minor":"42","minor":"43"}"#,
        r#"{"currency":"USD","minor":"9223372036854775808"}"#,
    ] {
        assert!(serde_json::from_str::<MoneyDto>(raw).is_err(), "{raw}");
        assert!(serde_json::from_str::<WireMoney>(raw).is_err(), "{raw}");
    }
}

#[test]
fn money_dto_distinguishes_range_and_currency_errors() -> Result<(), Box<dyn std::error::Error>> {
    for minor in ["9223372036854775808", "-9223372036854775809"] {
        let dto = MoneyDto {
            currency: "RUB".into(),
            minor: minor.into(),
        };
        assert_eq!(
            Money::try_from(dto),
            Err("aifina.core.money_i64_overflow".into())
        );
    }
    let dto = MoneyDto {
        currency: "rub".into(),
        minor: "1".into(),
    };
    assert_eq!(
        Money::try_from(dto),
        Err("aifina.core.invalid_iso4217_currency".into())
    );
    for minor in [i64::MIN, -MAX_GL_MINOR - 1, MAX_GL_MINOR + 1, i64::MAX] {
        let dto = MoneyDto {
            currency: "RUB".into(),
            minor: minor.to_string(),
        };
        let wire: WireMoney = serde_json::from_str(&canonicalize_jcs_string(&dto)?)?;
        assert_eq!(wire, WireMoney::new(minor, CurrencyCode::RUB));
        assert_eq!(
            Money::try_from(dto),
            Err("aifina.core.money_out_of_gl_range".into())
        );
    }
    Ok(())
}

#[test]
fn aggregate_above_js_safe_integer_keeps_every_digit() -> Result<(), Box<dyn std::error::Error>> {
    let jcs = r#"{"currency":"RUB","minor":"9007199254740993"}"#;
    let wire: WireMoney = serde_json::from_str(jcs)?;
    let dto: MoneyDto = serde_json::from_str(jcs)?;
    assert_eq!(wire.minor, 9_007_199_254_740_993);
    assert_eq!(dto.minor, "9007199254740993");
    assert_eq!(canonicalize_jcs_string(&wire)?, jcs);
    assert_eq!(canonicalize_jcs_string(&dto)?, jcs);
    // An aggregate is valid on the wire but exceeds the per-entry GL limit.
    assert_eq!(
        Money::try_from(dto),
        Err("aifina.core.money_out_of_gl_range".into())
    );
    Ok(())
}
