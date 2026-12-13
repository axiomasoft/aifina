//! Billium producer contract (thin Layer-1 adapter over `axioma-integrations`).
use super::FinBridgeProducerProfile;
use axioma_integrations::facts::FactTopic;

pub(super) const FACT_SCHEMA_PREFIX: &str = "billium.accounting.fact.v";

/// Canonical fact topic emitted for admitted billing captures from this profile.
pub const CANONICAL_BILLING_TOPIC: FactTopic = FactTopic::BillingCaptureAdmitted;
/// Profile for existing signed Billium feeds.
pub fn profile() -> FinBridgeProducerProfile {
    FinBridgeProducerProfile {
        connector_key: "billium".into(),
        external_system: "BILLIUM".into(),
        request_schema: "billium.accounting.request.v1".into(),
        ack_schema: "billium.accounting.ack.v1".into(),
        ack_receipt_schema: "billium.accounting.ack_receipt.v1".into(),
        wakeup_schema: "billium.accounting.wakeup.v1".into(),
        page_schema: "billium.accounting.page.v1".into(),
        archive_schema: "billium.accounting.archive.v1".into(),
        fact_schema_prefix: FACT_SCHEMA_PREFIX.into(),
        recon_schema: "billium.reconciliation.subledger_balance.v1".into(),
        legal_doc_digest_field: "billiumLegalDocId".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use ed25519_dalek::{Signature, VerifyingKey};

    #[test]
    fn frozen_wakeup_authenticates_the_canonical_request() {
        let v: serde_json::Value =
            serde_json::from_str(include_str!("billium_wakeup.json")).unwrap();
        let body = v["canonicalBody"].as_str().unwrap();
        let wire: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(wire["schema"], profile().wakeup_schema);
        assert_eq!(aifina_core::canonicalize_jcs_string(&wire).unwrap(), body);
        assert_eq!(
            aifina_core::jcs_sha256_hex(&wire).unwrap(),
            v["idempotencyKey"]
        );
        let key = URL_SAFE_NO_PAD
            .decode(v["publicKey"].as_str().unwrap())
            .unwrap();
        let key = VerifyingKey::from_bytes(&key.try_into().unwrap()).unwrap();
        let text = |k: &str| v[k].as_str().unwrap();
        let ts = v["timestampSeconds"].as_i64().unwrap();
        let header = format!("ed25519;kid=key;ts={ts};nonce={};sig=", text("nonce"));
        let signature = text("signatureHeader").strip_prefix(&header).unwrap();
        let signed = format!(
            "AXIOMA-WIRE-V1\n{}\n{}\n{ts}\n{}\n{body}",
            text("method"),
            text("target"),
            text("nonce")
        );
        key.verify_strict(
            signed.as_bytes(),
            &Signature::from_slice(&URL_SAFE_NO_PAD.decode(signature).unwrap()).unwrap(),
        )
        .unwrap();
    }
}
