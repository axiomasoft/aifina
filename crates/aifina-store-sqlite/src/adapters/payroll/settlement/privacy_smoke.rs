//! §6b lib-smoke tests for dual-key HR PII vault, K3-70 summary, and FSSP 229-ФЗ garnishment.

use std::sync::Arc;

use aifina_config_payroll::{adapters::PayrollHandler, application::hr::HrVaultKeys};
use aifina_core::{ActorKind, CommandReceiptId, ProblemDetails, TenantCtx};
use aifina_org::pii_vault::{
    ArchiveReadRequest, CipherSlot, DestructionSlot, OperationalReadRequest, PiiEnvelopeCrypto,
    PiiVaultAuthzContext, PiiVaultError, PiiVaultService, Rkn179EntityDetails, Rkn179Signer,
    Rkn179SignerEvidenceMode, StatutoryArchivePurpose,
};
use aifina_ports::{
    BoxFuture, DocumentRenderPort, ExternalRetentionKeyringPort, HumanActorProof,
    StatutoryPdfArtifact, StatutoryPdfRenderRequest, SubjectKeySlotRef, TabularExportSpec,
};
use aifina_testkit::license::{signed_license, test_signing_key};
use ed25519_dalek::SigningKey;
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::super::{
    calendar_smoke::{Error, fixture},
    reads,
};
use super::*;
use crate::licensing::{
    SqliteEntitlementStore, SqliteLicensingConfig, apply_sqlite_licensing_migrations,
};
use crate::local_vault_cas_adapter::LocalVaultCasAdapter;
use crate::pii_vault_sqlite::{SQLITE_PII_AUDIT_DDL, SqlitePiiVaultStore};
use crate::three_slot_keystore::FileExternalRetentionKeyring;

const NOW_SECS: i64 = 1_800_000_000;
const DIR_A: &str = "dir_00000000000000000000000001";
const DIR_B: &str = "dir_00000000000000000000000002";

struct TestPdfRenderer;
impl DocumentRenderPort for TestPdfRenderer {
    fn render_statutory_pdf<'a>(
        &'a self,
        _: &'a StatutoryPdfRenderRequest,
    ) -> BoxFuture<'a, std::result::Result<StatutoryPdfArtifact, ProblemDetails>> {
        Box::pin(async {
            let mut pdf = b"%PDF-1.7\n<pdfaid:part>2</pdfaid:part><pdfaid:conformance>U</pdfaid:conformance>\n".to_vec();
            pdf.resize(1200, b' ');
            pdf.extend_from_slice(b"\n%%EOF\n");
            let sha256_hex = hex::encode(Sha256::digest(&pdf));
            Ok(StatutoryPdfArtifact {
                pdf_bytes: pdf,
                sha256_hex,
                profile: "PDF/A-2u".into(),
                render_duration_ms: 1,
            })
        })
    }
    fn export_tabular_xlsx<'a>(
        &'a self,
        _: &'a TabularExportSpec,
        _: &'a [Vec<String>],
    ) -> BoxFuture<'a, std::result::Result<Vec<u8>, ProblemDetails>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

fn id(p: &str) -> std::result::Result<String, Error> {
    Ok(PrefixedUlid::generate(p)?.to_string())
}
fn money(n: i64) -> Value {
    json!({"minor": n.to_string(), "currency": "RUB"})
}
fn run_cmd(
    db: &Connection,
    ctx: &TenantCtx,
    key: &str,
    p: &Value,
    kr: Option<&dyn ExternalRetentionKeyringPort>,
) -> std::result::Result<Value, ProblemDetails> {
    let mut c = ctx.clone();
    c.correlation_id = CommandReceiptId::generate();
    let h = PayrollHandler::for_local_core(HrVaultKeys::derive_from_host_secret(&[7; 32]));
    let r = dispatch_with_keyring(
        Some(&h),
        db,
        &c,
        key,
        p,
        c.correlation_id.as_str(),
        NOW_SECS * 1000,
        kr,
    )?
    .ok_or_else(|| db_err("missing receipt"))?;
    serde_json::from_str(&r).map_err(db_err)
}

fn seed_full_env(
    db: &Connection,
    ctx: &mut TenantCtx,
    policy: Value,
) -> std::result::Result<(), Error> {
    let org = ctx.org_id.as_str();
    db.execute(
        "UPDATE core_organization SET tenant_account_id=?2 WHERE id=?1",
        params![org, ctx.tenant_id.as_str()],
    )?;
    db.execute("INSERT OR IGNORE INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES(?1,?2,1,'B','b',1,'/')", params![org, DIR_B])?;
    crate::adapters::coa::apply_coa_dimensions_migration(db)?;
    crate::adapters::journal::apply_journal_migration(db)?;
    crate::apply_settlement_migration(db)?;
    apply_sqlite_licensing_migrations(db)?;
    db.execute_batch(SQLITE_PII_AUDIT_DDL)?;
    for code in [
        "20.01",
        "26",
        "44",
        "70",
        "70.01",
        "70.retro_advance",
        "76.41",
        "wages",
        "68.01.00110",
        "69.09",
        "69.11",
    ] {
        let acc = id("acc")?;
        db.execute("INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES(?1,?2,1,?3,'RSBU','active_passive','RUB','2026-01-01')", params![org, acc, code])?;
        db.execute("INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES(?1,?2,1,?3,?4,'balance','active_passive',TRUE,'{}','/','2026-01-01',1)", params![org, id("acv")?, acc, code])?;
    }
    db.execute("INSERT INTO fin_statutory_policy_version(org_id,id,valid_from,recorded_at,policy_jcs) VALUES(?1,?2,'2026-01-01',1,?3)", params![org, id("pol")?, policy.to_string()])?;
    let rel = aifina_pack_ru_pack_builder::release_candidate::prepare_release(
        "2026.11.0",
        b"payroll-p115-test".to_vec(),
    )?;
    let (_, pack) = rel.parse()?;
    let (pkg, jur) = (id("pkg")?, id("jur")?);
    db.execute("INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) VALUES(?1,0,'1','stable','statutory',2,'{}',?2,'tax_pack')", params![pkg, "a".repeat(64)])?;
    db.execute("INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from) VALUES(?1,'ZZ','COUNTRY','Test','RUB','2020-01-01')", [&jur])?;
    db.execute("INSERT INTO tax_pack_install(org_id,id,tenant_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,module_bytes,trust_state_jcs) VALUES(?1,?2,?3,'payroll',?4,'1.0.0',?5,'verified','ACTIVE',1,?6,?8,?7,X'01',?9,'{}')",
        params![org, id("tax")?, ctx.tenant_id.as_str(), jur, "a".repeat(64), pkg, serde_json::to_string(&pack)?, std::str::from_utf8(&rel.manifest)?, rel.module])?;
    let key = test_signing_key();
    let mut keys = aifina_licensing::TrustedKeyRing::empty();
    keys.insert("axioma-lic-ed25519-2026-q4", key.verifying_key());
    let store = SqliteEntitlementStore::try_new(SqliteLicensingConfig {
        verifying_keys: keys,
        custom_schema_json: None,
        local_instance_id: None,
        local_hw_traits: None,
    })?;
    let signed: Value = serde_json::from_str(&signed_license(&key)?)?;
    store
        .activate_axlic_on_conn(db, ctx, &signed["envelope"].to_string(), NOW_SECS)
        .map_err(|e| format!("{e:?}"))?;
    store
        .enforce_command_on_conn(db, org, "payroll.tranche.post", &Value::Null, NOW_SECS)
        .map_err(|e| format!("{e:?}"))?;
    ctx.visible_direction_ids = "*".into();
    Ok(())
}

#[tokio::test]
async fn withdrawal_preserves_archive() -> std::result::Result<(), Error> {
    let dir = tempfile::tempdir()?;
    let db_dir = dir.path().join("db");
    std::fs::create_dir_all(&db_dir)?;
    let kr = Arc::new(FileExternalRetentionKeyring::open_outside_db_dir(
        dir.path().join("kr.json"),
        &db_dir,
    )?);
    let cas = Arc::new(LocalVaultCasAdapter::new(
        dir.path().join("cas"),
        [9; 32].into(),
    )?);
    let conn = Connection::open(db_dir.join("vault.db"))?;
    conn.execute_batch("PRAGMA foreign_keys = ON; BEGIN IMMEDIATE;")?;
    for spec in aifina_schema_gen::baseline_table_specs() {
        conn.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(&spec)?)?;
    }
    crate::apply_month_close_migration(&conn)?;
    conn.execute_batch(aifina_org::SQLITE_STRICT_PII_VAULT_DDL)?;
    conn.execute_batch("COMMIT;")?;
    let store = Arc::new(SqlitePiiVaultStore::new(conn)?);
    let ctx = TenantCtx {
        tenant_id: aifina_core::TenantId::generate(),
        org_id: OrgId::generate(),
        actor_id: aifina_core::ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: aifina_core::SessionId::generate(),
        active_role_id: "owner".into(),
        policy_epoch: 1,
        staff_epoch: 0,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
    };
    let org = ctx.org_id.as_str();
    let hire_p = json!({
        "signedEventId": "ord-h1", "signedOrderDate": "2026-03-06", "hiredOn": "2026-03-10",
        "directionId": DIR_A, "snilsRaw": "11223344595", "fullNamePii": "Ivanov Ivan",
        "operationalContactPii": "+79990001122", "employmentKind": "PRIMARY_TD"
    });
    let (emp_id, subj_id, vault_id, snils_hmac, old_slot, old_wrapped, reg_fp): (String, String, String, String, SubjectKeySlotRef, Vec<u8>, String) = store.with_conn(|db| {
        db.execute_batch("BEGIN IMMEDIATE;").map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        let jur = PrefixedUlid::generate("jur").map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,1,'Co',?2,'RUB','LEGAL_ENTITY',1,'ACTIVE','{}')", params![org, jur.as_str()]).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        db.execute("INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES(?1,?2,1,'A','a',1,'/')", params![org, DIR_A]).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        db.execute("INSERT INTO ref_production_calendar(id,jurisdiction_id,created_at,valid_from,recorded_at,cal_date,day_kind,year,legal_source_id) VALUES(?1,?2,1,'2026-01-01',1,'2026-03-07','SHORTENED',2026,?3)",
            params![PrefixedUlid::generate("cal").map_err(|e| PiiVaultError::Storage(e.to_string()))?.as_str(), jur.as_str(), PrefixedUlid::generate("src").map_err(|e| PiiVaultError::Storage(e.to_string()))?.as_str()]).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        // Missing external custody fails closed before writing any PII.
        let no_kr = run_cmd(db, &ctx, "hr.order.hire", &hire_p, None);
        assert_eq!(no_kr.err().map(|e| e.status), Some(503));
        let h = run_cmd(db, &ctx, "hr.order.hire", &hire_p, Some(kr.as_ref())).map_err(|e| PiiVaultError::Storage(e.detail))?;
        let emp = h["employmentId"].as_str().ok_or_else(|| PiiVaultError::Storage("emp".into()))?.to_owned();
        let pid = h["personId"].as_str().ok_or_else(|| PiiVaultError::Storage("pid".into()))?.to_owned();
        let (vid, sid, hmac): (String, String, String) = db.query_row("SELECT id,subject_id,snils_hmac_sha256_hex FROM hr_pii_vault WHERE org_id=?1", [org], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        let (bucket, wrapped): (String, Vec<u8>) = db.query_row("SELECT retention_bucket_id,wrapped_dek_blob FROM pii_vault_key WHERE org_id=?1 AND subject_id=?2 AND key_slot='OPT_OPERATIONAL_DEK'", params![org, &sid], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        db.execute("INSERT INTO pay_calc_register(id,org_id,person_id,employment_id,direction_id,in_period_month,for_period_month,for_start_date,for_end_date,component_code,priority_band,pit_income_code,pit_base_group,worked_days_milli,amount_minor,created_at) VALUES(?1,?2,?3,?4,?5,'2026-03','2026-03','2026-03-01','2026-03-31','SALARY',10,'2000','RES_MAIN_5STEP',10000,100000,1)",
            params![PrefixedUlid::generate("pcr").map_err(|e| PiiVaultError::Storage(e.to_string()))?.as_str(), org, pid, &emp, DIR_A]).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        let fp: String = db.query_row("SELECT id||':'||CAST(amount_minor AS TEXT) FROM pay_calc_register WHERE org_id=?1", [org], |r| r.get(0)).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        run_cmd(db, &ctx, "hr.order.terminate", &json!({"employmentId": &emp, "signedEventId": "ord-t1", "signedOrderDate": "2026-03-06", "terminatedOn": "2026-03-11"}), Some(kr.as_ref())).map_err(|e| PiiVaultError::Storage(e.detail))?;
        let reveal_err = reads::query(db, &ctx, "hr.pii_vault.reveal", &json!({"vaultId": &vid}), NOW_SECS * 1000);
        assert_eq!(reveal_err.err().map(|e| e.status), Some(403));
        db.execute_batch("COMMIT;").map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        let slot = SubjectKeySlotRef::new(org, &bucket, &sid, "OPT_OPERATIONAL_DEK");
        Ok((emp, sid, vid, hmac, slot, wrapped, fp))
    })?;
    let _ = (emp_id, vault_id);
    let sk = SigningKey::from_bytes(&[42; 32]);
    let svc = PiiVaultService::new(
        Arc::clone(&store),
        kr.clone(),
        Arc::new(TestPdfRenderer),
        cas,
        sk.clone(),
        Rkn179EntityDetails {
            legal_name: "Test LLC".into(),
            inn: "7707083893".into(),
            address: "Moscow".into(),
        },
        None,
        Rkn179SignerEvidenceMode::PseudonymousOfficialRoleId,
    );
    let authz = PiiVaultAuthzContext {
        org_id: ctx.org_id.clone(),
        actor_id: ctx.actor_id.as_str().into(),
        actor_kind: ActorKind::Human,
        can_read_subject: true,
        can_read_statutory_archive: true,
        can_shred_subject: true,
        human_proof: Some(HumanActorProof {
            actor_user_id: ctx.actor_id.clone(),
            session_id: ctx.session_id.clone(),
            proof_token: "mfa-ok".into(),
            issued_at_epoch_seconds: NOW_SECS,
            max_age_seconds: 300,
        }),
        now_epoch_secs: NOW_SECS,
    };
    let signers = vec![Rkn179Signer::from_verifying_key(
        ctx.actor_id.as_str(),
        None,
        "DPO",
        &sk.verifying_key(),
    )];
    assert!(matches!(
        svc.read_subject_pii(
            &authz,
            &OperationalReadRequest {
                subject_id: subj_id.clone(),
                cipher_slot: CipherSlot::OperationalPii,
                correlation_id: "c1".into()
            }
        )
        .await,
        Err(PiiVaultError::Forbidden(_))
    ));
    let out1 = svc
        .withdraw_consent(&authz, &subj_id, signers.clone(), "corr-w1", None)
        .await?;
    assert_eq!(out1.act.destroyed_slot, DestructionSlot::OptOperationalDek);
    let out2 = svc
        .withdraw_consent(&authz, &subj_id, signers, "corr-w2", None)
        .await?;
    assert!(out2.idempotent_replay && out2.act.id == out1.act.id);
    assert!(PiiEnvelopeCrypto::unwrap_dek_external(kr.as_ref(), &old_slot, &old_wrapped).is_err());
    let arch = svc
        .read_statutory_archive_pii(
            &authz,
            &ArchiveReadRequest {
                subject_id: subj_id.clone(),
                statutory_purpose: StatutoryArchivePurpose::Archive125FzInspection,
                correlation_id: "c2".into(),
            },
        )
        .await?;
    let arch_s = String::from_utf8(arch.to_vec())?;
    assert!(
        arch_s.contains("Ivanov Ivan")
            && arch_s.contains("11223344595")
            && !arch_s.contains("+79990001122")
    );
    store.with_conn(|db| {
        let (hmac2, op_null, state, acts, fp2): (String, bool, String, i64, String) = db.query_row(
            "SELECT v.snils_hmac_sha256_hex, v.operational_pii_ciphertext IS NULL, v.archive_lock_state, \
             (SELECT COUNT(*) FROM pii_vault_destruction_act WHERE org_id=?1), \
             (SELECT id||':'||CAST(amount_minor AS TEXT) FROM pay_calc_register WHERE org_id=?1) \
             FROM hr_pii_vault v WHERE v.org_id=?1 AND v.subject_id=?2",
            params![org, &subj_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        ).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
        assert!(hmac2 == snils_hmac && op_null && state == "ARCHIVED_LOCKED_125FZ_50Y" && acts == 1 && fp2 == reg_fp);
        Ok(())
    })?;
    Ok(())
}

#[tokio::test]
async fn summary_posts_once_and_audits_detail() -> std::result::Result<(), Error> {
    let (dir, host, mut ctx) = fixture().await?;
    let kr = FileExternalRetentionKeyring::open_outside_db_dir(
        dir.path().join("kr.json"),
        &dir.path().join("db"),
    )?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    seed_full_env(
        db,
        &mut ctx,
        json!({"payrollAccounts":{"RSBU":{"payable":{"code":"70"},"expense":{"code":"20.01"}}}}),
    )?;
    let org = ctx.org_id.as_str();
    let mut hired = Vec::new();
    for (i, (snils, d)) in [
        ("11223344595", DIR_A),
        ("11223344696", DIR_A),
        ("11223344797", DIR_B),
    ]
    .into_iter()
    .enumerate()
    {
        let h = run_cmd(
            db,
            &ctx,
            "hr.order.hire",
            &json!({
                "signedEventId": format!("s-{i}"), "signedOrderDate": "2026-03-06", "hiredOn": "2026-03-10",
                "directionId": d, "snilsRaw": snils, "fullNamePii": format!("Emp {i}"), "employmentKind": "PRIMARY_TD"
            }),
            Some(&kr),
        )?;
        hired.push((
            h["personId"].as_str().ok_or("pid")?.to_owned(),
            h["employmentId"].as_str().ok_or("eid")?.to_owned(),
            d,
        ));
    }
    for (p, e, d) in &hired[..2] {
        db.execute("INSERT INTO pay_calc_register(id,org_id,person_id,employment_id,direction_id,in_period_month,for_period_month,for_start_date,for_end_date,component_code,priority_band,pit_income_code,pit_base_group,worked_days_milli,amount_minor,created_at) VALUES(?1,?2,?3,?4,?5,'2026-06','2026-06','2026-06-01','2026-06-30','SALARY',10,'2000','RES_MAIN_5STEP',20000,4000000,1)",
            params![id("pcr")?, org, p, e, *d])?;
    }
    let req = json!({"operation": "post_summary", "inPeriodMonth": "2026-06"});
    assert_eq!(
        run_cmd(db, &ctx, "payroll.run.post", &req, Some(&kr))
            .err()
            .map(|e| e.status),
        Some(403)
    );
    let prior_post = run_cmd(
        db,
        &ctx,
        "payroll.run.post",
        &json!({
            "personId": &hired[2].0, "employmentId": &hired[2].1, "inPeriodMonth": "2026-06", "forPeriodMonth": "2026-06",
            "forStartDate": "2026-06-01", "forEndDate": "2026-06-30", "kind": "ONE_TIME_BONUS",
            "currency": "RUB", "costAccountCode": "20.01", "flatGross": money(4_000_000)
        }),
        Some(&kr),
    )?;
    assert!(
        !prior_post["entryIds"]
            .as_array()
            .ok_or("entries")?
            .is_empty()
    );
    let r1 = run_cmd(db, &ctx, "payroll.run.post", &req, Some(&kr))?;
    let r2 = run_cmd(db, &ctx, "payroll.run.post", &req, Some(&kr))?;
    assert_eq!(r1, r2);
    assert_eq!(r1["total"], money(8_000_000));
    assert_eq!(r1["linkCount"], json!(2));
    let eid = r1["entryIds"][0].as_str().ok_or("summary entry")?;
    let (legs, null_party, sens_links): (i64, i64, i64) = db.query_row(
        "SELECT (SELECT COUNT(*) FROM fin_journal_line WHERE org_id=?1 AND entry_id=?2 AND amount_minor=8000000), \
         (SELECT COUNT(*) FROM fin_journal_line WHERE org_id=?1 AND entry_id=?2 AND party_id IS NULL AND direction_id IS NULL), \
         (SELECT COUNT(*) FROM pay_gl_subledger_link WHERE org_id=?1 AND journal_entry_id=?2 AND is_sensitive)",
        params![org, eid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    assert_eq!((legs, null_party, sens_links), (2, 2, 2));
    let det = reads::query(
        db,
        &ctx,
        "payroll.register.read",
        &json!({"inPeriodMonth": "2026-06"}),
        NOW_SECS * 1000,
    )?;
    assert_eq!(det.data["rows"].as_array().map(Vec::len), Some(3));
    let aud_cnt: i64 = db.query_row("SELECT row_count FROM authz_read_audit WHERE org_id=?1 AND resource_type='pay_calc_register'", [org], |r| r.get(0))?;
    assert_eq!(aud_cnt, 3);
    db.execute_batch("CREATE TRIGGER trg_fail_audit BEFORE INSERT ON authz_read_audit BEGIN SELECT RAISE(ABORT, 'audit down'); END;")?;
    let fail = reads::query(
        db,
        &ctx,
        "payroll.register.read",
        &json!({"inPeriodMonth": "2026-06"}),
        NOW_SECS * 1000,
    );
    assert_eq!(fail.err().map(|e| e.status), Some(503));
    tx.commit()?;
    Ok(())
}

#[tokio::test]
async fn payout_applies_orders_once() -> std::result::Result<(), Error> {
    let (dir, host, mut ctx) = fixture().await?;
    let kr = FileExternalRetentionKeyring::open_outside_db_dir(
        dir.path().join("kr.json"),
        &dir.path().join("db"),
    )?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    seed_full_env(
        db,
        &mut ctx,
        json!({
            "payrollAccounts": {"RSBU": {"payable": {"code": "wages"}}},
            "payrollGarnishment": {"regionalPm": money(2_894_000)}
        }),
    )?;
    let org = ctx.org_id.as_str();
    let h = run_cmd(
        db,
        &ctx,
        "hr.order.hire",
        &json!({
            "signedEventId": "ord-g1", "signedOrderDate": "2026-03-06", "hiredOn": "2026-03-10",
            "directionId": DIR_A, "snilsRaw": "11223344595", "fullNamePii": "Petrov Petr", "employmentKind": "PRIMARY_TD"
        }),
        Some(&kr),
    )?;
    let (pid, eid) = (
        h["personId"].as_str().ok_or("pid")?,
        h["employmentId"].as_str().ok_or("eid")?,
    );
    let party = id("pty")?;
    db.execute("INSERT INTO party_party(id,org_id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES(?1,?2,1,'person','Claimant','claimant','{}',1,0,'/')", params![&party, org])?;
    db.execute("INSERT INTO pay_calc_register(id,org_id,person_id,employment_id,direction_id,in_period_month,for_period_month,for_start_date,for_end_date,component_code,priority_band,pit_income_code,pit_base_group,worked_days_milli,amount_minor,created_at) VALUES(?1,?2,?3,?4,?5,'2026-03','2026-03','2026-03-01','2026-03-31','SALARY',10,'2000','RES_MAIN_5STEP',20000,5000000,1)",
        params![id("pcr")?, org, pid, eid, DIR_A])?;
    let o1 = run_cmd(
        db,
        &ctx,
        GARNISH_REGISTER,
        &json!({
            "personId": pid, "directionId": DIR_A, "recipientPartyId": &party, "writNumber": "WRIT-1",
            "basisRef": "Court Order 1", "claimKind": "ALIMONY_CHILDREN", "shareBps": 5000,
            "preserveSubsistencePm": false, "initialDebt": money(1_450_000)
        }),
        Some(&kr),
    )?;
    let o2 = run_cmd(
        db,
        &ctx,
        GARNISH_REGISTER,
        &json!({
            "personId": pid, "directionId": DIR_A, "recipientPartyId": &party, "writNumber": "WRIT-2",
            "basisRef": "Court Order 2", "claimKind": "GENERAL_DEBT", "shareBps": 5000,
            "preserveSubsistencePm": true, "initialDebt": money(5_000_000)
        }),
        Some(&kr),
    )?;
    let mut pay = json!({
        "employmentId": eid, "payoutId": id("pay")?, "accrualMonth": "2026-03",
        "cashDate": "2026-03-15", "actual": money(5_000_000), "kind": "FINAL_H2", "incomeCode": "1"
    });
    let r1 = run_cmd(db, &ctx, "payroll.tranche.post", &pay, Some(&kr))?;
    let r2 = run_cmd(db, &ctx, "payroll.tranche.post", &pay, Some(&kr))?;
    assert_eq!(r1, r2);
    assert_eq!(r1["net"], money(4_350_000));
    assert_eq!(r1["garnishment"]["totalWithheld"], money(1_456_000));
    assert_eq!(r1["garnishment"]["payable"], money(2_894_000));
    assert_eq!(r1["garnishment"]["field20"], json!("1"));
    assert_eq!(r1["garnishment"]["field24"], json!("//ВЗС//14560-00//"));
    pay["actual"] = money(4_999_999);
    assert_eq!(
        run_cmd(db, &ctx, "payroll.tranche.post", &pay, Some(&kr))
            .err()
            .map(|e| e.status),
        Some(409)
    );
    let (rem1, st1): (i64, String) = db.query_row(
        "SELECT remaining_debt_minor,status FROM pay_garnishment_order WHERE org_id=?1 AND id=?2",
        params![org, o1["orderId"].as_str()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let (rem2, st2): (i64, String) = db.query_row(
        "SELECT remaining_debt_minor,status FROM pay_garnishment_order WHERE org_id=?1 AND id=?2",
        params![org, o2["orderId"].as_str()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(
        (rem1, st1.as_str(), rem2, st2.as_str()),
        (0, "COMPLETED", 4_994_000, "ACTIVE")
    );
    let (logs, regs, gl_fssp): (i64, i64, i64) = db.query_row(
        "SELECT (SELECT COUNT(*) FROM pay_fssp_withholding_log WHERE org_id=?1), \
         (SELECT COUNT(*) FROM pay_bank_salary_registry WHERE org_id=?1 AND income_code_20='1' AND field_24_vzs='//ВЗС//14560-00//' AND remitted_on IS NULL), \
         (SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=?1 AND is_sensitive_entry AND description LIKE 'FSSP garnishment %')",
        [org], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    assert_eq!((logs, regs, gl_fssp), (2, 1, 1));
    tx.commit()?;
    Ok(())
}
