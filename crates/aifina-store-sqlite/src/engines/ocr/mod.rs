//! Draft-only OCR intake over immutable custody and scanner-owned CLEAN receipts.
mod docling;
pub mod storage;

use aifina_authz::bank_memo::UntrustedData;
use aifina_core::{DocumentId, Money, PartyId, ProblemDetails, TenantCtx};
use aifina_docs::ocr::xpia_orchestrator::{StagedDocument, extract_clean_document};
use aifina_ports::{
    CustodyBlobRef, FileCustodyPort, OcrExtractionRequest, TabularInputFormat, TabularParserPort,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Production command and read projection on both transports.
pub const INTAKE: &str = "docs.ocr_intake";
/// Authorized OCR draft projection.
pub const GET: &str = "docs.ocr_draft";

use crate::engines::upd_503_ukd_502::invalid;
fn unavailable(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.infra.upstream_unavailable", detail).with_status(503)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Intake {
    blob_ref: CustodyBlobRef,
    supplier_party_id: Option<PartyId>,
    confirmation: Option<Confirmation>,
}

// The caller may identify a saved primary, never supply its economic terms or channel.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Confirmation {
    document_id: DocumentId,
    item: Option<PrintedItem>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PrintedItem {
    sku: Option<String>,
    gtin: Option<String>,
    raw_name: String,
    okei_group: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ScanReceipt {
    engine: String,
    version: [u32; 3],
    verdict: String,
    size_bytes: u64,
    mime_type: String,
}

/// Facts derived solely from an attested custody source.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Facts {
    blob_ref: CustodyBlobRef,
    supplier_party_id: Option<PartyId>,
    amount: Option<Money>,
    payee_account: Option<String>,
    bic: Option<String>,
    evidence: Evidence,
    suppressed_spans: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    confirmation: Option<Confirmation>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Evidence {
    Qr(String),
    Ocr(aifina_ports::OcrExtractionResult),
    Sheets(Vec<aifina_ports::ParsedTabularSheet>),
}

/// Resolve the scanner-owned receipt mount. Only the scanner has write access.
pub fn receipt_root() -> Result<PathBuf, ProblemDetails> {
    std::env::var_os("AIFINA_OCR_SCAN_RECEIPTS")
        .map(PathBuf::from)
        .ok_or_else(|| unavailable("ClamAV receipt directory is not configured"))
}

/// Verify the immutable source before passing its tainted bytes to isolated extractors.
/// Confirmation references an existing primary in the authenticated organization.
pub async fn prepare(
    custody: &dyn FileCustodyPort,
    receipt_dir: &Path,
    ctx: &TenantCtx,
    payload: &str,
) -> Result<Facts, ProblemDetails> {
    let intake: Intake = serde_json::from_str(payload).map_err(invalid)?;
    let digest = intake
        .blob_ref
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
    let bytes = aifina_docs::ocr::xpia_orchestrator::read_clean_blob(
        custody,
        &ctx.org_id,
        &intake.blob_ref,
        receipt.size_bytes,
    )
    .await?;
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
    intake: Intake,
    receipt: ScanReceipt,
    bytes: UntrustedData<Vec<u8>>,
) -> Result<Facts, ProblemDetails> {
    let mut amount = None;
    let mut payee_account = None;
    let mut bic = None;
    let runtime = docling::Docling::new(&receipt.mime_type);
    let evidence = if let Some(format) = workbook(&receipt.mime_type) {
        let bin = aifina_parser_sandbox::resolve_parser_worker_binary()
            .ok_or_else(|| unavailable("parser worker missing"))?;
        let host = aifina_parser_sandbox::SandboxedParserHost::new(bin, None);
        Evidence::Sheets(host.parse_document(format, bytes.data())?)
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
                let (minor, account, bank) = qr_fields(qr)?;
                amount = Some(
                    Money::new(
                        minor,
                        aifina_core::CurrencyCode::parse("RUB").map_err(invalid)?,
                    )
                    .map_err(invalid)?,
                );
                payee_account = account;
                bic = bank;
                Evidence::Qr(qr.clone())
            }
            StagedDocument::Ocr(result) => {
                // Ambiguous account numbers (including correspondent accounts) require review.
                let digits = |n| {
                    let mut values = result
                        .cells
                        .iter()
                        .flat_map(|cell| cell.text_value.split(|c: char| !c.is_ascii_digit()))
                        .filter(|value| value.len() == n);
                    let first = values.next()?;
                    values.all(|other| other == first).then(|| first.to_owned())
                };
                payee_account = digits(20);
                bic = digits(9);
                Evidence::Ocr(result.clone())
            }
        }
    };
    Ok(Facts {
        blob_ref: intake.blob_ref,
        supplier_party_id: intake.supplier_party_id,
        amount,
        payee_account,
        bic,
        evidence,
        suppressed_spans: runtime.removed(),
        confirmation: intake.confirmation,
    })
}

fn workbook(mime: &str) -> Option<TabularInputFormat> {
    match mime {
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => {
            Some(TabularInputFormat::Xlsx)
        }
        "application/vnd.ms-excel" => Some(TabularInputFormat::Xls),
        "application/vnd.ms-excel.sheet.binary.macroEnabled.12" => Some(TabularInputFormat::Xlsb),
        _ => None,
    }
}

fn qr_fields(qr: &str) -> Result<(i64, Option<String>, Option<String>), ProblemDetails> {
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
