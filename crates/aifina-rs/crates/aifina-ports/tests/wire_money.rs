//! The string-typed `MoneyDto` and the typed `WireMoney` share one JSON/JCS form.
use aifina_core::{CurrencyCode, Money, WireMoney, canonicalize_jcs_string};
use aifina_ports::wire::MoneyDto;

#[test]
fn money_dto_and_wire_money_canonicalize_identically() -> Result<(), Box<dyn std::error::Error>> {
    for minor in [0_i64, -1, 1_250_050, -999_999_999_999_999] {
        let money = Money::new(minor, CurrencyCode::parse("RUB")?)?;
        let dto = canonicalize_jcs_string(&MoneyDto::from(money))?;
        assert_eq!(dto, canonicalize_jcs_string(&WireMoney::from(money))?);
        let back: WireMoney = serde_json::from_str(&dto)?;
        assert_eq!(back, WireMoney::from(money));
    }
    Ok(())
}

#[test]
fn money_dto_rejects_non_canonical_strings() -> Result<(), Box<dyn std::error::Error>> {
    for bad in ["", "12.50", "1e5", "0125", "-0", "99999999999999999999"] {
        let dto = MoneyDto {
            currency: "RUB".to_owned(),
            minor: bad.to_owned(),
        };
        assert!(Money::try_from(dto).is_err(), "accepted {bad:?}");
    }
    let bad_currency = MoneyDto {
        currency: "rub".to_owned(),
        minor: "1".to_owned(),
    };
    assert!(Money::try_from(bad_currency).is_err());
    Ok(())
}
