//! Single-signer `AxlicIssuerService` compiling Plane C `SignedSnapshot` (`entitlement.snapshot.v1`)
//! from `Tariffler` with Plane A and Plane B into a canonical RFC 8785 JCS + `PureEdDSA Ed25519`
//! `.axlic` envelope (`Tariffler` never signs `.axlic` directly).

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{ProblemDetails, canonicalize_jcs_bytes, canonicalize_jcs_string};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64_STANDARD;
use ed25519_dalek::{Signature, Signer as _, SigningKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::envelope_codec::{
    AxiomaEntitlementEnvelopeV1, EnvelopePayloadV1, FundingMode, HwBindingV1, InstanceContour,
    LeaseMode, PlaneAInstanceV1, PlaneBRegcontentV1, PlaneCQuotasV1, PlaneCTarifflerV1,
    TksSubmissionProvider, TrustedKeyRing, VerifiedAxlicEnvelope, parse_and_verify_axlic,
};

/// Signed Plane C payload exported by `Tariffler` (`entitlement.snapshot.v1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TarifflerSnapshotPayloadV1 {
    /// Must equal `"entitlement.snapshot.v1"`.
    pub schema: String,
    /// Account ULID.
    pub account_id: String,
    /// Revision ID (`trf_rev_...`).
    pub assignment_revision_id: String,
    /// Monotonic commercial policy epoch (`tarifflerPolicyEpoch`).
    pub policy_epoch: i64,
    /// Funding mode.
    pub funding_mode: FundingMode,
    /// Active slots.
    pub active_slots: BTreeSet<String>,
    /// Optional per-slot `YYYY-MM` horizons.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_paid_through: Option<BTreeMap<String, String>>,
    /// Optional Air-Gap local AI Ed25519 verifying key in Base64.
    pub airgap_local_ai_ed25519_pub: Option<String>,
    /// Quotas.
    pub quotas: PlaneCQuotasV1,
}

/// Service-signed Plane C snapshot produced by `Tariffler` (`SignedSnapshotExporter`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TarifflerSignedSnapshotV1 {
    /// Tariffler service signing key identifier.
    pub tariffler_key_id: String,
    /// Signed snapshot payload.
    pub payload: TarifflerSnapshotPayloadV1,
    /// Detached `PureEdDSA Ed25519` Base64 signature over `JCS(payload)`.
    pub signature_ed25519: String,
}

/// Plane A + Plane B compilation parameters supplied by Control Plane to [`AxlicIssuerService`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AxlicIssueParams {
    /// Unique envelope ID (Prefixed ULID).
    pub envelope_id: String,
    /// Previous stored `envelopeSeq` (monotonically incremented to `previous_envelope_seq + 1`).
    pub previous_envelope_seq: i64,
    /// RFC 3339 issue timestamp.
    pub issued_at: String,
    /// Plane A contour.
    pub contour: InstanceContour,
    /// Optional physical instance ID (`inst_...`).
    pub instance_id: Option<String>,
    /// Plane A lease mode.
    pub lease_mode: LeaseMode,
    /// Optional RFC 3339 expiration timestamp.
    pub expires_at: Option<String>,
    /// Optional `YYYY-MM` statutory completion horizon.
    pub paid_through_period: Option<String>,
    /// Grace window in days (`14..=30`).
    pub grace_days: u32,
    /// Warning window in days (`7..=30`).
    pub warn_before_days: u32,
    /// Monotonic clock anchor (Unix epoch seconds).
    pub monotonic_clock_anchor_epoch_sec: i64,
    /// Optional `3-of-5` hardware binding.
    pub hw_binding: Option<HwBindingV1>,
    /// Plane B channels.
    pub channels: Vec<String>,
    /// Plane B `updatesUntil` RFC 3339 timestamp.
    pub updates_until: String,
    /// Whether Law Watch deltas are enabled.
    pub law_watch_deltas_enabled: bool,
    /// Configured TKS provider.
    pub tks_submission_provider: TksSubmissionProvider,
    /// TKS org quota.
    pub tks_submission_orgs_quota: u32,
}

/// Control-Plane single `.axlic` compiler and Ed25519 signer.
///
/// Verifies `TarifflerSignedSnapshotV1` against `tariffler_keys`, merges Plane A/B/C,
/// increments `envelopeSeq` monotonically, signs `JCS(payload)` with `issuer_signing_key`,
/// and validates the resulting `.axlic` against the Draft 2020-12 JSON Schema.
pub struct AxlicIssuerService {
    issuer_key_id: String,
    issuer_signing_key: SigningKey,
    tariffler_keys: TrustedKeyRing,
}

impl AxlicIssuerService {
    /// Constructs an [`AxlicIssuerService`] with explicit Control Plane signing key and Tariffler public keys.
    #[must_use]
    pub fn new(
        issuer_key_id: impl Into<String>,
        issuer_signing_key: SigningKey,
        tariffler_keys: TrustedKeyRing,
    ) -> Self {
        Self {
            issuer_key_id: issuer_key_id.into(),
            issuer_signing_key,
            tariffler_keys,
        }
    }

    /// Returns the public verifying key matching `issuer_signing_key`.
    #[must_use]
    pub fn issuer_verifying_key(&self) -> ed25519_dalek::VerifyingKey {
        self.issuer_signing_key.verifying_key()
    }

    /// Returns `issuer_key_id`.
    #[must_use]
    pub fn issuer_key_id(&self) -> &str {
        &self.issuer_key_id
    }

    /// Verifies `snapshot` signature from `Tariffler` and compiles+signs a complete `.axlic` envelope.
    pub fn compile_and_sign(
        &self,
        snapshot: &TarifflerSignedSnapshotV1,
        params: &AxlicIssueParams,
    ) -> Result<VerifiedAxlicEnvelope, ProblemDetails> {
        if snapshot.payload.schema != "entitlement.snapshot.v1" {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!(
                    "unexpected Tariffler snapshot schema `{}`",
                    snapshot.payload.schema
                ),
            ));
        }

        let Some(trf_vk) = self.tariffler_keys.get(&snapshot.tariffler_key_id) else {
            return Err(ProblemDetails::from_code(
                "aifina.license.clock_rollback_detected",
                format!(
                    "untrusted Tariffler snapshot keyId `{}`",
                    snapshot.tariffler_key_id
                ),
            ));
        };
        let trf_bytes = canonicalize_jcs_bytes(&snapshot.payload).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("Tariffler snapshot JCS error: {e}"),
            )
        })?;
        let sig_raw = B64_STANDARD
            .decode(snapshot.signature_ed25519.trim())
            .map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.license.clock_rollback_detected",
                    format!("invalid Tariffler snapshot Base64 signature: {e}"),
                )
            })?;
        let sig_arr: [u8; 64] = sig_raw.try_into().map_err(|_| {
            ProblemDetails::from_code(
                "aifina.license.clock_rollback_detected",
                "Tariffler snapshot signature must be 64 bytes",
            )
        })?;
        let trf_sig = Signature::from_bytes(&sig_arr);
        trf_vk.verify_strict(&trf_bytes, &trf_sig).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.license.clock_rollback_detected",
                format!("Tariffler snapshot signature verification failed: {e}"),
            )
        })?;

        let next_seq = params.previous_envelope_seq.checked_add(1).ok_or_else(|| {
            ProblemDetails::from_code("aifina.validation.unsafe_integer", "envelopeSeq overflow")
        })?;
        if next_seq < 1 {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "envelopeSeq must be >= 1",
            ));
        }

        let slot_paid_through = snapshot
            .payload
            .slot_paid_through
            .as_ref()
            .filter(|m| !m.is_empty())
            .cloned();

        let payload = EnvelopePayloadV1 {
            schema: "axioma.entitlement.envelope.v1".to_owned(),
            envelope_id: params.envelope_id.clone(),
            envelope_seq: next_seq,
            account_id: snapshot.payload.account_id.clone(),
            issued_at: params.issued_at.clone(),
            plane_a_instance: PlaneAInstanceV1 {
                contour: params.contour,
                instance_id: params.instance_id.clone(),
                lease_mode: params.lease_mode,
                expires_at: params.expires_at.clone(),
                paid_through_period: params.paid_through_period.clone(),
                grace_days: params.grace_days,
                warn_before_days: params.warn_before_days,
                monotonic_clock_anchor_epoch_sec: params.monotonic_clock_anchor_epoch_sec,
                hw_binding: params.hw_binding.clone(),
            },
            plane_b_regcontent: PlaneBRegcontentV1 {
                channels: params.channels.clone(),
                updates_until: params.updates_until.clone(),
                law_watch_deltas_enabled: params.law_watch_deltas_enabled,
                delivery_channel: params
                    .tks_submission_provider
                    .as_delivery_channel()
                    .to_owned(),
                tks_submission_orgs_quota: params.tks_submission_orgs_quota,
                stale_pack_read_write_allowed: true,
            },
            plane_c_tariffler: PlaneCTarifflerV1 {
                assignment_revision_id: snapshot.payload.assignment_revision_id.clone(),
                tariffler_policy_epoch: snapshot.payload.policy_epoch,
                funding_mode: snapshot.payload.funding_mode,
                active_slots: snapshot.payload.active_slots.clone(),
                slot_paid_through,
                airgap_local_ai_ed25519_pub: snapshot.payload.airgap_local_ai_ed25519_pub.clone(),
                quotas: snapshot.payload.quotas.clone(),
            },
        };

        let payload_jcs_bytes = canonicalize_jcs_bytes(&payload).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("payload JCS error: {e}"),
            )
        })?;
        let signature = self.issuer_signing_key.sign(&payload_jcs_bytes);
        let sig_b64 = B64_STANDARD.encode(signature.to_bytes());

        let env = AxiomaEntitlementEnvelopeV1 {
            envelope_version: 1,
            key_id: self.issuer_key_id.clone(),
            payload,
            signature_ed25519: sig_b64,
        };
        let env_jcs = canonicalize_jcs_string(&env).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("envelope JCS error: {e}"),
            )
        })?;

        let mut verify_ring = TrustedKeyRing::empty();
        verify_ring.insert(self.issuer_key_id.clone(), self.issuer_verifying_key());
        parse_and_verify_axlic(&env_jcs, &verify_ring, None)
    }

    /// Signs a [`TarifflerSnapshotPayloadV1`] using a Tariffler signing key (helper for CP/tests).
    pub fn sign_tariffler_snapshot(
        tariffler_key_id: impl Into<String>,
        tariffler_sk: &SigningKey,
        payload: TarifflerSnapshotPayloadV1,
    ) -> Result<TarifflerSignedSnapshotV1, ProblemDetails> {
        let bytes = canonicalize_jcs_bytes(&payload).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("Tariffler snapshot JCS error: {e}"),
            )
        })?;
        let sig = tariffler_sk.sign(&bytes);
        Ok(TarifflerSignedSnapshotV1 {
            tariffler_key_id: tariffler_key_id.into(),
            payload,
            signature_ed25519: B64_STANDARD.encode(sig.to_bytes()),
        })
    }
}

/// Helper serializing an arbitrary JCS payload into a signed `.axlic` envelope using `signing_key`.
pub fn sign_payload_value_as_axlic(
    key_id: &str,
    signing_key: &SigningKey,
    payload: &Value,
    verify_ring: &TrustedKeyRing,
) -> Result<VerifiedAxlicEnvelope, ProblemDetails> {
    let payload_jcs = canonicalize_jcs_bytes(payload).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("payload JCS error: {e}"),
        )
    })?;
    let sig = signing_key.sign(&payload_jcs);
    let sig_b64 = B64_STANDARD.encode(sig.to_bytes());
    let env_val = json!({
        "envelopeVersion": 1,
        "keyId": key_id,
        "payload": payload,
        "signatureEd25519": sig_b64,
    });
    let env_jcs = canonicalize_jcs_string(&env_val).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("envelope JCS error: {e}"),
        )
    })?;
    parse_and_verify_axlic(&env_jcs, verify_ring, None)
}
