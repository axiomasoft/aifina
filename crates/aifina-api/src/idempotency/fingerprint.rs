use super::*;
use axum::http::HeaderMap;

/// Validates `Idempotency-Key` strictly against `^[\x21-\x7E]{16,128}$`.
pub fn validate_idempotency_key(raw: Option<&str>) -> Result<&str, ProblemDetails> {
    let Some(key) = raw else {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "Idempotency-Key header is required on mutating requests",
        ));
    };
    if key.len() < 16 || axioma_api::validate_idempotency_key(key).is_err() {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.key_missing",
            "Idempotency-Key must be 16..=128 printable ASCII chars without whitespace",
        ));
    }
    Ok(key)
}

/// Canonical 6-component request tuple hashed by RFC 8785 JCS (`S03.01 §4`).
#[derive(Debug, Clone, Serialize)]
pub struct RequestTupleFingerprint<'a> {
    /// Parsed JSON body or `Value::Null`.
    pub b: &'a Value,
    /// HTTP method (`POST`, `PUT`, `PATCH`, `DELETE`).
    pub m: &'a str,
    /// Active organization ID (`org_...`).
    pub o: &'a str,
    /// Route template path (e.g. `"/api/v1/ledger/entries/{entryId}/red-storno"`).
    pub p: &'a str,
    /// Canonical sorted query parameters.
    pub q: BTreeMap<String, Vec<String>>,
    /// Route path parameters (e.g. `{"entryId": "jrn_..."}`).
    pub r: BTreeMap<String, String>,
}

/// Computes lowercase hex SHA-256 over the RFC 8785 JCS encoding of `{"b","m","o","p","q","r"}`.
pub fn compute_request_fingerprint(
    tuple: &RequestTupleFingerprint<'_>,
) -> Result<String, ProblemDetails> {
    jcs_sha256_hex(tuple).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("failed to compute JCS idempotency fingerprint: {e}"),
        )
    })
}

/// Canonicalizes a raw URL query string into a sorted `BTreeMap<String, Vec<String>>`.
#[must_use]
pub fn canonicalize_query_map(raw_query: Option<&str>) -> BTreeMap<String, Vec<String>> {
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let Some(q) = raw_query else {
        return map;
    };
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        map.entry(k.to_owned()).or_default().push(v.to_owned());
    }
    for vals in map.values_mut() {
        vals.sort();
    }
    map
}

// Compatibility path for handlers whose caller may omit the key.
pub(crate) fn key_or_receipt(headers: &HeaderMap) -> String {
    headers
        .get("Idempotency-Key")
        .and_then(|h| h.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| CommandReceiptId::generate().as_str().to_owned())
}

pub(crate) fn required_key(headers: &HeaderMap) -> Result<&str, ProblemDetails> {
    unique_key(headers, || {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "ambiguous Idempotency-Key",
        )
        .with_status(400)
    })
}

pub(crate) fn unique_key(
    headers: &HeaderMap,
    ambiguous: impl FnOnce() -> ProblemDetails,
) -> Result<&str, ProblemDetails> {
    let mut keys = headers.get_all("Idempotency-Key").iter();
    let key = validate_idempotency_key(keys.next().and_then(|v| v.to_str().ok()))?;
    if keys.next().is_some() {
        return Err(ambiguous());
    }
    Ok(key)
}

#[test]
fn duplicate_keys_and_invalid_first_value_keep_their_error_precedence() {
    let mut h = HeaderMap::new();
    let ambiguous = || ProblemDetails::from_code("aifina.validation.invalid_payload", "duplicate");
    h.append("Idempotency-Key", "short".parse().unwrap());
    h.append("idempotency-key", "abcdefghijklmnop".parse().unwrap());
    assert_eq!(
        unique_key(&h, ambiguous).unwrap_err().code,
        "aifina.idempotency.key_missing"
    );
    assert_eq!(key_or_receipt(&h), "short");
    h.insert("idempotency-key", "abcdefghijklmnop".parse().unwrap());
    assert_eq!(unique_key(&h, ambiguous).unwrap(), "abcdefghijklmnop");
    h.append("Idempotency-Key", "abcdefghijklmnop".parse().unwrap());
    assert_eq!(unique_key(&h, ambiguous).unwrap_err(), ambiguous());
    assert_eq!(required_key(&h).unwrap_err().status, 400);
    for bad in ["123456789012345", "12345678901234 6", &"x".repeat(129)] {
        assert!(validate_idempotency_key(Some(bad)).is_err());
    }
    for n in [16, 128] {
        assert!(validate_idempotency_key(Some(&"x".repeat(n))).is_ok());
    }
}
