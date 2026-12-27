//! Real SQLite3MC + LocalVaultCasAdapter test verifying `J23c`: `poll_tks` never sends
//! outbound, unconfigured `resume_tks_outbox` fails with setup guidance (0 outbound calls),
//! and reopening the encrypted DB drains all 101 items across `ru.tks.outbox.page` (Z175, Z176, Z180).
#![forbid(unsafe_code)]

#[expect(unused_macros, reason = "Reuse shared encrypted local host bootstrap")]
#[path = "support/journal_host.rs"]
mod journal_host;

use aifina_client_bridge::api::{
    KeystoreUnlockCredential, KeystoreUnlockKind, open_local_core, query_metadata,
    shutdown_graceful,
};
use aifina_core::{OrgId, PrefixedUlid, ProblemDetails, TenantId, canonicalize_jcs_bytes};
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse};
use aifina_store_sqlite::{
    engines::tks::delivery::{OperatorEndpoint, Operators},
    local_vault_cas_adapter::LocalVaultCasAdapter,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
    three_slot_keystore::ThreeSlotKeystoreFile,
};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::atomic::{AtomicUsize, Ordering::SeqCst},
};

type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PASSWORD: &str = "StoreTesting#2026!";
const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

struct StubEgress {
    send_calls: AtomicUsize,
    poll_reply: Vec<u8>,
}

impl EgressPort for StubEgress {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        req: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let body = req.body_bytes.as_deref().unwrap_or_default();
            if let Ok(v) = serde_json::from_slice::<Value>(body)
                && v.get("operation").and_then(Value::as_str) == Some("pollDocflowAndDemands")
            {
                return Ok(EgressResponse {
                    status_code: 200,
                    headers: BTreeMap::new(),
                    body_bytes: self.poll_reply.clone(),
                });
            }
            self.send_calls.fetch_add(1, SeqCst);
            Err(ProblemDetails::from_code("test.offline", "network disabled").with_status(503))
        })
    }

    fn lookup_delivery_receipt<'a>(
        &'a self,
        _org: &'a OrgId,
        _key: &'a str,
    ) -> BoxFuture<'a, Result<Option<EgressResponse>, ProblemDetails>> {
        Box::pin(async { Ok(None) })
    }
}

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
async fn local_poll_never_sends_and_reopen_resumes_all_101_outbox_items() -> Check {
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
    let vault = LocalVaultCasAdapter::new(data_dir.join("cas"), bundle.dmk_zeroizing())?;

    // Seed 101 queued submissions directly in the encrypted local SQLite3MC database.
    let host = SqliteLifecycleHost::open(
        data_dir.join("standalone.aifina"),
        &bundle.dek_zeroizing(),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?;
    let tx = host.begin_immediate_write().await?;
    let conn = tx.conn()?;
    conn.execute(
        "INSERT OR IGNORE INTO tax_jurisdiction (id, parent_id, iso_code, level, name, authority_code, currency_code, valid_from, valid_to)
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
    let mut last_id = String::new();
    for i in 1..=101u64 {
        let id = PrefixedUlid::from_parts("tax", 26, 1, i)?.to_string();
        let sha = format!("{i:064x}");
        conn.execute(
            "INSERT INTO ru_tax_submission_outbox (id, org_id, snapshot_id, fns_authority_code, form_knd, artifact_sha256, created_at_ms)
             VALUES (?1,?2,'tax_01J000000000000000000000R2','7701','1151001',?3,?4)",
            (&id, &db_org, &sha, 1_700_000_000_000i64 + i as i64),
        )?;
        conn.execute(
            "INSERT INTO ru_tks_docflow (id, org_id, submission_id, operator_name, operator_docflow_id, state, updated_at_ms)
             VALUES (?1,?2,?1,'ASTRAL_PLATFORM',?1,'QUEUED',?3)",
            (&id, &db_org, 1_700_000_000_000i64 + i as i64),
        )?;
        last_id = id;
    }
    tx.commit()?;
    host.suspend_or_shutdown(true).await?;

    // Build signed empty poll response.
    let signing = SigningKey::from_bytes(&[7u8; 32]);
    let pk_hex = hex::encode(signing.verifying_key().to_bytes());
    let payload = json!({
        "orgId": db_org,
        "operatorName": "ASTRAL_PLATFORM",
        "cursorToken": "",
        "delta": { "items": [], "nextCursorToken": "" },
        "details": [],
        "calendar": null
    });
    let sig = signing.sign(&canonicalize_jcs_bytes(&payload)?);
    let reply = canonicalize_jcs_bytes(&json!({
        "payload": payload,
        "signatureHex": hex::encode(sig.to_bytes())
    }))?;
    let mut keys = BTreeMap::new();
    keys.insert("ASTRAL_PLATFORM".to_owned(), pk_hex);
    let operators = Operators {
        astral: Some(OperatorEndpoint {
            uri: "https://astral.invalid/tks".into(),
            pin: "0".repeat(64),
        }),
        kontur: OperatorEndpoint {
            uri: "https://kontur.invalid/tks".into(),
            pin: "1".repeat(64),
        },
        verification_keys: keys,
    };
    let egress = StubEgress {
        send_calls: AtomicUsize::new(0),
        poll_reply: reply,
    };

    // 1. Open via real AifinaLocalCore: poll_tks is strictly inbound (0 outbound calls).
    let core = open_local_core(
        dir.clone(),
        db_org.clone(),
        "in_memory_test".into(),
        cred(),
        seal.clone(),
    )
    .await
    .map_err(|e| format!("{}: {}", e.code, e.detail))?;
    let _delta = core
        .poll_tks(&operators, &egress)
        .await
        .map_err(|e| format!("{}: {}", e.code, e.detail))?;
    assert_eq!(egress.send_calls.load(SeqCst), 0);

    // 2. Unconfigured resume_tks_outbox returns setup guidance with 0 outbound calls.
    let err = core
        .resume_tks_outbox(None, &egress, &vault, 100, 1_700_000_010_000)
        .await
        .expect_err("missing operator config must return setup error");
    assert_eq!(err.code, "aifina.tks.operator_unconfigured");
    assert_eq!(err.status, 503);
    assert_eq!(egress.send_calls.load(SeqCst), 0);

    // 3. Reopen the encrypted DB file cleanly and drain all 101 items across 2 pages.
    shutdown_graceful(&core, 5000)
        .await
        .map_err(|e| format!("{}: {}", e.code, e.detail))?;
    drop(core);

    let reopened = open_local_core(dir, db_org, "in_memory_test".into(), cred(), seal)
        .await
        .map_err(|e| format!("{}: {}", e.code, e.detail))?;

    // Tail item #101 is directly addressable via ru.tks.outbox.page after restart.
    let tail_raw = query_metadata(
        &reopened,
        "ru.tks.outbox.page".into(),
        json!({"submissionId": last_id}).to_string(),
    )
    .await
    .map_err(|e| format!("{}: {}", e.code, e.detail))?;
    let tail: Value = serde_json::from_str(&tail_raw)?;
    assert_eq!(tail["items"].as_array().map(Vec::len), Some(1));
    assert_eq!(tail["items"][0]["id"], json!(last_id));
    assert_eq!(tail["complete"], json!(true));

    let report = reopened
        .resume_tks_outbox(Some(&operators), &egress, &vault, 100, 1_700_000_020_000)
        .await
        .map_err(|e| format!("{}: {}", e.code, e.detail))?;
    assert!(report.outbound_enabled);
    assert!(report.complete);
    assert_eq!(report.pages_read, 2);
    assert_eq!(report.items_inspected, 101);
    assert_eq!(report.attempted_count, 101);
    assert_eq!(report.pending_count, 101);
    assert_eq!(egress.send_calls.load(SeqCst), 0);

    shutdown_graceful(&reopened, 5000)
        .await
        .map_err(|e| format!("{}: {}", e.code, e.detail))?;
    Ok(())
}
