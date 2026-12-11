use super::*;

/// Zeroizing JSON object key wrapper so deserialized keys are wiped on drop (`Major 7`).
struct ZeroizingJsonKey(Zeroizing<String>);

impl<'de> Deserialize<'de> for ZeroizingJsonKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct KeyVisitor;
        impl Visitor<'_> for KeyVisitor {
            type Value = ZeroizingJsonKey;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object key string")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(ZeroizingJsonKey(Zeroizing::new(v.to_owned())))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(ZeroizingJsonKey(Zeroizing::new(v)))
            }
        }
        deserializer.deserialize_string(KeyVisitor)
    }
}

/// Zeroizing JSON AST used for PII payload partitioning and validation (`Major 7`).
///
/// Every string and object key allocation is wrapped in [`Zeroizing<String>`] from creation and
/// moved (never cloned) during partitioning, so zero unzeroized plaintext copies are dropped.
pub(super) enum ZeroizingPiiValue {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    String(Zeroizing<String>),
    Array(Vec<ZeroizingPiiValue>),
    Object(Vec<(Zeroizing<String>, ZeroizingPiiValue)>),
}

impl ZeroizingPiiValue {
    fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn estimated_json_bytes(&self) -> usize {
        match self {
            Self::Null | Self::Bool(_) => 5,
            Self::Int(_) | Self::UInt(_) => 24,
            Self::String(s) => s.len().saturating_mul(2).saturating_add(4),
            Self::Array(items) => items
                .iter()
                .map(|i| i.estimated_json_bytes().saturating_add(1))
                .sum::<usize>()
                .saturating_add(2),
            Self::Object(entries) => entries
                .iter()
                .map(|(k, v)| {
                    k.len()
                        .saturating_mul(2)
                        .saturating_add(v.estimated_json_bytes())
                        .saturating_add(5)
                })
                .sum::<usize>()
                .saturating_add(2),
        }
    }
}

impl<'de> Deserialize<'de> for ZeroizingPiiValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct PiiValueVisitor;
        impl<'de> Visitor<'de> for PiiValueVisitor {
            type Value = ZeroizingPiiValue;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a Zero-Float I-JSON value")
            }

            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(ZeroizingPiiValue::Null)
            }

            fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(ZeroizingPiiValue::Bool(v))
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                if !(IJSON_MIN_SAFE_INT..=IJSON_MAX_SAFE_INT).contains(&v) {
                    return Err(E::custom("integer exceeds I-JSON safe integer range"));
                }
                Ok(ZeroizingPiiValue::Int(v))
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                if v > IJSON_MAX_SAFE_INT as u64 {
                    return Err(E::custom("integer exceeds I-JSON safe integer range"));
                }
                Ok(ZeroizingPiiValue::UInt(v))
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(ZeroizingPiiValue::String(Zeroizing::new(v.to_owned())))
            }

            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(ZeroizingPiiValue::String(Zeroizing::new(v)))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut items = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                while let Some(el) = seq.next_element::<ZeroizingPiiValue>()? {
                    items.push(el);
                }
                Ok(ZeroizingPiiValue::Array(items))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries = Vec::with_capacity(map.size_hint().unwrap_or(0));
                while let Some((ZeroizingJsonKey(k), v)) =
                    map.next_entry::<ZeroizingJsonKey, ZeroizingPiiValue>()?
                {
                    entries.push((k, v));
                }
                Ok(ZeroizingPiiValue::Object(entries))
            }
        }
        deserializer.deserialize_any(PiiValueVisitor)
    }
}

pub(super) fn upsert_zeroizing_entry(
    entries: &mut Vec<(Zeroizing<String>, ZeroizingPiiValue)>,
    key: Zeroizing<String>,
    val: ZeroizingPiiValue,
) {
    if let Some((_, existing_val)) = entries.iter_mut().find(|(k, _)| k.as_str() == key.as_str()) {
        *existing_val = val;
    } else {
        entries.push((key, val));
    }
}

pub(super) fn find_entry_str<'a>(
    entries: &'a [(Zeroizing<String>, ZeroizingPiiValue)],
    key: &str,
) -> Option<&'a str> {
    entries
        .iter()
        .find(|(k, _)| k.as_str() == key)
        .and_then(|(_, v)| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn write_jcs_zeroizing_value(
    val: &ZeroizingPiiValue,
    out: &mut Zeroizing<Vec<u8>>,
) -> Result<(), PiiVaultError> {
    match val {
        ZeroizingPiiValue::Null => out.extend_from_slice(b"null"),
        ZeroizingPiiValue::Bool(true) => out.extend_from_slice(b"true"),
        ZeroizingPiiValue::Bool(false) => out.extend_from_slice(b"false"),
        ZeroizingPiiValue::Int(i) => {
            if !(IJSON_MIN_SAFE_INT..=IJSON_MAX_SAFE_INT).contains(i) {
                return Err(PiiVaultError::InvalidIdentifier(
                    "integer exceeds I-JSON safe range".to_owned(),
                ));
            }
            serde_json::to_writer(&mut **out, i)
                .map_err(|e| PiiVaultError::InvalidIdentifier(format!("PII JCS int error: {e}")))?;
        }
        ZeroizingPiiValue::UInt(u) => {
            if *u > IJSON_MAX_SAFE_INT as u64 {
                return Err(PiiVaultError::InvalidIdentifier(
                    "integer exceeds I-JSON safe range".to_owned(),
                ));
            }
            serde_json::to_writer(&mut **out, u).map_err(|e| {
                PiiVaultError::InvalidIdentifier(format!("PII JCS uint error: {e}"))
            })?;
        }
        ZeroizingPiiValue::String(s) => {
            serde_json::to_writer(&mut **out, s.as_str()).map_err(|e| {
                PiiVaultError::InvalidIdentifier(format!("PII JCS string error: {e}"))
            })?;
        }
        ZeroizingPiiValue::Array(items) => {
            out.push(b'[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(b',');
                }
                write_jcs_zeroizing_value(item, out)?;
            }
            out.push(b']');
        }
        ZeroizingPiiValue::Object(entries) => {
            let mut order: Vec<usize> = (0..entries.len()).collect();
            // RFC 8785 §3.2.3: sort object keys by UTF-16 code unit order.
            order.sort_by(|&a, &b| entries[a].0.encode_utf16().cmp(entries[b].0.encode_utf16()));
            out.push(b'{');
            for (idx, pos) in order.into_iter().enumerate() {
                if idx > 0 {
                    out.push(b',');
                }
                serde_json::to_writer(&mut **out, entries[pos].0.as_str()).map_err(|e| {
                    PiiVaultError::InvalidIdentifier(format!("PII JCS key error: {e}"))
                })?;
                out.push(b':');
                write_jcs_zeroizing_value(&entries[pos].1, out)?;
            }
            out.push(b'}');
        }
    }
    Ok(())
}

pub(super) fn serialize_zeroizing_object_jcs(
    entries: Vec<(Zeroizing<String>, ZeroizingPiiValue)>,
) -> Result<Zeroizing<Vec<u8>>, PiiVaultError> {
    let obj = ZeroizingPiiValue::Object(entries);
    // Pre-allocate full upper bound so the Vec never reallocates & abandons unwiped plaintext.
    let mut out = Zeroizing::new(Vec::with_capacity(obj.estimated_json_bytes().max(64)));
    write_jcs_zeroizing_value(&obj, &mut out)?;
    Ok(out)
}
