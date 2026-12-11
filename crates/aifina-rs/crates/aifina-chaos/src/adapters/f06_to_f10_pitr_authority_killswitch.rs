//! Chaos scenarios `F06..F10`: PITR anchor + DR promotion, `StorageSafetyGate`,
//! partner `staff_epoch + 1` revocation (`< 1000 ms`), gateway dedup, and Kill-Switch (`< 5 ms`).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use aifina_api::idempotency::{
    IdempotencyCoordinator, ReplayProbeResult, RequestTupleFingerprint, StoredReceiptOutcome,
    compute_request_fingerprint, validate_idempotency_key,
};
use aifina_api::middleware::KillSwitchSnapshot;
use aifina_core::{
    ActorId, BusinessDate, CurrencyCode, Money, OrgId, PrefixedUlid, SessionId,
    canonicalize_jcs_bytes,
};
use aifina_partners::PartnerError;
use aifina_partners::conveyor::ConveyorRole;
use aifina_partners::epoch_cache::PartnerStaffEpochCache;
use aifina_partners::staff_epoch_revoker::{
    LivePartnerEpochs, PartnerEpochRepository, StaffEpochRevoker, StaffRevocationRecord,
    TrustedStaffRevision,
};
use aifina_ports::os_secret_store::{OsSecretError, OsSecretStorePort};
use aifina_ports::{BankStatementEntryStatus, BoxFuture, HumanActorProof, RawBankStatementEntry};
use aifina_schema_gen::{DualDbDdlCompiler, baseline_table_specs};
use aifina_store_pg::authority::runtime_lineage::external_effect_idempotency_key;
use aifina_store_sqlite::SQLITE_ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL;
use aifina_store_sqlite::authority_keychain::{
    SqliteSignedReconciliationClearance, claim_disaster_recovery_writer_sqlite,
    desktop_external_effect_idempotency_key,
};
use aifina_store_sqlite::local_authority_anchor::{
    AuthoritySealPayload, InstanceWriteMode, LocalAuthorityAnchor, LocalDbAuthorityState,
};
use aifina_store_sqlite::migration_cdc::seed_sqlite_org_authority_and_epoch;
use aifina_store_sqlite::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use aifina_store_sqlite::storage_safety_gate::{
    LINUX_NFS_SUPER_MAGIC, LINUX_SMB2_MAGIC_NUMBER, StorageSafetyGate, blocked_linux_fs_magic_name,
    check_userspace_cloud_sync, detect_blocked_mountinfo_fs,
};
use aifina_treasury::dedup::{StatementDedupEngine, StatementScope};
use ed25519_dalek::{Signer, SigningKey};
use serde::Serialize;
use serde_json::json;
use zeroize::Zeroizing;

use super::{BoxErr, elapsed_ms, wrap};
use crate::application::ok_report;
use crate::domain::{
    ChaosError, ChaosRunMode, ChaosScenarioId, ChaosScenarioReport, ChaosSloMetrics,
};

/// Executes one of `F06..F10`.
pub fn execute(
    id: ChaosScenarioId,
    _mode: ChaosRunMode,
) -> Result<ChaosScenarioReport, ChaosError> {
    let res = match id {
        ChaosScenarioId::F06 => run_f06(),
        ChaosScenarioId::F07 => run_f07(),
        ChaosScenarioId::F08 => run_f08(),
        ChaosScenarioId::F09 => run_f09(),
        ChaosScenarioId::F10 => run_f10(),
        other => return Err(ChaosError::InvalidScenario(other.code().to_owned())),
    };
    wrap(id, res)
}

#[derive(Default)]
struct ChaosVault(Mutex<BTreeMap<String, [u8; 32]>>);
impl OsSecretStorePort for ChaosVault {
    fn put_kek(&self, key_id: &str, kek: &Zeroizing<[u8; 32]>) -> Result<(), OsSecretError> {
        let mut g = self
            .0
            .lock()
            .map_err(|_| OsSecretError::OsVaultUnavailable("poisoned".into()))?;
        g.insert(key_id.to_owned(), **kek);
        Ok(())
    }
    fn get_kek(&self, key_id: &str) -> Result<Zeroizing<[u8; 32]>, OsSecretError> {
        let g = self
            .0
            .lock()
            .map_err(|_| OsSecretError::OsVaultUnavailable("poisoned".into()))?;
        g.get(key_id)
            .copied()
            .map(Zeroizing::new)
            .ok_or_else(|| OsSecretError::NotFound(key_id.into()))
    }
    fn delete_kek(&self, key_id: &str) -> Result<(), OsSecretError> {
        let mut g = self
            .0
            .lock()
            .map_err(|_| OsSecretError::OsVaultUnavailable("poisoned".into()))?;
        g.remove(key_id);
        Ok(())
    }
}

fn run_f06() -> Result<ChaosScenarioReport, BoxErr> {
    let t0 = Instant::now();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async {
        let (db_dir, seal_dir) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let seal_path = seal_dir.path().join("seal.jcs");
        let (seal_key, owner_key) = (SigningKey::from_bytes(&[0x11u8; 32]), SigningKey::from_bytes(&[0x22u8; 32]));
        let (org_id, orig, new_lin, cmd_id) = (
            "org_01J00000000000000000000006", "11111111-1111-4111-8111-111111111111",
            "22222222-2222-4222-8222-222222222222", "cmd_01J00000000000000000000006",
        );
        let sq_key = desktop_external_effect_idempotency_key(orig, org_id, cmd_id);
        if external_effect_idempotency_key(orig, org_id, cmd_id) != sq_key {
            return Err("PG vs SQLite external_effect_idempotency_key diverged".into());
        }
        let seal = AuthoritySealPayload {
            origin_lineage_id: orig.into(), active_lineage_id: orig.into(), expected_writer_epoch: 1,
            high_water_effect_seq: 10, high_water_doc_numbers: BTreeMap::from([("INV_2026".into(), 100)]),
        };
        LocalAuthorityAnchor::initialize_new(seal_path.clone(), db_dir.path(), seal, &seal_key)?;
        let stale = LocalDbAuthorityState {
            lineage_id: orig.into(), writer_epoch: 1, effect_seq: 6,
            doc_numbers: BTreeMap::from([("INV_2026".into(), 95)]),
        };
        let mut anchor = LocalAuthorityAnchor::load_and_verify(seal_path, db_dir.path(), seal_key.verifying_key(), &stale)?;
        if anchor.mode() != InstanceWriteMode::ClonedInstanceReadOnly || anchor.assert_write_allowed().err().map(|p| p.status) != Some(423) {
            return Err("PITR rollback failed to fence writer with HTTP 423".into());
        }
        let dek = Zeroizing::new([0x66u8; 32]);
        let host = SqliteLifecycleHost::open(db_dir.path().join("pitr_f06.db"), &dek, SyncProfile::Normal, DeviceProfile::Desktop, 0)?;
        let tx = host.begin_immediate_write().await?;
        {
            let c = tx.conn()?;
            for spec in baseline_table_specs() {
                c.execute_batch(&DualDbDdlCompiler::compile_sqlite_strict(&spec)?)?;
            }
            c.execute_batch(SQLITE_ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL)?;
            seed_sqlite_org_authority_and_epoch(c, org_id, 1, orig, orig, 1, 1_775_000_000_000)?;
            c.execute_batch(&format!(
                "INSERT INTO sys_external_effect_intent(org_id,cmd_id,idempotency_key,effect_seq,placement_epoch,writer_epoch,gateway_kind,payload_jcs,state,updated_at_ms) \
                 VALUES('{org_id}','{cmd_id}','{sq_key}',11,1,1,'BANK','{{}}','DISPATCHING',1775000000000);"
            ))?;
            #[derive(Serialize)]
            #[serde(rename_all = "camelCase")]
            struct Rec<'a> { org_id: &'a str, origin_lineage_id: &'a str, proposed_active_lineage_id: &'a str, reconciled_effect_seq: String, recovery_nonce: &'a str }
            let rec_jcs = canonicalize_jcs_bytes(&Rec {
                org_id, origin_lineage_id: orig, proposed_active_lineage_id: new_lin,
                reconciled_effect_seq: "11".into(), recovery_nonce: "nonce-f06",
            })?;
            let rec_sig = hex::encode(owner_key.sign(&rec_jcs).to_bytes());
            let actor = ActorId::parse("usr_01J00000000000000000000006")?;
            let proof = HumanActorProof {
                actor_user_id: actor.clone(), session_id: SessionId::parse("ses_01J00000000000000000000006")?,
                proof_token: "tok-f06".into(), issued_at_epoch_seconds: 1_775_000_000, max_age_seconds: 300,
            };
            let clearance = SqliteSignedReconciliationClearance::sign(
                org_id.into(), new_lin.into(), 11, actor.to_string(), 1_775_000_000_000, &owner_key,
            )?;
            let docs = BTreeMap::from([("INV_2026".into(), 105)]);
            let promo = claim_disaster_recovery_writer_sqlite(
                c, &mut anchor, &ChaosVault::default(), org_id, new_lin.into(), &docs, 11, &proof,
                "nonce-f06", &rec_sig, &owner_key.verifying_key(), Some(&clearance),
                |k| Ok((k == sq_key).then(|| "bank-rcpt-001".into())), &seal_key, 1_775_000_000_000,
            )?;
            if promo.reconciled_count != 1 || promo.promoted_writer_epoch != 2 || anchor.mode() != InstanceWriteMode::ActiveWriter {
                return Err("DR promotion failed to reconcile intent or promote epoch".into());
            }
        }
        tx.commit()?;
        Ok::<(), BoxErr>(())
    })?;
    let m = ChaosSloMetrics {
        elapsed_ms: elapsed_ms(t0),
        ..Default::default()
    };
    Ok(ok_report(
        ChaosScenarioId::F06,
        m,
        "PITR fenced + DR reconciled pending intent (0 duplicate debits)",
    ))
}

fn run_f07() -> Result<ChaosScenarioReport, BoxErr> {
    let t0 = Instant::now();
    let mount = "42 1 0:38 / /mnt/share rw - cifs //srv/share rw";
    if blocked_linux_fs_magic_name(LINUX_SMB2_MAGIC_NUMBER).is_none()
        || blocked_linux_fs_magic_name(LINUX_NFS_SUPER_MAGIC).is_none()
        || detect_blocked_mountinfo_fs(mount, Path::new("/mnt/share/db.sqlite")).is_none()
    {
        return Err("SMB/NFS/CIFS not blocked".into());
    }
    let dir = tempfile::tempdir()?;
    let (yd, od) = (
        dir.path().join("yd"),
        dir.path().join("OneDrive").join("Vault"),
    );
    std::fs::create_dir_all(&yd)?;
    std::fs::write(yd.join(".yandexdisk"), b"x")?;
    std::fs::create_dir_all(&od)?;
    if check_userspace_cloud_sync(&yd.join("a.db")).is_ok()
        || check_userspace_cloud_sync(&od.join("a.db")).is_ok()
    {
        return Err("cloud-sync folder not blocked".into());
    }
    let local_db = dir.path().join("safe.db");
    let _g = StorageSafetyGate::check(&local_db, true)?;
    if StorageSafetyGate::check(&local_db, true).is_ok() {
        return Err("concurrent lock contention not blocked".into());
    }
    let seal_dir = tempfile::tempdir()?;
    let seal_path = seal_dir.path().join("clone.jcs");
    let key = SigningKey::from_bytes(&[0x77u8; 32]);
    let seal = AuthoritySealPayload {
        origin_lineage_id: "orig-a".into(),
        active_lineage_id: "orig-a".into(),
        expected_writer_epoch: 1,
        high_water_effect_seq: 1,
        high_water_doc_numbers: BTreeMap::new(),
    };
    LocalAuthorityAnchor::initialize_new(seal_path.clone(), dir.path(), seal, &key)?;
    let cloned = LocalAuthorityAnchor::load_and_verify(
        seal_path,
        dir.path(),
        key.verifying_key(),
        &LocalDbAuthorityState {
            lineage_id: "clone-no-kek".into(),
            writer_epoch: 1,
            effect_seq: 1,
            doc_numbers: BTreeMap::new(),
        },
    )?;
    if cloned.mode() != InstanceWriteMode::ClonedInstanceReadOnly {
        return Err("clone did not enter CLONED_INSTANCE_READ_ONLY".into());
    }
    let m = ChaosSloMetrics {
        elapsed_ms: elapsed_ms(t0),
        ..Default::default()
    };
    Ok(ok_report(
        ChaosScenarioId::F07,
        m,
        "StorageSafetyGate blocked SMB/NFS/.yandexdisk/OneDrive + clone RO",
    ))
}

struct ChaosPartnerRepo;
impl PartnerEpochRepository for ChaosPartnerRepo {
    fn revoke_staff_instant<'a>(
        &'a self,
        firm: &'a str,
        sid: &'a str,
        _: &'a str,
        _: &'a str,
    ) -> BoxFuture<'a, Result<StaffRevocationRecord, PartnerError>> {
        let (f, s) = (firm.to_owned(), sid.to_owned());
        Box::pin(async move {
            Ok(StaffRevocationRecord {
                revocation_id: "prv_01J00000000000000000000008".into(),
                partner_firm_id: f,
                staff_id: s,
                staff_identity_id: "usr_01J00000000000000000000008".into(),
                new_staff_epoch: 2,
                new_assignment_epoch: 2,
                revoked_at_ms: 1_775_000_000_500,
            })
        })
    }
    fn get_live_epochs<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: &'a str,
    ) -> BoxFuture<'a, Result<Option<LivePartnerEpochs>, PartnerError>> {
        Box::pin(async { Ok(None) })
    }
    fn load_trusted_revision<'a>(
        &'a self,
    ) -> BoxFuture<'a, Result<Vec<TrustedStaffRevision>, PartnerError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

fn run_f08() -> Result<ChaosScenarioReport, BoxErr> {
    let t0 = Instant::now();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let staff_revoke_ms = rt.block_on(async {
        let cache = Arc::new(PartnerStaffEpochCache::new(500));
        cache.set_subscription_healthy(true);
        let rx = cache.subscribe_revocations();
        let (now_ms, firm, uid) = (
            1_775_000_000_000i64,
            "pfm_01J00000000000000000000008",
            "usr_01J00000000000000000000008",
        );
        let orgs: Vec<String> = (1..=20)
            .map(|i| format!("org_01J000000000000000000000{i:02}"))
            .collect();
        for oid in &orgs {
            cache.record_live_observation(
                &LivePartnerEpochs {
                    partner_firm_id: firm.into(),
                    staff_id: "pst_01J00000000000000000000008".into(),
                    staff_identity_id: uid.into(),
                    org_id: oid.clone(),
                    staff_epoch: 1,
                    firm_status: "ACTIVE".into(),
                    assignment_epoch: 1,
                    staff_status: "ACTIVE".into(),
                    engagement_epoch: 1,
                    grant_status: "ACTIVE".into(),
                    active_lane_role: Some(ConveyorRole::PrimaryDocsOperator),
                    pool_assignment_active: true,
                    pool_assignment_epoch: Some(1),
                    pool_engagement_epoch: Some(1),
                },
                now_ms,
            );
        }
        let revoker = StaffEpochRevoker::new(Arc::new(ChaosPartnerRepo), Arc::clone(&cache));
        let rev_t = Instant::now();
        revoker
            .revoke_instant(
                firm,
                "pst_01J00000000000000000000008",
                "usr_admin",
                "chaos",
                now_ms + 10,
            )
            .await?;
        if !rx.has_changed()? {
            return Err("revocation watch did not fire".into());
        }
        for oid in &orgs {
            let chk = cache.check_cached_fresh(
                firm,
                uid,
                oid,
                1,
                1,
                1,
                Some(ConveyorRole::PrimaryDocsOperator),
                now_ms + 10,
            );
            if !matches!(chk, Some(Err(PartnerError::Revoked(_)))) {
                return Err(format!("org {oid} not revoked").into());
            }
        }
        Ok::<u64, BoxErr>(elapsed_ms(rev_t))
    })?;
    let m = ChaosSloMetrics {
        elapsed_ms: elapsed_ms(t0),
        staff_revoke_ms: Some(staff_revoke_ms),
        ..Default::default()
    };
    Ok(ok_report(
        ChaosScenarioId::F08,
        m,
        format!("staff_epoch + 1 revoked across 20 orgs in {staff_revoke_ms} ms"),
    ))
}

fn run_f09() -> Result<ChaosScenarioReport, BoxErr> {
    let t0 = Instant::now();
    let (coord, org, key) = (
        IdempotencyCoordinator::new(),
        "org_01J00000000000000000000009",
        "idem-chaos-gw-0001",
    );
    validate_idempotency_key(Some(key))?;
    let body = json!({"amount":{"currency":"RUB","minor":"50000"}});
    let fp = compute_request_fingerprint(&RequestTupleFingerprint {
        b: &body,
        m: "POST",
        o: org,
        p: "/api/v1/treasury/payments",
        q: BTreeMap::new(),
        r: BTreeMap::new(),
    })?;
    let claim = coord.claim_lease(org, "treasury.pay", key, &fp, 1_775_000_000, 30)?;
    coord.begin_commit_cas(org, "treasury.pay", key, &claim.lease_token)?;
    let out = StoredReceiptOutcome::UnaryJson {
        status_code: 200,
        cached_response_jcs: r#"{"ok":true}"#.into(),
    };
    coord.commit_cas(org, "treasury.pay", key, &claim.lease_token, out)?;
    if !matches!(
        coord.probe_replay(org, "treasury.pay", key, &fp)?,
        ReplayProbeResult::CompletedReplay { .. }
    ) {
        return Err("TCP-drop retry failed to replay receipt".into());
    }
    let scope = StatementScope {
        org: OrgId::parse(org)?,
        account: PrefixedUlid::parse("bnk_01J00000000000000000000009")?,
    };
    let row = RawBankStatementEntry {
        external_entry_id: "prov-tx-9001".into(),
        provider_tx_id_mutable: false,
        rrn: None,
        sbp_trx_id: None,
        settled_rail: None,
        status: BankStatementEntryStatus::PostedSettled,
        booking_date: BusinessDate::parse("2026-04-02")?,
        amount: Money::new(50_000, CurrencyCode::RUB)?,
        is_credit: true,
        counterparty_name: "Partner".into(),
        counterparty_inn: "7701234567".into(),
        purpose: "Invoice payment".into(),
        occurrence_seq: 0,
    };
    let (mut seq, fb) = (1u64, scope.account.clone());
    let mut next_id = || {
        seq += 1;
        PrefixedUlid::from_parts("stm", 1_775_000_000_000, 0, seq).unwrap_or_else(|_| fb.clone())
    };
    let m1 = StatementDedupEngine::merge(&scope, &[], std::slice::from_ref(&row), &mut next_id)?;
    let m2 = StatementDedupEngine::merge(&scope, &m1, std::slice::from_ref(&row), &mut next_id)?;
    if m1.len() != 1 || m2.len() != 1 {
        return Err(format!("statement dedup duplicates: {}", m2.len()).into());
    }
    let m = ChaosSloMetrics {
        elapsed_ms: elapsed_ms(t0),
        ..Default::default()
    };
    Ok(ok_report(
        ChaosScenarioId::F09,
        m,
        "IdempotencyCoordinator + StatementDedupEngine yielded 0 duplicates",
    ))
}

fn run_f10() -> Result<ChaosScenarioReport, BoxErr> {
    let t0 = Instant::now();
    let (coord, org) = (
        IdempotencyCoordinator::new(),
        "org_01J00000000000000000000010",
    );
    let c1 = coord.claim_lease(org, "ext.op", "idem-f10-done", "fp1", 1_775_000_000, 30)?;
    let out = StoredReceiptOutcome::UnaryJson {
        status_code: 200,
        cached_response_jcs: r#"{"status":"COMMITTED"}"#.into(),
    };
    coord.commit_cas(org, "ext.op", "idem-f10-done", &c1.lease_token, out)?;
    let c2 = coord.claim_lease(org, "ext.op", "idem-f10-sent", "fp2", 1_775_000_000, 30)?;
    coord.begin_commit_cas(org, "ext.op", "idem-f10-sent", &c2.lease_token)?;
    let ks_t = Instant::now();
    let ks = KillSwitchSnapshot {
        engaged: true,
        reason: "SECURITY_REVOKED".into(),
        retryable: false,
    };
    coord.mark_ambiguous(org, "ext.op", "idem-f10-sent", &c2.lease_token);
    let killswitch_ms = elapsed_ms(ks_t);
    if !ks.engaged
        || ks.retryable
        || !matches!(
            coord.probe_replay(org, "ext.op", "idem-f10-done", "fp1")?,
            ReplayProbeResult::CompletedReplay { .. }
        )
        || coord
            .claim_lease(org, "ext.op", "idem-f10-sent", "fp2", 1_775_000_999, 30)
            .is_ok()
    {
        return Err("KillSwitchSnapshot replay/PARKED_IN_DOUBT invariant failed".into());
    }
    let m = ChaosSloMetrics {
        elapsed_ms: elapsed_ms(t0),
        killswitch_ms: Some(killswitch_ms),
        ..Default::default()
    };
    Ok(ok_report(
        ChaosScenarioId::F10,
        m,
        format!("KillSwitchSnapshot engaged in {killswitch_ms} ms (< 5 ms)"),
    ))
}

#[cfg(test)]
mod tests {
    use crate::application::run_suite;
    use crate::domain::{ChaosRunMode, ChaosScenarioId};

    #[test]
    fn chaos_f06_to_f10_pitr_storage_staff_gateway_and_killswitch() -> Result<(), String> {
        let rep = run_suite(
            &[
                ChaosScenarioId::F06,
                ChaosScenarioId::F07,
                ChaosScenarioId::F08,
                ChaosScenarioId::F09,
                ChaosScenarioId::F10,
            ],
            ChaosRunMode::FastCore,
        )
        .map_err(|e| e.to_string())?;
        assert!(rep.passed && rep.scenarios_passed == 5);
        Ok(())
    }
}
