//! 4-layer `sync_license_hwm` clock-rollback guard (`Ed25519` anchor + HMAC-sealed dual HWM +
//! `boot_uptime` monotonic delta + latching `sticky_expired`) and Ed25519-verified
//! `staff_epoch`/`policy_epoch` revocation hook (`403 DEVICE_REVOKED_WIPE`).

use aifina_core::{ProblemDetails, canonicalize_jcs_bytes};
use aifina_ports::{EpochRevocationNotice, LicenseHwmState, REVOKED_WIPE_SIGNAL, RevocationSignal};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64_STANDARD;
use ed25519_dalek::{Signature, Verifier};
use hmac::{Hmac, Mac};
use serde::Serialize;
use sha2::Sha256;
use subtle::ConstantTimeEq;

use crate::clock_guard::MAX_CLOCK_ROLLBACK_SECS;
use crate::envelope_codec::TrustedKeyRing;

type HmacSha256 = Hmac<Sha256>;

const HWM_SEAL_DOMAIN: &[u8] = b"AIFINA_SYNC_LICENSE_HWM_V1:";

/// Canonical HTTP 403 machine code for signed immediate device revocation & crypto-shredding.
pub const ERR_DEVICE_REVOKED_WIPE: &str = "aifina.license.device_revoked_wipe";

/// Inputs evaluated by [`FourLayerLicenseHwmGuard::evaluate_and_advance`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncLicenseHwmInput {
    /// Current wall-clock UTC timestamp in milliseconds.
    pub observed_utc_ms: i64,
    /// Current monotonic OS boot uptime in seconds.
    pub current_boot_uptime_sec: u64,
    /// Layer 1: Ed25519-signed `.axlic` `monotonic_clock_anchor_epoch_sec` in milliseconds.
    pub signed_axlic_anchor_utc_ms: i64,
    /// Optional `.axlic` expiration timestamp in UTC milliseconds (`None` for perpetual).
    pub license_expires_at_utc_ms: Option<i64>,
    /// Layer 2/4: Previously persisted `sync_license_hwm` state (if any).
    pub persisted_hwm: Option<LicenseHwmState>,
    /// Set `true` only after a freshly verified `.axlic` with strictly higher `envelope_seq` installs.
    pub fresh_signed_renewal_installed: bool,
}

/// Outcome of [`FourLayerLicenseHwmGuard::evaluate_and_advance`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncLicenseHwmVerdict {
    /// All 4 layers passed; caller MUST persist `next_state` into `sync_license_hwm`.
    Valid {
        /// Updated HMAC-sealed `sync_license_hwm` state.
        next_state: LicenseHwmState,
        /// `true` when `sticky_expired` is latched (blocks commercial mutations fail-closed).
        sticky_expired: bool,
    },
    /// Clock rollback or HMAC tamper detected -> fail-closed `403`.
    TamperOrRollbackDetected {
        /// Diagnostic reason (PII-free).
        reason: String,
        /// Canonical RFC 9457 `403` error.
        problem: Box<ProblemDetails>,
    },
}

/// 4-layer `sync_license_hwm` wall-clock rollback detector.
#[derive(Debug, Clone)]
pub struct FourLayerLicenseHwmGuard {
    hmac_key: [u8; 32],
}

impl FourLayerLicenseHwmGuard {
    /// Creates a 4-layer HWM guard sealed with the device-local 32-byte `hmac_key`.
    #[must_use]
    pub const fn new(hmac_key: [u8; 32]) -> Self {
        Self { hmac_key }
    }

    /// Computes the canonical hex HMAC-SHA256 seal over `(last_seen_utc_ms, last_boot_uptime_sec, sticky_expired)`.
    #[must_use]
    pub fn seal_state(
        &self,
        last_seen_utc_ms: i64,
        last_boot_uptime_sec: u64,
        sticky_expired: bool,
    ) -> String {
        let mut mac = match HmacSha256::new_from_slice(&self.hmac_key) {
            Ok(m) => m,
            Err(_) => return String::new(),
        };
        mac.update(HWM_SEAL_DOMAIN);
        mac.update(&last_seen_utc_ms.to_le_bytes());
        mac.update(&last_boot_uptime_sec.to_le_bytes());
        mac.update(&[u8::from(sticky_expired)]);
        hex::encode(mac.finalize().into_bytes())
    }

    /// Verifies the HMAC-SHA256 seal of a persisted [`LicenseHwmState`] in constant time.
    #[must_use]
    pub fn verify_seal(&self, state: &LicenseHwmState) -> bool {
        let Ok(actual) = hex::decode(&state.hmac_seal) else {
            return false;
        };
        let Ok(expected) = hex::decode(self.seal_state(
            state.last_seen_utc_ms,
            state.last_boot_uptime_sec,
            state.sticky_expired,
        )) else {
            return false;
        };
        actual.len() == 32 && bool::from(actual.as_slice().ct_eq(&expected))
    }

    /// Evaluates all 4 layers:
    /// 1. Ed25519-signed `.axlic` `monotonic_clock_anchor_epoch_sec`
    /// 2. HMAC-verified dual HWM (`last_seen_utc_ms`)
    /// 3. Monotonic OS `boot_uptime` delta check within the same boot
    /// 4. Latching `sticky_expired` flag (survives clock rollback until fresh signed renewal).
    #[must_use]
    pub fn evaluate_and_advance(&self, input: &SyncLicenseHwmInput) -> SyncLicenseHwmVerdict {
        let tolerance_ms = MAX_CLOCK_ROLLBACK_SECS.saturating_mul(1_000);
        let fail = |reason: String| {
            let problem =
                ProblemDetails::from_code("aifina.license.clock_rollback_detected", reason.clone())
                    .with_status(403);
            SyncLicenseHwmVerdict::TamperOrRollbackDetected {
                reason,
                problem: Box::new(problem),
            }
        };

        // Layer 1: Ed25519-signed .axlic monotonic clock anchor floor.
        let mut effective_hwm_ms = input.signed_axlic_anchor_utc_ms.max(0);
        let mut sticky_expired = false;

        if let Some(prev) = &input.persisted_hwm {
            // Layer 2: Verify HMAC seal on persisted sync_license_hwm.
            if !self.verify_seal(prev) {
                return fail("sync_license_hwm HMAC seal invalid (tamper detected)".into());
            }
            effective_hwm_ms = effective_hwm_ms.max(prev.last_seen_utc_ms);

            // Layer 3: Monotonic OS boot uptime delta check when within the same boot session.
            if input.current_boot_uptime_sec > prev.last_boot_uptime_sec {
                let delta_ms = i64::try_from(
                    input
                        .current_boot_uptime_sec
                        .saturating_sub(prev.last_boot_uptime_sec),
                )
                .unwrap_or(i64::MAX)
                .saturating_mul(1_000);
                let expected_min_utc_ms = prev.last_seen_utc_ms.saturating_add(delta_ms);
                effective_hwm_ms = effective_hwm_ms.max(expected_min_utc_ms);
            }

            // Layer 4: Latching sticky_expired survives clock rollback unless freshly renewed.
            sticky_expired = prev.sticky_expired && !input.fresh_signed_renewal_installed;
        }

        let rollback_ms = effective_hwm_ms.saturating_sub(input.observed_utc_ms);
        if rollback_ms > tolerance_ms {
            return fail(format!(
                "4-layer sync_license_hwm detected clock rollback of {}ms (> {}ms tolerance)",
                rollback_ms, tolerance_ms
            ));
        }

        let next_hwm_ms = effective_hwm_ms.max(input.observed_utc_ms);
        if let Some(exp_ms) = input.license_expires_at_utc_ms
            && next_hwm_ms > exp_ms
        {
            sticky_expired = true;
        }
        let hmac_seal = self.seal_state(next_hwm_ms, input.current_boot_uptime_sec, sticky_expired);
        SyncLicenseHwmVerdict::Valid {
            next_state: LicenseHwmState {
                last_seen_utc_ms: next_hwm_ms,
                last_boot_uptime_sec: input.current_boot_uptime_sec,
                sticky_expired,
                hmac_seal,
            },
            sticky_expired,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RevocationSigningPayload<'a> {
    tenant_id: &'a str,
    org_id: &'a str,
    staff_epoch: i64,
    policy_epoch: i64,
    signal: RevocationSignal,
    issued_at_utc_ms: i64,
    signing_key_id: &'a str,
}

/// Verdict returned by [`EpochRevocationHook::verify_and_evaluate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EpochRevocationVerdict {
    /// Local session epochs are up-to-date (`current_staff_epoch >= notice.staff_epoch` and
    /// `current_policy_epoch >= notice.policy_epoch`).
    NoActionRequired,
    /// Local device/session is revoked and MUST execute crypto-shredding (`403 DEVICE_REVOKED_WIPE`).
    RevokedWipeRequired {
        /// New authoritative `staff_epoch`.
        staff_epoch: i64,
        /// New authoritative `policy_epoch`.
        policy_epoch: i64,
        /// Canonical `403` RFC 9457 error.
        problem: Box<ProblemDetails>,
    },
}

/// Ed25519-verified `staff_epoch`/`policy_epoch` revocation hook (`REVOKED_WIPE`).
pub struct EpochRevocationHook;

impl EpochRevocationHook {
    /// Computes canonical RFC 8785 JCS signing bytes for an [`EpochRevocationNotice`].
    pub fn canonical_signing_bytes(
        notice: &EpochRevocationNotice,
    ) -> Result<Vec<u8>, ProblemDetails> {
        let payload = RevocationSigningPayload {
            tenant_id: notice.tenant_id.as_str(),
            org_id: notice.org_id.as_str(),
            staff_epoch: notice.staff_epoch,
            policy_epoch: notice.policy_epoch,
            signal: notice.signal,
            issued_at_utc_ms: notice.issued_at_utc_ms,
            signing_key_id: &notice.signing_key_id,
        };
        canonicalize_jcs_bytes(&payload).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.license.invalid_revocation_notice",
                format!("canonicalize revocation notice failed: {e}"),
            )
            .with_status(422)
        })
    }

    /// Verifies `notice` against `key_ring` and evaluates whether local `(staff_epoch, policy_epoch)`
    /// must trigger `403 DEVICE_REVOKED_WIPE`.
    pub fn verify_and_evaluate(
        notice: &EpochRevocationNotice,
        key_ring: &TrustedKeyRing,
        current_staff_epoch: i64,
        current_policy_epoch: i64,
    ) -> Result<EpochRevocationVerdict, ProblemDetails> {
        notice.validate_contract()?;
        let vk = key_ring.get(&notice.signing_key_id).ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.license.invalid_revocation_notice",
                format!("unknown revocation signing key `{}`", notice.signing_key_id),
            )
            .with_status(403)
        })?;
        let sig_bytes = B64_STANDARD
            .decode(notice.ed25519_sig_base64.trim())
            .map_err(|_| {
                ProblemDetails::from_code(
                    "aifina.license.invalid_revocation_notice",
                    "invalid base64 revocation signature",
                )
                .with_status(403)
            })?;
        let sig_arr: [u8; 64] = sig_bytes.as_slice().try_into().map_err(|_| {
            ProblemDetails::from_code(
                "aifina.license.invalid_revocation_notice",
                "revocation signature must be 64 bytes",
            )
            .with_status(403)
        })?;
        let canon = Self::canonical_signing_bytes(notice)?;
        vk.verify(&canon, &Signature::from_bytes(&sig_arr))
            .map_err(|_| {
                ProblemDetails::from_code(
                    "aifina.license.invalid_revocation_notice",
                    "Ed25519 signature verification failed for EpochRevocationNotice",
                )
                .with_status(403)
            })?;

        if current_staff_epoch < notice.staff_epoch || current_policy_epoch < notice.policy_epoch {
            let problem = ProblemDetails::from_code(
                ERR_DEVICE_REVOKED_WIPE,
                format!(
                    "{REVOKED_WIPE_SIGNAL}: local epochs ({current_staff_epoch}, {current_policy_epoch}) superseded by ({}, {})",
                    notice.staff_epoch, notice.policy_epoch
                ),
            )
            .with_status(403);
            return Ok(EpochRevocationVerdict::RevokedWipeRequired {
                staff_epoch: notice.staff_epoch,
                policy_epoch: notice.policy_epoch,
                problem: Box::new(problem),
            });
        }
        Ok(EpochRevocationVerdict::NoActionRequired)
    }
}

#[cfg(test)]
mod tests {
    use aifina_core::{OrgId, TenantId};
    use ed25519_dalek::{Signer, SigningKey};

    use super::*;

    #[test]
    fn four_layer_hwm_blocks_rollback_uptime_drift_tamper_and_latches_sticky_expired() {
        let guard = FourLayerLicenseHwmGuard::new([0x77u8; 32]);
        let t0 = 1_750_000_000_000i64;
        let exp = t0 + 10_000;

        let SyncLicenseHwmVerdict::Valid {
            next_state: s1,
            sticky_expired,
        } = guard.evaluate_and_advance(&SyncLicenseHwmInput {
            observed_utc_ms: t0,
            current_boot_uptime_sec: 100,
            signed_axlic_anchor_utc_ms: t0 - 5_000,
            license_expires_at_utc_ms: Some(exp),
            persisted_hwm: None,
            fresh_signed_renewal_installed: false,
        })
        else {
            panic!("initial HWM evaluation should pass");
        };
        assert!(!sticky_expired);

        // Layer 3: boot uptime increased by 600s, so wall clock staying at t0 implies 600s rollback (>300s).
        assert!(matches!(
            guard.evaluate_and_advance(&SyncLicenseHwmInput {
                observed_utc_ms: t0,
                current_boot_uptime_sec: 700,
                signed_axlic_anchor_utc_ms: t0 - 5_000,
                license_expires_at_utc_ms: Some(exp),
                persisted_hwm: Some(s1.clone()),
                fresh_signed_renewal_installed: false,
            }),
            SyncLicenseHwmVerdict::TamperOrRollbackDetected { .. }
        ));

        // Layer 4: advance past expiry -> sticky_expired latches and stays true even within tolerance rollback.
        let SyncLicenseHwmVerdict::Valid {
            next_state: s2,
            sticky_expired: exp_flag,
        } = guard.evaluate_and_advance(&SyncLicenseHwmInput {
            observed_utc_ms: exp + 5_000,
            current_boot_uptime_sec: 115,
            signed_axlic_anchor_utc_ms: t0,
            license_expires_at_utc_ms: Some(exp),
            persisted_hwm: Some(s1),
            fresh_signed_renewal_installed: false,
        })
        else {
            panic!("post-expiry observation should latch sticky_expired");
        };
        assert!(exp_flag);

        // Rolling clock back by 10s (within 300s tolerance) CANNOT clear sticky_expired!
        let SyncLicenseHwmVerdict::Valid {
            sticky_expired: still_latched,
            ..
        } = guard.evaluate_and_advance(&SyncLicenseHwmInput {
            observed_utc_ms: exp - 5_000,
            current_boot_uptime_sec: 10,
            signed_axlic_anchor_utc_ms: t0,
            license_expires_at_utc_ms: Some(exp),
            persisted_hwm: Some(s2.clone()),
            fresh_signed_renewal_installed: false,
        })
        else {
            panic!("within tolerance should keep sticky_expired latched");
        };
        assert!(still_latched);

        // Layer 2: HMAC tamper fails closed.
        let mut tampered = s2;
        tampered.sticky_expired = false;
        assert!(matches!(
            guard.evaluate_and_advance(&SyncLicenseHwmInput {
                observed_utc_ms: exp + 6_000,
                current_boot_uptime_sec: 120,
                signed_axlic_anchor_utc_ms: t0,
                license_expires_at_utc_ms: Some(exp),
                persisted_hwm: Some(tampered),
                fresh_signed_renewal_installed: false,
            }),
            SyncLicenseHwmVerdict::TamperOrRollbackDetected { .. }
        ));
    }

    #[test]
    fn epoch_revocation_hook_verifies_ed25519_and_enforces_device_wipe()
    -> Result<(), Box<dyn std::error::Error>> {
        let sk = SigningKey::from_bytes(&[0x44u8; 32]);
        let mut ring = TrustedKeyRing::empty();
        ring.insert("portal-ed25519-01", sk.verifying_key());

        let mut notice = EpochRevocationNotice {
            tenant_id: TenantId::parse("ten_01J00000000000000000000001")?,
            org_id: OrgId::parse("org_01J00000000000000000000001")?,
            staff_epoch: 5,
            policy_epoch: 9,
            signal: RevocationSignal::RevokedWipe,
            issued_at_utc_ms: 1_750_000_000_000,
            signing_key_id: "portal-ed25519-01".to_owned(),
            ed25519_sig_base64: String::new(),
        };
        let msg = EpochRevocationHook::canonical_signing_bytes(&notice)?;
        notice.ed25519_sig_base64 = B64_STANDARD.encode(sk.sign(&msg).to_bytes());

        let v1 = EpochRevocationHook::verify_and_evaluate(&notice, &ring, 4, 9)?;
        assert!(matches!(
            v1,
            EpochRevocationVerdict::RevokedWipeRequired {
                staff_epoch: 5,
                policy_epoch: 9,
                ..
            }
        ));
        let v2 = EpochRevocationHook::verify_and_evaluate(&notice, &ring, 5, 9)?;
        assert_eq!(v2, EpochRevocationVerdict::NoActionRequired);

        notice.policy_epoch = 10; // tamper after signing
        assert!(EpochRevocationHook::verify_and_evaluate(&notice, &ring, 5, 9).is_err());
        Ok(())
    }
}
