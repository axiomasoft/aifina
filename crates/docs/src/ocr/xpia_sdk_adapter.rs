//! Thin adapter delegating OCR page preparation and XPIA staging to `axioma-ocr`.

use aifina_authz::bank_memo::UntrustedData;
use erp_sdk_ocr::pdf_hidden_span_sanitizer::{
    DecodedPage as SdkDecodedPage, PdfSpan as SdkPdfSpan, Rect as SdkRect,
};
use erp_sdk_ocr::ports::{
    OcrAuditPort as SdkAuditPort, OcrDecoderPort as SdkDecoderPort,
    OcrFileCustodyPort as SdkCustodyPort,
};
use aifina_core::{OrgId, ProblemDetails};
use aifina_ports::{
    BoxFuture, CustodyBlobRef, CustodyHoldMode, CustodyHoldReceipt, CustodyIntegrityVerdict,
    CustodyPutReceipt, FileCustodyPort, OcrExtractionRequest, OcrPort, OcrSecurityFlag,
    SandboxQuota,
};

use super::StagedDocument;
use crate::ocr::pdf_hidden_span_sanitizer::{DecodedPage, Rect};
use crate::ports::{OcrAuditPort, OcrDecoderPort, OcrFileCustodyPort};

struct SdkCustody<'a>(&'a dyn OcrFileCustodyPort);

impl FileCustodyPort for SdkCustody<'_> {
    fn put_immutable_blob<'a>(
        &'a self,
        org: &'a OrgId,
        bytes: &'a [u8],
        content_type: &'a str,
        filename: &'a str,
    ) -> BoxFuture<'a, Result<CustodyPutReceipt, ProblemDetails>> {
        self.0
            .put_immutable_blob(org, bytes, content_type, filename)
    }

    fn get_blob_stream<'a>(
        &'a self,
        org: &'a OrgId,
        source: &'a CustodyBlobRef,
        start: Option<u64>,
        end: Option<u64>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ProblemDetails>> {
        self.0.get_blob_stream(org, source, start, end)
    }

    fn apply_retention_hold<'a>(
        &'a self,
        org: &'a OrgId,
        source: &'a CustodyBlobRef,
        mode: CustodyHoldMode,
        until_epoch_ms: i64,
    ) -> BoxFuture<'a, Result<CustodyHoldReceipt, ProblemDetails>> {
        self.0
            .apply_retention_hold(org, source, mode, until_epoch_ms)
    }

    fn verify_custody_integrity<'a>(
        &'a self,
        org: &'a OrgId,
        source: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<CustodyIntegrityVerdict, ProblemDetails>> {
        self.0.verify_custody_integrity(org, source)
    }

    fn delete_blob<'a>(
        &'a self,
        org: &'a OrgId,
        source: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        self.0.delete_blob(org, source)
    }
}

impl SdkCustodyPort for SdkCustody<'_> {
    fn clean_size<'a>(
        &'a self,
        org: &'a OrgId,
        source: &'a CustodyBlobRef,
    ) -> BoxFuture<'a, Result<u64, ProblemDetails>> {
        self.0.clean_size(org, source)
    }
}

fn to_sdk_rect(r: Rect) -> SdkRect {
    SdkRect {
        left: r.left,
        bottom: r.bottom,
        right: r.right,
        top: r.top,
    }
}

fn to_sdk_page(page: DecodedPage) -> SdkDecodedPage {
    SdkDecodedPage {
        width: page.width,
        height: page.height,
        pixels: page.pixels,
        crop: to_sdk_rect(page.crop),
        spans: page
            .spans
            .into_iter()
            .map(|span| SdkPdfSpan {
                text: span.text,
                contrast_milli: span.contrast_milli,
                opacity: span.opacity,
                font_millipt: span.font_millipt,
                render_mode: span.render_mode,
                bounds: to_sdk_rect(span.bounds),
            })
            .collect(),
    }
}

struct SdkDecoder<'a>(&'a dyn OcrDecoderPort);

impl SdkDecoderPort for SdkDecoder<'_> {
    fn qr_payload(
        &self,
        bytes: &erp_sdk_authz::bank_memo::UntrustedData<Vec<u8>>,
        limits: &SandboxQuota,
    ) -> Result<Option<String>, ProblemDetails> {
        let local = UntrustedData::external(bytes.data().clone());
        self.0.qr_payload(&local, limits)
    }

    fn pages(
        &self,
        bytes: &erp_sdk_authz::bank_memo::UntrustedData<Vec<u8>>,
        limits: &SandboxQuota,
    ) -> Result<Vec<SdkDecodedPage>, ProblemDetails> {
        let local = UntrustedData::external(bytes.data().clone());
        Ok(self
            .0
            .pages(&local, limits)?
            .into_iter()
            .map(to_sdk_page)
            .collect())
    }
}

struct SdkAudit<'a>(&'a dyn OcrAuditPort);

impl SdkAuditPort for SdkAudit<'_> {
    fn record(
        &self,
        request: &OcrExtractionRequest,
        flag: OcrSecurityFlag,
        count: usize,
    ) -> Result<(), ProblemDetails> {
        self.0.record(request, flag, count)
    }
}

fn from_sdk_staged(staged: erp_sdk_ocr::xpia_orchestrator::StagedDocument) -> StagedDocument {
    match staged {
        erp_sdk_ocr::xpia_orchestrator::StagedDocument::Qr(qr) => StagedDocument::Qr(qr),
        erp_sdk_ocr::xpia_orchestrator::StagedDocument::Ocr(result) => StagedDocument::Ocr(result),
    }
}

pub(super) async fn stage_ocr_document_sdk(
    request: &OcrExtractionRequest,
    custody: &dyn OcrFileCustodyPort,
    decoder: &dyn OcrDecoderPort,
    ocr: &dyn OcrPort,
    audit: &dyn OcrAuditPort,
) -> Result<UntrustedData<StagedDocument>, ProblemDetails> {
    let sdk_custody = SdkCustody(custody);
    let sdk_decoder = SdkDecoder(decoder);
    let sdk_audit = SdkAudit(audit);
    let staged = erp_sdk_ocr::xpia_orchestrator::stage_ocr_document(
        request,
        &sdk_custody,
        &sdk_decoder,
        ocr,
        &sdk_audit,
    )
    .await?;
    Ok(UntrustedData::external(from_sdk_staged(
        match staged.data() {
            erp_sdk_ocr::xpia_orchestrator::StagedDocument::Qr(qr) => {
                erp_sdk_ocr::xpia_orchestrator::StagedDocument::Qr(qr.clone())
            }
            erp_sdk_ocr::xpia_orchestrator::StagedDocument::Ocr(result) => {
                erp_sdk_ocr::xpia_orchestrator::StagedDocument::Ocr(result.clone())
            }
        },
    )))
}

pub(super) async fn read_clean_blob_sdk(
    custody: &dyn FileCustodyPort,
    org: &OrgId,
    blob: &CustodyBlobRef,
    size: u64,
) -> Result<UntrustedData<Vec<u8>>, ProblemDetails> {
    let bytes = erp_sdk_ocr::xpia_orchestrator::read_clean_blob(custody, org, blob, size).await?;
    Ok(UntrustedData::external(bytes.data().clone()))
}

pub(super) async fn extract_clean_document_sdk(
    request: &OcrExtractionRequest,
    bytes: &UntrustedData<Vec<u8>>,
    decoder: &dyn OcrDecoderPort,
    ocr: &dyn OcrPort,
    audit: &dyn OcrAuditPort,
) -> Result<UntrustedData<StagedDocument>, ProblemDetails> {
    let sdk_bytes = erp_sdk_authz::bank_memo::UntrustedData::external(bytes.data().clone());
    let sdk_decoder = SdkDecoder(decoder);
    let sdk_audit = SdkAudit(audit);
    let staged = erp_sdk_ocr::xpia_orchestrator::extract_clean_document(
        request,
        &sdk_bytes,
        &sdk_decoder,
        ocr,
        &sdk_audit,
    )
    .await?;
    let converted = from_sdk_staged(match staged.data() {
        erp_sdk_ocr::xpia_orchestrator::StagedDocument::Qr(qr) => {
            erp_sdk_ocr::xpia_orchestrator::StagedDocument::Qr(qr.clone())
        }
        erp_sdk_ocr::xpia_orchestrator::StagedDocument::Ocr(result) => {
            erp_sdk_ocr::xpia_orchestrator::StagedDocument::Ocr(result.clone())
        }
    });
    Ok(bytes.derived(converted))
}
