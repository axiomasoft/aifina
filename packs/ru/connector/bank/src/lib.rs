//! Pure Russian bank profiles for statement import and unsigned payment drafts.
#![forbid(unsafe_code)]

pub mod alfa;
pub mod bic_key_515;
pub mod modulbank;
pub mod order_58n_builder;
pub mod order_58n_loader;
pub mod payment_orders;
mod payment_preflight;
pub mod proxyma;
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
            || self
                .payload_url
                .strip_prefix("https://qr.nspk.ru/")
                .and_then(|path| path.split(['?', '#']).next())
                != Some(self.qrc_id.as_str())
            || self.expires_at_epoch_seconds <= now_seconds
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

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::{CurrencyCode, OrgId, PaymentId, canonicalize_jcs_string};
    use aifina_ports::bank::SettledRail;
    use serde_json::{Value, json};

    fn line(date: BusinessDate, amount: Money) -> StatementLine {
        StatementLine {
            external_entry_id: "00017".into(),
            booking_date: date,
            amount,
            is_credit: true,
            counterparty_name: "Supplier".into(),
            counterparty_inn: "7700000000".into(),
            purpose: "Invoice 42".into(),
            rrn: Some("000000000081".into()),
        }
    }

    #[test]
    fn statement_smoke_categorizer_taint_and_schema() -> Result<(), Box<dyn std::error::Error>> {
        use crate::ru_categorizer_rules::{PayrollBudgetCodes, statement_rules};
        use aifina_tax::domain::pack::PackData;
        use aifina_treasury::categorizer::rule_engine::{Category, L2RuleEngine};
        let payroll: PayrollBudgetCodes = serde_json::from_slice(include_bytes!(
            "../../../atcp/baseline/payroll_catalog.json"
        ))?;
        let pack = PackData {
            accounts: serde_json::from_slice(include_bytes!("../../../atcp/coa_profile.json"))?,
            rules: serde_json::from_slice(include_bytes!("../../../atcp/rules/rules.json"))?,
            parent: None,
            catalog_attrs: Default::default(),
            presets: Vec::new(),
            forms: Default::default(),
            schemas: Default::default(),
            coverage: Default::default(),
        };
        let day = BusinessDate::parse("2026-12-08")?;
        let amount = Money::new(10000, CurrencyCode::RUB)?;
        let entry = line(day, amount).normalize(BankStatementEntryStatus::PostedSettled, 0)?;
        let mut facts = statement_rules(&pack, &payroll, day, Some("18210102010011000110"), "51");
        facts.has_contract = true;
        assert_eq!(
            L2RuleEngine::categorize(&entry, &facts),
            Category::Account(20, "68.01")
        );
        let fx = statement_rules(&pack, &payroll, day, None, "52.тр");
        assert_eq!(
            L2RuleEngine::categorize(&entry, &fx),
            Category::FxRevaluation("52.тр")
        );
        Ok(())
    }

    #[test]
    fn bank_smoke_dto_jcs_and_ru_profiles() -> Result<(), Box<dyn std::error::Error>> {
        let amount = Money::new(1_250_050, CurrencyCode::RUB)?;
        let date = BusinessDate::parse("2026-12-07")?;
        let normalized = |rail| tochka::settled_line(line(date, amount), 3, Some(rail));
        let sbp_id = "ABCD0000000000000000000000000000";
        let sbp = normalized(sbp_id)?;
        assert_eq!(sbp.settled_rail, Some(SettledRail::Sbp));
        assert_eq!(sbp.sbp_trx_id.as_deref(), Some(sbp_id));
        assert_eq!(sbp.rrn.as_deref(), Some("000000000081"));
        assert_eq!(sbp.occurrence_seq, 3);
        assert!(canonicalize_jcs_string(&sbp)?.starts_with(
            r#"{"amount":{"currency":"RUB","minor":"1250050"},"bookingDate":"2026-12-07","#
        ));
        let digital = normalized("d82cb021-e22b-4ab2-943a-b0414039561e")?;
        assert_eq!(
            (digital.settled_rail, digital.sbp_trx_id),
            (Some(SettledRail::DigitalRuble), None)
        );

        let mut legacy = serde_json::to_value(&sbp)?;
        let fields = legacy.as_object_mut().ok_or("expected statement object")?;
        for key in ["rrn", "sbpTrxId", "settledRail"] {
            fields.remove(key);
        }
        let restored: RawBankStatementEntry = serde_json::from_value(legacy.clone())?;
        assert_eq!(
            canonicalize_jcs_string(&restored)?,
            canonicalize_jcs_string(&legacy)?
        );

        let night_window = "23:00".parse()?.."05:00".parse()?;
        let pending = tbank::statement_line(
            line(date, amount),
            0,
            BankStatementEntryStatus::PendingHold,
            "00:30".parse()?,
            night_window.clone(),
        )?;
        assert!(pending.provider_tx_id_mutable);
        assert_eq!(pending.status, BankStatementEntryStatus::PendingHold);
        let final_line = tbank::statement_line(
            line(date, amount),
            0,
            BankStatementEntryStatus::PostedSettled,
            "05:00".parse()?,
            night_window,
        )?;
        assert!(!final_line.provider_tx_id_mutable);
        assert_eq!(final_line.status, BankStatementEntryStatus::PostedSettled);

        for code in 0..=2 {
            let kind: alfa::StatementType = serde_json::from_value(json!(code))?;
            assert_eq!(serde_json::to_value(kind)?, code);
        }
        assert!(alfa::StatementType::try_from(3).is_err());
        let org_id = OrgId::from_parts(1, 0, 0);
        let order = ValidatedPaymentOrder58n {
            order_id: PaymentId::from_parts(1, 0, 1).as_prefixed().clone(),
            document_number: "42".into(),
            document_date: date,
            payer_account20: "40702810000000000001".into(),
            payee_account20: "40702810000000000002".into(),
            payee_bik9: "044525225".into(),
            payee_inn: "7700000000".into(),
            payee_name: "Supplier".into(),
            amount,
            vat_code: "NONE".into(),
            purpose: "Invoice 42".into(),
            priority_58n: 5,
        };
        assert!(canonicalize_jcs_string(&org_id)?.starts_with("\"org_"));
        assert!(router().select("unregistered").is_none());
        for (code, profile) in [
            ("tochka", BankProfile::Tochka),
            ("tbank", BankProfile::Tbank),
            ("alfa", BankProfile::Alfa),
            ("modulbank", BankProfile::Modulbank),
            ("sber_gost", BankProfile::SberGost),
            ("vtb_cbr_fapi", BankProfile::VtbCbrFapi),
        ] {
            assert_eq!(router().select(code), Some(&profile));
            let payload = profile.draft_payload(&order)?;
            let wire: Value = serde_json::from_slice(&payload)?;
            assert_eq!(
                wire["amount"],
                json!({"minor": "1250050", "currency":"RUB"})
            );
            assert_eq!(wire["orderId"], order.order_id.as_str());
            assert!(wire.get("digestSignatures").is_none());
            assert_eq!(payload, canonicalize_jcs_bytes(&wire)?);
        }
        let modul: Value = serde_json::from_slice(&modulbank::draft_payload(&order)?)?;
        let sber: Value = serde_json::from_slice(&sber_gost::draft_payload(&order)?)?;
        assert_eq!(modul["status"], "for-sign");
        assert_eq!(sber["status"], "CREATED");

        let par = vtb_cbr_fapi::PushedAuthorizationRequest::new(
            "client",
            "https://client.test/cb",
            "openid",
            "state",
            "nonce",
            "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk",
        )?;
        let wire = serde_json::to_value(par)?;
        assert_eq!(wire["code_challenge_method"], "S256");
        assert_eq!(
            wire["code_challenge"],
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert!(wire.get("code_verifier").is_none());

        let qr = QrRegistration {
            qrc_id: "ABC123".into(),
            payload_url: "https://qr.nspk.ru/ABC123?type=02".into(),
            amount,
            expires_at_epoch_seconds: 900,
        };
        let ticket = qr.into_ticket(amount, 899)?;
        assert_eq!(
            (
                ticket.qr_id.as_str(),
                ticket.exact_amount,
                ticket.expires_at_epoch_seconds
            ),
            ("ABC123", amount, 900)
        );
        Ok(())
    }
}
pub mod acquiring;

pub mod forecast;
mod ru_ens_piggy_bank;
pub mod treasury_requests;
pub mod treasury_shield;
