//! Active store bank profile, rail, PKCE, QR, and Proxyma zero-egress conformance tests.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use aifina_authz::TrustedMfaEvidence;
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DateRange, Money, OrgId,
    PaymentId, PrefixedUlid, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_ports::{
    BankConnectionId, BankConnectorPort, BankStatementEntryStatus, BoxFuture, EgressPort,
    EgressRequest, EgressResponse, HumanActorProof, RawBankStatementBatch,
    ValidatedPaymentOrder58n, bank::SettledRail,
};
use aifina_treasury::RefreshLease;
use aifina_treasury::sync_worker::{BankTransport, Operation, QrRequest, Reservation, SecretRef};
use serde_json::{Value, json};

use crate::engines::bank::{
    BankDataError, BankProfile, QrRegistration, StatementLine, alfa, modulbank,
    proxyma::{Connector, Proxyma},
    router, sber_gost, tbank, tochka, vtb_cbr_fapi,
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

fn sample_line(amount: Money) -> Result<StatementLine, Box<dyn std::error::Error>> {
    Ok(StatementLine {
        external_entry_id: "00017".into(),
        booking_date: BusinessDate::parse("2026-12-07")?,
        amount,
        is_credit: true,
        counterparty_name: "Supplier".into(),
        counterparty_inn: "7700000000".into(),
        purpose: "Invoice 0042".into(),
        rrn: Some("000000000081".into()),
    })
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

fn sample_order(amount: Money) -> Result<ValidatedPaymentOrder58n, Box<dyn std::error::Error>> {
    Ok(ValidatedPaymentOrder58n {
        order_id: PaymentId::from_parts(1, 0, 4).into(),
        document_number: "42".into(),
        document_date: BusinessDate::parse("2026-12-08")?,
        payer_account20: "40702810000000000001".into(),
        payee_account20: "40702810000000000002".into(),
        payee_bik9: "044525225".into(),
        payee_inn: "7700000000".into(),
        payee_name: "Supplier".into(),
        amount,
        vat_code: "VAT_20".into(),
        purpose: "Invoice 42".into(),
        priority_58n: 5,
    })
}

#[test]
fn store_router_rails_tbank_window_alfa_and_draft_status_match_plugin()
-> Result<(), Box<dyn std::error::Error>> {
    let r = router();
    for (code, expected) in [
        ("tochka", BankProfile::Tochka),
        ("tbank", BankProfile::Tbank),
        ("alfa", BankProfile::Alfa),
        ("modulbank", BankProfile::Modulbank),
        ("sber_gost", BankProfile::SberGost),
        ("vtb_cbr_fapi", BankProfile::VtbCbrFapi),
    ] {
        assert_eq!(r.select(code), Some(&expected));
    }
    assert_eq!(r.select("cbr_openapi"), None);
    assert_eq!(r.select("proxyma"), None);

    let amount = Money::new(125_000, CurrencyCode::RUB)?;
    // Blank ID & negative amount rejected before persistence.
    let mut blank = sample_line(amount)?;
    blank.external_entry_id = "  ".into();
    assert_eq!(
        blank.normalize(BankStatementEntryStatus::PostedSettled, 0),
        Err(BankDataError::MissingReference)
    );
    assert_eq!(
        sample_line(Money::new(-1, CurrencyCode::RUB)?)?
            .normalize(BankStatementEntryStatus::PostedSettled, 0),
        Err(BankDataError::InvalidAmount)
    );

    // Tochka 32-char SBP & 36-char UUID + identical negative rail vectors.
    let sbp = tochka::settled_line(
        sample_line(amount)?,
        0,
        Some("AbCd0123456789EfGh0123456789IjKl"),
    )?;
    assert_eq!(sbp.settled_rail, Some(SettledRail::Sbp));
    assert_eq!(
        sbp.sbp_trx_id.as_deref(),
        Some("AbCd0123456789EfGh0123456789IjKl")
    );
    let dr = tochka::settled_line(
        sample_line(amount)?,
        1,
        Some("d82cb021-e22b-4ab2-943a-b0414039561e"),
    )?;
    assert_eq!(dr.settled_rail, Some(SettledRail::DigitalRuble));
    assert_eq!(dr.sbp_trx_id, None);
    for bad_rail in [
        "A".repeat(31),
        "A".repeat(33),
        "a".repeat(35),
        "a".repeat(37),
        "ABCD0000-00000000000000000000000".into(),
        "ABCD0000_00000000000000000000000".into(),
        "g82cb021-e22b-4ab2-943a-b0414039561e".into(),
        "d82cb021e-22b-4ab2-943a-b0414039561e".into(),
        format!("я{}", "A".repeat(30)),
        "d82cb021-e22b-4ab2-943a-b041403956я".into(),
    ] {
        assert_eq!(
            tochka::settled_line(sample_line(amount)?, 0, Some(&bad_rail)),
            Err(BankDataError::RailId)
        );
    }

    // T-Bank Moscow [22:00, 03:00) boundaries.
    let night = "22:00".parse()?.."03:00".parse()?;
    for (time_str, expected_mutable) in [
        ("21:59", false),
        ("22:00", true),
        ("01:15", true),
        ("02:59", true),
        ("03:00", false),
        ("14:00", false),
    ] {
        let entry = tbank::statement_line(
            sample_line(amount)?,
            0,
            BankStatementEntryStatus::PendingHold,
            time_str.parse()?,
            night.clone(),
        )?;
        assert_eq!(entry.provider_tx_id_mutable, expected_mutable, "{time_str}");
    }

    // Alfa StatementType 0/1/2 vs 3/255.
    for code in 0..=2u8 {
        assert!(alfa::StatementType::try_from(code).is_ok());
    }
    assert_eq!(
        alfa::StatementType::try_from(3),
        Err(BankDataError::StatementType(3))
    );
    assert_eq!(
        alfa::StatementType::try_from(255),
        Err(BankDataError::StatementType(255))
    );

    // Modulbank for-sign & Sber CREATED unsigned draft payloads.
    let order = sample_order(amount)?;
    let modul_wire: Value = serde_json::from_slice(&modulbank::draft_payload(&order)?)?;
    let sber_wire: Value = serde_json::from_slice(&sber_gost::draft_payload(&order)?)?;
    assert_eq!(modul_wire["status"], "for-sign");
    assert_eq!(sber_wire["status"], "CREATED");
    assert!(sber_wire.get("digestSignatures").is_none());

    let mut wrong_prefix = order.clone();
    wrong_prefix.order_id = PrefixedUlid::parse("org_01J00000000000000000000001")?;
    assert_eq!(
        modulbank::draft_payload(&wrong_prefix),
        Err(BankDataError::PaymentId)
    );
    Ok(())
}

#[test]
fn store_pkce_s256_and_qr_negative_vectors_match_plugin() -> Result<(), Box<dyn std::error::Error>>
{
    use vtb_cbr_fapi::PushedAuthorizationRequest;

    for bad in [
        "a".repeat(42),
        "a".repeat(129),
        format!("{} ", "a".repeat(42)),
        format!("{}+", "a".repeat(42)),
        format!("{}/", "a".repeat(42)),
        format!("{}=", "a".repeat(42)),
        format!("{}!", "a".repeat(42)),
        format!("{}я", "a".repeat(42)),
    ] {
        assert_eq!(
            PushedAuthorizationRequest::new("c", "https://c/cb", "s", "st", "n", &bad).err(),
            Some(BankDataError::CodeVerifier)
        );
    }
    for len in [43usize, 128] {
        let v = "a".repeat(len);
        let par = PushedAuthorizationRequest::new("c", "https://c/cb", "s", "st", "n", &v)?;
        let serialized = serde_json::to_string(&par)?;
        assert!(!serialized.contains(&v) && !serialized.contains("code_verifier"));
    }
    let rfc_verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    let par = PushedAuthorizationRequest::new("c", "https://c/cb", "s", "st", "n", rfc_verifier)?;
    let par_json = serde_json::to_value(&par)?;
    assert_eq!(par_json["code_challenge_method"], "S256");
    assert_eq!(
        par_json["code_challenge"],
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
    assert!(!serde_json::to_string(&par)?.contains(rfc_verifier));

    let rub = Money::new(50_000, CurrencyCode::RUB)?;
    let usd = Money::new(50_000, CurrencyCode::USD)?;
    let now = 1_700_000_000i64;
    let qr = |id: &str, url: &str, amount: Money, exp: i64| QrRegistration {
        qrc_id: id.into(),
        payload_url: url.into(),
        amount,
        expires_at_epoch_seconds: exp,
    };
    assert!(
        qr("QR001", "https://qr.nspk.ru/QR001?type=02", rub, now + 1)
            .into_ticket(rub, now)
            .is_ok()
    );
    assert!(
        qr("QR1", "https://qr.nspk.ru/QR1", rub, i64::MAX / 1000)
            .into_ticket(rub, now)
            .is_ok()
    );
    for (bad_amt, req_amt) in [
        (Money::new(49_999, CurrencyCode::RUB)?, rub),
        (usd, rub),
        (
            Money::new(0, CurrencyCode::RUB)?,
            Money::new(0, CurrencyCode::RUB)?,
        ),
    ] {
        assert_eq!(
            qr("QR001", "https://qr.nspk.ru/QR001", bad_amt, now + 10).into_ticket(req_amt, now),
            Err(BankDataError::InvalidAmount)
        );
    }
    for (id, url, exp) in [
        ("QR001", "https://qr.nspk.ru/QR001", now),
        ("QR001", "https://qr.nspk.ru/QR001", now - 1),
        ("QR1", "https://qr.nspk.ru/QR1", (i64::MAX / 1000) + 1),
        ("", "https://qr.nspk.ru/", now + 10),
        ("   ", "https://qr.nspk.ru/   ", now + 10),
        (" QR1 ", "https://qr.nspk.ru/ QR1 ", now + 10),
        ("QR1", "http://qr.nspk.ru/QR1", now + 10),
        ("QR1", "https://evil.example/QR1", now + 10),
        ("QR1", "https://qr.nspk.ru/OTHER", now + 10),
        ("QR1", "https://qr.nspk.ru/QR1/extra", now + 10),
    ] {
        assert_eq!(
            qr(id, url, rub, exp).into_ticket(rub, now),
            Err(BankDataError::QrTicket)
        );
    }
    Ok(())
}

#[tokio::test]
async fn active_proxyma_transport_enforces_normalized_contract_and_zero_egress_refusal()
-> Result<(), Box<dyn std::error::Error>> {
    let now_secs = 1_700_000_000i64;
    let now_ms = now_secs * 1000;
    let amount = Money::new(50_000, CurrencyCode::RUB)?;
    let conn_id = BankConnectionId(PaymentId::from_parts(1, 0, 5).into());
    let order = sample_order(amount)?;
    let form_jcs = String::from_utf8(sber_gost::draft_payload(&order)?)?;
    let draft_work = Reservation {
        job: PaymentId::from_parts(1, 0, 4),
        connection: PaymentId::from_parts(1, 0, 5),
        provider: "sber_gost".into(),
        credential: SecretRef::try_from("sec_01J00000000000000000000001".to_owned())?,
        lease: RefreshLease {
            expected_generation: 1,
            fencing_token_seq: 1,
        },
        operation: Operation::Draft {
            order: Box::new(order.clone()),
            form_jcs,
        },
    };
    let human = sample_tenant(ActorKind::Human);
    let ai = sample_tenant(ActorKind::Ai);
    let proof = HumanActorProof {
        actor_user_id: human.actor_id.clone(),
        session_id: human.session_id.clone(),
        proof_token: "mfa-step-up-token".into(),
        issued_at_epoch_seconds: now_secs,
        max_age_seconds: 300,
    };
    let evidence = TrustedMfaEvidence {
        actor_user_id: human.actor_id.clone(),
        session_id: human.session_id.clone(),
        factor_kind: "webauthn_passkey".into(),
        verified: true,
        issued_at_epoch_seconds: now_secs,
        payment_scope: Some((human.org_id.clone(), PaymentId::from_parts(1, 0, 4))),
        bound_operation: Some("bank.draft.push_unsigned".into()),
        bound_amount_minor: Some(amount.minor),
        bound_account: Some("40702810000000000002".into()),
    };

    let proxy = |egress: Arc<RecordingEgress>| Proxyma {
        egress,
        endpoint: "https://proxyma.example/v1/bank".into(),
        pin: "a".repeat(64),
    };

    // AI actor & missing MFA evidence both fail with 403 and 0 egress requests.
    let zero_egress = Arc::new(RecordingEgress::new(Vec::new()));
    let zero_proxy = proxy(zero_egress.clone());
    for (ctx, ev) in [(&ai, Some(&evidence)), (&human, None)] {
        let connector = Connector {
            proxy: &zero_proxy,
            ctx,
            work: &draft_work,
            evidence: ev,
            now: now_ms,
        };
        let err = connector
            .push_payment_order_draft(&ctx.org_id, &conn_id, &proof, &order)
            .await
            .err()
            .ok_or("expected draft refusal")?;
        assert_eq!(err.status, 403);
        assert_eq!(zero_egress.count(), 0);
    }

    // Unknown provider code fails with 502 and 0 egress requests.
    let unknown_work = Reservation {
        provider: "cbr_openapi".into(),
        operation: Operation::Qr(QrRequest {
            account_id: PaymentId::from_parts(1, 0, 6),
            amount,
            payment_purpose: "Order 1".into(),
            ttl_seconds: 600,
        }),
        ..draft_work.clone()
    };
    let unknown_err = zero_proxy
        .exchange(&human, &unknown_work, now_ms)
        .await
        .err()
        .ok_or("expected unknown provider rejection")?;
    assert_eq!(unknown_err.status, 502);
    assert_eq!(zero_egress.count(), 0);

    // Provider-native wire bytes sent to normalized statement decoder fail with 502.
    let raw_native = serde_json::to_vec(&json!({
        "transactionId": "000101", "documentDate": "2026-12-07",
        "amount": {"minor": "1250050", "currency": "RUB"}
    }))?;
    let raw_proxy = proxy(Arc::new(RecordingEgress::new(raw_native)));
    let day = BusinessDate::parse("2026-12-07")?;
    let period = DateRange::new(day, day)?;
    let raw_err = Connector {
        proxy: &raw_proxy,
        ctx: &human,
        work: &draft_work,
        evidence: None,
        now: now_ms,
    }
    .fetch_statement(&human.org_id, &conn_id, "40702810000000000001", period)
    .await
    .err()
    .ok_or("expected 502 on provider-native bytes")?;
    assert_eq!(raw_err.status, 502);

    // Valid normalized batch decodes cleanly.
    let batch = RawBankStatementBatch {
        account20: "40702810000000000001".into(),
        period,
        entries: vec![tochka::settled_line(
            sample_line(amount)?,
            0,
            Some("SBP00000000000000000000000000001"),
        )?],
    };
    let ok_proxy = proxy(Arc::new(RecordingEgress::new(serde_json::to_vec(&batch)?)));
    let fetched = Connector {
        proxy: &ok_proxy,
        ctx: &human,
        work: &draft_work,
        evidence: None,
        now: now_ms,
    }
    .fetch_statement(&human.org_id, &conn_id, "40702810000000000001", period)
    .await?;
    assert_eq!(fetched, batch);
    Ok(())
}
