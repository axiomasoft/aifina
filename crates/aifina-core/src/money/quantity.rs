use super::validate_canonical_int_string;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

/// Primary document quantity scaled by `10^11` (`i128`), serialized strictly as a decimal string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct QtyScaled11(pub i128);

impl QtyScaled11 {
    /// Scale factor `10^11`.
    pub const SCALE: i128 = 100_000_000_000;
    /// Returns the raw scaled integer.
    #[must_use]
    pub const fn raw(self) -> i128 {
        self.0
    }
}
impl Serialize for QtyScaled11 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0.to_string())
    }
}
impl<'de> Deserialize<'de> for QtyScaled11 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        validate_canonical_int_string(&s).map_err(de::Error::custom)?;
        s.parse::<i128>()
            .map(Self)
            .map_err(|_| de::Error::custom(format!("invalid i128 QtyScaled11 `{s}`")))
    }
}
/// Warehouse/stock quantity scaled by `10^6` (`i64`), serialized strictly as a decimal string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct QtyMicro(pub i64);
impl QtyMicro {
    /// Scale factor `10^6`.
    pub const SCALE: i64 = 1_000_000;
    /// Returns the raw scaled integer.
    #[must_use]
    pub const fn raw(self) -> i64 {
        self.0
    }
}
impl Serialize for QtyMicro {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0.to_string())
    }
}
impl<'de> Deserialize<'de> for QtyMicro {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        validate_canonical_int_string(&s).map_err(de::Error::custom)?;
        s.parse::<i64>()
            .map(Self)
            .map_err(|_| de::Error::custom(format!("invalid i64 QtyMicro `{s}`")))
    }
}
