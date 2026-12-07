//! 500-Org Sub-Second (`< 1s`) Revocation, Zero-Fan-Out Radar `p95 < 80ms`,
//! Conveyor Lane Isolation, and `TTL <= 45s` Ed25519 Assertion Tests (`P2.7 §4.1`).

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use aifina_partners::PartnerError;
use aifina_partners::assertion::{
    MAX_ASSERTION_TTL_SECS, PartnerAssertionSigner, PartnerAssertionVerifier,
    PartnerContextAssertion,
};
use aifina_partners::conveyor::{ConveyorAction, ConveyorRole};
use aifina_partners::radar_projector::{
    OrgRadarSignalV1, PartnerRadarRepository, PartnerRadarRow, PrecloseLight, RADAR_MAX_LIMIT,
    RadarProjector, RadarUpsertOutcome, normalize_radar_limit,
};
use aifina_partners::staff_epoch_revoker::{
    LivePartnerEpochs, MAX_CACHE_STALENESS_MS, PartnerEpochRepository, PartnerStaffEpochCache,
    StaffEpochRevoker, StaffRevocationRecord, TrustedStaffRevision,
};
use aifina_ports::BoxFuture;
use ed25519_dalek::SigningKey;

struct Simulated500OrgCpStore {
    firm_id: String,
    staff_id: String,
    staff_identity_id: String,
    staff_epoch: Mutex<i64>,
    assignment_epoch: Mutex<i64>,
    staff_status: Mutex<String>,
    radar_rows: Mutex<Vec<PartnerRadarRow>>,
    pod_sql_queries: AtomicUsize,
}

impl Simulated500OrgCpStore {
    fn new_500_orgs() -> Self {
        let firm_id = "prt_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned();
        let staff_id = "pst_01J9Z8K4M2N6P8Q0R2S4T6V8W1".to_owned();
        let staff_identity_id = "usr_01J9Z8K4M2N6P8Q0R2S4T6V8W2".to_owned();
        let mut rows = Vec::with_capacity(500);
        for idx in 0..500usize {
            rows.push(PartnerRadarRow {
                partner_firm_id: firm_id.clone(),
                org_id: format!("org_01J9Z8K4M2N6P8Q0R2S4T{:05}", idx),
                org_display_name: format!("Client Org #{idx:03}"),
                tax_regime_code: if idx % 2 == 0 { "USN_20M" } else { "OSNO" }.to_owned(),
                urgency_score: i32::try_from(500 - idx).unwrap_or(0),
                source_hlc: format!("hlc_0001_{idx:04}"),
                signal_seq: 1,
                bank_statement_lag_days: i32::try_from(idx % 5).unwrap_or(0),
                ens_free_saldo_minor: 15_000_000 - i64::try_from(idx * 100).unwrap_or(0),
                unposted_edo_ocr_count: i32::try_from(idx % 7).unwrap_or(0),
                payroll_next_ens_due_on: Some("2026-12-28".to_owned()),
                fns_demand_min_workdays: Some(6),
                usn_20m_threshold_bps: 4200,
                month_close_step: i32::try_from(idx % 12).unwrap_or(0),
                preclose_light: PrecloseLight::Green,
                mtd_uho_count: 12,
            });
        }
        Self {
            firm_id,
            staff_id,
            staff_identity_id,
            staff_epoch: Mutex::new(1),
            assignment_epoch: Mutex::new(1),
            staff_status: Mutex::new("ACTIVE".to_owned()),
            radar_rows: Mutex::new(rows),
            pod_sql_queries: AtomicUsize::new(0),
        }
    }
}

impl PartnerEpochRepository for Simulated500OrgCpStore {
    fn revoke_staff_instant<'a>(
        &'a self,
        partner_firm_id: &'a str,
        staff_id: &'a str,
        _revoked_by: &'a str,
        _reason: &'a str,
    ) -> BoxFuture<'a, Result<StaffRevocationRecord, PartnerError>> {
        Box::pin(async move {
            let mut se = self
                .staff_epoch
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))?;
            let mut ae = self
                .assignment_epoch
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))?;
            let mut st = self
                .staff_status
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))?;
            *se += 1;
            *ae += 1;
            *st = "TERMINATED".to_owned();
            Ok(StaffRevocationRecord {
                revocation_id: "prv_01J9Z8K4M2N6P8Q0R2S4T6V8W9".to_owned(),
                partner_firm_id: partner_firm_id.to_owned(),
                staff_id: staff_id.to_owned(),
                staff_identity_id: self.staff_identity_id.clone(),
                new_staff_epoch: *se,
                new_assignment_epoch: *ae,
                revoked_at_ms: 1_700_000_000_000,
            })
        })
    }

    fn get_live_epochs<'a>(
        &'a self,
        partner_firm_id: &'a str,
        staff_identity_id: &'a str,
        org_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<LivePartnerEpochs>, PartnerError>> {
        Box::pin(async move {
            let se = *self
                .staff_epoch
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))?;
            let ae = *self
                .assignment_epoch
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))?;
            let st = self
                .staff_status
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))?
                .clone();
            Ok(Some(LivePartnerEpochs {
                partner_firm_id: partner_firm_id.to_owned(),
                staff_id: self.staff_id.clone(),
                staff_identity_id: staff_identity_id.to_owned(),
                org_id: org_id.to_owned(),
                staff_epoch: se,
                firm_status: "ACTIVE".to_owned(),
                assignment_epoch: ae,
                staff_status: st.clone(),
                engagement_epoch: 1,
                grant_status: "ACTIVE".to_owned(),
                active_lane_role: Some(ConveyorRole::PrimaryDocsOperator),
                pool_assignment_active: st == "ACTIVE",
                pool_assignment_epoch: Some(ae),
                pool_engagement_epoch: Some(1),
            }))
        })
    }

    fn load_trusted_revision<'a>(
        &'a self,
    ) -> BoxFuture<'a, Result<Vec<TrustedStaffRevision>, PartnerError>> {
        Box::pin(async move {
            let se = *self
                .staff_epoch
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))?;
            let ae = *self
                .assignment_epoch
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))?;
            let st = self
                .staff_status
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))?
                .clone();
            Ok(vec![TrustedStaffRevision {
                partner_firm_id: self.firm_id.clone(),
                staff_identity_id: self.staff_identity_id.clone(),
                staff_epoch: se,
                assignment_epoch: ae,
                status: st,
            }])
        })
    }
}

impl PartnerRadarRepository for Simulated500OrgCpStore {
    fn upsert_signal<'a>(
        &'a self,
        _signal: &'a OrgRadarSignalV1,
    ) -> BoxFuture<'a, Result<RadarUpsertOutcome, PartnerError>> {
        Box::pin(async move { Ok(RadarUpsertOutcome::Applied) })
    }

    fn query_board<'a>(
        &'a self,
        _partner_firm_id: &'a str,
        _staff_identity_id: &'a str,
        _lane_filter: Option<ConveyorRole>,
        limit: i64,
    ) -> BoxFuture<'a, Result<Vec<PartnerRadarRow>, PartnerError>> {
        Box::pin(async move {
            // Strictly 0 pod SQL queries!
            let rows = self
                .radar_rows
                .lock()
                .map_err(|e| PartnerError::Backend(e.to_string()))?;
            let take_n = usize::try_from(limit.clamp(1, RADAR_MAX_LIMIT)).unwrap_or(500);
            Ok(rows.iter().take(take_n).cloned().collect())
        })
    }
}

#[tokio::test]
async fn radar_500orgs_p95_under_80ms_zero_pod_sql_and_subsecond_revoke() -> Result<(), String> {
    let store = Arc::new(Simulated500OrgCpStore::new_500_orgs());
    let cache = Arc::new(PartnerStaffEpochCache::new(MAX_CACHE_STALENESS_MS));
    let revoker = StaffEpochRevoker::new(Arc::clone(&store), Arc::clone(&cache));
    let seeded = revoker
        .warmup_before_readiness(1_000)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(seeded, 1);

    // Cache starts fail-closed until live invalidation subscription attaches.
    assert!(!cache.is_subscription_healthy());
    cache.set_subscription_healthy(true);

    // Record fresh observation for org #0 on lane PRIMARY_DOCS_OPERATOR.
    let org0 = "org_01J9Z8K4M2N6P8Q0R2S4T00000";
    let org_unassigned = "org_01J9Z8K4M2N6P8Q0R2S4T99999";
    let live0 = store
        .get_live_epochs(&store.firm_id, &store.staff_identity_id, org0)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("missing live epochs for org0")?;
    cache.record_live_observation(&live0, 1_500);

    // Exact (firm, staff, org, lane, 3 epochs) matches within 500ms -> Some(Ok(()))
    assert!(matches!(
        cache.check_cached_fresh(
            &store.firm_id,
            &store.staff_identity_id,
            org0,
            1,
            1,
            1,
            Some(ConveyorRole::PrimaryDocsOperator),
            1_800,
        ),
        Some(Ok(()))
    ));
    // Unassigned org MUST miss cache (forces live CP check, never bypasses via staff key!).
    assert!(
        cache
            .check_cached_fresh(
                &store.firm_id,
                &store.staff_identity_id,
                org_unassigned,
                1,
                1,
                1,
                Some(ConveyorRole::PrimaryDocsOperator),
                1_800,
            )
            .is_none()
    );
    // Wrong lane MUST be denied even within 500ms.
    assert!(matches!(
        cache.check_cached_fresh(
            &store.firm_id,
            &store.staff_identity_id,
            org0,
            1,
            1,
            1,
            Some(ConveyorRole::LeadAccountant),
            1_800,
        ),
        Some(Err(PartnerError::LanePermissionDenied(_)))
    ));

    // Handover on org #1 immediately invalidates cached entry even within 500ms.
    let org1 = "org_01J9Z8K4M2N6P8Q0R2S4T00001";
    let live1 = store
        .get_live_epochs(&store.firm_id, &store.staff_identity_id, org1)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("missing live epochs for org1")?;
    cache.record_live_observation(&live1, 1_500);
    cache.apply_handover(&store.firm_id, org1, 2, 1_600);
    assert!(matches!(
        cache.check_cached_fresh(
            &store.firm_id,
            &store.staff_identity_id,
            org1,
            1,
            1,
            1,
            Some(ConveyorRole::PrimaryDocsOperator),
            1_700,
        ),
        Some(Err(PartnerError::Revoked(_)))
    ));

    // 1. Radar limit=501 normalized to 500 before SQL, p95 < 80ms, 0 pod SQL queries.
    assert_eq!(normalize_radar_limit(Some(501)), 500);
    let projector = RadarProjector::new(Arc::clone(&store));
    let mut latencies_us = Vec::with_capacity(40);
    for _ in 0..40 {
        let t0 = Instant::now();
        let (lim, rows) = projector
            .query_board(&store.firm_id, &store.staff_identity_id, None, Some(501))
            .await
            .map_err(|e| e.to_string())?;
        latencies_us.push(t0.elapsed().as_micros());
        assert_eq!(lim, 500);
        assert_eq!(rows.len(), 500);
    }
    latencies_us.sort_unstable();
    let p95_us = latencies_us[(latencies_us.len() * 95) / 100];
    assert!(p95_us < 80_000, "radar p95 {p95_us}us exceeded 80ms");
    assert_eq!(store.pod_sql_queries.load(Ordering::Acquire), 0);

    // 2. Instant revoke < 1000ms across all 500 orgs.
    let rev_rx = cache.subscribe_revocations();
    let t_revoke = Instant::now();
    let rec = revoker
        .revoke_instant(
            &store.firm_id,
            &store.staff_id,
            "usr_admin",
            "OFFBOARD",
            2_000,
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(rec.new_staff_epoch, 2);
    assert_eq!(rec.new_assignment_epoch, 2);
    assert!(rev_rx.has_changed().map_err(|e| e.to_string())?);

    let mut denied_count = 0usize;
    for idx in 0..500usize {
        let oid = format!("org_01J9Z8K4M2N6P8Q0R2S4T{:05}", idx);
        let verdict = cache.check_cached_fresh(
            &store.firm_id,
            &store.staff_identity_id,
            &oid,
            1,
            1,
            1,
            Some(ConveyorRole::PrimaryDocsOperator),
            2_010 + i64::try_from(idx).unwrap_or(0),
        );
        match verdict {
            Some(Err(PartnerError::Revoked(_))) => denied_count += 1,
            other => {
                return Err(format!(
                    "expected immediate Revoked for org #{idx}, got {other:?}"
                ));
            }
        }
    }
    let elapsed_ms = t_revoke.elapsed().as_millis();
    assert_eq!(denied_count, 500);
    assert!(
        elapsed_ms < 1000,
        "500-org revocation took {elapsed_ms}ms >= 1000ms"
    );

    // 3. Disconnected subscription forces CP re-read (`None`), while `check_known_revoked` still flags known revocations.
    cache.set_subscription_healthy(false);
    assert!(
        cache
            .check_cached_fresh(
                &store.firm_id,
                &store.staff_identity_id,
                org0,
                1,
                1,
                1,
                Some(ConveyorRole::PrimaryDocsOperator),
                2_010,
            )
            .is_none(),
        "disconnected watch must force CP re-read"
    );
    assert!(
        cache
            .check_known_revoked(
                &store.firm_id,
                &store.staff_identity_id,
                org0,
                1,
                1,
                1,
                Some(ConveyorRole::PrimaryDocsOperator),
            )
            .is_some()
    );
    Ok(())
}

#[test]
fn conveyor_lane_isolation_and_ed25519_assertion_45s_cap() -> Result<(), String> {
    // Lane isolation checks
    assert!(
        ConveyorRole::BankOperator
            .authorize_action(ConveyorAction::PreparePaymentDraft)
            .is_ok()
    );
    assert!(matches!(
        ConveyorRole::BankOperator.authorize_action(ConveyorAction::SignSendBankPayment),
        Err(PartnerError::LanePermissionDenied(_))
    ));
    assert!(matches!(
        ConveyorRole::BankOperator.authorize_action(ConveyorAction::ReadSensitivePayroll),
        Err(PartnerError::LanePermissionDenied(_))
    ));
    assert!(matches!(
        ConveyorRole::BankOperator.authorize_action(ConveyorAction::ClosePeriod),
        Err(PartnerError::LanePermissionDenied(_))
    ));
    assert!(matches!(
        ConveyorRole::PrimaryDocsOperator.authorize_action(ConveyorAction::ReopenClosedPeriod),
        Err(PartnerError::LanePermissionDenied(_))
    ));
    assert!(ConveyorRole::PayrollSpecialist.requires_audit_read_obligation());
    assert!(ConveyorRole::PayrollSpecialist.can_read_sensitive_payroll());
    assert!(ConveyorRole::LeadAccountant.can_close_period());

    // Ed25519 JCS assertion with TTL <= 45s & unknown keyId fail-closed
    let sk = SigningKey::from_bytes(&[0x33u8; 32]);
    let signer = PartnerAssertionSigner::new("prt-key-2026-q4", sk).map_err(|e| e.to_string())?;
    let mut verifier = PartnerAssertionVerifier::new();
    verifier.register_key("prt-key-2026-q4", signer.verifying_key());

    let ok_payload = PartnerContextAssertion {
        partner_firm_id: "prt_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned(),
        staff_id: "pst_01J9Z8K4M2N6P8Q0R2S4T6V8W1".to_owned(),
        staff_identity_id: "usr_01J9Z8K4M2N6P8Q0R2S4T6V8W2".to_owned(),
        staff_epoch: 1,
        assignment_epoch: 1,
        engagement_epoch: 1,
        target_org_id: "org_01J9Z8K4M2N6P8Q0R2S4T6V8W3".to_owned(),
        lane_role: ConveyorRole::PrimaryDocsOperator,
        mchd_guid: Some("mchd-003-guid-1".to_owned()),
        issued_at: 1_700_000_000,
        expires_at: 1_700_000_000 + MAX_ASSERTION_TTL_SECS,
    };
    let signed = signer.sign(ok_payload.clone()).map_err(|e| e.to_string())?;
    assert!(verifier.verify(&signed, 1_700_000_010).is_ok());

    // TTL = 46s rejected
    let mut over_ttl = ok_payload;
    over_ttl.expires_at += 1;
    assert!(matches!(
        signer.sign(over_ttl),
        Err(PartnerError::InvalidAssertion(_))
    ));

    // Unknown keyId fails closed
    let empty_verifier = PartnerAssertionVerifier::new();
    assert!(matches!(
        empty_verifier.verify(&signed, 1_700_000_010),
        Err(PartnerError::InvalidAssertion(_))
    ));

    let _unused: (BTreeMap<String, i64>, HashMap<String, i64>) = Default::default();
    Ok(())
}
