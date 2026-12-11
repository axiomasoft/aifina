//! Port 7: Sandboxed tabular & 1C container parser (`TabularParserPort`, Material #25 §2.1).

use aifina_core::ProblemDetails;
use serde::{Deserialize, Serialize};

/// Supported untrusted tabular and 1C container input formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TabularInputFormat {
    /// OOXML `.xlsx`.
    Xlsx,
    /// Legacy binary Excel `.xls`.
    Xls,
    /// Binary Excel `.xlsb`.
    Xlsb,
    /// OpenDocument Spreadsheet `.ods`.
    Ods,
    /// 1C streaming migration container `.afmig` v1.
    AfmigV1,
    /// 1C `EnterpriseData` XML.
    EnterpriseDataXml,
}

/// Anti-Zip-bomb and memory-ceiling limits for tabular parsing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TabularParseLimits {
    /// Maximum allowed compressed input bytes (clamped to [`Self::HARD_MAX_COMPRESSED_BYTES`]).
    pub max_compressed_bytes: u64,
    /// Maximum allowed row count (clamped to [`Self::HARD_MAX_ROWS`]).
    pub max_rows: u64,
    /// Maximum allowed ZIP decompression expansion ratio (default 50x).
    pub max_expansion_ratio: u32,
}

impl TabularParseLimits {
    /// Hard ceiling on compressed input size (128 MiB).
    pub const HARD_MAX_COMPRESSED_BYTES: u64 = 128 * 1024 * 1024;
    /// Hard ceiling on parsed row count (500,000 rows).
    pub const HARD_MAX_ROWS: u64 = 500_000;

    /// Returns the effective compressed byte limit clamped to `HARD_MAX_COMPRESSED_BYTES`.
    #[must_use]
    pub const fn effective_max_compressed_bytes(&self) -> u64 {
        if self.max_compressed_bytes > Self::HARD_MAX_COMPRESSED_BYTES {
            Self::HARD_MAX_COMPRESSED_BYTES
        } else {
            self.max_compressed_bytes
        }
    }

    /// Returns the effective row limit clamped to `HARD_MAX_ROWS`.
    #[must_use]
    pub const fn effective_max_rows(&self) -> u64 {
        if self.max_rows > Self::HARD_MAX_ROWS {
            Self::HARD_MAX_ROWS
        } else {
            self.max_rows
        }
    }
}

/// Resource and anti-bomb quota enforced inside `aifina-parser-sandbox`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SandboxQuota {
    /// Virtual/RSS memory ceiling (`512 MiB` XML/XLSX; `1024 MiB` `.afmig`).
    pub max_memory_bytes: u64,
    /// CPU time ceiling in seconds (`5 s` XML/XLSX; `30 s` `.afmig`).
    pub max_cpu_seconds: u64,
    /// Maximum uncompressed bytes (`128 MiB` XLSX; `4 GiB` `.afmig`).
    pub max_uncompressed_bytes: u64,
    /// Maximum ZIP compression ratio (`50`).
    pub max_zip_ratio: u32,
    /// Maximum cells parsed (`500_000` for `calamine`).
    pub max_cells: u64,
}

impl SandboxQuota {
    /// Reject decoded spreadsheet/OCR work exceeding either hard ceiling.
    pub fn check_document_size(bytes: u64, cells: u64) -> Result<(), ProblemDetails> {
        let limits = Self::default_spreadsheet();
        if bytes > limits.max_uncompressed_bytes || cells > limits.max_cells {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "document exceeds decoded byte or cell limit",
            )
            .with_status(413));
        }
        Ok(())
    }

    /// Default hardened quota for spreadsheet (`calamine`) parsing.
    #[must_use]
    pub const fn default_spreadsheet() -> Self {
        Self {
            max_memory_bytes: 512 * 1024 * 1024,
            max_cpu_seconds: 5,
            max_uncompressed_bytes: 128 * 1024 * 1024,
            max_zip_ratio: 50,
            max_cells: 500_000,
        }
    }

    /// Default hardened quota for `.afmig` 1C migration containers.
    #[must_use]
    pub const fn default_afmig() -> Self {
        Self {
            max_memory_bytes: 1024 * 1024 * 1024,
            max_cpu_seconds: 30,
            max_uncompressed_bytes: 4 * 1024 * 1024 * 1024,
            max_zip_ratio: 50,
            max_cells: 2_000_000,
        }
    }
}

/// Single parsed worksheet where all numeric/monetary values are exact decimal ASCII strings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedTabularSheet {
    /// Worksheet name.
    pub name: String,
    /// Rows of exact stringified cell values (zero floats!).
    pub rows: Vec<Vec<String>>,
    /// Total cells parsed in this sheet.
    pub cell_count: u64,
}

/// Port 7: Bounded sandboxed parser for spreadsheets and 1C migration containers.
pub trait TabularParserPort: Send + Sync {
    /// Parse an OCR document with the hard spreadsheet byte and cell ceilings.
    fn parse_document(
        &self,
        format: TabularInputFormat,
        raw_bytes: &[u8],
    ) -> Result<Vec<ParsedTabularSheet>, ProblemDetails> {
        SandboxQuota::check_document_size(raw_bytes.len() as u64, 0)?;
        self.parse_sandboxed(format, raw_bytes, &SandboxQuota::default_spreadsheet())
    }

    /// Parses `raw_bytes` in `format` inside an isolated OS worker enforcing `quota`.
    fn parse_sandboxed(
        &self,
        format: TabularInputFormat,
        raw_bytes: &[u8],
        quota: &SandboxQuota,
    ) -> Result<Vec<ParsedTabularSheet>, ProblemDetails>;
}

/// Parser selection and trusted account catalog supplied to the isolated worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BankFileCatalog {
    /// Input grammar.
    pub format: BankFileFormat,
    /// Expected booking interval.
    pub period: aifina_core::DateRange,
    /// Account number to currency and ISO minor-unit exponent.
    pub accounts: std::collections::BTreeMap<String, (aifina_core::CurrencyCode, u8)>,
}

/// Supported bank file grammars.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BankFileFormat {
    /// Client-bank exchange text file.
    ClientBank,
    /// ISO 20022 statement or notification.
    Camt,
}

/// Account sections normalized by the isolated parser.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedBankFile {
    /// Batches for accounts present in the caller's catalog.
    pub batches: Vec<crate::RawBankStatementBatch>,
    /// Opening and closing bank balances for complete daily account sections.
    pub daily_balances: std::collections::BTreeMap<String, [aifina_core::WireMoney; 2]>,
    /// Unregistered accounts for operator review.
    pub unknown_accounts: Vec<String>,
}

/// Typed bank extension to the sandboxed tabular parser.
pub trait BankStatementParserPort: TabularParserPort {
    /// Parse one bounded file in an isolated OS worker.
    fn parse_statement(
        &self,
        catalog: &BankFileCatalog,
        bytes: &[u8],
    ) -> Result<ParsedBankFile, ProblemDetails>;
}

/// Format of a provider's settlement register.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum AcquiringFormat {
    /// UTF-8 comma-separated records.
    Csv,
    /// Binary Excel.
    Xls,
    /// OOXML spreadsheet.
    Xlsx,
}

/// Registry and the provider network reference for each slip.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedAcquiringRegistry {
    /// Provider date and exact monetary amounts.
    pub registry: crate::AcquiringSlipRegistry,
    /// Provider slip ID to fiscal network reference.
    pub network_ids: std::collections::BTreeMap<String, String>,
}

/// Typed acquiring import through the isolated tabular parser.
pub trait AcquiringRegistryParserPort: TabularParserPort {
    /// Parse the file with the hardened spreadsheet limits.
    fn parse_acquiring(
        &self,
        format: AcquiringFormat,
        bytes: &[u8],
    ) -> Result<ParsedAcquiringRegistry, ProblemDetails>;
}
