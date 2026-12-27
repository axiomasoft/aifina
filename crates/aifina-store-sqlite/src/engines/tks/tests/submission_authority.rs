//! Test both packagers, the private wire decoder, and operation-bound approval independently.
use super::*;
use aifina_authz::TrustedMfaEvidence;
use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantId};
use aifina_ports::{HumanActorProof, MchdAttachment};
use aifina_testkit::ru_harness::skzi::MchdFormat as Transport;
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;
const GUID: &str = "12345678-1234-4123-8123-1234567890ab";

fn payload(version: &str) -> Value {
    json!({"returnId":"tax_01J00000000000000000000001","authorityCode":"7701","signatureB64":"AwQ=",
        "mchd":{"formatVersion":version,"mchdGuid":GUID,"xmlB64":"PE0vPg==","signatureB64":"AQI="}})
}
fn decode_mandate(body: Value) -> Result<MchdAttachment, ProblemDetails> {
    let raw = canonicalize_jcs_string(&body).map_err(malformed)?;
    let req: SignedReturn = serde_json::from_str(&raw).map_err(malformed)?;
    req.mchd
        .ok_or_else(|| invalid("missing attachment"))?
        .validated()
}
fn check(result: Result<MchdAttachment, ProblemDetails>, version: Option<&str>, code: &str) {
    if let Some(version) = version {
        let attachment = result.expect("format allowed");
        assert_eq!(attachment.mchd_guid, GUID);
        assert_eq!(attachment.format_version, version);
        assert_eq!(attachment.xml_bytes, b"<M/>");
        assert_eq!(attachment.signature_bytes, [1, 2]);
    } else {
        let err = result.expect_err("agency or shape mismatch");
        assert_eq!(err.code, code);
        assert_eq!(err.status, 422);
    }
}

#[test]
fn format_matrix_including_submission_decoder() {
    use TaxAgency::{Fns, Rosstat, Sfr};
    const STORE: &str = "aifina.tax.invalid_input";
    const SKZI: &str = "aifina.skzi.invalid_mandate_attachment";
    let expect = [
        (
            MchdFormat::Fns502,
            Transport::Fns502,
            "FNS_5_02",
            [true, false, false],
        ),
        (
            MchdFormat::Fns503,
            Transport::Fns503,
            "FNS_5_03",
            [true, false, false],
        ),
        (
            MchdFormat::Emchd003,
            Transport::Emchd003,
            "EMCHD_1_003",
            [true, true, true],
        ),
        (
            MchdFormat::Sfr20,
            Transport::Sfr20,
            "SFR_2_0",
            [false, true, false],
        ),
    ];
    for (store, transport, version, allowed) in expect {
        for (agency, ok) in [Fns, Sfr, Rosstat].into_iter().zip(allowed) {
            check(
                store.attachment(agency, GUID, b"<M/>".to_vec(), vec![1, 2]),
                ok.then_some(version),
                STORE,
            );
            check(
                transport.attachment(agency, GUID, b"<M/>".to_vec(), vec![1, 2]),
                ok.then_some(version),
                SKZI,
            );
        }
        check(
            decode_mandate(payload(version)),
            allowed[0].then_some(version),
            STORE,
        );
        let agency = if allowed[0] { Fns } else { Sfr };
        for (guid, xml, sig) in [
            ("bad", b"x".as_slice(), b"s".as_slice()),
            ("12345678-1234-4123-8123-1234567890ag", b"x", b"s"),
            (GUID, b"", b"s"),
            (GUID, b"x", b""),
        ] {
            check(
                store.attachment(agency, guid, xml.to_vec(), sig.to_vec()),
                None,
                STORE,
            );
            check(
                transport.attachment(agency, guid, xml.to_vec(), sig.to_vec()),
                None,
                SKZI,
            );
        }
    }
    for (field, value) in [
        ("formatVersion", "UNKNOWN"),
        ("mchdGuid", "bad"),
        ("xmlB64", ""),
        ("signatureB64", ""),
        ("signatureB64", "*"),
    ] {
        let mut body = payload("EMCHD_1_003");
        body["mchd"][field] = json!(value);
        check(decode_mandate(body), None, STORE);
    }
    for field in ["pfxBytes", "privateKeyPem"] {
        let mut body = payload("FNS_5_03");
        body["mchd"][field] = json!("rejected");
        let err = decode_mandate(body).expect_err("unknown field");
        assert_eq!(err.code, "aifina.validation.invalid_payload");
        assert_eq!(err.status, 400);
    }
}

#[test]
fn detached_binding_is_byte_exact() -> TestResult {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../aifina-client-bridge/tests/fixtures/tax_return_signature.der");
    let sig = std::fs::read(path)?;
    require_content_binding(b"<return/>", &sig, "return")?;
    let mut body = payload("EMCHD_1_003");
    body["mchd"]["signatureB64"] = json!(STANDARD.encode(sig));
    let m = decode_mandate(body)?;
    let err = require_content_binding(&m.xml_bytes, &m.signature_bytes, "mandate")
        .expect_err("wrong detached bytes");
    assert_eq!(err.code, "aifina.tax.invalid_input");
    assert_eq!(err.status, 422);
    Ok(())
}

fn owner() -> TenantCtx {
    TenantCtx {
        tenant_id: TenantId::from_parts(0, 0, 1),
        org_id: OrgId::from_parts(0, 0, 1),
        actor_id: ActorId::from_parts(0, 0, 1),
        session_id: SessionId::from_parts(0, 0, 1),
        actor_kind: ActorKind::Human,
        active_role_id: "owner".into(),
        staff_epoch: 1,
        policy_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: false,
        correlation_id: CommandReceiptId::from_parts(0, 0, 1),
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

#[tokio::test]
async fn submission_requires_exact_interactive_approval() -> TestResult {
    let ctx = owner();
    let proof = || HumanActorProof {
        actor_user_id: ActorId::from_parts(0, 0, 1),
        session_id: SessionId::from_parts(0, 0, 1),
        proof_token: "test".into(),
        issued_at_epoch_seconds: 100,
        max_age_seconds: 60,
    };
    let ev = TrustedMfaEvidence {
        actor_user_id: ActorId::from_parts(0, 0, 1),
        session_id: SessionId::from_parts(0, 0, 1),
        issued_at_epoch_seconds: 100,
        factor_kind: "webauthn_passkey".into(),
        verified: true,
        payment_scope: None,
        bound_operation: Some("tax.declaration.sign_submit".into()),
        bound_account: None,
        bound_amount_minor: None,
    };
    let body = payload("EMCHD_1_003");
    let denied = |e: ProblemDetails| {
        assert_eq!(e.code, "aifina.auth.ai_execution_forbidden");
        assert_eq!(e.status, 403);
    };
    denied(approval::check(SUBMIT, &ctx, &body, 100).expect_err("no approval"));
    denied(
        approval::Approval::verify(&ctx, &body, proof(), &ev, true, 100)
            .err()
            .ok_or("AI delegation")?,
    );
    approval::Approval::verify(&ctx, &body, proof(), &ev, false, 100)?
        .run(async {
            approval::check(SUBMIT, &ctx, &body, 100)?;
            denied(approval::check(SUBMIT, &ctx, &body, 161).expect_err("expired proof"));
            // Role/staff epoch bump before commit invalidates the in-flight approval (J21b).
            let revoked_policy = TenantCtx {
                policy_epoch: ctx.policy_epoch + 1,
                ..owner()
            };
            let revoked_staff = TenantCtx {
                staff_epoch: ctx.staff_epoch + 1,
                ..owner()
            };
            let other_session = TenantCtx {
                session_id: SessionId::from_parts(0, 0, 2),
                ..owner()
            };
            let ai_ctx = TenantCtx {
                actor_kind: ActorKind::Ai,
                ..owner()
            };
            for changed in [&revoked_policy, &revoked_staff, &other_session, &ai_ctx] {
                denied(
                    approval::check(SUBMIT, changed, &body, 100)
                        .expect_err("revoked or rebound context must fail"),
                );
            }
            for (field, value) in [
                ("authorityCode", "7702"),
                ("mchd", "other"),
                ("signatureB64", "AQI="),
                ("returnId", "tax_01J00000000000000000000099"),
            ] {
                let mut other = payload("EMCHD_1_003");
                other[field] = json!(value);
                denied(approval::check(SUBMIT, &ctx, &other, 100).expect_err("substitution"));
            }
            Ok::<_, ProblemDetails>(())
        })
        .await?;
    // Token suffix tamper must fail verify_registered before entering approval scope.
    let valid_digest = approval::operation(&ctx, &body, 100)?;
    let mut reg_proof = proof();
    reg_proof.proof_token = format!("opaque.{valid_digest}");
    approval::Approval::verify_registered(&ctx, &body, reg_proof.clone(), &ev, false, 100)?;
    let mut bad_suffix = reg_proof;
    bad_suffix.proof_token = format!("opaque.{}", "0".repeat(64));
    denied(
        approval::Approval::verify_registered(&ctx, &body, bad_suffix, &ev, false, 100)
            .err()
            .ok_or("tampered suffix")?,
    );
    // Read-only role does not grant submission capability.
    let submit_ability =
        aifina_authz::lookup_ability(approval::ABILITY).ok_or("missing sign_submit ability")?;
    assert!(
        !aifina_authz::PersonaId::ExternalAuditor
            .spec()
            .ability_mask
            .contains_bit(submit_ability.bit_index)
    );
    denied(approval::check(SUBMIT, &ctx, &body, 100).expect_err("scope ended"));
    Ok(())
}

#[tokio::test]
async fn delegation_requires_exact_current_signing_record() -> TestResult {
    use crate::adapters::tax::transaction::Transaction;
    use crate::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
    use zeroize::Zeroizing;
    let folder = tempfile::tempdir()?;
    let host = SqliteLifecycleHost::open(
        folder.path().join("authority.db"),
        &Zeroizing::new([45; 32]),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    crate::adapters::apply_data_plane_migrations(db)?;
    let ctx = owner();
    let org = ctx.org_id.as_str();
    let actor = ctx.actor_id.as_str();
    let vault = "vlt_01J00000000000000000000001";
    let envelope = "doc_01J00000000000000000000002";
    let mandate = "mch_01J00000000000000000000003";
    let inspection = r#"{"mandateFiles":["vault://sha256/7f3f90d3c2a1cea18ad5acccdd5ac180c6fdbc8530fb527ddfc4a63216282964","vault://sha256/a12871fee210fb8619291eaea194581cbd2531e4b23759d225f6806923f63222"],"mandateRequestId":"req_01J00000000000000000000006","principalInn":"7707083893","requiresMandate":true}"#;
    db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
        VALUES(?1,?2,0,'Books','EU','EUR','LEGAL_ENTITY',1,'ACTIVE','{}')",(org,ctx.tenant_id.as_str()))?;
    db.execute("INSERT INTO hr_pii_vault(org_id,id,subject_id,snils_hmac_sha256_hex,statutory_archive_ciphertext,updated_at)
        VALUES(?1,?2,?2,?3,X'01',1)",(org,vault,"a".repeat(64)))?;
    db.execute(
        "INSERT INTO doc_edo_envelope(org_id,id,operator_code,box_id,counterparty_participant_id)
        VALUES(?1,?2,'operator','box','party')",
        (org, envelope),
    )?;
    db.execute(r#"INSERT INTO doc_mchd_registry(org_id,id,mchd_guid,principal_inn,representative_vault_id,valid_from_ms,valid_to_ms,authority_jcs)
        VALUES(?1,?2,?3,'7707083893',?4,100,3000,'["03"]')"#,(org,mandate,GUID,vault))?;
    let m = decode_mandate(payload("EMCHD_1_003"))?;
    let mut store = Transaction(db);
    let denied = |r: Result<(), ProblemDetails>| {
        let err = r.expect_err("unverified delegation");
        assert_eq!(err.code, "aifina.authz.access_denied");
        assert_eq!(err.status, 403);
    };
    let digest = [8; 32];
    let sig = b"signature";
    require_authority(&mut store, &ctx, &digest, sig, None, 1000).await?;
    denied(require_authority(&mut store, &ctx, &digest, sig, Some(&m), 1000).await);
    db.execute("INSERT INTO doc_ukep_signature(org_id,id,envelope_id,actor_id,challenge_id,signer_vault_id,mchd_id,payload_streebog256,cms_der,cades_level,t_sig_ms,inspection_jcs)
        VALUES(?1,'doc_01J00000000000000000000004',?2,?3,'doc_01J00000000000000000000005',?4,?5,?6,?7,'CADES_X_LONG_TYPE1',900,?8)",
        (org,envelope,actor,vault,mandate,&digest[..],&sig[..],inspection))?;
    denied(require_authority(&mut store, &ctx, &digest, sig, Some(&m), 1000).await);
    let lookup = |id: &str, at: i64, status: &str| {
        db.execute(
        "INSERT INTO doc_mchd_cache(org_id,id,mchd_id,request_id,received_at_ms,consumed_at_ms,status,cache_mode,evidence_jcs)
        VALUES(?1,?2,?3,?2,?4,?4,?5,'SINGLE_USE','{}')",(org,id,mandate,at,status))
    };
    lookup("req_01J00000000000000000000006", 1000, "ACTIVE")?;
    require_authority(&mut store, &ctx, &digest, sig, Some(&m), 1999).await?;
    denied(require_authority(&mut store, &ctx, &digest, sig, None, 1000).await);
    denied(require_authority(&mut store, &ctx, &digest, sig, Some(&m), 2000).await);
    let other = TenantCtx {
        actor_id: ActorId::from_parts(0, 0, 2),
        ..owner()
    };
    let foreign = TenantCtx {
        org_id: OrgId::from_parts(0, 0, 2),
        ..owner()
    };
    for who in [&other, &foreign] {
        denied(require_authority(&mut store, who, &digest, sig, Some(&m), 1000).await);
    }
    denied(require_authority(&mut store, &ctx, &[9; 32], sig, Some(&m), 1000).await);
    let different = MchdAttachment {
        xml_bytes: b"<other/>".to_vec(),
        ..decode_mandate(payload("EMCHD_1_003"))?
    };
    denied(require_authority(&mut store, &ctx, &digest, sig, Some(&different), 1000).await);
    lookup("req_01J00000000000000000000009", 1050, "ACTIVE")?;
    denied(require_authority(&mut store, &ctx, &digest, sig, Some(&m), 1050).await);
    lookup("req_01J00000000000000000000007", 1100, "REVOCATION_PENDING")?;
    denied(require_authority(&mut store, &ctx, &digest, sig, Some(&m), 1100).await);
    lookup("req_01J00000000000000000000008", 1200, "REVOKED")?;
    denied(require_authority(&mut store, &ctx, &digest, sig, Some(&m), 1200).await);
    Ok(())
}

#[tokio::test]
async fn prepare_checks_ready_status_digest_binding_and_recipient() -> TestResult {
    use crate::adapters::tax::transaction::Transaction;
    use crate::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
    use zeroize::Zeroizing;

    let folder = tempfile::tempdir()?;
    let host = SqliteLifecycleHost::open(
        folder.path().join("prepare.db"),
        &Zeroizing::new([46; 32]),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    crate::adapters::apply_data_plane_migrations(db)?;

    let ctx = owner();
    let org = ctx.org_id.as_str();
    let tenant = ctx.tenant_id.as_str();
    let jur = "jur_01J00000000000000000000001";
    let reg = "reg_01J00000000000000000000001";
    let pkg = "pkg_01J00000000000000000000001";
    let pack = "tpi_01J00000000000000000000001";
    let unit = "tfu_01J00000000000000000000001";
    let r2_ok = "tax_01J00000000000000000000010";
    let r2_refused = "tax_01J00000000000000000000011";
    let r2_tampered = "tax_01J00000000000000000000012";
    let r3_ok = "tax_01J00000000000000000000013";
    let r1_locked = "tax_01J00000000000000000000014";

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

    let make_xml = |office: &str, id_suffix: &str| -> Vec<u8> {
        let utf8 = format!(
            "<?xml version=\"1.0\" encoding=\"windows-1251\"?>\
             <Файл ИдФайл=\"NO_NDS_{office}_{office}_7707083893770701001_20261231_{id_suffix}\" ВерсФорм=\"5.12\">\
               <Документ КНД=\"1151001\" КодНО=\"{office}\">\
                 <СвНП><НПЮЛ ИННЮЛ=\"7707083893\"/></СвНП>\
                 <Подписант ПрПодп=\"1\"/>\
               </Документ>\
             </Файл>"
        );
        let (bytes, _, _) = encoding_rs::WINDOWS_1251.encode(&utf8);
        bytes.into_owned()
    };
    let xml_r2 = make_xml("7701", "R2");
    let xml_r3 = make_xml("7701", "R3");
    let sha_r2 = hex::encode(Sha256::digest(&xml_r2));
    let sha_r3 = hex::encode(Sha256::digest(&xml_r3));

    // Seed real parent catalog rows with full foreign-key enforcement.
    db.execute(
        "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
         VALUES(?1,?2,0,'Books','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
        (org, tenant),
    )?;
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
        r2_ok,
        "txf_01J00000000000000000000010",
        "READY_FOR_SIGN",
        0,
        &sha_r2,
        &xml_r2,
    )?;
    insert_snap(
        r2_refused,
        "txf_01J00000000000000000000011",
        "REJECTED",
        1,
        &sha_r2,
        &xml_r2,
    )?;
    insert_snap(
        r2_tampered,
        "txf_01J00000000000000000000012",
        "READY_FOR_SIGN",
        0,
        &sha_r3,
        &xml_r2,
    )?;
    insert_snap(
        r3_ok,
        "txf_01J00000000000000000000013",
        "READY_FOR_SIGN",
        0,
        &sha_r3,
        &xml_r3,
    )?;
    insert_snap(
        r1_locked,
        "txf_01J00000000000000000000014",
        "FILED_LOCKED",
        0,
        &sha_r2,
        &xml_r2,
    )?;

    let mut store = Transaction(db);

    // 1. REJECTED and FILED_LOCKED snapshots cannot enter signing preparation.
    for blocked in [r2_refused, r1_locked] {
        let err = query(
            &mut store,
            &ctx,
            "ru.tks.prepare",
            &json!({"returnId": blocked}).to_string(),
            1000,
            "lower(hex(f.payload))",
        )
        .await
        .expect_err("non-ready snapshot must be blocked");
        assert_eq!(err.code, "aifina.tax.ks_critical_refusal");
        assert_eq!(err.status, 422);
    }

    // 2. Tampered file payload fails digest verification.
    let err_tamper = query(
        &mut store,
        &ctx,
        "ru.tks.prepare",
        &json!({"returnId": r2_tampered}).to_string(),
        1000,
        "lower(hex(f.payload))",
    )
    .await
    .expect_err("tampered payload must fail");
    assert_eq!(err_tamper.code, "aifina.tax.invalid_input");

    // 3. Valid R2 succeeds and returns version, status, contentSha256, digestToSign, recipient.
    let raw_r2 = query(
        &mut store,
        &ctx,
        "ru.tks.prepare",
        &json!({"returnId": r2_ok, "expectedContentSha256": sha_r2, "authorityCode": "7701"})
            .to_string(),
        1000,
        "lower(hex(f.payload))",
    )
    .await?;
    let v_r2: Value = serde_json::from_str(&raw_r2)?;
    assert_eq!(v_r2["aggregateId"], r2_ok);
    assert_eq!(v_r2["status"], "READY_FOR_SIGN");
    assert_eq!(v_r2["formVersion"], "5.12");
    assert_eq!(v_r2["formKnd"], "1151001");
    assert_eq!(v_r2["contentSha256"], sha_r2);
    assert_eq!(v_r2["authorityCode"], "7701");
    assert_eq!(
        v_r2["digestToSign"],
        hex::encode(aifina_crypto_gost::streebog_256(&xml_r2))
    );

    // 4. Substituting R3's digest for R2 or wrong recipient authority is blocked before signing.
    let err_sub = query(
        &mut store,
        &ctx,
        "ru.tks.prepare",
        &json!({"returnId": r2_ok, "expectedContentSha256": sha_r3}).to_string(),
        1000,
        "lower(hex(f.payload))",
    )
    .await
    .expect_err("digest substitution must fail");
    assert_eq!(err_sub.code, "aifina.tax.return_binding_mismatch");
    assert_eq!(err_sub.status, 409);

    let err_office = query(
        &mut store,
        &ctx,
        "ru.tks.prepare",
        &json!({"returnId": r2_ok, "authorityCode": "7702"}).to_string(),
        1000,
        "lower(hex(f.payload))",
    )
    .await
    .expect_err("wrong recipient office must fail");
    assert_eq!(err_office.code, "aifina.tax.invalid_input");

    // 5. Foreign org cannot prepare R2.
    let foreign = TenantCtx {
        org_id: OrgId::from_parts(0, 0, 9),
        ..owner()
    };
    let err_for = query(
        &mut store,
        &foreign,
        "ru.tks.prepare",
        &json!({"returnId": r2_ok}).to_string(),
        1000,
        "lower(hex(f.payload))",
    )
    .await
    .expect_err("foreign org must be denied");
    assert_eq!(err_for.status, 403);

    // 6. R3 prepares separately with its own digest; R2 remains untouched and queue is empty.
    let raw_r3 = query(
        &mut store,
        &ctx,
        "ru.tks.prepare",
        &json!({"returnId": r3_ok, "expectedContentSha256": sha_r3, "authorityCode": "7701"})
            .to_string(),
        1000,
        "lower(hex(f.payload))",
    )
    .await?;
    let v_r3: Value = serde_json::from_str(&raw_r3)?;
    assert_eq!(v_r3["aggregateId"], r3_ok);
    assert_eq!(v_r3["contentSha256"], sha_r3);
    assert_ne!(v_r3["digestToSign"], v_r2["digestToSign"]);

    let queued_rows = store
        .rows(
            "SELECT CAST(COUNT(*) AS TEXT) AS cnt FROM ru_tax_submission_outbox WHERE org_id=$1",
            vec![org.into()],
        )
        .await?;
    assert_eq!(
        queued_rows[0]["cnt"], "0",
        "prepare must never enqueue submissions"
    );

    Ok(())
}

struct NoopPackHost;

impl PackHost for NoopPackHost {
    type Runner = NeverRunner;
    fn archive(
        &self,
        _req: &aifina_tax::adapters::dispatch::InstallRequest,
    ) -> Result<aifina_tax::domain::pack::Archive, ProblemDetails> {
        Err(invalid("unused"))
    }
    fn validate(&self, _name: &str, _xsd: &str, _xml: &[u8]) -> Result<(), ProblemDetails> {
        Ok(())
    }
    fn component(
        &self,
        _module: &[u8],
        _digest: &str,
        _org: &str,
        _now: i64,
    ) -> Result<Self::Runner, ProblemDetails> {
        Err(invalid("unused"))
    }
}

struct NeverRunner;

impl aifina_tax::ports::CountryTaxPackRunner for NeverRunner {
    fn run_period_procedure(
        &mut self,
        _procedure: &str,
        _input_jcs: &str,
    ) -> Result<String, ProblemDetails> {
        Err(invalid("unused"))
    }
    fn compile_return(
        &mut self,
        _form_code: &str,
        _form_version: &str,
        _period: &str,
        _tags: &[(String, i64)],
        _input_jcs: &str,
    ) -> Result<Vec<u8>, ProblemDetails> {
        Err(invalid("unused"))
    }
}

#[tokio::test]
async fn enqueue_binds_attempt_key_to_single_submission_triple() -> TestResult {
    use crate::adapters::tax::transaction::Transaction;
    use crate::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
    use aifina_authz::TrustedMfaEvidence;
    use aifina_ports::HumanActorProof;
    use zeroize::Zeroizing;

    let folder = tempfile::tempdir()?;
    let host = SqliteLifecycleHost::open(
        folder.path().join("enqueue.db"),
        &Zeroizing::new([47; 32]),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    crate::adapters::apply_data_plane_migrations(db)?;

    let ctx = owner();
    let org = ctx.org_id.as_str();
    let tenant = ctx.tenant_id.as_str();
    let jur = "jur_01J00000000000000000000021";
    let reg = "reg_01J00000000000000000000021";
    let pkg = "pkg_01J00000000000000000000021";
    let pack = "tpi_01J00000000000000000000021";
    let unit = "tfu_01J00000000000000000000021";
    let r2_id = "tax_01J00000000000000000000021";
    let s2_id = "tax_01J00000000000000000000022";
    let s2_dup = "tax_01J00000000000000000000023";
    let xml = b"<return/>";
    let sig_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../aifina-client-bridge/tests/fixtures/tax_return_signature.der");
    let sig_bytes = std::fs::read(sig_path)?;
    let xml_sha = hex::encode(Sha256::digest(xml));
    let xsd = "<xs:schema/>";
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
    let pack_sha = "c".repeat(64);
    let rule_sha = "d".repeat(64);

    db.execute(
        "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
         VALUES(?1,?2,0,'Books','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
        (org, tenant),
    )?;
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
    db.execute(
        "INSERT INTO tax_return_snapshot(id,org_id,filing_unit_id,form_code,reporting_period,status,cel_critical_refusal_count,pack_id,pack_sha256,rule_snapshot_hash,regional_overlays_jcs,engine_version,xsd_sha256,cel_rules_sha256,knowledge_cutoff_at,input_snapshot_jcs,input_snapshot_sha256,exported_stale_pack)
         VALUES(?1,?2,?3,'KND1151001','2026-12','READY_FOR_SIGN',0,?4,?5,?6,'[]','0.1.0',?7,?8,100,'{}',?9,0)",
        (r2_id, org, unit, pack, &pack_sha, &rule_sha, &xsd_sha, &rule_sha, &rule_sha),
    )?;
    db.execute(
        "INSERT INTO tax_return_file(id,org_id,snapshot_id,encoding,content_sha256,payload)
         VALUES('txf_01J00000000000000000000021',?1,?2,'windows-1251',?3,?4)",
        (org, r2_id, &xml_sha, &xml[..]),
    )?;

    let body = json!({
        "returnId": r2_id,
        "submissionId": s2_id,
        "authorityCode": "7701",
        "signatureB64": STANDARD.encode(&sig_bytes)
    });
    let raw = canonicalize_jcs_string(&body)?;
    let mut store = Transaction(db);
    let count = async |db: &mut Transaction<'_>,
                       table: &str|
           -> Result<String, Box<dyn std::error::Error>> {
        let rows = db
            .rows(
                &format!("SELECT CAST(COUNT(*) AS TEXT) AS cnt FROM {table} WHERE org_id=$1"),
                vec![org.into()],
            )
            .await?;
        Ok(rows[0]["cnt"].clone())
    };

    // 1. Before approval scope, enqueue fails with 403 and writes ZERO rows across all 3 tables.
    let err = command(
        &mut store,
        &NoopPackHost,
        &ctx,
        SUBMIT,
        &raw,
        "Q2-j22a-0001",
        100_000,
        "lower(hex(f.payload))",
    )
    .await
    .expect_err("must require approval");
    assert_eq!(err.code, "aifina.auth.ai_execution_forbidden");
    for tbl in ["ru_tax_submission_outbox", "ru_tks_docflow", "sys_outbox"] {
        assert_eq!(count(&mut store, tbl).await?, "0", "{tbl}");
    }

    let make_approval =
        |payload: &Value| -> Result<approval::Approval, Box<dyn std::error::Error>> {
            let proof = HumanActorProof {
                actor_user_id: ctx.actor_id.clone(),
                session_id: ctx.session_id.clone(),
                proof_token: "j22a-proof".into(),
                issued_at_epoch_seconds: 100,
                max_age_seconds: 60,
            };
            let ev = TrustedMfaEvidence {
                actor_user_id: ctx.actor_id.clone(),
                session_id: ctx.session_id.clone(),
                issued_at_epoch_seconds: 100,
                factor_kind: "webauthn_passkey".into(),
                verified: true,
                payment_scope: None,
                bound_operation: Some(approval::ABILITY.into()),
                bound_account: None,
                bound_amount_minor: None,
            };
            Ok(approval::Approval::verify(
                &ctx, payload, proof, &ev, false, 100,
            )?)
        };

    // 2. With valid approval, Q2 enqueues exactly one S2 triple across all 3 tables.
    let receipt_raw = make_approval(&body)?
        .run(command(
            &mut store,
            &NoopPackHost,
            &ctx,
            SUBMIT,
            &raw,
            "Q2-j22a-0001",
            100_000,
            "lower(hex(f.payload))",
        ))
        .await?;
    let receipt: Value = serde_json::from_str(&receipt_raw)?;
    assert_eq!(receipt["aggregateId"], s2_id);
    assert_eq!(receipt["attemptKey"], "Q2-j22a-0001");
    assert_eq!(receipt["returnId"], r2_id);
    assert_eq!(receipt["artifactSha256"], xml_sha);
    assert_eq!(receipt["status"], "QUEUED");
    assert_eq!(receipt["deliveryConfirmed"], false);
    assert_eq!(receipt["operatorVerified"], false);

    for tbl in ["ru_tax_submission_outbox", "ru_tks_docflow", "sys_outbox"] {
        assert_eq!(count(&mut store, tbl).await?, "1", "{tbl}");
    }
    let outbox = store
        .rows(
            "SELECT payload_jcs, status FROM sys_outbox WHERE org_id=$1 AND event_id=$2",
            vec![org.into(), s2_id.into()],
        )
        .await?;
    assert_eq!(outbox[0]["status"], "PENDING");
    let outbox_payload: Value = serde_json::from_str(&outbox[0]["payload_jcs"])?;
    assert_eq!(outbox_payload["attemptKey"], "Q2-j22a-0001");
    assert_eq!(outbox_payload["submissionId"], s2_id);
    assert_eq!(outbox_payload["returnId"], r2_id);
    assert_eq!(outbox_payload["artifactSha256"], xml_sha);

    // 3. Second key Q2b for the exact same (org, authority, artifact) fails unique constraint; counts stay 1.
    let dup_body = json!({
        "returnId": r2_id,
        "submissionId": s2_dup,
        "authorityCode": "7701",
        "signatureB64": STANDARD.encode(&sig_bytes)
    });
    let dup_raw = canonicalize_jcs_string(&dup_body)?;
    assert!(
        make_approval(&dup_body)?
            .run(command(
                &mut store,
                &NoopPackHost,
                &ctx,
                SUBMIT,
                &dup_raw,
                "Q2b-j22a-0002",
                100_000,
                "lower(hex(f.payload))",
            ))
            .await
            .is_err(),
        "duplicate artifact under second key must be rejected"
    );
    for tbl in ["ru_tax_submission_outbox", "ru_tks_docflow", "sys_outbox"] {
        assert_eq!(count(&mut store, tbl).await?, "1", "{tbl}");
    }

    // 4. Read projection exposes the single QUEUED S2; foreign org is denied with 403.
    let out_raw = query(
        &mut store,
        &ctx,
        "ru.tks.outbox",
        "{}",
        100_000,
        "lower(hex(f.payload))",
    )
    .await?;
    let out_rows: Value = serde_json::from_str(&out_raw)?;
    assert_eq!(out_rows.as_array().map(Vec::len), Some(1));
    assert_eq!(out_rows[0]["id"], s2_id);
    assert_eq!(out_rows[0]["snapshot_id"], r2_id);
    assert_eq!(out_rows[0]["state"], "QUEUED");

    let foreign = TenantCtx {
        org_id: OrgId::from_parts(0, 0, 9),
        ..owner()
    };
    let for_err = query(
        &mut store,
        &foreign,
        "ru.tks.outbox",
        "{}",
        100_000,
        "lower(hex(f.payload))",
    )
    .await
    .expect_err("foreign org must be denied");
    assert_eq!(for_err.status, 403);

    Ok(())
}
