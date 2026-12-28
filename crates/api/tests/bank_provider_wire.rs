//! Provider-specific decoders are a different boundary from the normalized worker gateway.
#![forbid(unsafe_code)]
use aifina_pack_ru_transport_bank::{
    PushedAuthorizationRequest, WireDecodeError, alfa, modulbank, sber_gost, tbank, tochka,
    vtb_cbr_fapi,
};
use erp_sdk_banking::StatementEntryStatus::{PendingHold, PostedSettled};
use aifina_core::{CurrencyCode, Money, canonicalize_jcs_bytes as wire};
use serde_json::json;
use aifina_store_sqlite::engines::bank;
type Check = Result<(), Box<dyn std::error::Error>>;

#[test]
fn settlement_rails_night_window_and_balance_only_records() -> Check {
    let amount = json!({"minor":"1250050","currency":"RUB"});
    for (reference, rail, immutable) in [
        (
            "0123456789ABCDEF0123456789ABCDEF",
            "sbp",
            Some("0123456789ABCDEF0123456789ABCDEF"),
        ),
        (
            "d82cb021-e22b-4ab2-943a-b0414039561e",
            "digital_ruble",
            None,
        ),
    ] {
        let row = tochka::decode_wire_transaction(
            &wire(
                &json!({"transactionId":"0007","documentDate":"2026-12-07","amount":amount,
            "creditDebitIndicator":"Credit","status":"Booked","counterpartyName":"Shop","counterpartyInn":"7700000000",
            "description":"Invoice","trxId":reference}),
            )?,
            1,
        )?;
        assert_eq!(
            (row.rail_code.as_deref(), row.rail_reference.as_deref()),
            (Some(rail), immutable)
        );
        assert_eq!(row.amount, Money::new(1250050, CurrencyCode::RUB)?);
    }
    for (time, mutable) in [
        ("21:59:59", false),
        ("22:00:00", true),
        ("01:15", true),
        ("02:59:59", true),
        ("03:00", false),
        ("14:00", false),
    ] {
        for (status, expected) in [
            ("Authorization", PendingHold),
            ("Transaction", PostedSettled),
        ] {
            let row = tbank::decode_wire_operation(
                &wire(&json!({"operationId":"0008","operationStatus":status,
                "operationDate":"2026-12-07","operationAmount":amount,"typeOfOperation":"Debit","counterpartyName":"Shop",
                "counterpartyInn":"7700000000","paymentPurpose":"Invoice","moscowTime":time}))?,
                2,
            )?;
            assert_eq!(
                (
                    row.external_entry_id.as_str(),
                    row.provider_tx_id_mutable,
                    row.status,
                    row.is_credit
                ),
                ("0008", mutable, expected, false)
            );
        }
    }
    for (code, expected) in [(0, Some(PostedSettled)), (1, Some(PendingHold)), (2, None)] {
        let row = alfa::decode_wire_record(
            &wire(
                &json!({"uuid":"0009","statementType":code,"transactionDate":"2026-12-07",
            "amountRub":amount,"direction":"CREDIT","contragentName":"Shop","contragentInn":"7700000000","paymentPurpose":"Invoice"}),
            )?,
            3,
        )?;
        assert_eq!(row.map(|r| r.status), expected);
    }
    Ok(())
}

#[test]
fn unsigned_draft_status_and_request_identifiers() -> Check {
    let amount = Money::new(1250050, CurrencyCode::RUB)?;
    let row = modulbank::decode_wire_operation(
        &wire(
            &json!({"absId":"0010","status":"SendToBank","executedDate":"2026-12-07",
        "amount":amount,"direction":"Debit","contragentName":"Shop","contragentInn":"7700000000","paymentPurpose":"Invoice"}),
        )?,
        4,
    )?;
    assert_eq!(
        (row.external_entry_id.as_str(), row.status, row.is_credit),
        ("0010", PendingHold, false)
    );
    let decode = |uid: &str| {
        sber_gost::decode_wire_transaction(&wire(&json!({"rqUid":uid,"operationId":"0011","documentDate":"2026-12-07",
        "amount":amount,"direction":"CREDIT","operationStatus":"POSTED","correspondentName":"Shop","correspondentInn":"7700000000",
        "purposeText":"Invoice"})).expect("fixture"),5)
    };
    assert_eq!(
        decode("0123456789abcdefABCDEF0123456789")?.status,
        PostedSettled
    );
    for uid in [
        "",
        "0123456789abcdefABCDEF012345678Z",
        "0123456789abcdefABCDEF012345678",
    ] {
        assert_eq!(decode(uid).err(), Some(WireDecodeError::InvalidRequestId));
    }
    let order = aifina_ports::ValidatedPaymentOrder58n {
        order_id: "pay_01J00000000000000000000054".parse()?,
        document_number: "17".into(),
        document_date: "2026-12-07".parse()?,
        payer_account20: "40702810000000000001".into(),
        payee_account20: "40702810000000000002".into(),
        payee_bik9: "044525225".into(),
        payee_inn: "7700000000".into(),
        payee_name: "Shop".into(),
        amount,
        vat_code: "VAT_20".into(),
        purpose: "Invoice".into(),
        priority_58n: 5,
    };
    for (provider, status) in [
        ("modulbank", "for-sign"),
        ("sber_gost", "CREATED"),
        ("tbank", "CREATED"),
    ] {
        let payload = bank::router()
            .select(provider)
            .ok_or("provider")?
            .draft_payload(&order)?;
        let value: serde_json::Value = serde_json::from_slice(&payload)?;
        assert_eq!(value["status"], status);
        assert!(value.get("digestSignatures").is_none());
        assert_eq!(value["amount"], json!({"minor":"1250050","currency":"RUB"}));
    }
    Ok(())
}

#[test]
fn fapi_interaction_and_par_bind_the_rfc7636_challenge() -> Check {
    let decode = |id: &str| {
        vtb_cbr_fapi::decode_wire_transaction(&wire(&json!({"fapiInteractionId":id,"entryReference":"0012",
        "bookingDate":"2026-12-07","amount":{"minor":"215","currency":"USD"},"creditDebitIndicator":"CRDT","status":"BOOK",
        "partyName":"Shop","partyTaxId":"7700000000","remittanceInfo":"Invoice"})).expect("fixture"),6)
    };
    assert_eq!(decode(" ").err(), Some(WireDecodeError::InvalidRequestId));
    let row = decode("fapi-17")?;
    assert_eq!(
        (row.external_entry_id.as_str(), row.amount.minor, row.status),
        ("0012", 215, PostedSettled)
    );
    let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    let expected=br#"{"client_id":"test","code_challenge":"E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM","code_challenge_method":"S256","nonce":"n","redirect_uri":"https://bank.test/cb","response_type":"code","scope":"accounts","state":"s"}"#;
    let pack = PushedAuthorizationRequest::new(
        "test",
        "https://bank.test/cb",
        "accounts",
        "s",
        "n",
        verifier,
    )?;
    let active = bank::vtb_cbr_fapi::PushedAuthorizationRequest::new(
        "test",
        "https://bank.test/cb",
        "accounts",
        "s",
        "n",
        verifier,
    )?;
    assert_eq!(wire(&pack)?, expected);
    assert_eq!(wire(&active)?, expected);
    for size in [42, 129] {
        assert_eq!(
            bank::vtb_cbr_fapi::PushedAuthorizationRequest::new(
                "test",
                "https://bank.test/cb",
                "accounts",
                "s",
                "n",
                &"a".repeat(size)
            )
            .err(),
            Some(bank::BankDataError::CodeVerifier)
        );
    }
    Ok(())
}
