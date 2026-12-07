//! Codec, JSON Schema Draft 2020-12 validation, RFC 8785 JCS canonicalization,
//! `PureEdDSA Ed25519` verification, and monotonic `envelopeSeq` checking for `.axlic`.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use aifina_core::{
    LexicalJsonError, ProblemDetails, ProblemViolation, canonicalize_jcs_bytes,
    canonicalize_jcs_string, scan_json_strict,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64_STANDARD;
use ed25519_dalek::{Signature, VerifyingKey};
use jiff::Timestamp;
use jsonschema::{Draft, Validator};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub use crate::envelope_types::{
    AxiomaEntitlementEnvelopeV1, EnvelopePayloadV1, FundingMode, HwBindingV1, InstanceContour,
    LeaseMode, PlaneAInstanceV1, PlaneBRegcontentV1, PlaneCQuotasV1, PlaneCTarifflerV1,
    TksSubmissionProvider, VerifiedAxlicEnvelope,
};

/// Embedded canonical JSON Schema Draft 2020-12 for `AxiomaEntitlementEnvelope v1`.
pub const AXLIC_SCHEMA_JSON: &str =
    include_str!("../../../../../plan/examples/schemas/axioma-entitlement-envelope.v1.schema.json");

/// Compiled JSON Schema Draft 2020-12 validator for `.axlic` envelopes.
pub type AxlicSchemaValidator = Validator;

static EMBEDDED_SCHEMA_VALIDATOR: OnceLock<Result<Validator, String>> = OnceLock::new();

/// Compiles a Draft 2020-12 JSON Schema [`Validator`] from JSON text.
pub fn compile_axlic_schema_validator(schema_json: &str) -> Result<Validator, ProblemDetails> {
    let schema_val: Value = serde_json::from_str(schema_json).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            format!("invalid axlic schema JSON: {e}"),
        )
        .with_status(503)
    })?;
    Validator::options()
        .with_draft(Draft::Draft202012)
        .build(&schema_val)
        .map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("failed to compile axlic Draft 2020-12 schema: {e}"),
            )
            .with_status(503)
        })
}

fn embedded_validator() -> Result<&'static Validator, ProblemDetails> {
    let res = EMBEDDED_SCHEMA_VALIDATOR.get_or_init(|| {
        let schema_val: Value = serde_json::from_str(AXLIC_SCHEMA_JSON)
            .map_err(|e| format!("invalid embedded axlic schema JSON: {e}"))?;
        Validator::options()
            .with_draft(Draft::Draft202012)
            .build(&schema_val)
            .map_err(|e| format!("failed to compile embedded axlic schema: {e}"))
    });
    match res {
        Ok(v) => Ok(v),
        Err(msg) => Err(ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            msg.clone(),
        )
        .with_status(503)),
    }
}

/// Trusted public key ring mapping `keyId -> Ed25519 VerifyingKey`.
#[derive(Debug, Clone, Default)]
pub struct TrustedKeyRing {
    keys: BTreeMap<String, VerifyingKey>,
}

impl TrustedKeyRing {
    /// Creates an empty key ring (fails closed for all signatures until keys are loaded).
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            keys: BTreeMap::new(),
        }
    }

    /// Inserts a verifying key for `key_id`.
    pub fn insert(&mut self, key_id: impl Into<String>, key: VerifyingKey) {
        self.keys.insert(key_id.into(), key);
    }

    /// Looks up a verifying key by `key_id`.
    #[must_use]
    pub fn get(&self, key_id: &str) -> Option<&VerifyingKey> {
        self.keys.get(key_id)
    }

    /// Returns number of configured trusted keys.
    #[must_use]
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Returns `true` when zero trusted keys are configured.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// Loads a key ring from a JSON string (`{"keyId": "<b64>"}` or `{"keys": {"keyId": "<b64>"}}`).
    pub fn from_json_str(raw: &str) -> Result<Self, ProblemDetails> {
        scan_json_strict(raw.as_bytes()).map_err(map_lexical_json_err)?;
        let val: Value = serde_json::from_str(raw).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("invalid key ring JSON: {e}"),
            )
            .with_status(503)
        })?;
        let map_obj = val
            .get("keys")
            .and_then(Value::as_object)
            .or_else(|| val.as_object())
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    "key ring JSON must be an object mapping keyId -> base64 Ed25519 pubkey",
                )
                .with_status(503)
            })?;
        let mut ring = Self::empty();
        for (kid, kv) in map_obj {
            let b64 = kv.as_str().ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    format!("key `{kid}` value must be a Base64 string"),
                )
                .with_status(503)
            })?;
            let vk = decode_ed25519_verifying_key_b64(b64)?;
            ring.insert(kid.clone(), vk);
        }
        if ring.is_empty() {
            return Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "key ring cannot be empty",
            )
            .with_status(503));
        }
        Ok(ring)
    }
}

/// Decodes a raw 32-byte Ed25519 public key from standard Base64.
pub fn decode_ed25519_verifying_key_b64(b64: &str) -> Result<VerifyingKey, ProblemDetails> {
    let raw = B64_STANDARD.decode(b64.trim()).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.license.clock_rollback_detected",
            format!("invalid Base64 Ed25519 verifying key: {e}"),
        )
    })?;
    let bytes: [u8; 32] = raw.try_into().map_err(|_| {
        ProblemDetails::from_code(
            "aifina.license.clock_rollback_detected",
            "Ed25519 verifying key must be exactly 32 bytes",
        )
    })?;
    VerifyingKey::from_bytes(&bytes).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.license.clock_rollback_detected",
            format!("invalid Ed25519 verifying key bytes: {e}"),
        )
    })
}

/// Parses an RFC 3339 UTC timestamp string into Unix epoch seconds.
pub fn parse_iso_utc_epoch_secs(ts: &str) -> Result<i64, ProblemDetails> {
    let parsed: Timestamp = ts.trim().parse().map_err(|e| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("invalid RFC 3339 timestamp `{ts}`: {e}"),
        )
    })?;
    Ok(parsed.as_second())
}

fn map_lexical_json_err(err: LexicalJsonError) -> ProblemDetails {
    match err {
        LexicalJsonError::UnsafeIntegerLiteral(_) => {
            ProblemDetails::from_code("aifina.validation.unsafe_integer", err.to_string())
        }
        _ => ProblemDetails::from_code("aifina.validation.invalid_payload", err.to_string()),
    }
}

fn tamper_problem(reason_code: &str, detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("aifina.license.clock_rollback_detected", detail).with_violations(
        vec![ProblemViolation {
            field: "signatureEd25519".to_owned(),
            code: reason_code.to_owned(),
            message: "TAMPER_FAIL_CLOSED: invalid .axlic envelope signature or schema".to_owned(),
        }],
    )
}

/// Validates JSON syntax (`scan_json_strict`), Draft 2020-12 schema, RFC 8785 JCS of `payload`,
/// and detached `PureEdDSA Ed25519` signature against `ring`.
pub fn parse_and_verify_axlic(
    raw_json: &str,
    ring: &TrustedKeyRing,
    custom_validator: Option<&Validator>,
) -> Result<VerifiedAxlicEnvelope, ProblemDetails> {
    scan_json_strict(raw_json.as_bytes()).map_err(map_lexical_json_err)?;
    let root: Value = serde_json::from_str(raw_json).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("malformed .axlic JSON: {e}"),
        )
    })?;

    let validator = match custom_validator {
        Some(v) => v,
        None => embedded_validator()?,
    };
    let schema_errors: Vec<String> = validator
        .iter_errors(&root)
        .map(|err| format!("{err} at {}", err.instance_path))
        .collect();
    if !schema_errors.is_empty() {
        return Err(tamper_problem(
            "TAMPER_FAIL_CLOSED",
            format!(
                "TAMPER_FAIL_CLOSED: .axlic schema violation: {}",
                schema_errors.join("; ")
            ),
        ));
    }

    let payload_val = root.get("payload").ok_or_else(|| {
        tamper_problem("TAMPER_FAIL_CLOSED", "TAMPER_FAIL_CLOSED: missing payload")
    })?;
    let payload_jcs_bytes = canonicalize_jcs_bytes(payload_val).map_err(|e| {
        tamper_problem(
            "TAMPER_FAIL_CLOSED",
            format!("TAMPER_FAIL_CLOSED: payload JCS error: {e}"),
        )
    })?;
    let payload_sha256_hex = hex::encode(Sha256::digest(&payload_jcs_bytes));

    let envelope: AxiomaEntitlementEnvelopeV1 = serde_json::from_value(root.clone())
        .map_err(|e| tamper_problem("TAMPER_FAIL_CLOSED", format!("invalid envelope: {e}")))?;

    let Some(verifying_key) = ring.get(&envelope.key_id) else {
        return Err(tamper_problem(
            "INVALID_SIGNATURE",
            format!("TAMPER_FAIL_CLOSED: untrusted keyId `{}`", envelope.key_id),
        ));
    };

    let sig_bytes = B64_STANDARD
        .decode(envelope.signature_ed25519.trim())
        .map_err(|e| {
            tamper_problem(
                "INVALID_SIGNATURE",
                format!("TAMPER_FAIL_CLOSED: invalid Base64 signature: {e}"),
            )
        })?;
    let sig_arr: [u8; 64] = sig_bytes.try_into().map_err(|_| {
        tamper_problem(
            "INVALID_SIGNATURE",
            "TAMPER_FAIL_CLOSED: Ed25519 signature must be 64 bytes",
        )
    })?;
    let sig = Signature::from_bytes(&sig_arr);
    verifying_key
        .verify_strict(&payload_jcs_bytes, &sig)
        .map_err(|e| {
            tamper_problem(
                "INVALID_SIGNATURE",
                format!("TAMPER_FAIL_CLOSED: INVALID_SIGNATURE ({e})"),
            )
        })?;

    // Validate timestamps & integer quota strings parse cleanly.
    let _ = parse_iso_utc_epoch_secs(&envelope.payload.issued_at)?;
    let _ = parse_iso_utc_epoch_secs(&envelope.payload.plane_b_regcontent.updates_until)?;
    if let Some(ref exp) = envelope.payload.plane_a_instance.expires_at {
        let _ = parse_iso_utc_epoch_secs(exp)?;
    }
    let _ = envelope
        .payload
        .plane_c_tariffler
        .quotas
        .max_storage_bytes
        .parse::<i64>()
        .map_err(|_| tamper_problem("TAMPER_FAIL_CLOSED", "invalid maxStorageBytes i64 string"))?;
    let _ = envelope
        .payload
        .plane_c_tariffler
        .quotas
        .monthly_ai_credits_minor
        .parse::<i64>()
        .map_err(|_| {
            tamper_problem(
                "TAMPER_FAIL_CLOSED",
                "invalid monthlyAiCreditsMinor i64 string",
            )
        })?;

    let envelope_jcs = canonicalize_jcs_string(&root).map_err(|e| {
        tamper_problem(
            "TAMPER_FAIL_CLOSED",
            format!("envelope JCS serialization error: {e}"),
        )
    })?;

    Ok(VerifiedAxlicEnvelope {
        envelope,
        payload_jcs_bytes,
        payload_sha256_hex,
        envelope_jcs,
    })
}

/// Result of comparing incoming `envelopeSeq` against stored account/instance sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvelopeSeqOutcome {
    /// `incoming_seq > stored_seq`: accept and advance state.
    AcceptedAdvance,
    /// `incoming_seq == stored_seq` with identical SHA-256(JCS(payload)): idempotent `200 NOOP`.
    IdempotentNoop,
    /// `incoming_seq == stored_seq` with different SHA-256 despite valid signature: quarantine.
    ConflictQuarantine,
    /// `incoming_seq < stored_seq`: stale replay rejected with `409 STALE_ENVELOPE_SEQ`.
    StaleRejected {
        /// Stored high-water sequence.
        stored_seq: i64,
        /// Rejected stale sequence.
        incoming_seq: i64,
    },
}

/// Evaluates `envelopeSeq` monotonicity independently of wall-clock `issuedAt`.
#[must_use]
pub fn evaluate_envelope_seq(
    stored_seq: i64,
    stored_sha256: Option<&str>,
    incoming_seq: i64,
    incoming_sha256: &str,
) -> EnvelopeSeqOutcome {
    if incoming_seq < stored_seq {
        return EnvelopeSeqOutcome::StaleRejected {
            stored_seq,
            incoming_seq,
        };
    }
    if incoming_seq == stored_seq {
        return if stored_sha256 == Some(incoming_sha256) {
            EnvelopeSeqOutcome::IdempotentNoop
        } else {
            EnvelopeSeqOutcome::ConflictQuarantine
        };
    }
    EnvelopeSeqOutcome::AcceptedAdvance
}

/// Evaluates `tarifflerPolicyEpoch` monotonicity (`incoming_epoch >= stored_epoch`).
/// A higher `envelopeSeq` may keep the same commercial policy epoch (e.g. Plane A/B renewal),
/// but MUST NEVER decrease `tarifflerPolicyEpoch` to reinstate an older commercial policy.
pub fn evaluate_tariffler_policy_epoch(
    stored_epoch: i64,
    incoming_epoch: i64,
) -> Result<(), ProblemDetails> {
    if incoming_epoch < stored_epoch {
        return Err(ProblemDetails::from_code(
            "aifina.license.stale_policy_epoch",
            format!(
                "STALE_POLICY_EPOCH: incoming tarifflerPolicyEpoch {incoming_epoch} < stored {stored_epoch}"
            ),
        )
        .with_status(409)
        .with_violations(vec![ProblemViolation {
            field: "tarifflerPolicyEpoch".to_owned(),
            code: "STALE_POLICY_EPOCH".to_owned(),
            message: format!("Expected tarifflerPolicyEpoch >= {stored_epoch}"),
        }]));
    }
    Ok(())
}
