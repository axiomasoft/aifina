//! Port 7: Tabular parser facade re-exporting [`erp_sdk_ports::tabular`] plus AiFina bank
//! statement & acquiring slip parser extensions.

use aifina_core::ProblemDetails;
use serde::{Deserialize, Serialize};

pub use erp_sdk_ports::tabular::{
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
    /// When `true`, isolate per-document validation errors (e.g. invalid booking date)
    /// instead of failing the entire container during interactive preview staging.
    #[serde(default)]
    pub collect_line_errors: bool,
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

/// Original unmerged section metadata preserved for preview auditing and replay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedStatementSection {
    /// Zero-based section index inside the original file.
    pub section_index: u32,
    /// Account number declared by the section.
    pub account20: String,
    /// `true` when the account was absent from the caller's catalog.
    pub unknown_account: bool,
    /// Section interval start date when recognized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_start: Option<aifina_core::BusinessDate>,
    /// Section interval end date when recognized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_end: Option<aifina_core::BusinessDate>,
    /// Number of normalized entries contained in this section.
    pub entry_count: u32,
    /// Opening balance declared on this section, if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opening_balance: Option<aifina_core::WireMoney>,
    /// Closing balance declared on this section, if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closing_balance: Option<aifina_core::WireMoney>,
}

/// Localized document-level validation failure isolated from valid rows in preview mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedStatementLineError {
    /// Zero-based document index inside the parsed source file.
    pub document_index: u32,
    /// Account number owning the rejected line, when identifiable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account20: Option<String>,
    /// Offending field name (e.g. `"ДатаСписано"` or `"Сумма"`).
    pub field: String,
    /// Machine-readable reason code (e.g. `"invalid_booking_date"`).
    pub code: String,
    /// Human-readable error explanation without raw PII.
    pub detail: String,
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
    /// Original unmerged section metadata in file order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sections: Vec<ParsedStatementSection>,
    /// Per-document errors isolated when `collect_line_errors` is enabled.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub line_errors: Vec<ParsedStatementLineError>,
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
    /// Empty for original seven-column registers. Preserve legacy evidence digests.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub evidence_v2: std::collections::BTreeMap<String, SlipEvidence>,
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

/// Acquiring fee channel. The transfer and a processor's separate service differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Channel {
    /// Merchant card settlement.
    Card,
    /// Exempt instant transfer.
    SbpNspkExempt,
    /// Processor service.
    SbpPsp,
    /// Digital currency.
    Digital,
    /// Instalment order.
    Bnpl,
}

/// Namespace of the optional network column.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ReferenceKind {
    /// QR code.
    Qrc,
    /// Transfer reference.
    Sbp,
    /// Instalment order.
    Bnpl,
}

/// Provider event type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SlipOperation {
    /// Original tender.
    Sale,
    /// Returned tender.
    Refund,
    /// Disputed payment.
    Chargeback,
    /// Dispute reversed.
    Representment,
}

/// Version two extension shared by the register and the independently supplied receipt.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SlipEvidence {
    /// Fee classification.
    pub channel: Channel,
    /// Present exactly when a network identifier is provided.
    pub namespace: Option<ReferenceKind>,
    /// Direction of the provider event.
    pub operation: SlipOperation,
    /// Local business date for accrual.
    pub operation_date: aifina_core::BusinessDate,
    /// POS terminal.
    pub terminal: Option<String>,
    /// Textual authorization, including leading zeroes.
    pub authorization: Option<String>,
    /// Retrieval reference.
    pub rrn: Option<String>,
    /// Provider or POS event instant in milliseconds.
    pub timestamp_ms: i64,
}

impl SlipEvidence {
    /// Validate channel, identifier width and minimum available evidence.
    pub fn valid(&self, id: &str) -> bool {
        use Channel::*;
        if self.timestamp_ms < 0
            || !id.is_ascii()
            || id.bytes().any(|b| !b.is_ascii_graphic())
            || [&self.terminal, &self.rrn, &self.authorization]
                .into_iter()
                .flatten()
                .any(|s| s.is_empty() || s.trim() != s)
        {
            return false;
        }
        match (self.channel, self.namespace) {
            (Bnpl, Some(ReferenceKind::Bnpl)) => !id.is_empty(),
            (Digital, Some(ReferenceKind::Qrc | ReferenceKind::Sbp)) => id.len() == 36,
            (SbpNspkExempt | SbpPsp, Some(ReferenceKind::Qrc | ReferenceKind::Sbp)) => {
                id.len() == 32
            }
            (_, None) => {
                id.is_empty()
                    && self.terminal.is_some()
                    && (self.rrn.is_some() || self.authorization.is_some())
            }
            _ => false,
        }
    }
}
