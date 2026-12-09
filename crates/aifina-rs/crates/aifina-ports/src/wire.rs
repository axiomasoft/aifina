//! Wire DTOs shared by the HTTP API and the native bridge.
//!
//! The OpenAPI schema derive is behind the `openapi` feature so the port layer stays free of
//! HTTP dependencies for every other consumer.
use aifina_core::{CurrencyCode, Money};
use serde::{Deserialize, Serialize};

/// Canonical wire representation of Money (`minor` strictly `type: "string"`, NO `format`!).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct MoneyDto {
    /// 3-character uppercase ISO 4217 currency code (e.g. `"RUB"`).
    #[cfg_attr(feature = "openapi", schema(example = "RUB"))]
    pub currency: String,
    /// Signed integer minor units encoded strictly as canonical decimal string (zero floats, no format).
    #[cfg_attr(feature = "openapi", schema(value_type = String, example = "1250050"))]
    pub minor: String,
}

impl TryFrom<MoneyDto> for Money {
    type Error = String;

    /// Accept only a canonical decimal `i64` string, a valid ISO 4217 code and the GL range.
    fn try_from(dto: MoneyDto) -> Result<Self, Self::Error> {
        if dto.minor.is_empty()
            || dto.minor.contains('.')
            || dto.minor.contains('e')
            || dto.minor.contains('E')
            || (dto.minor.starts_with('0') && dto.minor.len() > 1)
            || dto.minor.starts_with("-0")
        {
            return Err("aifina.core.non_canonical_money_string".to_owned());
        }
        let minor = dto
            .minor
            .parse::<i64>()
            .map_err(|_| "aifina.core.money_i64_overflow".to_owned())?;
        let currency = CurrencyCode::parse(&dto.currency)
            .map_err(|_| "aifina.core.invalid_iso4217_currency".to_owned())?;
        Self::new(minor, currency).map_err(|_| "aifina.core.money_out_of_gl_range".to_owned())
    }
}

impl From<Money> for MoneyDto {
    fn from(m: Money) -> Self {
        Self {
            currency: m.currency.as_str().to_owned(),
            minor: m.minor.to_string(),
        }
    }
}
