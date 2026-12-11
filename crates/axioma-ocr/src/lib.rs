//! Universal draft-only OCR intake over immutable custody, ClamAV CLEAN
//! receipts, isolated Docling execution (`aifina-parser-sandbox`), and XPIA
//! hidden-span sanitization.
#![forbid(unsafe_code)]

mod docling;

use std::path::{Path, PathBuf};

use aifina_authz::bank_memo::UntrustedData;
use aifina_core::{CurrencyCode, Money, PartyId, ProblemDetails, TenantCtx};
use aifina_docs::ocr::xpia_orchestrator::{
    StagedDocument, extract_clean_document, read_clean_blob,
};
use aifina_ports::{
    CustodyBlobRef, FileCustodyPort, OcrExtractionRequest, OcrExtractionResult, ParsedTabularSheet,
    TabularInputFormat, TabularParserPort,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use docling::DoclingRuntime;

/// Primary environment variable for the scanner-owned CLEAN receipt directory.
pub const ENV_OCR_SCAN_RECEIPTS: &str = "AXIOMA_OCR_SCAN_RECEIPTS";
/// Legacy fallback environment variable for the CLEAN receipt directory.
pub const ENV_OCR_SCAN_RECEIPTS_FALLBACK: &str = "AIFINA_OCR_SCAN_RECEIPTS";

pub(crate) fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
        .with_status(422)
}

pub(crate) fn unavailable(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.infra.upstream_unavailable", detail).with_status(503)
}

/// Request to prepare an OCR intake from an immutable custody reference.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OcrIntakeRequest {
    /// Content-addressed custody reference (`vault://sha256/<hex>`).
    pub blob_ref: CustodyBlobRef,
    /// Optional supplier party identifier.
    pub supplier_party_id: Option<PartyId>,
    /// Optional ISO-4217 currency code for QR amount extraction.
    #[serde(default)]
    pub qr_currency: Option<CurrencyCode>,
}

/// Scanner-owned ClamAV receipt certifying a scanned custody blob.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScanReceipt {
    /// Scanner engine name (must be `"ClamAV"`).
    pub engine: String,
    /// Scanner semantic version `[major, minor, patch]` (must be `>= [1, 5, 5]`).
    pub version: [u32; 3],
    /// Scan verdict (must be `"CLEAN"`).
    pub verdict: String,
    /// Exact byte length of the scanned blob (must be `> 0`).
    pub size_bytes: u64,
    /// Verified MIME type of the scanned blob.
    pub mime_type: String,
}

/// Extracted draft evidence from a CLEAN-certified custody blob.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OcrEvidence {
    /// Decoded QR payload string.
    Qr(String),
    /// Sanitized OCR extraction result.
    Ocr(OcrExtractionResult),
    /// Parsed tabular workbook sheets.
    Sheets(Vec<ParsedTabularSheet>),
}

/// Facts derived solely from an attested custody source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OcrFacts {
    /// Source custody reference.
    pub blob_ref: CustodyBlobRef,
    /// Optional supplier party identifier.
    pub supplier_party_id: Option<PartyId>,
    /// Optional extracted monetary amount.
    pub amount: Option<Money>,
    /// Optional extracted payee account number.
    pub payee_account: Option<String>,
    /// Optional extracted bank identifier code.
    pub bic: Option<String>,
    /// Extracted evidence payload.
    pub evidence: OcrEvidence,
    /// Number of hidden/suspicious spans suppressed by XPIA sanitization.
    pub suppressed_spans: usize,
}

/// Resolves the scanner-owned receipt mount (`AXIOMA_OCR_SCAN_RECEIPTS`,
/// falling back to `AIFINA_OCR_SCAN_RECEIPTS`).
pub fn receipt_root() -> Result<PathBuf, ProblemDetails> {
    std::env::var_os(ENV_OCR_SCAN_RECEIPTS)
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os(ENV_OCR_SCAN_RECEIPTS_FALLBACK).filter(|v| !v.is_empty()))
        .map(PathBuf::from)
        .ok_or_else(|| unavailable("ClamAV receipt directory is not configured"))
}

/// Validates `blob_ref` and reads its ClamAV `CLEAN` receipt from `receipt_dir`.
pub fn verify_scan_receipt(
    receipt_dir: &Path,
    ctx: &TenantCtx,
    blob_ref: &CustodyBlobRef,
) -> Result<(String, ScanReceipt), ProblemDetails> {
    let digest = blob_ref
        .0
        .strip_prefix("vault://sha256/")
        .filter(|s| {
            s.len() == 64
                && s.bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        })
        .ok_or_else(|| invalid("invalid custody reference"))?;
    let path = receipt_dir
        .join(ctx.tenant_id.as_str())
        .join(ctx.org_id.as_str())
        .join(format!("{digest}.json"));
    let receipt: ScanReceipt = serde_json::from_slice(
        &std::fs::read(path).map_err(|_| invalid("missing trusted scan receipt"))?,
    )
    .map_err(invalid)?;
    if receipt.engine != "ClamAV"
        || receipt.version < [1, 5, 5]
        || receipt.verdict != "CLEAN"
        || receipt.size_bytes == 0
    {
        return Err(invalid("a CLEAN ClamAV receipt is required"));
    }
    Ok((digest.to_owned(), receipt))
}

/// Verifies the ClamAV CLEAN receipt and custody digest before passing tainted
/// bytes to isolated Docling / tabular extractors with XPIA sanitization.
pub async fn prepare_ocr_intake(
    custody: &dyn FileCustodyPort,
    receipt_dir: &Path,
    ctx: &TenantCtx,
    intake: OcrIntakeRequest,
) -> Result<OcrFacts, ProblemDetails> {
    let (digest, receipt) = verify_scan_receipt(receipt_dir, ctx, &intake.blob_ref)?;
    let bytes = read_clean_blob(custody, &ctx.org_id, &intake.blob_ref, receipt.size_bytes).await?;
    if hex::encode(Sha256::digest(bytes.data())) != digest {
        return Err(invalid("custody digest differs from scan receipt"));
    }
    let org = ctx.org_id.clone();
    tokio::task::spawn_blocking(move || {
        tokio::runtime::Handle::current().block_on(extract(org, intake, receipt, bytes))
    })
    .await
    .map_err(|_| unavailable("OCR processing interrupted"))?
}

async fn extract(
    org: aifina_core::OrgId,
    intake: OcrIntakeRequest,
    receipt: ScanReceipt,
    bytes: UntrustedData<Vec<u8>>,
) -> Result<OcrFacts, ProblemDetails> {
    let mut amount = None;
    let mut payee_account = None;
    let mut bic = None;
    let runtime = DoclingRuntime::new(&receipt.mime_type);
    let evidence = if let Some(format) = workbook_format(&receipt.mime_type) {
        let bin = aifina_parser_sandbox::resolve_parser_worker_binary()
            .ok_or_else(|| unavailable("parser worker missing"))?;
        let host = aifina_parser_sandbox::SandboxedParserHost::new(bin, None);
        OcrEvidence::Sheets(host.parse_document(format, bytes.data())?)
    } else {
        let request = OcrExtractionRequest {
            org_id: org,
            blob_ref: intake.blob_ref.clone(),
            mime_type: receipt.mime_type.clone(),
            document_hint: None,
        };
        let staged = extract_clean_document(&request, &bytes, &runtime, &runtime, &runtime).await?;
        match staged.data() {
            StagedDocument::Qr(qr) => {
                let (minor, account, bank) = parse_qr_fields(qr)?;
                if let Some(currency) = intake.qr_currency {
                    amount = Some(Money::new(minor, currency).map_err(invalid)?);
                }
                payee_account = account;
                bic = bank;
                OcrEvidence::Qr(qr.clone())
            }
            StagedDocument::Ocr(result) => {
                let unique_digits = |n| {
                    let mut values = result
                        .cells
                        .iter()
                        .flat_map(|cell| cell.text_value.split(|c: char| !c.is_ascii_digit()))
                        .filter(|value| value.len() == n);
                    let first = values.next()?;
                    values.all(|other| other == first).then(|| first.to_owned())
                };
                payee_account = unique_digits(20);
                bic = unique_digits(9);
                OcrEvidence::Ocr(result.clone())
            }
        }
    };
    Ok(OcrFacts {
        blob_ref: intake.blob_ref,
        supplier_party_id: intake.supplier_party_id,
        amount,
        payee_account,
        bic,
        evidence,
        suppressed_spans: runtime.suppressed_count(),
    })
}

fn workbook_format(mime: &str) -> Option<TabularInputFormat> {
    match mime {
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => {
            Some(TabularInputFormat::Xlsx)
        }
        "application/vnd.ms-excel" => Some(TabularInputFormat::Xls),
        "application/vnd.ms-excel.sheet.binary.macroEnabled.12" => Some(TabularInputFormat::Xlsb),
        _ => None,
    }
}

/// Parses structured key-value QR payment payloads (`ST00012|...` or `key=val&...`).
pub fn parse_qr_fields(qr: &str) -> Result<(i64, Option<String>, Option<String>), ProblemDetails> {
    let bank = qr.strip_prefix("ST00012|");
    let mut amount = "";
    let mut account = None;
    let mut bic = None;
    for (key, value) in bank
        .unwrap_or(qr)
        .split(if bank.is_some() { '|' } else { '&' })
        .filter_map(|s| s.split_once('='))
    {
        match key {
            "Sum" if bank.is_some() => amount = value,
            "s" if bank.is_none() => amount = value,
            "PersonalAcc" => account = Some(value),
            "BIC" => bic = Some(value),
            _ => {}
        }
    }
    let fiscal;
    let digits = if bank.is_some() {
        amount
    } else {
        fiscal = amount.replace('.', "");
        &fiscal
    };
    if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return Err(invalid("QR requires an exact amount"));
    }
    Ok((
        digits.parse().map_err(invalid)?,
        account.map(str::to_owned),
        bic.map(str::to_owned),
    ))
}

#[cfg(test)]
mod tests;
