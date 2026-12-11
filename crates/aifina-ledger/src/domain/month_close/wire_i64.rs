//! Numeric serde helpers for the close schedules.

use serde::{Deserialize, Deserializer, de};

pub use aifina_core::money::decimal_i64::{deserialize, serialize};

/// Omit an optional schedule amount when it was not supplied.
pub(crate) fn amount_omitted<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

/// An absent field can use its declared default. A present field must contain a monetary value.
pub(crate) fn present_amount<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d)?
        .ok_or_else(|| de::Error::custom("expected a currency-tagged amount"))
}
