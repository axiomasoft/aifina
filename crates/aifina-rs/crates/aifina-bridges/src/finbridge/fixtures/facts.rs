//! Signed protocol inputs shared by native and server tests.
#![expect(
    clippy::expect_used,
    reason = "malformed checked-in signed facts must fail the calling test at the source"
)]

use aifina_core::{canonicalize_jcs_string, jcs_sha256_hex};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};

/// Alternating signatures and canonical fact bodies from the subledger sample.
pub const SUBLEDGER_FACTS: &str = include_str!("subledger_facts.txt");

/// Sign a capture after editing its factual body.
pub fn delivery(key: &SigningKey, after: i64, edit: impl FnOnce(&mut Value)) -> Value {
    signed_fact(key, after, 0, edit)
}

/// Sign the selected fixture fact with a recomputed digest.
pub fn signed_fact(
    key: &SigningKey,
    after: i64,
    index: usize,
    edit: impl FnOnce(&mut Value),
) -> Value {
    let line = SUBLEDGER_FACTS
        .lines()
        .filter(|line| line.starts_with('{'))
        .nth(index)
        .expect("fixture fact index");
    let mut body: Value = serde_json::from_str(line).expect("canonical fixture fact");
    body.as_object_mut().expect("fact object").remove("digest");
    edit(&mut body);
    body["digest"] = json!(format!(
        "sha256:{}",
        jcs_sha256_hex(&body).expect("fact digest")
    ));
    signed_payload(key, after, &body)
}

/// Sign a canonical single-delivery envelope.
pub fn signed_payload(key: &SigningKey, after: i64, body: &Value) -> Value {
    let body = canonicalize_jcs_string(body).expect("canonical fact");
    let sig = URL_SAFE_NO_PAD.encode(key.sign(body.as_bytes()).to_bytes());
    json!({"kind":"single","after":after.to_string(),"body":body,"signature":format!("ed25519;kid=billing;sig={sig}")})
}

/// Read the source fact reference from a signed delivery.
pub fn source(payload: &Value) -> String {
    serde_json::from_str::<Value>(payload["body"].as_str().expect("signed fact body"))
        .expect("signed JSON fact")["sourceFactRef"]
        .as_str()
        .expect("source fact reference")
        .into()
}
/// Recompute the identifying digest after changing the aggregate.
pub fn change_identity(f: &mut Value, aggregate: &str) {
    f["aggregateRef"] = json!(aggregate);
    let mut fields = serde_json::Map::new();
    for key in [
        "aggregateRef",
        "environment",
        "factType",
        "installationRef",
        "revision",
        "sellerRef",
    ] {
        fields.insert(key.into(), f[key].clone());
    }
    f["sourceFactRef"] = json!(format!(
        "sha256:{}",
        jcs_sha256_hex(&fields).expect("fact identity digest")
    ));
}

/// Build the second card capture used by the split invoice.
pub fn second_capture(signer: &SigningKey, after: i64) -> Value {
    signed_fact(signer, after, 0, |f| {
        change_identity(f, "pay_01JEF901A2B3C4D5E6F7G8H9J1");
        f["money"]["amount"] = json!("1.22");
        f["settlementChannel"] = json!("card_acquiring");
        f["externalLegalDocId"] = json!("9007199254741206");
        f["economicDate"] = json!("2026-04-03");
        f["cursorSeq"] = json!("10403");
    })
}
/// Build a signed invoice with the given allocation references.
pub fn invoice_fact(
    signer: &SigningKey,
    mixed: bool,
    deferred: bool,
    refs: &[Value],
    after: i64,
    changed: bool,
) -> Value {
    signed_fact(signer, after, 2, |f| {
        f["cursorSeq"] = json!((after + 1).to_string());
        f["settledAdvanceRefs"] = json!(refs);
        f["advancePaymentRefs"] =
            json!(refs.iter().map(|r| &r["sourceFactRef"]).collect::<Vec<_>>());
        f["taxContext"]["vatRateCode"] = json!("VAT_22");
        f["money"]["amount"] = json!(if mixed { "1.23" } else { "0.01" });
        if !deferred {
            f["revenueRecognitionPolicy"] = json!("IMMEDIATE_ON_ISSUE");
            f["servicePeriod"] = Value::Null;
        }
        if changed {
            f["settledAdvanceRefs"][0]["vatRateCode"] = json!("VAT_7_107");
        } else if after > 10405 {
            f["settledAdvanceRefs"]
                .as_array_mut()
                .expect("advance references")
                .reverse();
        }
    })
}
/// Build the allocation for the selected advance.
pub fn allocation_fact(
    signer: &SigningKey,
    refs: &[Value],
    invoice_ref: &str,
    after: i64,
    index: usize,
) -> Value {
    signed_fact(signer, after, 5, |f| {
        if index > 0 {
            change_identity(f, "alloc_01JEF962K6L7M8N9P0Q1R2S3T8")
        }
        f["cursorSeq"] = json!((after + 1).to_string());
        f["originalFactRef"] = json!(invoice_ref);
        f["advancePaymentRefs"] = json!([refs[index]["sourceFactRef"]]);
        f["money"]["amount"] = json!(if index == 0 { "0.01" } else { "1.22" });
        f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
    })
}
/// Build the corresponding signed reversal.
pub fn reversal_fact(signer: &SigningKey, original: &str, after: i64, index: usize) -> Value {
    signed_fact(signer, after, 6, |f| {
        if index != 0 {
            change_identity(f, "allocrev_01JEF963K6L7M8N9P0Q1R2S3T9")
        }
        f["cursorSeq"] = json!((after + 1).to_string());
        f["originalFactRef"] = json!(original);
        f["money"]["amount"] = json!(if index == 0 { "0.01" } else { "1.22" });
        f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
    })
}
