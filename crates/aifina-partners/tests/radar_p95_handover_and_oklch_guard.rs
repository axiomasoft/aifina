//! Non-blocking 1-Click `Client Handover` Saga, Idempotent Radar Signal Projection,
//! and `DTCG 2025.10 oklch` `red_storno` Protection Tests (`P2.7 §4.3`).

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use aifina_licensing::{
    AxlicIssuerService, FundingMode, PlaneCQuotasV1, TarifflerSignedSnapshotV1,
    TarifflerSnapshotPayloadV1, TrustedKeyRing,
};
use aifina_partners::PartnerError;
use aifina_partners::client_handover::{
    ClientHandoverSaga, DurableHandoverRecord, HandoverRequest, HandoverTarifflerSnapshotProvider,
    PartnerHandoverRepository,
};
use aifina_partners::oklch_brand_compiler::{
    MIN_DELTA_E_OK, OklchBrandCompiler, RED_STORNO_HUE_MAX_DEG, RED_STORNO_HUE_MIN_DEG,
    WCAG_AA_MIN_CONTRAST,
};
use aifina_ports::BoxFuture;
use ed25519_dalek::SigningKey;
use serde_json::Value;

struct SimulatedHandoverRepo {
    state: Mutex<Option<DurableHandoverRecord>>,
    engagement_epoch: Mutex<i64>,
    agt_grants_revoked: Mutex<bool>,
    inflight_tokens_invalidated: Mutex<bool>,
}

impl SimulatedHandoverRepo {
    fn new() -> Self {
        Self {
            state: Mutex::new(None),
            engagement_epoch: Mutex::new(1),
            agt_grants_revoked: Mutex::new(false),
            inflight_tokens_invalidated: Mutex::new(false),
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
            Ok(())
        })
    }

    fn rewrap_org_kek<'a>(
        &'a self,
        _record: &'a DurableHandoverRecord,
    ) -> BoxFuture<'a, Result<(), PartnerError>> {
        Box::pin(async move {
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
        direct_axlic_id: &'a str,
        _signed_envelope_jcs: &'a str,
    ) -> BoxFuture<'a, Result<(), PartnerError>> {
        Box::pin(async move {
            if let Some(ref mut rec) = *self
                .state
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))?
            {
                rec.direct_axlic_id = Some(direct_axlic_id.to_owned());
                rec.status = "COMPLETED".to_owned();
            }
            Ok(())
        })
    }
}

struct TestSnapshotProvider {
    snapshot: TarifflerSignedSnapshotV1,
}

impl HandoverTarifflerSnapshotProvider for TestSnapshotProvider {
    fn snapshot_for_handover<'a>(
        &'a self,
        _record: &'a DurableHandoverRecord,
    ) -> BoxFuture<'a, Result<TarifflerSignedSnapshotV1, PartnerError>> {
        Box::pin(async move { Ok(self.snapshot.clone()) })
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
    Ok((issuer, Arc::new(TestSnapshotProvider { snapshot })))
}

#[tokio::test]
async fn handover_nonblocking_owner_eio_and_idempotent_replay() -> Result<(), String> {
    let repo = Arc::new(SimulatedHandoverRepo::new());
    let (issuer, snap_provider) = make_test_issuer_and_snapshot()?;
    let saga = ClientHandoverSaga::new(Arc::clone(&repo), issuer, snap_provider);

    // Non-EIO or non-owner rejected
    let rejected = saga
        .execute(&HandoverRequest {
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            actor_id: "usr_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            is_verified_eio: false,
            is_owner_or_ceo: true,
            idempotency_key: "hnd-key-1".to_owned(),
            now_secs: 1_796_600_000,
        })
        .await;
    assert!(matches!(rejected, Err(PartnerError::HandoverRejected(_))));

    // Owner + verified EIO succeeds, bumps engagement_epoch, creates MCHD_REVOKE_PENDING, issues GRACE_FULL .axlic
    let res1 = saga
        .execute(&HandoverRequest {
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            actor_id: "usr_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            is_verified_eio: true,
            is_owner_or_ceo: true,
            idempotency_key: "hnd-key-1".to_owned(),
            now_secs: 1_796_600_000,
        })
        .await
        .map_err(|e| e.to_string())?;

    assert_eq!(res1.new_engagement_epoch, 2);
    assert_eq!(res1.mchd_task_status, "MCHD_REVOKE_PENDING");
    assert_eq!(res1.direct_axlic_mode, "GRACE_FULL");
    assert!(res1.pod_revoked);
    assert!(res1.kek_rewrapped);
    assert!(*repo.agt_grants_revoked.lock().map_err(|e| e.to_string())?);
    assert!(
        *repo
            .inflight_tokens_invalidated
            .lock()
            .map_err(|e| e.to_string())?
    );

    // Idempotent replay returns exact same direct_axlic_id & engagement_epoch = 2
    let res2 = saga
        .execute(&HandoverRequest {
            org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            actor_id: "usr_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
            is_verified_eio: true,
            is_owner_or_ceo: true,
            idempotency_key: "hnd-key-1".to_owned(),
            now_secs: 1_796_600_000,
        })
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(res2.direct_axlic_id, res1.direct_axlic_id);
    assert_eq!(res2.new_engagement_epoch, 2);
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
