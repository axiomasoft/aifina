//! Fiscal evidence projected from restaurant shift closures.
pub use crate::airesto::{
    kitchen::{Consumption, Line, parse as parse_consumption},
    shift::project,
};
/// Wire discriminator for a fiscal closure.
pub const SHIFT_SCHEMA: &str = "airesto.shift_close.v1";
use aifina_core::{BusinessDate, CurrencyCode, ExtensionId, money::decimal_i64};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Positive original sale classification.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SaleKind {
    /// Restaurant production.
    CateringOwn,
    /// Purchased goods.
    RetailResale,
}
/// Means of refund.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "UPPERCASE")]
pub enum Tender {
    /// Cash drawer.
    Cash,
    /// Acquirer.
    Card,
    /// Instant payment.
    Sbp,
}
/// Refund evidence with both supported RRN spellings normalized.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Refund {
    /// Original fiscal receipt.
    pub original_receipt_ulid: ExtensionId,
    /// Shift that recognized the original sale.
    pub original_shift_ulid: ExtensionId,
    /// Refunded sale class.
    pub sale_kind: SaleKind,
    /// Original tender.
    pub tender: Tender,
    /// Card retrieval reference.
    pub orig_rrn: Option<String>,
    /// Positive amount to reverse.
    #[serde(with = "decimal_i64")]
    pub gross_minor: i64,
}
/// Positive electronic payment, optionally linked to a source fiscal document.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(rename_all = "camelCase")]
pub struct Slip {
    /// Fiscal identity when the register supplies an aggregate closure.
    pub receipt_ulid: Option<ExtensionId>,
    /// Gross minor units.
    #[serde(with = "decimal_i64")]
    pub gross_minor: i64,
    /// Network-specific identity.
    #[serde(flatten)]
    pub reference: Network,
}
/// Tender-specific references used by the acquiring registry.
#[derive(Clone, Debug, Deserialize, Serialize, Eq, Ord, PartialEq, PartialOrd)]
#[serde(
    tag = "kind",
    rename_all = "UPPERCASE",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Network {
    /// Card authorization.
    Card {
        /// Merchant terminal.
        terminal_id: String,
        /// Retrieval reference.
        rrn: String,
    },
    /// Instant payment.
    Sbp {
        /// Network QR transaction.
        qrc_id: String,
    },
}
/// Fiscal evidence allocated to exactly one economic day.
#[derive(Serialize)]
pub struct Receipt {
    /// Fiscal ID for detailed shifts.
    pub id: Option<ExtensionId>,
    /// Gross own sales, resale, and new gift advances.
    pub sales: [i64; 3],
    /// Net cash, card and instant payments, in tender order.
    pub net: [i64; 3],
    /// Prepayment offset and postpayment, in FFD tag order.
    pub settlements: [i64; 2],
    /// Original refund references.
    pub refunds: Vec<Refund>,
    /// Electronic positive payments.
    pub slips: Vec<Slip>,
}
/// Original closure and receipt sets ordered by local date (zero-based part sequence).
pub struct Shift {
    /// Source shift identifier.
    pub id: ExtensionId,
    /// Fiscal register, fiscal drive and Z report sequence.
    pub register: (String, String, u64),
    /// Canonical source fingerprint.
    pub digest: String,
    /// Register currency.
    pub currency: CurrencyCode,
    /// Local business dates in sequence order.
    pub parts: BTreeMap<BusinessDate, Vec<Receipt>>,
}
