//! Pure Russian bank profiles for statement import and unsigned payment drafts.
#![forbid(unsafe_code)]

pub mod alfa;
pub mod bic_key_515;
pub mod budget_requisites;
mod job_recovery;
pub mod modulbank;
pub mod order_58n_builder;
pub mod order_58n_loader;
pub mod payment_orders;
mod payment_preflight;
pub mod proxyma;
mod refresh_recovery;
pub mod ru_acquiring_5703;
pub mod ru_categorizer_rules;
pub mod ru_preflight_checks;
pub mod sber_gost;
pub mod statement;
pub mod storage;
pub mod tbank;
pub mod tochka;
pub mod vtb_cbr_fapi;
pub mod webhook_verifier;

use aifina_core::{BusinessDate, JcsError, Money, PaymentId, canonicalize_jcs_bytes};
use aifina_ports::{
    BankStatementEntryStatus, RawBankStatementEntry, SbpDynamicQrTicket, ValidatedPaymentOrder58n,
};
use aifina_treasury::{BankConnectorRouter, payments::draft_only_enforcer::DraftStatus};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Bank profile selected from an opaque connection code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BankProfile {
    /// Tochka Open API.
    Tochka,
    /// T-Bank Business.
    Tbank,
    /// Alfa Business.
    Alfa,
    /// Modulbank.
    Modulbank,
    /// Sber Business with GOST transport.
    SberGost,
    /// VTB with the CBR FAPI authorization profile.
    VtbCbrFapi,
}

/// Exact profile lookup shared by statement import and draft preparation.
pub const fn router() -> BankConnectorRouter<'static, BankProfile> {
    use BankProfile::*;
    BankConnectorRouter::new(&[
        ("tochka", Tochka),
        ("tbank", Tbank),
        ("alfa", Alfa),
        ("modulbank", Modulbank),
        ("sber_gost", SberGost),
        ("vtb_cbr_fapi", VtbCbrFapi),
    ])
}

/// Invalid provider data detected before constructing a port DTO.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum BankDataError {
    /// Statement reference is absent.
    #[error("missing bank transaction reference")]
    MissingReference,
    /// Amount is incompatible with the statement direction or ticket.
    #[error("invalid bank amount")]
    InvalidAmount,
    /// Unknown provider statement code.
    #[error("unknown statement type {0}")]
    StatementType(u8),
    /// Malformed rail identifier.
    #[error("invalid rail identifier")]
    RailId,
    /// Incomplete or expired dynamic QR ticket.
    #[error("invalid dynamic QR ticket")]
    QrTicket,
    /// Draft order has the wrong identifier prefix.
    #[error("expected payment order identifier")]
    PaymentId,
    /// External draft exceeded canonical JSON bounds.
    #[error(transparent)]
    Jcs(#[from] JcsError),
    /// PKCE verifier does not meet the length or character requirements.
    #[error("invalid PKCE verifier")]
    CodeVerifier,
}

/// Common fields decoded from a bank statement. Credit/debit is carried separately from amount.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatementLine {
    /// Original provider transaction identifier.
    pub external_entry_id: String,
    /// Accounting date supplied by the bank.
    pub booking_date: BusinessDate,
    /// Nonnegative exact amount.
    pub amount: Money,
    /// Credit direction.
    pub is_credit: bool,
    /// Counterparty display name.
    pub counterparty_name: String,
    /// Counterparty tax identifier.
    pub counterparty_inn: String,
    /// Original remittance information.
    pub purpose: String,
    /// Retrieval reference number if supplied.
    pub rrn: Option<String>,
}

impl StatementLine {
    /// Normalize a decoded row without reordering entries or parsing bank identifiers as numbers.
    pub fn normalize(
        self,
        status: BankStatementEntryStatus,
        occurrence_seq: u64,
    ) -> Result<RawBankStatementEntry, BankDataError> {
        if self.external_entry_id.trim().is_empty() {
            return Err(BankDataError::MissingReference);
        }
        if self.amount.minor < 0 {
            return Err(BankDataError::InvalidAmount);
        }
        Ok(RawBankStatementEntry {
            external_entry_id: self.external_entry_id,
            provider_tx_id_mutable: false,
            rrn: self.rrn,
            sbp_trx_id: None,
            settled_rail: None,
            status,
            booking_date: self.booking_date,
            amount: self.amount,
            is_credit: self.is_credit,
            counterparty_name: self.counterparty_name,
            counterparty_inn: self.counterparty_inn,
            purpose: self.purpose,
            occurrence_seq,
        })
    }
}

/// Decoded dynamic QR response with an absolute expiration supplied by the bank.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QrRegistration {
    /// Bank QR identifier.
    pub qrc_id: String,
    /// Registered QR URL.
    pub payload_url: String,
    /// Amount registered with the network.
    pub amount: Money,
    /// Absolute expiration in Unix seconds.
    pub expires_at_epoch_seconds: i64,
}

impl QrRegistration {
    /// Bind the returned ticket to the requested amount and reject expired registrations.
    pub fn into_ticket(
        self,
        requested: Money,
        now_seconds: i64,
    ) -> Result<SbpDynamicQrTicket, BankDataError> {
        if self.amount != requested || requested.minor <= 0 {
            return Err(BankDataError::InvalidAmount);
        }
        if self.qrc_id.trim().is_empty()
            || self.qrc_id != self.qrc_id.trim()
            || self
                .payload_url
                .strip_prefix("https://qr.nspk.ru/")
                .and_then(|path| path.split(['?', '#']).next())
                != Some(self.qrc_id.as_str())
            || self.expires_at_epoch_seconds <= now_seconds
            || self.expires_at_epoch_seconds.checked_mul(1000).is_none()
        {
            return Err(BankDataError::QrTicket);
        }
        Ok(SbpDynamicQrTicket {
            qr_id: self.qrc_id,
            payload_url: self.payload_url,
            exact_amount: self.amount,
            expires_at_epoch_seconds: self.expires_at_epoch_seconds,
        })
    }
}

impl BankProfile {
    fn draft_status(self) -> DraftStatus {
        match self {
            Self::Modulbank | Self::Tochka | Self::Alfa => DraftStatus::ForSign,
            Self::SberGost | Self::VtbCbrFapi | Self::Tbank => DraftStatus::Created,
        }
    }
    /// Canonical unsigned order for the selected bank's draft queue.
    /// Only the proof-gated port may upload the prepared payload.
    pub fn draft_payload(self, order: &ValidatedPaymentOrder58n) -> Result<Vec<u8>, BankDataError> {
        if order.order_id.prefix() != PaymentId::PREFIX {
            return Err(BankDataError::PaymentId);
        }
        if order.amount.minor <= 0 {
            return Err(BankDataError::InvalidAmount);
        }
        #[derive(Serialize)]
        struct Draft<'a> {
            status: &'static str,
            #[serde(flatten)]
            order: &'a ValidatedPaymentOrder58n,
        }
        let status = self.draft_status();
        Ok(canonicalize_jcs_bytes(&Draft {
            status: status.as_str(),
            order,
        })?)
    }
}

pub mod acquiring;

pub mod forecast;
mod ru_ens_piggy_bank;
pub mod treasury_requests;
pub mod treasury_shield;

#[cfg(test)]
mod profile_conformance_tests;
