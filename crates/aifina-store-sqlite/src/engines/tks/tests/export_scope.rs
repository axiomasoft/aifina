//! Scope, integrity, historical replay, and archive isolation tests for `ru.tks.export`.

use super::*;
use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantId};
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn actor(role: &str, org_num: u64, dirs: &str) -> TenantCtx {
    TenantCtx {
        tenant_id: TenantId::from_parts(0, 0, 1),
        org_id: OrgId::from_parts(0, 0, org_num),
        actor_id: ActorId::from_parts(0, 0, 1),
        session_id: SessionId::from_parts(0, 0, 1),
        actor_kind: ActorKind::Human,
        active_role_id: role.into(),
        staff_epoch: 1,
        policy_epoch: 1,
        visible_direction_ids: dirs.into(),
        read_sensitive: false,
        correlation_id: CommandReceiptId::from_parts(0, 0, 1),
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

#[tokio::test]
async fn export_enforces_scope_integrity_history_and_archive_isolation() -> TestResult {
    use crate::adapters::tax::{query_in_tx, transaction::Transaction};
    use crate::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
    use zeroize::Zeroizing;

    let folder = tempfile::tempdir()?;
    let host = SqliteLifecycleHost::open(
        folder.path().join("export_scope.db"),
        &Zeroizing::new([48; 32]),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    crate::adapters::apply_data_plane_migrations(db)?;

    let owner = actor("owner", 1, "*");
    let org = owner.org_id.as_str();
    let org_b = OrgId::from_parts(0, 0, 2);
    let tenant = owner.tenant_id.as_str();
    let jur = "jur_01J00000000000000000000041";
    let reg = "reg_01J00000000000000000000041";
    let pkg = "pkg_01J00000000000000000000041";
    let pack = "tpi_01J00000000000000000000041";
    let unit = "tfu_01J00000000000000000000041";
    let r1_locked = "tax_01J00000000000000000000041";
    let r2_ready = "tax_01J00000000000000000000042";
    let r2_refused = "tax_01J00000000000000000000043";
    let r2_draft = "tax_01J00000000000000000000044";
    let r2_tampered = "tax_01J00000000000000000000045";
    let archive_id = "tax_01J00000000000000000000046";

    let xsd = r#"<?xml version="1.0" encoding="UTF-8"?><xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="Файл" type="xs:anyType"/></xs:schema>"#;
    let xsd_sha = hex::encode(Sha256::digest(xsd.as_bytes()));
    let pack_data = json!({
        "rules": [],
        "accounts": {},
        "presets": [],
        "coverage": {},
        "forms": {
            "KND1151001": {
                "schema": "knd1151001_5_12.xsd",
                "version": "5.12",
                "procedure": "vat",
                "controls": {}
            }
        },
        "schemas": { "knd1151001_5_12.xsd": xsd }
    })
    .to_string();
    let pack_sha = "a".repeat(64);
    let rule_sha = "b".repeat(64);
    let make_xml = |tag: &str, amount: i64| -> Vec<u8> {
        let utf8 = format!(
            "<?xml version=\"1.0\" encoding=\"windows-1251\"?>\
             <Файл ИдФайл=\"NO_NDS_7701_7701_7707083893770701001_20261231_{tag}\" ВерсФорм=\"5.12\">\
               <Документ КНД=\"1151001\" КодНО=\"7701\" СумНал=\"{amount}\">\
                 <СвНП><НПЮЛ ИННЮЛ=\"7707083893\"/></СвНП>\
                 <Подписант ПрПодп=\"1\"/>\
               </Документ>\
             </Файл>"
        );
        let (bytes, _, _) = encoding_rs::WINDOWS_1251.encode(&utf8);
        bytes.into_owned()
    };
    let xml_r1 = make_xml("R1", 90_000);
    let xml_r2 = make_xml("R2", 102_400);
    let sha_r1 = hex::encode(Sha256::digest(&xml_r1));
    let sha_r2 = hex::encode(Sha256::digest(&xml_r2));

    for o in [org, org_b.as_str()] {
        db.execute(
            "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
             VALUES(?1,?2,0,'Books','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
            (o, tenant),
        )?;
    }
    db.execute(
        "INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind)
         VALUES(?1,1,'1.0.0','stable','ru',1,'{}',?2,'TAX')",
        (pkg, &pack_sha),
    )?;
    db.execute(
        "INSERT INTO tax_jurisdiction(id,iso_code,level,name,currency_code,valid_from)
         VALUES(?1,'RU','COUNTRY','RU','RUB','2020-01-01')",
        [jur],
    )?;
    db.execute(
        "INSERT INTO tax_pack_install(id,tenant_id,org_id,pack_code,jurisdiction_id,semver,content_sha256,signature_ed25519,status,installed_at_ms,package_id,manifest_jcs,pack_data_jcs,pack_bytes,trust_state_jcs)
         VALUES(?1,?2,?3,'ru-base',?4,'1.0.0',?5,'sig','ACTIVE',1,?6,'{}',?7,X'01','{}')",
        (pack, tenant, org, jur, &pack_sha, pkg, &pack_data),
    )?;
    db.execute(
        "INSERT INTO tax_regime(id,created_at,code,name_i18n,payer_kinds,compatible_with,org_id,pack_install_id,jurisdiction_id,name,tax_family,accounting_basis,deduction_mode,filing_cadence,valid_from,recorded_at_ms,config_json)
         VALUES(?1,1,'VAT','{}','[]','[]',?2,?3,?4,'VAT','INDIRECT_VAT_GST','ACCRUAL','FULL_CREDIT','QUARTERLY','2020-01-01',1,'{}')",
        (reg, org, pack, jur),
    )?;
    db.execute(
        "INSERT INTO tax_filing_unit(id,tenant_id,org_id,jurisdiction_id,regime_id,reporting_currency,reporting_exponent,effective_from,recorded_at_ms,coa_profile_ref)
         VALUES(?1,?2,?3,?4,?5,'RUB',2,'2026-01-01',1,'rsbu')",
        (unit, tenant, org, jur, reg),
    )?;
    let insert_snap = |id: &str,
                       file_id: &str,
                       status: &str,
                       refusals: i64,
                       recorded_sha: &str,
                       payload: &[u8]|
     -> TestResult {
        db.execute(
            "INSERT INTO tax_return_snapshot(id,org_id,filing_unit_id,form_code,reporting_period,status,cel_critical_refusal_count,pack_id,pack_sha256,rule_snapshot_hash,regional_overlays_jcs,engine_version,xsd_sha256,cel_rules_sha256,knowledge_cutoff_at,input_snapshot_jcs,input_snapshot_sha256,exported_stale_pack)
             VALUES(?1,?2,?3,'KND1151001','2026-12',?4,?5,?6,?7,?8,'[]','0.1.0',?9,?10,100,'{}',?11,0)",
            (id, org, unit, status, refusals, pack, &pack_sha, &rule_sha, &xsd_sha, &rule_sha, &rule_sha),
        )?;
        db.execute(
            "INSERT INTO tax_return_file(id,org_id,snapshot_id,encoding,content_sha256,payload)
             VALUES(?1,?2,?3,'windows-1251',?4,?5)",
            (file_id, org, id, recorded_sha, payload),
        )?;
        Ok(())
    };
    insert_snap(
        r1_locked,
        "txf_01J00000000000000000000041",
        "FILED_LOCKED",
        0,
        &sha_r1,
        &xml_r1,
    )?;
    insert_snap(
        r2_ready,
        "txf_01J00000000000000000000042",
        "READY_FOR_SIGN",
        0,
        &sha_r2,
        &xml_r2,
    )?;
    insert_snap(
        r2_refused,
        "txf_01J00000000000000000000043",
        "REJECTED",
        1,
        &sha_r2,
        &xml_r2,
    )?;
    insert_snap(
        r2_draft,
        "txf_01J00000000000000000000044",
        "DRAFT_CHECKED",
        0,
        &sha_r2,
        &xml_r2,
    )?;
    insert_snap(
        r2_tampered,
        "txf_01J00000000000000000000045",
        "READY_FOR_SIGN",
        0,
        &sha_r1,
        &xml_r2,
    )?;
    db.execute(
        "INSERT INTO sys_outbox(event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms)
         VALUES(?1,?2,'ru.tks.archive.prepared','{\"packageB64\":\"AQID\"}','PENDING',1,1)",
        (archive_id, org),
    )?;

    let mut store = Transaction(db);
    let export = async |db: &mut Transaction<'_>,
                        ctx: &TenantCtx,
                        body: Value|
           -> Result<Value, ProblemDetails> {
        Ok(query_in_tx(db, ctx, "ru.tks.export", &body, 1000, true)
            .await?
            .data)
    };

    // 1. Export READY_FOR_SIGN R2 matches XML/PDF bytes and never grants signing or archive rights.
    let v_r2 = export(
        &mut store,
        &owner,
        json!({"returnId": r2_ready, "expectedContentSha256": sha_r2}),
    )
    .await?;
    assert_eq!(v_r2["aggregateId"], r2_ready);
    assert_eq!(v_r2["status"], "READY_FOR_SIGN");
    assert_eq!(v_r2["contentSha256"], sha_r2);
    assert_eq!(v_r2["historical"], false);
    assert_eq!(v_r2["signingAllowed"], false);
    assert_eq!(v_r2["archiveAccess"], false);
    assert_eq!(v_r2["xmlB64"], STANDARD.encode(&xml_r2));
    let pdf_r2 = STANDARD.decode(v_r2["pdfB64"].as_str().ok_or("missing pdfB64")?)?;
    assert!(pdf_r2.starts_with(b"%PDF-"));
    assert!(
        pdf_r2.windows(xml_r2.len()).any(|w| w == xml_r2.as_slice()),
        "PDF/A-3u must embed exact R2 XML bytes"
    );

    // 2. Historical FILED_LOCKED R1 is readable without preparing a signature or reverting status.
    let v_r1 = export(
        &mut store,
        &owner,
        json!({"returnId": r1_locked, "expectedContentSha256": sha_r1}),
    )
    .await?;
    assert_eq!(v_r1["aggregateId"], r1_locked);
    assert_eq!(v_r1["status"], "FILED_LOCKED");
    assert_eq!(v_r1["contentSha256"], sha_r1);
    assert_eq!(v_r1["historical"], true);
    assert_eq!(v_r1["signingAllowed"], false);
    assert_eq!(v_r1["archiveAccess"], false);
    assert!(
        v_r1.get("digestToSign").is_none(),
        "historical export must not prepare a new signature digest"
    );
    assert_eq!(v_r1["xmlB64"], STANDARD.encode(&xml_r1));
    let pdf_r1 = STANDARD.decode(v_r1["pdfB64"].as_str().ok_or("missing pdfB64")?)?;
    assert!(pdf_r1.windows(xml_r1.len()).any(|w| w == xml_r1.as_slice()));

    // Repeated R1 export after R2 stays identical and R1 remains FILED_LOCKED.
    let v_r1_repeat = export(&mut store, &owner, json!({"returnId": r1_locked})).await?;
    assert_eq!(v_r1_repeat, v_r1);
    let r1_status = store
        .rows(
            "SELECT status FROM tax_return_snapshot WHERE org_id=$1 AND id=$2",
            vec![org.into(), r1_locked.into()],
        )
        .await?;
    assert_eq!(r1_status[0]["status"], "FILED_LOCKED");

    // Prepare on FILED_LOCKED remains strictly blocked.
    let prep_r1 = query_in_tx(
        &mut store,
        &owner,
        "ru.tks.prepare",
        &json!({"returnId": r1_locked}),
        1000,
        true,
    )
    .await
    .expect_err("prepare must reject FILED_LOCKED");
    assert_eq!(prep_r1.code, "aifina.tax.ks_critical_refusal");
    assert_eq!(prep_r1.status, 422);

    // 3. Refused, draft, tampered, and substituted snapshots fail closed without partial output.
    for blocked in [r2_refused, r2_draft] {
        let err = export(&mut store, &owner, json!({"returnId": blocked}))
            .await
            .expect_err("non-exportable snapshot must fail");
        assert_eq!(err.code, "aifina.tax.ks_critical_refusal");
        assert_eq!(err.status, 422);
    }
    let err_tamper = export(&mut store, &owner, json!({"returnId": r2_tampered}))
        .await
        .expect_err("tampered payload must fail");
    assert_eq!(err_tamper.code, "aifina.tax.invalid_input");
    assert_eq!(err_tamper.status, 422);
    let err_sub = export(
        &mut store,
        &owner,
        json!({"returnId": r2_ready, "expectedContentSha256": sha_r1}),
    )
    .await
    .expect_err("M1/R1 digest substituted for R2 must fail");
    assert_eq!(err_sub.code, "aifina.tax.return_binding_mismatch");
    assert_eq!(err_sub.status, 409);

    // 4. Partial direction scope and unauthorized roles fail closed with 403.
    for partial in ["dir_a", ""] {
        let scoped = actor("chief_accountant", 1, partial);
        let err = export(&mut store, &scoped, json!({"returnId": r2_ready}))
            .await
            .expect_err("partial direction scope must be denied");
        assert_eq!(err.code, "aifina.authz.access_denied");
        assert_eq!(err.status, 403);
    }
    for role in ["primary_accountant", "bank_treasury_operator", "org_admin"] {
        let ctx = actor(role, 1, "*");
        let err = export(&mut store, &ctx, json!({"returnId": r2_ready}))
            .await
            .expect_err("role lacking full form export capability must be denied");
        assert_eq!(err.code, "aifina.authz.access_denied");
        assert_eq!(err.status, 403);
    }

    // 5. Foreign org link and archive prepared ID never leak data or open the archive.
    let foreign_b = actor("owner", 2, "*");
    let err_foreign = export(&mut store, &foreign_b, json!({"returnId": r2_ready}))
        .await
        .expect_err("foreign org link must fail");
    assert_eq!(err_foreign.status, 422);
    let err_unregistered = actor("owner", 9, "*");
    let err_unreg = export(&mut store, &err_unregistered, json!({"returnId": r2_ready}))
        .await
        .expect_err("unregistered org must fail");
    assert_eq!(err_unreg.status, 403);
    let err_archive = export(&mut store, &owner, json!({"returnId": archive_id}))
        .await
        .expect_err("archive prepared ID must not be exported as a report");
    assert_eq!(err_archive.status, 422);

    // 6. Export grants neither signing nor archive export rights; zero submissions queued.
    let owner_mask = aifina_authz::PersonaId::Owner.spec().ability_mask;
    let sign_bit = aifina_authz::lookup_ability("tax.declaration.sign_submit")
        .ok_or("missing sign_submit")?
        .bit_index;
    let archive_bit = aifina_authz::lookup_ability("doc.archive.export_93nk")
        .ok_or("missing archive export")?
        .bit_index;
    assert!(!owner_mask.contains_bit(sign_bit));
    assert!(!owner_mask.contains_bit(archive_bit));

    let submit_err = approval::check(SUBMIT, &owner, &json!({"returnId": r2_ready}), 1000)
        .expect_err("export must not grant signing approval");
    assert_eq!(submit_err.status, 403);
    let queued = store
        .rows(
            "SELECT CAST(COUNT(*) AS TEXT) AS cnt FROM ru_tax_submission_outbox WHERE org_id=$1",
            vec![org.into()],
        )
        .await?;
    assert_eq!(queued[0]["cnt"], "0");
    let outbox_rows = store
        .rows(
            "SELECT CAST(COUNT(*) AS TEXT) AS cnt FROM sys_outbox WHERE org_id=$1 AND topic=$2",
            vec![org.into(), TOPIC.into()],
        )
        .await?;
    assert_eq!(outbox_rows[0]["cnt"], "0");

    Ok(())
}
