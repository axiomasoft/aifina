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
            for (field, value) in [
                ("authorityCode", "7702"),
                ("mchd", "other"),
                ("signatureB64", "AQI="),
            ] {
                let mut other = payload("EMCHD_1_003");
                other[field] = json!(value);
                denied(approval::check(SUBMIT, &ctx, &other, 100).expect_err("substitution"));
            }
            Ok::<_, ProblemDetails>(())
        })
        .await?;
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
