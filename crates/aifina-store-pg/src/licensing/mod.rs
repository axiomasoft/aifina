//! PostgreSQL licensing state store, Control Plane outbox delivery, atomic `(lic_clock_anchor,
//! lic_state)` persistence, and crash-safe `ControLLM` AI credit ledger.

pub mod credits;
pub mod credits_types;
pub mod diagnostics;
pub mod period_lookup;
pub mod seat_lease_repo;
pub mod state;
pub mod state_apply;
pub mod state_cp;

use std::collections::BTreeMap;
use std::sync::Arc;

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_licensing::{
    AXLIC_SCHEMA_JSON, AxlicSchemaValidator, EnvelopePayloadV1, HwTraitKind, TrustedKeyRing,
    compile_axlic_schema_validator, parse_iso_utc_epoch_secs,
};
use aifina_ports::{
    BoxFuture, EntitlementEnvelope, EntitlementMode, EntitlementPort, QuotaCheckVerdict,
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::placement_router::PlacementRouter;

pub use credits::{CreditReserveOutcome, CreditSettleOutcome, PgCreditLedgerState};
pub use diagnostics::PgEntitlementDiagnostics;

/// Production licensing verification configuration (public keys only on verification nodes).
#[derive(Clone)]
pub struct PgLicensingConfig {
    /// Trusted `.axlic` Ed25519 verifying key ring (`keyId -> VerifyingKey`).
    pub verifying_keys: TrustedKeyRing,
    /// Optional custom JSON Schema Draft 2020-12 text overriding embedded schema.
    pub custom_schema_json: Option<String>,
    /// Optional configured instance ID for `standalone_solo` / `onprem_enterprise`.
    pub local_instance_id: Option<String>,
    /// Optional local hardware traits (`3-of-5` check).
    pub local_hw_traits: Option<BTreeMap<HwTraitKind, String>>,
}

impl std::fmt::Debug for PgLicensingConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgLicensingConfig")
            .field("verifying_keys_count", &self.verifying_keys.len())
            .field("local_instance_id", &self.local_instance_id)
            .finish()
    }
}

/// PostgreSQL-backed implementation of [`EntitlementPort`] and in-TX CommandBus enforcement.
#[derive(Clone)]
pub struct PgEntitlementStore {
    pub(crate) router: Arc<PlacementRouter>,
    pub(crate) cp_pool: Option<PgPool>,
    pub(crate) applier_pool: Option<PgPool>,
    pub(crate) config: PgLicensingConfig,
    pub(crate) schema_validator: Arc<AxlicSchemaValidator>,
}

impl std::fmt::Debug for PgEntitlementStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgEntitlementStore")
            .field("has_cp_pool", &self.cp_pool.is_some())
            .field("config", &self.config)
            .finish()
    }
}

impl PgEntitlementStore {
    /// Creates a production store, failing closed if `verifying_keys` is empty or schema invalid.
    pub fn try_new(
        router: Arc<PlacementRouter>,
        cp_pool: Option<PgPool>,
        config: PgLicensingConfig,
    ) -> Result<Self, ProblemDetails> {
        if config.verifying_keys.is_empty() {
            return Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "licensing verifying key ring cannot be empty in production",
            )
            .with_status(503));
        }
        let schema_str = config
            .custom_schema_json
            .as_deref()
            .unwrap_or(AXLIC_SCHEMA_JSON);
        let validator = compile_axlic_schema_validator(schema_str)?;
        Ok(Self {
            router,
            cp_pool,
            applier_pool: None,
            config,
            schema_validator: Arc::new(validator),
        })
    }

    /// Attaches a dedicated `cp_entitlement_applier` pool for `cp_apply_entitlement_envelope`.
    #[must_use]
    pub fn with_applier_pool(mut self, pool: PgPool) -> Self {
        self.applier_pool = Some(pool);
        self
    }

    /// Returns verifying key count (used by readiness probe).
    #[must_use]
    pub fn verifying_key_count(&self) -> usize {
        self.config.verifying_keys.len()
    }

    /// Canonical scope key for `(account_id, instance_id)` (`instanceId = null` safe).
    #[must_use]
    pub fn scope_key_for(account_id: &str, instance_id: Option<&str>) -> String {
        format!("{account_id}::{}", instance_id.unwrap_or("__NULL__"))
    }

    /// Deterministic Crockford ULID (`prefix_0...`) matching schema check regex.
    #[must_use]
    pub fn deterministic_ulid(prefix: &str, seed: &str) -> String {
        const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
        let digest = Sha256::digest(seed.as_bytes());
        let mut out = String::with_capacity(prefix.len() + 27);
        out.push_str(prefix);
        out.push('_');
        out.push('0');
        for i in 0..25 {
            let b = digest[i % digest.len()];
            out.push(ALPHABET[usize::from(b & 0x1F)] as char);
        }
        out
    }

    pub(crate) fn now_epoch_secs() -> i64 {
        Timestamp::now().as_second()
    }

    pub(crate) async fn read_only_port_ctx_for_org(
        &self,
        org_id: &OrgId,
    ) -> Result<TenantCtx, ProblemDetails> {
        let tid_str = match self.router.lookup_tenant_id_for_org(org_id.as_str()).await {
            Ok(Some(t)) => t,
            _ => Self::deterministic_ulid(TenantId::PREFIX, org_id.as_str()),
        };
        let tenant_id = TenantId::parse(&tid_str).map_err(|e| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
        })?;
        let actor_id = ActorId::parse(&Self::deterministic_ulid(ActorId::PREFIX, org_id.as_str()))
            .map_err(|e| {
                ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
            })?;
        let session_id = SessionId::parse(&Self::deterministic_ulid(
            SessionId::PREFIX,
            org_id.as_str(),
        ))
        .map_err(|e| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
        })?;
        Ok(TenantCtx {
            tenant_id,
            org_id: org_id.clone(),
            actor_id,
            actor_kind: ActorKind::Service,
            session_id,
            active_role_id: "sys.entitlement_reader".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: false,
            operational_unit_id: None,
            scope_attrs: BTreeMap::new(),
        })
    }
}

/// Request body / command payload accepted by `.axlic` activation (`lic.envelope.override`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivateAxlicInput {
    /// Complete signed `AxiomaEntitlementEnvelope v1` object.
    #[serde(default)]
    pub envelope: Option<serde_json::Value>,
    /// Optional raw JSON string of `.axlic`.
    #[serde(default)]
    pub raw_axlic_json: Option<String>,
}

impl ActivateAxlicInput {
    /// Extracts raw JSON string from either `rawAxlicJson`, `{ "envelope": ... }`, or direct envelope object.
    pub fn extract_raw_json(payload: &serde_json::Value) -> Result<String, ProblemDetails> {
        if let Some(s) = payload.get("rawAxlicJson").and_then(|v| v.as_str()) {
            return Ok(s.to_owned());
        }
        if let Some(env_val) = payload.get("envelope") {
            if let Some(s) = env_val.as_str() {
                return Ok(s.to_owned());
            }
            return aifina_core::canonicalize_jcs_string(env_val).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!("invalid envelope JSON: {e}"),
                )
            });
        }
        if payload.get("envelopeVersion").is_some() {
            return aifina_core::canonicalize_jcs_string(payload).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!("invalid envelope JSON: {e}"),
                )
            });
        }
        Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "missing `envelope` or `rawAxlicJson` in activate-axlic payload",
        ))
    }
}

pub(crate) fn payload_to_port_envelope(
    org_id: OrgId,
    payload: &EnvelopePayloadV1,
    mode: EntitlementMode,
) -> EntitlementEnvelope {
    let q = &payload.plane_c_tariffler.quotas;
    let max_orgs = q.max_active_orgs.unwrap_or(u32::MAX);
    let max_seats = q.max_concurrent_seats.unwrap_or(u32::MAX);
    let mut quotas = BTreeMap::new();
    quotas.insert("max_orgs".to_owned(), i64::from(max_orgs));
    quotas.insert("max_users".to_owned(), i64::from(max_seats));
    quotas.insert(
        "ai_tokens_month".to_owned(),
        q.monthly_ai_credits_minor.parse::<i64>().unwrap_or(0),
    );
    quotas.insert("max_concurrent_seats".into(), i64::from(max_seats));
    if let Some(max_venues) = q.max_active_venues {
        quotas.insert("max_active_venues".to_owned(), i64::from(max_venues));
    }
    for (key, value) in &q.extra_quotas {
        let cap = value
            .as_ref()
            .and_then(|v| v.as_i64())
            .unwrap_or(i64::from(u32::MAX));
        quotas.insert(key.clone(), cap);
    }
    let expires_at_epoch_seconds = payload
        .plane_a_instance
        .expires_at
        .as_deref()
        .and_then(|s| parse_iso_utc_epoch_secs(s).ok())
        .unwrap_or(i64::MAX);
    EntitlementEnvelope {
        org_id,
        plan_code: format!(
            "{:?}:{}",
            payload.plane_a_instance.contour, payload.plane_c_tariffler.assignment_revision_id
        ),
        mode,
        enabled_slots: payload.plane_c_tariffler.active_slots.clone(),
        quotas,
        expires_at_epoch_seconds,
    }
}

impl EntitlementPort for PgEntitlementStore {
    fn resolve_active_envelope<'a>(
        &'a self,
        org_id: &'a OrgId,
    ) -> BoxFuture<'a, Result<EntitlementEnvelope, ProblemDetails>> {
        Box::pin(async move {
            let ctx = self.read_only_port_ctx_for_org(org_id).await?;
            self.resolve_port_envelope_for_org(&ctx).await
        })
    }

    fn activate_offline_axlic<'a>(
        &'a self,
        _org_id: &'a OrgId,
        _axlic_payload: &'a str,
    ) -> BoxFuture<'a, Result<EntitlementEnvelope, ProblemDetails>> {
        Box::pin(async move {
            Err(ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "direct EntitlementPort::activate_offline_axlic without an authenticated Human actor and CommandBus authorization is forbidden; dispatch `lic.envelope.override` via CommandBus",
            )
            .with_status(403))
        })
    }

    fn check_slot_enabled<'a>(
        &'a self,
        org_id: &'a OrgId,
        slot_key: &'a str,
    ) -> BoxFuture<'a, Result<bool, ProblemDetails>> {
        Box::pin(async move {
            let ctx = self.read_only_port_ctx_for_org(org_id).await?;
            let env = self.resolve_port_envelope_for_org(&ctx).await?;
            Ok(env.enabled_slots.contains(slot_key))
        })
    }

    fn check_quota<'a>(
        &'a self,
        org_id: &'a OrgId,
        quota_key: &'a str,
        delta: i64,
    ) -> BoxFuture<'a, Result<QuotaCheckVerdict, ProblemDetails>> {
        Box::pin(async move {
            let ctx = self.read_only_port_ctx_for_org(org_id).await?;
            self.check_quota_for_org(&ctx, quota_key, delta).await
        })
    }
}

#[cfg(test)]
mod quota_conversion_tests {
    use super::*;

    #[test]
    fn optional_and_extra_quotas_map_to_port_envelope() -> Result<(), Box<dyn std::error::Error>> {
        let payload: EnvelopePayloadV1 = serde_json::from_value(serde_json::json!({
            "schema": aifina_licensing::AXLIC_PAYLOAD_SCHEMA_V1_1,
            "productCode": "aifina", "edition": "enterprise",
            "envelopeId": "ext_01J00000000000000000000001", "envelopeSeq": 1,
            "accountId": "ten_01J00000000000000000000001", "issuedAt": "2026-12-01T00:00:00Z",
            "planeAInstance": {
                "contour": "venue_fleet", "instanceId": "inst_01J00000000000000000000001",
                "leaseMode": "monthly_cloud_slice", "expiresAt": "2027-12-01T00:00:00Z",
                "graceDays": 14, "warnBeforeDays": 14, "monotonicClockAnchorEpochSec": 1796083200,
                "hwBinding": null
            },
            "planeBRegcontent": {
                "channels": [], "updatesUntil": "2027-12-01T00:00:00Z",
                "lawWatchDeltasEnabled": false, "tksSubmissionProvider": "offline_xml_pdf417_only",
                "tksSubmissionOrgsQuota": 0, "stalePackReadWriteAllowed": true
            },
            "planeCTariffler": {
                "assignmentRevisionId": "trf_rev_01J00000000000000000000001",
                "tarifflerPolicyEpoch": 1, "fundingMode": "direct",
                "activeSlots": ["app:accounting", "conf:resto"], "airgapLocalAiEd25519Pub": null,
                "quotas": {
                    "maxActiveOrgs": null, "maxConcurrentSeats": 12, "maxActiveVenues": 5,
                    "maxStorageBytes": "1073741824", "monthlyAiCreditsMinor": "50000",
                    "extraQuotas": { "max_pos_terminals": 8, "max_kds_screens": null }
                }
            }
        }))?;
        let env = payload_to_port_envelope(
            OrgId::parse("org_01J00000000000000000000001")?,
            &payload,
            EntitlementMode::Active,
        );
        assert_eq!(env.quotas.get("max_orgs"), Some(&i64::from(u32::MAX)));
        assert_eq!(env.quotas.get("max_concurrent_seats"), Some(&12));
        assert_eq!(env.quotas.get("max_active_venues"), Some(&5));
        assert_eq!(env.quotas.get("max_pos_terminals"), Some(&8));
        assert_eq!(
            env.quotas.get("max_kds_screens"),
            Some(&i64::from(u32::MAX))
        );
        Ok(())
    }
}
