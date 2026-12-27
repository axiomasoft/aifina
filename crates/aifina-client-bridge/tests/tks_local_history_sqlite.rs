//! Real encrypted SQLite3MC test for `AifinaLocalCore::read_tks_history` (`J26c`: Z175/Z176/Z177/Z182).
#![forbid(unsafe_code)]

#[expect(unused_macros, reason = "Reuse shared encrypted local host bootstrap")]
#[path = "support/journal_host.rs"]
mod journal_host;

use aifina_client_bridge::api::{
    KeystoreUnlockCredential, KeystoreUnlockKind, open_local_core, shutdown_graceful,
};
use aifina_core::TenantId;
use aifina_store_sqlite::{
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
    three_slot_keystore::ThreeSlotKeystoreFile,
};
use serde_json::{Value, json};
use std::path::Path;

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PASSWORD: &str = "StoreTesting#2026!";
const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn cred() -> KeystoreUnlockCredential {
    KeystoreUnlockCredential {
        kind: KeystoreUnlockKind::MasterPassword,
        password: Some(PASSWORD.into()),
        mnemonic_24_words: None,
        new_master_password: None,
        rebind_os_vault: false,
    }
}

#[tokio::test]
async fn local_history_marks_stale_offline_refreshes_and_rejects_switched_db() -> Check {
    let (_root, dir, seal, org, init) = journal_host::initialize().await?;
    shutdown_graceful(&init.core, 5000)
        .await
        .map_err(|e| format!("{}: {}", e.code, e.detail))?;
    drop(init);

    let db_org = org.to_string();
    let db_ten = format!("{}_{}", TenantId::PREFIX, &db_org[4..]);
    let data_dir = Path::new(&dir);
    let ks = ThreeSlotKeystoreFile::read_from_file(&data_dir.join("standalone.aifina.keystore"))?;
    let bundle = ks.unlock_with_master_password(PASSWORD.as_bytes())?;

    let host = SqliteLifecycleHost::open(
        data_dir.join("standalone.aifina"),
        &bundle.dek_zeroizing(),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?;
    {
        let tx = host.begin_immediate_write().await?;
        let conn = tx.conn()?;
        conn.execute(
            "INSERT INTO tax_jurisdiction (id, parent_id, iso_code, level, name, authority_code, currency_code, valid_from, valid_to)
             VALUES ('jur_01J00000000000000000000001', NULL, 'ZZ', 'COUNTRY', 'Test', '7701', 'RUB', '2026-01-01', NULL)",
            [],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO regc_package (id, created_at, version, channel, scope, content_schema_version, signature_meta, manifest_hash, pack_kind)
             VALUES ('pkg_01J00000000000000000000001', 1700000000000, '1.0.0', 'stable', 'tax', 1, '{}', ?1, 'STATUTORY')",
            [SHA_A],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
             VALUES(?1,?2,0,'Local','ZZ','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
            (&db_org, &db_ten),
        )?;
        conn.execute(
            "INSERT INTO tax_pack_install (id, tenant_id, org_id, pack_code, jurisdiction_id, semver, content_sha256, signature_ed25519, plugin_abi_version, status, installed_at_ms, activated_at_ms, package_id, manifest_jcs, pack_data_jcs, module_bytes, pack_bytes, trust_state_jcs)
             VALUES ('tpi_01J00000000000000000000001',?1,?2,'TESTPACK','jur_01J00000000000000000000001','1.0.0',?3,'sig',NULL,'ACTIVE',1700000000000,1700000000000,'pkg_01J00000000000000000000001','{}','{}',NULL,X'01020304','{}')",
            (&db_ten, &db_org, SHA_A),
        )?;
        conn.execute(
            "INSERT INTO tax_regime (id, created_at, code, name_i18n, payer_kinds, experiment_until, freeze_until, compatible_with, org_id, pack_install_id, jurisdiction_id, name, tax_family, accounting_basis, deduction_mode, filing_cadence, valid_from, valid_to, recorded_at_ms, superseded_at_ms, superseded_by_id, config_json)
             VALUES ('reg_01J00000000000000000000001',1700000000000,'TESTREG','{}','[]',NULL,NULL,'[]',?1,'tpi_01J00000000000000000000001','jur_01J00000000000000000000001','Test','TURNOVER_SIMPLIFIED','CASH','NONE','MONTHLY','2026-01-01',NULL,1700000000000,NULL,NULL,'{}')",
            [&db_org],
        )?;
        conn.execute(
            "INSERT INTO tax_filing_unit (id, tenant_id, org_id, parent_filing_unit_id, jurisdiction_id, regime_id, tax_registration_no, reporting_currency, reporting_exponent, adapter_ref, effective_from, effective_to, recorded_at_ms, superseded_at_ms, superseded_by_id, coa_profile_ref)
             VALUES ('tfu_01J00000000000000000000001',?1,?2,NULL,'jur_01J00000000000000000000001','reg_01J00000000000000000000001','7701000000','RUB',2,NULL,'2026-01-01',NULL,1700000000000,NULL,NULL,'default')",
            (&db_ten, &db_org),
        )?;
        conn.execute(
            "INSERT INTO tax_return_snapshot (id, org_id, filing_unit_id, form_code, reporting_period, status, cel_critical_refusal_count, pack_id, pack_sha256, rule_snapshot_hash, regional_overlays_jcs, engine_version, xsd_sha256, cel_rules_sha256, knowledge_cutoff_at, input_snapshot_jcs, input_snapshot_sha256, base_snapshot_id, exported_stale_pack, pinned_pack_sha256, calc_wasm_sha256, rule_trace_sha256)
             VALUES ('tax_01J000000000000000000000R2',?1,'tfu_01J00000000000000000000001','1151001','2026-12','READY_FOR_SIGN',0,'tpi_01J00000000000000000000001',?2,?2,'{}','2.0.0',?2,?2,1700000000000,'{}',?2,NULL,0,NULL,NULL,NULL)",
            (&db_org, SHA_A),
        )?;
        conn.execute(
            "INSERT INTO ru_tax_submission_outbox (id, org_id, snapshot_id, fns_authority_code, form_knd, artifact_sha256, created_at_ms)
             VALUES ('tax_01J000000000000000000000S2',?1,'tax_01J000000000000000000000R2','7701','1151001',?2,1700000000000)",
            (&db_org, SHA_A),
        )?;
        conn.execute(
            "INSERT INTO ru_tks_docflow (id, org_id, submission_id, operator_name, operator_docflow_id, state, updated_at_ms)
             VALUES ('tax_01J000000000000000000000S2',?1,'tax_01J000000000000000000000S2','ASTRAL_PLATFORM','flow-s2','SENT',1700000005000)",
            [&db_org],
        )?;
        let payload = json!({"attemptKey": "Q2-local", "submissionId": "tax_01J000000000000000000000S2", "returnId": "tax_01J000000000000000000000R2"}).to_string();
        conn.execute(
            "INSERT INTO sys_outbox (event_id, org_id, topic, payload_jcs, status, occurred_at_ms, created_at_ms)
             VALUES ('tax_01J000000000000000000000S2',?1,'ru.tks.signed_container',?2,'PENDING',1700000005000,1700000005000)",
            (&db_org, payload),
        )?;
        tx.commit()?;
    }
    host.suspend_or_shutdown(true).await?;

    let core = open_local_core(
        dir.clone(),
        db_org.clone(),
        "in_memory_empty_test".into(),
        cred(),
        seal.clone(),
    )
    .await
    .map_err(|e| format!("{}: {}", e.code, e.detail))?;

    // 1. Offline read of SENT S2 -> stale=true, offline=true, outboundTriggered=false.
    let offline: Value = serde_json::from_str(
        &core
            .read_tks_history(r#"{"attemptKey":"Q2-local"}"#, Some(&db_org), false)
            .await
            .map_err(|e| format!("{}: {}", e.code, e.detail))?,
    )?;
    assert_eq!(offline["source"], "LOCAL_SQLITE");
    assert_eq!(offline["offline"], json!(true));
    assert_eq!(offline["stale"], json!(true));
    assert_eq!(offline["outboundTriggered"], json!(false));
    assert_eq!(offline["lastConfirmedAtMs"], json!(1_700_000_005_000i64));
    assert_eq!(offline["items"][0]["needsReconciliation"], json!(true));

    // 2. Switched database / foreign org expected -> 403 tenant_mismatch.
    let wrong_org = core
        .read_tks_history(
            r#"{"attemptKey":"Q2-local"}"#,
            Some("org_01J00000000000000000000999"),
            true,
        )
        .await
        .expect_err("switched org must fail");
    assert_eq!(wrong_org.status, 403);
    assert_eq!(wrong_org.code, "aifina.authz.tenant_mismatch");

    shutdown_graceful(&core, 5000)
        .await
        .map_err(|e| format!("{}: {}", e.code, e.detail))?;

    // 3. After reconnecting and recording confirmed REJECTED receipt, fresh read reports stale=false.
    let host2 = SqliteLifecycleHost::open(
        data_dir.join("standalone.aifina"),
        &bundle.dek_zeroizing(),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?;
    {
        let tx = host2.begin_immediate_write().await?;
        tx.conn()?.execute(
            "INSERT INTO ru_tks_receipt_event (id,org_id,docflow_id,submission_id,snapshot_id,fns_authority_code,operator_name,operator_docflow_id,message_id,stage,evidence_status,schema_version,evidence_sha256,evidence_ref,source_kind,reason_code,occurred_at_ms,recorded_at_ms)
             VALUES ('tkr_01J000000000000000000000E1',?1,'tax_01J000000000000000000000S2','tax_01J000000000000000000000S2','tax_01J000000000000000000000R2','7701','ASTRAL_PLATFORM','flow-s2','m-rej','REJECTED','CONFIRMED_EVIDENCE',2,?2,'vault://sha256/b','OPERATOR_POLL','ERR_SUM',1700000010000,1700000015000)",
            (&db_org, SHA_B),
        )?;
        tx.conn()?.execute(
            "UPDATE ru_tks_docflow SET state='REJECTED', updated_at_ms=1700000010000 WHERE org_id=?1 AND id='tax_01J000000000000000000000S2'",
            [&db_org],
        )?;
        tx.commit()?;
    }
    host2.suspend_or_shutdown(true).await?;

    let core2 = open_local_core(
        dir,
        db_org.clone(),
        "in_memory_empty_test".into(),
        cred(),
        seal,
    )
    .await
    .map_err(|e| format!("{}: {}", e.code, e.detail))?;
    let fresh: Value = serde_json::from_str(
        &core2
            .read_tks_history(r#"{"attemptKey":"Q2-local"}"#, Some(&db_org), true)
            .await
            .map_err(|e| format!("{}: {}", e.code, e.detail))?,
    )?;
    assert_eq!(fresh["offline"], json!(false));
    assert_eq!(fresh["stale"], json!(false));
    assert_eq!(fresh["lastConfirmedAtMs"], json!(1_700_000_015_000i64));
    assert_eq!(fresh["items"][0]["confirmedTerminalStage"], "REJECTED");
    assert_eq!(
        fresh["items"][0]["events"][0]["evidenceStatus"],
        "UNVERIFIED_LEGACY"
    );
    assert_eq!(
        fresh["items"][0]["events"][1]["evidenceStatus"],
        "CONFIRMED_EVIDENCE"
    );
    assert_eq!(fresh["items"][0]["events"][1]["reasonCode"], "ERR_SUM");

    shutdown_graceful(&core2, 5000)
        .await
        .map_err(|e| format!("{}: {}", e.code, e.detail))?;
    Ok(())
}
