//! Streaming anti-Zip-bomb guard, deterministic 1C/FNS encoding transcoder (`UTF-8`,
//! `windows-1251`, `IBM866`), offline FNS/SFR XML/XSD structural validator (GNIVC lexical types),
//! bounded `calamine` spreadsheet parser, and O(1)-memory `.afmig` / `EnterpriseData` unpacker.
//!
//! Architectural boundary (`ADR-002`): zero accounting, tax, or statutory control-ratio logic
//! exists in this crate, and zero network I/O is permitted.

#![forbid(unsafe_code)]

pub mod afmig_unpacker;
pub mod encoding_1c;
pub mod spreadsheet_calamine;
pub mod xsd_offline_validator;
pub mod zip_bomb_guard;

use thiserror::Error;

/// FFI-aligned success status (`AIFINA_RS_OK`).
pub const AIFINA_RS_OK: i32 = 0;
/// Invalid UTF-8 input (`AIFINA_RS_ERR_INVALID_UTF8`).
pub const AIFINA_RS_ERR_INVALID_UTF8: i32 = 2;
/// Invalid RFC 8785 JCS input (`AIFINA_RS_ERR_INVALID_JCS_INPUT`).
pub const AIFINA_RS_ERR_INVALID_JCS_INPUT: i32 = 3;
/// Zip-bomb, compression ratio, entry limit, symlink, or path-traversal violation (`status 30`).
pub const AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL: i32 = 30;
/// Malformed XML, forbidden `DOCTYPE`/`ENTITY`/external schema URI, or unsupported encoding (`status 31`).
pub const AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING: i32 = 31;
/// Structural XSD or GNIVC lexical type violation (`status 32`).
pub const AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION: i32 = 32;
/// Invalid `.afmig` or `EnterpriseData` 1C migration container (`status 61`).
pub const AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID: i32 = 61;

/// Canonical error type for `aifina-xml-xsd`.
#[derive(Debug, Error)]
pub enum XmlXsdError {
    /// Zip-bomb byte ceiling, compression ratio, entry cap, symlink, macro, or path traversal detected.
    #[error("zip-bomb or path traversal detected: {0}")]
    ZipBombOrPathTraversal(String),

    /// XML syntax error, XXE/DOCTYPE/ENTITY/external URI rejection, or encoding error.
    #[error("malformed XML or encoding error: {0}")]
    XmlMalformedOrEncoding(String),

    /// Structural XSD schema or GNIVC lexical type violation.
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
    /// Maps this error to its deterministic C11 FFI status code (`aifina_rs_ffi.h`).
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

pub use afmig_unpacker::{
    AfmigChunkReport, AfmigManifest, AfmigManifestFile, AfmigUnpackPolicy, AfmigUnpackReport,
    EnterpriseDataSummary, inspect_enterprise_data_xml, inspect_enterprise_data_xml_reader,
    unpack_afmig_bytes, unpack_afmig_file_to_staging_dir, unpack_afmig_to_staging_dir,
};
pub use encoding_1c::{
    ClientBankDocument, ClientBankExchangeDoc, DecodedText, DetectedEncoding,
    decode_client_bank_1c, decode_fns_xml, decode_xml_1c_lenient, parse_client_bank_1c,
};
pub use spreadsheet_calamine::{
    CalamineParseOptions, CellValue, MAX_SPREADSHEET_CELLS, MAX_SPREADSHEET_ROWS, ParsedCell,
    ParsedRow, ParsedSheet, ParsedSpreadsheet, parse_calamine_bytes, parse_calamine_to_ndjson,
};
pub use xsd_offline_validator::{
    ExtractedXmlCell, GnivcType, OfflineXsdSchema, XsdCatalogPack, XsdChildSpec,
    XsdValidationOptions, XsdValidationReport, XsdViolation, validate_gnivc_lexical,
    validate_xml_xsd, validate_xml_xsd_with_report,
};
pub use zip_bomb_guard::{
    AFMIG_MAX_COMPRESSION_RATIO, BoundedZipEntryReader, DEFAULT_MAX_COMPRESSION_RATIO,
    DEFAULT_MAX_ENTRIES, DEFAULT_MAX_UNPACKED_BYTES, ZipArchiveSummary, ZipEntryMeta,
    ZipGuardPolicy, inspect_zip_archive, stream_zip_entries, stream_zip_reader,
    validate_archive_entry_path,
};
