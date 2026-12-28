//! Entitlement diagnostics snapshot returned by `GET /api/v1/org/entitlements`
//! and converted into port [`EntitlementEnvelope`].

use std::collections::BTreeMap;

use aifina_core::{OrgId, ProblemDetails};
use aifina_licensing::EnvelopePayloadV1;
use aifina_ports::{EntitlementEnvelope, EntitlementMode};
use serde::{Deserialize, Serialize};

use super::payload_to_port_envelope;

/// Structured diagnostics returned by `GET /api/v1/org/entitlements`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PgEntitlementDiagnostics {
    /// Active org ID (`org_...`).
    pub org_id: String,
    /// Bound licensing account ID (`ten_...`), if verified.
    pub account_id: Option<String>,
    /// Canonical `PlaneAState`.
    pub plane_a_state: String,
    /// Canonical 5-state `EntitlementMode`.
    pub mode: EntitlementMode,
    /// Effective monotonic `envelopeSeq`.
    pub envelope_seq: i64,
    /// `payloadSha256` hex digest.
    pub payload_sha256: Option<String>,
    /// Monotonic clock high-water mark (`lic_clock_anchor.hwm_epoch_secs`).
    pub clock_hwm_epoch_secs: i64,
    /// `paidThroughPeriod` (`YYYY-MM`).
    pub paid_through_period: Option<String>,
    /// Per-slot `YYYY-MM` completion horizons.
    pub slot_paid_through: BTreeMap<String, String>,
    /// Active orthogonal Plane C `Tariffler` slots.
    pub active_slots: Vec<String>,
    /// `tarifflerPolicyEpoch`.
    pub tariffler_policy_epoch: i64,
    /// Plane B updates cutoff.
    pub plane_b_updates_until: Option<String>,
    /// Machine reason code.
    pub reason_code: String,
    /// `maxActiveOrgs` quota limit.
    pub max_active_orgs: u32,
    /// Signed floating-seat cap.
    pub max_concurrent_seats: u32,
    /// `monthlyAiCreditsMinor`.
    pub monthly_ai_credits_minor: String,
    #[serde(skip)]
    pub(crate) verified_payload: Option<EnvelopePayloadV1>,
}

impl PgEntitlementDiagnostics {
    /// Converts verified diagnostics into canonical port [`EntitlementEnvelope`].
    pub fn into_port_envelope(self, org_id: OrgId) -> Result<EntitlementEnvelope, ProblemDetails> {
        if let Some(payload) = self.verified_payload {
            Ok(payload_to_port_envelope(org_id, &payload, self.mode))
        } else {
            let mut quotas = BTreeMap::new();
            quotas.insert("max_orgs".to_owned(), i64::from(self.max_active_orgs));
            quotas.insert(
                "max_concurrent_seats".into(),
                i64::from(self.max_concurrent_seats),
            );
            quotas.insert(
                "ai_tokens_month".to_owned(),
                self.monthly_ai_credits_minor.parse::<i64>().unwrap_or(0),
            );
            Ok(EntitlementEnvelope {
                org_id,
                plan_code: "unverified".to_owned(),
                mode: self.mode,
                enabled_slots: self.active_slots.into_iter().collect(),
                quotas,
                expires_at_epoch_seconds: 0,
            })
        }
    }
}

pub(crate) fn unverified_diag(org_id: &str) -> PgEntitlementDiagnostics {
    PgEntitlementDiagnostics {
        org_id: org_id.to_owned(),
        account_id: None,
        plane_a_state: "READ_ONLY_EXPIRED".to_owned(),
        mode: EntitlementMode::ReadOnlyDeterministic,
        envelope_seq: 0,
        payload_sha256: None,
        clock_hwm_epoch_secs: 0,
        paid_through_period: None,
        slot_paid_through: Default::default(),
        active_slots: vec![],
        tariffler_policy_epoch: 0,
        plane_b_updates_until: None,
        reason_code: "NO_VERIFIED_AXLIC".to_owned(),
        max_active_orgs: 1,
        max_concurrent_seats: 0,
        monthly_ai_credits_minor: "0".to_owned(),
        verified_payload: None,
    }
}
