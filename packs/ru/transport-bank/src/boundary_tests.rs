//! Boundary matrices for Tochka rails, T-Bank nightly window, Alfa types, Modulbank, Sber, PKCE, and NSPK QR.

use erp_sdk_banking::{BankDataError, StatementEntryStatus, compute_pkce_s256_challenge};
use aifina_core::{BusinessDate, CurrencyCode, Money};
use serde_json::{Value, json};

use crate::tests::sample_line;
use crate::{
    NspkQrRegistration, PushedAuthorizationRequest, WireDecodeError, alfa, modulbank,
    provider_fixtures::sample_draft, sber_gost, tbank, tochka,
};

fn line(amount: Money) -> Result<crate::RuStatementLine, Box<dyn std::error::Error>> {
    Ok(sample_line(BusinessDate::parse("2026-12-07")?, amount))
}

#[test]
fn tochka_tbank_alfa_modulbank_and_sber_boundary_matrices() -> Result<(), Box<dyn std::error::Error>>
{
    use StatementEntryStatus::{PendingHold, PostedSettled};
    let amount = Money::new(125_000, CurrencyCode::RUB)?;

    let sbp_id = "AbCd0123456789EfGh0123456789IjKl";
    let sbp = tochka::settled_line(line(amount)?, 0, Some(sbp_id))?;
    assert_eq!(
        (sbp.rail_code.as_deref(), sbp.rail_reference.as_deref()),
        (Some("sbp"), Some(sbp_id))
    );
    let dr = tochka::settled_line(
        line(amount)?,
        1,
        Some("d82cb021-e22b-4ab2-943a-b0414039561e"),
    )?;
    assert_eq!(
        (dr.rail_code.as_deref(), dr.rail_reference),
        (Some("digital_ruble"), None)
    );
    for n in [31, 33, 35, 37] {
        let bad = "A".repeat(n);
        assert_eq!(
            tochka::settled_line(line(amount)?, 0, Some(&bad)),
            Err(BankDataError::RailId)
        );
    }
    for bad in [
        "ABCD0000-00000000000000000000000",
        "ABCD0000_00000000000000000000000",
        "g82cb021-e22b-4ab2-943a-b0414039561e",
        "d82cb021e-22b-4ab2-943a-b0414039561e",
        &format!("я{}", "A".repeat(30)),
        "d82cb021-e22b-4ab2-943a-b041403956я",
    ] {
        let res = tochka::settled_line(line(amount)?, 0, Some(bad));
        assert_eq!(res, Err(BankDataError::RailId));
    }

    let window = tbank::moscow_night_window();
    for (t, exp) in [
        ("21:59", false),
        ("22:00", true),
        ("01:15", true),
        ("02:59", true),
        ("03:00", false),
        ("14:00", false),
    ] {
        let e = tbank::statement_line(line(amount)?, 0, PendingHold, t.parse()?, window.clone())?;
        assert_eq!(e.provider_tx_id_mutable, exp, "{t}");
    }
    let tx = tbank::decode_wire_operation(
        br#"{"operationId":"0009","operationStatus":"Transaction","operationDate":"2026-12-07","operationAmount":{"minor":"100","currency":"RUB"},"typeOfOperation":"Credit","counterpartyName":"A","counterpartyInn":"7700000000","paymentPurpose":"P","rrn":null,"moscowTime":"14:00:00"}"#,
        0,
    )?;
    assert_eq!(
        (tx.status, tx.provider_tx_id_mutable),
        (PostedSettled, false)
    );

    for (code, exp) in [
        (0u8, Some(PostedSettled)),
        (1, Some(PendingHold)),
        (2, None),
    ] {
        let body = serde_json::to_vec(
            &json!({"uuid":"0001","statementType":code,"transactionDate":"2026-12-07","amountRub":{"minor":"500","currency":"RUB"},"direction":"CREDIT","contragentName":"A","contragentInn":"7700000000","paymentPurpose":"P","rrn":null}),
        )?;
        assert_eq!(alfa::decode_wire_record(&body, 0)?.map(|e| e.status), exp);
    }
    assert_eq!(
        alfa::StatementType::try_from(3),
        Err(BankDataError::StatementType(3))
    );
    for (s, exp) in [
        ("SendToBank", Some(PendingHold)),
        ("Executed", Some(PostedSettled)),
        ("Received", Some(PostedSettled)),
        ("PayReceived", Some(PostedSettled)),
        ("Signed", None),
    ] {
        assert_eq!(modulbank::parse_operation_status(s), exp);
    }
    assert!(sber_gost::is_valid_rquid(
        "0123456789abcdefABCDEF0123456789"
    ));
    for bad_rq in ["", &"a".repeat(31), &"a".repeat(33), &"g".repeat(32)] {
        let body = serde_json::to_vec(
            &json!({"rqUid":bad_rq,"operationId":"0005","documentDate":"2026-12-07","amount":{"minor":"500","currency":"RUB"},"direction":"CREDIT","operationStatus":"POSTED","correspondentName":"A","correspondentInn":"7700000000","purposeText":"P","rrn":null}),
        )?;
        let r = sber_gost::decode_wire_transaction(&body, 0);
        assert_eq!(r, Err(WireDecodeError::InvalidRequestId));
    }
    let sber: Value = serde_json::from_slice(&sber_gost::draft_payload(&sample_draft(amount)?)?)?;
    assert_eq!(sber["status"], "CREATED");
    assert!(sber.get("digestSignatures").is_none());
    Ok(())
}

#[test]
fn pkce_s256_and_nspk_qr_negative_and_boundary_matrices() -> Result<(), Box<dyn std::error::Error>>
{
    let par = |v: &str| PushedAuthorizationRequest::new("c", "https://c/cb", "s", "st", "n", v);
    let a42 = "a".repeat(42);
    for bad in [a42.clone(), "a".repeat(129)] {
        assert_eq!(par(&bad), Err(BankDataError::CodeVerifier));
    }
    for ch in [' ', '+', '/', '=', '!', 'я'] {
        assert_eq!(par(&format!("{a42}{ch}")), Err(BankDataError::CodeVerifier));
    }
    for len in [43usize, 128] {
        let v = "a".repeat(len);
        let s = serde_json::to_string(&par(&v)?)?;
        assert!(!s.contains(&v) && !s.contains("code_verifier"));
    }
    let rfc = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    let sdk = compute_pkce_s256_challenge(rfc)?;
    let rfc_par = par(rfc)?;
    let pj = serde_json::to_value(&rfc_par)?;
    assert_eq!(pj["code_challenge_method"], sdk.code_challenge_method);
    assert_eq!(pj["code_challenge"], sdk.code_challenge);
    assert!(!serde_json::to_string(&rfc_par)?.contains(rfc));

    let (rub, usd, now) = (
        Money::new(50_000, CurrencyCode::RUB)?,
        Money::new(50_000, CurrencyCode::USD)?,
        1_700_000_000i64,
    );
    let qr_check = |id: &str, url: &str, amount: Money, exp: i64, req: Money| {
        NspkQrRegistration {
            qrc_id: id.into(),
            payload_url: url.into(),
            amount,
            expires_at_epoch_seconds: exp,
        }
        .into_ticket(req, now)
    };
    let (ok_url, qr1) = ("https://qr.nspk.ru/QR001?type=02", "https://qr.nspk.ru/QR1");
    assert!(qr_check("QR001", ok_url, rub, now + 1, rub).is_ok());
    assert!(qr_check("QR1", qr1, rub, i64::MAX / 1000, rub).is_ok());
    let zero = Money::new(0, CurrencyCode::RUB)?;
    for (amt, req) in [
        (Money::new(49_999, CurrencyCode::RUB)?, rub),
        (usd, rub),
        (zero, zero),
    ] {
        let res = qr_check("QR1", qr1, amt, now + 10, req);
        assert_eq!(res, Err(BankDataError::InvalidAmount));
    }
    for exp in [now, now - 1, (i64::MAX / 1000) + 1] {
        assert_eq!(
            qr_check("QR1", qr1, rub, exp, rub),
            Err(BankDataError::QrTicket)
        );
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
        let res = qr_check(id, url, rub, now + 10, rub);
        assert_eq!(res, Err(BankDataError::QrTicket));
    }
    Ok(())
}
