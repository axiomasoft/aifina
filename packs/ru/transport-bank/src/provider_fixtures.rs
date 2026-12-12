//! Redacted provider wire fixtures, cross-profile rejection, and Proxyma conformance tests.

use std::collections::BTreeMap;
use std::sync::Mutex;

use aifina_authz::TrustedMfaEvidence;
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DateRange, Money, OrgId,
    PartyId, PaymentId, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_ports::{
    BankConnectionId, BoxFuture, EgressPort, EgressRequest, EgressResponse, HumanActorProof,
};
use axioma_banking::{
    BankAccountRef, BankDataError, BankProviderPlugin, BankProviderRegistry, BankTransportCtx,
    DraftStatus, NormalizedStatementBatch, NormalizedStatementEntry, UnsignedPaymentDraft,
    ValidatedPaymentDraft,
};

use crate::{
    ProxymaConfig, ProxymaPlugin, RuBankProfile, WireDecodeError, alfa, modulbank,
    register_ru_bank_plugins, ru_bank_router, sber_gost, tbank, tochka, vtb_cbr_fapi,
};

struct RecordingEgress {
    requests: Mutex<Vec<EgressRequest>>,
    response_body: Vec<u8>,
}

impl RecordingEgress {
    fn new(response_body: Vec<u8>) -> Self {
        Self {
            requests: Mutex::new(Vec::new()),
            response_body,
        }
    }
    fn count(&self) -> usize {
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

fn proxyma_cfg() -> ProxymaConfig {
    ProxymaConfig {
        endpoint: "https://proxyma.example/v1/bank".into(),
        tls_pin_sha256: "a".repeat(64),
    }
}

pub(crate) fn sample_account() -> BankAccountRef {
    BankAccountRef::DomesticClearing {
        routing_code: "044525225".into(),
        account: "40702810000000000001".into(),
        correspondent_account: None,
        currency: CurrencyCode::RUB,
    }
}

pub(crate) fn sample_draft(
    amount: Money,
) -> Result<ValidatedPaymentDraft, Box<dyn std::error::Error>> {
    Ok(ValidatedPaymentDraft::from_unsigned(
        UnsignedPaymentDraft {
            order_id: PaymentId::from_parts(1, 0, 4),
            document_number: "42".into(),
            document_date: BusinessDate::parse("2026-12-08")?,
            payer_account: sample_account(),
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
        },
    )?)
}

fn sample_tenant(actor_kind: ActorKind) -> TenantCtx {
    TenantCtx {
        tenant_id: TenantId::from_parts(1, 0, 1),
        org_id: OrgId::from_parts(1, 0, 1),
        actor_id: ActorId::from_parts(1, 0, 2),
        actor_kind,
        session_id: SessionId::from_parts(1, 0, 3),
        active_role_id: "accountant".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::from_parts(1, 0, 9),
        visible_direction_ids: "*".into(),
        read_sensitive: false,
    }
}

const REDACTED_WIRE_FIXTURES: [(&str, &[u8]); 6] = [
    (
        "tochka",
        br#"{"transactionId":"000101","documentDate":"2026-12-07","amount":{"minor":"1250050","currency":"RUB"},"creditDebitIndicator":"Credit","status":"Booked","counterpartyName":"Redacted Tochka LLC","counterpartyInn":"7701000001","description":"SBP invoice 001","trxId":"SBP00000000000000000000000000001","rrn":"000000000101"}"#,
    ),
    (
        "tbank",
        br#"{"operationId":"000202","operationStatus":"Authorization","operationDate":"2026-12-07","operationAmount":{"minor":"450000","currency":"RUB"},"typeOfOperation":"Debit","counterpartyName":"Redacted TBank LLC","counterpartyInn":"7702000002","paymentPurpose":"Night hold 002","rrn":"000000000202","moscowTime":"01:15:00"}"#,
    ),
    (
        "alfa",
        br#"{"uuid":"000303","statementType":0,"transactionDate":"2026-12-07","amountRub":{"minor":"780000","currency":"RUB"},"direction":"CREDIT","contragentName":"Redacted Alfa LLC","contragentInn":"7703000003","paymentPurpose":"Posted Alfa 003","rrn":"000000000303"}"#,
    ),
    (
        "modulbank",
        br#"{"absId":"000404","status":"SendToBank","executedDate":"2026-12-07","amount":{"minor":"99000","currency":"RUB"},"direction":"Debit","contragentName":"Redacted Modul LLC","contragentInn":"7704000004","paymentPurpose":"Hold Modul 004","rrn":"000000000404"}"#,
    ),
    (
        "sber_gost",
        br#"{"rqUid":"0123456789abcdefABCDEF0123456789","operationId":"000505","documentDate":"2026-12-07","amount":{"minor":"3300000","currency":"RUB"},"direction":"CREDIT","operationStatus":"POSTED","correspondentName":"Redacted Sber LLC","correspondentInn":"7705000005","purposeText":"GOST posted 005","rrn":"000000000505"}"#,
    ),
    (
        "vtb_cbr_fapi",
        br#"{"fapiInteractionId":"fapi-corr-006","entryReference":"000606","bookingDate":"2026-12-07","amount":{"minor":"512000","currency":"RUB"},"creditDebitIndicator":"CRDT","status":"BOOK","partyName":"Redacted VTB LLC","partyTaxId":"7706000006","remittanceInfo":"FAPI posted 006","rrn":"000000000606"}"#,
    ),
];

fn decode_by_profile(
    provider: &str,
    raw: &[u8],
    seq: u64,
) -> Result<NormalizedStatementEntry, WireDecodeError> {
    match provider {
        "tochka" => tochka::decode_wire_transaction(raw, seq),
        "tbank" => tbank::decode_wire_operation(raw, seq),
        "alfa" => alfa::decode_wire_record(raw, seq)?
            .ok_or_else(|| WireDecodeError::UnknownStatus("balance_only".into())),
        "modulbank" => modulbank::decode_wire_operation(raw, seq),
        "sber_gost" => sber_gost::decode_wire_transaction(raw, seq),
        "vtb_cbr_fapi" => vtb_cbr_fapi::decode_wire_transaction(raw, seq),
        other => Err(WireDecodeError::UnknownStatus(other.to_owned())),
    }
}

#[tokio::test]
async fn six_wire_shapes_normalize_match_proxyma_and_reject_cross_profile_or_raw_bodies()
-> Result<(), Box<dyn std::error::Error>> {
    let mut registry = BankProviderRegistry::new();
    register_ru_bank_plugins(&mut registry, proxyma_cfg());
    let tenant = sample_tenant(ActorKind::Human);
    let conn_id = BankConnectionId(PaymentId::from_parts(1, 0, 5).into());
    let account = sample_account();
    let day = BusinessDate::parse("2026-12-07")?;
    let period = DateRange::new(day, day)?;

    for (idx, (provider, raw)) in REDACTED_WIRE_FIXTURES.iter().enumerate() {
        let entry = decode_by_profile(provider, raw, idx as u64)?;
        assert!(entry.external_entry_id.starts_with("000"));
        assert!(entry.rrn.as_deref().is_some_and(|r| r.starts_with("000")));
        assert_eq!(entry.booking_date, day);
        assert_eq!(entry.amount.currency, CurrencyCode::RUB);

        // Wrong-profile bodies must be rejected by every other bank decoder.
        for (other, _) in REDACTED_WIRE_FIXTURES {
            if other != *provider {
                assert_eq!(
                    decode_by_profile(other, raw, 0),
                    Err(WireDecodeError::MalformedPayload)
                );
            }
        }

        // Controlled Proxyma normalized batch must match the decoded entry field-for-field.
        let batch = NormalizedStatementBatch {
            account: account.clone(),
            period,
            entries: vec![entry.clone()],
        };
        let egress = RecordingEgress::new(serde_json::to_vec(&batch)?);
        let tctx = BankTransportCtx {
            tenant: &tenant,
            egress: &egress,
            now_ms: 1_700_000_000_000,
            mfa_evidence: None,
            secret_ref: "sec_01J00000000000000000000001",
            idempotency_key: "stmt-idem",
        };
        let plugin = registry.get(provider).ok_or("missing plugin")?;
        let fetched = plugin
            .fetch_statement(&tctx, &conn_id, &account, period)
            .await?;
        assert_eq!(fetched.entries, vec![entry]);
        assert_eq!(egress.count(), 1);

        // Sending provider-native bytes directly into the normalized decoder must fail (502).
        let raw_egress = RecordingEgress::new(raw.to_vec());
        let raw_tctx = BankTransportCtx {
            egress: &raw_egress,
            ..tctx
        };
        let err = plugin
            .fetch_statement(&raw_tctx, &conn_id, &account, period)
            .await
            .err()
            .ok_or("expected normalized decoder rejection")?;
        assert_eq!(err.status, 502);
    }

    assert_eq!(
        ru_bank_router().select("vtb_cbr_fapi"),
        Some(&RuBankProfile::VtbCbrFapi)
    );
    assert_eq!(ru_bank_router().select("cbr_openapi"), None);
    let proxyma = ProxymaPlugin::new(proxyma_cfg());
    assert_eq!(proxyma.provider_code(), "proxyma");
    assert_eq!(proxyma.draft_status(), DraftStatus::ForSign);
    Ok(())
}

#[tokio::test]
async fn zero_egress_refusal_on_ai_and_missing_mfa_proof() -> Result<(), Box<dyn std::error::Error>>
{
    let now_secs = 1_700_000_000i64;
    let tenant = sample_tenant(ActorKind::Human);
    let conn_id = BankConnectionId(PaymentId::from_parts(1, 0, 5).into());
    let amount = Money::new(50_000, CurrencyCode::RUB)?;
    let draft = sample_draft(amount)?;
    let proof = HumanActorProof {
        actor_user_id: tenant.actor_id.clone(),
        session_id: tenant.session_id.clone(),
        proof_token: "mfa-step-up-token".into(),
        issued_at_epoch_seconds: now_secs,
        max_age_seconds: 300,
    };
    let evidence = TrustedMfaEvidence {
        actor_user_id: tenant.actor_id.clone(),
        session_id: tenant.session_id.clone(),
        factor_kind: "webauthn_passkey".into(),
        verified: true,
        issued_at_epoch_seconds: now_secs,
        payment_scope: Some((tenant.org_id.clone(), PaymentId::from_parts(1, 0, 4))),
        bound_operation: Some("bank.draft.push_unsigned".into()),
        bound_amount_minor: Some(amount.minor),
        bound_account: Some("40702810000000000002".into()),
    }
    .to_axioma();

    let mut registry = BankProviderRegistry::new();
    register_ru_bank_plugins(&mut registry, proxyma_cfg());
    let plugin = registry.get("sber_gost").ok_or("missing sber_gost")?;
    let egress = RecordingEgress::new(Vec::new());
    let ai_tenant = sample_tenant(ActorKind::Ai);

    for (ctx_tenant, mfa) in [(&tenant, None), (&ai_tenant, Some(&evidence))] {
        let tctx = BankTransportCtx {
            tenant: ctx_tenant,
            egress: &egress,
            now_ms: now_secs * 1000,
            mfa_evidence: mfa,
            secret_ref: "sec_01J00000000000000000000001",
            idempotency_key: "draft-refuse",
        };
        let err = plugin
            .push_unsigned_payment_draft(&tctx, &conn_id, &proof, &draft)
            .await
            .err()
            .ok_or("expected draft refusal")?;
        assert_eq!(err.status, 403);
        assert_eq!(egress.count(), 0);
    }
    Ok(())
}

#[test]
fn missing_ids_and_unknown_statuses_rejected_across_all_six_profiles() {
    let decode_err = |p: &str, raw: &[u8]| decode_by_profile(p, raw, 0);
    for (provider, raw, expected) in [
        ("tochka", &br#"{"transactionId":"  ","documentDate":"2026-12-07","amount":{"minor":"100","currency":"RUB"},"creditDebitIndicator":"Credit","status":"Booked","counterpartyName":"A","counterpartyInn":"7700000000","description":"P","trxId":null,"rrn":null}"#[..], WireDecodeError::Domain(BankDataError::MissingReference)),
        ("tbank", br#"{"operationId":"","operationStatus":"Transaction","operationDate":"2026-12-07","operationAmount":{"minor":"100","currency":"RUB"},"typeOfOperation":"Credit","counterpartyName":"A","counterpartyInn":"7700000000","paymentPurpose":"P","rrn":null,"moscowTime":"14:00:00"}"#, WireDecodeError::Domain(BankDataError::MissingReference)),
        ("alfa", br#"{"uuid":"","statementType":0,"transactionDate":"2026-12-07","amountRub":{"minor":"100","currency":"RUB"},"direction":"CREDIT","contragentName":"A","contragentInn":"7700000000","paymentPurpose":"P","rrn":null}"#, WireDecodeError::Domain(BankDataError::MissingReference)),
        ("modulbank", br#"{"absId":" ","status":"Executed","executedDate":"2026-12-07","amount":{"minor":"100","currency":"RUB"},"direction":"Credit","contragentName":"A","contragentInn":"7700000000","paymentPurpose":"P","rrn":null}"#, WireDecodeError::Domain(BankDataError::MissingReference)),
        ("sber_gost", br#"{"rqUid":"0123456789abcdefABCDEF0123456789","operationId":"","documentDate":"2026-12-07","amount":{"minor":"100","currency":"RUB"},"direction":"CREDIT","operationStatus":"POSTED","correspondentName":"A","correspondentInn":"7700000000","purposeText":"P","rrn":null}"#, WireDecodeError::Domain(BankDataError::MissingReference)),
        ("vtb_cbr_fapi", br#"{"fapiInteractionId":" ","entryReference":"0001","bookingDate":"2026-12-07","amount":{"minor":"100","currency":"RUB"},"creditDebitIndicator":"CRDT","status":"BOOK","partyName":"A","partyTaxId":"7700000000","remittanceInfo":"P","rrn":null}"#, WireDecodeError::InvalidRequestId),
        ("tochka", br#"{"transactionId":"0001","documentDate":"2026-12-07","amount":{"minor":"100","currency":"RUB"},"creditDebitIndicator":"Credit","status":"Reversed","counterpartyName":"A","counterpartyInn":"7700000000","description":"P","trxId":null,"rrn":null}"#, WireDecodeError::UnknownStatus("Reversed".into())),
        ("vtb_cbr_fapi", br#"{"fapiInteractionId":"corr-1","entryReference":"0001","bookingDate":"2026-12-07","amount":{"minor":"100","currency":"RUB"},"creditDebitIndicator":"CRDT","status":"INFO","partyName":"A","partyTaxId":"7700000000","remittanceInfo":"P","rrn":null}"#, WireDecodeError::UnknownStatus("INFO".into())),
    ] {
        assert_eq!(decode_err(provider, raw), Err(expected));
    }
}
