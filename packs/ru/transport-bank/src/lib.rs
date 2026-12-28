//! Russian bank transport plugins implementing [`erp_sdk_banking::BankProviderPlugin`]:
//! Proxyma, Tochka, T-Bank, Alfa, Modulbank, Sber GOST, VTB CBR FAPI, and NSPK dynamic QR.
#![forbid(unsafe_code)]

pub mod alfa;
pub mod modulbank;
pub mod nspk_qr;
pub mod proxyma;
pub mod sber_gost;
pub mod tbank;
pub mod tochka;
pub mod vtb_cbr_fapi;
pub mod webhook_ingress;

#[cfg(test)]
mod boundary_tests;
#[cfg(test)]
mod provider_fixtures;

use std::sync::Arc;

use erp_sdk_banking::{
    BankConnectorRouter, BankDataError, BankProviderRegistry, DraftStatus,
    NormalizedStatementEntry, StatementEntryStatus, ValidatedPaymentDraft,
};
use aifina_core::{BusinessDate, Money, canonicalize_jcs_bytes};
use serde::{Deserialize, Serialize};

pub use alfa::AlfaPlugin;
pub use modulbank::ModulbankPlugin;
pub use nspk_qr::{NSPK_QR_URL_PREFIX, NspkQrRegistration};
pub use proxyma::{ProxymaConfig, ProxymaPlugin, WireDecodeError};
pub use sber_gost::SberGostPlugin;
pub use tbank::TbankPlugin;
pub use tochka::TochkaPlugin;
pub use vtb_cbr_fapi::{PushedAuthorizationRequest, VtbCbrFapiPlugin};

/// Registered Russian bank transport profiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuBankProfile {
    /// Proxyma Open Banking aggregator.
    Proxyma,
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

/// Exact static router over all registered Russian bank profiles.
#[must_use]
pub const fn ru_bank_router() -> BankConnectorRouter<'static, RuBankProfile> {
    use RuBankProfile::*;
    BankConnectorRouter::new(&[
        ("proxyma", Proxyma),
        ("tochka", Tochka),
        ("tbank", Tbank),
        ("alfa", Alfa),
        ("modulbank", Modulbank),
        ("sber_gost", SberGost),
        ("vtb_cbr_fapi", VtbCbrFapi),
    ])
}

/// Registers all 7 Russian [`erp_sdk_banking::BankProviderPlugin`] implementations into `registry`.
pub fn register_ru_bank_plugins(registry: &mut BankProviderRegistry, config: ProxymaConfig) {
    registry
        .register(Arc::new(ProxymaPlugin::new(config.clone())))
        .register(Arc::new(TochkaPlugin::new(config.clone())))
        .register(Arc::new(TbankPlugin::new(config.clone())))
        .register(Arc::new(AlfaPlugin::new(config.clone())))
        .register(Arc::new(ModulbankPlugin::new(config.clone())))
        .register(Arc::new(SberGostPlugin::new(config.clone())))
        .register(Arc::new(VtbCbrFapiPlugin::new(config)));
}

impl RuBankProfile {
    /// Unsigned draft queue status enforced by this bank's API.
    #[must_use]
    pub const fn draft_status(self) -> DraftStatus {
        match self {
            Self::Proxyma | Self::Modulbank | Self::Tochka | Self::Alfa => DraftStatus::ForSign,
            Self::SberGost | Self::VtbCbrFapi | Self::Tbank => DraftStatus::Created,
        }
    }

    /// Encodes a canonical unsigned draft payload bound to this bank's draft queue status.
    pub fn draft_payload(
        self,
        validated: &ValidatedPaymentDraft,
    ) -> Result<Vec<u8>, BankDataError> {
        if validated.draft.amount.minor <= 0 {
            return Err(BankDataError::InvalidAmount);
        }
        #[derive(Serialize)]
        struct WireDraft<'a> {
            status: &'static str,
            #[serde(flatten)]
            draft: &'a erp_sdk_banking::UnsignedPaymentDraft,
        }
        Ok(canonicalize_jcs_bytes(&WireDraft {
            status: self.draft_status().as_str(),
            draft: &validated.draft,
        })?)
    }
}

/// Common fields decoded from a Russian bank statement wire line.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuStatementLine {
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
    /// Counterparty INN.
    pub counterparty_inn: String,
    /// Original remittance information.
    pub purpose: String,
    /// Retrieval reference number if supplied.
    pub rrn: Option<String>,
}

impl RuStatementLine {
    /// Normalizes a decoded RU bank statement line into [`NormalizedStatementEntry`].
    pub fn normalize(
        self,
        status: StatementEntryStatus,
        occurrence_seq: u64,
    ) -> Result<NormalizedStatementEntry, BankDataError> {
        if self.external_entry_id.trim().is_empty() {
            return Err(BankDataError::MissingReference);
        }
        if self.amount.minor < 0 {
            return Err(BankDataError::InvalidAmount);
        }
        let tax_id = (!self.counterparty_inn.trim().is_empty()).then_some(self.counterparty_inn);
        Ok(NormalizedStatementEntry {
            external_entry_id: self.external_entry_id,
            provider_tx_id_mutable: false,
            rail_code: None,
            rail_reference: None,
            rrn: self.rrn,
            status,
            booking_date: self.booking_date,
            amount: self.amount,
            is_credit: self.is_credit,
            counterparty_name: self.counterparty_name,
            counterparty_tax_id: tax_id,
            counterparty_account: None,
            purpose: self.purpose,
            occurrence_seq,
            country_ext_jcs: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use aifina_authz::TrustedMfaEvidence;
    use erp_sdk_banking::{
        BankAccountRef, BankProviderPlugin, BankTransportCtx, UnsignedPaymentDraft,
    };
    use aifina_core::{
        ActorId, ActorKind, CommandReceiptId, CurrencyCode, OrgId, PartyId, PaymentId,
        ProblemDetails, SessionId, TenantCtx, TenantId,
    };
    use aifina_ports::{
        BankConnectionId, BoxFuture, EgressPort, EgressRequest, EgressResponse, HumanActorProof,
    };
    use serde_json::{Value, json};

    pub(crate) struct RecordingEgress {
        pub(crate) requests: Mutex<Vec<EgressRequest>>,
        pub(crate) response_body: Vec<u8>,
    }

    impl RecordingEgress {
        pub(crate) fn new(response_body: Vec<u8>) -> Self {
            Self {
                requests: Mutex::new(Vec::new()),
                response_body,
            }
        }
        pub(crate) fn count(&self) -> usize {
            self.requests.lock().map(|g| g.len()).unwrap_or(usize::MAX)
        }
    }

    impl EgressPort for RecordingEgress {
        fn send_signed_or_pinned_request<'a>(
            &'a self,
            request: &'a EgressRequest,
        ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
            Box::pin(async move {
                if let Ok(mut guard) = self.requests.lock() {
                    guard.push(request.clone());
                }
                Ok(EgressResponse {
                    status_code: 200,
                    headers: BTreeMap::new(),
                    body_bytes: self.response_body.clone(),
                })
            })
        }
    }

    pub(crate) fn sample_line(date: BusinessDate, amount: Money) -> RuStatementLine {
        RuStatementLine {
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
    fn ru_transport_profiles_rails_windows_par_and_nspk_qr()
    -> Result<(), Box<dyn std::error::Error>> {
        let amount = Money::new(1_250_050, CurrencyCode::RUB)?;
        let date = BusinessDate::parse("2026-12-07")?;

        // Tochka SBP + Digital Ruble rail normalization
        let sbp_id = "ABCD0000000000000000000000000000";
        let sbp = tochka::settled_line(sample_line(date, amount), 3, Some(sbp_id))?;
        assert_eq!(sbp.rail_code.as_deref(), Some("sbp"));
        assert_eq!(sbp.rail_reference.as_deref(), Some(sbp_id));
        let digital = tochka::settled_line(
            sample_line(date, amount),
            4,
            Some("d82cb021-e22b-4ab2-943a-b0414039561e"),
        )?;
        assert_eq!(digital.rail_code.as_deref(), Some("digital_ruble"));
        assert_eq!(digital.rail_reference, None);

        // T-Bank nightly window crossing midnight
        let night = "23:00".parse()?.."05:00".parse()?;
        let pending = tbank::statement_line(
            sample_line(date, amount),
            0,
            StatementEntryStatus::PendingHold,
            "00:30".parse()?,
            night.clone(),
        )?;
        assert!(pending.provider_tx_id_mutable);
        let settled = tbank::statement_line(
            sample_line(date, amount),
            0,
            StatementEntryStatus::PostedSettled,
            "05:00".parse()?,
            night,
        )?;
        assert!(!settled.provider_tx_id_mutable);

        // Alfa numeric statement type
        for code in 0..=2u8 {
            let parsed: alfa::StatementType = serde_json::from_value(json!(code))?;
            assert_eq!(parsed.code(), code);
        }
        assert!(alfa::StatementType::try_from(3).is_err());

        // VTB CBR FAPI PAR + PKCE S256
        let par = PushedAuthorizationRequest::new(
            "client",
            "https://client.test/cb",
            "openid",
            "state",
            "nonce",
            "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk",
        )?;
        let par_json = serde_json::to_value(par)?;
        assert_eq!(par_json["code_challenge_method"], "S256");
        assert_eq!(
            par_json["code_challenge"],
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert!(par_json.get("code_verifier").is_none());

        // NSPK dynamic QR validation
        let qr = NspkQrRegistration {
            qrc_id: "ABC123".into(),
            payload_url: "https://qr.nspk.ru/ABC123?type=02".into(),
            amount,
            expires_at_epoch_seconds: 900,
        };
        let ticket = qr.into_ticket(amount, 899)?;
        assert_eq!(ticket.qr_id, "ABC123");
        assert_eq!(ticket.exact_amount, amount);
        assert!(
            NspkQrRegistration {
                qrc_id: "ABC123".into(),
                payload_url: "https://evil.example/ABC123".into(),
                amount,
                expires_at_epoch_seconds: 900,
            }
            .into_ticket(amount, 899)
            .is_err()
        );

        // All 7 plugins registered via registry
        let mut registry = BankProviderRegistry::new();
        register_ru_bank_plugins(
            &mut registry,
            ProxymaConfig {
                endpoint: "https://proxyma.example/v1/bank".into(),
                tls_pin_sha256: "a".repeat(64),
            },
        );
        assert_eq!(
            registry.provider_codes(),
            vec![
                "alfa",
                "modulbank",
                "proxyma",
                "sber_gost",
                "tbank",
                "tochka",
                "vtb_cbr_fapi",
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn draft_upload_enforces_human_proof_and_egress_draft_guard()
    -> Result<(), Box<dyn std::error::Error>> {
        let now_secs = 1_700_000_000i64;
        let org_id = OrgId::from_parts(1, 0, 1);
        let actor_id = ActorId::from_parts(1, 0, 2);
        let session_id = SessionId::from_parts(1, 0, 3);
        let order_id = PaymentId::from_parts(1, 0, 4);
        let conn_id = BankConnectionId(PaymentId::from_parts(1, 0, 5).into());
        let amount = Money::new(50_000, CurrencyCode::RUB)?;
        let draft = ValidatedPaymentDraft::from_unsigned(UnsignedPaymentDraft {
            order_id: order_id.clone(),
            document_number: "42".into(),
            document_date: BusinessDate::parse("2026-12-08")?,
            payer_account: BankAccountRef::DomesticClearing {
                routing_code: "044525225".into(),
                account: "40702810000000000001".into(),
                correspondent_account: None,
                currency: CurrencyCode::RUB,
            },
            payee_party_id: PartyId::from_parts(1, 0, 6),
            payee_account: BankAccountRef::DomesticClearing {
                routing_code: "044525225".into(),
                account: "40702810000000000002".into(),
                correspondent_account: None,
                currency: CurrencyCode::RUB,
            },
            payee_tax_id: Some("7700000000".into()),
            payee_name: "Supplier".into(),
            amount,
            purpose: "Invoice 42".into(),
            priority: 5,
            country_ext_jcs: None,
        })?;
        let modul_wire: Value = serde_json::from_slice(&modulbank::draft_payload(&draft)?)?;
        let sber_wire: Value = serde_json::from_slice(&sber_gost::draft_payload(&draft)?)?;
        assert_eq!(modul_wire["status"], "for-sign");
        assert_eq!(sber_wire["status"], "CREATED");

        let proof = HumanActorProof {
            actor_user_id: actor_id.clone(),
            session_id: session_id.clone(),
            proof_token: "mfa-step-up-token".into(),
            issued_at_epoch_seconds: now_secs,
            max_age_seconds: 300,
        };
        let evidence = TrustedMfaEvidence {
            actor_user_id: actor_id.clone(),
            session_id: session_id.clone(),
            factor_kind: "webauthn_passkey".into(),
            verified: true,
            issued_at_epoch_seconds: now_secs,
            payment_scope: Some((org_id.clone(), order_id)),
            bound_operation: Some("bank.draft.push_unsigned".into()),
            bound_amount_minor: Some(amount.minor),
            bound_account: Some("40702810000000000002".into()),
        };
        let tenant = TenantCtx {
            tenant_id: TenantId::from_parts(1, 0, 1),
            org_id,
            actor_id,
            actor_kind: ActorKind::Human,
            session_id,
            active_role_id: "accountant".into(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::from_parts(1, 0, 9),
            visible_direction_ids: "*".into(),
            read_sensitive: false,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        let receipt_json = serde_json::to_vec(&json!({
            "bankDraftId": "drf-900",
            "bankSignoffUrl": "https://bank.example/sign/drf-900",
            "bankStatus": "for-sign",
            "uploadedAtEpochSeconds": now_secs
        }))?;
        let egress = RecordingEgress {
            requests: Mutex::new(Vec::new()),
            response_body: receipt_json,
        };
        let axioma_evidence = evidence.to_axioma();
        let tctx = BankTransportCtx {
            tenant: &tenant,
            egress: &egress,
            now_ms: now_secs * 1000,
            mfa_evidence: Some(&axioma_evidence),
            secret_ref: "sec_01J00000000000000000000001",
            idempotency_key: "idem-1",
        };
        let plugin = ModulbankPlugin::new(ProxymaConfig {
            endpoint: "https://proxyma.example/v1/bank".into(),
            tls_pin_sha256: "b".repeat(64),
        });
        let receipt = plugin
            .push_unsigned_payment_draft(&tctx, &conn_id, &proof, &draft)
            .await?;
        assert_eq!(receipt.bank_status, "for-sign");
        {
            let captured = egress.requests.lock().map_err(|_| "lock poisoned")?;
            assert_eq!(captured.len(), 1);
            assert!(captured[0].enforce_draft_only_payload_guard);
        }

        // AI actor and missing MFA evidence must both be rejected with 403 before any egress call.
        let mut ai_tenant = tenant.clone();
        ai_tenant.actor_kind = ActorKind::Ai;
        for denied_ctx in [
            BankTransportCtx {
                tenant: &ai_tenant,
                ..tctx
            },
            BankTransportCtx {
                mfa_evidence: None,
                ..tctx
            },
        ] {
            let err = plugin
                .push_unsigned_payment_draft(&denied_ctx, &conn_id, &proof, &draft)
                .await
                .err()
                .ok_or("expected draft refusal")?;
            assert_eq!(err.status, 403);
            assert_eq!(egress.count(), 1);
        }
        Ok(())
    }
}
