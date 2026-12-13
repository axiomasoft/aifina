//! Host-linked production decoder and EDO ports, kept out of testkit's dependency graph.
use aifina_core::{OrgId, ProblemDetails};
use aifina_docs::{
    ocr::xpia_orchestrator::{StagedDocument, stage_ocr_document},
    ports::OcrFileCustodyPort,
};
use aifina_ports::{
    BoxFuture, CustodyBlobRef, CustodyHoldMode, CustodyHoldReceipt, CustodyIntegrityVerdict,
    CustodyPutReceipt, FileCustodyPort, OcrExtractionRequest,
};
use aifina_store_sqlite::engines::{
    edo_commands::{Change, EdoWorkStore},
    ocr::Docling,
};
use aifina_testkit::{
    document_scenario::Call,
    edo_delivery_scenario::{Res, sync},
    ocr_attachment_scenario::*,
    ocr_intake_scenario::*,
};
use serde_json::json;
use std::time::{Duration, Instant};
use tokio::sync::Barrier;

/// Bind the scanner mount before starting the child runtime, without global environment edits.
pub(super) fn parent(name: &str) -> Res<bool> {
    if std::env::var_os("OCR_INTAKE_CHILD").is_some() {
        return Ok(false);
    }
    let temp = tempfile::tempdir()?;
    let status = std::process::Command::new(std::env::current_exe()?)
        .env("OCR_INTAKE_CHILD", "1")
        .env("AIFINA_OCR_SCAN_RECEIPTS", temp.path())
        .env_remove("AIFINA_DOCLING_MODELS")
        .args(["--exact", name, "--nocapture"])
        .status()?;
    assert!(status.success());
    Ok(true)
}

// Delegate all vault operations to the host. Independently attest the fixed fixture only.
struct Attested<'a>(&'a dyn FileCustodyPort, bool);
impl FileCustodyPort for Attested<'_> {
    fn put_immutable_blob<'a>(
        &'a self,
        o: &'a OrgId,
        b: &'a [u8],
        t: &'a str,
        k: &'a str,
    ) -> BoxFuture<'a, Result<CustodyPutReceipt, ProblemDetails>> {
        self.0.put_immutable_blob(o, b, t, k)
    }
    fn get_blob_stream<'a>(
        &'a self,
        o: &'a OrgId,
        b: &'a CustodyBlobRef,
        start: Option<u64>,
        end: Option<u64>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ProblemDetails>> {
        assert!(self.1);
        assert_eq!((start, end), (Some(0), Some(495)));
        self.0.get_blob_stream(o, b, start, end)
    }
    fn apply_retention_hold<'a>(
        &'a self,
        o: &'a OrgId,
        b: &'a CustodyBlobRef,
        m: CustodyHoldMode,
        t: i64,
    ) -> BoxFuture<'a, Result<CustodyHoldReceipt, ProblemDetails>> {
        self.0.apply_retention_hold(o, b, m, t)
    }
    fn verify_custody_integrity<'a>(
        &'a self,
        o: &'a OrgId,
        b: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<CustodyIntegrityVerdict, ProblemDetails>> {
        self.0.verify_custody_integrity(o, b)
    }
    fn delete_blob<'a>(
        &'a self,
        o: &'a OrgId,
        b: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        self.0.delete_blob(o, b)
    }
}
impl OcrFileCustodyPort for Attested<'_> {
    fn clean_size<'a>(
        &'a self,
        o: &'a OrgId,
        b: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<u64, ProblemDetails>> {
        Box::pin(async move {
            assert_eq!(o.as_str(), ORG);
            assert_eq!(b.0, format!("vault://sha256/{DIGEST}"));
            self.1
                .then_some(496)
                .ok_or_else(|| ProblemDetails::from_code(INVALID, "not clean").with_status(422))
        })
    }
}

pub(super) async fn staging(case: &Case<'_>) -> Res {
    let request = OcrExtractionRequest {
        org_id: case.ctx.org_id.clone(),
        blob_ref: CustodyBlobRef(format!("vault://sha256/{DIGEST}")),
        mime_type: "image/png".into(),
        document_hint: None,
    };
    for (clean, seconds, counts) in [
        (false, 45, [0, 0, 0]),
        (true, 0, [0, 0, 0]),
        (true, 45, [1, 0, 0]),
    ] {
        let rt = Docling::new("image/png", Instant::now() + Duration::from_secs(seconds));
        let result = stage_ocr_document(&request, &Attested(case.cas, clean), &rt, &rt, &rt).await;
        assert_eq!(rt.counts(), counts);
        if !clean {
            denied(result, 422, INVALID)?;
        } else if seconds == 0 {
            denied(result, 503, UNAVAILABLE)?;
        } else {
            let staged = result?;
            assert!(matches!(staged.data(),StagedDocument::Qr(s) if s==FISCAL));
            assert_eq!(aifina_core::canonicalize_jcs_bytes(staged.bounds())?,br#"{"allow_bank_account_mutation":false,"allow_party_mutation":false,"draft_only":true,"tools":[],"write_scope":["DocDraftEntryCreate"]}"#);
        }
    }
    Ok(())
}

/// Case 775 is already attached, 776 has an EDO original first, 777 races the two writers.
pub(super) async fn compete(case: &Case<'_>, store: &dyn EdoWorkStore, first: &Call) -> Res<bool> {
    let ctx = case.ctx;
    let mut attached = false;
    for n in 1..=3 {
        let request = sync("DIADOC", n);
        send(case.bus, ctx, &request).await?;
        let key = &request.idempotency;
        let xml = format!("<Original id=\"{n}\"/>");
        let blob = case
            .cas
            .put_immutable_blob(&ctx.org_id, xml.as_bytes(), "application/xml", key)
            .await?;
        let event = serde_json::from_value(json!({"documentId":doc(n),"participant":"supplier",
            "messageId":format!("invoice{n}"),"entityId":"title","state":"IN_RECEIVED_RAW",
            "custodyRefs":[blob.blob_ref]}))?;
        let finish = store.apply(
            ctx,
            key,
            Change::Finish {
                expected: None,
                next: None,
                events: vec![event],
                more: false,
            },
        );
        if n == 1 {
            finish.await?;
            let mut other = first.clone();
            other.idempotency.push_str("-other");
            other.body["confirmation"]["documentId"] = json!(doc(2));
            denied(send(case.bus, ctx, &other).await, 409, DUP)?;
            continue;
        }
        let call = confirm(
            scan(
                case.cas,
                case.root,
                ctx,
                &format!("invoice{n}"),
                PAID,
                24400000,
            )
            .await?,
            n,
        );
        if n == 2 {
            finish.await?;
            denied(send(case.bus, ctx, &call).await, 409, DUP)?;
        } else {
            let gate = Barrier::new(2);
            let (a, b) = tokio::join!(
                async {
                    gate.wait().await;
                    send(case.bus, ctx, &call).await
                },
                async {
                    gate.wait().await;
                    finish.await
                }
            );
            b?;
            match a {
                Ok(r) => {
                    assert!(!r.idempotency_replayed);
                    let v = draft(case.reads, ctx, aggregate(&r)?).await?;
                    check(&v, PAID, true)?;
                    attached = true;
                }
                Err(e) => {
                    denied::<()>(Err(e), 409, DUP)?;
                }
            }
        }
    }
    eprintln!(
        "originals 775=attached 776=409 777={}",
        if attached { "attached" } else { "409" }
    );
    Ok(attached)
}

/// Persisted identities and economic hashes, in document order.
pub(super) fn outcomes(rows: Vec<(String, String, String, String, i64)>, attached: bool) {
    let expected = [
        (1, HASH, 1),
        (
            2,
            "4fe64525ad7cb8cb6755abe706970a0f04211a7ceffb6b4445e8f6072cfe0a94",
            0,
        ),
        (
            3,
            "c45cfd40cc3f83f511e59b6311f9fa385a1da93e7150e5521d7ef2f156b048e0",
            i64::from(attached),
        ),
    ];
    assert_eq!(
        rows,
        expected.map(|(n, hash, count)| (
            doc(n),
            hash.into(),
            "EDO".into(),
            format!("invoice{n}"),
            count
        ))
    );
}
