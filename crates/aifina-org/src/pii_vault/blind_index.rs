//! Canonicalization, checksum validation, and versioned `HMAC-SHA256` blind indexes
//! for the 5 normative PII lookup kinds (`INN_FL_12`, `SNILS_11`, `PHONE_E164`,
//! `EMAIL_NORM`, `PASSPORT_HASH`, `ADR-013 §2`).

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::pii_vault::PiiVaultError;
use crate::pii_vault::envelope_crypto::DEK_LEN;

type HmacSha256 = Hmac<Sha256>;

/// Exact 5 supported blind-index field kinds (`pii_vault_blind_index.field_kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BlindIndexFieldKind {
    /// 12-digit Russian individual INN with dual check digits.
    InnFl12,
    /// 11-digit Russian SNILS with `mod 101` checksum.
    Snils11,
    /// Strict Russian E.164 phone `+7XXXXXXXXXX`.
    PhoneE164,
    /// Trimmed lowercase normalized email address.
    EmailNorm,
    /// Russian domestic passport canonical `SSSS:NNNNNN`.
    PassportHash,
}

impl BlindIndexFieldKind {
    /// Database CHECK literal.
    #[must_use]
    pub const fn as_sql(self) -> &'static str {
        match self {
            Self::InnFl12 => "INN_FL_12",
            Self::Snils11 => "SNILS_11",
            Self::PhoneE164 => "PHONE_E164",
            Self::EmailNorm => "EMAIL_NORM",
            Self::PassportHash => "PASSPORT_HASH",
        }
    }

    /// Returns `true` for operational-only blind index fields purged upon consent withdrawal.
    #[must_use]
    pub const fn is_operational_only(self) -> bool {
        matches!(self, Self::PhoneE164 | Self::EmailNorm)
    }
}

/// Returns the operational blind-index field kinds purged on partial `OPT_OPERATIONAL_DEK` destruction.
#[must_use]
pub const fn operational_field_kinds() -> &'static [BlindIndexFieldKind] {
    &[
        BlindIndexFieldKind::PhoneE164,
        BlindIndexFieldKind::EmailNorm,
    ]
}

/// Validates 12-digit Russian individual INN checksums (11th and 12th digits).
#[must_use]
pub fn is_valid_inn_12_digits(d: &[u8]) -> bool {
    if d.len() != 12 || d.iter().any(|&x| x > 9) {
        return false;
    }
    const W1: [u32; 10] = [7, 2, 4, 10, 3, 5, 9, 4, 6, 8];
    const W2: [u32; 11] = [3, 7, 2, 4, 10, 3, 5, 9, 4, 6, 8];
    let sum1: u32 = W1
        .iter()
        .zip(&d[..10])
        .map(|(w, x)| w * u32::from(*x))
        .sum();
    let c1 = ((sum1 % 11) % 10) as u8;
    if d[10] != c1 {
        return false;
    }
    let sum2: u32 = W2
        .iter()
        .zip(&d[..11])
        .map(|(w, x)| w * u32::from(*x))
        .sum();
    let c2 = ((sum2 % 11) % 10) as u8;
    d[11] == c2
}

/// Validates 11-digit Russian SNILS checksum (`mod 101`, base > `001-001-998`).
#[must_use]
pub fn is_valid_snils_digits(d: &[u8]) -> bool {
    if d.len() != 11 || d.iter().any(|&x| x > 9) {
        return false;
    }
    let base_num: u64 = d[..9].iter().fold(0u64, |acc, &x| acc * 10 + u64::from(x));
    if base_num <= 1_001_998 {
        return false;
    }
    let sum: u32 = d[..9]
        .iter()
        .enumerate()
        .map(|(idx, &x)| u32::from(x) * u32::try_from(9 - idx).unwrap_or(0))
        .sum();
    let expected = if sum < 100 {
        sum
    } else if sum == 100 || sum == 101 {
        0
    } else {
        let r = sum % 101;
        if r == 100 { 0 } else { r }
    };
    let actual = u32::from(d[9]) * 10 + u32::from(d[10]);
    actual == expected
}

/// Validates Luhn checksum for payment card PANs (`13..=19` digits).
#[must_use]
pub fn is_valid_luhn_digits(d: &[u8]) -> bool {
    if !(13..=19).contains(&d.len()) || d.iter().any(|&x| x > 9) {
        return false;
    }
    let mut sum = 0u32;
    let mut double = false;
    for &digit in d.iter().rev() {
        let mut val = u32::from(digit);
        if double {
            val *= 2;
            if val > 9 {
                val -= 9;
            }
        }
        sum += val;
        double = !double;
    }
    sum.is_multiple_of(10)
}

fn extract_digits_allowing(raw: &str, allowed_seps: &[char]) -> Result<Vec<u8>, PiiVaultError> {
    let mut digits = Vec::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_digit() {
            digits.push((ch as u8) - b'0');
        } else if !allowed_seps.contains(&ch) {
            return Err(PiiVaultError::InvalidIdentifier(
                "unexpected character in numeric PII identifier".to_owned(),
            ));
        }
    }
    Ok(digits)
}

fn digits_to_string(digits: &[u8]) -> String {
    digits.iter().map(|&d| char::from(b'0' + d)).collect()
}

/// Canonicalizes Russian 12-digit FL INN (`12` digits, dual check digits verified).
pub fn canonicalize_inn_fl_12(raw: &str) -> Result<String, PiiVaultError> {
    let digits = extract_digits_allowing(raw.trim(), &[' ', '-'])?;
    if !is_valid_inn_12_digits(&digits) {
        return Err(PiiVaultError::InvalidIdentifier(
            "invalid 12-digit FL INN checksum or length".to_owned(),
        ));
    }
    Ok(digits_to_string(&digits))
}

/// Canonicalizes Russian 11-digit SNILS (`11` digits without separators, `mod 101` verified).
pub fn canonicalize_snils_11(raw: &str) -> Result<String, PiiVaultError> {
    let digits = extract_digits_allowing(raw.trim(), &[' ', '-'])?;
    if !is_valid_snils_digits(&digits) {
        return Err(PiiVaultError::InvalidIdentifier(
            "invalid 11-digit SNILS mod-101 checksum or length".to_owned(),
        ));
    }
    Ok(digits_to_string(&digits))
}

/// Canonicalizes Russian phone number into strict E.164 `+7XXXXXXXXXX`.
pub fn canonicalize_phone_e164(raw: &str) -> Result<String, PiiVaultError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(PiiVaultError::InvalidIdentifier("empty phone".to_owned()));
    }
    let mut digits = Vec::with_capacity(12);
    let mut has_plus = false;
    for (idx, ch) in trimmed.chars().enumerate() {
        if ch == '+' && idx == 0 {
            has_plus = true;
        } else if ch.is_ascii_digit() {
            digits.push((ch as u8) - b'0');
        } else if !matches!(ch, ' ' | '-' | '(' | ')') {
            return Err(PiiVaultError::InvalidIdentifier(
                "invalid character in phone number".to_owned(),
            ));
        }
    }
    if digits.len() != 11 {
        return Err(PiiVaultError::InvalidIdentifier(
            "phone must have 11 digits for strict +7XXXXXXXXXX E.164".to_owned(),
        ));
    }
    match (has_plus, digits[0]) {
        (true, 7) | (false, 7) => {}
        (false, 8) => digits[0] = 7,
        _ => {
            return Err(PiiVaultError::InvalidIdentifier(
                "phone must normalize to +7XXXXXXXXXX".to_owned(),
            ));
        }
    }
    Ok(format!("+{}", digits_to_string(&digits)))
}

/// Canonicalizes email address via `trim().to_lowercase()` with structural validation.
pub fn canonicalize_email(raw: &str) -> Result<String, PiiVaultError> {
    let norm = raw.trim().to_lowercase();
    if norm.is_empty() || norm.chars().any(char::is_whitespace) {
        return Err(PiiVaultError::InvalidIdentifier(
            "email contains whitespace or is empty".to_owned(),
        ));
    }
    let Some((local, domain)) = norm.split_once('@') else {
        return Err(PiiVaultError::InvalidIdentifier(
            "email missing '@' separator".to_owned(),
        ));
    };
    if local.is_empty()
        || domain.is_empty()
        || domain.contains('@')
        || !domain.contains('.')
        || domain.starts_with('.')
        || domain.ends_with('.')
    {
        return Err(PiiVaultError::InvalidIdentifier(
            "invalid email local/domain syntax".to_owned(),
        ));
    }
    Ok(norm)
}

/// Canonicalizes Russian domestic passport to `SSSS:NNNNNN` (`4` series digits : `6` number digits).
pub fn canonicalize_passport_rf(raw: &str) -> Result<String, PiiVaultError> {
    let digits = extract_digits_allowing(raw.trim(), &[' ', '-', ':', '№'])?;
    if digits.len() != 10 {
        return Err(PiiVaultError::InvalidIdentifier(
            "RF passport must contain exactly 10 digits (4 series + 6 number)".to_owned(),
        ));
    }
    let s = digits_to_string(&digits[..4]);
    let n = digits_to_string(&digits[4..]);
    Ok(format!("{s}:{n}"))
}

/// Canonicalizes `raw_value` according to `field_kind`.
pub fn canonicalize_field(
    field_kind: BlindIndexFieldKind,
    raw_value: &str,
) -> Result<String, PiiVaultError> {
    match field_kind {
        BlindIndexFieldKind::InnFl12 => canonicalize_inn_fl_12(raw_value),
        BlindIndexFieldKind::Snils11 => canonicalize_snils_11(raw_value),
        BlindIndexFieldKind::PhoneE164 => canonicalize_phone_e164(raw_value),
        BlindIndexFieldKind::EmailNorm => canonicalize_email(raw_value),
        BlindIndexFieldKind::PassportHash => canonicalize_passport_rf(raw_value),
    }
}

/// Computes `HMAC-SHA256(bik_org, "{field_kind}:{canonical_value}")` as 64-char lowercase hex.
pub fn compute_blind_index_hmac(
    bik_org: &[u8; DEK_LEN],
    field_kind: BlindIndexFieldKind,
    raw_value: &str,
) -> Result<String, PiiVaultError> {
    let canonical = canonicalize_field(field_kind, raw_value)?;
    let mut mac = HmacSha256::new_from_slice(bik_org)
        .map_err(|_| PiiVaultError::Crypto("HMAC-SHA256 key init failed".to_owned()))?;
    mac.update(field_kind.as_sql().as_bytes());
    mac.update(b":");
    mac.update(canonical.as_bytes());
    Ok(hex::encode(mac.finalize().into_bytes()))
}
