//! Strict L0 decimal-string `serde` helpers for signed `i64` minor units on JSON/JCS wire
//! boundaries (supports exact `i64` precision above IEEE-754 `2^53` without I-JSON rejection).

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serializer, de};

fn parse_canonical_i64(s: &str) -> Result<i64, String> {
    if s.is_empty() {
        return Err("empty integer string".into());
    }
    let b = s.as_bytes();
    let digits = if b[0] == b'-' {
        if b.len() == 1 || b[1] == b'0' {
            return Err(format!("non-canonical negative integer string `{s}`"));
        }
        &b[1..]
    } else {
        if b.len() > 1 && b[0] == b'0' {
            return Err(format!("leading zero in integer string `{s}`"));
        }
        b
    };
    if !digits.iter().all(u8::is_ascii_digit) {
        return Err(format!("non-digit integer string `{s}`"));
    }
    s.parse::<i64>().map_err(|e| e.to_string())
}

/// Serializes `i64` as a canonical decimal string.
pub fn serialize<S: Serializer>(v: &i64, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&v.to_string())
}

/// Deserializes `i64` strictly from a canonical decimal string (rejects JSON numbers/floats).
pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    let raw = String::deserialize(d)?;
    parse_canonical_i64(&raw).map_err(de::Error::custom)
}

/// Strict decimal-string `serde` helper for `BTreeMap<String, i64>` maps.
pub mod map {
    use super::*;
    use serde::ser::SerializeMap;

    /// Serializes map values as canonical decimal strings.
    pub fn serialize<S: Serializer>(m: &BTreeMap<String, i64>, s: S) -> Result<S::Ok, S::Error> {
        let mut out = s.serialize_map(Some(m.len()))?;
        for (k, v) in m {
            out.serialize_entry(k, &v.to_string())?;
        }
        out.end()
    }

    /// Deserializes map values strictly from canonical decimal strings.
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, i64>, D::Error> {
        let raw = BTreeMap::<String, String>::deserialize(d)?;
        let mut out = BTreeMap::new();
        for (k, v) in raw {
            out.insert(k, parse_canonical_i64(&v).map_err(de::Error::custom)?);
        }
        Ok(out)
    }
}
