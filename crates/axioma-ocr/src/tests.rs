//! Unit tests for `axioma-ocr`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use aifina_authz::bank_memo::UntrustedData;
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_docs::ocr::pdf_hidden_span_sanitizer::{DecodedPage, Rect};
use aifina_docs::ocr::xpia_orchestrator::{
    StagedDocument, extract_clean_document, read_clean_blob,
};
use aifina_docs::ports::{OcrAuditPort, OcrDecoderPort};
use aifina_ports::ocr::{OcrPage, PreparedOcrExtraction};
use aifina_ports::{
    BoxFuture, CustodyBlobRef, CustodyHoldMode, CustodyHoldReceipt, CustodyIntegrityVerdict,
    CustodyPutReceipt, FileCustodyPort, OcrExtractionRequest, OcrPort, OcrSecurityFlag,
    SandboxQuota,
};
use sha2::{Digest, Sha256};

use crate::{OcrIntakeRequest, parse_qr_fields, prepare_ocr_intake, verify_scan_receipt};

#[derive(Default)]
struct MockCustody {
    blobs: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
}

impl FileCustodyPort for MockCustody {
    fn put_immutable_blob<'a>(
        &'a self,
        _org_id: &'a OrgId,
        bytes: &'a [u8],
        _content_type: &'a str,
        _idempotency_key: &'a str,
    ) -> BoxFuture<'a, Result<CustodyPutReceipt, ProblemDetails>> {
        Box::pin(async move {
            let sha = hex::encode(Sha256::digest(bytes));
            let key = format!("vault://sha256/{sha}");
            if let Ok(mut map) = self.blobs.lock() {
                map.insert(key.clone(), bytes.to_vec());
            }
            Ok(CustodyPutReceipt {
                blob_ref: CustodyBlobRef(key),
                sha256_hex: sha,
                size_bytes: bytes.len() as u64,
                deduplicated: false,
            })
        })
    }

    fn get_blob_stream<'a>(
        &'a self,
        _org_id: &'a OrgId,
        blob_ref: &'a CustodyBlobRef,
        _range_start: Option<u64>,
        _range_end_inclusive: Option<u64>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ProblemDetails>> {
        Box::pin(async move {
            let map = self
                .blobs
                .lock()
                .map_err(|_| ProblemDetails::from_code("aifina.storage.error", "lock"))?;
            map.get(&blob_ref.0).cloned().ok_or_else(|| {
                ProblemDetails::from_code("aifina.resource.not_found", "blob missing")
            })
        })
    }

    fn apply_retention_hold<'a>(
        &'a self,
        _org_id: &'a OrgId,
        _blob_ref: &'a CustodyBlobRef,
        _mode: CustodyHoldMode,
        _retain_until_epoch_seconds: i64,
    ) -> BoxFuture<'a, Result<CustodyHoldReceipt, ProblemDetails>> {
        Box::pin(async move { Err(ProblemDetails::from_code("aifina.not_used", "unused")) })
    }

    fn verify_custody_integrity<'a>(
        &'a self,
        _org_id: &'a OrgId,
        _blob_ref: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<CustodyIntegrityVerdict, ProblemDetails>> {
        Box::pin(async move { Err(ProblemDetails::from_code("aifina.not_used", "unused")) })
    }

    fn delete_blob<'a>(
        &'a self,
        _org_id: &'a OrgId,
        _blob_ref: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move { Ok(()) })
    }
}

fn test_ctx() -> Result<TenantCtx, Box<dyn std::error::Error>> {
    Ok(TenantCtx {
        tenant_id: TenantId::parse("ten_01J00000000000000000000001")?,
        org_id: OrgId::parse("org_01J00000000000000000000001")?,
        actor_id: ActorId::parse("usr_01J00000000000000000000001")?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::parse("ses_01J00000000000000000000001")?,
        active_role_id: "role_accountant".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::parse("cmd_01J00000000000000000000001")?,
        visible_direction_ids: "*".to_owned(),
        read_sensitive: false,
    })
}

#[test]
fn verify_scan_receipt_rejects_unclean_or_outdated_clamav() -> Result<(), Box<dyn std::error::Error>>
{
    let ctx = test_ctx()?;
    let dir = tempfile::tempdir()?;
    let tenant_dir = dir
        .path()
        .join(ctx.tenant_id.as_str())
        .join(ctx.org_id.as_str());
    std::fs::create_dir_all(&tenant_dir)?;

    let digest = "a".repeat(64);
    let blob_ref = CustodyBlobRef(format!("vault://sha256/{digest}"));
    let receipt_path = tenant_dir.join(format!("{digest}.json"));

    std::fs::write(
        &receipt_path,
        r#"{"engine":"ClamAV","version":[1,5,4],"verdict":"CLEAN","sizeBytes":10,"mimeType":"text/plain"}"#,
    )?;
    assert!(verify_scan_receipt(dir.path(), &ctx, &blob_ref).is_err());

    std::fs::write(
        &receipt_path,
        r#"{"engine":"ClamAV","version":[1,5,5],"verdict":"INFECTED","sizeBytes":10,"mimeType":"text/plain"}"#,
    )?;
    assert!(verify_scan_receipt(dir.path(), &ctx, &blob_ref).is_err());

    std::fs::write(
        &receipt_path,
        r#"{"engine":"ClamAV","version":[1,5,5],"verdict":"CLEAN","sizeBytes":10,"mimeType":"text/plain"}"#,
    )?;
    let (parsed_digest, receipt) = verify_scan_receipt(dir.path(), &ctx, &blob_ref)?;
    assert_eq!(parsed_digest, digest);
    assert_eq!(receipt.verdict, "CLEAN");
    Ok(())
}

struct MockOcrRuntime;

impl OcrDecoderPort for MockOcrRuntime {
    fn qr_payload(
        &self,
        bytes: &UntrustedData<Vec<u8>>,
        _limits: &SandboxQuota,
    ) -> Result<Option<String>, ProblemDetails> {
        Ok(Some(
            std::str::from_utf8(bytes.data())
                .map_err(crate::invalid)?
                .trim()
                .to_owned(),
        ))
    }

    fn pages(
        &self,
        _bytes: &UntrustedData<Vec<u8>>,
        _limits: &SandboxQuota,
    ) -> Result<Vec<DecodedPage>, ProblemDetails> {
        Ok(vec![DecodedPage {
            width: 1,
            height: 1,
            pixels: vec![[255, 255, 255]],
            spans: vec![],
            crop: Rect {
                left: 0,
                bottom: 0,
                right: 1,
                top: 1,
            },
        }])
    }
}

impl OcrAuditPort for MockOcrRuntime {
    fn record(
        &self,
        _request: &OcrExtractionRequest,
        _flag: OcrSecurityFlag,
        _count: usize,
    ) -> Result<(), ProblemDetails> {
        Ok(())
    }
}

impl OcrPort for MockOcrRuntime {
    fn extract_prepared<'a>(
        &'a self,
        _pages: &'a [OcrPage],
        _limits: &'a SandboxQuota,
    ) -> BoxFuture<'a, Result<PreparedOcrExtraction, ProblemDetails>> {
        Box::pin(async move {
            Ok(PreparedOcrExtraction {
                raw_text_hash_sha256: "a".repeat(64),
                cells: vec![],
                security_flags: Default::default(),
            })
        })
    }

    fn extract_structured_document<'a>(
        &'a self,
        _request: &'a OcrExtractionRequest,
    ) -> BoxFuture<'a, Result<aifina_ports::OcrExtractionResult, ProblemDetails>> {
        Box::pin(async { Err(crate::invalid("forbidden")) })
    }
}

#[tokio::test]
async fn prepare_ocr_intake_rejects_custody_digest_mismatch_and_stages_clean_qr()
-> Result<(), Box<dyn std::error::Error>> {
    let ctx = test_ctx()?;
    let dir = tempfile::tempdir()?;
    let tenant_dir = dir
        .path()
        .join(ctx.tenant_id.as_str())
        .join(ctx.org_id.as_str());
    std::fs::create_dir_all(&tenant_dir)?;

    let payload = b"ST00012|Name=Acme|PersonalAcc=40702810900000001234|BankName=ExampleBank|BIC=044525225|CorrespAcc=30101810400000000225|Sum=1250050";
    let digest = hex::encode(Sha256::digest(payload));
    let blob_ref = CustodyBlobRef(format!("vault://sha256/{digest}"));
    std::fs::write(
        tenant_dir.join(format!("{digest}.json")),
        format!(
            r#"{{"engine":"ClamAV","version":[1,5,5],"verdict":"CLEAN","sizeBytes":{},"mimeType":"text/plain"}}"#,
            payload.len()
        ),
    )?;

    let custody = MockCustody::default();
    if let Ok(mut map) = custody.blobs.lock() {
        map.insert(blob_ref.0.clone(), b"tampered".to_vec());
    }
    assert!(
        prepare_ocr_intake(
            &custody,
            dir.path(),
            &ctx,
            OcrIntakeRequest {
                blob_ref: blob_ref.clone(),
                supplier_party_id: None,
                qr_currency: None,
            },
        )
        .await
        .is_err()
    );

    if let Ok(mut map) = custody.blobs.lock() {
        map.insert(blob_ref.0.clone(), payload.to_vec());
    }
    let (_, receipt) = verify_scan_receipt(dir.path(), &ctx, &blob_ref)?;
    let bytes = read_clean_blob(&custody, &ctx.org_id, &blob_ref, receipt.size_bytes).await?;
    let req = OcrExtractionRequest {
        org_id: ctx.org_id.clone(),
        blob_ref,
        mime_type: receipt.mime_type,
        document_hint: None,
    };
    let runtime = MockOcrRuntime;
    let staged = extract_clean_document(&req, &bytes, &runtime, &runtime, &runtime).await?;
    match staged.data() {
        StagedDocument::Qr(qr) => {
            let (minor, acc, bic) = parse_qr_fields(qr)?;
            assert_eq!(minor, 1_250_050);
            assert_eq!(acc.as_deref(), Some("40702810900000001234"));
            assert_eq!(bic.as_deref(), Some("044525225"));
        }
        StagedDocument::Ocr(_) => return Err("expected QR".into()),
    }
    Ok(())
}

#[test]
fn parse_qr_fields_handles_fiscal_and_bank_formats() -> Result<(), Box<dyn std::error::Error>> {
    let (minor, acc, bic) = parse_qr_fields("t=20260101T1200&s=150.25&fn=1")?;
    assert_eq!(minor, 15025);
    assert_eq!(acc, None);
    assert_eq!(bic, None);
    Ok(())
}
