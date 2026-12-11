//! Jurisdiction-agnostic banking domain types, polymorphic account references, and errors.

use aifina_core::{
    BusinessDate, CurrencyCode, DateRange, JcsError, Money, PartyId, PaymentId, PrefixedUlid,
    ProblemDetails,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use aifina_parties::domain::{
    BankAccountRef, BankAccountScheme, is_valid_iban_iso13616, is_valid_swift_bic,
};
pub use aifina_ports::BankStatementEntryStatus as StatementEntryStatus;

/// Convenience accessors over polymorphic [`BankAccountRef`] (`RU_BIK_ACC`, `IBAN_ISO13616`,
/// `SWIFT_CORR`).
pub trait BankAccountRefExt {
    /// Returns the canonical primary account string (preserving leading zeroes).
    fn account_number(&self) -> &str;

    /// Returns the optional bank routing or BIC/SWIFT identifier.
    fn routing_code(&self) -> Option<&str>;

    /// Returns the ISO 4217 account currency.
    fn currency(&self) -> CurrencyCode;

    /// Returns the canonical SQL/wire scheme discriminator.
    fn scheme_code(&self) -> &'static str;
}

impl BankAccountRefExt for BankAccountRef {
    fn account_number(&self) -> &str {
        match self {
            Self::RuBikAcc { account, .. } | Self::SwiftCorr { account, .. } => account,
            Self::IbanIso13616 { iban, .. } => iban,
        }
    }

    fn routing_code(&self) -> Option<&str> {
        match self {
            Self::RuBikAcc { bik, .. } => Some(bik.as_str()),
            Self::IbanIso13616 {
                bank_routing_code, ..
            } => bank_routing_code.as_deref(),
            Self::SwiftCorr { bic_swift, .. } => Some(bic_swift.as_str()),
        }
    }

    fn currency(&self) -> CurrencyCode {
        match self {
            Self::RuBikAcc { currency, .. }
            | Self::IbanIso13616 { currency, .. }
            | Self::SwiftCorr { currency, .. } => *currency,
        }
    }

    fn scheme_code(&self) -> &'static str {
        self.scheme().as_str()
    }
}

/// Selects registered connector profiles by exact, opaque provider code.
pub struct BankConnectorRouter<'a, P> {
    profiles: &'a [(&'a str, P)],
}

impl<'a, P> BankConnectorRouter<'a, P> {
    /// Binds the router to a provider profile registry.
    #[must_use]
    pub const fn new(profiles: &'a [(&'a str, P)]) -> Self {
        Self { profiles }
    }

    /// Unknown codes have no default routing destination.
    #[must_use]
    pub fn select(&self, provider_code: &str) -> Option<&'a P> {
        self.profiles
            .iter()
            .find(|(code, _)| *code == provider_code)
            .map(|(_, p)| p)
    }
}

/// Invalid provider or request data detected before constructing a domain DTO.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum BankDataError {
    /// Statement reference is absent.
    #[error("missing bank transaction reference")]
    MissingReference,
    /// Amount is incompatible with the statement direction, draft, or ticket.
    #[error("invalid bank amount")]
    InvalidAmount,
    /// Unknown provider statement code.
    #[error("unknown statement type {0}")]
    StatementType(u8),
    /// Malformed settlement rail identifier.
    #[error("invalid rail identifier")]
    RailId,
    /// Incomplete, mismatched, or expired dynamic QR ticket.
    #[error("invalid dynamic QR ticket")]
    QrTicket,
    /// Draft order has an unexpected identifier prefix.
    #[error("expected payment order identifier")]
    PaymentId,
    /// Canonical JCS encoding exceeded structural bounds.
    #[error(transparent)]
    Jcs(#[from] JcsError),
    /// PKCE verifier does not meet RFC 7636 length or character constraints.
    #[error("invalid PKCE verifier")]
    CodeVerifier,
}

/// Opaque credential reference issued by the vault (`sec_...`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(try_from = "String")]
pub struct SecretRef(String);

impl TryFrom<String> for SecretRef {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        PrefixedUlid::parse_with_prefix("sec", &value).map_err(|_| "invalid vault reference")?;
        Ok(Self(value))
    }
}

impl SecretRef {
    /// Returns the opaque vault identifier safe to bind to storage statements.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Identity of one OAuth refresh attempt, captured when acquiring a refresh lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshLease {
    /// Generation of the access token that prompted the refresh.
    pub expected_generation: u64,
    /// Monotonic fencing sequence issued to this lease holder.
    pub fencing_token_seq: u64,
}

/// Deterministic decision made by [`crate::OAuthRefreshFencingCoordinator`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshDecision {
    /// Exchange the refresh token while holding the lease.
    Refresh,
    /// Keep the persisted credential without calling upstream.
    Skip,
    /// Discard a response whose lease no longer matches the persisted state.
    FenceRejected,
    /// Commit the response subject to an atomic CAS check against the lease.
    Accept,
}

/// Normalized bank statement line emitted by any global or local bank parser/provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedStatementEntry {
    /// Provider-assigned entry/document identifier.
    pub external_entry_id: String,
    /// `true` when the provider may replace `external_entry_id` between intraday and final states.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub provider_tx_id_mutable: bool,
    /// Optional payment rail code (e.g. `"card_acquiring"`, `"instant_qr"`, `"sepa_inst"`, `"swift"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rail_code: Option<String>,
    /// Optional immutable settlement rail reference (instant-pay TrxId, EndToEndId, UETR).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rail_reference: Option<String>,
    /// Optional retrieval reference number preserving leading zeros.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rrn: Option<String>,
    /// Intraday hold vs posted settled status.
    pub status: StatementEntryStatus,
    /// Accounting booking date supplied by the bank.
    pub booking_date: BusinessDate,
    /// Unsigned exact amount in minor units.
    pub amount: Money,
    /// `true` for incoming credit, `false` for outgoing debit.
    pub is_credit: bool,
    /// Counterparty display name.
    pub counterparty_name: String,
    /// Optional counterparty tax identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counterparty_tax_id: Option<String>,
    /// Optional polymorphic counterparty bank account reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counterparty_account: Option<BankAccountRef>,
    /// Untrusted bank remittance text (always treated as tainted memo).
    pub purpose: String,
    /// Deterministic occurrence index within identical economic fingerprints.
    pub occurrence_seq: u64,
    /// Optional opaque RFC 8785 JCS payload for jurisdiction-specific extension attributes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country_ext_jcs: Option<String>,
}

/// Normalized batch of bank statement entries for a single account and inclusive period.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NormalizedStatementBatch {
    /// Polymorphic owning bank account reference.
    pub account: BankAccountRef,
    /// Inclusive statement booking period.
    pub period: DateRange,
    /// Ordered statement lines as emitted by the bank or parser.
    pub entries: Vec<NormalizedStatementEntry>,
}

/// Single acquiring or instant-pay slip in a settlement registry batch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcquiringSlipItem {
    /// Provider-assigned slip identifier.
    pub slip_id: String,
    /// Rail classification (e.g. `"card"`, `"instant_qr"`).
    pub rail_code: String,
    /// Gross transaction amount.
    pub gross_amount: Money,
    /// Acquirer commission fee.
    pub fee_amount: Money,
    /// Fee tax rate scaled by `10^9` (e.g. `0` for tax-exempt rails).
    pub tax_rate_nano: i64,
    /// Optional stable network transaction identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_id: Option<String>,
    /// Optional retrieval reference number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rrn: Option<String>,
    /// Optional authorization code preserving leading zeros.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization_code: Option<String>,
    /// Optional terminal identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_id: Option<String>,
    /// Optional terminal shift identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shift_ref: Option<String>,
}

/// Settlement registry of acquiring slips for one settlement date.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcquiringSlipBatch {
    /// Settlement booking date.
    pub settlement_date: BusinessDate,
    /// Slips included in this settlement batch.
    pub slips: Vec<AcquiringSlipItem>,
}

/// Unsigned payment draft prior to country rule validation and enrichment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnsignedPaymentDraft {
    /// Internal payment order identifier (`pay_...`).
    pub order_id: PaymentId,
    /// Document number assigned by the sender.
    pub document_number: String,
    /// Document business date.
    pub document_date: BusinessDate,
    /// Polymorphic payer bank account reference.
    pub payer_account: BankAccountRef,
    /// Registered beneficiary party identifier.
    pub payee_party_id: PartyId,
    /// Polymorphic payee bank account reference.
    pub payee_account: BankAccountRef,
    /// Optional beneficiary tax identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payee_tax_id: Option<String>,
    /// Beneficiary display name.
    pub payee_name: String,
    /// Exact positive payment amount.
    pub amount: Money,
    /// Remittance purpose text.
    pub purpose: String,
    /// Execution priority code (jurisdiction-interpreted).
    pub priority: u8,
    /// Optional opaque RFC 8785 JCS object for jurisdiction-specific payment attributes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country_ext_jcs: Option<String>,
}

/// Validated unsigned payment draft ready for BEC preflight and human-approved upload.
/// Never carries signatures or auto-execution instructions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidatedPaymentDraft {
    /// Verified underlying unsigned draft fields.
    pub draft: UnsignedPaymentDraft,
    /// Canonical RFC 8785 JCS representation locked at validation time.
    pub canonical_jcs: String,
}

impl ValidatedPaymentDraft {
    /// Constructs a validated draft after verifying universal structural invariants.
    pub fn from_unsigned(draft: UnsignedPaymentDraft) -> Result<Self, ProblemDetails> {
        let invalid = |msg: &str| {
            ProblemDetails::from_code("axioma.bank.invalid_payment_draft", msg).with_status(422)
        };
        draft.payer_account.validate()?;
        draft.payee_account.validate()?;
        if draft.amount.minor <= 0 {
            return Err(invalid("payment draft amount must be strictly positive"));
        }
        if draft.payer_account.currency() != draft.amount.currency
            || draft.payee_account.currency() != draft.amount.currency
        {
            return Err(invalid("payment draft account currency mismatch"));
        }
        if draft.document_number.trim().is_empty()
            || draft.payee_name.trim().is_empty()
            || draft.purpose.trim().is_empty()
        {
            return Err(invalid(
                "payment draft document number, payee name, and purpose are required",
            ));
        }
        let canonical_jcs = aifina_core::canonicalize_jcs_string(&draft)
            .map_err(|_| invalid("failed to canonicalize payment draft"))?;
        Ok(Self {
            draft,
            canonical_jcs,
        })
    }
}

/// Local lifecycle state of an unsigned bank payment draft.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PaymentDraftState {
    /// Editable local draft.
    Draft,
    /// Quarantined by BEC payee preflight awaiting out-of-band confirmation.
    BecHold,
    /// Passed country rules and BEC payee preflight; awaiting human-approved upload.
    Validated,
    /// Uploaded to the bank's unsigned draft queue for interactive human sign-off.
    UploadedDraft,
}

impl PaymentDraftState {
    /// Canonical SQL enum value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "DRAFT",
            Self::BecHold => "BEC_HOLD",
            Self::Validated => "VALIDATED",
            Self::UploadedDraft => "UPLOADED_DRAFT",
        }
    }
}

/// Receipt returned after uploading an unsigned draft to a bank (`for-sign`/`CREATED`/`INITIATED`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BankDraftReceipt {
    /// Bank-side draft identifier.
    pub bank_draft_id: String,
    /// Bank HTTPS URL where a human signs off interactively.
    pub bank_signoff_url: String,
    /// Strictly `"for-sign"`, `"CREATED"`, or `"INITIATED"`.
    pub bank_status: String,
    /// Upload timestamp in Unix epoch seconds.
    pub uploaded_at_epoch_seconds: i64,
}

/// Request to register a dynamic instant-payment QR ticket.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DynamicQrRequest {
    /// Internal bank account identifier.
    pub account_id: PaymentId,
    /// Exact invoice amount in minor units.
    pub amount: Money,
    /// Payment remittance text.
    pub payment_purpose: String,
    /// Requested validity period in seconds.
    pub ttl_seconds: u32,
}

/// Dynamic instant-payment QR ticket registered with a bank or payment rail.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DynamicQrTicket {
    /// Network/provider QR identifier.
    pub qr_id: String,
    /// Verified HTTPS QR payload URL.
    pub payload_url: String,
    /// Exact payment amount bound to this QR ticket.
    pub exact_amount: Money,
    /// Expiration timestamp in Unix epoch seconds.
    pub expires_at_epoch_seconds: i64,
}
