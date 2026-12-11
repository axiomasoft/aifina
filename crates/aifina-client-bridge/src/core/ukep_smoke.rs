//! Exercise the real native command bus, custody, and semantic query using fixed SKZI receipts.
use super::journal_host;
use crate::adapters::NativeSemanticQuery;
use aifina_authz::TrustedMfaEvidence;
use aifina_core::{
    CommandReceiptId, DocumentId, OrgId, PrefixedUlid, ProblemDetails, canonicalize_jcs_bytes,
};
use aifina_crypto_gost::streebog_256;
use aifina_ports::*;
use aifina_store_sqlite::engines::ukep::*;
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};

const PAYLOAD: &[u8] = b"\xcf\xee\xe4\xef\xe8\xf1\xfc\r\n";
const MANDATE_XML:&[u8]=r#"<Доверенность ВерсФорм="003"><СвДов НомДовер="mandate" ДатаВыдДовер="2026-01-01" СрокДейст="2026-12-31"/><СвДоверит ИННЮЛ="7700000001"/><СвУпПред ИННФЛ="770000000012" СНИЛС="sample" ДатаРожд="1970-01-01" ФИО="sample"/><МашПолн КодПолн="DOC" НаимПолн="Document"/></Доверенность>"#.as_bytes();
const T_SIG: i64 = 1_775_001_600_123;
struct Services(AtomicU8);
impl XsdValidator for Services {
    fn validate(&self, xml: &[u8], schema: &str) -> Result<XsdValidationReport, ProblemDetails> {
        Ok(XsdValidationReport {
            valid: xml == MANDATE_XML && schema == "EMCHD_1_003",
            schema_id: schema.into(),
            engine: "fixture".into(),
            elapsed_ms: 0,
            violations: vec![],
        })
    }
}
impl EgressPort for Services {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let mode = self.0.load(Ordering::Relaxed);
            if mode == 2 {
                return Err(unavailable());
            }
            let mut data: Value =
                serde_json::from_slice(r.body_bytes.as_deref().expect("CPRR body")).expect("JSON");
            data["status"] = json!(if mode == 0 { "ACTIVE" } else { "REVOKED" });
            data["receivedAtMs"] = json!(jiff::Timestamp::now().as_millisecond());
            if mode == 1 {
                data["revocationEffectiveAtMs"] = json!(T_SIG);
            }
            Ok(EgressResponse {
                status_code: 200,
                headers: Default::default(),
                body_bytes: canonicalize_jcs_bytes(&data).expect("canonical"),
            })
        })
    }
}
impl CryptoProvider for Services {
    fn sign_detached(
        &self,
        _: SignRequest,
        _: &HumanActorProof,
    ) -> Result<CmsSignature, ProblemDetails> {
        Err(unavailable())
    }
    fn verify_detached(
        &self,
        payload: &[u8],
        s: &CmsSignature,
    ) -> Result<VerificationReport, ProblemDetails> {
        let grantor = payload == MANDATE_XML;
        Ok(VerificationReport {
            valid: s.detached
                && ((grantor && s.der_bytes == b"grantor")
                    || (payload == PAYLOAD && matches!(s.der_bytes.as_slice(), b"bes" | b"xlong"))),
            status_code: 0,
            cades_level: s.level,
            trusted_tsp_gen_time_ms: (s.level == CadesLevel::CadesXLongType1).then_some(T_SIG),
            min_tsa_cert_not_after_ms: None,
            signer_inn: if grantor {
                "7700000001"
            } else {
                "770000000012"
            }
            .into(),
            signer_snils: Some("sample".into()),
            cert_serial_hex: "01".into(),
            skzi_product: "fixture".into(),
            skzi_version: "1".into(),
        })
    }
    fn enhance_cades(
        &self,
        _: &CmsSignature,
        level: CadesLevel,
    ) -> Result<CmsSignature, ProblemDetails> {
        Ok(CmsSignature {
            level,
            der_bytes: b"xlong".to_vec(),
            detached: true,
        })
    }
    fn inspect_cms_metadata(&self, s: &CmsSignature) -> Result<CmsMetadata, ProblemDetails> {
        let enhanced = s.der_bytes == b"xlong";
        Ok(CmsMetadata {
            signer_thumbprint: "ab".repeat(32),
            signature_value_digest: "10".repeat(32),
            digest_oid: "1.2.643.7.1.1.2.2".into(),
            content_digest_hex: hex::encode(streebog_256(PAYLOAD)),
            has_signing_cert_v2: true,
            has_cades_xlt1_attrs_21_to_25: enhanced,
            t_sig_ms: enhanced.then_some(T_SIG),
            has_ocsp_response: enhanced,
            has_ats_hash_index_v3: false,
            archive_timestamp_v3_count: 0,
            tsa_cert_not_after_ms: vec![],
            archive_gen_times_ms: vec![],
            signer_inn: None,
            signer_snils: None,
            cert_serial_hex: "01".into(),
        })
    }
}
#[tokio::test]
async fn ukep_custody_challenge_staging_and_incoming_receipt()
-> Result<(), Box<dyn std::error::Error>> {
    let (root, _, _, org, init) = journal_host::initialize().await?;
    let engine = &init.core.engine;
    let ctx = engine
        .local_tenant_context(CommandReceiptId::generate())
        .map_err(|e| e.to_string())?;
    let env = DocumentId::generate();
    let vault = PrefixedUlid::generate("pii")?;
    let services = Arc::new(Services(AtomicU8::new(0)));
    let config = json!({"signers":[{"actorId":ctx.actor_id,"orgId":org,"principalInn":"7700000001","certThumbprint":"ab".repeat(32),"vaultId":vault,"requiresMandate":false}],"mandateDir":root.path(),"libcadesPath":"","skziProduct":"fixture","skziVersion":"1","tsaUrl":"","cprrUrl":"https://registry.test/check","cprrPin":"12".repeat(32)});
    let runtime = Runtime::new(
        serde_json::from_value(config)?,
        SigningKey::from_bytes(&[17; 32]),
        services.clone(),
        services.clone(),
    )?;
    let put = async |b: &[u8], k: &str| {
        engine
            .cas
            .put_immutable_blob(&org, b, "application/octet-stream", k)
            .await
            .map(|r| r.blob_ref)
    };
    let refs = [
        put(PAYLOAD, "payload").await?,
        put(b"xlong", "incoming-signature").await?,
    ];
    let folder = root.path().join(org.as_str()).join(env.as_str());
    std::fs::create_dir_all(&folder)?;
    std::fs::write(
        folder.join(format!("{}.json", hex::encode(streebog_256(PAYLOAD)))),
        canonicalize_jcs_bytes(
            &json!({"id":DocumentId::generate(),"guid":"mandate","principalInn":"7700000001","representativeVaultId":vault,"xml":put(MANDATE_XML,"mandate").await?,"grantorSignature":put(b"grantor","grantor").await?,"authorityCode":"DOC","authorityName":"Document","parents":[]}),
        )?,
    )?;
    let tx = engine.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES (?1,1,'Local','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",[org.as_str()])?;
    db.execute("INSERT INTO hr_pii_vault(org_id,id,subject_id,snils_hmac_sha256_hex,statutory_archive_ciphertext,updated_at) VALUES(?1,?2,?2,?3,X'01',1)",(org.as_str(),vault.as_str(),"aa".repeat(32)))?;
    db.execute("INSERT INTO doc_edo_envelope(org_id,id,operator_code,box_id,counterparty_participant_id,message_id,entity_id) VALUES(?1,?2,'DIADOC','box','party','message','entity')",(org.as_str(),env.as_str()))?;
    db.execute("INSERT INTO doc_edo_artifact(org_id,id,edo_state,custody_refs_jcs) VALUES(?1,?2,'IN_RECEIVED_RAW',?3)",(org.as_str(),env.as_str(),aifina_core::canonicalize_jcs_string(&refs)?))?;
    tx.commit()?;
    let query = NativeSemanticQuery(engine.host.clone());
    let now = jiff::Timestamp::now().as_second();
    let factors = (
        HumanActorProof {
            actor_user_id: ctx.actor_id.clone(),
            session_id: ctx.session_id.clone(),
            proof_token: "verified".into(),
            issued_at_epoch_seconds: now,
            max_age_seconds: 300,
        },
        TrustedMfaEvidence {
            actor_user_id: ctx.actor_id.clone(),
            session_id: ctx.session_id.clone(),
            factor_kind: "webauthn_passkey".into(),
            verified: true,
            issued_at_epoch_seconds: now,
            payment_scope: None,
            bound_operation: Some(SUBMIT.into()),
            bound_amount_minor: None,
            bound_account: None,
        },
    );
    let target = json!({"envelopeId":env});
    let cmd = |key: &str, body: &Value, idem: &str| CommandEnvelope {
        command_key: key.into(),
        payload: body.clone(),
        idempotency_key: format!("signing-document-{idem}"),
    };
    assert_eq!(
        engine
            .command_bus
            .dispatch(&ctx, cmd(SUBMIT, &target, "forged"))
            .await
            .expect_err("raw submit refused")
            .status,
        403
    );
    let run = async |key: &str, body: &Value, idem: &str| {
        let mut c = ctx.clone();
        c.correlation_id = CommandReceiptId::generate();
        let mut factors = factors.clone();
        factors.1.bound_operation = command_ability(key).map(str::to_owned);
        let p = runtime
            .verify(
                &c,
                key,
                body,
                (&query, engine.cas.as_ref()),
                Some(&factors),
                true,
                services.as_ref(),
            )
            .await?;
        p.run(engine.command_bus.dispatch(&c, cmd(key, body, idem)))
            .await
    };
    for (mode, offline) in [("staged", true), ("completed", false)] {
        let prepared = run(PREPARE, &target, &format!("prepare-{mode}")).await?;
        assert_eq!(prepared.data["payloadB64"], "z+7k7+jx/A0K");
        let body = json!({"envelopeId":env,"challenge":prepared.data["challenge"],"offline":offline,"signature":{"cmsBytes":b"bes","certThumbprintStribog":"ab".repeat(32),"signedAtEpochSeconds":now}});
        run(SUBMIT, &body, mode).await?;
        assert_eq!(
            run(SUBMIT, &body, &format!("replay-{mode}"))
                .await
                .expect_err("unique challenge")
                .status,
            409
        );
    }
    let view = |key: &str| QueryRequest {
        view_key: key.into(),
        filters: json!({}),
        limit: 100,
        cursor: None,
    };
    let rows = query.execute(&ctx, view(SIGNATURES)).await?.data;
    assert_eq!(rows.as_array().map(Vec::len), Some(2));
    assert_eq!(rows[0]["signer_vault_id"], vault.as_str());
    assert_eq!(rows[0]["t_sig_ms"], T_SIG.to_string());
    assert_eq!(rows[1]["cades_level"], "CADES_BES");
    assert_eq!(rows[1]["queue_state"], "PENDING");
    let mut foreign = ctx.clone();
    foreign.org_id = OrgId::generate();
    assert_eq!(
        query
            .execute(&foreign, view(SIGNATURES))
            .await
            .expect_err("foreign org")
            .status,
        403
    );
    assert_eq!(
        run(VALIDATE, &target, "active").await?.data["status"],
        "MCHD_VERIFIED"
    );
    assert_eq!(
        query.execute(&ctx, view(MANDATES)).await?.data[0]["status"],
        "ACTIVE"
    );
    let tx = engine.host.begin_immediate_write().await?;
    tx.conn()?.execute(
        "UPDATE doc_mchd_cache SET received_at_ms=?2 WHERE org_id=?1",
        (
            org.as_str(),
            jiff::Timestamp::now().as_millisecond() - 300_001,
        ),
    )?;
    tx.commit()?;
    assert_eq!(
        query.execute(&ctx, view(MANDATES)).await?.data[0]["status"],
        "UNKNOWN"
    );
    services.0.store(2, Ordering::Relaxed);
    assert_eq!(
        run(VALIDATE, &target, "offline").await?.data["status"],
        "IN_PENDING_CPRR_RETRY"
    );
    let count = async |sql: &'static str| {
        engine
            .host
            .with_reader(|db| {
                Ok(db
                    .query_row(sql, [], |r| r.get::<_, i64>(0))
                    .expect("count"))
            })
            .await
    };
    assert_eq!(count("SELECT count(*) FROM doc_edo_delivery").await?, 0);
    services.0.store(1, Ordering::Relaxed);
    for idem in ["hold", "hold-repeat"] {
        assert_eq!(
            run(VALIDATE, &target, idem).await?.data["status"],
            "IN_HOLD_MCHD_2007"
        );
    }
    assert_eq!(count("SELECT count(*) FROM doc_edo_delivery WHERE effect_jcs LIKE '%US2007_MCHD_HOLD%' AND state='PENDING'").await?,1);
    assert_eq!(
        query.execute(&ctx, view(MANDATES)).await?.data[0]["status"],
        "REVOKED"
    );
    assert_eq!(count("SELECT count(*) FROM fin_journal_entry").await?, 0);
    Ok(())
}
