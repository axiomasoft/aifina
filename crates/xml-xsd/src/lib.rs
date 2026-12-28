//! Offline XML/XSD validation with a verified vendored or system `libxml2` build,
//! deterministic CP1251 transcoder, anti-Zip-bomb guard, bounded `calamine >= 0.39.0` spreadsheet
//! parser, and `.afmig` / `EnterpriseData` 1C unpacker.
//!
//! Architectural invariant (`00-ARCHITECTURE-OVERRIDE.md §5`): zero hand-rolled XSD engines,
//! zero network I/O, and `unsafe` strictly confined to [`libxml2_ffi`].

pub mod afmig_unpacker;
pub mod encoding_1c;
pub mod enterprise_data_stream;
pub mod iso20022_camt_pain;
pub mod libxml2_ffi;
pub mod onec_osv_xlsx_normalizer;
pub mod spreadsheet_calamine;
pub mod transcode;
pub mod zip_bomb_guard;

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::time::Instant;

use aifina_core::ProblemDetails;
use aifina_ports::{XsdValidationReport, XsdValidator};
use thiserror::Error;

/// FFI-aligned success status (`AIFINA_RS_OK`).
pub const AIFINA_RS_OK: i32 = 0;
/// Invalid UTF-8 input (`AIFINA_RS_ERR_INVALID_UTF8`).
pub const AIFINA_RS_ERR_INVALID_UTF8: i32 = 2;
/// Invalid RFC 8785 JCS input (`AIFINA_RS_ERR_INVALID_JCS_INPUT`).
pub const AIFINA_RS_ERR_INVALID_JCS_INPUT: i32 = 3;
/// Zip-bomb, compression ratio, entry limit, symlink, or path-traversal violation (`status 30`).
pub const AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL: i32 = 30;
/// Malformed XML, forbidden `DOCTYPE`/`ENTITY`/UTF-16/NUL, or unsupported encoding (`status 31`).
pub const AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING: i32 = 31;
/// Structural XSD schema violation (`status 32`).
pub const AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION: i32 = 32;
/// Invalid `.afmig` or `EnterpriseData` 1C migration container (`status 61`).
pub const AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID: i32 = 61;

/// Canonical error type for `aifina-xml-xsd`.
#[derive(Debug, Error)]
pub enum XmlXsdError {
    /// Zip-bomb byte ceiling, compression ratio, entry cap, symlink, macro, or path traversal detected.
    #[error("zip-bomb or path traversal detected: {0}")]
    ZipBombOrPathTraversal(String),

    /// XML syntax error, XXE/DOCTYPE/ENTITY/UTF-16/NUL rejection, or encoding error.
    #[error("malformed XML or encoding error: {0}")]
    XmlMalformedOrEncoding(String),

    /// Structural XSD schema violation.
    #[error("XSD schema violation: {0}")]
    XsdSchemaViolation(String),

    /// Invalid `.afmig` archive structure, digest mismatch, or unsupported `EnterpriseData` version.
    #[error("invalid 1C .afmig container: {0}")]
    AfmigContainerInvalid(String),

    /// Invalid caller options or JSON/JCS input.
    #[error("invalid input: {0}")]
    InvalidInput(String),
}

impl XmlXsdError {
    /// Maps this error to its deterministic status code.
    #[must_use]
    pub const fn ffi_status_code(&self) -> i32 {
        match self {
            Self::ZipBombOrPathTraversal(_) => AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL,
            Self::XmlMalformedOrEncoding(_) => AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING,
            Self::XsdSchemaViolation(_) => AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION,
            Self::AfmigContainerInvalid(_) => AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID,
            Self::InvalidInput(_) => AIFINA_RS_ERR_INVALID_JCS_INPUT,
        }
    }
}

/// Offline `libxml2` XSD validator implementing [`aifina_ports::XsdValidator`].
#[derive(Debug, Default, Clone)]
pub struct Libxml2XsdValidator {
    schemas: BTreeMap<String, Vec<u8>>,
}

impl Libxml2XsdValidator {
    /// Identifies the linked libxml2 build in validation reports.
    pub const ENGINE: &'static str = if cfg!(aifina_vendored_libxml2) {
        "libxml2-2.15.4-patched"
    } else {
        "libxml2-system"
    };

    /// Creates an empty schema registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an offline XSD 1.0 schema byte buffer under `schema_id`.
    pub fn register_schema(&mut self, schema_id: impl Into<String>, xsd_bytes: Vec<u8>) {
        self.schemas.insert(
            schema_id.into(),
            maybe_transcode_cp1251(&xsd_bytes).into_owned(),
        );
    }

    /// Validates `xml_bytes` against `xsd_bytes` directly using the linked libxml2 build.
    pub fn validate_with_xsd_bytes(
        xml_bytes: &[u8],
        xsd_bytes: &[u8],
        schema_id: &str,
    ) -> Result<XsdValidationReport, ProblemDetails> {
        let started = Instant::now();
        let utf8_xml = maybe_transcode_cp1251(xml_bytes);
        match libxml2_ffi::precheck_xml_safety(&utf8_xml) {
            Ok(()) => {}
            Err("xml_size_out_of_bounds") => {
                return Err(ProblemDetails::from_code(
                    "aifina.parser.payload_too_large",
                    "XML payload is empty or exceeds 50 MiB limit",
                ));
            }
            Err(_) => {
                return Err(ProblemDetails::from_code(
                    "aifina.parser.doctype_forbidden",
                    "XML contains forbidden DOCTYPE/ENTITY declaration or UTF-16/NUL bytes",
                ));
            }
        }

        let utf8_xsd = maybe_transcode_cp1251(xsd_bytes);
        let violations = libxml2_ffi::validate_xml_against_xsd_libxml2(&utf8_xml, &utf8_xsd)
            .map_err(|err| {
                if err == "doctype_or_entity_forbidden" {
                    ProblemDetails::from_code(
                        "aifina.parser.doctype_forbidden",
                        "XML or XSD contains forbidden DOCTYPE/ENTITY or NUL bytes",
                    )
                } else if err == "xml_size_out_of_bounds" {
                    ProblemDetails::from_code(
                        "aifina.parser.payload_too_large",
                        "XML/XSD exceeds 50 MiB size cap",
                    )
                } else {
                    ProblemDetails::from_code(
                        "aifina.parser.xsd_invalid",
                        format!("libxml2 validation failed: {err}"),
                    )
                }
            })?;

        Ok(XsdValidationReport {
            valid: violations.is_empty(),
            schema_id: schema_id.to_owned(),
            engine: Self::ENGINE.to_owned(),
            elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(0),
            violations,
        })
    }
}

impl XsdValidator for Libxml2XsdValidator {
    fn validate(
        &self,
        xml_bytes: &[u8],
        schema_id: &str,
    ) -> Result<XsdValidationReport, ProblemDetails> {
        let xsd_bytes = self.schemas.get(schema_id).ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.resource.not_found",
                format!("XSD schema `{schema_id}` is not registered in offline catalog"),
            )
        })?;
        Self::validate_with_xsd_bytes(xml_bytes, xsd_bytes, schema_id)
    }
}

thread_local! {
    static SCHEMA_CACHE: RefCell<BTreeMap<[u8; 32], libxml2_ffi::CompiledSchema>> = const { RefCell::new(BTreeMap::new()) };
}
pub(crate) fn validate_cached_libxml2(
    xml: &[u8],
    xsd: &[u8],
) -> Result<Vec<aifina_ports::XsdViolation>, String> {
    let key = *blake3::hash(xsd).as_bytes();
    let miss = SCHEMA_CACHE.with(|c| !c.borrow().contains_key(&key));
    if miss {
        let compiled = libxml2_ffi::compile_xsd_schema(xsd)?;
        SCHEMA_CACHE.with(|c| {
            let mut m = c.borrow_mut();
            if m.len() >= 32 {
                m.clear();
            }
            m.insert(key, compiled);
        });
    }
    SCHEMA_CACHE.with(|c| {
        let borrow = c.borrow();
        let schema = borrow
            .get(&key)
            .ok_or_else(|| "xsd_cache_missing".to_owned())?;
        libxml2_ffi::validate_with_compiled(xml, schema)
    })
}

fn maybe_transcode_cp1251(xml_bytes: &[u8]) -> Cow<'_, [u8]> {
    if xml_bytes.contains(&0)
        || xml_bytes.starts_with(&[0xFE, 0xFF])
        || xml_bytes.starts_with(&[0xFF, 0xFE])
    {
        // Preserve raw bytes so precheck_xml_safety rejects UTF-16/NUL fail-closed!
        return Cow::Borrowed(xml_bytes);
    }
    let head_len = xml_bytes.len().min(256);
    let head_ascii: Vec<u8> = xml_bytes[..head_len]
        .iter()
        .map(u8::to_ascii_lowercase)
        .collect();
    if head_ascii.windows(12).any(|w| w == b"windows-1251")
        || head_ascii.windows(6).any(|w| w == b"cp1251")
    {
        Cow::Owned(transcode::transcode_cp1251_xml(xml_bytes))
    } else {
        Cow::Borrowed(xml_bytes)
    }
}

/// Optional pure-Rust shadow CI validator (`uppsala = "=0.12.1"`).
#[cfg(feature = "ci-shadow-uppsala")]
pub fn validate_shadow_uppsala(
    xml_bytes: &[u8],
    xsd_bytes: &[u8],
    schema_id: &str,
) -> Result<XsdValidationReport, ProblemDetails> {
    let started = Instant::now();
    let utf8_xml = maybe_transcode_cp1251(xml_bytes);
    libxml2_ffi::precheck_xml_safety(&utf8_xml).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.parser.doctype_forbidden",
            "XML rejected by pre-FFI safety check before shadow uppsala validation",
        )
    })?;
    let xml_str = std::str::from_utf8(&utf8_xml).map_err(|_| {
        ProblemDetails::from_code("aifina.parser.xsd_invalid", "XML is not valid UTF-8")
    })?;
    let xsd_str = std::str::from_utf8(xsd_bytes).map_err(|_| {
        ProblemDetails::from_code("aifina.parser.xsd_invalid", "XSD is not valid UTF-8")
    })?;
    let doc = uppsala::parse(xml_str).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.parser.xsd_invalid",
            format!("uppsala XML parse: {e}"),
        )
    })?;
    let xsd_doc = uppsala::parse(xsd_str).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.parser.xsd_invalid",
            format!("uppsala XSD parse: {e}"),
        )
    })?;
    let validator = uppsala::xsd::XsdValidator::from_schema(&xsd_doc).map_err(|e| {
        ProblemDetails::from_code("aifina.parser.xsd_invalid", format!("uppsala schema: {e}"))
    })?;
    let violations: Vec<aifina_ports::XsdViolation> = validator
        .validate(&doc)
        .into_iter()
        .map(|err| aifina_ports::XsdViolation {
            line: 0,
            column: 0,
            code: 1,
            message: err.to_string(),
        })
        .collect();
    Ok(XsdValidationReport {
        valid: violations.is_empty(),
        schema_id: schema_id.to_owned(),
        engine: "uppsala-0.12.1-shadow".to_owned(),
        elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(0),
        violations,
    })
}

pub use afmig_unpacker::{
    AfmigChunkReport, AfmigManifest, AfmigManifestFile, AfmigUnpackPolicy, AfmigUnpackReport,
    EnterpriseDataSummary, inspect_enterprise_data_xml, inspect_enterprise_data_xml_reader,
    unpack_afmig_bytes, unpack_afmig_file_to_staging_dir, unpack_afmig_to_staging_dir,
};
pub use encoding_1c::{
    ClientBankDocument, ClientBankExchangeDoc, DecodedText, DetectedEncoding,
    decode_client_bank_1c, decode_fns_xml, decode_xml_1c_lenient, parse_client_bank_1c,
};
pub use libxml2_ffi::{
    MAX_XML_BYTES, MAX_XML_DEPTH, SAFE_PARSE_FLAGS, XML_PARSE_COMPACT, XML_PARSE_NO_XXE,
    XML_PARSE_NOBLANKS, XML_PARSE_NOERROR, XML_PARSE_NONET, XML_PARSE_NOWARNING,
    precheck_xml_safety, validate_xml_against_xsd_libxml2,
};
pub use spreadsheet_calamine::{
    CalamineParseOptions, CellValue, MAX_SPREADSHEET_CELLS, MAX_SPREADSHEET_ROWS, ParsedCell,
    ParsedRow, ParsedSheet, ParsedSpreadsheet, parse_calamine_bytes, parse_calamine_to_ndjson,
};
pub use transcode::transcode_cp1251_xml;
pub use zip_bomb_guard::{
    AFMIG_MAX_COMPRESSION_RATIO, BoundedZipEntryReader, DEFAULT_MAX_COMPRESSION_RATIO,
    DEFAULT_MAX_ENTRIES, DEFAULT_MAX_UNPACKED_BYTES, ZipArchiveSummary, ZipEntryMeta,
    ZipGuardPolicy, inspect_zip_archive, stream_zip_entries, stream_zip_reader,
    validate_archive_entry_path,
};
pub mod acquiring_registry_parser;
