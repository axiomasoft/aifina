//! Native encrypted SQLite3MC restart, redacted HR PII, license epoch separation, EgressPort
//! NPD & bound EFS-1 delivery, restricted direction payroll summary, late Stage 9 rollback,
//! DB guards, and real P3.6 predecessor upgrade tests.

#[path = "month_close_sqlite_restart/guards_and_upgrade.rs"]
mod guards_and_upgrade;

use std::path::Path;
use std::sync::Arc;

use aifina_client_bridge::api::*;
use aifina_client_bridge::with_local_egress_port;
use aifina_config_payroll::application::egress_verify::issue_efs1_step_up_proof;
use aifina_config_payroll::application::hr::HrVaultKeys;
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, PrefixedUlid, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
};
use aifina_store_sqlite::{
    rusqlite::{Connection, params},
    standalone_db_opener::{DeviceProfile, SyncProfile, open_hardened_connection},
    three_slot_keystore::ThreeSlotKeystoreFile,
};
use aifina_testkit::document_scenario::Call;
use aifina_testkit::month_close_fixtures::{march_stage_data, rub_json, valid_inn12, valid_snils};
use aifina_testkit::month_close_scenario::{
    exercise_month_close_and_payroll, seed_month_close_tax_pack_sql,
};
use guards_and_upgrade::{
    MockEgressPort, assert_restricted_direction_payroll_summary, assert_sqlite_guards_and_fk,
    assert_zero_raw_pii_outside_vault, capture_rollback_snap, verify_p36_sqlite_upgrade,
};
use serde_json::{Value, json};

#[macro_use]
#[path = "support/journal_host.rs"]
mod journal_host;
use journal_host::*;

const PASSWORD: &str = "StoreTesting#2026!";

fn with_encrypted_conn<R>(
    store_dir: &Path,
    f: impl FnOnce(&Connection) -> Result<R, String>,
) -> Result<R, String> {
    let ks = ThreeSlotKeystoreFile::read_from_file(&store_dir.join("standalone.aifina.keystore"))
        .map_err(|e| e.to_string())?;
    let bundle = ks
        .unlock_with_master_password(PASSWORD.as_bytes())
        .map_err(|e| e.to_string())?;
    let dek = bundle.dek_zeroizing();
    let (conn, _lock) = open_hardened_connection(
        &store_dir.join("standalone.aifina"),
        &dek,
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .map_err(|e| e.to_string())?;
    f(&conn)
}

fn load_host_vault_keys(seal_dir: &Path) -> Result<HrVaultKeys, String> {
    let raw = std::fs::read_to_string(seal_dir.join("authority.key")).map_err(|e| e.to_string())?;
    let bytes = hex::decode(raw.trim()).map_err(|e| e.to_string())?;
    let sec: [u8; 32] = bytes
        .try_into()
        .map_err(|_| "authority.key len != 32".to_owned())?;
    Ok(HrVaultKeys::derive_from_host_secret(&sec))
}

fn local_ctx_for(org: &OrgId) -> Result<TenantCtx, String> {
    let suf = &org.as_str()[4..];
    Ok(TenantCtx {
        tenant_id: TenantId::parse(&format!("ten_{suf}")).map_err(|e| e.to_string())?,
        org_id: org.clone(),
        actor_id: ActorId::parse(&format!("usr_{suf}")).map_err(|e| e.to_string())?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::parse(&format!("ses_{suf}")).map_err(|e| e.to_string())?,
        active_role_id: "owner".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        correlation_id: CommandReceiptId::generate(),
    })
}

#[tokio::test]
async fn month_close_pbu18_and_hr_lite_survive_encrypted_sqlite_restart() -> Result<(), String> {
    let (root, dir, seal, org, init) = initialize().await?;
    shutdown_graceful(&init.core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(init);

    // Seed verified tax pack, `core_organization` (`RUB`), and deliberately distinct period lock epoch (7 vs license epoch 1).
    let period_epoch_before = 7_i64;
    let lic_epoch: i64 = with_encrypted_conn(&root.path().join("store"), |conn| {
        conn.execute_batch(&seed_month_close_tax_pack_sql())
            .map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT OR REPLACE INTO core_organization (id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,tenant_account_id,placement_epoch,write_fence_state,settings) \
             VALUES (?1,1000,'Local Org','RU','RUB','LEGAL_ENTITY',NULL,1,'ACTIVE','{}')",
            params![org.as_str()],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT OR REPLACE INTO fin_period_lock (org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) \
             VALUES (?1,'RSBU','2026-03','OPEN',?2,'usr_01J00000000000000000000001',1000)",
            params![org.as_str(), period_epoch_before],
        )
        .map_err(|e| e.to_string())?;
        let ep: i64 = conn
            .query_row(
                "SELECT s.last_accepted_envelope_seq FROM lic_org_scope_binding b JOIN lic_scope_state s ON s.scope_key=b.scope_key WHERE b.org_id=?1 LIMIT 1",
                params![org.as_str()],
                |r| r.get(0),
            )
            .unwrap_or(1);
        Ok(ep)
    })?;

    let core = open_local_core(
        dir.clone(),
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
        seal.clone(),
    )
    .await
    .map_err(|e| e.to_string())?;

    let scenario =
        exercise_month_close_and_payroll(callbacks!(dispatch, core, org), callbacks!(query, core))
            .await?;

    // Exercise EgressPort-verified NPD confirmation + payout AND bound-proof SFR EFS-1 delivery!
    let keys = load_host_vault_keys(&root.path().join("seal"))?;
    let ctx = local_ctx_for(&org)?;
    let now_s = jiff::Timestamp::now().as_second();
    let efs_id = PrefixedUlid::parse(&scenario.first_efs1_id).map_err(|e| e.to_string())?;
    let proof = issue_efs1_step_up_proof(&keys, &ctx, &efs_id, "sfr-vault-001", now_s - 2, 300)
        .map_err(|e| e.detail)?;
    let egress = Arc::new(MockEgressPort {
        npd_inn: valid_inn12([7, 7, 0, 7, 0, 8, 3, 8, 9, 3]),
        npd_issued_on: "2026-04-10".into(),
        npd_amount_minor: 50_000,
    });
    // Without egress bound, EFS-1 submit fails closed (503).
    assert!(
        dispatch_command(
            &core,
            envelope(
                &org,
                Call::new(
                    "hr.efs1.submit_signed",
                    "efs1-no-egress",
                    json!({"efs1Id": scenario.first_efs1_id, "xmlVaulterRef": "sfr-vault-001", "humanActorProof": proof}),
                ),
            )?
        )
        .await
        .is_err()
    );
    // With egress bound + exact proof -> SIGNED_SENT!
    with_local_egress_port(egress.clone(), async {
        dispatch_command(
            &core,
            envelope(
                &org,
                Call::new(
                    "hr.efs1.submit_signed",
                    "efs1-submit-ok",
                    json!({"efs1Id": scenario.first_efs1_id, "xmlVaulterRef": "sfr-vault-001", "humanActorProof": proof}),
                ),
            )?,
        )
        .await
        .map_err(|e| e.to_string())?;
        // Hire an NPD contractor + confirm receipt via EgressPort + post NPD payout!
        dispatch_command(
            &core,
            envelope(
                &org,
                Call::new(
                    "hr.order.hire",
                    "hr-hire-npd",
                    json!({
                        "signedEventId": "ORD-NPD-01", "snilsRaw": valid_snils(987_654_321), "innRaw": valid_inn12([7, 7, 0, 7, 0, 8, 3, 8, 9, 3]),
                        "fullNamePii": "Npd Contractor", "directionId": scenario.direction_id,
                        "employmentKind": "NPD_SELF_EMPLOYED", "fteFractionBps": 0, "hiredOn": "2026-04-01"
                    }),
                ),
            )?,
        )
        .await
        .map_err(|e| e.to_string())?;
        let persons_raw = query_metadata(&core, "hr.person.read".into(), "{}".into())
            .await
            .map_err(|e| e.to_string())?;
        let persons: Value = serde_json::from_str(&persons_raw).map_err(|e| e.to_string())?;
        let npd_pid = persons["persons"]
            .as_array()
            .and_then(|a| a.last())
            .and_then(|p| p["id"].as_str())
            .ok_or("missing npd person")?
            .to_owned();
        let emps_raw = query_metadata(
            &core,
            "hr.employment.list".into(),
            canonicalize_jcs_string(&json!({"personId": npd_pid})).map_err(|e| e.to_string())?,
        )
        .await
        .map_err(|e| e.to_string())?;
        let emps: Value = serde_json::from_str(&emps_raw).map_err(|e| e.to_string())?;
        let npd_eid = emps["employments"][0]["id"].as_str().ok_or("missing npd emp")?.to_owned();
        let conf = dispatch_command(
            &core,
            envelope(
                &org,
                Call::new(
                    "payroll.npd.confirm_receipt",
                    "npd-conf-1",
                    json!({"personId": npd_pid, "receiptUuid": "fns-npd-42", "expectedIssuedOn": "2026-04-10", "expectedAmount": rub_json(50_000)}),
                ),
            )?,
        )
        .await
        .map_err(|e| e.to_string())?;
        dispatch_command(
            &core,
            envelope(
                &org,
                Call::new(
                    "payroll.run.post",
                    "npd-pay-1",
                    json!({
                        "personId": npd_pid, "employmentId": npd_eid,
                        "inPeriodMonth": "2026-04", "forPeriodMonth": "2026-04",
                        "forStartDate": "2026-04-01", "forEndDate": "2026-04-30",
                        "kind": "NPD_SELF_EMPLOYED_PAYOUT", "currency": "RUB", "costAccountCode": "26",
                        "flatGross": rub_json(50_000), "npdConfirmationId": conf.aggregate_id, "articleId": scenario.article_id,
                        "partyId": scenario.party_id, "contractId": scenario.contract_id
                    }),
                ),
            )?,
        )
        .await
        .map_err(|e| e.to_string())?;
        Ok::<(), String>(())
    })
    .await?;

    // Seed two independently publishable departments (`dir_a`, `dir_b`, k=3 each in 2026-04) for Blocker 11!
    let (dir_a, dir_b) = (
        PrefixedUlid::generate("dir")
            .map_err(|e| e.to_string())?
            .to_string(),
        PrefixedUlid::generate("dir")
            .map_err(|e| e.to_string())?
            .to_string(),
    );
    for (tag, did, name) in [("dir-a", &dir_a, "DeptA"), ("dir-b", &dir_b, "DeptB")] {
        dispatch_command(
            &core,
            envelope(
                &org,
                Call::new(
                    "org.direction.create",
                    tag,
                    json!({"id": did, "name": name}),
                ),
            )?,
        )
        .await
        .map_err(|e| e.to_string())?;
    }
    for (di, did) in [&dir_a, &dir_b].into_iter().enumerate() {
        for pi in 0..3u32 {
            let snils = valid_snils(200_100_200 + (di as u32) * 10_000 + pi);
            let h = dispatch_command(
                &core,
                envelope(
                    &org,
                    Call::new(
                        "hr.order.hire",
                        &format!("dept-{di}-hire-{pi}"),
                        json!({
                            "signedEventId": format!("ORD-D{di}-{pi}"), "snilsRaw": snils,
                            "fullNamePii": format!("Worker {di}-{pi}"), "directionId": did,
                            "employmentKind": "PRIMARY_TD", "fteFractionBps": 10000, "hiredOn": "2026-04-01"
                        }),
                    ),
                )?,
            )
            .await
            .map_err(|e| e.to_string())?;
            let emps_raw = query_metadata(&core, "hr.employment.list".into(), "{}".into())
                .await
                .map_err(|e| e.to_string())?;
            let emps: Value = serde_json::from_str(&emps_raw).map_err(|e| e.to_string())?;
            let emp = emps["employments"]
                .as_array()
                .and_then(|a| a.iter().find(|e| e["id"] == json!(h.aggregate_id)))
                .ok_or("missing dept emp")?;
            let pid = emp["personId"]
                .as_str()
                .ok_or("missing dept pid")?
                .to_owned();
            dispatch_command(
                &core,
                envelope(
                    &org,
                    Call::new(
                        "payroll.run.post",
                        &format!("dept-{di}-pay-{pi}"),
                        json!({
                            "personId": pid, "employmentId": h.aggregate_id,
                            "inPeriodMonth": "2026-04", "forPeriodMonth": "2026-04",
                            "forStartDate": "2026-04-01", "forEndDate": "2026-04-30",
                            "kind": "ONE_TIME_BONUS", "currency": "RUB", "costAccountCode": "20.01",
                            "flatGross": rub_json(100_000), "articleId": scenario.article_id
                        }),
                    ),
                )?,
            )
            .await
            .map_err(|e| e.to_string())?;
        }
    }

    // Full shutdown & reopen on the same encrypted SQLite3MC file!
    shutdown_graceful(&core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(core);

    let reopened = open_local_core(
        dir.clone(),
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
        seal.clone(),
    )
    .await
    .map_err(|e| e.to_string())?;

    scenario
        .verify_after_restart(
            callbacks!(dispatch, reopened, org),
            callbacks!(query, reopened),
        )
        .await?;

    // Late Stage 9 rollback during replacement of EXISTING `SUCCEEDED` run (`2026-03`):
    let bad_objs = [
        PrefixedUlid::generate("ast")
            .map_err(|e| e.to_string())?
            .to_string(),
        PrefixedUlid::generate("ast")
            .map_err(|e| e.to_string())?
            .to_string(),
        PrefixedUlid::generate("ast")
            .map_err(|e| e.to_string())?
            .to_string(),
    ];
    let mut bad_stage = march_stage_data(&scenario.direction_id, &scenario.article_id, &bad_objs)?;
    bad_stage["deferredTaxObjects"][0]["carryingBuMinor"] = json!("2900000");
    dispatch_command(
        &reopened,
        envelope(
            &org,
            Call::new(
                "ledger.month_close.inputs.set",
                "mc-bad-stage9-inputs",
                json!({"bookCode": "RSBU", "postingPeriod": "2026-03", "stageData": bad_stage}),
            ),
        )?,
    )
    .await
    .map_err(|e| e.to_string())?;
    shutdown_graceful(&reopened, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(reopened);
    let before_snap = with_encrypted_conn(&root.path().join("store"), |c| {
        capture_rollback_snap(c, org.as_str(), "2026-03")
    })?;
    let reopened = open_local_core(
        dir,
        org.to_string(),
        "in_memory_empty_test".into(),
        KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
        seal,
    )
    .await
    .map_err(|e| e.to_string())?;
    let failed_replace = dispatch_command(
        &reopened,
        envelope(
            &org,
            Call::new(
                "ledger.month_close.run",
                "mc-bad-stage9-run",
                json!({"bookCode": "RSBU", "postingPeriod": "2026-03"}),
            ),
        )?,
    )
    .await;
    assert!(
        failed_replace.is_err(),
        "Stage 9 reconciliation mismatch must abort replacement"
    );
    shutdown_graceful(&reopened, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(reopened);

    with_encrypted_conn(&root.path().join("store"), |conn| {
        let after_snap = capture_rollback_snap(conn, org.as_str(), "2026-03")?;
        assert_eq!(
            after_snap, before_snap,
            "failed replacement must leave prior run, period, entries, seals, snapshots, outbox, and receipts untouched"
        );
        assert_zero_raw_pii_outside_vault(conn, org.as_str())?;
        assert_restricted_direction_payroll_summary(conn, &org, &dir_a, &dir_b)?;
        assert_sqlite_guards_and_fk(conn, org.as_str(), lic_epoch, period_epoch_before)?;
        Ok(())
    })?;
    Ok(())
}

#[test]
fn prior_schema_sqlite_upgrade_preserves_seals_fx_and_installs_guards() -> Result<(), String> {
    verify_p36_sqlite_upgrade()
}
