//! Port 7: Tabular parser facade re-exporting [`axioma_ports::tabular`] plus AiFina bank
//! statement & acquiring slip parser extensions.

use aifina_core::ProblemDetails;
use serde::{Deserialize, Serialize};

pub use axioma_ports::tabular::{
    ParsedTabularSheet, SandboxQuota, TabularInputFormat, TabularParseLimits, TabularParserPort,
};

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
