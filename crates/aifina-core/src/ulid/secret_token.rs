//! Cryptographically secure random secret tokens and nonces (CSPRNG via `getrandom`, never ULID).

use std::fmt;

use thiserror::Error;

/// Canonical byte length for a 256-bit [`SecretToken`].
pub const SECRET_TOKEN_BYTES: usize = 32;

const REDACTED_TEXT: &str = "[REDACTED]";

/// Errors returned when generating or parsing a [`SecretToken`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SecretTokenError {
    /// OS cryptographic randomness source failed.
    #[error("OS CSPRNG entropy unavailable for secret token generation")]
    EntropyUnavailable,

    /// Input hex string did not decode to an exact 32-byte (64 hex chars) token.
    #[error("invalid secret token encoding: expected 64 lowercase/uppercase hex characters")]
    InvalidEncoding,
}

/// 256-bit cryptographically random secret token, nonce, or tenant CAS salt.
///
/// Backed exclusively by the OS CSPRNG (`getrandom`), never by timestamped ULIDs.
/// [`fmt::Debug`] and [`fmt::Display`] always emit `"[REDACTED]"` to prevent accidental
/// secret disclosure in logs or telemetry.
#[derive(Clone)]
pub struct SecretToken([u8; SECRET_TOKEN_BYTES]);

impl SecretToken {
    /// Generates a fresh 256-bit secret token from the OS CSPRNG.
    pub fn generate() -> Result<Self, SecretTokenError> {
        Self::generate_bytes::<SECRET_TOKEN_BYTES>().map(Self)
    }

    /// Generates `N` cryptographically random bytes from the OS CSPRNG (for nonces or salts).
    pub fn generate_bytes<const N: usize>() -> Result<[u8; N], SecretTokenError> {
        let mut buf = [0u8; N];
        getrandom::fill(&mut buf).map_err(|_| SecretTokenError::EntropyUnavailable)?;
        Ok(buf)
    }

    /// Constructs a [`SecretToken`] from raw 32-byte key material.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; SECRET_TOKEN_BYTES]) -> Self {
        Self(bytes)
    }

    /// Parses a 64-character hex string into a [`SecretToken`].
    pub fn from_hex(encoded: &str) -> Result<Self, SecretTokenError> {
        if encoded.len() != SECRET_TOKEN_BYTES * 2 {
            return Err(SecretTokenError::InvalidEncoding);
        }
        let mut bytes = [0u8; SECRET_TOKEN_BYTES];
        hex::decode_to_slice(encoded, &mut bytes).map_err(|_| SecretTokenError::InvalidEncoding)?;
        Ok(Self(bytes))
    }

    /// Exposes the raw 32-byte secret material for explicit cryptographic or wire use.
    #[must_use]
    pub const fn expose_bytes(&self) -> &[u8; SECRET_TOKEN_BYTES] {
        &self.0
    }

    /// Encodes the secret material as a 64-character lowercase hexadecimal string.
    #[must_use]
    pub fn expose_hex(&self) -> String {
        hex::encode(self.0)
    }
}

impl PartialEq for SecretToken {
    /// Constant-time comparison across all 32 bytes to avoid timing side channels.
    fn eq(&self, other: &Self) -> bool {
        let mut diff = 0u8;
        for (&a, &b) in self.0.iter().zip(other.0.iter()) {
            diff |= a ^ b;
        }
        diff == 0
    }
}

impl Eq for SecretToken {}

impl fmt::Debug for SecretToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED_TEXT)
    }
}

impl fmt::Display for SecretToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED_TEXT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_tokens_are_unique_256_bit_and_redacted_in_logs() -> Result<(), SecretTokenError> {
        let a = SecretToken::generate()?;
        let b = SecretToken::generate()?;
        assert_ne!(a, b);
        assert_eq!(a.expose_hex().len(), 64);
        assert_eq!(format!("{a}"), "[REDACTED]");
        assert_eq!(format!("{a:?}"), "[REDACTED]");
        assert!(!format!("{a:?}").contains(&a.expose_hex()));
        Ok(())
    }

    #[test]
    fn hex_round_trip_and_invalid_inputs() -> Result<(), SecretTokenError> {
        let token = SecretToken::generate()?;
        let parsed = SecretToken::from_hex(&token.expose_hex())?;
        assert_eq!(token, parsed);
        // Prefixed ULID must never be accepted as a CSPRNG secret token.
        assert_eq!(
            SecretToken::from_hex("ses_01J00000000000000000000001"),
            Err(SecretTokenError::InvalidEncoding)
        );
        assert_eq!(
            SecretToken::from_hex("deadbeef"),
            Err(SecretTokenError::InvalidEncoding)
        );
        assert_eq!(
            SecretToken::from_hex(&"z".repeat(64)),
            Err(SecretTokenError::InvalidEncoding)
        );
        Ok(())
    }

    #[test]
    fn custom_nonce_bytes_generation_succeeds() -> Result<(), SecretTokenError> {
        let nonce_a = SecretToken::generate_bytes::<16>()?;
        let nonce_b = SecretToken::generate_bytes::<16>()?;
        assert_ne!(nonce_a, nonce_b);
        Ok(())
    }
}
