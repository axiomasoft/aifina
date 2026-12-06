//! RFC 8785 JSON Canonicalization Scheme (JCS) over `serde_json_canonicalizer =0.4.1`,
//! I-JSON (`RFC 7493`) safe integer checks, and pre-deserialization lexical JSON scanner.

use std::collections::BTreeSet;

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use thiserror::Error;

/// Maximum exact IEEE-754 integer permitted by I-JSON (`2^53 - 1`).
pub const IJSON_MAX_SAFE_INT: i64 = 9_007_199_254_740_991;
/// Minimum exact IEEE-754 integer permitted by I-JSON (`-(2^53 - 1)`).
pub const IJSON_MIN_SAFE_INT: i64 = -9_007_199_254_740_991;

/// Errors returned by RFC 8785 JCS canonicalization.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum JcsError {
    /// Integer exceeds I-JSON exact IEEE-754 range `±(2^53 - 1)`.
    #[error("integer {0} exceeds I-JSON safe range ±{IJSON_MAX_SAFE_INT}")]
    UnsafeInteger(String),

    /// JSON value or string contains a lone UTF-16 surrogate (`0xD800..=0xDFFF`).
    #[error("lone UTF-16 surrogate detected in JSON input")]
    LoneSurrogate,

    /// Floating-point literal or non-finite number rejected.
    #[error("floating-point literal or non-finite number rejected: {0}")]
    InvalidNumber(String),

    /// Underlying serialization or JSON syntax error.
    #[error("JCS serialization error: {0}")]
    Serialization(String),
}

/// Errors produced by [`scan_json_strict`] before `serde_json` deserialization.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum LexicalJsonError {
    /// Input bytes are not valid UTF-8.
    #[error("request payload is not valid UTF-8")]
    InvalidUtf8,

    /// Floating-point literal (`100.50`, `100.0`, `1e5`) rejected by Zero-Float law.
    #[error("floating-point literal `{0}` is forbidden on external JSON wire")]
    FloatLiteralForbidden(String),

    /// Unpaired UTF-16 surrogate escape (`\uD800`..`\uDFFF`) rejected.
    #[error("lone UTF-16 surrogate escape `{0}` is forbidden")]
    LoneSurrogateEscape(String),

    /// Unquoted integer literal outside I-JSON `±(2^53 - 1)` rejected (`HTTP 422`).
    #[error("unquoted integer `{0}` exceeds I-JSON safe integer boundary ±{IJSON_MAX_SAFE_INT}")]
    UnsafeIntegerLiteral(String),

    /// Duplicate object member key rejected (RFC 7493 I-JSON §2.3 & RFC 8785 §3.2.3).
    #[error("duplicate JSON object key `{0}` is forbidden")]
    DuplicateKey(String),

    /// Malformed JSON escape or lexical token.
    #[error("malformed JSON token: {0}")]
    MalformedToken(String),
}

/// Recursively verifies that every integer inside `value` is within I-JSON `±(2^53 - 1)`.
fn verify_value_safe_ints(value: &Value) -> Result<(), JcsError> {
    match value {
        Value::Null | Value::Bool(_) | Value::String(_) => Ok(()),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                if !(IJSON_MIN_SAFE_INT..=IJSON_MAX_SAFE_INT).contains(&i) {
                    return Err(JcsError::UnsafeInteger(i.to_string()));
                }
            } else if let Some(u) = n.as_u64() {
                if u > IJSON_MAX_SAFE_INT as u64 {
                    return Err(JcsError::UnsafeInteger(u.to_string()));
                }
            } else if let Some(f) = n.as_f64() {
                if !f.is_finite() {
                    return Err(JcsError::InvalidNumber(n.to_string()));
                }
            } else {
                return Err(JcsError::UnsafeInteger(n.to_string()));
            }
            Ok(())
        }
        Value::Array(items) => {
            for item in items {
                verify_value_safe_ints(item)?;
            }
            Ok(())
        }
        Value::Object(map) => {
            for v in map.values() {
                verify_value_safe_ints(v)?;
            }
            Ok(())
        }
    }
}

/// Canonicalizes a [`serde_json::Value`] to RFC 8785 JCS UTF-8 string, enforcing I-JSON bounds.
pub fn canonicalize_jcs_value(value: &Value) -> Result<String, JcsError> {
    verify_value_safe_ints(value)?;
    serde_json_canonicalizer::to_string(value).map_err(|e| JcsError::Serialization(e.to_string()))
}

/// Canonicalizes any [`Serialize`] value to RFC 8785 JCS UTF-8 string, enforcing I-JSON bounds.
pub fn canonicalize_jcs_string<T: Serialize + ?Sized>(value: &T) -> Result<String, JcsError> {
    let val = serde_json::to_value(value).map_err(|e| JcsError::Serialization(e.to_string()))?;
    canonicalize_jcs_value(&val)
}

/// Canonicalizes any [`Serialize`] value to RFC 8785 JCS UTF-8 bytes.
pub fn canonicalize_jcs_bytes<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, JcsError> {
    canonicalize_jcs_string(value).map(String::into_bytes)
}

/// Computes lowercase hex SHA-256 over the RFC 8785 JCS encoding of `value`.
pub fn jcs_sha256_hex<T: Serialize + ?Sized>(value: &T) -> Result<String, JcsError> {
    let bytes = canonicalize_jcs_bytes(value)?;
    let digest = Sha256::digest(&bytes);
    Ok(hex::encode(digest))
}

fn parse_hex4(bytes: &[u8]) -> Option<u16> {
    if bytes.len() < 4 {
        return None;
    }
    let s = std::str::from_utf8(&bytes[..4]).ok()?;
    u16::from_str_radix(s, 16).ok()
}

/// Lexical pre-deserialization JSON scanner enforcing:
/// 1. Valid UTF-8
/// 2. Zero lone UTF-16 surrogates (`\uD800..=\uDFFF` without valid pair) -> `400 invalid_payload`
/// 3. Zero floating-point literals (`100.50`, `100.0`, `1e5`) -> `400 invalid_payload`
/// 4. Unquoted integer literals strictly within `±(2^53 - 1)` -> `422 unsafe_integer`
/// 5. Zero duplicate keys within any JSON object -> `400 invalid_payload`
pub fn scan_json_strict(raw: &[u8]) -> Result<(), LexicalJsonError> {
    enum Container {
        Object {
            expect_key: bool,
            keys: BTreeSet<String>,
        },
        Array,
    }

    let text = std::str::from_utf8(raw).map_err(|_| LexicalJsonError::InvalidUtf8)?;
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut stack: Vec<Container> = Vec::new();

    while i < bytes.len() {
        let b = bytes[i];
        match b {
            b' ' | b'\t' | b'\r' | b'\n' => {
                i += 1;
            }
            b'{' => {
                stack.push(Container::Object {
                    expect_key: true,
                    keys: BTreeSet::new(),
                });
                i += 1;
            }
            b'}' => {
                if !matches!(stack.pop(), Some(Container::Object { .. })) {
                    return Err(LexicalJsonError::MalformedToken(
                        "unexpected `}`".to_owned(),
                    ));
                }
                i += 1;
            }
            b'[' => {
                stack.push(Container::Array);
                i += 1;
            }
            b']' => {
                if !matches!(stack.pop(), Some(Container::Array)) {
                    return Err(LexicalJsonError::MalformedToken(
                        "unexpected `]`".to_owned(),
                    ));
                }
                i += 1;
            }
            b':' => {
                if let Some(Container::Object { expect_key, .. }) = stack.last_mut() {
                    *expect_key = false;
                }
                i += 1;
            }
            b',' => {
                if let Some(Container::Object { expect_key, .. }) = stack.last_mut() {
                    *expect_key = true;
                }
                i += 1;
            }
            b'"' => {
                let str_start = i;
                i += 1;
                let mut closed = false;
                while i < bytes.len() {
                    let ch = bytes[i];
                    if ch == b'"' {
                        i += 1;
                        closed = true;
                        break;
                    }
                    if ch < 0x20 {
                        return Err(LexicalJsonError::MalformedToken(
                            "unescaped control character inside string".to_owned(),
                        ));
                    }
                    if ch == b'\\' {
                        i += 1;
                        if i >= bytes.len() {
                            return Err(LexicalJsonError::MalformedToken(
                                "unterminated escape sequence".to_owned(),
                            ));
                        }
                        match bytes[i] {
                            b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {
                                i += 1;
                            }
                            b'u' => {
                                i += 1;
                                let Some(code) = parse_hex4(&bytes[i..]) else {
                                    return Err(LexicalJsonError::MalformedToken(
                                        "invalid \\uXXXX escape".to_owned(),
                                    ));
                                };
                                i += 4;
                                if (0xD800..=0xDBFF).contains(&code) {
                                    // High surrogate: MUST be immediately followed by \uDC00..=\uDFFF.
                                    if i + 6 <= bytes.len()
                                        && bytes[i] == b'\\'
                                        && bytes[i + 1] == b'u'
                                        && let Some(low) = parse_hex4(&bytes[i + 2..])
                                        && (0xDC00..=0xDFFF).contains(&low)
                                    {
                                        i += 6;
                                    } else {
                                        return Err(LexicalJsonError::LoneSurrogateEscape(
                                            format!("\\u{code:04x}"),
                                        ));
                                    }
                                } else if (0xDC00..=0xDFFF).contains(&code) {
                                    return Err(LexicalJsonError::LoneSurrogateEscape(format!(
                                        "\\u{code:04x}"
                                    )));
                                }
                            }
                            other => {
                                return Err(LexicalJsonError::MalformedToken(format!(
                                    "unknown escape \\{}",
                                    char::from(other)
                                )));
                            }
                        }
                    } else {
                        i += 1;
                    }
                }
                if !closed {
                    return Err(LexicalJsonError::MalformedToken(
                        "unterminated string literal".to_owned(),
                    ));
                }
                if let Some(Container::Object { expect_key, keys }) = stack.last_mut()
                    && *expect_key
                {
                    let decoded_key: String = serde_json::from_str(&text[str_start..i])
                        .map_err(|e| LexicalJsonError::MalformedToken(e.to_string()))?;
                    if !keys.insert(decoded_key.clone()) {
                        return Err(LexicalJsonError::DuplicateKey(decoded_key));
                    }
                    *expect_key = false;
                }
            }
            b'-' | b'0'..=b'9' => {
                let start = i;
                i += 1;
                while i < bytes.len() {
                    let nb = bytes[i];
                    if nb.is_ascii_digit()
                        || nb == b'.'
                        || nb == b'e'
                        || nb == b'E'
                        || nb == b'+'
                        || nb == b'-'
                    {
                        i += 1;
                    } else {
                        break;
                    }
                }
                let tok = &text[start..i];
                if tok.contains('.') || tok.contains('e') || tok.contains('E') {
                    return Err(LexicalJsonError::FloatLiteralForbidden(tok.to_owned()));
                }
                // Validate integer syntax & I-JSON ±(2^53 - 1) range.
                match tok.parse::<i128>() {
                    Ok(v) => {
                        if v < i128::from(IJSON_MIN_SAFE_INT) || v > i128::from(IJSON_MAX_SAFE_INT)
                        {
                            return Err(LexicalJsonError::UnsafeIntegerLiteral(tok.to_owned()));
                        }
                    }
                    Err(_) => {
                        // Could be an even larger integer literal overflowing i128, or malformed syntax.
                        let digits = tok.strip_prefix('-').unwrap_or(tok);
                        if !digits.is_empty() && digits.bytes().all(|d| d.is_ascii_digit()) {
                            return Err(LexicalJsonError::UnsafeIntegerLiteral(tok.to_owned()));
                        }
                        return Err(LexicalJsonError::MalformedToken(format!(
                            "invalid number token `{tok}`"
                        )));
                    }
                }
            }
            b't' | b'f' | b'n' => {
                if text[i..].starts_with("true") {
                    i += 4;
                } else if text[i..].starts_with("false") {
                    i += 5;
                } else if text[i..].starts_with("null") {
                    i += 4;
                } else {
                    return Err(LexicalJsonError::MalformedToken(
                        "unexpected bareword in JSON".to_owned(),
                    ));
                }
            }
            other => {
                return Err(LexicalJsonError::MalformedToken(format!(
                    "unexpected byte 0x{other:02x}"
                )));
            }
        }
    }
    Ok(())
}
