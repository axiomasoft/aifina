//! NSPK (SBP) dynamic QR registration ticket verification (`https://qr.nspk.ru/...`).

use erp_sdk_banking::{BankDataError, DynamicQrTicket};
use aifina_core::Money;
use serde::Deserialize;

/// Required HTTPS origin prefix for NSPK dynamic QR payloads.
pub const NSPK_QR_URL_PREFIX: &str = "https://qr.nspk.ru/";

/// Decoded NSPK dynamic QR registration response with absolute expiration supplied by the bank.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NspkQrRegistration {
    /// NSPK QR identifier (`qrcId`).
    pub qrc_id: String,
    /// Registered NSPK QR HTTPS URL.
    pub payload_url: String,
    /// Exact amount registered with NSPK.
    pub amount: Money,
    /// Absolute expiration timestamp in Unix epoch seconds.
    pub expires_at_epoch_seconds: i64,
}

impl NspkQrRegistration {
    /// Verifies amount equality, `https://qr.nspk.ru/<qrc_id>` binding, and future expiry,
    /// returning a verified [`DynamicQrTicket`].
    pub fn into_ticket(
        self,
        requested: Money,
        now_epoch_seconds: i64,
    ) -> Result<DynamicQrTicket, BankDataError> {
        if self.amount != requested || requested.minor <= 0 {
            return Err(BankDataError::InvalidAmount);
        }
        if self.qrc_id.trim().is_empty()
            || self.qrc_id != self.qrc_id.trim()
            || self
                .payload_url
                .strip_prefix(NSPK_QR_URL_PREFIX)
                .and_then(|path| path.split(['?', '#']).next())
                != Some(self.qrc_id.as_str())
            || self.expires_at_epoch_seconds <= now_epoch_seconds
            || self.expires_at_epoch_seconds.checked_mul(1000).is_none()
        {
            return Err(BankDataError::QrTicket);
        }
        Ok(DynamicQrTicket {
            qr_id: self.qrc_id,
            payload_url: self.payload_url,
            exact_amount: self.amount,
            expires_at_epoch_seconds: self.expires_at_epoch_seconds,
        })
    }
}
