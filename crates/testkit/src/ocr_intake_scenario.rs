//! Immutable scanner inputs, failure evidence and catalog expectations shared by both stores.
use crate::{document_scenario::Call, edo_delivery_scenario::Res, ocr_attachment_scenario::*};
use aifina_core::{
    CommandReceiptId, DocumentId, OrgId, ProblemDetails, TenantCtx, TenantId,
    canonicalize_jcs_bytes, jcs_sha256_hex,
};
use aifina_ports::{
    CommandBus, CommandEnvelope, CommandReceipt, CustodyBlobRef, FileCustodyPort, SemanticQuery,
};
use serde_json::{Value, json};
use sha2::Digest;
use std::{fs, path::Path};

/// Optical source from the primary document corpus.
pub const PNG: &[u8] = include_bytes!("../fixtures/primary_document/fiscal_qr.png");
/// Digest bound by the scanner mount.
pub const DIGEST: &str = "636e41c5a0c610aaa850c6c6f8d16575253ad6f75f9e4cb115cbc4a50a188dd5";
/// Expected fiscal payload, irrespective of the transport or rendering.
pub const FISCAL: &str = "t=20260416T1200&s=244000.00&fn=1234567890123456&i=775&fp=2&n=1";
/// 64 pages including a raster QR on the second page.
pub const MIXED: &[u8] = include_bytes!("../fixtures/primary_document/ocr_mixed.pdf");
/// Worker failed closed.
pub const UNAVAILABLE: &str = "aifina.infra.upstream_unavailable";

/// Supply only parties and aliases from the existing fixture. No payment history.
pub fn catalog(ctx: &TenantCtx) -> Res<String> {
    let source = seed(ctx);
    let parties = source
        .split_once("INSERT INTO party_party")
        .ok_or("parties")?
        .1;
    let org = &ctx.org_id;
    let rows = parties
        .split_once("INSERT INTO bnk_connection")
        .ok_or("banks")?
        .0;
    let mut sql = format!("INSERT INTO party_party{rows}");
    if org.as_str() == ORG {
        sql.push_str(&format!("INSERT INTO doc_supplier_item_map(org_id,id,supplier_party_id,item_id,supplier_sku,gtin,raw_name,raw_name_blake3_hex,okei_group_code)
        VALUES('{org}','map_01J00000000000000000000003','{PAID}','sku_01J00000000000000000000003','Z','1234567890123','','af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262','COUNT');"));
        for n in 1..=3 {
            sql.push_str(&primary(n, 774 + n, 16, 24400000, 1, "RUB", PAID)?);
        }
    } else {
        sql.push_str(&format!("UPDATE doc_supplier_item_map SET item_id='sku_01J00000000000000000000009',gtin='1111111111111' WHERE org_id='{org}' AND supplier_party_id='{PAID}';"));
    }
    Ok(sql)
}

/// Exact negative outcome, including the portable problem code.
pub fn denied<T>(
    result: Result<T, ProblemDetails>,
    status: u16,
    code: &str,
) -> Res<ProblemDetails> {
    let e = result.err().ok_or("unexpected acceptance")?;
    assert_eq!((e.status, e.code.as_str()), (status, code), "{e}");
    Ok(e)
}

/// Recheck content-addressed redacted records on a fresh custody connection.
#[derive(Default)]
pub struct Failures(Vec<(CustodyBlobRef, Vec<u8>)>);
impl Failures {
    /// A failure record must have exactly the allowed fields, even after restart.
    pub async fn verify(&self, cas: &dyn FileCustodyPort, ctx: &TenantCtx) -> Res {
        for (reference, expected) in &self.0 {
            let actual = cas
                .get_blob_stream(&ctx.org_id, reference, None, None)
                .await?;
            assert_eq!(actual, *expected);
        }
        Ok(())
    }
    async fn record(
        &mut self,
        case: &Case<'_>,
        c: &Call,
        status: u16,
        code: &str,
        calls: [usize; 3],
        hidden: usize,
    ) -> Res {
        let ctx = TenantCtx {
            correlation_id: CommandReceiptId::generate(),
            ..case.ctx.clone()
        };
        let result = case
            .bus
            .dispatch(
                &ctx,
                CommandEnvelope {
                    command_key: c.key.into(),
                    idempotency_key: c.idempotency.clone(),
                    payload: c.body.clone(),
                },
            )
            .await;
        let error = denied(result, status, code)?;
        assert_eq!(error.detail, "OCR intake rejected");
        let reference = CustodyBlobRef(error.instance.ok_or("audit reference")?);
        let raw = case
            .cas
            .get_blob_stream(&ctx.org_id, &reference, None, None)
            .await?;
        let expected = canonicalize_jcs_bytes(&json!({
            "action":"OCR_INTAKE_FAILED","calls":calls,"code":code,"correlationId":ctx.correlation_id,
            "orgId":ctx.org_id,"requestSha256":jcs_sha256_hex(&c.body)?,
            "status":status,"suppressedSpans":hidden,"tenantId":ctx.tenant_id
        }))?;
        assert_eq!(raw, expected);
        assert_eq!(
            reference.0,
            crate::edo_delivery_scenario::reference(&expected)
        );
        self.0.push((reference, expected));
        Ok(())
    }
}

/// Production entrypoints bound by the host.
pub struct Case<'a> {
    /// Authenticated scope.
    pub ctx: &'a TenantCtx,
    /// Real immutable custody.
    pub cas: &'a dyn FileCustodyPort,
    /// Scoped command handler.
    pub bus: &'a dyn CommandBus,
    /// Authorized read model.
    pub reads: &'a dyn SemanticQuery,
    /// Private scanner fixture.
    pub root: &'a Path,
}
impl Case<'_> {
    /// All rejections precede the accepted request with the very same key.
    pub async fn receipts(&self) -> Res<(Call, Failures)> {
        let mut c = upload(self.cas, self.root, self.ctx, PNG, "image/png").await?;
        c.body["supplierPartyId"] = json!(PAID);
        assert_eq!(c.body["blobRef"], format!("vault://sha256/{DIGEST}"));
        let tenant = self.root.join(self.ctx.tenant_id.as_str());
        let file = tenant.join(ORG).join(format!("{DIGEST}.json"));
        let clean = fs::read(&file)?;
        let mut failed = Failures::default();
        fs::remove_file(&file)?;
        for other in [
            tenant.join(OrgId::generate().as_str()),
            self.root.join(TenantId::generate().as_str()).join(ORG),
        ] {
            fs::create_dir_all(&other)?;
            let moved = other.join(format!("{DIGEST}.json"));
            fs::write(&moved, &clean)?;
            failed.record(self, &c, 422, INVALID, [0; 3], 0).await?;
            fs::remove_file(moved)?;
        }
        failed.record(self, &c, 422, INVALID, [0; 3], 0).await?;
        for (field, value, status, code) in [
            ("engine", json!("untrusted"), 422, INVALID),
            ("version", json!([1, 5, 4]), 422, INVALID),
            ("expiresAtMs", json!(1), 422, INVALID),
            ("verdict", json!("PENDING"), 422, INVALID),
            ("verdict", json!("INFECTED"), 422, INVALID),
            ("sizeBytes", json!(0), 422, INVALID),
            ("sizeBytes", json!(495), 422, INVALID),
            ("sizeBytes", json!(497), 422, INVALID),
            (
                "sizeBytes",
                json!(134217729),
                413,
                "axioma.validation.invalid_payload",
            ),
        ] {
            let mut r: Value = serde_json::from_slice(&clean)?;
            r[field] = value;
            fs::write(&file, canonicalize_jcs_bytes(&r)?)?;
            failed.record(self, &c, status, code, [0; 3], 0).await?;
        }
        fs::write(file, clean)?;
        Ok((c, failed))
    }

    /// The PDF dependency bundle exercises the isolated PDF renderer independently of model weights.
    pub async fn documents(&self, failed: &mut Failures) -> Res {
        use base64::{Engine, engine::general_purpose::STANDARD};
        // An ordinary one-pixel PNG has no symbol. It must reach the prepared model port.
        let pixel=STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")?;
        let raster = upload(self.cas, self.root, self.ctx, &pixel, "image/png").await?;
        failed
            .record(self, &raster, 503, UNAVAILABLE, [1, 1, 0], 0)
            .await?;
        let bad = upload(
            self.cas,
            self.root,
            self.ctx,
            b"%PDF-broken",
            "application/pdf",
        )
        .await?;
        failed
            .record(self, &bad, 503, UNAVAILABLE, [1, 0, 0], 0)
            .await?;
        let external = pdf_runtime();
        eprintln!("PDF renderer installed: {external}");
        for (data, status, code, calls, hidden) in [
            (
                include_bytes!("../fixtures/primary_document/ocr_many.pdf").as_slice(),
                413,
                INVALID,
                [1, 0, 0],
                0,
            ),
            (
                include_bytes!("../fixtures/primary_document/ocr_oversize.pdf").as_slice(),
                413,
                INVALID,
                [1, 0, 0],
                0,
            ),
            (
                include_bytes!("../fixtures/primary_document/ocr_hidden.pdf").as_slice(),
                503,
                UNAVAILABLE,
                [1, 1, 1],
                1,
            ),
        ] {
            let c = upload(self.cas, self.root, self.ctx, data, "application/pdf").await?;
            if external {
                failed.record(self, &c, status, code, calls, hidden).await?;
            } else {
                failed
                    .record(self, &c, 503, UNAVAILABLE, [1, 0, 0], 0)
                    .await?;
            }
        }
        let mixed = upload(self.cas, self.root, self.ctx, MIXED, "application/pdf").await?;
        let file = self
            .root
            .join(self.ctx.tenant_id.as_str())
            .join(ORG)
            .join(format!("{}.json", hex::encode(sha2::Sha256::digest(MIXED))));
        let mut current: Value = serde_json::from_slice(&fs::read(&file)?)?;
        current["version"] = json!([1, 5, 6]);
        current["expiresAtMs"] = json!(4102444800000_i64);
        fs::write(file, canonicalize_jcs_bytes(&current)?)?;
        if !external {
            return failed
                .record(self, &mixed, 503, UNAVAILABLE, [1, 0, 0], 0)
                .await;
        }
        let r = send(self.bus, self.ctx, &mixed).await?;
        self.projection(&r, false).await
    }

    /// Conflicting codes, foreign-only mapping, absent alias and inactive supplier.
    pub async fn aliases(&self, scan: &Call) -> Res<Call> {
        let inactive = crate::ocr_attachment_scenario::scan(
            self.cas, self.root, self.ctx, "inactive", INACTIVE, 24400000,
        )
        .await?;
        let error = denied(send(self.bus, self.ctx, &inactive).await, 422, INVALID)?;
        assert_eq!(error.detail, "unknown supplier");
        let good = confirm(scan.clone(), 1);
        for (sku, gtin) in [
            ("X", "1234567890123"),
            ("missing", "1111111111111"),
            ("missing", "0000000000000"),
        ] {
            let mut bad = good.clone();
            bad.idempotency.push_str(gtin);
            bad.body["confirmation"]["item"] =
                json!({"sku":sku,"gtin":gtin,"rawName":"absent","okeiGroup":"COUNT"});
            let error = denied(send(self.bus, self.ctx, &bad).await, 422, INVALID)?;
            assert_eq!(
                error.detail,
                "missing or ambiguous supplier item in unit group"
            );
        }
        Ok(good)
    }

    /// One scoped immutable fiscal projection. Hash excludes only the hash field itself.
    pub async fn projection(&self, r: &CommandReceipt, supplier: bool) -> Res {
        let id = aggregate(r)?;
        let mut v = draft(self.reads, self.ctx, id).await?;
        assert_eq!(v["orgId"], ORG);
        assert_eq!(v["draftId"], id);
        assert_eq!(v["becQuarantineHold"], supplier);
        assert_eq!(
            v["facts"]["amount"],
            json!({"minor":"24400000","currency":"RUB"})
        );
        assert_eq!(
            v["facts"]["supplierPartyId"],
            json!(supplier.then_some(PAID))
        );
        assert_eq!(v["facts"]["evidence"]["qr"], FISCAL);
        assert_eq!(v["facts"]["suppressedSpans"], 0);
        let hash = v
            .as_object_mut()
            .ok_or("projection")?
            .remove("factsHash")
            .ok_or("missing hash")?;
        assert_eq!(hash, jcs_sha256_hex(&v)?);
        assert_eq!(r.data["factsHash"], hash);
        Ok(())
    }
    /// Confirm receipt identity after closing the writer without acknowledging success.
    pub async fn replay(&self, c: &Call, original: &CommandReceipt) -> Res {
        let r = send(self.bus, self.ctx, c).await?;
        assert!(r.idempotency_replayed);
        assert_eq!(r.cmd_receipt_id, original.cmd_receipt_id);
        assert_eq!(aggregate(&r)?, aggregate(original)?);
        assert_eq!(r.data["factsHash"], original.data["factsHash"]);
        self.projection(&r, true).await
    }
    /// A control owned by this scope must work before each denied access to the primary.
    pub async fn isolation(&self, id: &str) -> Res {
        let own = upload(self.cas, self.root, self.ctx, PNG, "image/png").await?;
        let r = send(self.bus, self.ctx, &own).await?;
        let data = draft(self.reads, self.ctx, aggregate(&r)?).await?;
        assert_eq!(data["orgId"], json!(self.ctx.org_id));
        assert_eq!(
            data["facts"]["amount"],
            json!({"minor":"24400000","currency":"RUB"})
        );
        denied(
            draft(self.reads, self.ctx, id).await,
            404,
            "aifina.resource.not_found",
        )?;
        let foreign = confirm(
            scan(self.cas, self.root, self.ctx, "foreign", PAID, 24400000).await?,
            1,
        );
        denied(
            send(self.bus, self.ctx, &foreign).await,
            404,
            "aifina.resource.not_found",
        )?;
        Ok(())
    }
}

/// Assert the transport returned a real draft identity.
pub fn aggregate(r: &CommandReceipt) -> Res<&str> {
    let id = r.data["aggregateId"].as_str().ok_or("draft id")?;
    DocumentId::parse(id)?;
    Ok(id)
}

/// Same projection in SQLite and PostgreSQL. Requiring both original and artifact detects partial commits.
pub const ORIGINALS: &str = "SELECT i.id,i.deal_fingerprint_sha256,i.original_source,e.message_id,
 (SELECT count(*) FROM doc_attachment a WHERE a.org_id=i.org_id AND a.document_id=i.id)
 FROM doc_primary_dedup_idx i JOIN doc_edo_envelope e ON e.org_id=i.org_id AND e.document_id=i.id
 JOIN doc_edo_artifact r ON r.org_id=e.org_id AND r.id=e.id
 WHERE i.org_id=$1 AND r.edo_state='IN_RECEIVED_RAW' ORDER BY i.id";

/// Scoped postconditions including the zero payment and posting invariants.
pub const EFFECTS: &str = "SELECT
 (SELECT count(*) FROM doc_primary_dedup_idx WHERE org_id=$1),
 (SELECT count(*) FROM doc_attachment WHERE org_id=$1),
 (SELECT count(*) FROM sys_audit_record WHERE org_id=$1 AND action='OCR_ORIGINAL_ATTACHED'),
 (SELECT count(*) FROM doc_draft_entry WHERE org_id=$1 AND source='OCR'),
 (SELECT count(*) FROM sys_audit_record WHERE org_id=$1 AND action='OCR_DRAFT_STAGED'),
 (SELECT count(*) FROM bnk_payment_order_58n WHERE org_id=$1),
 (SELECT count(*) FROM trs_payment_request WHERE org_id=$1),
 (SELECT count(*) FROM fin_journal_entry WHERE org_id=$1)";

/// Prefer the deployment bundle, otherwise check the same isolated interpreter as the worker.
pub fn pdf_runtime() -> bool {
    std::env::var_os("AIFINA_DOCLING_PACKAGES").is_some_and(|p|!p.is_empty())
      || std::process::Command::new("/usr/bin/python3").args(["-I","-c","import importlib.util as u; exit(int(any(u.find_spec(m) is None for m in ['pymupdf','numpy','cv2','PIL'])))"]).status().is_ok_and(|s|s.success())
}
