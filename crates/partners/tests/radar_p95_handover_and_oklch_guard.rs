//! Non-blocking 1-Click `Client Handover` Saga, Idempotent Radar Signal Projection,
//! and `DTCG 2025.10 oklch` `red_storno` Protection Tests (`P2.7 §4.3`).

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use aifina_licensing::{
    AxlicIssuerService, FundingMode, PlaneCQuotasV1, TarifflerSignedSnapshotV1,
    TarifflerSnapshotPayloadV1, TrustedKeyRing, parse_and_verify_axlic, parse_iso_utc_epoch_secs,
};
use aifina_partners::PartnerError;
use aifina_partners::client_handover::{
    ClientHandoverSaga, DurableHandoverRecord, HANDOVER_CONTRACT_VERSION_V1,
    HANDOVER_CONTRACT_VERSION_V2, HANDOVER_GRACE_FULL_SECONDS, HandoverGraceEvidence,
    HandoverRequest, HandoverResult, HandoverTarifflerSnapshotProvider, PartnerHandoverRepository,
};
use aifina_partners::oklch_brand_compiler::{
    MIN_DELTA_E_OK, OklchBrandCompiler, RED_STORNO_HUE_MAX_DEG, RED_STORNO_HUE_MIN_DEG,
    WCAG_AA_MIN_CONTRAST,
};
use aifina_ports::BoxFuture;
use ed25519_dalek::SigningKey;
use serde::Deserialize;
use serde_json::Value;

const Z101_START_SECS: i64 = 1_796_600_000;
const Z101_RETRY_PLUS_1D_SECS: i64 = 1_796_686_400;
const Z101_GRACE_UNTIL_SECS: i64 = 1_797_809_600;
const Z101_WRONG_GRACE_UNTIL_SECS: i64 = 1_797_896_000;
const Z101_PAID_THROUGH_SECS: i64 = 1_799_192_000;

struct SimulatedHandoverRepo {
    state: Mutex<Option<DurableHandoverRecord>>,
    evidence: Mutex<Option<HandoverGraceEvidence>>,
    engagement_epoch: Mutex<i64>,
    agt_grants_revoked: Mutex<bool>,
    inflight_tokens_invalidated: Mutex<bool>,
    pod_calls: Mutex<u32>,
    kek_calls: Mutex<u32>,
    complete_calls: Mutex<u32>,
    evidence_calls: Mutex<u32>,
    paid_through_secs: i64,
}

impl SimulatedHandoverRepo {
    fn new(paid_through_secs: i64) -> Self {
        Self {
            state: Mutex::new(None),
            evidence: Mutex::new(None),
            engagement_epoch: Mutex::new(1),
            agt_grants_revoked: Mutex::new(false),
            inflight_tokens_invalidated: Mutex::new(false),
            pod_calls: Mutex::new(0),
            kek_calls: Mutex::new(0),
            complete_calls: Mutex::new(0),
            evidence_calls: Mutex::new(0),
            paid_through_secs,
        }
    }
}

impl PartnerHandoverRepository for SimulatedHandoverRepo {
    fn initiate_cp_handover<'a>(
        &'a self,
        req: &'a HandoverRequest,
    ) -> BoxFuture<'a, Result<DurableHandoverRecord, PartnerError>> {
        Box::pin(async move {
            let mut st = self
                .state
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))?;
            if let Some(existing) = st.as_ref() {
                return Ok(existing.clone());
            }
            let mut ep = self
                .engagement_epoch
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))?;
            let old_ep = *ep;
            *ep += 1;
            let rec = DurableHandoverRecord {
                handover_id: "hnd_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                org_id: req.org_id.clone(),
                tenant_account_id: "acc_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                partner_firm_id: "prt_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                revoked_grant_id: "grt_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                old_engagement_epoch: old_ep,
                new_engagement_epoch: *ep,
                mchd_revoke_task_id: "tsk_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                mchd_task_status: "MCHD_REVOKE_PENDING".to_owned(),
                pod_revoked: false,
                kek_rewrapped: false,
                direct_axlic_id: None,
                status: "INITIATED".to_owned(),
            };
            *self
                .evidence
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))? = Some(HandoverGraceEvidence {
                grace_until_secs: Some(req.now_secs.saturating_add(HANDOVER_GRACE_FULL_SECONDS)),
                basis_started_at_secs: Some(req.now_secs),
                direct_axlic_jcs: None,
                paid_through_secs: Some(self.paid_through_secs),
                last_confirmed_step: Some("CP_INITIATED".to_owned()),
            });
            *st = Some(rec.clone());
            Ok(rec)
        })
    }

    fn execute_pod_cutover<'a>(
        &'a self,
        _record: &'a DurableHandoverRecord,
    ) -> BoxFuture<'a, Result<(), PartnerError>> {
        Box::pin(async move {
            *self
                .pod_calls
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))? += 1;
            *self
                .agt_grants_revoked
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))? = true;
            *self
                .inflight_tokens_invalidated
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))? = true;
            if let Some(ref mut rec) = *self
                .state
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))?
            {
                rec.pod_revoked = true;
            }
            if let Some(ref mut ev) = *self
                .evidence
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))?
            {
                ev.last_confirmed_step = Some("POD_REVOKE".to_owned());
            }
            Ok(())
        })
    }

    fn rewrap_org_kek<'a>(
        &'a self,
        _record: &'a DurableHandoverRecord,
    ) -> BoxFuture<'a, Result<(), PartnerError>> {
        Box::pin(async move {
            *self
                .kek_calls
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))? += 1;
            if let Some(ref mut rec) = *self
                .state
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))?
            {
                rec.kek_rewrapped = true;
            }
            if let Some(ref mut ev) = *self
                .evidence
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))?
            {
                ev.last_confirmed_step = Some("KEK_REWRAP".to_owned());
            }
            Ok(())
        })
    }

    fn complete_handover<'a>(
        &'a self,
        _handover_id: &'a str,
        direct_axlic_id: &'a str,
        signed_envelope_jcs: &'a str,
    ) -> BoxFuture<'a, Result<(), PartnerError>> {
        Box::pin(async move {
            *self
                .complete_calls
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))? += 1;
            if let Some(ref mut rec) = *self
                .state
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))?
            {
                rec.direct_axlic_id = Some(direct_axlic_id.to_owned());
                rec.status = "COMPLETED".to_owned();
            }
            if let Some(ref mut ev) = *self
                .evidence
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))?
            {
                ev.direct_axlic_jcs = Some(signed_envelope_jcs.to_owned());
                ev.last_confirmed_step = Some("DIRECT_AXLIC_ISSUE".to_owned());
            }
            Ok(())
        })
    }

    fn read_handover_evidence<'a>(
        &'a self,
        _record: &'a DurableHandoverRecord,
    ) -> BoxFuture<'a, Result<Option<HandoverGraceEvidence>, PartnerError>> {
        Box::pin(async move {
            *self
                .evidence_calls
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))? += 1;
            Ok(self
                .evidence
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))?
                .clone())
        })
    }
}

/// Legacy v1 adapter that intentionally does NOT override `read_handover_evidence`.
struct LegacyV1HandoverRepo {
    state: Mutex<Option<DurableHandoverRecord>>,
    pod_calls: Mutex<u32>,
    kek_calls: Mutex<u32>,
    complete_calls: Mutex<u32>,
}

impl LegacyV1HandoverRepo {
    fn new(existing: Option<DurableHandoverRecord>) -> Self {
        Self {
            state: Mutex::new(existing),
            pod_calls: Mutex::new(0),
            kek_calls: Mutex::new(0),
            complete_calls: Mutex::new(0),
        }
    }
}

impl PartnerHandoverRepository for LegacyV1HandoverRepo {
    fn initiate_cp_handover<'a>(
        &'a self,
        req: &'a HandoverRequest,
    ) -> BoxFuture<'a, Result<DurableHandoverRecord, PartnerError>> {
        Box::pin(async move {
            let mut st = self
                .state
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))?;
            if let Some(existing) = st.as_ref() {
                return Ok(existing.clone());
            }
            let rec = DurableHandoverRecord {
                handover_id: "hnd_01J9Z8K4M2N6P8Q0R2S4T6V8W1".to_owned(),
                org_id: req.org_id.clone(),
                tenant_account_id: "acc_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                partner_firm_id: "prt_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                revoked_grant_id: "grt_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
                old_engagement_epoch: 1,
                new_engagement_epoch: 2,
                mchd_revoke_task_id: "tsk_01J9Z8K4M2N6P8Q0R2S4T6V8W1".to_owned(),
                mchd_task_status: "MCHD_REVOKE_PENDING".to_owned(),
                pod_revoked: false,
                kek_rewrapped: false,
                direct_axlic_id: None,
                status: "INITIATED".to_owned(),
            };
            *st = Some(rec.clone());
            Ok(rec)
        })
    }

    fn execute_pod_cutover<'a>(
        &'a self,
        _record: &'a DurableHandoverRecord,
    ) -> BoxFuture<'a, Result<(), PartnerError>> {
        Box::pin(async move {
            *self
                .pod_calls
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))? += 1;
            if let Some(ref mut rec) = *self
                .state
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))?
            {
                rec.pod_revoked = true;
            }
            Ok(())
        })
    }

    fn rewrap_org_kek<'a>(
        &'a self,
        _record: &'a DurableHandoverRecord,
    ) -> BoxFuture<'a, Result<(), PartnerError>> {
        Box::pin(async move {
            *self
                .kek_calls
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))? += 1;
            if let Some(ref mut rec) = *self
                .state
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))?
            {
                rec.kek_rewrapped = true;
            }
            Ok(())
        })
    }

    fn complete_handover<'a>(
        &'a self,
        _handover_id: &'a str,
        _direct_axlic_id: &'a str,
        _signed_envelope_jcs: &'a str,
    ) -> BoxFuture<'a, Result<(), PartnerError>> {
        Box::pin(async move {
            *self
                .complete_calls
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))? += 1;
            Ok(())
        })
    }
}

struct TestSnapshotProvider {
    snapshot: TarifflerSignedSnapshotV1,
    calls: Mutex<u32>,
}

impl HandoverTarifflerSnapshotProvider for TestSnapshotProvider {
    fn snapshot_for_handover<'a>(
        &'a self,
        _record: &'a DurableHandoverRecord,
    ) -> BoxFuture<'a, Result<TarifflerSignedSnapshotV1, PartnerError>> {
        Box::pin(async move {
            *self
                .calls
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))? += 1;
            Ok(self.snapshot.clone())
        })
    }
}

fn make_test_issuer_and_snapshot()
-> Result<(Arc<AxlicIssuerService>, Arc<TestSnapshotProvider>), String> {
    let issuer_sk = SigningKey::from_bytes(&[0x55u8; 32]);
    let trf_sk = SigningKey::from_bytes(&[0x44u8; 32]);
    let mut trf_ring = TrustedKeyRing::empty();
    trf_ring.insert("trf-test-2026", trf_sk.verifying_key());
    let issuer = Arc::new(AxlicIssuerService::new(
        "axioma-lic-ed25519-2026-q4",
        issuer_sk,
        trf_ring,
    ));

    let snapshot = AxlicIssuerService::sign_tariffler_snapshot(
        "trf-test-2026",
        &trf_sk,
        TarifflerSnapshotPayloadV1 {
            schema: "entitlement.snapshot.v1".to_owned(),
            product_code: None,
            edition: None,
            account_id: "acc_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            assignment_revision_id: "trf_rev_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            policy_epoch: 1,
            funding_mode: FundingMode::SelfPay,
            active_slots: BTreeSet::from(["app:accounting".to_owned()]),
            slot_paid_through: Some(BTreeMap::from([(
                "app:accounting".to_owned(),
                "2027-12".to_owned(),
            )])),
            airgap_local_ai_ed25519_pub: None,
            quotas: PlaneCQuotasV1 {
                max_active_orgs: Some(1),
                max_concurrent_seats: Some(25),
                max_active_venues: None,
                max_storage_bytes: "1073741824".to_owned(),
                monthly_ai_credits_minor: "100000".to_owned(),
                extra_quotas: BTreeMap::new(),
            },
            scope_key: None,
            scope_attrs: None,
        },
    )
    .map_err(|e| e.to_string())?;
    Ok((
        issuer,
        Arc::new(TestSnapshotProvider {
            snapshot,
            calls: Mutex::new(0),
        }),
    ))
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OldReaderHandoverResult {
    handover_id: String,
    org_id: String,
    partner_firm_id: String,
    new_engagement_epoch: i64,
    mchd_revoke_task_id: String,
    mchd_task_status: String,
    direct_axlic_id: String,
    direct_axlic_mode: String,
    grace_until_secs: i64,
    pod_revoked: bool,
    kek_rewrapped: bool,
    status: String,
}

#[tokio::test]
async fn handover_nonblocking_owner_eio_and_idempotent_replay() -> Result<(), String> {
    let repo = Arc::new(SimulatedHandoverRepo::new(Z101_PAID_THROUGH_SECS));
    let (issuer, snap_provider) = make_test_issuer_and_snapshot()?;
    let saga = ClientHandoverSaga::new(
        Arc::clone(&repo),
        Arc::clone(&issuer),
        Arc::clone(&snap_provider),
    );

    // Non-EIO or non-owner rejected
    let rejected = saga
        .execute(&HandoverRequest {
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            actor_id: "usr_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            is_verified_eio: false,
            is_owner_or_ceo: true,
            idempotency_key: "hnd-key-1".to_owned(),
            now_secs: Z101_START_SECS,
        })
        .await;
    assert!(matches!(rejected, Err(PartnerError::HandoverRejected(_))));

    // Z101: Owner + verified EIO succeeds at 1796600000 -> grace end 1797809600 (14d), E34 paid boundary 1799192000 (30d).
    let res1 = saga
        .execute(&HandoverRequest {
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            actor_id: "usr_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            is_verified_eio: true,
            is_owner_or_ceo: true,
            idempotency_key: "hnd-key-1".to_owned(),
            now_secs: Z101_START_SECS,
        })
        .await
        .map_err(|e| e.to_string())?;

    assert_eq!(res1.new_engagement_epoch, 2);
    assert_eq!(res1.mchd_task_status, "MCHD_REVOKE_PENDING");
    assert_eq!(res1.direct_axlic_mode, "GRACE_FULL");
    assert_eq!(res1.grace_until_secs, Z101_GRACE_UNTIL_SECS);
    assert!(res1.pod_revoked);
    assert!(res1.kek_rewrapped);
    assert!(*repo.agt_grants_revoked.lock().map_err(|e| e.to_string())?);
    assert!(
        *repo
            .inflight_tokens_invalidated
            .lock()
            .map_err(|e| e.to_string())?
    );
    assert_eq!(*snap_provider.calls.lock().map_err(|e| e.to_string())?, 1);
    assert_eq!(*repo.complete_calls.lock().map_err(|e| e.to_string())?, 1);
    assert_eq!(*repo.pod_calls.lock().map_err(|e| e.to_string())?, 1);
    assert_eq!(*repo.kek_calls.lock().map_err(|e| e.to_string())?, 1);

    // Verify stored .axlic cryptographically and confirm expiresAt, issuedAt, and E34 paid horizon.
    let ev1 = repo
        .evidence
        .lock()
        .map_err(|e| e.to_string())?
        .clone()
        .ok_or_else(|| "missing evidence".to_owned())?;
    assert_eq!(ev1.grace_until_secs, Some(Z101_GRACE_UNTIL_SECS));
    assert_eq!(ev1.paid_through_secs, Some(Z101_PAID_THROUGH_SECS));
    let stored_jcs = ev1
        .direct_axlic_jcs
        .clone()
        .ok_or_else(|| "missing direct_axlic_jcs".to_owned())?;
    let mut ring = TrustedKeyRing::empty();
    ring.insert(issuer.issuer_key_id(), issuer.issuer_verifying_key());
    let verified = parse_and_verify_axlic(&stored_jcs, &ring, None).map_err(|e| e.detail)?;
    assert_eq!(verified.envelope.payload.envelope_id, res1.direct_axlic_id);
    assert_eq!(
        parse_iso_utc_epoch_secs(&verified.envelope.payload.issued_at).map_err(|e| e.detail)?,
        Z101_START_SECS
    );
    let doc_expires_secs = parse_iso_utc_epoch_secs(
        verified
            .envelope
            .payload
            .plane_a_instance
            .expires_at
            .as_deref()
            .ok_or_else(|| "missing expiresAt".to_owned())?,
    )
    .map_err(|e| e.detail)?;
    assert_eq!(doc_expires_secs, Z101_GRACE_UNTIL_SECS);
    assert_eq!(
        verified
            .envelope
            .payload
            .plane_c_tariffler
            .slot_paid_through
            .as_ref()
            .and_then(|m| m.get("app:accounting"))
            .map(String::as_str),
        Some("2027-12")
    );

    // Z101 replay +1 day (1796686400): erroneous recalc would be 1797896000; must stay 1797809600
    // with same direct_axlic_id, zero new issuer calls, and untouched E34 paid boundary.
    let res2 = saga
        .execute(&HandoverRequest {
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            actor_id: "usr_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            is_verified_eio: true,
            is_owner_or_ceo: true,
            idempotency_key: "hnd-key-1".to_owned(),
            now_secs: Z101_RETRY_PLUS_1D_SECS,
        })
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(res2.direct_axlic_id, res1.direct_axlic_id);
    assert_eq!(res2.new_engagement_epoch, 2);
    assert_eq!(res2.grace_until_secs, Z101_GRACE_UNTIL_SECS);
    assert_ne!(res2.grace_until_secs, Z101_WRONG_GRACE_UNTIL_SECS);
    assert_eq!(res2, res1);
    assert_eq!(*snap_provider.calls.lock().map_err(|e| e.to_string())?, 1);
    assert_eq!(*repo.complete_calls.lock().map_err(|e| e.to_string())?, 1);
    assert_eq!(*repo.pod_calls.lock().map_err(|e| e.to_string())?, 1);
    assert_eq!(*repo.kek_calls.lock().map_err(|e| e.to_string())?, 1);

    // Z101 replay AFTER grace expiry (1797896000): still returns 1797809600, same license, 0 new calls.
    let res3 = saga
        .execute(&HandoverRequest {
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            actor_id: "usr_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            is_verified_eio: true,
            is_owner_or_ceo: true,
            idempotency_key: "hnd-key-1".to_owned(),
            now_secs: Z101_WRONG_GRACE_UNTIL_SECS,
        })
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(res3, res1);
    assert_eq!(*snap_provider.calls.lock().map_err(|e| e.to_string())?, 1);
    assert_eq!(*repo.complete_calls.lock().map_err(|e| e.to_string())?, 1);
    assert_eq!(*repo.evidence_calls.lock().map_err(|e| e.to_string())?, 3);

    // E34 paid boundary (30d = 1799192000) was never shifted or shortened.
    let ev_after = repo
        .evidence
        .lock()
        .map_err(|e| e.to_string())?
        .clone()
        .ok_or_else(|| "missing evidence after replay".to_owned())?;
    assert_eq!(ev_after.paid_through_secs, Some(Z101_PAID_THROUGH_SECS));
    assert_eq!(ev_after.grace_until_secs, Some(Z101_GRACE_UNTIL_SECS));
    assert_eq!(
        ev_after.direct_axlic_jcs.as_deref(),
        Some(stored_jcs.as_str())
    );
    Ok(())
}

#[tokio::test]
async fn handover_evidence_conflicts_and_legacy_v1_fail_closed() -> Result<(), String> {
    assert_eq!(HANDOVER_CONTRACT_VERSION_V1, "partner.handover.v1");
    assert_eq!(HANDOVER_CONTRACT_VERSION_V2, "partner.handover.v2");

    // 1. Legacy v1 adapter on initial handover: cutover & rewrap run, issuance held without fabricating date.
    let legacy_repo = Arc::new(LegacyV1HandoverRepo::new(None));
    let (issuer, snap_provider) = make_test_issuer_and_snapshot()?;
    let legacy_saga = ClientHandoverSaga::new(
        Arc::clone(&legacy_repo),
        Arc::clone(&issuer),
        Arc::clone(&snap_provider),
    );
    let err = legacy_saga
        .execute(&HandoverRequest {
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            actor_id: "usr_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            is_verified_eio: true,
            is_owner_or_ceo: true,
            idempotency_key: "hnd-legacy-init".to_owned(),
            now_secs: Z101_START_SECS,
        })
        .await
        .err()
        .ok_or_else(|| "expected fail-closed error for legacy v1 repo".to_owned())?;
    assert!(matches!(err, PartnerError::StaleEngagementConflict(_)));
    let msg = err.to_string();
    assert!(msg.contains("Проверить срок"), "unexpected error: {msg}");
    assert!(
        msg.contains("last_confirmed_step=KEK_REWRAP"),
        "unexpected error: {msg}"
    );
    assert_eq!(*legacy_repo.pod_calls.lock().map_err(|e| e.to_string())?, 1);
    assert_eq!(*legacy_repo.kek_calls.lock().map_err(|e| e.to_string())?, 1);
    assert_eq!(
        *legacy_repo
            .complete_calls
            .lock()
            .map_err(|e| e.to_string())?,
        0
    );
    assert_eq!(*snap_provider.calls.lock().map_err(|e| e.to_string())?, 0);

    // 2. Seed a valid completed handover in SimulatedHandoverRepo to test replay conflicts.
    let repo = Arc::new(SimulatedHandoverRepo::new(Z101_PAID_THROUGH_SECS));
    let (issuer2, snap_provider2) = make_test_issuer_and_snapshot()?;
    let saga = ClientHandoverSaga::new(
        Arc::clone(&repo),
        Arc::clone(&issuer2),
        Arc::clone(&snap_provider2),
    );
    let ok_res = saga
        .execute(&HandoverRequest {
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            actor_id: "usr_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            is_verified_eio: true,
            is_owner_or_ceo: true,
            idempotency_key: "hnd-key-conflict".to_owned(),
            now_secs: Z101_START_SECS,
        })
        .await
        .map_err(|e| e.to_string())?;
    let completed_rec = repo
        .state
        .lock()
        .map_err(|e| e.to_string())?
        .clone()
        .ok_or_else(|| "missing record".to_owned())?;
    let good_ev = repo
        .evidence
        .lock()
        .map_err(|e| e.to_string())?
        .clone()
        .ok_or_else(|| "missing evidence".to_owned())?;

    // 2a. Legacy v1 adapter replaying an already-issued record (no evidence) must fail closed.
    let legacy_replay = Arc::new(LegacyV1HandoverRepo::new(Some(completed_rec.clone())));
    let legacy_replay_saga = ClientHandoverSaga::new(
        Arc::clone(&legacy_replay),
        Arc::clone(&issuer2),
        Arc::clone(&snap_provider2),
    );
    let err = legacy_replay_saga
        .execute(&HandoverRequest {
            org_id: completed_rec.org_id.clone(),
            actor_id: "usr_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            is_verified_eio: true,
            is_owner_or_ceo: true,
            idempotency_key: "hnd-key-conflict".to_owned(),
            now_secs: Z101_RETRY_PLUS_1D_SECS,
        })
        .await
        .err()
        .ok_or_else(|| "expected fail-closed error for legacy replay".to_owned())?;
    assert!(matches!(err, PartnerError::StaleEngagementConflict(_)));
    assert!(err.to_string().contains("Проверить срок"));
    assert_eq!(*snap_provider2.calls.lock().map_err(|e| e.to_string())?, 1);

    // 2b. Missing grace_until_secs on replay.
    *repo.evidence.lock().map_err(|e| e.to_string())? = Some(HandoverGraceEvidence {
        grace_until_secs: None,
        ..good_ev.clone()
    });
    let err = saga
        .execute(&HandoverRequest {
            org_id: completed_rec.org_id.clone(),
            actor_id: "usr_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            is_verified_eio: true,
            is_owner_or_ceo: true,
            idempotency_key: "hnd-key-conflict".to_owned(),
            now_secs: Z101_RETRY_PLUS_1D_SECS,
        })
        .await
        .err()
        .ok_or_else(|| "expected missing grace_until_secs error".to_owned())?;
    assert!(matches!(err, PartnerError::StaleEngagementConflict(_)));
    assert!(err.to_string().contains("Проверить срок"));

    // 2c. Missing direct_axlic_jcs on replay.
    *repo.evidence.lock().map_err(|e| e.to_string())? = Some(HandoverGraceEvidence {
        direct_axlic_jcs: None,
        ..good_ev.clone()
    });
    let err = saga
        .execute(&HandoverRequest {
            org_id: completed_rec.org_id.clone(),
            actor_id: "usr_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            is_verified_eio: true,
            is_owner_or_ceo: true,
            idempotency_key: "hnd-key-conflict".to_owned(),
            now_secs: Z101_RETRY_PLUS_1D_SECS,
        })
        .await
        .err()
        .ok_or_else(|| "expected missing direct_axlic_jcs error".to_owned())?;
    assert!(matches!(err, PartnerError::StaleEngagementConflict(_)));
    assert!(err.to_string().contains("DIRECT_AXLIC_ISSUE"));

    // 2d. Mismatched grace boundary (basis shifted +1d vs persisted .axlic).
    *repo.evidence.lock().map_err(|e| e.to_string())? = Some(HandoverGraceEvidence {
        grace_until_secs: Some(Z101_WRONG_GRACE_UNTIL_SECS),
        ..good_ev.clone()
    });
    let err = saga
        .execute(&HandoverRequest {
            org_id: completed_rec.org_id.clone(),
            actor_id: "usr_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            is_verified_eio: true,
            is_owner_or_ceo: true,
            idempotency_key: "hnd-key-conflict".to_owned(),
            now_secs: Z101_RETRY_PLUS_1D_SECS,
        })
        .await
        .err()
        .ok_or_else(|| "expected mismatch error".to_owned())?;
    assert!(matches!(err, PartnerError::StaleEngagementConflict(_)));
    assert!(err.to_string().contains("1797896000"));
    assert!(err.to_string().contains("1797809600"));
    assert!(err.to_string().contains(&ok_res.direct_axlic_id));

    // 2e. Tampered direct_axlic_jcs signature.
    let tampered = good_ev
        .direct_axlic_jcs
        .as_deref()
        .ok_or_else(|| "missing jcs".to_owned())?
        .replace("stable", "beta");
    *repo.evidence.lock().map_err(|e| e.to_string())? = Some(HandoverGraceEvidence {
        direct_axlic_jcs: Some(tampered),
        ..good_ev.clone()
    });
    let err = saga
        .execute(&HandoverRequest {
            org_id: completed_rec.org_id.clone(),
            actor_id: "usr_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            is_verified_eio: true,
            is_owner_or_ceo: true,
            idempotency_key: "hnd-key-conflict".to_owned(),
            now_secs: Z101_RETRY_PLUS_1D_SECS,
        })
        .await
        .err()
        .ok_or_else(|| "expected tamper error".to_owned())?;
    assert!(matches!(err, PartnerError::StaleEngagementConflict(_)));

    // 2f. Partial inconsistent state: direct_axlic_jcs present while direct_axlic_id is None.
    let mut partial_rec = completed_rec.clone();
    partial_rec.direct_axlic_id = None;
    partial_rec.status = "INITIATED".to_owned();
    *repo.state.lock().map_err(|e| e.to_string())? = Some(partial_rec);
    *repo.evidence.lock().map_err(|e| e.to_string())? = Some(good_ev.clone());
    let err = saga
        .execute(&HandoverRequest {
            org_id: completed_rec.org_id.clone(),
            actor_id: "usr_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            is_verified_eio: true,
            is_owner_or_ceo: true,
            idempotency_key: "hnd-key-conflict".to_owned(),
            now_secs: Z101_RETRY_PLUS_1D_SECS,
        })
        .await
        .err()
        .ok_or_else(|| "expected partial state error".to_owned())?;
    assert!(matches!(err, PartnerError::StaleEngagementConflict(_)));

    // No extra issuer or complete_handover calls happened across all conflict cases.
    assert_eq!(*snap_provider2.calls.lock().map_err(|e| e.to_string())?, 1);
    assert_eq!(*repo.complete_calls.lock().map_err(|e| e.to_string())?, 1);

    // 3. Old reader wire compatibility: HandoverResult and legacy DurableHandoverRecord JSON round-trip.
    let json_res = serde_json::to_string(&ok_res).map_err(|e| e.to_string())?;
    let old_reader: OldReaderHandoverResult =
        serde_json::from_str(&json_res).map_err(|e| e.to_string())?;
    assert_eq!(old_reader.grace_until_secs, Z101_GRACE_UNTIL_SECS);
    assert_eq!(old_reader.direct_axlic_id, ok_res.direct_axlic_id);
    let roundtrip_res: HandoverResult =
        serde_json::from_str(&json_res).map_err(|e| e.to_string())?;
    assert_eq!(roundtrip_res, ok_res);

    let legacy_rec_json = serde_json::to_string(&completed_rec).map_err(|e| e.to_string())?;
    let parsed_rec: DurableHandoverRecord =
        serde_json::from_str(&legacy_rec_json).map_err(|e| e.to_string())?;
    assert_eq!(parsed_rec, completed_rec);
    Ok(())
}

#[test]
fn oklch_compiler_blocks_red_storno_hue_and_enforces_wcag_aa() -> Result<(), String> {
    let compiled = OklchBrandCompiler::compile_from_hex(
        "prt_01J9Z8K4M2N6P8Q0R2S4T6V8W0",
        "Crimson Accounting",
        "#E60000",
    )
    .map_err(|e| e.to_string())?;

    assert!(compiled.hue_adapted_for_red_storno_safety);
    assert!(
        !(RED_STORNO_HUE_MIN_DEG..=RED_STORNO_HUE_MAX_DEG).contains(&compiled.light_accent.h),
        "adapted hue {} must be outside [15, 42]",
        compiled.light_accent.h
    );
    assert!(
        compiled.delta_e_ok_vs_red_storno >= MIN_DELTA_E_OK,
        "ΔE_OK {} < 0.12",
        compiled.delta_e_ok_vs_red_storno
    );

    let light_surface = aifina_partners::oklch_brand_compiler::OklchColor {
        l: 0.985,
        c: 0.005,
        h: compiled.light_accent.h,
    };
    assert!(compiled.light_accent.contrast_ratio(light_surface) >= WCAG_AA_MIN_CONTRAST);

    let parsed: Value =
        serde_json::from_str(&compiled.dtcg_brand_tokens_jcs).map_err(|e| e.to_string())?;
    assert_eq!(
        parsed["ax"]["color"]["accounting"]["red_storno"]["$value"]["css"],
        "oklch(0.5500 0.2200 27.00)"
    );
    assert_eq!(
        parsed["ax"]["color"]["status"]["danger"]["$value"]["css"],
        "oklch(0.5500 0.2200 27.00)"
    );
    Ok(())
}
