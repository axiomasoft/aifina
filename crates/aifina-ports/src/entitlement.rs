//! Port 9: 5-state `.axlic` licensing & quota entitlement port (`EntitlementPort`).

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{OrgId, ProblemDetails, TenantId};
use serde::{Deserialize, Serialize};

use crate::BoxFuture;

/// Canonical wire token for immediate Ed25519-signed local credential/cache wipe notices.
pub const REVOKED_WIPE_SIGNAL: &str = "REVOKED_WIPE";

/// Five canonical `.axlic` license enforcement states (`v2/01 §5`, `P1.5 §3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EntitlementMode {
    /// Full active commercial entitlement.
    Active,
    /// Grace window with full operational access.
    GraceFull,
    /// Restricted to completing statutory obligations for legacy periods.
    LegacyStatutoryCompletion,
    /// Expired: blocks new mutations with HTTP 402, preserves all GET and exports (200 OK).
    ExpiredReadExportOnly,
    /// Deterministic read-only mode (e.g. audit replay / suspended write plane).
    ReadOnlyDeterministic,
}

/// Resolved entitlement envelope for an organization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntitlementEnvelope {
    /// Tenant organization identifier.
    pub org_id: OrgId,
    /// Active tariff/plan code.
    pub plan_code: String,
    /// Current 5-state enforcement mode.
    pub mode: EntitlementMode,
    /// Enabled module/feature slots.
    pub enabled_slots: BTreeSet<String>,
    /// Named integer quotas (`max_users`, `max_orgs`, `ai_tokens_month`).
    pub quotas: BTreeMap<String, i64>,
    /// Expiration timestamp in Unix epoch seconds.
    pub expires_at_epoch_seconds: i64,
}

/// Result of a quota check for a specific metric.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaCheckVerdict {
    /// Quota metric key.
    pub quota_key: String,
    /// `true` when `used + requested <= limit`.
    pub allowed: bool,
    /// Current usage count.
    pub used: i64,
    /// Configured maximum limit.
    pub limit: i64,
}

/// Port 9: Licensing, offline `.axlic` activation, slot gating, and quotas.
pub trait EntitlementPort: Send + Sync {
    /// Resolves the active entitlement envelope for `org_id`.
    fn resolve_active_envelope<'a>(
        &'a self,
        org_id: &'a OrgId,
    ) -> BoxFuture<'a, Result<EntitlementEnvelope, ProblemDetails>>;

    /// Activates an offline signed `.axlic` license payload.
    fn activate_offline_axlic<'a>(
        &'a self,
        org_id: &'a OrgId,
        axlic_payload: &'a str,
    ) -> BoxFuture<'a, Result<EntitlementEnvelope, ProblemDetails>>;

    /// Checks whether a module or capability slot is enabled.
    fn check_slot_enabled<'a>(
        &'a self,
        org_id: &'a OrgId,
        slot_key: &'a str,
    ) -> BoxFuture<'a, Result<bool, ProblemDetails>>;

    /// Checks whether `delta` fits within the configured quota for `quota_key`.
    fn check_quota<'a>(
        &'a self,
        org_id: &'a OrgId,
        quota_key: &'a str,
        delta: i64,
    ) -> BoxFuture<'a, Result<QuotaCheckVerdict, ProblemDetails>>;
}

/// Monotonic local license high-water-mark state persisted to resist wall-clock rollback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LicenseHwmState {
    /// Highest observed trusted UTC timestamp in Unix epoch milliseconds.
    pub last_seen_utc_ms: i64,
    /// Monotonic OS boot uptime snapshot in seconds observed alongside `last_seen_utc_ms`.
    pub last_boot_uptime_sec: u64,
    /// Latching flag that remains `true` once expiration is observed until a fresh license installs.
    pub sticky_expired: bool,
    /// Hex-encoded HMAC seal authenticating this persisted high-water-mark state.
    pub hmac_seal: String,
}

impl LicenseHwmState {
    /// Returns `true` when the observed wall clock moved backwards below `last_seen_utc_ms`.
    #[must_use]
    pub const fn is_wall_clock_rolled_back(&self, observed_utc_ms: i64) -> bool {
        observed_utc_ms < self.last_seen_utc_ms
    }
}

/// Revocation action encoded inside [`EpochRevocationNotice`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RevocationSignal {
    /// Immediate Ed25519-signed local credential & cache wipe directive (`REVOKED_WIPE`).
    RevokedWipe,
}

/// Ed25519-signed revocation notice carrying `staff_epoch`, `policy_epoch`, and `REVOKED_WIPE`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpochRevocationNotice {
    /// Tenant account identifier scoped by this revocation notice.
    pub tenant_id: TenantId,
    /// Owning organization identifier (`org_...`).
    pub org_id: OrgId,
    /// Monotonic staff membership epoch invalidated by this notice.
    pub staff_epoch: i64,
    /// Monotonic authorization/policy epoch invalidated by this notice.
    pub policy_epoch: i64,
    /// Revocation signal (`REVOKED_WIPE`).
    pub signal: RevocationSignal,
    /// Issuance timestamp in Unix epoch milliseconds.
    pub issued_at_utc_ms: i64,
    /// Authority Ed25519 key identifier.
    pub signing_key_id: String,
    /// Base64-encoded Ed25519 signature over the canonical JCS revocation payload.
    pub ed25519_sig_base64: String,
}

impl EpochRevocationNotice {
    /// Validates structural contract invariants (non-negative epochs and non-empty Ed25519 metadata).
    pub fn validate_contract(&self) -> Result<(), ProblemDetails> {
        let invalid = |detail: &str| {
            ProblemDetails::from_code("aifina.license.invalid_revocation_notice", detail)
                .with_status(422)
        };
        if self.staff_epoch < 0 || self.policy_epoch < 0 {
            return Err(invalid("staff_epoch and policy_epoch must be non-negative"));
        }
        if self.signing_key_id.trim().is_empty() || self.ed25519_sig_base64.trim().is_empty() {
            return Err(invalid("Ed25519 signing_key_id and signature are required"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use aifina_core::canonicalize_jcs_string;

    use super::*;

    #[test]
    fn hwm_state_and_epoch_revocation_notice_roundtrip_jcs()
    -> Result<(), Box<dyn std::error::Error>> {
        let hwm = LicenseHwmState {
            last_seen_utc_ms: 1_700_000_500_000,
            last_boot_uptime_sec: 12_345,
            sticky_expired: false,
            hmac_seal: "f".repeat(64),
        };
        assert!(hwm.is_wall_clock_rolled_back(1_700_000_400_000));
        assert!(!hwm.is_wall_clock_rolled_back(1_700_000_500_000));
        let hwm_jcs = canonicalize_jcs_string(&hwm)?;
        assert_eq!(serde_json::from_str::<LicenseHwmState>(&hwm_jcs)?, hwm);

        let notice = EpochRevocationNotice {
            tenant_id: TenantId::parse("ten_01J00000000000000000000001")?,
            org_id: OrgId::parse("org_01J00000000000000000000001")?,
            staff_epoch: 9,
            policy_epoch: 14,
            signal: RevocationSignal::RevokedWipe,
            issued_at_utc_ms: 1_700_000_600_000,
            signing_key_id: "portal-ed25519-01".to_owned(),
            ed25519_sig_base64: "c2lnbmF0dXJl".to_owned(),
        };
        assert!(notice.validate_contract().is_ok());
        let notice_jcs = canonicalize_jcs_string(&notice)?;
        assert!(notice_jcs.contains(REVOKED_WIPE_SIGNAL));
        assert_eq!(
            serde_json::from_str::<EpochRevocationNotice>(&notice_jcs)?,
            notice
        );
        Ok(())
    }
}
