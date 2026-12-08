//! Draft-only staging from a clean immutable source to bounded, tainted OCR data.
use crate::ports::{OcrAuditPort, OcrDecoderPort, OcrFileCustodyPort};
use aifina_authz::bank_memo::UntrustedData;
use aifina_core::ProblemDetails;
use aifina_ports::{
    OcrExtractionRequest, OcrExtractionResult, OcrPort, OcrSecurityFlag, SandboxQuota,
};
use aifina_render::hsv_stamp_filter::hsv_stamp_filter;
use std::collections::BTreeMap;

/// Extraction outcome under the same frozen draft plan as the source.
#[derive(Debug)]
pub enum StagedDocument {
    /// Structured payment or cash-register QR payload.
    Qr(String),
    /// Structured coordinates, fields and audit flags from prepared pages.
    Ocr(OcrExtractionResult),
}

fn supported_qr(payload: &str) -> bool {
    if payload.len() > 4096 || payload.chars().any(char::is_control) {
        return false;
    }
    let payment = payload.strip_prefix("ST00012|");
    let (body, separator) = payment.map_or((payload, '&'), |body| (body, '|'));
    let mut fields = BTreeMap::new();
    for field in body.split(separator) {
        let Some((key, value)) = field.split_once('=') else {
            return false;
        };
        if key.is_empty() || value.is_empty() || fields.insert(key, value).is_some() {
            return false;
        }
    }
    let digits = |key, len| {
        fields
            .get(key)
            .is_some_and(|s| s.len() == len && s.bytes().all(|b| b.is_ascii_digit()))
    };
    if payment.is_some() {
        fields.contains_key("Name")
            && fields.contains_key("BankName")
            && digits("PersonalAcc", 20)
            && digits("CorrespAcc", 20)
            && digits("BIC", 9)
    } else {
        fields.get("t").is_some_and(|s| {
            s.split_once('T').is_some_and(|(d, t)| {
                d.len() == 8
                    && matches!(t.len(), 4 | 6)
                    && d.bytes().chain(t.bytes()).all(|b| b.is_ascii_digit())
            })
        }) && fields.get("s").is_some_and(|s| {
            s.split_once('.').is_some_and(|(r, k)| {
                !r.is_empty()
                    && k.len() == 2
                    && r.bytes().chain(k.bytes()).all(|b| b.is_ascii_digit())
            })
        }) && digits("fn", 16)
            && ["i", "fp"].iter().all(|k| {
                fields
                    .get(k)
                    .is_some_and(|s| s.bytes().all(|b| b.is_ascii_digit()))
            })
            && matches!(fields.get("n"), Some(&"1" | &"2" | &"3" | &"4"))
    }
}

/// Check CLEAN, freeze capabilities before reading, and extract only from sanitized pages.
pub async fn stage_ocr_document(
    request: &OcrExtractionRequest,
    custody: &dyn OcrFileCustodyPort,
    decoder: &dyn OcrDecoderPort,
    ocr: &dyn OcrPort,
    audit: &dyn OcrAuditPort,
) -> Result<UntrustedData<StagedDocument>, ProblemDetails> {
    let size = custody
        .clean_size(&request.org_id, &request.blob_ref)
        .await?;
    let bytes = read_clean_blob(custody, &request.org_id, &request.blob_ref, size).await?;
    extract_clean_document(request, &bytes, decoder, ocr, audit).await
}

/// Freeze draft-only authority before reading the attested byte range from tenant custody.
pub async fn read_clean_blob(
    custody: &dyn aifina_ports::FileCustodyPort,
    org: &aifina_core::OrgId,
    blob: &aifina_ports::CustodyBlobRef,
    size: u64,
) -> Result<UntrustedData<Vec<u8>>, ProblemDetails> {
    SandboxQuota::check_document_size(size, 0)?;
    if size == 0 {
        return Err(crate::invalid("empty OCR source"));
    }
    let source = UntrustedData::external(blob);
    let bytes = custody
        .get_blob_stream(org, source.data(), Some(0), Some(size - 1))
        .await?;
    if bytes.len() as u64 != size {
        return Err(crate::invalid("CLEAN receipt size mismatch"));
    }
    Ok(source.derived(bytes))
}

/// Extract from bytes already bound to a verified custody receipt and frozen draft scope.
pub async fn extract_clean_document(
    request: &OcrExtractionRequest,
    bytes: &UntrustedData<Vec<u8>>,
    decoder: &dyn OcrDecoderPort,
    ocr: &dyn OcrPort,
    audit: &dyn OcrAuditPort,
) -> Result<UntrustedData<StagedDocument>, ProblemDetails> {
    let limits = SandboxQuota::default_spreadsheet();
    if let Some(qr) = decoder
        .qr_payload(bytes, &limits)?
        .filter(|s| supported_qr(s))
    {
        return Ok(bytes.derived(StagedDocument::Qr(qr)));
    }
    let mut pages = Vec::new();
    let mut removed = 0;
    let mut decoded_bytes = 0_u64;
    let mut spans = 0_u64;
    let mut remaining_mask_bytes = limits.max_uncompressed_bytes;
    for page in decoder.pages(bytes, &limits)? {
        let pixels = page.pixels.len() as u64;
        decoded_bytes = decoded_bytes.saturating_add(pixels.saturating_mul(3));
        spans += page.spans.len() as u64;
        for span in &page.spans {
            decoded_bytes = decoded_bytes.saturating_add(span.text.len() as u64);
        }
        SandboxQuota::check_document_size(decoded_bytes, spans)?;
        let (mut page, hidden) = page.strip_hidden_spans(&mut remaining_mask_bytes)?;
        removed += hidden;
        hsv_stamp_filter(&mut page.pixels);
        pages.push(page);
    }
    if pages.is_empty() {
        return Err(crate::invalid("no OCR pages"));
    }
    if removed > 0 {
        audit.record(request, OcrSecurityFlag::PromptInjectionAttempt, removed)?;
    }
    let mut result = ocr.extract_prepared(&pages, &limits).await?;
    SandboxQuota::check_document_size(0, result.cells.len() as u64)?;
    let mut result_bytes = 0_u64;
    for cell in &result.cells {
        let bbox = cell.box_coords;
        if bbox.page_index as usize >= pages.len()
            || u32::from(bbox.x_milli) + u32::from(bbox.width_milli) > 1000
            || u32::from(bbox.y_milli) + u32::from(bbox.height_milli) > 1000
            || !(0..=1_000_000_000).contains(&cell.confidence_nano)
        {
            return Err(crate::invalid("invalid OCR cell coordinates or confidence"));
        }
        result_bytes = result_bytes
            .saturating_add(cell.text_value.len() as u64)
            .saturating_add(cell.field_key.len() as u64);
    }
    SandboxQuota::check_document_size(result_bytes, result.cells.len() as u64)?;
    if removed > 0 {
        result
            .security_flags
            .insert(OcrSecurityFlag::PromptInjectionAttempt);
    }
    Ok(bytes.derived(StagedDocument::Ocr(OcrExtractionResult {
        blob_ref: request.blob_ref.clone(),
        cells: result.cells,
        security_flags: result.security_flags,
        raw_text_hash_sha256: result.raw_text_hash_sha256,
    })))
}
