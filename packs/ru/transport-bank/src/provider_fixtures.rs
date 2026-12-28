//! Redacted provider wire fixtures, cross-profile rejection, and Proxyma conformance tests.

use erp_sdk_banking::{
    BankAccountRef, BankDataError, BankProviderPlugin, BankProviderRegistry, BankTransportCtx,
    DraftStatus, NormalizedStatementBatch, NormalizedStatementEntry, StatementEntryStatus,
    UnsignedPaymentDraft, ValidatedPaymentDraft,
};
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DateRange, Money, OrgId,
    PartyId, PaymentId, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_ports::BankConnectionId;

use crate::tests::RecordingEgress;
use crate::{
    ProxymaConfig, ProxymaPlugin, RuBankProfile, WireDecodeError, alfa, modulbank,
    register_ru_bank_plugins, ru_bank_router, sber_gost, tbank, tochka, vtb_cbr_fapi,
};

const SBP_ID: &str = "SBP00000000000000000000000000001";

// Independent expected normalized values for the 6 redacted provider wire fixtures:
// provider|id|minor|C/D|P/H|mutable(0/1)|party_label|purpose
const WIRE_EXPECT: [&str; 6] = [
    "tochka|000101|1250050|C|P|0|Tochka|SBP invoice 001",
    "tbank|000202|450000|D|H|1|TBank|Night hold 002",
    "alfa|000303|780000|C|P|0|Alfa|Posted Alfa 003",
    "modulbank|000404|99000|D|H|0|Modul|Hold Modul 004",
    "sber_gost|000505|3300000|C|P|0|Sber|GOST posted 005",
    "vtb_cbr_fapi|000606|512000|C|P|0|VTB|FAPI posted 006",
];

const REDACTED_WIRE: [&[u8]; 6] = [
    br#"{"transactionId":"000101","documentDate":"2026-12-07","amount":{"minor":"1250050","currency":"RUB"},"creditDebitIndicator":"Credit","status":"Booked","counterpartyName":"Redacted Tochka LLC","counterpartyInn":"7701000001","description":"SBP invoice 001","trxId":"SBP00000000000000000000000000001","rrn":"000000000101"}"#,
    br#"{"operationId":"000202","operationStatus":"Authorization","operationDate":"2026-12-07","operationAmount":{"minor":"450000","currency":"RUB"},"typeOfOperation":"Debit","counterpartyName":"Redacted TBank LLC","counterpartyInn":"7702000002","paymentPurpose":"Night hold 002","rrn":"000000000202","moscowTime":"01:15:00"}"#,
    br#"{"uuid":"000303","statementType":0,"transactionDate":"2026-12-07","amountRub":{"minor":"780000","currency":"RUB"},"direction":"CREDIT","contragentName":"Redacted Alfa LLC","contragentInn":"7703000003","paymentPurpose":"Posted Alfa 003","rrn":"000000000303"}"#,
    br#"{"absId":"000404","status":"SendToBank","executedDate":"2026-12-07","amount":{"minor":"99000","currency":"RUB"},"direction":"Debit","contragentName":"Redacted Modul LLC","contragentInn":"7704000004","paymentPurpose":"Hold Modul 004","rrn":"000000000404"}"#,
    br#"{"rqUid":"0123456789abcdefABCDEF0123456789","operationId":"000505","documentDate":"2026-12-07","amount":{"minor":"3300000","currency":"RUB"},"direction":"CREDIT","operationStatus":"POSTED","correspondentName":"Redacted Sber LLC","correspondentInn":"7705000005","purposeText":"GOST posted 005","rrn":"000000000505"}"#,
    br#"{"fapiInteractionId":"fapi-corr-006","entryReference":"000606","bookingDate":"2026-12-07","amount":{"minor":"512000","currency":"RUB"},"creditDebitIndicator":"CRDT","status":"BOOK","partyName":"Redacted VTB LLC","partyTaxId":"7706000006","remittanceInfo":"FAPI posted 006","rrn":"000000000606"}"#,
];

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
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}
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

fn parse_expected(
    day: BusinessDate,
    seq: u64,
    row: &str,
) -> Result<(&str, NormalizedStatementEntry), Box<dyn std::error::Error>> {
    use StatementEntryStatus::{PendingHold, PostedSettled};
    let p: Vec<&str> = row.split('|').collect();
    let (prov, id, minor, n) = (p[0], p[1], p[2].parse::<i64>()?, seq + 1);
    let sbp = (prov == "tochka").then(|| SBP_ID.to_owned());
    Ok((
        prov,
        NormalizedStatementEntry {
            external_entry_id: id.into(),
            provider_tx_id_mutable: p[5] == "1",
            rail_code: sbp.as_ref().map(|_| "sbp".to_owned()),
            rail_reference: sbp,
            rrn: Some(format!("000000{id}")),
            status: if p[4] == "P" {
                PostedSettled
            } else {
                PendingHold
            },
            booking_date: day,
            amount: Money::new(minor, CurrencyCode::RUB)?,
            is_credit: p[3] == "C",
            counterparty_name: format!("Redacted {} LLC", p[6]),
            counterparty_tax_id: Some(format!("770{n}00000{n}")),
            counterparty_account: None,
            purpose: p[7].into(),
            occurrence_seq: seq,
            country_ext_jcs: None,
        },
    ))
}

fn assert_status<T>(res: Result<T, ProblemDetails>, code: u16) {
    assert_eq!(res.err().map(|e| e.status), Some(code));
}

fn mk_tctx<'a>(tenant: &'a TenantCtx, egress: &'a RecordingEgress) -> BankTransportCtx<'a> {
    BankTransportCtx {
        tenant,
        egress,
        now_ms: 1_700_000_000_000,
        mfa_evidence: None,
        secret_ref: "sec_01J00000000000000000000001",
        idempotency_key: "stmt-idem",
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

    for (idx, (row, raw)) in WIRE_EXPECT.iter().zip(REDACTED_WIRE).enumerate() {
        let (provider, expected) = parse_expected(day, idx as u64, row)?;
        let decoded = decode_by_profile(provider, raw, idx as u64)?;
        assert_eq!(decoded, expected, "{provider} decoded mismatch");
        for other_row in WIRE_EXPECT {
            let other = other_row.split('|').next().unwrap_or_default();
            if other != provider {
                assert_eq!(
                    decode_by_profile(other, raw, 0),
                    Err(WireDecodeError::MalformedPayload)
                );
            }
        }
        let batch = NormalizedStatementBatch {
            account: account.clone(),
            period,
            entries: vec![expected.clone()],
        };
        let egress = RecordingEgress::new(serde_json::to_vec(&batch)?);
        let tctx = mk_tctx(&tenant, &egress);
        let plugin = registry.get(provider).ok_or("missing plugin")?;
        let fetched = plugin
            .fetch_statement(&tctx, &conn_id, &account, period)
            .await?;
        assert_eq!(fetched.entries, vec![decoded]);
        assert_eq!(fetched.entries[0], expected);
        assert_eq!(egress.count(), 1);

        let raw_egress = RecordingEgress::new(raw.to_vec());
        let raw_ctx = mk_tctx(&tenant, &raw_egress);
        let r = plugin
            .fetch_statement(&raw_ctx, &conn_id, &account, period)
            .await;
        assert_status(r, 502);
        if provider == "tochka" {
            let mut bad = expected;
            bad.rail_reference = Some("SBP_SHORT_31_CHARS_000000000000".into());
            let bad_batch = NormalizedStatementBatch {
                account: account.clone(),
                period,
                entries: vec![bad],
            };
            let bad_egress = RecordingEgress::new(serde_json::to_vec(&bad_batch)?);
            let bad_ctx = mk_tctx(&tenant, &bad_egress);
            let r = plugin
                .fetch_statement(&bad_ctx, &conn_id, &account, period)
                .await;
            assert_status(r, 502);
        }
    }
    assert_eq!(
        ru_bank_router().select("vtb_cbr_fapi"),
        Some(&RuBankProfile::VtbCbrFapi)
    );
    assert_eq!(ru_bank_router().select("cbr_openapi"), None);
    let proxyma = ProxymaPlugin::new(proxyma_cfg());
    assert_eq!(
        (proxyma.provider_code(), proxyma.draft_status()),
        ("proxyma", DraftStatus::ForSign)
    );
    Ok(())
}

#[test]
fn missing_ids_and_unknown_statuses_rejected_across_all_six_profiles() {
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
        assert_eq!(decode_by_profile(provider, raw, 0), Err(expected));
    }
}
