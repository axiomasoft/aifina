//! Signature policy guard and vector BlueEsigStamp generator.
//!
//! Enforces ст. 169 НК РФ & ст. 9 402-ФЗ: `StampMode::Facsimile` is strictly forbidden on all
//! statutory and primary accounting documents and permitted exclusively on `DocKind::InvoiceToPay`.

use serde::{Deserialize, Serialize};

use crate::RenderError;

/// Document kind classification for signature policy enforcement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DocKind {
    /// Universal Transfer Document (УПД 5.03).
    Upd,
    /// Universal Correction Document (УКД 5.02).
    Ukd,
    /// VAT Invoice (Счёт-фактура).
    InvoiceVat,
    /// Act of completed works / services (Акт).
    Act,
    /// Consignment note (ТОРГ-12).
    Torg12,
    /// Cash receipt order (ПКО).
    Pko,
    /// Cash disbursement order (РКО).
    Rko,
    /// Generic cash order alias (`CashOrder`).
    CashOrder,
    /// Construction acceptance act (КС-2).
    Ks2,
    /// Construction cost certificate (КС-3).
    Ks3,
    /// Statutory financial statements (БФО ФСБУ 4/2023).
    Bfo,
    /// Income and expense ledger (КУДиР).
    Kudir,
    /// Trial balance (ОСВ).
    Osv,
    /// Reconciliation act (Акт сверки).
    ReconAct,
    /// Commercial invoice to pay (`INVOICE`) — the ONLY document kind allowing facsimile.
    #[serde(alias = "INVOICE")]
    InvoiceToPay,
}

impl DocKind {
    /// Returns `true` if `StampMode::Facsimile` is legally permitted on this document kind.
    #[must_use]
    pub const fn allows_facsimile(self) -> bool {
        matches!(self, Self::InvoiceToPay)
    }

    /// Canonical uppercase tag used in deterministic BLAKE3 document identity derivation.
    #[must_use]
    pub const fn canonical_tag(self) -> &'static str {
        match self {
            Self::Upd => "UPD",
            Self::Ukd => "UKD",
            Self::InvoiceVat => "INVOICE_VAT",
            Self::Act => "ACT",
            Self::Torg12 => "TORG12",
            Self::Pko => "PKO",
            Self::Rko => "RKO",
            Self::CashOrder => "CASH_ORDER",
            Self::Ks2 => "KS2",
            Self::Ks3 => "KS3",
            Self::Bfo => "BFO",
            Self::Kudir => "KUDIR",
            Self::Osv => "OSV",
            Self::ReconAct => "RECON_ACT",
            Self::InvoiceToPay => "INVOICE",
        }
    }
}

/// Qualified electronic signature visual stamp payload (`BlueEsigStamp`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlueEsigStamp {
    /// Certificate serial number in hexadecimal.
    pub cert_serial_hex: String,
    /// Signer full name (ФИО).
    pub signer_fio: String,
    /// Signer job title (Должность).
    pub signer_title: String,
    /// Qualified TSP timestamp in UTC ISO-8601 (`YYYY-MM-DDTHH:MM:SSZ`).
    pub tsp_utc: String,
    /// Optional 36-character GUID of Machine-Readable Power of Attorney (`МЧД 003`).
    pub mchd_003_guid: Option<String>,
}

/// Visual signature/stamp rendering mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum StampMode {
    /// No signature stamp rendered.
    None,
    /// Graphic facsimile signature (permitted ONLY on `DocKind::InvoiceToPay`).
    Facsimile {
        /// Display name of signer.
        signer_name: String,
        /// Job title of signer.
        signer_title: String,
    },
    /// Vector blue qualified electronic signature stamp (`BlueEsigStamp` + optional MChD 003).
    BlueEsigStamp(BlueEsigStamp),
}

impl StampMode {
    /// Canonical stable string representation for deterministic BLAKE3 hashing.
    #[must_use]
    pub fn canonical_fingerprint(&self) -> String {
        match self {
            Self::None => "NONE".to_owned(),
            Self::Facsimile {
                signer_name,
                signer_title,
            } => format!("FACSIMILE|{signer_name}|{signer_title}"),
            Self::BlueEsigStamp(stamp) => format!(
                "BLUE_ESIG|{}|{}|{}|{}|{}",
                stamp.cert_serial_hex,
                stamp.signer_fio,
                stamp.signer_title,
                stamp.tsp_utc,
                stamp.mchd_003_guid.as_deref().unwrap_or("")
            ),
        }
    }
}

/// Type- and runtime-level guard enforcing statutory signature policy on printed forms.
#[derive(Debug, Clone, Copy, Default)]
pub struct RenderSignaturePolicyGuard;

impl RenderSignaturePolicyGuard {
    /// Validates that `stamp_mode` is legal for `doc_kind` and well-formed.
    pub fn validate(doc_kind: DocKind, stamp_mode: &StampMode) -> Result<(), RenderError> {
        match stamp_mode {
            StampMode::None => Ok(()),
            StampMode::Facsimile {
                signer_name,
                signer_title,
            } => {
                if !doc_kind.allows_facsimile() {
                    return Err(RenderError::FacsimileForbiddenOnStatutoryDoc { doc_kind });
                }
                if signer_name.trim().is_empty() || signer_title.trim().is_empty() {
                    return Err(RenderError::InvalidStampMetadata(
                        "facsimile signer_name and signer_title must be non-empty".to_owned(),
                    ));
                }
                Ok(())
            }
            StampMode::BlueEsigStamp(stamp) => validate_blue_esig_stamp(stamp),
        }
    }
}

fn validate_blue_esig_stamp(stamp: &BlueEsigStamp) -> Result<(), RenderError> {
    if stamp.cert_serial_hex.trim().is_empty() {
        return Err(RenderError::InvalidStampMetadata(
            "cert_serial_hex must be non-empty".to_owned(),
        ));
    }
    if stamp.signer_fio.trim().is_empty() {
        return Err(RenderError::InvalidStampMetadata(
            "signer_fio must be non-empty".to_owned(),
        ));
    }
    if stamp.tsp_utc.trim().is_empty() {
        return Err(RenderError::InvalidStampMetadata(
            "tsp_utc must be non-empty".to_owned(),
        ));
    }
    if let Some(guid) = &stamp.mchd_003_guid
        && !is_valid_guid_36(guid)
    {
        return Err(RenderError::InvalidStampMetadata(format!(
            "mchd_003_guid must be a 36-char GUID (8-4-4-4-12), got '{guid}'"
        )));
    }
    Ok(())
}

fn is_valid_guid_36(guid: &str) -> bool {
    if guid.len() != 36 {
        return false;
    }
    let bytes = guid.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if idx == 8 || idx == 13 || idx == 18 || idx == 23 {
            if b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

/// Renders a deterministic vector SVG `BlueEsigStamp` badge (including MChD 003 GUID if present).
#[must_use]
pub fn render_blue_esig_stamp_svg(stamp: &BlueEsigStamp) -> String {
    let cert = escape_xml_text(&stamp.cert_serial_hex);
    let fio = escape_xml_text(&stamp.signer_fio);
    let title = escape_xml_text(&stamp.signer_title);
    let tsp = escape_xml_text(&stamp.tsp_utc);
    let mchd_line = match &stamp.mchd_003_guid {
        Some(guid) => format!(
            r##"<text x="12" y="88" font-size="8.5" fill="#1D4ED8">МЧД 003: {}</text>"##,
            escape_xml_text(guid)
        ),
        None => String::new(),
    };

    format!(
        concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="320" height="102" viewBox="0 0 320 102">"##,
            r##"<rect x="1.5" y="1.5" width="317" height="99" rx="6" ry="6" fill="#EFF6FF" stroke="#1D4ED8" stroke-width="2"/>"##,
            r##"<text x="12" y="20" font-size="10" font-weight="bold" fill="#1D4ED8">ДОКУМЕНТ ПОДПИСАН ЭЛЕКТРОННОЙ ПОДПИСЬЮ</text>"##,
            r##"<text x="12" y="37" font-size="9" fill="#1E3A8A">Сертификат: {cert}</text>"##,
            r##"<text x="12" y="52" font-size="9" fill="#1E3A8A">Владелец: {fio} ({title})</text>"##,
            r##"<text x="12" y="67" font-size="9" fill="#1E3A8A">Метка времени TSP (UTC): {tsp}</text>"##,
            "{mchd_line}",
            r##"</svg>"##
        ),
        cert = cert,
        fio = fio,
        title = title,
        tsp = tsp,
        mchd_line = mchd_line
    )
}

pub(crate) fn escape_xml_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}
