use super::*;
use aifina_authz::human_actor_proof::TrustedMfaEvidence;
use erp_sdk_edo::{MailboxId, OperatorCode, OutboundDocumentPackage};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use aifina_core::{PrefixedUlid, ProblemDetails, canonicalize_jcs_bytes};
use aifina_ports::{
    BoxFuture, EgressHttpMethod, EgressPort, EgressRequest, EgressResponse, HumanActorProof, edo::*,
};
use std::sync::Mutex;
use aifina_store_sqlite::engines::edo_sync_worker::{EdoSyncWorker, MailboxConfig};

#[derive(Default)]
struct Capture(Mutex<Vec<EgressRequest>>);
impl EgressPort for Capture {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let mut log = self.0.lock().expect("requests");
            log.push(r.clone());
            let bytes: &[u8] = if r.target_uri.contains("/ShelfUploadPartInit?") {
                b"dd-api-file".as_slice()
            } else if r.target_uri.contains("/ShelfUploadPart?") {
                if log.len() == 2 && r.target_uri.ends_with("isLastPart=false") {
                    b"[1]"
                } else {
                    b"[]"
                }
            } else {
                br#"{"Entities":[{"EntityId":"entity"}],"MessageId":"accepted"}"#
            };
            Ok(EgressResponse {
                status_code: 200,
                body_bytes: bytes.to_vec(),
                headers: Default::default(),
            })
        })
    }
}
fn check(
    log: &[EgressRequest],
    len: usize,
    parts: &[usize],
    id: &PrefixedUlid,
    org: &OrgId,
) -> Res {
    let (post, uploads) = log.split_last().ok_or("missing post")?;
    assert_eq!(uploads.len(), parts.len());
    for req in log {
        assert_eq!(&req.org_id, org);
        assert_eq!(req.tls_pin_sha256.as_deref(), Some("1".repeat(64).as_str()));
        assert_eq!(req.method, EgressHttpMethod::Post);
        assert_eq!(req.connector_key.to_lowercase(), "diadoc");
    }
    for (i, (req, &size)) in uploads.iter().zip(parts).enumerate() {
        let index = if parts.len() == 5 && i >= 2 { i - 2 } else { i };
        let path = if index == 0 {
            "ShelfUploadPartInit?fileExtension=.xml&isLastPart=false".to_owned()
        } else {
            format!(
                "ShelfUploadPart?fileName=dd-api-file&partIndex={index}&isLastPart={}",
                i + 1 == parts.len()
            )
        };
        assert_eq!(req.target_uri, format!("https://operator.test/{path}"));
        assert_eq!(req.headers["Content-Type"], "application/octet-stream");
        let expected = vec![b'A' + u8::try_from(index)?; size];
        assert_eq!(req.body_bytes.as_deref(), Some(expected.as_slice()));
    }
    assert_eq!(
        post.target_uri,
        format!("https://operator.test/V3/PostMessage?operationId={id}")
    );
    let signed = if parts.is_empty() {
        json!({"Content":STANDARD.encode(vec![b'A';len]),"Signature":"Y21z"})
    } else {
        json!({"NameOnShelf":"dd-api-file","Signature":"Y21z"})
    };
    let expected = canonicalize_jcs_bytes(&json!({"FromBoxId":"box","ToBoxId":"2BM-recipient",
        "DocumentAttachments":[{"TypeNamedId":"UPD","SignedContent":signed}]}))?;
    assert_eq!(post.body_bytes.as_deref(), Some(expected.as_slice()));
    Ok(())
}
#[tokio::test]
async fn signed_titles_match_registry_with_pinned_shelf_retry() -> Res {
    let (_root, _, _, org, init) = journal_host::initialize().await?;
    let ctx = init.core.settlement_ports().3?;
    let custody = init.core.statement_custody();
    let now: jiff::Timestamp = "2026-03-01T00:00:00Z".parse()?;
    let mailbox = json!({"orgId":org,"mailbox":{"operatorCode":"DIADOC","boxId":"box"},
        "endpoint":"https://operator.test","pin":"1".repeat(64),"initialCursor":"{}"});
    let mut config: MailboxConfig = serde_json::from_value(mailbox.clone())?;
    let unconfigured: MailboxConfig = serde_json::from_value(mailbox)?;
    aifina_client_bridge::registries::configure_edo_upload(&mut config);
    let sdk = erp_sdk_edo::MailboxConfig {
        org_id: org.clone(),
        mailbox: erp_sdk_edo::Mailbox {
            operator_code: OperatorCode::parse("diadoc")?,
            box_id: MailboxId::parse("box")?,
        },
        endpoint: "https://operator.test".into(),
        tls_pin_sha256: "1".repeat(64),
        initial_cursor: "{}".into(),
        spool_dir: None,
    };
    let plugin = aifina_testkit::ru_harness::build_ru_test_registries()?
        .edo
        .resolve(&sdk.mailbox.operator_code)?;
    let proof = HumanActorProof {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        proof_token: "approval".into(),
        issued_at_epoch_seconds: now.as_second(),
        max_age_seconds: 60,
    };
    let evidence = TrustedMfaEvidence {
        actor_user_id: ctx.actor_id.clone(),
        session_id: ctx.session_id.clone(),
        verified: true,
        factor_kind: "gost_ukep".into(),
        issued_at_epoch_seconds: now.as_second(),
        payment_scope: None,
        bound_operation: Some("edo.document.sign_ukep".into()),
        bound_account: None,
        bound_amount_minor: None,
    };
    for (len, parts) in [
        (511_999, &[][..]),
        (512_000, &[]),
        (512_001, &[512_000, 1]),
        (1_024_003, &[512_000, 512_000, 512_000, 512_000, 3]),
    ] {
        let id = PrefixedUlid::from_parts("cmd", 0, 0, u64::try_from(len)?)?;
        let bytes = (0..len)
            .map(|i| {
                if i < 512_000 {
                    b'A'
                } else if i < 1_024_000 {
                    b'B'
                } else {
                    b'C'
                }
            })
            .collect();
        let package = OutboundEdoPackage {
            sender_box_id: EdoBoxId("box".into()),
            counterparty_participant_id: "2BM-recipient".into(),
            document_format_code: "UPD".into(),
            xml_bytes: bytes,
            detached_signature_bytes: Some(b"cms".to_vec()),
        };
        let direct = Capture::default();
        let mut worker = EdoSyncWorker {
            ctx: &ctx,
            egress: &direct,
            config: &config,
            now,
            custody,
            validator: &delivery::ReceiptSchema,
            evidence: None,
            legacy_receipt: None,
        };
        let e = worker
            .send_signed_upd(&org, &id, &proof, &package)
            .await
            .expect_err("absent MFA");
        assert_eq!(
            (e.status, e.code.as_str()),
            (403, "aifina.auth.ai_execution_forbidden")
        );
        worker.evidence = Some(&evidence);
        let empty = HumanActorProof {
            proof_token: String::new(),
            ..proof.clone()
        };
        let e = worker
            .send_signed_upd(&org, &id, &empty, &package)
            .await
            .expect_err("missing proof token");
        assert_eq!(
            (e.status, e.code.as_str()),
            (403, "aifina.auth.ai_execution_forbidden")
        );
        if len == 512_001 {
            worker.config = &unconfigured;
            let e = worker
                .send_signed_upd(&org, &id, &proof, &package)
                .await
                .expect_err("attachment transport absent");
            assert_eq!((e.status, e.code.as_str()), (422, "aifina.edo.invalid"));
            worker.config = &config;
        }
        assert!(direct.0.lock().expect("requests").is_empty());
        if parts.len() == 5 {
            let e = worker
                .send_signed_upd(&org, &id, &proof, &package)
                .await
                .expect_err("missing part");
            assert_eq!((e.status, e.code.as_str()), (502, "axioma.edo.upstream"));
            assert_eq!(direct.0.lock().expect("requests").len(), 2);
        }
        let receipt = worker.send_signed_upd(&org, &id, &proof, &package).await?;
        assert_eq!(
            (receipt.message_id.as_str(), receipt.entity_id.as_str()),
            ("accepted", "entity")
        );
        check(&direct.0.lock().expect("requests"), len, parts, &id, &org)?;
        let operator = Capture::default();
        let mut approval = evidence.to_axioma();
        approval.bound_operation = Some("edo.document.sign_dispatch".into());
        let registry_worker = erp_sdk_edo::EdoSyncWorker {
            plugin: plugin.as_ref(),
            mfa_evidence: Some(&approval),
            ctx: &ctx,
            egress: &operator,
            config: &sdk,
            now,
            custody,
            validator: &delivery::ReceiptSchema,
            cutoff_policy: &erp_sdk_edo::DefaultStandardReceiptCutoff,
        };
        let signed = OutboundDocumentPackage {
            sender_box_id: MailboxId::parse("box")?,
            counterparty_participant_id: "2BM-recipient".into(),
            document_format_code: "UPD".into(),
            payload_bytes: package.xml_bytes,
            detached_signature_bytes: b"cms".to_vec(),
            metadata_jcs: None,
        };
        if parts.len() == 5 {
            let e = registry_worker
                .send_signed_document(&id, &proof, &signed)
                .await
                .expect_err("missing part");
            assert_eq!((e.status, e.code.as_str()), (502, "axioma.edo.upstream"));
        }
        registry_worker
            .send_signed_document(&id, &proof, &signed)
            .await?;
        check(&operator.0.lock().expect("requests"), len, parts, &id, &org)?;
    }
    shutdown_graceful(&init.core, 5000).await?;
    Ok(())
}
