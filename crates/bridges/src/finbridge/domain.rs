pub(super) mod accounting;
pub(super) mod deferred_revenue;
pub(super) mod posting;
pub(super) mod reconciliation;
pub(super) mod sequence;

use aifina_core::{
    BusinessDate, CurrencyCode, DateRange, Money, MoneyError, OrgId, WireMoney, money::decimal_i64,
};
use serde::Deserialize;
use thiserror::Error;

/// A rejected FinBridge envelope or invalid embedded contract.
#[derive(Debug, Error)]
pub enum FactError {
    /// Invalid or ambiguous JSON before deserialization.
    #[error(transparent)]
    Lexical(#[from] aifina_core::LexicalJsonError),
    /// Malformed JSON or invalid typed field.
    #[error(transparent)]
    Field(#[from] serde_json::Error),
    /// RFC 8785 serialization failed.
    #[error(transparent)]
    Canonical(#[from] aifina_core::JcsError),
    /// The local schema could not compile.
    #[error("invalid embedded FinBridge schema: {0}")]
    SchemaDefinition(String),
    /// Authenticated envelope from this source under a future FinBridge schema.
    #[error("unsupported FinBridge schema version")]
    UnsupportedVersion(UnsupportedVersion),
    /// The envelope failed a local contract constraint.
    #[error("invalid accounting fact: {0}")]
    Contract(String),
    /// Header format, key ID or signature encoding was malformed.
    #[error("malformed FinBridge signature header")]
    Header,
    /// The claimed source or signing key is outside the configured trust scope.
    #[error("untrusted FinBridge source or signing key")]
    Untrusted,
    /// The full canonical envelope failed signature verification.
    #[error("invalid FinBridge signature")]
    Signature,
    /// The digest differs from the recomputed transport hash.
    #[error("FinBridge digest mismatch")]
    Digest,
    /// The claimed sourceFactRef differs from its identity tuple hash.
    #[error("FinBridge sourceFactRef mismatch")]
    Identity,
}

/// The ten AR events in the FinBridge v1 contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
pub enum FactType {
    /// Captured payment.
    #[serde(rename = "payment.captured")]
    PaymentCaptured,
    /// Successful refund.
    #[serde(rename = "refund.succeeded")]
    RefundSucceeded,
    /// Issued invoice.
    #[serde(rename = "invoice.issued")]
    InvoiceIssued,
    /// Issued credit note.
    #[serde(rename = "credit_note.issued")]
    CreditNoteIssued,
    /// Recorded write-off.
    #[serde(rename = "write_off.recorded")]
    WriteOffRecorded,
    /// Applied noncash allocation.
    #[serde(rename = "allocation.applied")]
    AllocationApplied,
    /// Reversed allocation.
    #[serde(rename = "allocation.reversed")]
    AllocationReversed,
    /// Excess refund.
    #[serde(rename = "exposure.over_refund")]
    ExposureOverRefund,
    /// Excess capture.
    #[serde(rename = "exposure.over_capture")]
    ExposureOverCapture,
    /// Discrepancy against independent evidence.
    #[serde(rename = "exposure.discrepancy")]
    ExposureDiscrepancy,
}

// Catalog of the pinned FinBridge producer (Billium specs 0.3.0, currencies.json).
// The closed set prevents interpreting an unknown currency as a two-decimal amount.
fn donor_money<'de, D: serde::Deserializer<'de>>(input: D) -> Result<WireMoney, D::Error> {
    use serde::de::Error as _;

    #[derive(Deserialize)]
    struct Amount {
        currency: CurrencyCode,
        amount: String,
    }

    let Amount { currency, amount } = Amount::deserialize(input)?;
    let scale = match currency.as_str() {
        "BIF" | "CLP" | "DJF" | "GNF" | "ISK" | "JPY" | "KMF" | "KRW" | "PYG" | "RWF" | "UGX"
        | "UYI" | "VND" | "VUV" | "XAF" | "XOF" | "XPF" => 0,
        "AED" | "AFN" | "ALL" | "AMD" | "AOA" | "ARS" | "AUD" | "AWG" | "AZN" | "BAM" | "BBD"
        | "BDT" | "BMD" | "BND" | "BOB" | "BOV" | "BRL" | "BSD" | "BTN" | "BWP" | "BYN" | "BZD"
        | "CAD" | "CDF" | "CHE" | "CHF" | "CHW" | "CNY" | "COP" | "COU" | "CRC" | "CUP" | "CVE"
        | "CZK" | "DKK" | "DOP" | "DZD" | "EGP" | "ERN" | "ETB" | "EUR" | "FJD" | "FKP" | "GBP"
        | "GEL" | "GHS" | "GIP" | "GMD" | "GTQ" | "GYD" | "HKD" | "HNL" | "HTG" | "HUF" | "IDR"
        | "ILS" | "INR" | "IRR" | "JMD" | "KES" | "KGS" | "KHR" | "KPW" | "KYD" | "KZT" | "LAK"
        | "LBP" | "LKR" | "LRD" | "LSL" | "MAD" | "MDL" | "MGA" | "MKD" | "MMK" | "MNT" | "MOP"
        | "MRU" | "MUR" | "MVR" | "MWK" | "MXN" | "MXV" | "MYR" | "MZN" | "NAD" | "NGN" | "NIO"
        | "NOK" | "NPR" | "NZD" | "PAB" | "PEN" | "PGK" | "PHP" | "PKR" | "PLN" | "QAR" | "RON"
        | "RSD" | "RUB" | "SAR" | "SBD" | "SCR" | "SDG" | "SEK" | "SGD" | "SHP" | "SLE" | "SOS"
        | "SRD" | "SSP" | "STN" | "SVC" | "SYP" | "SZL" | "THB" | "TJS" | "TMT" | "TOP" | "TRY"
        | "TTD" | "TWD" | "TZS" | "UAH" | "USD" | "USN" | "UYU" | "UZS" | "VED" | "VES" | "WST"
        | "XAD" | "XCD" | "XCG" | "YER" | "ZAR" | "ZMW" | "ZWG" => 2,
        "BHD" | "IQD" | "JOD" | "KWD" | "LYD" | "OMR" | "TND" => 3,
        "CLF" | "UYW" => 4,
        _ => return Err(D::Error::custom("currency outside the FinBridge catalog")),
    };
    // The local schema checks lexical form, including negative zero. Keep the
    // sign on the whole part so parsing admits the full negative i64 range.
    let (whole, fraction) = amount.split_once('.').unwrap_or((&amount, ""));
    let fraction = fraction.trim_end_matches('0');
    if fraction.len() > scale {
        return Err(D::Error::custom("amount has a fractional minor unit"));
    }
    let minor = format!("{whole}{fraction:0<scale$}")
        .parse::<i64>()
        .map_err(D::Error::custom)?;
    Ok(WireMoney::new(minor, currency))
}

/// Inclusive dates supplied with an invoice.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServicePeriod {
    /// First covered date.
    pub start_date: BusinessDate,
    /// Last covered date.
    pub end_date: BusinessDate,
}

/// Evidence for one settled advance.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettledAdvance {
    /// Donor document number.
    pub doc_no: String,
    /// Donor document date.
    pub doc_date: BusinessDate,
    /// Donor tax hint.
    pub vat_rate_code: String,
    /// Gross minor units in the currency of the fact.
    #[serde(with = "decimal_i64")]
    pub settled_gross_minor: i64,
    /// Related payment, when supplied.
    pub source_fact_ref: Option<String>,
}

impl SettledAdvance {
    pub(super) fn document_key(&self) -> (String, BusinessDate, Option<String>) {
        (
            self.doc_no.clone(),
            self.doc_date,
            self.source_fact_ref.clone(),
        )
    }
}

/// Signed tax classification and optional donor rate hint.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaxContext {
    /// Donor taxability class.
    pub taxability_class: String,
    /// Whether the amount includes VAT.
    pub price_includes_vat: bool,
    /// Donor tax hint.
    pub vat_rate_code: Option<String>,
}

/// Signed transport metadata and economic fields, with opaque references preserved.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FactDetails {
    /// Accepted donor specification revision.
    pub spec_revision: String,
    /// Position in the donor export stream.
    #[serde(with = "decimal_i64")]
    pub cursor_seq: i64,
    /// Identity tuple hash.
    pub source_fact_ref: String,
    /// Full-envelope transport checksum, excluding the root digest member.
    pub digest: String,
    /// Donor installation.
    pub installation_ref: String,
    /// Donor environment.
    pub environment: String,
    /// Seller within the installation.
    pub seller_ref: String,
    /// Donor's buyer identifier.
    pub buyer_party_ref: String,
    /// Legal document identifier in the donor.
    #[serde(rename = "externalLegalDocId", alias = "billiumLegalDocId")]
    pub external_legal_doc_id: Option<String>,
    /// Donor's contract identifier.
    pub contract_ref: Option<String>,
    /// AR event kind.
    pub fact_type: FactType,
    /// Donor aggregate identifier.
    pub aggregate_ref: String,
    /// Antecedent for related events.
    pub original_fact_ref: Option<String>,
    /// Related advance payments, including repeated references.
    #[serde(default)]
    pub advance_payment_refs: Vec<String>,
    /// Advances settled by this event.
    #[serde(default)]
    pub settled_advance_refs: Vec<SettledAdvance>,
    /// Aggregate revision.
    pub revision: u64,
    /// Date of the economic event.
    pub economic_date: BusinessDate,
    /// UTC timestamp in the signed representation.
    pub occurred_at: String,
    /// Exact signed minor units, including amounts beyond the GL ceiling.
    #[serde(deserialize_with = "donor_money")]
    pub money: WireMoney,
    /// Channel used for settlement.
    pub settlement_channel: Option<String>,
    /// Revenue recognition policy supplied with the event.
    pub revenue_recognition_policy: Option<String>,
    /// Inclusive service interval.
    pub service_period: Option<ServicePeriod>,
    /// Signed tax context.
    pub tax_context: TaxContext,
}

impl FactDetails {
    /// Convert a donor amount into a ledger amount subject to AiFina's ceiling.
    pub fn ledger_money(&self) -> Result<Money, MoneyError> {
        self.money.try_into()
    }

    pub(super) fn missing_original(&self) -> bool {
        matches!(
            self.fact_type,
            FactType::RefundSucceeded | FactType::CreditNoteIssued | FactType::AllocationReversed
        ) && self.original_fact_ref.is_none()
    }

    pub(super) fn check(&self) -> Result<(), FactError> {
        use FactType::*;
        let invalid = |msg: &str| FactError::Contract(msg.into());
        if let Some(id) = &self.external_legal_doc_id {
            id.parse::<i64>()
                .map_err(|_| invalid("externalLegalDocId exceeds i64"))?;
        }
        match (self.fact_type, self.settlement_channel.as_deref()) {
            (
                InvoiceIssued | CreditNoteIssued | WriteOffRecorded | AllocationApplied
                | AllocationReversed,
                Some("bank_wire" | "sbp" | "card_acquiring"),
            )
            | (PaymentCaptured | RefundSucceeded, Some("none")) => {
                return Err(invalid("settlementChannel conflicts with factType"));
            }
            _ => {}
        }
        if let Some(period) = &self.service_period {
            DateRange::new(period.start_date, period.end_date)
                .map_err(|e| invalid(&e.to_string()))?;
        } else if self.revenue_recognition_policy.as_deref() == Some("UPFRONT_ACT_DEFERRED_98_01") {
            return Err(invalid("deferred recognition requires servicePeriod"));
        }
        Ok(())
    }
}

/// Authenticated, schema-checked snapshot. Only the validator constructs this type.
#[derive(Debug)]
pub struct ValidatedFact {
    pub(super) external_system: String,
    pub(super) org_id: OrgId,
    pub(super) details: FactDetails,
    pub(super) economic_content_sha256: String,
    pub(super) canonical_bytes: Vec<u8>,
}

impl ValidatedFact {
    /// Trusted identity namespace selected by the host.
    pub fn external_system(&self) -> &str {
        &self.external_system
    }
    /// AiFina organization bound to this source by the trusted caller.
    pub fn org_id(&self) -> &OrgId {
        &self.org_id
    }
    /// Read the verified transport and normalized economic fields.
    pub fn details(&self) -> &FactDetails {
        &self.details
    }
    /// Complete canonical donor bytes covered by the signature.
    pub fn canonical_bytes(&self) -> &[u8] {
        &self.canonical_bytes
    }
    /// Donor-compatible hash of the normalized economic fields.
    pub fn economic_content_sha256(&self) -> &str {
        &self.economic_content_sha256
    }
    /// Compare economic contents, independent of delivery or posting state.
    pub fn same_economic_content(&self, other: &Self) -> bool {
        self.economic_content_sha256 == other.economic_content_sha256
    }
}

/// Future-version bytes after full signature and source-scope verification.
#[derive(Debug)]
pub struct UnsupportedVersion {
    pub(super) org_id: OrgId,
    pub(super) canonical_bytes: Vec<u8>,
}
impl UnsupportedVersion {
    /// Organization selected by the trusted source.
    pub fn org_id(&self) -> &OrgId {
        &self.org_id
    }
    /// Preserve the authenticated bytes without interpreting a future schema.
    pub fn canonical_bytes(&self) -> &[u8] {
        &self.canonical_bytes
    }
}
