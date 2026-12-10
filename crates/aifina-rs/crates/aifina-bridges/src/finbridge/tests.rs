use std::{collections::BTreeMap, sync::LazyLock};

use aifina_core::{LexicalJsonError, OrgId, canonicalize_jcs_bytes, jcs_sha256_hex};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};

use super::*;

// Frozen using billium-rust@a94f00545979, FactProjector::project and
// ProjectedFact::signature with the accounting_facts.rs "billing" fixture key.
// Each record is the header, economic_content_sha256, and full canonical body.
const SIGNED: &str = include_str!("signed_facts.txt");
const VECTORS: &str = include_str!(
    "../../../../../../plan/examples/golden-vectors/rfc8785-jcs-and-source-fact-ref-vectors.json"
);
static VALIDATOR: LazyLock<FactValidator> =
    LazyLock::new(|| FactValidator::for_profile(&super::billium::profile()).unwrap());

fn trusted_source(installation: &str, seller: &str) -> TrustedSource {
    TrustedSource {
        org_id: OrgId::parse("org_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
        installation_ref: installation.into(),
        environment: "prod".into(),
        seller_ref: seller.into(),
        keys: BTreeMap::from([(
            "billing".into(),
            SigningKey::from_bytes(&[13; 32]).verifying_key(),
        )]),
    }
}

fn donor() -> TrustedSource {
    trusted_source("inst_cloud_ru1", "seller_example_ooo")
}

fn fixtures() -> Vec<[&'static str; 3]> {
    let lines: Vec<_> = SIGNED.lines().collect();
    let (records, remainder) = lines.as_chunks::<3>();
    assert!(remainder.is_empty());
    records.to_vec()
}

fn invoice() -> Value {
    serde_json::from_str(fixtures()[2][2]).unwrap()
}

fn signature(bytes: &[u8]) -> String {
    let sig = SigningKey::from_bytes(&[13; 32]).sign(bytes);
    format!(
        "ed25519;kid=billing;sig={}",
        URL_SAFE_NO_PAD.encode(sig.to_bytes())
    )
}

fn validate(source: &TrustedSource, wire: &Value) -> Result<ValidatedFact, FactError> {
    let body = canonicalize_jcs_bytes(wire).unwrap();
    VALIDATOR.validate(source, &body, &signature(&body))
}

fn with_digest(mut wire: Value) -> Value {
    wire.as_object_mut().unwrap().remove("digest");
    wire["digest"] = json!(format!("sha256:{}", jcs_sha256_hex(&wire).unwrap()));
    wire
}

#[test]
fn accepts_all_ten_frozen_signed_donor_forms() {
    use FactType::*;
    let expected = [
        (PaymentCaptured, 7320000),
        (RefundSucceeded, 1220000),
        (InvoiceIssued, 14640000),
        (CreditNoteIssued, 1200000),
        (WriteOffRecorded, 500000),
        (AllocationApplied, 1050000),
        (AllocationReversed, 1070000),
        (ExposureOverRefund, 50000),
        (ExposureOverCapture, 105000),
        (ExposureDiscrepancy, 107000),
    ];
    let fixtures = fixtures();
    assert_eq!(fixtures.len(), expected.len());
    let source = donor();
    for ([header, economic, bytes], (kind, minor)) in fixtures.into_iter().zip(expected) {
        let fact = VALIDATOR
            .validate(&source, bytes.as_bytes(), header)
            .unwrap();
        assert_eq!(fact.org_id(), &source.org_id);
        assert_eq!(fact.details().fact_type, kind);
        assert_eq!(fact.details().ledger_money().unwrap().minor, minor);
        assert_eq!(
            serde_json::to_value(fact.details().money).unwrap(),
            json!({"minor":minor.to_string(), "currency":"RUB"})
        );
        assert_eq!(fact.economic_content_sha256(), economic);
        assert_eq!(fact.canonical_bytes(), bytes.as_bytes());
    }
}

#[test]
fn rejects_account_fields_duplicate_keys_invalid_timestamps_and_revisions() {
    let source = donor();
    let base = invoice();
    for (field, invalid) in [
        ("debitAccount", json!("62.01")),
        ("specRevision", json!("2027-02")),
        ("revision", json!(0)),
        ("occurredAt", json!("2026-04-05T10:00:00+00:00")),
        ("occurredAt", json!("2026-04-05T13:00:00+03:00")),
        ("occurredAt", json!("2026-02-30T10:00:00Z")),
        ("occurredAt", json!("2026-04-05T10:00:00.1234567Z")),
        ("occurredAt", json!("2016-12-31T23:59:60Z")),
    ] {
        let mut wire = base.clone();
        wire[field] = invalid;
        assert!(
            matches!(
                validate(&source, &with_digest(wire)),
                Err(FactError::Contract(_))
            ),
            "{field}"
        );
    }
    let mut nested = base;
    nested["settledAdvanceRefs"][0]["creditAccount"] = json!("90");
    assert!(matches!(
        validate(&source, &with_digest(nested)),
        Err(FactError::Contract(_))
    ));

    let [header, _, body] = fixtures()[2];
    let duplicate = body.replace(r#""amount":"#, r#""\u0061mount":"0","amount":"#);
    assert!(
        matches!(VALIDATOR.validate(&source, duplicate.as_bytes(), header),
        Err(FactError::Lexical(LexicalJsonError::DuplicateKey(key))) if key == "amount")
    );
}

#[test]
fn authenticates_full_jcs_with_keys_bound_to_the_source() {
    let [header, _, body] = fixtures()[2];
    let wire = invoice();
    let source = donor();
    let pretty = serde_json::to_vec_pretty(&wire).unwrap();
    assert_eq!(
        VALIDATOR
            .validate(&source, &pretty, header)
            .unwrap()
            .canonical_bytes(),
        body.as_bytes()
    );

    let mut unsigned = wire.clone();
    unsigned.as_object_mut().unwrap().remove("digest");
    let partial = signature(&canonicalize_jcs_bytes(&unsigned).unwrap());
    assert!(matches!(
        VALIDATOR.validate(&source, &pretty, &partial),
        Err(FactError::Signature)
    ));
    let (prefix, encoded) = header.split_once(";sig=").unwrap();
    let mut corrupt = URL_SAFE_NO_PAD.decode(encoded).unwrap();
    corrupt[0] ^= 1;
    let corrupt = format!("{prefix};sig={}", URL_SAFE_NO_PAD.encode(corrupt));
    assert!(matches!(
        VALIDATOR.validate(&source, &pretty, &corrupt),
        Err(FactError::Signature)
    ));
    for header in [
        header.replace(";sig=", ";sig=x"),
        format!("{header}="),
        header.replace("billing", ""),
        header.replace("billing", "bill ing"),
    ] {
        assert!(matches!(
            VALIDATOR.validate(&source, &pretty, &header),
            Err(FactError::Header)
        ));
    }

    let mut changed = wire;
    changed["digest"] = json!(format!("sha256:{}", "0".repeat(64)));
    assert!(matches!(
        VALIDATOR.validate(&source, &serde_json::to_vec(&changed).unwrap(), header),
        Err(FactError::Signature)
    ));
    assert!(matches!(
        validate(&source, &changed),
        Err(FactError::Digest)
    ));
    changed["sourceFactRef"] = changed["digest"].clone();
    assert!(matches!(
        validate(&source, &with_digest(changed)),
        Err(FactError::Identity)
    ));

    let unknown = header.replace("billing", "elsewhere");
    assert!(matches!(
        VALIDATOR.validate(&source, &pretty, &unknown),
        Err(FactError::Untrusted)
    ));
    let mut wrong_key = donor();
    wrong_key.keys.insert(
        "billing".into(),
        SigningKey::from_bytes(&[17; 32]).verifying_key(),
    );
    assert!(matches!(
        VALIDATOR.validate(&wrong_key, &pretty, header),
        Err(FactError::Signature)
    ));
    for (installation, env, seller) in [
        ("other", "prod", "seller_example_ooo"),
        ("inst_cloud_ru1", "test", "seller_example_ooo"),
        ("inst_cloud_ru1", "prod", "other"),
    ] {
        let mut other = trusted_source(installation, seller);
        other.environment = env.into();
        assert!(matches!(
            VALIDATOR.validate(&other, &pretty, header),
            Err(FactError::Untrusted)
        ));
    }
}

#[test]
fn vector_009_matches_identity_transport_and_economics_across_deliveries() {
    let all: Value = serde_json::from_str(VECTORS).unwrap();
    let vector = all["vectors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["vectorId"] == "JCS-FINBRIDGE-SOURCE-FACT-REF-009")
        .unwrap();
    let source = trusted_source("inst_axioma_cloud_ru1", "seller_axioma_ooo");
    let original = &vector["envelopeWithoutRootDigest"];
    let mut wire = original.clone();
    wire["digest"] = vector["expectedEnvelopeDigest"].clone();
    let first = validate(&source, &wire).unwrap();
    assert_eq!(
        first.details().source_fact_ref,
        vector["expectedSourceFactRef"]
    );
    assert_eq!(
        first.economic_content_sha256(),
        vector["expectedEconomicContentSha256"]
    );
    assert_eq!(
        first.details().money.minor.to_string(),
        vector["expectedMinorUnits"]
    );

    let r = &vector["redeliveredAtCursor99012"];
    for field in ["cursorSeq", "occurredAt", "specRevision"] {
        wire[field] = r[field].clone();
    }
    wire["money"]["amount"] = r["moneyAmount"].clone();
    wire["digest"] = r["expectedNewEnvelopeDigest"].clone();
    let replay = validate(&source, &wire).unwrap();
    assert_eq!(
        replay.details().source_fact_ref,
        r["expectedSourceFactRefUnchanged"]
    );
    assert_eq!(
        replay.economic_content_sha256(),
        r["expectedEconomicContentSha256Unchanged"]
    );
    assert!(first.same_economic_content(&replay));

    let c = &vector["conflictingPayloadSameFactRefAtCursor99013"];
    let mut wire = original.clone();
    wire["cursorSeq"] = c["cursorSeq"].clone();
    wire["money"]["amount"] = c["mutatedMoneyAmount"].clone();
    wire["digest"] = c["expectedValidEnvelopeDigest"].clone();
    let conflict = validate(&source, &wire).unwrap();
    assert_eq!(
        conflict.details().source_fact_ref,
        c["expectedSourceFactRefUnchanged"]
    );
    assert_eq!(
        conflict.details().money.minor.to_string(),
        c["expectedMinorUnits"]
    );
    assert_eq!(
        conflict.economic_content_sha256(),
        c["expectedConflictingEconomicContentSha256"]
    );
    assert!(!first.same_economic_content(&conflict));
}

#[test]
fn reference_order_uses_utf16_and_preserves_multiplicity() {
    let mut wire = invoice();
    let advances = &mut wire["settledAdvanceRefs"];
    advances[1]["docDate"] = advances[0]["docDate"].clone();
    advances[0]["docNo"] = json!("\u{e000}");
    advances[1]["docNo"] = json!("\u{10000}");
    let check = |w: &Value| validate(&donor(), &with_digest(w.clone())).unwrap();
    let original = check(&wire);
    // Pinned donor projection for these two document numbers (UTF-8 sorts them oppositely).
    assert_eq!(
        original.economic_content_sha256(),
        "sha256:939732b7b132f3e8d0f1363958f3d194317307ae8f98dea628944e64943b0e93"
    );
    for field in ["advancePaymentRefs", "settledAdvanceRefs"] {
        wire[field].as_array_mut().unwrap().reverse();
    }
    let reordered = check(&wire);
    assert_ne!(original.details().digest, reordered.details().digest);
    assert!(original.same_economic_content(&reordered));
    wire["settledAdvanceRefs"][0]["vatRateCode"] = json!("VAT_10_110");
    assert!(original.same_economic_content(&check(&wire)));
    for field in ["advancePaymentRefs", "settledAdvanceRefs"] {
        let mut repeated = wire.clone();
        repeated[field]
            .as_array_mut()
            .unwrap()
            .push(wire[field][0].clone());
        assert!(!original.same_economic_content(&check(&repeated)));
    }
}

#[test]
fn equivalent_amounts_absent_fields_and_vat_hints_match_economically() {
    let [_, _, body] = fixtures()[0];
    let mut wire: Value = serde_json::from_str(body).unwrap();
    let check = |w: &Value| validate(&donor(), &with_digest(w.clone())).unwrap();
    let first = check(&wire);
    for amount in ["73200", "73200.0", "73200.0000"] {
        wire["money"]["amount"] = json!(amount);
        assert!(first.same_economic_content(&check(&wire)));
    }
    wire["specRevision"] = json!("2026-10");
    for field in [
        "originalFactRef",
        "servicePeriod",
        "advancePaymentRefs",
        "settledAdvanceRefs",
    ] {
        wire.as_object_mut().unwrap().remove(field);
    }
    wire["taxContext"]["vatRateCode"] = json!("VAT_10");
    assert!(first.same_economic_content(&check(&wire)));
}

#[test]
fn normalizes_exact_currency_scales_and_checks_integer_limits() {
    let mut wire = invoice();
    for (currency, amount, minor) in [
        ("JPY", "-3.0000", -3),
        ("KWD", "-0.013", -13),
        ("CLF", "1.2003", 12003),
        ("RUB", "92233720368547758.07", i64::MAX),
        ("RUB", "-92233720368547758.08", i64::MIN),
    ] {
        wire["money"] = json!({"currency":currency, "amount":amount});
        let fact = validate(&donor(), &with_digest(wire.clone())).unwrap();
        assert_eq!(fact.details().money.minor, minor);
        if matches!(minor, i64::MIN | i64::MAX) {
            assert!(fact.details().ledger_money().is_err());
        }
    }
    for (currency, amount) in [
        ("RUB", "0.001"),
        ("RUB", "92233720368547758.08"),
        ("RUB", "-0.00"),
        ("ZZZ", "1"),
    ] {
        wire["money"] = json!({"currency":currency, "amount":amount});
        assert!(matches!(
            validate(&donor(), &with_digest(wire.clone())),
            Err(FactError::Field(_) | FactError::Contract(_))
        ));
    }
}

#[test]
fn rejects_invalid_link_channel_period_and_bigint_fields() {
    for (pointer, value) in [
        ("/settlementChannel", json!("bank_wire")),
        ("/servicePeriod", Value::Null),
        ("/servicePeriod/endDate", json!("2026-03-31")),
        ("/economicDate", json!("2026-02-29")),
        ("/settledAdvanceRefs/0/docDate", json!("2027-02-29")),
        (
            "/settledAdvanceRefs/0/settledGrossMinor",
            json!("9223372036854775808"),
        ),
        ("/cursorSeq", json!("9223372036854775808")),
        ("/billiumLegalDocId", json!("9223372036854775808")),
    ] {
        let mut wire = invoice();
        *wire.pointer_mut(pointer).unwrap() = value;
        assert!(
            matches!(
                validate(&donor(), &with_digest(wire)),
                Err(FactError::Field(_) | FactError::Contract(_))
            ),
            "{pointer}"
        );
    }
    let mut refund: Value = serde_json::from_str(fixtures()[1][2]).unwrap();
    refund.as_object_mut().unwrap().remove("originalFactRef");
    assert!(matches!(
        validate(&donor(), &with_digest(refund)),
        Err(FactError::Contract(_))
    ));
}

mod accounting;
mod admission;
mod decisions;
mod reconciliation;
mod snapshot;
