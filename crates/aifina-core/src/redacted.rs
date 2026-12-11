//! 4-echelon Zero-PII redaction wrapper ([`Redacted<T>`]) and PII schema metadata hooks.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Literal sentinel printed by [`Redacted<T>`] in [`fmt::Debug`] and [`fmt::Display`].
pub const REDACTED_PLACEHOLDER: &str = "[REDACTED]";

/// Classification tier for personally identifiable information across schema, DB, and OTel echelons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PiiSensitivity {
    /// Standard personal data (full name, email, phone, personal tax identifier).
    Standard,
    /// High-sensitivity / HR vault PII requiring per-tenant DEK + blind index (`dek_version`/`pii_bidx`).
    RestrictedVault,
}

/// Static PII field metadata exposed by records participating in Zero-PII schema and logging checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PiiFieldMeta {
    /// Field or column name.
    pub field_name: &'static str,
    /// PII sensitivity tier.
    pub sensitivity: PiiSensitivity,
    /// Whether equality queries require a keyed blind index (`pii_bidx`).
    pub requires_blind_index: bool,
}

/// Compile-time PII metadata hook implemented by [`Redacted<T>`] and PII-bearing records.
pub trait PiiMarked {
    /// Indicates that this type carries PII that must never be emitted raw into logs or telemetry.
    const IS_PII: bool = true;

    /// Default PII sensitivity tier for this type.
    const SENSITIVITY: PiiSensitivity = PiiSensitivity::Standard;
}

/// PII-safe transparent wrapper whose [`fmt::Debug`] and [`fmt::Display`] implementations
/// unconditionally emit `"[REDACTED]"`.
///
/// `Serialize` and `Deserialize` pass through transparently to `T` so authorized API/DB seams keep
/// exact wire compatibility while structured logging (`?field`, `%field`) cannot leak raw PII.
/// Use [`serialize_redacted`] on log/audit-only structs where even JSON serialization must mask.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(transparent)]
pub struct Redacted<T>(T);

impl<T> Redacted<T> {
    /// Wraps a sensitive value in a redacted container.
    #[must_use]
    pub const fn new(value: T) -> Self {
        Self(value)
    }

    /// Explicitly borrows the inner sensitive value at an authorized boundary.
    #[must_use]
    pub const fn expose(&self) -> &T {
        &self.0
    }

    /// Explicitly unwraps and returns the inner value at an authorized boundary.
    #[must_use]
    pub fn into_inner(self) -> T {
        self.0
    }

    /// Transforms the inner value while preserving redaction guarantees.
    #[must_use]
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Redacted<U> {
        Redacted(f(self.0))
    }
}

impl<T> PiiMarked for Redacted<T> {}

impl<T> From<T> for Redacted<T> {
    fn from(value: T) -> Self {
        Self(value)
    }
}

impl<T> fmt::Debug for Redacted<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED_PLACEHOLDER)
    }
}

impl<T> fmt::Display for Redacted<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED_PLACEHOLDER)
    }
}

impl<T: Serialize> Serialize for Redacted<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Redacted<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        T::deserialize(deserializer).map(Self)
    }
}

/// Serde `serialize_with` helper that emits `"[REDACTED]"` instead of the raw value (for audit/log sinks).
pub fn serialize_redacted<T, S: Serializer>(_value: &T, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(REDACTED_PLACEHOLDER)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Serialize)]
    struct AuditLogRecord {
        actor_email: Redacted<String>,
        #[serde(serialize_with = "serialize_redacted")]
        tax_number: Redacted<String>,
    }

    #[test]
    fn debug_and_display_always_print_redacted_sentinel() {
        let email = Redacted::new("alice@example.com".to_owned());
        assert_eq!(format!("{email}"), "[REDACTED]");
        assert_eq!(format!("{email:?}"), "[REDACTED]");
        assert!(!format!("{email:?}").contains("alice"));
        assert_eq!(email.expose(), "alice@example.com");
        const {
            assert!(<Redacted<String> as PiiMarked>::IS_PII);
        }
        assert_eq!(
            <Redacted<String> as PiiMarked>::SENSITIVITY,
            PiiSensitivity::Standard
        );
    }

    #[test]
    fn serde_round_trip_and_audit_sink_redaction() -> Result<(), serde_json::Error> {
        let secret = Redacted::new("7701234567".to_owned());
        let wire = serde_json::to_string(&secret)?;
        assert_eq!(wire, r#""7701234567""#);
        let back: Redacted<String> = serde_json::from_str(&wire)?;
        assert_eq!(back, secret);

        let record = AuditLogRecord {
            actor_email: Redacted::new("secret@corp.invalid".to_owned()),
            tax_number: Redacted::new("1234567890".to_owned()),
        };
        let dbg_out = format!("{record:?}");
        assert!(!dbg_out.contains("secret@corp.invalid"));
        assert!(!dbg_out.contains("1234567890"));
        assert!(dbg_out.contains("[REDACTED]"));

        let json_out = serde_json::to_string(&record)?;
        assert!(json_out.contains(r#""tax_number":"[REDACTED]""#));
        assert!(!json_out.contains("1234567890"));
        Ok(())
    }

    #[test]
    fn redacted_never_leaks_raw_pii_in_debug_or_display() {
        let payloads = [
            "7707083893",
            "112-233-445 95",
            "4512 345678",
            "AE070331234567890123456",
            "alice@example.invalid",
        ];
        for raw in payloads {
            let wrapped = Redacted::new(raw.to_owned());
            let disp = format!("{wrapped}");
            let dbg = format!("{wrapped:?}");
            assert_eq!(disp, REDACTED_PLACEHOLDER);
            assert_eq!(dbg, REDACTED_PLACEHOLDER);
            assert!(!disp.contains(raw));
            assert!(!dbg.contains(raw));
        }
    }
}
