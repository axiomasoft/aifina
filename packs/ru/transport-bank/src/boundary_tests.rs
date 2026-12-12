//! Boundary matrices for Tochka rails, T-Bank nightly window, Alfa types, Modulbank, Sber, PKCE, and NSPK QR.

use aifina_core::{BusinessDate, CurrencyCode, Money};
use axioma_banking::{BankDataError, StatementEntryStatus, compute_pkce_s256_challenge};
use serde_json::{Value, json};

use crate::{
    NspkQrRegistration, PushedAuthorizationRequest, RuStatementLine, WireDecodeError, alfa,
    modulbank, provider_fixtures::sample_draft, sber_gost, tbank, tochka,
};

fn sample_line(amount: Money) -> Result<RuStatementLine, Box<dyn std::error::Error>> {
    Ok(RuStatementLine {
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

#[test]
fn tochka_tbank_alfa_modulbank_and_sber_boundary_matrices() -> Result<(), Box<dyn std::error::Error>>
{
    let amount = Money::new(125_000, CurrencyCode::RUB)?;

    // Tochka 32-char SBP & 36-char UUID vs 31/33/35/37, punctuation, and Unicode.
    let sbp = tochka::settled_line(
        sample_line(amount)?,
        0,
        Some("AbCd0123456789EfGh0123456789IjKl"),
    )?;
    assert_eq!(sbp.rail_code.as_deref(), Some("sbp"));
    assert_eq!(
        sbp.rail_reference.as_deref(),
        Some("AbCd0123456789EfGh0123456789IjKl")
    );
    let dr = tochka::settled_line(
        sample_line(amount)?,
        1,
        Some("d82cb021-e22b-4ab2-943a-b0414039561e"),
    )?;
    assert_eq!(dr.rail_code.as_deref(), Some("digital_ruble"));
    assert_eq!(dr.rail_reference, None);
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

    // T-Bank Authorization vs Transaction and Moscow [22:00, 03:00) boundaries.
    let window = tbank::moscow_night_window();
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
            StatementEntryStatus::PendingHold,
            time_str.parse()?,
            window.clone(),
        )?;
        assert_eq!(entry.provider_tx_id_mutable, expected_mutable, "{time_str}");
    }
    let tx_entry = tbank::decode_wire_operation(
        br#"{"operationId":"0009","operationStatus":"Transaction","operationDate":"2026-12-07","operationAmount":{"minor":"100","currency":"RUB"},"typeOfOperation":"Credit","counterpartyName":"A","counterpartyInn":"7700000000","paymentPurpose":"P","rrn":null,"moscowTime":"14:00:00"}"#,
        0,
    )?;
    assert_eq!(tx_entry.status, StatementEntryStatus::PostedSettled);
    assert!(!tx_entry.provider_tx_id_mutable);

    // Alfa 0 posted, 1 hold, 2 balance-only, 3 rejected.
    for (code, expected) in [
        (0u8, Some(StatementEntryStatus::PostedSettled)),
        (1, Some(StatementEntryStatus::PendingHold)),
        (2, None),
    ] {
        let body = serde_json::to_vec(&json!({
            "uuid":"0001","statementType":code,"transactionDate":"2026-12-07",
            "amountRub":{"minor":"500","currency":"RUB"},"direction":"CREDIT",
            "contragentName":"A","contragentInn":"7700000000","paymentPurpose":"P","rrn":null
        }))?;
        assert_eq!(
            alfa::decode_wire_record(&body, 0)?.map(|e| e.status),
            expected
        );
    }
    assert_eq!(
        alfa::StatementType::try_from(3),
        Err(BankDataError::StatementType(3))
    );

    // Modulbank SendToBank hold vs Executed/Received/PayReceived posted + unknown rejected.
    for (status, expected) in [
        ("SendToBank", Some(StatementEntryStatus::PendingHold)),
        ("Executed", Some(StatementEntryStatus::PostedSettled)),
        ("Received", Some(StatementEntryStatus::PostedSettled)),
        ("PayReceived", Some(StatementEntryStatus::PostedSettled)),
        ("Signed", None),
    ] {
        assert_eq!(modulbank::parse_operation_status(status), expected);
    }

    // Sber 32-hex RqUID validation and unsigned CREATED output (no digestSignatures).
    assert!(sber_gost::is_valid_rquid(
        "0123456789abcdefABCDEF0123456789"
    ));
    for bad_rquid in ["", &"a".repeat(31), &"a".repeat(33), &"g".repeat(32)] {
        let body = serde_json::to_vec(&json!({
            "rqUid":bad_rquid,"operationId":"0005","documentDate":"2026-12-07",
            "amount":{"minor":"500","currency":"RUB"},"direction":"CREDIT",
            "operationStatus":"POSTED","correspondentName":"A","correspondentInn":"7700000000",
            "purposeText":"P","rrn":null
        }))?;
        assert_eq!(
            sber_gost::decode_wire_transaction(&body, 0),
            Err(WireDecodeError::InvalidRequestId)
        );
    }
    let sber_wire: Value =
        serde_json::from_slice(&sber_gost::draft_payload(&sample_draft(amount)?)?)?;
    assert_eq!(sber_wire["status"], "CREATED");
    assert!(sber_wire.get("digestSignatures").is_none());
    Ok(())
}

#[test]
fn pkce_s256_and_nspk_qr_negative_and_boundary_matrices() -> Result<(), Box<dyn std::error::Error>>
{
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
            PushedAuthorizationRequest::new("c", "https://c/cb", "s", "st", "n", &bad),
            Err(BankDataError::CodeVerifier)
        );
    }
    for len in [43usize, 128] {
        let v = "a".repeat(len);
        let par = PushedAuthorizationRequest::new("c", "https://c/cb", "s", "st", "n", &v)?;
        let serialized = serde_json::to_string(&par)?;
        assert!(!serialized.contains(&v) && !serialized.contains("code_verifier"));
    }
    let rfc_verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    let sdk = compute_pkce_s256_challenge(rfc_verifier)?;
    let par = PushedAuthorizationRequest::new("c", "https://c/cb", "s", "st", "n", rfc_verifier)?;
    let par_json = serde_json::to_value(&par)?;
    assert_eq!(par_json["code_challenge_method"], sdk.code_challenge_method);
    assert_eq!(par_json["code_challenge"], sdk.code_challenge);
    assert!(!serde_json::to_string(&par)?.contains(rfc_verifier));

    let rub = Money::new(50_000, CurrencyCode::RUB)?;
    let usd = Money::new(50_000, CurrencyCode::USD)?;
    let now = 1_700_000_000i64;
    let qr = |id: &str, url: &str, amount: Money, exp: i64| NspkQrRegistration {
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
    for (amt, req) in [
        (Money::new(49_999, CurrencyCode::RUB)?, rub),
        (usd, rub),
        (
            Money::new(0, CurrencyCode::RUB)?,
            Money::new(0, CurrencyCode::RUB)?,
        ),
    ] {
        assert_eq!(
            qr("QR1", "https://qr.nspk.ru/QR1", amt, now + 10).into_ticket(req, now),
            Err(BankDataError::InvalidAmount)
        );
    }
    for (id, url, exp) in [
        ("QR1", "https://qr.nspk.ru/QR1", now),
        ("QR1", "https://qr.nspk.ru/QR1", now - 1),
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
