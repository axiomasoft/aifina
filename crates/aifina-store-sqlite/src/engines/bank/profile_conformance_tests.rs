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
    EgressRequest, EgressResponse, HumanActorProof, RawBankStatementBatch, RawBankStatementEntry,
    ValidatedPaymentOrder58n, bank::SettledRail,
};
use aifina_treasury::RefreshLease;
use aifina_treasury::sync_worker::{
    BankTransport, Operation, QrRequest, Reply, Reservation, SecretRef, StatementPoll,
};
use serde_json::{Value, json};

use crate::engines::bank::{
    BankDataError, BankProfile, QrRegistration, StatementLine, alfa, modulbank,
    proxyma::{Connector, Proxyma},
    router, sber_gost, tbank, tochka, vtb_cbr_fapi,
};

const ACC: &str = "40702810000000000001";
const SBP_ID: &str = "SBP00000000000000000000000000001";
const QR1: &str = "https://qr.nspk.ru/QR1";

// Independent expected normalized values matching the 6 redacted pack wire fixtures:
// provider|id|minor|C/D|P/H|mutable(0/1)|party_label|purpose
const PROFILE_CASES: [&str; 6] = [
    "tochka|000101|1250050|C|P|0|Tochka|SBP invoice 001",
    "tbank|000202|450000|D|H|1|TBank|Night hold 002",
    "alfa|000303|780000|C|P|0|Alfa|Posted Alfa 003",
    "modulbank|000404|99000|D|H|0|Modul|Hold Modul 004",
    "sber_gost|000505|3300000|C|P|0|Sber|GOST posted 005",
    "vtb_cbr_fapi|000606|512000|C|P|0|VTB|FAPI posted 006",
];

struct RecordingEgress(Mutex<Vec<EgressRequest>>, Vec<u8>);
impl RecordingEgress {
    fn new(body: Vec<u8>) -> Arc<Self> {
        Arc::new(Self(Mutex::new(Vec::new()), body))
    }
    fn count(&self) -> usize {
        self.0.lock().map(|g| g.len()).unwrap_or(usize::MAX)
    }
    fn last_connector(&self) -> Option<String> {
        self.0.lock().ok()?.last().map(|r| r.connector_key.clone())
    }
}
impl EgressPort for RecordingEgress {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        req: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            if let Ok(mut g) = self.0.lock() {
                g.push(req.clone());
            }
            let headers = BTreeMap::new();
            Ok(EgressResponse {
                status_code: 200,
                headers,
                body_bytes: self.1.clone(),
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
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}
fn sample_order(amount: Money) -> Result<ValidatedPaymentOrder58n, Box<dyn std::error::Error>> {
    Ok(ValidatedPaymentOrder58n {
        order_id: PaymentId::from_parts(1, 0, 4).into(),
        document_number: "42".into(),
        document_date: BusinessDate::parse("2026-12-08")?,
        payer_account20: ACC.into(),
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
fn parse_expected(
    day: BusinessDate,
    seq: u64,
    row: &str,
) -> Result<(&str, RawBankStatementEntry), Box<dyn std::error::Error>> {
    use BankStatementEntryStatus::{PendingHold, PostedSettled};
    let p: Vec<&str> = row.split('|').collect();
    let (prov, id, minor, n) = (p[0], p[1], p[2].parse::<i64>()?, seq + 1);
    let sbp = (prov == "tochka").then(|| SBP_ID.to_owned());
    Ok((
        prov,
        RawBankStatementEntry {
            external_entry_id: id.into(),
            provider_tx_id_mutable: p[5] == "1",
            rrn: Some(format!("000000{id}")),
            settled_rail: sbp.as_ref().map(|_| SettledRail::Sbp),
            sbp_trx_id: sbp,
            status: if p[4] == "P" {
                PostedSettled
            } else {
                PendingHold
            },
            booking_date: day,
            amount: Money::new(minor, CurrencyCode::RUB)?,
            is_credit: p[3] == "C",
            counterparty_name: format!("Redacted {} LLC", p[6]),
            counterparty_inn: format!("770{n}00000{n}"),
            purpose: p[7].into(),
            occurrence_seq: seq,
        },
    ))
}

fn assert_status<T>(res: Result<T, ProblemDetails>, code: u16) {
    assert_eq!(res.err().map(|e| e.status), Some(code));
}
fn assert_err<T>(res: Result<T, BankDataError>, err: BankDataError) {
    assert_eq!(res.err(), Some(err));
}
fn mk_conn<'a>(
    proxy: &'a Proxyma,
    ctx: &'a TenantCtx,
    work: &'a Reservation,
    evidence: Option<&'a TrustedMfaEvidence>,
) -> Connector<'a> {
    Connector {
        proxy,
        ctx,
        work,
        evidence,
        now: 1_700_000_000_000,
    }
}
fn mk_res(prov: &str, op: Operation) -> Result<Reservation, Box<dyn std::error::Error>> {
    Ok(Reservation {
        dispatch_fence: 0,
        job: PaymentId::from_parts(1, 0, 4),
        connection: PaymentId::from_parts(1, 0, 5),
        provider: prov.into(),
        credential: SecretRef::try_from("sec_01J00000000000000000000001".to_owned())?,
        lease: RefreshLease {
            expected_generation: 1,
            fencing_token_seq: 1,
        },
        operation: op,
    })
}

#[test]
fn store_router_rails_tbank_window_alfa_and_draft_status_match_plugin()
-> Result<(), Box<dyn std::error::Error>> {
    use BankStatementEntryStatus::{PendingHold, PostedSettled};
    let r = router();
    for (c, p) in [
        ("tochka", BankProfile::Tochka),
        ("tbank", BankProfile::Tbank),
        ("alfa", BankProfile::Alfa),
        ("modulbank", BankProfile::Modulbank),
        ("sber_gost", BankProfile::SberGost),
        ("vtb_cbr_fapi", BankProfile::VtbCbrFapi),
    ] {
        assert_eq!(r.select(c), Some(&p));
    }
    assert_eq!((r.select("cbr_openapi"), r.select("proxyma")), (None, None));

    let amt = Money::new(125_000, CurrencyCode::RUB)?;
    let mut blank = sample_line(amt)?;
    blank.external_entry_id = "  ".into();
    assert_err(
        blank.normalize(PostedSettled, 0),
        BankDataError::MissingReference,
    );
    let neg = sample_line(Money::new(-1, CurrencyCode::RUB)?)?;
    assert_err(
        neg.normalize(PostedSettled, 0),
        BankDataError::InvalidAmount,
    );

    let sbp_id = "AbCd0123456789EfGh0123456789IjKl";
    let sbp = tochka::settled_line(sample_line(amt)?, 0, Some(sbp_id))?;
    assert_eq!(sbp.settled_rail, Some(SettledRail::Sbp));
    assert_eq!(sbp.sbp_trx_id.as_deref(), Some(sbp_id));
    let dr_id = "d82cb021-e22b-4ab2-943a-b0414039561e";
    let dr = tochka::settled_line(sample_line(amt)?, 1, Some(dr_id))?;
    assert_eq!(dr.settled_rail, Some(SettledRail::DigitalRuble));
    assert_eq!(dr.sbp_trx_id, None);
    for n in [31, 33, 35, 37] {
        let r = tochka::settled_line(sample_line(amt)?, 0, Some(&"A".repeat(n)));
        assert_err(r, BankDataError::RailId);
    }
    for bad in [
        "ABCD0000-00000000000000000000000",
        "ABCD0000_00000000000000000000000",
        "g82cb021-e22b-4ab2-943a-b0414039561e",
        "d82cb021e-22b-4ab2-943a-b0414039561e",
        &format!("я{}", "A".repeat(30)),
        "d82cb021-e22b-4ab2-943a-b041403956я",
    ] {
        let r = tochka::settled_line(sample_line(amt)?, 0, Some(bad));
        assert_err(r, BankDataError::RailId);
    }

    let night = "22:00".parse()?.."03:00".parse()?;
    for (t, exp) in [
        ("21:59", false),
        ("22:00", true),
        ("01:15", true),
        ("02:59", true),
        ("03:00", false),
        ("14:00", false),
    ] {
        let e =
            tbank::statement_line(sample_line(amt)?, 0, PendingHold, t.parse()?, night.clone())?;
        assert_eq!(e.provider_tx_id_mutable, exp, "{t}");
    }
    for code in 0..=2u8 {
        assert!(alfa::StatementType::try_from(code).is_ok());
    }
    for code in [3u8, 255] {
        assert_err(
            alfa::StatementType::try_from(code),
            BankDataError::StatementType(code),
        );
    }

    let order = sample_order(amt)?;
    let modul: Value = serde_json::from_slice(&modulbank::draft_payload(&order)?)?;
    let sber: Value = serde_json::from_slice(&sber_gost::draft_payload(&order)?)?;
    assert_eq!(
        (&modul["status"], &sber["status"]),
        (&json!("for-sign"), &json!("CREATED"))
    );
    assert!(sber.get("digestSignatures").is_none());
    let mut wrong = order;
    wrong.order_id = PrefixedUlid::parse("org_01J00000000000000000000001")?;
    assert_err(modulbank::draft_payload(&wrong), BankDataError::PaymentId);

    // PKCE S256 & NSPK QR negative/boundary matrices matching plugin.
    let par = |v: &str| {
        vtb_cbr_fapi::PushedAuthorizationRequest::new("c", "https://c/cb", "s", "st", "n", v)
    };
    let a42 = "a".repeat(42);
    for bad in [a42.clone(), "a".repeat(129)] {
        assert_eq!(par(&bad).err(), Some(BankDataError::CodeVerifier));
    }
    for ch in [' ', '+', '/', '=', '!', 'я'] {
        assert_err(par(&format!("{a42}{ch}")), BankDataError::CodeVerifier);
    }
    for len in [43usize, 128] {
        let v = "a".repeat(len);
        let s = serde_json::to_string(&par(&v)?)?;
        assert!(!s.contains(&v) && !s.contains("code_verifier"));
    }
    let rfc = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    let rfc_par = par(rfc)?;
    let pj = serde_json::to_value(&rfc_par)?;
    assert_eq!(pj["code_challenge_method"], "S256");
    let expected_ch = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
    assert_eq!(pj["code_challenge"], expected_ch);
    assert!(!serde_json::to_string(&rfc_par)?.contains(rfc));

    let rub = Money::new(50_000, CurrencyCode::RUB)?;
    let usd = Money::new(50_000, CurrencyCode::USD)?;
    let now = 1_700_000_000i64;
    let qr_check = |id: &str, url: &str, amount: Money, exp: i64, req: Money| {
        QrRegistration {
            qrc_id: id.into(),
            payload_url: url.into(),
            amount,
            expires_at_epoch_seconds: exp,
        }
        .into_ticket(req, now)
    };
    let ok_url = "https://qr.nspk.ru/QR001?type=02";
    assert!(qr_check("QR001", ok_url, rub, now + 1, rub).is_ok());
    assert!(qr_check("QR1", QR1, rub, i64::MAX / 1000, rub).is_ok());
    let zero = Money::new(0, CurrencyCode::RUB)?;
    for (a, req) in [
        (Money::new(49_999, CurrencyCode::RUB)?, rub),
        (usd, rub),
        (zero, zero),
    ] {
        let r = qr_check("QR1", QR1, a, now + 10, req);
        assert_err(r, BankDataError::InvalidAmount);
    }
    for exp in [now, now - 1, (i64::MAX / 1000) + 1] {
        assert_err(qr_check("QR1", QR1, rub, exp, rub), BankDataError::QrTicket);
    }
    for (id, url) in [
        ("", "https://qr.nspk.ru/"),
        ("   ", "https://qr.nspk.ru/   "),
        (" QR1 ", "https://qr.nspk.ru/ QR1 "),
        ("QR1", "http://qr.nspk.ru/QR1"),
        ("QR1", "https://evil.example/QR1"),
        ("QR1", "https://qr.nspk.ru/OTHER"),
        ("QR1", "https://qr.nspk.ru/QR1/extra"),
    ] {
        let r = qr_check(id, url, rub, now + 10, rub);
        assert_err(r, BankDataError::QrTicket);
    }
    Ok(())
}

#[tokio::test]
async fn active_proxyma_transport_enforces_normalized_contract_and_zero_egress_refusal()
-> Result<(), Box<dyn std::error::Error>> {
    let (now_secs, now_ms) = (1_700_000_000i64, 1_700_000_000_000i64);
    let amount = Money::new(50_000, CurrencyCode::RUB)?;
    let conn_id = BankConnectionId(PaymentId::from_parts(1, 0, 5).into());
    let order = sample_order(amount)?;
    let draft_work = mk_res(
        "sber_gost",
        Operation::Draft {
            order: Box::new(order.clone()),
            form_jcs: String::from_utf8(sber_gost::draft_payload(&order)?)?,
        },
    )?;
    let (human, ai) = (
        sample_tenant(ActorKind::Human),
        sample_tenant(ActorKind::Ai),
    );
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
    let zero_egress = RecordingEgress::new(Vec::new());
    let zero_proxy = proxy(zero_egress.clone());
    for (ctx, ev) in [(&ai, Some(&evidence)), (&human, None)] {
        let c = mk_conn(&zero_proxy, ctx, &draft_work, ev);
        assert_status(
            c.push_payment_order_draft(&ctx.org_id, &conn_id, &proof, &order)
                .await,
            403,
        );
        assert_eq!(zero_egress.count(), 0);
    }

    let unknown_work = mk_res(
        "cbr_openapi",
        Operation::Qr(QrRequest {
            account_id: PaymentId::from_parts(1, 0, 6),
            amount,
            payment_purpose: "Order 1".into(),
            ttl_seconds: 600,
        }),
    )?;
    assert_status(
        zero_proxy.exchange(&human, &unknown_work, now_ms).await,
        502,
    );
    assert_eq!(zero_egress.count(), 0);

    let raw_proxy = proxy(RecordingEgress::new(serde_json::to_vec(&json!({
        "transactionId": "000101", "documentDate": "2026-12-07", "amount": {"minor": "1250050", "currency": "RUB"}
    }))?));
    let day = BusinessDate::parse("2026-12-07")?;
    let period = DateRange::new(day, day)?;
    let r = mk_conn(&raw_proxy, &human, &draft_work, None)
        .fetch_statement(&human.org_id, &conn_id, ACC, period)
        .await;
    assert_status(r, 502);

    // All 6 profiles round-trip through both active transport entry points with matching provider
    // reservations and independent expected values matching the pack wire fixtures.
    let poll = Operation::Poll(StatementPoll {
        account20: ACC.into(),
        period,
    });
    for (idx, row) in PROFILE_CASES.iter().enumerate() {
        let (prov, expected) = parse_expected(day, idx as u64, row)?;
        let batch = RawBankStatementBatch {
            account20: ACC.into(),
            period,
            entries: vec![expected.clone()],
        };
        let work = mk_res(prov, poll.clone())?;
        let egress = RecordingEgress::new(serde_json::to_vec(&batch)?);
        let ok_proxy = proxy(egress.clone());
        let fetched = mk_conn(&ok_proxy, &human, &work, None)
            .fetch_statement(&human.org_id, &conn_id, ACC, period)
            .await?;
        assert_eq!(fetched.entries, vec![expected.clone()], "{prov} connector");
        assert_eq!(egress.last_connector().as_deref(), Some(prov));
        let Reply::Statement(exchanged) = ok_proxy.exchange(&human, &work, now_ms).await? else {
            return Err("expected Reply::Statement".into());
        };
        assert_eq!(exchanged.entries, vec![expected], "{prov} exchange");
        assert_eq!(egress.count(), 2);
    }

    // Malformed Tochka settlement references rejected by BOTH active transport entry points.
    let tochka_poll = mk_res("tochka", poll)?;
    let tochka_stmt = mk_res("tochka", Operation::Statement("evt-bad-rail".into()))?;
    for (bad_rail, bad_sbp) in [
        (Some(SettledRail::Sbp), Some("A".repeat(31))),
        (Some(SettledRail::Sbp), None),
        (Some(SettledRail::DigitalRuble), Some("A".repeat(32))),
        (None, Some("A".repeat(31))),
    ] {
        let mut entry =
            sample_line(amount)?.normalize(BankStatementEntryStatus::PostedSettled, 0)?;
        entry.settled_rail = bad_rail;
        entry.sbp_trx_id = bad_sbp;
        let bad_batch = RawBankStatementBatch {
            account20: ACC.into(),
            period,
            entries: vec![entry],
        };
        let bad_proxy = proxy(RecordingEgress::new(serde_json::to_vec(&bad_batch)?));
        let r = mk_conn(&bad_proxy, &human, &tochka_poll, None)
            .fetch_statement(&human.org_id, &conn_id, ACC, period)
            .await;
        assert_status(r, 502);
        for w in [&tochka_poll, &tochka_stmt] {
            assert_status(bad_proxy.exchange(&human, w, now_ms).await, 502);
        }
    }
    Ok(())
}
