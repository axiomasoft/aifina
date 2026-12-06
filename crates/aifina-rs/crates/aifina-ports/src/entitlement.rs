//! Port 9: 5-state `.axlic` licensing & quota entitlement port (`EntitlementPort`).

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{OrgId, ProblemDetails};
use serde::{Deserialize, Serialize};

use crate::BoxFuture;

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
