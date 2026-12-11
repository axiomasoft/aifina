//! Vector barcode generators for Russian statutory documents:
//! - GOST R 56042-2014 `ST00012|` payment QR (`EcLevel::M`, `Sum=` strictly from `i64` kopecks)
//! - SBP NSPK payment QR with CCITT CRC-16 validation
//! - 2D `PDF417` for BFO (ФСБУ 4/2023) in pure black CMYK (`cmyk(0%, 0%, 0%, 100%)`)

use std::collections::BTreeMap;
use std::fmt::Write as _;

use qrcode::render::svg;
use qrcode::{EcLevel, QrCode};
use rxing::pdf417::PDF417Writer;
use rxing::{BarcodeFormat, EncodeHints, Writer};
use serde::{Deserialize, Serialize};

use crate::RenderError;

/// Structured GOST R 56042-2014 payment QR payload (`ST00012|`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GostSt00012Payload {
    /// Recipient name (`Name`).
    pub name: String,
    /// Recipient settlement account (`PersonalAcc`, 20 digits).
    pub personal_acc: String,
    /// Recipient bank name (`BankName`).
    pub bank_name: String,
    /// Recipient bank BIC (`BIC`, 9 digits).
    pub bic: String,
    /// Recipient correspondent account (`CorrespAcc`, 20 digits).
    pub corresp_acc: String,
    /// Payment amount strictly in minor units (`i64` kopecks, >= 0, zero floats).
    pub sum_minor: Option<i64>,
    /// Optional recipient INN (`PayeeINN`).
    pub payee_inn: Option<String>,
    /// Optional recipient KPP (`KPP`).
    pub kpp: Option<String>,
    /// Optional payment purpose (`Purpose`).
    pub purpose: Option<String>,
    /// Optional KBK (`CBC`).
    pub cbc: Option<String>,
    /// Optional OKTMO (`OKTMO`).
    pub oktmo: Option<String>,
    /// Additional sorted attributes.
    #[serde(default)]
    pub extra: BTreeMap<String, String>,
}

const RESERVED_ST00012_KEYS: &[&str] = &[
    "Name",
    "PersonalAcc",
    "BankName",
    "BIC",
    "CorrespAcc",
    "Sum",
    "PayeeINN",
    "KPP",
    "Purpose",
    "CBC",
    "OKTMO",
];

impl GostSt00012Payload {
    /// Builds the canonical `ST00012|...` payload string after validating all fields.
    pub fn to_st00012_string(&self) -> Result<String, RenderError> {
        validate_field("Name", &self.name, true)?;
        validate_digits("PersonalAcc", &self.personal_acc, 20)?;
        validate_field("BankName", &self.bank_name, true)?;
        validate_digits("BIC", &self.bic, 9)?;
        validate_digits("CorrespAcc", &self.corresp_acc, 20)?;

        let mut out = String::with_capacity(256);
        out.push_str("ST00012|Name=");
        out.push_str(self.name.trim());
        out.push_str("|PersonalAcc=");
        out.push_str(self.personal_acc.trim());
        out.push_str("|BankName=");
        out.push_str(self.bank_name.trim());
        out.push_str("|BIC=");
        out.push_str(self.bic.trim());
        out.push_str("|CorrespAcc=");
        out.push_str(self.corresp_acc.trim());

        if let Some(sum_minor) = self.sum_minor {
            if sum_minor < 0 {
                return Err(RenderError::InvalidBarcodeInput(format!(
                    "ST00012 Sum cannot be negative: {sum_minor}"
                )));
            }
            let _ = write!(out, "|Sum={sum_minor}");
        }

        append_optional(&mut out, "PayeeINN", self.payee_inn.as_deref())?;
        append_optional(&mut out, "KPP", self.kpp.as_deref())?;
        append_optional(&mut out, "Purpose", self.purpose.as_deref())?;
        append_optional(&mut out, "CBC", self.cbc.as_deref())?;
        append_optional(&mut out, "OKTMO", self.oktmo.as_deref())?;

        for (key, value) in &self.extra {
            validate_extra_key(key)?;
            let trimmed_key = key.trim();
            validate_field(trimmed_key, value, false)?;
            out.push('|');
            out.push_str(trimmed_key);
            out.push('=');
            out.push_str(value.trim());
        }

        Ok(out)
    }
}

fn validate_extra_key(key: &str) -> Result<(), RenderError> {
    validate_field("extra_key", key, true)?;
    let trimmed = key.trim();
    if trimmed.contains('=') {
        return Err(RenderError::InvalidBarcodeInput(format!(
            "ST00012 extra key '{trimmed}' must not contain '='"
        )));
    }
    if RESERVED_ST00012_KEYS
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(trimmed))
    {
        return Err(RenderError::InvalidBarcodeInput(format!(
            "ST00012 extra key '{trimmed}' cannot override standard field"
        )));
    }
    Ok(())
}

fn append_optional(out: &mut String, key: &str, value: Option<&str>) -> Result<(), RenderError> {
    if let Some(val) = value {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            validate_field(key, trimmed, false)?;
            out.push('|');
            out.push_str(key);
            out.push('=');
            out.push_str(trimmed);
        }
    }
    Ok(())
}

fn validate_field(name: &str, value: &str, required: bool) -> Result<(), RenderError> {
    let trimmed = value.trim();
    if required && trimmed.is_empty() {
        return Err(RenderError::InvalidBarcodeInput(format!(
            "ST00012 required field '{name}' is empty"
        )));
    }
    if trimmed.contains('|') || trimmed.contains('\n') || trimmed.contains('\r') {
        return Err(RenderError::InvalidBarcodeInput(format!(
            "ST00012 field '{name}' contains forbidden delimiter ('|', CR, or LF)"
        )));
    }
    Ok(())
}

fn validate_digits(name: &str, value: &str, expected_len: usize) -> Result<(), RenderError> {
    let trimmed = value.trim();
    if trimmed.len() != expected_len || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(RenderError::InvalidBarcodeInput(format!(
            "ST00012 field '{name}' must be exactly {expected_len} ASCII digits"
        )));
    }
    Ok(())
}

/// Generates a vector SVG QR code (`EcLevel::M`, 15% error correction) for GOST R 56042-2014 `ST00012`.
/// Returns `(st00012_string, svg_document)`.
pub fn render_gost_st00012_qr_svg(
    payload: &GostSt00012Payload,
) -> Result<(String, String), RenderError> {
    let encoded = payload.to_st00012_string()?;
    let code = QrCode::with_error_correction_level(encoded.as_bytes(), EcLevel::M)
        .map_err(|err| RenderError::InvalidBarcodeInput(format!("QR encode failed: {err}")))?;

    let svg_str = code
        .render()
        .min_dimensions(180, 180)
        .dark_color(svg::Color("#000000"))
        .light_color(svg::Color("#ffffff"))
        .build();

    Ok((encoded, svg_str))
}

/// Computes CCITT-FALSE CRC-16 (`poly = 0x1021`, `init = 0xFFFF`) used by SBP NSPK QR links.
#[must_use]
pub fn crc16_ccitt_false(bytes: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &byte in bytes {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

/// Validates an SBP NSPK QR URL (`https://qr.nspk.ru/...`) and optionally checks trailing `&crc=`
/// or appends verified CRC-16, returning a vector SVG QR code (`EcLevel::M`).
pub fn render_sbp_qr_svg(sbp_url: &str) -> Result<String, RenderError> {
    let trimmed = sbp_url.trim();
    if !trimmed.starts_with("https://qr.nspk.ru/") {
        return Err(RenderError::InvalidBarcodeInput(
            "SBP QR URL must start with 'https://qr.nspk.ru/'".to_owned(),
        ));
    }
    if let Some((prefix, crc_hex)) = trimmed.rsplit_once("&crc=") {
        if crc_hex.len() != 4 || !crc_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(RenderError::InvalidBarcodeInput(
                "SBP QR &crc= must be 4 hex digits".to_owned(),
            ));
        }
        let expected = crc16_ccitt_false(prefix.as_bytes());
        let provided = u16::from_str_radix(crc_hex, 16)
            .map_err(|_| RenderError::InvalidBarcodeInput("invalid SBP CRC hex".to_owned()))?;
        if expected != provided {
            return Err(RenderError::InvalidBarcodeInput(format!(
                "SBP QR CRC16 mismatch: expected {expected:04X}, got {provided:04X}"
            )));
        }
    }

    let code = QrCode::with_error_correction_level(trimmed.as_bytes(), EcLevel::M)
        .map_err(|err| RenderError::InvalidBarcodeInput(format!("SBP QR encode failed: {err}")))?;

    Ok(code
        .render()
        .min_dimensions(180, 180)
        .dark_color(svg::Color("#000000"))
        .light_color(svg::Color("#ffffff"))
        .build())
}

/// Encoded 2D `PDF417` binary module matrix for BFO (ФСБУ 4/2023).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pdf417Matrix {
    /// Matrix width in modules.
    pub width: usize,
    /// Matrix height in rows.
    pub height: usize,
    /// Row-major module bits (`true` = pure black `cmyk(0%, 0%, 0%, 100%)`).
    pub modules: Vec<bool>,
}

/// Encodes `payload` into a 2D `PDF417` barcode matrix (error correction level 2, quiet zone 4).
pub fn encode_pdf417_matrix(payload: &str) -> Result<Pdf417Matrix, RenderError> {
    if payload.trim().is_empty() {
        return Err(RenderError::InvalidBarcodeInput(
            "PDF417 payload must be non-empty".to_owned(),
        ));
    }

    let writer = PDF417Writer;
    let hints = EncodeHints {
        Margin: Some("4".to_owned()),
        ErrorCorrection: Some("2".to_owned()),
        CharacterSet: Some("UTF-8".to_owned()),
        ..EncodeHints::default()
    };

    let matrix = writer
        .encode_with_hints(payload, &BarcodeFormat::PDF_417, 1, 1, &hints)
        .map_err(|err| RenderError::InvalidBarcodeInput(format!("PDF417 encode failed: {err}")))?;

    let width = usize::try_from(matrix.width())
        .map_err(|_| RenderError::InvalidBarcodeInput("invalid PDF417 width".to_owned()))?;
    let height = usize::try_from(matrix.height())
        .map_err(|_| RenderError::InvalidBarcodeInput("invalid PDF417 height".to_owned()))?;

    let mut modules = Vec::with_capacity(width.saturating_mul(height));
    for y in 0..matrix.height() {
        for x in 0..matrix.width() {
            modules.push(matrix.get(x, y));
        }
    }

    Ok(Pdf417Matrix {
        width,
        height,
        modules,
    })
}

/// Renders a vector SVG for a 2D `PDF417` barcode with pure black channel metadata (`cmyk(0%,0%,0%,100%)`).
pub fn render_pdf417_cmyk_svg(payload: &str) -> Result<String, RenderError> {
    let mat = encode_pdf417_matrix(payload)?;
    let module_w = 2usize;
    let module_h = 6usize;
    let svg_w = mat.width.saturating_mul(module_w);
    let svg_h = mat.height.saturating_mul(module_h);

    let mut out = String::with_capacity(mat.modules.len() * 8);
    let _ = write!(
        out,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{svg_w}" height="{svg_h}" viewBox="0 0 {svg_w} {svg_h}" data-color-channel="cmyk(0%, 0%, 0%, 100%)">"#,
    );
    let _ = write!(
        out,
        r##"<rect x="0" y="0" width="{svg_w}" height="{svg_h}" fill="#FFFFFF"/>"##,
    );
    out.push_str(r##"<path fill="#000000" d=""##);

    for y in 0..mat.height {
        let mut x = 0usize;
        while x < mat.width {
            if mat.modules[y * mat.width + x] {
                let start_x = x;
                while x < mat.width && mat.modules[y * mat.width + x] {
                    x += 1;
                }
                let run_w = (x - start_x) * module_w;
                let px = start_x * module_w;
                let py = y * module_h;
                let _ = write!(out, "M{px} {py}h{run_w}v{module_h}h-{run_w}z");
            } else {
                x += 1;
            }
        }
    }

    out.push_str(r##""/></svg>"##);
    Ok(out)
}

/// Generates native Typst markup rendering `PDF417` rectangles in pure single-channel black
/// (`luma(0%)`, equivalent to 100% K for `PDF/A-2u` since `typst-pdf 0.15.1` sets `cmyk_profile: None`).
pub fn render_pdf417_typst_cmyk(payload: &str) -> Result<String, RenderError> {
    let mat = encode_pdf417_matrix(payload)?;
    let mut out = String::with_capacity(mat.modules.len() * 12);
    let _ = writeln!(
        out,
        "// PDF417 pure black channel: cmyk(0%, 0%, 0%, 100%) / luma(0%)\n#box(width: {}pt, height: {}pt, fill: white, {{",
        mat.width,
        mat.height * 3
    );
    for y in 0..mat.height {
        let mut x = 0usize;
        while x < mat.width {
            if mat.modules[y * mat.width + x] {
                let start_x = x;
                while x < mat.width && mat.modules[y * mat.width + x] {
                    x += 1;
                }
                let run_w = x - start_x;
                let _ = writeln!(
                    out,
                    "  place(dx: {start_x}pt, dy: {}pt, rect(width: {run_w}pt, height: 3pt, fill: luma(0%)))",
                    y * 3
                );
            } else {
                x += 1;
            }
        }
    }
    out.push_str("})");
    Ok(out)
}
